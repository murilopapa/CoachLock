//! Replays kept by Valve: where they are (`/v1/matches/{id}/salts` on
//! deadlock-api.com), whether they still exist, and downloading one.
//!
//! Valve serves `{match_id}_{salt}.dem.bz2` (~215 MB) for roughly one to two
//! months after the match, then answers 404. Despite the name, current files
//! are zstd; bzip2 is still handled in case older ones show up.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use serde::{Deserialize, Serialize};

use crate::assets::AssetError;
use crate::history::http;

const API_URL: &str = "https://api.deadlock-api.com/v1";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const BZIP2_MAGIC: &[u8; 3] = b"BZh";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Salts {
    pub match_id: u64,
    pub cluster_id: Option<u64>,
    pub replay_salt: Option<u64>,
    pub demo_url: Option<String>,
}

/// `Ok(None)` when the API does not know the match.
pub async fn fetch_salts(match_id: u64) -> Result<Option<Salts>, AssetError> {
    let res = http().get(format!("{API_URL}/matches/{match_id}/salts")).send().await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(AssetError::Status(res.status().as_u16()));
    }
    Ok(Some(res.json().await?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Available,
    Expired,
    Unknown,
}

/// HEAD the demo URL: 200 is available, 404 (or 403, which the storage
/// answers for some deleted objects) expired, anything else unknown.
pub async fn availability(demo_url: &str) -> Availability {
    match http().head(demo_url).send().await {
        Ok(res) if res.status().is_success() => Availability::Available,
        Ok(res) if matches!(res.status().as_u16(), 403 | 404) => Availability::Expired,
        _ => Availability::Unknown,
    }
}

/// Reads the chunks sent over a channel; EOF when the sender is dropped.
struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.chunk.len() {
            match self.rx.recv() {
                Ok(chunk) => (self.chunk, self.at) = (chunk, 0),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Counts the bytes written through it.
struct Counter<W> {
    inner: W,
    n: u64,
}

impl<W: Write> Write for Counter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Decompress a zstd (every frame) or bzip2 (every stream) input into `out`.
fn decode<R: Read, W: Write>(input: R, out: &mut W) -> io::Result<()> {
    let mut src = BufReader::with_capacity(1 << 20, input);
    let head = src.fill_buf()?;
    let (zstd, bzip2) = (head.starts_with(&ZSTD_MAGIC), head.starts_with(BZIP2_MAGIC));
    if zstd {
        while !src.fill_buf()?.is_empty() {
            let mut frame = ruzstd::decoding::StreamingDecoder::new(&mut src).map_err(io::Error::other)?;
            io::copy(&mut frame, out)?;
        }
    } else if bzip2 {
        io::copy(&mut bzip2::read::MultiBzDecoder::new(src), out)?;
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "formato desconhecido"));
    }
    out.flush()
}

/// Bytes read from the network and bytes written to the replay.
#[derive(Debug, Clone, Copy)]
pub struct Downloaded {
    pub compressed: u64,
    pub size: u64,
}

/// Download `url` (a compressed demo), decompressing on the fly into `dest`.
/// Writes `dest` + `.part` and renames it at the end, so `dest` only exists
/// complete. `on_progress` gets compressed bytes over the content length
/// (0..1) after every chunk. With `limit`, stops after that many compressed
/// bytes and keeps no file (to test a URL without the whole download).
///
/// Decompression runs on its own thread; the caller only awaits the network.
pub async fn download_demo(
    url: &str,
    dest: &Path,
    limit: Option<u64>,
    mut on_progress: impl FnMut(f32),
) -> Result<Downloaded, String> {
    let part = dest.with_extension("dem.part");
    let result = fetch_into(url, &part, limit, &mut on_progress).await;
    match result {
        Ok(done) if limit.is_none() => {
            fs::rename(&part, dest).map_err(|e| format!("não deu pra salvar o replay: {e}"))?;
            Ok(done)
        }
        other => {
            let _ = fs::remove_file(&part);
            other
        }
    }
}

async fn fetch_into(
    url: &str,
    part: &Path,
    limit: Option<u64>,
    on_progress: &mut impl FnMut(f32),
) -> Result<Downloaded, String> {
    let net = |e: reqwest::Error| format!("erro ao baixar o replay: {e}");
    let mut res = http().get(url).send().await.map_err(net)?;
    if matches!(res.status().as_u16(), 403 | 404) {
        return Err("A Valve não tem mais esse replay (expirou).".into());
    }
    if !res.status().is_success() {
        return Err(format!("o servidor de replays respondeu {}", res.status().as_u16()));
    }
    let total = res.content_length().unwrap_or(0);
    let file = File::create(part).map_err(|e| format!("não deu pra criar o arquivo: {e}"))?;

    // Unbounded: decoding is faster than the network, so the queue stays short.
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let decoder = std::thread::spawn(move || {
        let mut out = Counter { inner: BufWriter::with_capacity(1 << 20, file), n: 0 };
        let result = decode(ChannelReader { rx, chunk: Vec::new(), at: 0 }, &mut out);
        (out.n, result)
    });

    let mut read = 0u64;
    let mut failed = None;
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) => {
                read += chunk.len() as u64;
                if tx.send(chunk.to_vec()).is_err() {
                    break; // The decoder stopped: its error is reported below.
                }
                if total > 0 {
                    on_progress((read as f32 / total as f32).min(1.0));
                }
                if limit.is_some_and(|l| read >= l) {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                failed = Some(net(e));
                break;
            }
        }
    }
    drop(tx);
    let (size, decoded) = decoder.join().map_err(|_| "o descompressor travou".to_string())?;
    if let Some(e) = failed {
        return Err(e);
    }
    if limit.is_some() {
        return Ok(Downloaded { compressed: read, size });
    }
    decoded.map_err(|e| format!("replay corrompido ou disco cheio: {e}"))?;
    if total > 0 && read < total {
        return Err("o download parou no meio".into());
    }
    on_progress(1.0);
    Ok(Downloaded { compressed: read, size })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bzip2::Compression;
    use bzip2::write::BzEncoder;
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    fn bz(data: &[u8]) -> Vec<u8> {
        let mut e = BzEncoder::new(Vec::new(), Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn zst(data: &[u8]) -> Vec<u8> {
        compress_to_vec(data, CompressionLevel::Fastest)
    }

    /// Feed `input` through the channel in small chunks, like the network does.
    fn decode_chunked(input: &[u8]) -> io::Result<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        for chunk in input.chunks(7) {
            tx.send(chunk.to_vec()).unwrap();
        }
        drop(tx);
        let mut out = Vec::new();
        decode(ChannelReader { rx, chunk: Vec::new(), at: 0 }, &mut out)?;
        Ok(out)
    }

    #[test]
    fn decodes_every_zstd_frame_and_bzip2_stream() {
        let body = b"world".repeat(1000);
        for pack in [zst, bz] {
            let mut input = pack(b"hello ");
            input.extend(pack(&body));
            let out = decode_chunked(&input).unwrap();
            assert!(out.starts_with(b"hello world"));
            assert_eq!(out.len(), 6 + body.len());
        }
    }

    #[test]
    fn truncated_or_unknown_input_is_an_error() {
        let data = b"abc".repeat(10_000);
        for input in [zst(&data), bz(&data)] {
            assert!(decode_chunked(&input[..input.len() / 2]).is_err());
        }
        assert!(decode_chunked(b"PBDEMS2\0").is_err());
    }
}
