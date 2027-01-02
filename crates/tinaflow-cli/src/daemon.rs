use std::{
    sync::mpsc as std_mpsc,
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use tempfile::TempDir;
use tinaflow_audio::{read_wav_pcm_f32, RecordingSession};
use tinaflow_core::{
    Config, DeliveryStatus, DictationEvent, DictationState, HistoryEntry, HistoryStore, XdgPaths,
};
use tinaflow_platform::{deliver_text, PlatformEnv};
use tinaflow_stt::{TinyAsrTranscriber, Transcriber};
use tinaflow_tray::{update_state, TinaflowTray, TrayAction};
use tinaflow_ui_cosmic::{NativeDialogFrontend, UiFrontend};
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::mpsc,
    task::JoinSet,
};
use uuid::Uuid;

use crate::{
    ipc::{self, DictationMethod, Request},
    setup, Result,
};

pub async fn run(paths: XdgPaths, platform: PlatformEnv) -> Result<()> {
    tinaflow_core::init_tracing("info")?;
    tinaflow_ui_cosmic::prewarm_popovers();
    let (config, transcriber) = setup::prepare(&paths, platform)?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let (requests, mut incoming) = mpsc::channel(32);
    let (tray_actions, tray_incoming) = std_mpsc::channel();
    let mut dictation = Dictation::new(paths.clone(), platform, config, transcriber);
    let _connection = ipc::serve(requests.clone()).await?;
    let tray = match TinaflowTray::spawn(dictation.state, tray_actions).await {
        Ok(tray) => {
            thread::spawn(move || {
                for action in tray_incoming {
                    if requests.blocking_send(Request::Open(action)).is_err() {
                        break;
                    }
                }
            });
            Some(tray)
        }
        Err(error) => {
            tracing::warn!(%error, "could not start the Tinaflow tray");
            None
        }
    };
    let frontend = NativeDialogFrontend::new(paths, platform);
    let mut dialogs = JoinSet::new();
    let mut uninstalling = false;
    tracing::info!("Tinaflow daemon is running");
    loop {
        if uninstalling && dialogs.is_empty() && dictation.jobs.is_empty() {
            let frontend = frontend.clone();
            dialogs.spawn_blocking(move || open_dialog(&frontend, TrayAction::Uninstall));
        }
        let previous = dictation.state;
        tokio::select! {
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            Some(result) = dictation.jobs.join_next() => {
                let event = match result {
                    Ok(Ok(())) => DictationEvent::TranscriptionFinished,
                    failure => {
                        log_failure(failure, "transcription failed");
                        DictationEvent::TranscriptionFailed
                    }
                };
                dictation.state = dictation.transition(event);
            }
            Some(result) = dialogs.join_next() => {
                uninstalling = false;
                if matches!(result, Ok(Ok(true))) {
                    break;
                }
                log_failure(result, "could not open Tinaflow dialog");
            }
            Some(request) = incoming.recv() => match request {
                Request::Shutdown => break,
                Request::Dictation(method, reply) => {
                    let response = if uninstalling && !matches!(method, DictationMethod::Status) {
                        Err("Tinaflow is uninstalling.".into())
                    } else {
                        dictation.request(method).map_err(|error| error.to_string())
                    };
                    let _ = reply.send(response);
                }
                Request::Open(TrayAction::Uninstall) if dialogs.is_empty() => uninstalling = true,
                Request::Open(action) if dialogs.is_empty() && !uninstalling => {
                    let frontend = frontend.clone();
                    dialogs.spawn_blocking(move || open_dialog(&frontend, action));
                }
                Request::Open(_) => {}
            }
        }
        if previous != dictation.state {
            if let Some(tray) = &tray {
                update_state(tray, dictation.state).await;
            }
        }
    }
    incoming.close();
    frontend.cancel_dialogs();
    drop(dictation);
    if let Some(tray) = tray {
        tray.shutdown().await;
    }
    while let Some(result) = dialogs.join_next().await {
        log_failure(result, "could not close Tinaflow dialog");
    }
    Ok(())
}

fn open_dialog(frontend: &impl UiFrontend, action: TrayAction) -> Result<bool> {
    match action {
        TrayAction::ConfigureHotkey => frontend.open_hotkey_settings()?,
        TrayAction::OpenHistory => frontend.open_history()?,
        TrayAction::Uninstall => return Ok(frontend.open_uninstall()?),
    }
    Ok(false)
}

