use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tinaflow_core::{SttConfig, XdgPaths};
use tinyasr::{Event, Files, Models, Options, Session, Word};

use crate::{Transcriber, TranscriptionError};

const DEFAULT_MODEL: &str = "en-es-it-pt";
const ASR_URL: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/en-es-it-pt.tzf.gz";
const VAD_URL: &str =
    "https://raw.githubusercontent.com/snakers4/silero-vad/v6.0/src/silero_vad/data/silero_vad.onnx";

#[derive(Debug, Clone)]
pub struct TinyAsrTranscriber {
    model_name: String,
    language: String,
    asr_path: PathBuf,
    vad_path: PathBuf,
}

impl TinyAsrTranscriber {
    pub fn new(config: &SttConfig, paths: &XdgPaths) -> Result<Self, TranscriptionError> {
        let name = &config.model_name;
        if matches!(name.as_str(), "" | "." | "..") || name.contains(['/', '\0']) {
            return Err(TranscriptionError::InvalidModelName(name.clone()));
        }

        let dir = paths.models_dir();
        Ok(Self {
            model_name: name.clone(),
            language: config.language.clone(),
            asr_path: dir.join(format!("{name}.tzf")),
            vad_path: dir.join("silero_vad.onnx"),
        })
    }

    pub fn is_multilingual(&self) -> bool {
        self.language == "auto"
    }

    pub fn asr_model_path(&self) -> &Path {
        &self.asr_path
    }

    pub fn vad_model_path(&self) -> &Path {
        &self.vad_path
    }

    pub fn ensure_models_downloaded(&self) -> Result<(), TranscriptionError> {
        self.ensure_models(ASR_URL, VAD_URL)
    }

    fn ensure_models(&self, asr_url: &str, vad_url: &str) -> Result<(), TranscriptionError> {
        if model_missing(&self.asr_path)? {
            if self.model_name != DEFAULT_MODEL {
                return Err(TranscriptionError::MissingCustomModel(
                    self.asr_path.clone(),
                ));
            }
            download(asr_url, &self.asr_path, true)?;
        }
        if model_missing(&self.vad_path)? {
            download(vad_url, &self.vad_path, false)?;
        }
        Ok(())
    }
}

impl Transcriber for TinyAsrTranscriber {
    fn engine_name(&self) -> &'static str {
        "tiny_asr"
    }

    fn transcribe_pcm_f32(&self, samples: &[f32]) -> Result<String, TranscriptionError> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        self.ensure_models_downloaded()?;
        let asr = fs::read(&self.asr_path)?;
        let vad = fs::read(&self.vad_path)?;
        let models = Models::load(Files {
            asr: &asr,
            vad: &vad,
        })
        .map_err(TranscriptionError::ModelLoad)?;

        let language = [self.language.as_str()];
        let languages: &[_] = if self.is_multilingual() {
            &[]
        } else {
            &language
        };
        let mut session = Session::new(&models, languages, Options::default());
        Ok(collect_transcript(
            session.push(samples).into_iter().chain(session.finish()),
        ))
    }
}

fn model_missing(path: &Path) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(info) if info.is_file() => Ok(false),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("not a model file: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn download(url: &str, destination: &Path, gzip: bool) -> Result<(), TranscriptionError> {
    let parent = destination
        .parent()
        .expect("model path has a parent directory");
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    let downloaded = staging.path().join("download");
    run(
        "curl",
        Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--output",
            ])
            .arg(&downloaded)
            .arg(url),
    )?;
    if gzip {
        let extracted = staging.path().join("extracted");
        run(
            "gzip",
            Command::new("gzip")
                .arg("-dc")
                .arg(&downloaded)
                .stdout(Stdio::from(fs::File::create(&extracted)?)),
        )?;
        fs::rename(extracted, destination)?;
    } else {
        fs::rename(downloaded, destination)?;
    }
    Ok(())
}

fn run(program: &'static str, command: &mut Command) -> Result<(), TranscriptionError> {
    let status = command
        .status()
        .map_err(|source| TranscriptionError::CommandIo { program, source })?;
    if status.success() {
        Ok(())
    } else {
        Err(TranscriptionError::CommandFailed { program, status })
    }
}

