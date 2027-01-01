use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use tinaflow_core::XdgPaths;

use crate::wav::pcm16_data;

const RECORDER_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderBackend {
    PipeWire,
    Alsa,
}

impl RecorderBackend {
    pub fn detect() -> Option<Self> {
        let path = env::var_os("PATH")?;
        let directories: Vec<_> = env::split_paths(&path).collect();
        Self::detect_in(&directories)
    }

    fn detect_in(paths: &[PathBuf]) -> Option<Self> {
        [Self::PipeWire, Self::Alsa].into_iter().find(|backend| {
            paths.iter().any(|dir| {
                dir.join(backend.program())
                    .metadata()
                    .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
            })
        })
    }

    fn program(self) -> &'static str {
        match self {
            Self::PipeWire => "pw-record",
            Self::Alsa => "arecord",
        }
    }

    fn command(self, output: &Path) -> Command {
        let mut command = Command::new(self.program());
        match self {
            Self::PipeWire => {
                command.args(["--rate", "16000", "--channels", "1", "--format", "s16"])
            }
            Self::Alsa => command.args([
                "--quiet",
                "--file-type",
                "wav",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--format",
                "S16_LE",
            ]),
        };
        command
            .arg("--")
            .arg(output)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    #[error("neither pw-record nor arecord was found on PATH")]
    NoBackend,
    #[error("invalid WAV output path: {0}")]
    InvalidPath(PathBuf),
    #[error("recording I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("{program} exited unsuccessfully ({status})")]
    RecorderFailed {
        program: &'static str,
        status: ExitStatus,
    },
    #[error("{program} timed out while {operation}")]
    Timeout {
        program: &'static str,
        operation: &'static str,
    },
}

#[derive(Debug)]
pub struct RecordingSession {
    child: Child,
    backend: RecorderBackend,
    staging: TempDir,
    output: PathBuf,
}

impl RecordingSession {
    /// Absolute paths are used as given; relative paths are under the TinaFlow audio cache.
    pub fn start(output_path: impl AsRef<Path>) -> Result<Self, RecordingError> {
        let output = output_path.as_ref();
        if output.file_name().is_none()
            || (!output.is_absolute()
                && output.components().any(|part| part == Component::ParentDir))
        {
            return Err(RecordingError::InvalidPath(output.into()));
        }
        let output = if output.is_absolute() {
            output.to_path_buf()
        } else {
            XdgPaths::from_env()?.temp_audio_dir().join(output)
        };
        let backend = RecorderBackend::detect().ok_or(RecordingError::NoBackend)?;
        Self::spawn(output, backend, |wav| backend.command(wav))
    }

    fn spawn(
        output: PathBuf,
        backend: RecorderBackend,
        command: impl FnOnce(&Path) -> Command,
    ) -> Result<Self, RecordingError> {
        let parent = output
            .parent()
            .expect("absolute output path with a file name");
        fs::create_dir_all(parent)?;
        let staging = tempfile::tempdir_in(parent)?;
        let child = command(&staging.path().join("recording.wav")).spawn()?;
        Ok(Self {
            child,
            backend,
            staging,
            output,
        })
    }

    pub fn stop(mut self) -> Result<PathBuf, RecordingError> {
        let wav = self.staging.path().join("recording.wav");
        let (status, interrupted) = self.stop_recorder(&wav)?;
        // Older arecord versions report exit 1 even after finalizing the WAV on SIGINT.
        let alsa_finalized = interrupted
            && self.backend == RecorderBackend::Alsa
            && status.code() == Some(1)
            && fs::read(&wav).is_ok_and(|bytes| pcm16_data(&bytes).is_ok());
        if !status.success() && !alsa_finalized {
            return Err(RecordingError::RecorderFailed {
                program: self.backend.program(),
                status,
            });
        }
        fs::rename(wav, &self.output)?;
        Ok(std::mem::take(&mut self.output))
    }

