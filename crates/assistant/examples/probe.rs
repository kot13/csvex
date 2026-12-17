//! Development probe for a real GGUF model and token budget.
//!
//! ```sh
//! cargo run -p csvx-assistant --example probe -- --download qwen3.5-4b-q4_k_m tmp/models
//! cargo run -p csvx-assistant --example probe -- tmp/models/qwen3.5-4b-q4_k_m.gguf 16384
//! ```

use std::path::Path;
use std::sync::atomic::AtomicBool;

use csvx_assistant::{
    ChatEngine, ChatMessage, LlamaEngine, ModelStore, all_tools, build_prompt, download_model,
    model,
};

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments.first().map(String::as_str) == Some("--download") {
        let spec = model(&arguments[1]).expect("known model id");
        let store = ModelStore::new(Path::new(&arguments[2]));
        let cancel = AtomicBool::new(false);
        let result = download_model(spec, &store, &cancel, |downloaded, total| {
            if downloaded == 0 {
                println!("downloading {} to {}", spec.name, store.dir().display());
            } else if downloaded == total {
                println!("downloaded {downloaded} of {total} bytes");
            }
        });
        println!("result: {result:?}");
        return;
    }
    let path = Path::new(&arguments[0]);
    let context = arguments
        .get(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(16_384);
    let mut engine = LlamaEngine::load(path, context).expect("load model");
    let tools = all_tools();
    let prompt = build_prompt(
        &[ChatMessage::user(
            "Use the tools to inspect the workspace. If there are no datasets, say so.",
        )],
        &tools,
    );
    println!(
        "prompt chars {}, prompt tokens {}",
        prompt.len(),
        engine.tokenize_len(&prompt)
    );
    let result = engine.generate(&prompt, 512, &|| false, &mut |piece| {
        print!("{piece}");
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
    });
    match result {
        Ok(generation) => println!(
            "\nprompt tokens {}, generated tokens {}",
            generation.usage.prompt_tokens, generation.usage.generated_tokens
        ),
        Err(error) => println!("\ngenerate failed: {error}"),
    }
}
