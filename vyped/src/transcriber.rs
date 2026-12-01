use anyhow::Result;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Whisper keeps at most n_text_ctx / 2 prompt tokens (224 for every
/// released model), dropping the oldest.
const MAX_PROMPT_TOKENS: usize = 224;

pub struct WhisperTranscriber {
    ctx: WhisperContext,
    language: String,
    prompt_tokens: Vec<std::ffi::c_int>,
}

impl WhisperTranscriber {
    /// `prompt` biases decoding toward its words and style (e.g. jargon).
    pub fn new(model_path: &str, language: &str, prompt: Option<&str>) -> Result<Self> {
        let mut ctx_params = WhisperContextParameters::default();
        // Faster on GPU backends; measured ~20-25% slower on the CPU backend.
        ctx_params.flash_attn(!cfg!(feature = "cpu"));
        let ctx = WhisperContext::new_with_params(model_path, ctx_params)
            .map_err(|e| anyhow::anyhow!("Failed to load model: {}", e))?;
        let prompt_tokens = match prompt {
            Some(text) => ctx
                // Every token covers at least one byte, so this buffer cannot
                // overflow (whisper-rs mishandles the overflow return value).
                .tokenize(text, text.len())
                .map_err(|e| anyhow::anyhow!("Failed to tokenize prompt: {}", e))?,
            None => Vec::new(),
        };
        if prompt_tokens.len() > MAX_PROMPT_TOKENS {
            log::warn!(
                "Prompt is {} tokens; whisper only uses the last {}",
                prompt_tokens.len(),
                MAX_PROMPT_TOKENS
            );
        }
        Ok(Self {
            ctx,
            language: language.to_string(),
            prompt_tokens,
        })
    }

    pub fn transcribe(&self, audio: &[f32]) -> Result<String> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(&self.language));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_single_segment(true);
        if !self.prompt_tokens.is_empty() {
            params.set_tokens(&self.prompt_tokens);
        }

        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| anyhow::anyhow!("Failed to create state: {}", e))?;

        state
            .full(params, audio)
            .map_err(|e| anyhow::anyhow!("Transcription failed: {}", e))?;

        let mut result = String::new();
        for segment in state.as_iter() {
            if let Ok(text) = segment.to_str() {
                result.push_str(text);
            }
        }

        Ok(result.trim().to_string())
    }
}
