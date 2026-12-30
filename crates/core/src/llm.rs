//! Minimal clients for the three supported LLM providers, using the user's own key.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    OpenAI,
    Gemini,
}

impl Provider {
    pub fn key_name(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAI => "openai",
            Provider::Gemini => "gemini",
        }
    }

    /// Used when the model list cannot be fetched.
    pub fn fallback_model(self) -> &'static str {
        match self {
            Provider::Anthropic => "claude-haiku-5-5",
            Provider::OpenAI => "gpt-5-mini",
            Provider::Gemini => "gemini-flash-latest",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("erro de rede: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{provider} respondeu {status}: {body}")]
    Api {
        provider: &'static str,
        status: u16,
        body: String,
    },
    #[error("resposta sem texto: {0}")]
    Empty(String),
}

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1";
const OPENAI_URL: &str = "https://api.openai.com/v1";
const GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const MAX_TOKENS: u32 = 8000;

async fn send(
    provider: Provider,
    req: reqwest::RequestBuilder,
) -> Result<Value, LlmError> {
    let res = req.send().await?;
    let status = res.status();
    let text = res.text().await?;
    if !status.is_success() {
        let body = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or(text);
        return Err(LlmError::Api {
            provider: provider.key_name(),
            status: status.as_u16(),
            body,
        });
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

pub async fn complete(
    provider: Provider,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, LlmError> {
    request(provider, key, model, system, user, false).await
}

/// Like [`complete`], but asks the provider for a JSON-only answer where it supports that.
pub async fn complete_json(
    provider: Provider,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, LlmError> {
    request(provider, key, model, system, user, true).await
}

async fn request(
    provider: Provider,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
    json: bool,
) -> Result<String, LlmError> {
    let http = reqwest::Client::new();
    let v = match provider {
        Provider::Anthropic => {
            let req = http
                .post(format!("{ANTHROPIC_URL}/messages"))
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .json(&json!({
                    "model": model,
                    "max_tokens": MAX_TOKENS,
                    "system": system,
                    "messages": [{ "role": "user", "content": user }],
                }));
            send(provider, req).await?
        }
        Provider::OpenAI => {
            let mut body = json!({
                "model": model,
                "max_completion_tokens": MAX_TOKENS,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
            });
            if json {
                body["response_format"] = json!({ "type": "json_object" });
            }
            let req = http
                .post(format!("{OPENAI_URL}/chat/completions"))
                .bearer_auth(key)
                .json(&body);
            send(provider, req).await?
        }
        Provider::Gemini => {
            // Newer models only serve the Interactions API; older ones only
            // `generateContent`. Try Interactions first, then fall back.
            match gemini_interaction(&http, key, model, system, user).await {
                Ok(text) => return Ok(text),
                Err(LlmError::Api { status, .. }) if status == 400 || status == 404 => {}
                Err(e) => return Err(e),
            }
            let req = http
                .post(format!("{GEMINI_URL}/models/{model}:generateContent"))
                .header("x-goog-api-key", key)
                .json(&json!({
                    "systemInstruction": { "parts": [{ "text": system }] },
                    "contents": [{ "role": "user", "parts": [{ "text": user }] }],
                    "generationConfig": {
                        "maxOutputTokens": MAX_TOKENS,
                        "responseMimeType": if json { "application/json" } else { "text/plain" },
                    },
                }));
            send(provider, req).await?
        }
    };
    extract_text(provider, &v).ok_or_else(|| LlmError::Empty(v.to_string()))
}

/// Gemini Interactions API (`steps` response schema).
async fn gemini_interaction(
    http: &reqwest::Client,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, LlmError> {
    let req = http
        .post(format!("{GEMINI_URL}/interactions"))
        .header("x-goog-api-key", key)
        .json(&json!({
            "model": model,
            "system_instruction": system,
            "input": user,
            "generation_config": { "max_output_tokens": MAX_TOKENS },
            "store": false,
        }));
    let v = send(Provider::Gemini, req).await?;
    interaction_text(&v).ok_or_else(|| LlmError::Empty(v.to_string()))
}

fn interaction_text(v: &Value) -> Option<String> {
    let text: String = v["steps"]
        .as_array()?
        .iter()
        .filter(|s| s["type"] == "model_output")
        .filter_map(|s| s["content"].as_array())
        .flatten()
        .filter(|c| c["type"] == "text")
        .filter_map(|c| c["text"].as_str())
        .collect();
    (!text.trim().is_empty()).then_some(text)
}

fn extract_text(provider: Provider, v: &Value) -> Option<String> {
    let parts: Vec<&str> = match provider {
        Provider::Anthropic => v["content"]
            .as_array()?
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect(),
        Provider::OpenAI => vec![v.pointer("/choices/0/message/content")?.as_str()?],
        Provider::Gemini => v
            .pointer("/candidates/0/content/parts")?
            .as_array()?
            .iter()
            .filter(|p| p["thought"] != true)
            .filter_map(|p| p["text"].as_str())
            .collect(),
    };
    let text = parts.join("");
    (!text.trim().is_empty()).then_some(text)
}

/// Text models the key can use, best guess first.
pub async fn list_models(provider: Provider, key: &str) -> Result<Vec<String>, LlmError> {
    let http = reqwest::Client::new();
    let mut models: Vec<String> = match provider {
        Provider::Anthropic => {
            let req = http
                .get(format!("{ANTHROPIC_URL}/models?limit=100"))
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
            let v = send(provider, req).await?;
            ids(&v["data"], "id")
        }
        Provider::OpenAI => {
            let req = http.get(format!("{OPENAI_URL}/models")).bearer_auth(key);
            let v = send(provider, req).await?;
            ids(&v["data"], "id")
                .into_iter()
                .filter(|id| is_openai_chat(id))
                .collect()
        }
        Provider::Gemini => {
            let req = http
                .get(format!("{GEMINI_URL}/models?pageSize=200"))
                .header("x-goog-api-key", key);
            let v = send(provider, req).await?;
            v["models"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|m| {
                            m["supportedGenerationMethods"].as_array().is_some_and(|g| {
                                g.iter().filter_map(Value::as_str).any(|x| {
                                    x == "generateContent" || x.to_lowercase().contains("interaction")
                                })
                            })
                        })
                        .filter_map(|m| m["name"].as_str())
                        .map(|n| n.trim_start_matches("models/").to_string())
                        .filter(|n| n.starts_with("gemini") && is_gemini_text(n))
                        .collect()
                })
                .unwrap_or_default()
        }
    };
    rank_models(provider, &mut models);
    Ok(models)
}

fn ids(list: &Value, field: &str) -> Vec<String> {
    list.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m[field].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Gemini models that produce text (not images, audio, video, robotics or embeddings).
fn is_gemini_text(name: &str) -> bool {
    let excluded = [
        "embedding", "image", "tts", "audio", "live", "robotics", "veo", "imagen", "lyria", "aqa",
        "transcribe", "banana", "computer-use", "customtools",
    ];
    !excluded.iter().any(|x| name.contains(x))
}

fn is_openai_chat(id: &str) -> bool {
    let chat = id.starts_with("gpt-") || id.starts_with('o');
    let excluded = ["audio", "realtime", "tts", "transcribe", "image", "search", "embedding", "moderation"];
    chat && !excluded.iter().any(|x| id.contains(x))
}

/// Put a cheap but capable model first: the coaching prompt carries the item
/// catalog and win rates, so a fast tier is enough. Newest names win ties.
fn rank_models(provider: Provider, models: &mut Vec<String>) {
    let prefer: &[&str] = match provider {
        Provider::Anthropic => &["haiku"],
        Provider::OpenAI => &["gpt-5-mini", "gpt-5.1-mini", "gpt-5.2-mini", "-mini"],
        Provider::Gemini => &["flash"],
    };
    let avoid = ["nano", "lite", "preview", "exp", "audio", "tts", "image", "live"];
    models.sort_by(|a, b| b.cmp(a));
    models.sort_by_key(|m| {
        let preferred = prefer.iter().any(|p| m.contains(p));
        let avoided = avoid.iter().any(|x| m.contains(x));
        (!preferred, avoided)
    });
    models.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_preferred_tier_first() {
        let mut m = vec![
            "gemini-2.0-flash".to_string(),
            "gemini-2.5-pro".to_string(),
            "gemini-2.5-flash-lite".to_string(),
            "gemini-2.5-flash".to_string(),
        ];
        rank_models(Provider::Gemini, &mut m);
        assert_eq!(m[0], "gemini-2.5-flash");
    }

    #[test]
    fn extracts_interaction_steps() {
        let v = json!({ "steps": [
            { "type": "thought", "content": [{ "type": "text", "text": "x" }] },
            { "type": "model_output", "content": [{ "type": "text", "text": "oi" }] },
        ] });
        assert_eq!(interaction_text(&v).as_deref(), Some("oi"));
    }

    #[test]
    fn extracts_anthropic_text() {
        let v = json!({ "content": [{ "type": "text", "text": "oi" }] });
        assert_eq!(extract_text(Provider::Anthropic, &v).as_deref(), Some("oi"));
    }
}