fn collect_transcript(events: impl IntoIterator<Item = Event>) -> String {
    let mut transcript = String::new();
    for event in events {
        match event {
            Event::Commit(words) => append_words(&mut transcript, words),
            Event::Replace(words) => {
                transcript.clear();
                append_words(&mut transcript, words);
            }
            Event::Language(language) => tracing::debug!(%language, "TinyASR detected language"),
            Event::Partial { .. } | Event::Eou { .. } => {}
        }
    }
    transcript
}

fn append_words(transcript: &mut String, words: Vec<Word>) {
    for word in words {
        if word.text.is_empty() {
            continue;
        }
        if !word.join && !transcript.is_empty() {
            transcript.push(' ');
        }
        transcript.push_str(&word.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(dir: &Path) -> XdgPaths {
        XdgPaths::from_base_dirs(dir, None, Some(dir.join("data")), None, None).unwrap()
    }

    fn word(text: &str, join: bool) -> Word {
        Word {
            text: text.into(),
            start: 0.0,
            end: 0.0,
            join,
        }
    }

    #[test]
    fn resolves_models_and_auto_language_from_config() {
        let paths = test_paths(Path::new("/home/test"));
        let default = TinyAsrTranscriber::new(&SttConfig::default(), &paths).unwrap();
        assert_eq!(default.engine_name(), "tiny_asr");
        assert!(default.is_multilingual());
        assert_eq!(
            default.asr_model_path(),
            paths.models_dir().join("en-es-it-pt.tzf")
        );
        assert_eq!(
            default.vad_model_path(),
            paths.models_dir().join("silero_vad.onnx")
        );

        let config = SttConfig {
            model_name: "custom".into(),
            language: "pt".into(),
            ..SttConfig::default()
        };
        let custom = TinyAsrTranscriber::new(&config, &paths).unwrap();
        assert!(!custom.is_multilingual());
        assert_eq!(
            custom.asr_model_path(),
            paths.models_dir().join("custom.tzf")
        );
    }

    #[test]
    fn rejects_invalid_model_names_and_reports_missing_custom_models() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let mut config = SttConfig {
            model_name: "../custom".into(),
            ..SttConfig::default()
        };
        assert!(matches!(
            TinyAsrTranscriber::new(&config, &paths),
            Err(TranscriptionError::InvalidModelName(_))
        ));

        config.model_name = "custom".into();
        let custom = TinyAsrTranscriber::new(&config, &paths).unwrap();
        assert!(matches!(
            custom.ensure_models_downloaded(),
            Err(TranscriptionError::MissingCustomModel(path)) if path == custom.asr_model_path()
        ));
        assert_eq!(custom.transcribe_pcm_f32(&[]).unwrap(), "");
        assert!(!paths.models_dir().exists());
    }

    #[test]
    fn uses_existing_models_and_reports_model_load_errors() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let transcriber = TinyAsrTranscriber::new(&SttConfig::default(), &paths).unwrap();
        fs::create_dir_all(paths.models_dir()).unwrap();
        fs::write(transcriber.asr_model_path(), b"invalid ASR").unwrap();
        fs::write(transcriber.vad_model_path(), b"invalid VAD").unwrap();
        transcriber.ensure_models("unused", "unused").unwrap();
        assert!(matches!(
            transcriber.transcribe_pcm_f32(&[0.0]),
            Err(TranscriptionError::ModelLoad(_))
        ));
    }

    #[test]
    fn commits_words_with_spacing_across_events() {
        let events = [
            Event::Partial {
                open: vec![word("Ignore", false)],
                tail: vec![],
            },
            Event::Language("en".into()),
            Event::Commit(vec![word("Hello", false)]),
            Event::Commit(vec![word(",", true), word("world", false), word("!", true)]),
        ];
        assert_eq!(collect_transcript(events), "Hello, world!");
    }

    #[test]
    fn replacement_overwrites_committed_words() {
        let events = [
            Event::Commit(vec![word("old", false)]),
            Event::Replace(vec![word("新", true), word("文", true)]),
            Event::Commit(vec![word("!", true), word("Done.", false)]),
        ];
        assert_eq!(collect_transcript(events), "新文! Done.");
        assert_eq!(
            collect_transcript([Event::Commit(vec![word("", false)])]),
            ""
        );
        assert_eq!(collect_transcript([]), "");
    }
}
