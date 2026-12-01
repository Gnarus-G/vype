use anyhow::Result;
use clap::Parser;
use iceoryx2::prelude::*;
use log::{error, info};
use rdev::{EventType, Key, listen};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::time::Instant;
use vype_shared::TypingState;
use vype_shared::{AppConfig, PttConfig, PttEvent, PttEventType};

mod audio;
mod model;
mod resample;
mod transcriber;
mod typer;

use audio::CpalAudioSource;
use model::{get_model_path, load_prompt};
use resample::resample_to_16khz_mono;
use transcriber::WhisperTranscriber;
use typer::Typer;

#[cfg(all(feature = "cpu", any(feature = "cuda", feature = "vulkan")))]
compile_error!(
    "Features `cpu` and GPU backends are mutually exclusive. Enable exactly one of: cpu, cuda, vulkan."
);

#[cfg(all(feature = "cuda", feature = "vulkan"))]
compile_error!(
    "Features `cuda` and `vulkan` are mutually exclusive. Enable exactly one of: cpu, cuda, vulkan."
);

#[cfg(not(any(feature = "cpu", feature = "vulkan", feature = "cuda")))]
compile_error!("One transcription backend is required. Enable one of: cpu, vulkan, cuda.");

#[derive(Parser, Debug)]
#[command(name = "vyped")]
#[command(about = "Vype daemon - Audio capture, transcription, and typing")]
struct Args {
    #[arg(short = 'm', long = "model", value_name = "PATH")]
    model: Option<String>,

    #[arg(short = 's', long = "model-size", default_value = "medium", value_name = "SIZE", value_parser = ["tiny", "base", "small", "medium", "large", "turbo"])]
    model_size: String,

    #[arg(
        short = 'l',
        long = "language",
        default_value = "en",
        value_name = "LANG"
    )]
    language: String,

    #[arg(short = 'k', long = "key", default_value = "F9", value_name = "KEY")]
    key: String,

    #[arg(
        short = 'd',
        long = "max-duration",
        default_value = "30",
        value_name = "SEC"
    )]
    max_duration: u64,

    #[arg(
        short = 'p',
        long = "partial-interval",
        default_value = "2.0",
        value_name = "SECS"
    )]
    partial_interval: f64,

    /// Vocabulary prompt file (default: ~/.config/vype/prompt.txt if present)
    #[arg(long = "prompt-file", value_name = "PATH")]
    prompt_file: Option<std::path::PathBuf>,

    #[arg(short = 'v', long = "verbose")]
    verbose: bool,
}

#[derive(Debug, Clone, Copy)]
enum ControlMsg {
    Start,
    Stop,
    Partial,
    Toggle,
}

impl From<PttEventType> for ControlMsg {
    fn from(value: PttEventType) -> Self {
        match value {
            PttEventType::StartRecording => ControlMsg::Start,
            PttEventType::StopRecording => ControlMsg::Stop,
            PttEventType::PartialTranscribe => ControlMsg::Partial,
            PttEventType::ToggleRecording => ControlMsg::Toggle,
        }
    }
}

fn parse_ptt_key(key: &str) -> Key {
    match key.to_uppercase().as_str() {
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        _ => Key::F9,
    }
}

fn notify(title: &str, body: &str) {
    if let Err(e) = notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .timeout(2000)
        .show()
    {
        error!("Failed to show notification: {}", e);
    }
}

fn process_stop(
    typing_state: &mut TypingState,
    audio_source: &mut CpalAudioSource,
    transcriber: &WhisperTranscriber,
    typer: &Typer,
) -> Result<()> {
    let samples = audio_source.stop();
    info!("Recording stopped. Samples: {}", samples.len());

    if samples.is_empty() {
        typing_state.clear();
        return Ok(());
    }

    let resampled = resample_to_16khz_mono(
        &samples,
        audio_source.sample_rate(),
        audio_source.channels(),
    );
    info!(
        "Resampled from {}Hz to 16kHz: {} -> {} samples",
        audio_source.sample_rate(),
        samples.len(),
        resampled.len()
    );

    match transcriber.transcribe(&resampled) {
        Ok(text) => {
            info!("Transcribed: {}", text);
            if !text.is_empty() {
                let ops = typing_state.transition(&text);
                typer.execute(&ops)?;
            }
        }
        Err(e) => {
            error!("Transcription error: {}", e);
            typing_state.clear();
        }
    }

    Ok(())
}