    fn stop_recorder(&mut self, wav: &Path) -> Result<(ExitStatus, bool), RecordingError> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok((status, false));
            }
            match fs::metadata(wav) {
                Ok(info) if info.len() >= 44 => break,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if started.elapsed() >= RECORDER_TIMEOUT {
                return Err(self.timeout("starting"));
            }
            thread::sleep(POLL_INTERVAL);
        }

        // The child has not been reaped, so its PID cannot have been reused.
        let interrupted = unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGINT) } == 0;
        if !interrupted {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error.into());
            }
        }
        let stopping = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok((status, interrupted));
            }
            if stopping.elapsed() >= RECORDER_TIMEOUT {
                return Err(self.timeout("stopping"));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn timeout(&self, operation: &'static str) -> RecordingError {
        RecordingError::Timeout {
            program: self.backend.program(),
            operation,
        }
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn detects_executable_backends_and_prefers_pipewire() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let path = [first.path().to_owned(), second.path().to_owned()];
        assert_eq!(RecorderBackend::detect_in(&path), None);

        let alsa = first.path().join("arecord");
        let pw = second.path().join("pw-record");
        fs::write(&alsa, []).unwrap();
        fs::write(&pw, []).unwrap();
        fs::set_permissions(&alsa, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&pw, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            RecorderBackend::detect_in(&path),
            Some(RecorderBackend::Alsa)
        );

        fs::set_permissions(&pw, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            RecorderBackend::detect_in(&path),
            Some(RecorderBackend::PipeWire)
        );
    }

    #[test]
    fn commands_request_mono_pcm16_at_16khz() {
        let wav = Path::new("/cache/audio/capture.wav");
        for (backend, expected) in [
            (
                RecorderBackend::PipeWire,
                "--rate 16000 --channels 1 --format s16",
            ),
            (
                RecorderBackend::Alsa,
                "--quiet --file-type wav --rate 16000 --channels 1 --format S16_LE",
            ),
        ] {
            let command = backend.command(wav);
            assert_eq!(command.get_program(), backend.program());
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                expected
                    .split_whitespace()
                    .map(OsStr::new)
                    .chain([OsStr::new("--"), wav.as_os_str()])
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn stop_waits_for_the_recorder_to_finalize_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("audio/capture.wav");
        let session = RecordingSession::spawn(output.clone(), RecorderBackend::PipeWire, |wav| {
            let mut command = Command::new("sh");
            command.args(["-c", "trap 'printf final >> \"$1\"; exit 0' INT; printf %044d 0 > \"$1\"; while :; do sleep 0.01; done", "recorder"]).arg(wav);
            command
        }).unwrap();
        assert!(!output.exists());
        assert_eq!(session.stop().unwrap(), output);
        assert!(fs::read(output).unwrap().ends_with(b"final"));
    }

    #[test]
    fn stop_propagates_recorder_failure_without_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("capture.wav");
        let session = RecordingSession::spawn(output.clone(), RecorderBackend::Alsa, |_| {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 1"]);
            command
        })
        .unwrap();
        assert!(matches!(
            session.stop(),
            Err(RecordingError::RecorderFailed { .. })
        ));
        assert!(!output.exists());
    }

    #[test]
    fn stop_accepts_alsa_exit_one_only_with_finalized_audio() {
        let dir = tempfile::tempdir().unwrap();
        for valid in [true, false] {
            let fixture = dir.path().join("input.wav");
            let mut header = *b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\0\0\0";
            if !valid {
                header[7] = 0x80;
                header[43] = 0x80;
            }
            fs::write(&fixture, header).unwrap();
            let output = dir.path().join(format!("capture-{valid}.wav"));
            let session = RecordingSession::spawn(output.clone(), RecorderBackend::Alsa, |wav| {
                let mut command = Command::new("sh");
                command
                    .args([
                        "-c",
                        "trap 'exit 1' INT; mv \"$2\" \"$1\"; while :; do sleep 0.01; done",
                        "recorder",
                    ])
                    .arg(wav)
                    .arg(fixture);
                command
            })
            .unwrap();
            assert_eq!(session.stop().is_ok(), valid);
            assert_eq!(output.exists(), valid);
        }
    }
}