fn log_failure<T>(result: std::result::Result<Result<T>, tokio::task::JoinError>, message: &str) {
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::error!(%error, "{message}"),
        Err(error) => tracing::error!(%error, "{message}"),
    }
}

struct Dictation {
    paths: XdgPaths,
    platform: PlatformEnv,
    config: Config,
    transcriber: TinyAsrTranscriber,
    state: DictationState,
    recording: Option<(RecordingSession, TempDir)>,
    jobs: JoinSet<Result<()>>,
}

impl Dictation {
    fn new(
        paths: XdgPaths,
        platform: PlatformEnv,
        config: Config,
        transcriber: TinyAsrTranscriber,
    ) -> Self {
        Self {
            paths,
            platform,
            config,
            transcriber,
            state: DictationState::Idle,
            recording: None,
            jobs: JoinSet::new(),
        }
    }

    fn transition(&self, event: DictationEvent) -> DictationState {
        self.state
            .transition(event, self.config.confirm_stop_with_enter)
    }

    fn request(&mut self, method: DictationMethod) -> Result<&'static str> {
        let next = match method {
            DictationMethod::Toggle => self.transition(DictationEvent::HotkeyPressed),
            DictationMethod::Stop => self.transition(DictationEvent::EnterPressed),
            DictationMethod::Status => self.state,
        };
        match (self.state, next) {
            (DictationState::Idle, DictationState::Recording) => {
                let directory = tempfile::tempdir_in(self.paths.temp_audio_dir())?;
                let session = RecordingSession::start(directory.path().join("dictation.wav"))?;
                self.recording = Some((session, directory));
            }
            (DictationState::Recording, DictationState::Transcribing) => {
                let (session, directory) = self.recording.take().expect("active recording");
                let transcriber = self.transcriber.clone();
                let store = HistoryStore::new(self.paths.history_file(), self.config.history_limit);
                let language = self.config.stt.language.clone();
                let platform = self.platform;
                let auto_copy = self.config.auto_copy_on_focus_failure;
                self.jobs.spawn_blocking(move || {
                    let _directory = directory;
                    let wav = session.stop()?;
                    let samples = read_wav_pcm_f32(wav)?;
                    transcribe_and_save(&transcriber, &samples, &store, &language, |text| {
                        deliver_text(&platform, text, auto_copy)
                    })
                });
            }
            _ => {}
        }
        self.state = next;
        Ok(match self.state {
            DictationState::Idle => "Idle",
            DictationState::Recording => "Recording",
            DictationState::Transcribing => "Transcribing",
        })
    }
}

fn transcribe_and_save(
    transcriber: &impl Transcriber,
    samples: &[f32],
    store: &HistoryStore,
    language: &str,
    deliver: impl FnOnce(&str) -> DeliveryStatus,
) -> Result<()> {
    let transcript = transcriber.transcribe_pcm_f32(samples)?;
    let text = transcript.trim();
    if text.is_empty() {
        return Ok(());
    }
    let timestamp_unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    store.append(HistoryEntry {
        id: Uuid::new_v4().to_string(),
        timestamp_unix,
        delivery: deliver(text),
        text: text.into(),
        language: language.into(),
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tinaflow_stt::MockTranscriber;

    use super::*;

    #[test]
    fn transcript_delivery_result_is_saved_for_history_and_copy() {
        let directory = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(directory.path().join("history.json"), 10);
        transcribe_and_save(
            &MockTranscriber::new(" Hello world. "),
            &[0.0],
            &store,
            "en",
            |text| {
                assert_eq!(text, "Hello world.");
                DeliveryStatus::SavedForCopy
            },
        )
        .unwrap();
        transcribe_and_save(&MockTranscriber::new(" "), &[], &store, "en", |_| {
            panic!("empty transcripts should not be delivered")
        })
        .unwrap();
        let history = store.load().unwrap();
        assert_eq!(history.len(), 1);
        assert!(!history[0].id.is_empty());
        assert_eq!(history[0].text, "Hello world.");
        assert_eq!(history[0].language, "en");
        assert_eq!(history[0].delivery, DeliveryStatus::SavedForCopy);
    }
}