fn process_partial(
    typing_state: &mut TypingState,
    audio_source: &mut CpalAudioSource,
    transcriber: &WhisperTranscriber,
    typer: &Typer,
) -> Result<()> {
    let samples = audio_source.get_current_samples();
    if samples.is_empty() {
        return Ok(());
    }

    let resampled = resample_to_16khz_mono(
        &samples,
        audio_source.sample_rate(),
        audio_source.channels(),
    );

    match transcriber.transcribe(&resampled) {
        Ok(text) => {
            if !text.is_empty() {
                info!("Partial transcription: {}", text);
                let ops = typing_state.transition(&text);
                typer.execute(&ops)?;
            }
        }
        Err(e) => error!("Partial transcription error: {}", e),
    }

    Ok(())
}

fn handle_control_msg(
    msg: ControlMsg,
    is_recording: &Arc<AtomicBool>,
    recording_started_at: &mut Option<Instant>,
    typing_state: &mut TypingState,
    audio_source: &mut CpalAudioSource,
    transcriber: &WhisperTranscriber,
    typer: &Typer,
) -> Result<()> {
    match msg {
        ControlMsg::Start => {
            if !is_recording.load(Ordering::SeqCst) {
                is_recording.store(true, Ordering::SeqCst);
                *recording_started_at = Some(Instant::now());
                typing_state.clear();
                audio_source.start()?;
                info!("Recording started");
                notify("Vype", "Recording started");
            }
        }
        ControlMsg::Stop => {
            if is_recording.load(Ordering::SeqCst) {
                is_recording.store(false, Ordering::SeqCst);
                *recording_started_at = None;
                process_stop(typing_state, audio_source, transcriber, typer)?;
                notify("Vype", "Recording stopped");
            }
        }
        ControlMsg::Partial => {
            if is_recording.load(Ordering::SeqCst) {
                process_partial(typing_state, audio_source, transcriber, typer)?;
            }
        }
        ControlMsg::Toggle => {
            if is_recording.load(Ordering::SeqCst) {
                is_recording.store(false, Ordering::SeqCst);
                *recording_started_at = None;
                process_stop(typing_state, audio_source, transcriber, typer)?;
                notify("Vype", "Recording stopped");
            } else {
                is_recording.store(true, Ordering::SeqCst);
                *recording_started_at = Some(Instant::now());
                typing_state.clear();
                audio_source.start()?;
                info!("Recording started (toggle)");
                notify("Vype", "Recording started");
            }
        }
    }

    Ok(())
}

