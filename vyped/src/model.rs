use anyhow::Result;
use hf_hub::api::sync::Api;
use std::path::{Path, PathBuf};

const DEFAULT_MODEL_SIZE: &str = "medium";

pub fn get_model_path(custom_path: Option<&str>, model_size: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = custom_path {
        return Ok(PathBuf::from(path));
    }

    let size = model_size.unwrap_or(DEFAULT_MODEL_SIZE);
    let model_filename = model_filename_for_size(size);

    let config_dir = dirs::config_dir()
        .ok_or_else(|| anyhow::anyhow!("Could not determine config directory"))?
        .join("vype");

    std::fs::create_dir_all(&config_dir)?;

    let model_path = config_dir.join(&model_filename);

    if !model_path.exists() {
        log::info!(
            "Downloading whisper model {} to {:?}...",
            model_filename,
            model_path
        );
        let api = Api::new()?;
        let repo = api.model("ggerganov/whisper.cpp".to_string());
        let downloaded = repo.get(&model_filename)?;
        std::fs::copy(downloaded, &model_path)?;
        log::info!("Model downloaded successfully.");
    }

    Ok(model_path)
}

fn model_filename_for_size(size: &str) -> String {
    match size {
        "tiny" => "ggml-tiny.en.bin".to_string(),
        "base" => "ggml-base.en.bin".to_string(),
        "small" => "ggml-small.en.bin".to_string(),
        "medium" => "ggml-medium.en.bin".to_string(),
        "large" => "ggml-large-v3.bin".to_string(),
        "turbo" => "ggml-large-v3-turbo-q8_0.bin".to_string(),
        _ => "ggml-small.en.bin".to_string(),
    }
}

/// Loads the vocabulary prompt: the given file (must exist), else
/// `<config dir>/vype/prompt.txt` when present. Blank files mean no prompt.
pub fn load_prompt(custom_path: Option<&Path>) -> Result<Option<(PathBuf, String)>> {
    let path = match custom_path {
        Some(path) => path.to_path_buf(),
        None => match dirs::config_dir() {
            Some(dir) => dir.join("vype").join("prompt.txt"),
            None => return Ok(None),
        },
    };
    read_prompt(&path, custom_path.is_some())
}

fn read_prompt(path: &Path, required: bool) -> Result<Option<(PathBuf, String)>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if !required && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(anyhow::anyhow!(
                "Failed to read prompt file {:?}: {}",
                path,
                e
            ));
        }
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok((!text.is_empty()).then(|| (path.to_path_buf(), text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("vype-{}-{}", std::process::id(), name));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn missing_default_prompt_is_none() {
        let path = std::env::temp_dir().join("vype-no-such-prompt.txt");
        assert!(read_prompt(&path, false).unwrap().is_none());
    }

    #[test]
    fn missing_explicit_prompt_is_an_error() {
        let path = std::env::temp_dir().join("vype-no-such-prompt.txt");
        assert!(read_prompt(&path, true).is_err());
    }

    #[test]
    fn prompt_whitespace_is_collapsed() {
        let path = temp_file("prompt.txt", "  Hyprland, Rust,\n  WebSocket.\n");
        let (_, text) = read_prompt(&path, true).unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(text, "Hyprland, Rust, WebSocket.");
    }

    #[test]
    fn blank_prompt_is_none() {
        let path = temp_file("blank.txt", " \n\t\n");
        let prompt = read_prompt(&path, true).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(prompt.is_none());
    }
}
