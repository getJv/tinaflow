mod tiny_asr;

use std::{io, path::PathBuf, process::ExitStatus};

pub use tiny_asr::TinyAsrTranscriber;

#[derive(Debug, thiserror::Error)]
pub enum TranscriptionError {
    #[error("model file I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid TinyASR model name: {0:?}")]
    InvalidModelName(String),
    #[error("no automatic download is available for {0}; install this model manually")]
    MissingCustomModel(PathBuf),
    #[error("could not load TinyASR models: {0}")]
    ModelLoad(&'static str),
    #[error("could not run {program}: {source}")]
    CommandIo {
        program: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("{program} exited unsuccessfully ({status})")]
    CommandFailed {
        program: &'static str,
        status: ExitStatus,
    },
}

pub trait Transcriber {
    fn engine_name(&self) -> &'static str;

    /// Transcribe 16 kHz mono audio with samples in `[-1.0, 1.0]`.
    fn transcribe_pcm_f32(&self, samples: &[f32]) -> Result<String, TranscriptionError>;
}

#[derive(Debug, Clone, Default)]
pub struct MockTranscriber {
    transcript: String,
}

impl MockTranscriber {
    pub fn new(transcript: impl Into<String>) -> Self {
        Self {
            transcript: transcript.into(),
        }
    }
}

impl Transcriber for MockTranscriber {
    fn engine_name(&self) -> &'static str {
        "mock"
    }

    fn transcribe_pcm_f32(&self, _samples: &[f32]) -> Result<String, TranscriptionError> {
        Ok(self.transcript.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_returns_configured_text_without_models() {
        let mock = MockTranscriber::new("An offline transcript.");
        let transcriber: &dyn Transcriber = &mock;
        assert_eq!(transcriber.engine_name(), "mock");
        assert_eq!(
            transcriber.transcribe_pcm_f32(&[0.0, 0.5]).unwrap(),
            "An offline transcript."
        );
        assert_eq!(
            MockTranscriber::default().transcribe_pcm_f32(&[]).unwrap(),
            ""
        );
    }
}
