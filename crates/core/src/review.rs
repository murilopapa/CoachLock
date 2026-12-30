//! Structured coaching review returned by the LLM as JSON.
//!
//! Moments carry a game time so the app can replay them on the minimap.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub summary: String,
    pub good: Vec<Moment>,
    pub mistakes: Vec<Mistake>,
    pub build_swaps: Vec<Swap>,
    pub build_next: Vec<Phase>,
    pub focus: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Moment {
    pub title: String,
    pub detail: String,
    /// Game time in seconds, when the point is about a moment.
    #[serde(deserialize_with = "game_time")]
    pub t: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mistake {
    pub title: String,
    #[serde(deserialize_with = "game_time")]
    pub t: Option<f32>,
    /// What happened. Some models call it `detail`.
    #[serde(alias = "detail")]
    pub what: String,
    /// Why it hurt.
    pub why: String,
    /// What to do instead.
    pub instead: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Swap {
    /// Item the player bought.
    pub from: String,
    /// Item the coach would buy instead.
    pub to: String,
    #[serde(deserialize_with = "game_time")]
    pub t: Option<f32>,
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Phase {
    /// "early", "mid" or "late".
    pub phase: String,
    pub items: Vec<String>,
    pub why: String,
}

/// Accepts `"12:34"`, `"1:02:03"`, a number of seconds, or null.
fn game_time<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_f64().map(|v| v as f32),
        Value::String(s) => parse_clock(&s),
        _ => None,
    })
}

/// `"12:34"` -> 754.0. Also takes `"1:02:03"` and plain seconds.
pub fn parse_clock(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut total = 0.0f32;
    for part in s.split(':') {
        total = total * 60.0 + part.trim().parse::<f32>().ok()?;
    }
    Some(total)
}

/// Parse the model's answer. Tolerates code fences and text around the JSON.
pub fn parse(text: &str) -> Option<Review> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let review: Review = serde_json::from_str(text.get(start..=end)?).ok()?;
    let empty = review.summary.trim().is_empty() && review.mistakes.is_empty() && review.good.is_empty();
    (!empty).then_some(review)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_with_clock_times() {
        let text = "```json\n{\"summary\":\"ok\",\"mistakes\":[{\"title\":\"x\",\"t\":\"12:23\",\"what\":\"a\"}],\
                    \"good\":[{\"title\":\"y\",\"t\":null}],\"build_swaps\":[{\"from\":\"A\",\"to\":\"B\",\"t\":95}]}\n```";
        let r = parse(text).unwrap();
        assert_eq!(r.mistakes[0].t, Some(743.0));
        assert_eq!(r.good[0].t, None);
        assert_eq!(r.build_swaps[0].t, Some(95.0));
    }

    #[test]
    fn rejects_plain_markdown() {
        assert!(parse("## Resumo\nfoi bem").is_none());
    }

    #[test]
    fn clock_formats() {
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock("45"), Some(45.0));
        assert_eq!(parse_clock("x"), None);
    }
}
