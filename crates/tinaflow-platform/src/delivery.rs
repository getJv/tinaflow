use std::{
    io::Write,
    process::{Command, Stdio},
};

use tinaflow_core::DeliveryStatus;

use crate::{check_status, PlatformEnv, PlatformError, SessionType};

pub fn copy_to_clipboard(env: &PlatformEnv, text: &str) -> Result<(), PlatformError> {
    copy_with(env.session, text, run)
}

fn copy_with(
    session: SessionType,
    text: &str,
    mut run: impl FnMut(&'static str, &[&str], Option<&str>) -> Result<(), PlatformError>,
) -> Result<(), PlatformError> {
    match session {
        SessionType::Wayland => run("wl-copy", &[], Some(text)),
        SessionType::X11 => run("xclip", &["-selection", "clipboard"], Some(text))
            .or_else(|_| run("xsel", &["--clipboard", "--input"], Some(text))),
        SessionType::Unknown => Err(PlatformError::UnknownSession),
    }
}

pub fn type_text_at_cursor(env: &PlatformEnv, text: &str) -> Result<(), PlatformError> {
    type_with(env.session, text, run)
}

fn type_with(
    session: SessionType,
    text: &str,
    run: impl FnOnce(&'static str, &[&str], Option<&str>) -> Result<(), PlatformError>,
) -> Result<(), PlatformError> {
    match session {
        SessionType::Wayland => run("wtype", &["--", text], None),
        SessionType::X11 => run(
            "xdotool",
            &["type", "--clearmodifiers", "--delay", "0", "--", text],
            None,
        ),
        SessionType::Unknown => Err(PlatformError::UnknownSession),
    }
}

fn run(program: &'static str, args: &[&str], input: Option<&str>) -> Result<(), PlatformError> {
    let io_error = |source| PlatformError::CommandIo { program, source };
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command.spawn().map_err(io_error)?;
    let written = if let Some(text) = input {
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(text.as_bytes())
    } else {
        Ok(())
    };
    let status = child.wait().map_err(io_error)?;
    check_status(program, status)?;
    written.map_err(io_error)
}

pub fn deliver_text(env: &PlatformEnv, text: &str, auto_copy: bool) -> DeliveryStatus {
    deliver_with(
        auto_copy,
        || type_text_at_cursor(env, text),
        || copy_to_clipboard(env, text),
    )
}

fn deliver_with(
    auto_copy: bool,
    insert: impl FnOnce() -> Result<(), PlatformError>,
    copy: impl FnOnce() -> Result<(), PlatformError>,
) -> DeliveryStatus {
    match insert() {
        Ok(()) => DeliveryStatus::InsertedAtCursor,
        Err(error) => {
            tracing::warn!(%error, "could not type text at the cursor");
            if auto_copy {
                if let Err(error) = copy() {
                    tracing::warn!(%error, "could not copy text to the clipboard");
                }
            }
            DeliveryStatus::SavedForCopy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_text_as_an_argument_only_for_typing() {
        for (session, program, args) in [
            (SessionType::Wayland, "wtype", &["--", "--a\nb"][..]),
            (
                SessionType::X11,
                "xdotool",
                &["type", "--clearmodifiers", "--delay", "0", "--", "--a\nb"][..],
            ),
        ] {
            type_with(session, "--a\nb", |actual_program, actual_args, input| {
                assert_eq!((actual_program, actual_args, input), (program, args, None));
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn pipes_clipboard_text_and_retries_x11_with_xsel() {
        let mut calls = Vec::new();
        copy_with(SessionType::X11, "café\n", |program, args, input| {
            assert_eq!(input, Some("café\n"));
            calls.push(program);
            if program == "xclip" {
                assert_eq!(args, ["-selection", "clipboard"]);
                Err(PlatformError::CommandIo {
                    program,
                    source: std::io::ErrorKind::NotFound.into(),
                })
            } else {
                assert_eq!(args, ["--clipboard", "--input"]);
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(calls, ["xclip", "xsel"]);
        copy_with(SessionType::Wayland, "", |program, args, input| {
            assert_eq!((program, args, input), ("wl-copy", &[][..], Some("")));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn unknown_sessions_cannot_deliver_to_the_desktop() {
        assert!(matches!(
            type_with(SessionType::Unknown, "", |_, _, _| unreachable!()),
            Err(PlatformError::UnknownSession)
        ));
        assert!(matches!(
            copy_with(SessionType::Unknown, "", |_, _, _| unreachable!()),
            Err(PlatformError::UnknownSession)
        ));
    }

    #[test]
    fn copies_only_if_insertion_fails_and_auto_copy_is_enabled() {
        let failure = || Err(PlatformError::UnknownSession);
        assert_eq!(
            deliver_with(true, || Ok(()), || unreachable!()),
            DeliveryStatus::InsertedAtCursor
        );
        assert_eq!(
            deliver_with(false, failure, || unreachable!()),
            DeliveryStatus::SavedForCopy
        );
        for result in [Ok(()), failure()] {
            let mut copied = false;
            let status = deliver_with(true, failure, || {
                copied = true;
                result
            });
            assert_eq!(status, DeliveryStatus::SavedForCopy);
            assert!(copied);
        }
    }
}