/// Polls the IPC subscriber on its own thread so vypec commands are received
/// while the main loop is busy transcribing. vypec exits ~75ms after sending,
/// and a sample not received by then is lost.
fn spawn_ipc_listener(
    control_tx: std::sync::mpsc::Sender<ControlMsg>,
    running: Arc<AtomicBool>,
) -> Result<()> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    std::thread::spawn(move || {
        // iceoryx2 `ipc` ports are not Send, so they are created on this thread.
        let setup = || -> Result<_> {
            let node = NodeBuilder::new()
                .name(&"vyped".try_into()?)
                .create::<ipc::Service>()?;
            let service = node
                .service_builder(&"vype/ptt_events".try_into()?)
                .publish_subscribe::<PttEvent>()
                .max_publishers(8)
                .max_subscribers(4)
                .open_or_create()?;
            let subscriber = service.subscriber_builder().create()?;
            Ok((node, service, subscriber))
        };
        let (_node, _service, subscriber) = match setup() {
            Ok(ports) => {
                let _ = ready_tx.send(Ok(()));
                ports
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };

        while running.load(Ordering::SeqCst) {
            loop {
                match subscriber.receive() {
                    Ok(Some(sample)) => {
                        let _ = control_tx.send(sample.event_type.into());
                    }
                    Ok(None) => break,
                    Err(e) => {
                        error!("IPC receive failed: {:?}", e);
                        std::process::exit(1);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    ready_rx.recv()?
}

fn main() -> Result<()> {
    let args = Args::parse();

    env_logger::Builder::from_default_env()
        .filter_level(if args.verbose {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        })
        .init();

    let config = AppConfig {
        model: args.model,
        model_size: args.model_size,
        language: args.language,
        ptt: PttConfig {
            key: args.key,
            max_duration: args.max_duration,
            partial_interval: args.partial_interval,
        },
    };

    info!(
        "Starting vyped daemon with model size {} and PTT key {}",
        config.model_size, config.ptt.key
    );
    info!(
        "Max recording duration: {}s, partial interval: {}s",
        config.ptt.max_duration, config.ptt.partial_interval
    );
    info!("Press Ctrl+C to exit.");

    let running = Arc::new(AtomicBool::new(true));
    let is_recording = Arc::new(AtomicBool::new(false));

    let running_for_ctrlc = running.clone();
    ctrlc::set_handler(move || {
        running_for_ctrlc.store(false, Ordering::SeqCst);
    })?;

    // Before the model load, so a missing typer fails fast under systemd restarts.
    let typer = Typer::detect()?;
    info!("Typing backend: {}", typer.name());

    let (mut audio_source, transcriber) = {
        let model_path = get_model_path(config.model.as_deref(), Some(&config.model_size))?;
        let model_path_str = model_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("model path contains invalid UTF-8"))?;
        let audio_source = CpalAudioSource::new()?;
        let prompt = load_prompt(args.prompt_file.as_deref())?;
        match &prompt {
            Some((path, text)) => info!("Vocabulary prompt from {:?}: {}", path, text),
            None => info!("No vocabulary prompt"),
        }
        let transcriber = WhisperTranscriber::new(
            model_path_str,
            &config.language,
            prompt.as_ref().map(|(_, text)| text.as_str()),
        )?;
        (audio_source, transcriber)
    };

    let mut typing_state = TypingState::new();
    let mut recording_started_at: Option<Instant> = None;
    let max_recording_duration = Duration::from_secs(config.ptt.max_duration);

    let (control_tx, control_rx) = std::sync::mpsc::channel::<ControlMsg>();

    spawn_ipc_listener(control_tx.clone(), running.clone())?;

    if typer::wayland_session() {
        info!(
            "Wayland session: PTT key is not captured; bind it in the compositor to `vypec start`/`vypec stop`"
        );
    } else {
        let key = parse_ptt_key(&config.ptt.key);
        let key_tx = control_tx.clone();
        std::thread::spawn(move || {
            let key_down = Arc::new(AtomicBool::new(false));
            let key_down_cb = key_down.clone();
            if let Err(e) = listen(move |event| match event.event_type {
                EventType::KeyPress(k) if k == key => {
                    if !key_down_cb.swap(true, Ordering::SeqCst) {
                        let _ = key_tx.send(ControlMsg::Start);
                    }
                }
                EventType::KeyRelease(k) if k == key => {
                    if key_down_cb.swap(false, Ordering::SeqCst) {
                        let _ = key_tx.send(ControlMsg::Stop);
                    }
                }
                _ => {}
            }) {
                error!("Keyboard listener failed: {:?}", e);
            }
        });
    }

    let timer_tx = control_tx.clone();
    let recording_for_timer = is_recording.clone();
    let running_for_timer = running.clone();
    let partial_interval = Duration::from_secs_f64(config.ptt.partial_interval);
    std::thread::spawn(move || {
        while running_for_timer.load(Ordering::SeqCst) {
            std::thread::sleep(partial_interval);
            if recording_for_timer.load(Ordering::SeqCst) {
                let _ = timer_tx.send(ControlMsg::Partial);
            }
        }
    });

    info!("Listening for PTT key and IPC control events...");

    while running.load(Ordering::SeqCst) {
        while let Ok(msg) = control_rx.try_recv() {
            if let Err(e) = handle_control_msg(
                msg,
                &is_recording,
                &mut recording_started_at,
                &mut typing_state,
                &mut audio_source,
                &transcriber,
                &typer,
            ) {
                error!("Failed to process control message: {}", e);
            }
        }

        if is_recording.load(Ordering::SeqCst)
            && recording_started_at
                .as_ref()
                .is_some_and(|t| t.elapsed() >= max_recording_duration)
        {
            if let Err(e) = handle_control_msg(
                ControlMsg::Stop,
                &is_recording,
                &mut recording_started_at,
                &mut typing_state,
                &mut audio_source,
                &transcriber,
                &typer,
            ) {
                error!("Failed to process max-duration stop: {}", e);
            }
        }

        std::thread::sleep(Duration::from_millis(1));
    }

    info!("Shutting down vyped daemon");
    Ok(())
}
