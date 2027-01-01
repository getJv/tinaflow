mod delivery;
mod desktop;
mod hotkey;
mod installation;

pub use delivery::{copy_to_clipboard, deliver_text, type_text_at_cursor};
pub use desktop::{DesktopEnvironment, PlatformEnv, SessionType};
pub use hotkey::{
    manual_hotkey_hint, register_gnome_hotkey, to_gnome_binding, unregister_gnome_hotkey,
};
pub use installation::{install_autostart, remove_installed_package};

use std::{io, process::ExitStatus};

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{program} I/O failed: {source}")]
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
    #[error("cannot deliver text: unknown display session")]
    UnknownSession,
    #[error("invalid hotkey: {0}")]
    InvalidHotkey(String),
    #[error("gsettings returned an invalid custom keybinding list")]
    InvalidKeybindingList,
    #[error("cannot remove a local installation without an absolute HOME directory")]
    InvalidHome,
    #[error("could not remove {path}: {source}")]
    RemoveLocal {
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
}

fn check_status(program: &'static str, status: ExitStatus) -> Result<(), PlatformError> {
    if status.success() {
        Ok(())
    } else {
        Err(PlatformError::CommandFailed { program, status })
    }
}
