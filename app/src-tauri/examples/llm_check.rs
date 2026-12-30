//! Lists the models a saved key can use and sends each of the top ones a tiny prompt.
//! Usage: cargo run --example llm_check -- gemini [count]

use lockcoach_core::llm::{self, Provider};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let provider: Provider = serde_json::from_value(serde_json::json!(args.get(1).map_or("gemini", String::as_str))).unwrap();
    let count: usize = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(6);
    let key = keyring::Entry::new("lockcoach", provider.key_name()).unwrap().get_password().expect("no saved key");
    let models = llm::list_models(provider, &key).await.unwrap();
    println!("{} models listed: {:?}", models.len(), models);
    let only: Vec<String> = std::env::var("MODELS").map(|m| m.split(',').map(str::to_owned).collect()).unwrap_or_default();
    let picked: Vec<&String> = if only.is_empty() { models.iter().take(count).collect() } else { only.iter().collect() };
    for model in picked {
        let started = std::time::Instant::now();
        match llm::complete(provider, &key, model, "Responda em uma palavra.", "Responda só: ok").await {
            Ok(text) => println!("OK   {model} ({:.1}s): {}", started.elapsed().as_secs_f32(), text.trim().chars().take(40).collect::<String>()),
            Err(e) => println!("FAIL {model}: {}", e.to_string().chars().take(160).collect::<String>()),
        }
    }
}
