use std::num::NonZeroU32;
use std::path::Path;
use std::sync::OnceLock;

use encoding_rs::UTF_8;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenerationUsage {
    /// Tokens in the prompt, including the system prompt and tool definitions.
    pub prompt_tokens: usize,
    /// Tokens emitted by the model for this call.
    pub generated_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generation {
    pub text: String,
    pub usage: GenerationUsage,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("generation cancelled"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

/// The minimal model interface used by the agent loop. Keeping this trait
/// separate makes context trimming and the tool loop testable without loading
/// a model or a native library.
pub trait ChatEngine {
    fn context_tokens(&self) -> usize;
    fn tokenize_len(&self, prompt: &str) -> usize;
    fn generate(
        &mut self,
        prompt: &str,
        max_tokens: usize,
        cancelled: &dyn Fn() -> bool,
        on_token: &mut dyn FnMut(&str),
    ) -> Result<Generation, EngineError>;
}

fn llama_backend() -> Result<&'static LlamaBackend, EngineError> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    match BACKEND.get_or_init(|| {
        llama_cpp_2::send_logs_to_tracing(
            llama_cpp_2::LogOptions::default().with_logs_enabled(false),
        );
        let backend = LlamaBackend::init().map_err(|error| error.to_string())?;
        Ok(backend)
    }) {
        Ok(backend) => Ok(backend),
        Err(error) => Err(EngineError::Failed(format!(
            "could not initialize llama.cpp: {error}"
        ))),
    }
}

/// One loaded GGUF model running with llama.cpp.
///
/// The backend is process-global because llama.cpp permits it to be
/// initialized only once. Models can be replaced without re-initializing it.
pub struct LlamaEngine {
    model: LlamaModel,
    context_tokens: usize,
}

impl LlamaEngine {
    pub fn load(path: &Path, context_tokens: usize) -> Result<Self, EngineError> {
        if path.as_os_str().is_empty() {
            return Err(EngineError::Failed("no local model is selected".into()));
        }
        let backend = llama_backend()?;
        let mut params = LlamaModelParams::default();
        // Qwen3.5 models are small enough to offload to Metal. On systems
        // without a usable GPU llama.cpp falls back to CPU.
        params = params.with_n_gpu_layers(1000);
        let model = LlamaModel::load_from_file(backend, path, &params)
            .map_err(|error| EngineError::Failed(error.to_string()))?;
        Ok(Self {
            model,
            context_tokens,
        })
    }

    pub fn set_context_tokens(&mut self, context_tokens: usize) {
        self.context_tokens = context_tokens;
    }

    fn context_params(&self) -> Result<LlamaContextParams, EngineError> {
        let context = u32::try_from(self.context_tokens)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| EngineError::Failed("context size must be non-zero".into()))?;
        let threads = std::thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(4)
            .clamp(1, 8) as i32;
        Ok(LlamaContextParams::default()
            .with_n_ctx(Some(context))
            .with_n_batch(512)
            .with_n_threads(threads)
            .with_n_threads_batch(threads))
    }
}

impl ChatEngine for LlamaEngine {
    fn context_tokens(&self) -> usize {
        self.context_tokens
    }

    fn tokenize_len(&self, prompt: &str) -> usize {
        self.model
            .vocab()
            .tokenize(prompt.as_bytes(), true, true)
            .len()
    }

    fn generate(
        &mut self,
        prompt: &str,
        max_tokens: usize,
        cancelled: &dyn Fn() -> bool,
        on_token: &mut dyn FnMut(&str),
    ) -> Result<Generation, EngineError> {
        let backend = llama_backend()?;
        let mut context = self
            .model
            .new_context(backend, self.context_params()?)
            .map_err(|error| {
                EngineError::Failed(format!("could not create the llama.cpp context: {error}"))
            })?;
        let prompt_tokens = self.model.vocab().tokenize(prompt.as_bytes(), true, true);
        if prompt_tokens.is_empty() {
            return Err(EngineError::Failed("the prompt is empty".into()));
        }
        let available = self.context_tokens;
        if prompt_tokens.len() + max_tokens > available {
            return Err(EngineError::Failed(format!(
                "prompt and response need {} tokens but the context holds {available}",
                prompt_tokens.len() + max_tokens
            )));
        }

        let mut batch = LlamaBatch::new(512, 1);
        let mut position = 0i32;
        let last_prompt_position = prompt_tokens.len() as i32 - 1;
        for chunk in prompt_tokens.chunks(512) {
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            batch.clear();
            for token in chunk {
                batch
                    .add(*token, position, &[0], position == last_prompt_position)
                    .map_err(|error| {
                        EngineError::Failed(format!("could not add a prompt token: {error}"))
                    })?;
                position += 1;
            }
            context.decode(&mut batch).map_err(|error| {
                EngineError::Failed(format!("could not process the prompt: {error}"))
            })?;
        }

        let mut sampler = LlamaSampler::chain_simple([
            LlamaSampler::top_k(40),
            LlamaSampler::top_p(0.9, 1),
            LlamaSampler::temp(0.2),
            LlamaSampler::dist(42),
        ]);
        let mut decoder = UTF_8.new_decoder();
        let mut output = String::new();
        let mut generated = 0usize;
        let mut batch_index = batch.n_tokens() - 1;
        while generated < max_tokens {
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            let token = sampler.sample(&context, batch_index);
            sampler.accept(token);
            if self.model.vocab().is_eog(token) {
                break;
            }
            let bytes = self.model.vocab().token_to_piece(token, false, None);
            let mut piece = String::with_capacity(
                decoder
                    .max_utf8_buffer_length(bytes.len())
                    .unwrap_or(bytes.len() + 4),
            );
            let (_, _, _) = decoder.decode_to_string(&bytes, &mut piece, false);
            if !piece.is_empty() {
                output.push_str(&piece);
                on_token(&piece);
            }
            batch.clear();
            batch.add(token, position, &[0], true).map_err(|error| {
                EngineError::Failed(format!("could not add a generated token: {error}"))
            })?;
            context.decode(&mut batch).map_err(|error| {
                EngineError::Failed(format!("could not generate the next token: {error}"))
            })?;
            position += 1;
            batch_index = 0;
            generated += 1;
        }
        let mut tail = String::new();
        let (_, _, _) = decoder.decode_to_string(&[], &mut tail, true);
        if !tail.is_empty() {
            output.push_str(&tail);
            on_token(&tail);
        }
        Ok(Generation {
            text: output,
            usage: GenerationUsage {
                prompt_tokens: prompt_tokens.len(),
                generated_tokens: generated,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::MODELS;

    #[test]
    fn empty_model_path_fails_before_initializing_llama() {
        let error = LlamaEngine::load(Path::new(""), 8192)
            .err()
            .expect("empty path");
        assert!(matches!(error, EngineError::Failed(_)));
    }

    #[test]
    fn catalogue_has_tool_capable_qwen35_models() {
        assert!(MODELS.iter().all(|model| model.url.contains("Qwen3.5")));
    }
}
