use std::{
    fs,
    io::{self, Read, Seek, Write},
    process::{Command, ExitStatus, Output, Stdio},
    string::FromUtf8Error,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use tinaflow_core::{
    execute_uninstall, plan_uninstall, Config, ConfigError, HistoryEntry, HistoryError,
    HistoryStore, UninstallOptions, XdgPaths,
};
use tinaflow_platform::{
    copy_to_clipboard, register_gnome_hotkey, remove_installed_package, to_gnome_binding,
    unregister_gnome_hotkey, DesktopEnvironment, PlatformEnv, PlatformError,
};

mod placement;
mod popover;

use popover::Page;

const HOTKEY_COMMAND: &str = "tinaflow toggle";
const ZENITY_CANCEL: i32 = 10;

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    History(#[from] HistoryError),
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("could not run zenity: {0}")]
    ZenityIo(#[source] io::Error),
    #[error("zenity failed ({status}): {message}")]
    ZenityFailed { status: ExitStatus, message: String },
    #[error("zenity returned invalid UTF-8: {0}")]
    ZenityEncoding(#[from] FromUtf8Error),
    #[error("enter a hotkey before saving")]
    EmptyHotkey,
    #[error("zenity returned an invalid history selection")]
    InvalidHistorySelection,
}

/// Initializes the persistent native popover in the background.
///
/// Startup includes the windowing and OpenGL context work that is too slow to
/// perform after a tray click.
pub fn prewarm_popovers() {
    popover::prewarm();
}

pub trait UiFrontend {
    fn open_hotkey_settings(&self) -> Result<(), UiError>;
    fn open_history(&self) -> Result<(), UiError>;
    /// Returns whether the installation was removed.
    fn open_uninstall(&self) -> Result<bool, UiError>;
}

#[derive(Clone)]
pub struct NativeDialogFrontend {
    paths: XdgPaths,
    platform: PlatformEnv,
    cancelled: Arc<AtomicBool>,
}

type DialogResult = Result<Option<String>, UiError>;

impl NativeDialogFrontend {
    pub fn new(paths: XdgPaths, platform: PlatformEnv) -> Self {
        Self {
            paths,
            platform,
            cancelled: Arc::default(),
        }
    }

    pub fn cancel_dialogs(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn configure_hotkey(
        &self,
        mut dialog: impl FnMut(&[&str], Option<&str>) -> DialogResult,
    ) -> Result<(), UiError> {
        let mut config = Config::load(self.paths.config_file())?;
        let Some(hotkey) = dialog(
            &[
                "--entry",
                "--title=Configure Hotkey",
                "--text=Enter a hotkey such as Super+Shift+D.",
                &format!("--entry-text={}", config.hotkey),
                "--ok-label=Save",
            ],
            None,
        )?
        else {
            return Ok(());
        };
        if let Some(hint) = self.save_hotkey(&mut config, &hotkey)? {
            dialog(
                &[
                    "--info",
                    "--title=Configure Hotkey",
                    "--no-markup",
                    &format!("--text={hint}"),
                ],
                None,
            )?;
        }
        Ok(())
    }

    fn save_hotkey(&self, config: &mut Config, hotkey: &str) -> Result<Option<String>, UiError> {
        let hotkey = hotkey.trim();
        if hotkey.is_empty() {
            return Err(UiError::EmptyHotkey);
        }
        let desktop = self.platform.desktop;
        if desktop == DesktopEnvironment::Gnome {
            to_gnome_binding(hotkey)?;
        }
        config.hotkey = hotkey.into();
        fs::create_dir_all(self.paths.config_dir())?;
        config.save(self.paths.config_file())?;
        match desktop {
            DesktopEnvironment::Gnome => register_gnome_hotkey(hotkey, HOTKEY_COMMAND)?,
            DesktopEnvironment::Sway | DesktopEnvironment::Cosmic => {
                return Ok(Some(desktop.manual_hotkey_hint(config)));
            }
            _ => {}
        }
        Ok(None)
    }

    fn history_entries(&self) -> Result<Vec<HistoryEntry>, UiError> {
        let config = Config::load(self.paths.config_file())?;
        Ok(HistoryStore::new(self.paths.history_file(), config.history_limit).load()?)
    }

    fn show_history(
        &self,
        mut dialog: impl FnMut(&[&str], Option<&str>) -> DialogResult,
        copy: impl FnOnce(&str) -> Result<(), PlatformError>,
    ) -> Result<(), UiError> {
        let entries = self.history_entries()?;
        if entries.is_empty() {
            dialog(
                &[
                    "--info",
                    "--title=STT History",
                    "--text=No transcriptions yet.",
                ],
                None,
            )?;
            return Ok(());
        }

        let mut rows = String::new();
        for (index, entry) in entries.iter().enumerate() {
            for cell in [&entry.id, &entry.language, &entry.text] {
                rows.push_str(&cell.replace(['\r', '\n', '\0'], " "));
                rows.push('\n');
            }
            rows.push_str(&index.to_string());
            rows.push('\n');
        }
        if let Some(selection) = dialog(
            &[
                "--list",
                "--title=STT History",
                "--text=Select a transcription to copy.",
                "--width=760",
                "--height=480",
                "--column=ID",
                "--column=Language",
                "--column=Text",
                "--column=Row",
                "--hide-column=4",
                "--print-column=4",
                "--ok-label=Copy",
            ],
            Some(&rows),
        )? {
            let selection = selection.trim();
            if !selection.is_empty() {
                let entry = selection
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| entries.get(index))
                    .ok_or(UiError::InvalidHistorySelection)?;
                copy(&entry.text)?;
            }
        }
        Ok(())
    }

    fn uninstall(
        &self,
        mut dialog: impl FnMut(&[&str], Option<&str>) -> DialogResult,
        unregister: impl FnOnce() -> Result<(), PlatformError>,
        remove_package: impl FnOnce() -> Result<(), PlatformError>,
    ) -> Result<bool, UiError> {
        let defaults = UninstallOptions::complete();
        let mut args = vec![
            "--list",
            "--checklist",
            "--title=Uninstall",
            "--text=Choose what to remove from this computer.",
            "--column=Remove",
            "--column=Component",
            "--column=Description",
            "--print-column=2",
            "--separator=|",
            "--ok-label=Continue",
            "--",
        ];
        for (checked, name, description) in [
            (defaults.remove_package, "package", "Tinaflow installation"),
            (defaults.remove_autostart, "autostart", "Start at login"),
            (defaults.remove_config, "config", "Configuration and hotkey"),
            (
                defaults.remove_history_and_logs,
                "history",
                "Transcriptions and logs",
            ),
            (
                defaults.remove_models_and_data,
                "models",
                "Speech models and data",
            ),
            (defaults.remove_cache, "cache", "Temporary files and cache"),
        ] {
            args.extend([if checked { "TRUE" } else { "FALSE" }, name, description]);
        }
        let Some(selection) = dialog(&args, None)? else {
            return Ok(false);
        };
        let options = parse_uninstall_selection(&selection);
        if !has_uninstall_selection(options) {
            return Ok(false);
        }
        if dialog(
            &[
                "--question",
                "--title=Uninstall",
                "--text=Permanently remove the selected Tinaflow components?",
                "--default-cancel",
                "--ok-label=Uninstall",
            ],
            None,
        )?
        .is_none()
        {
            return Ok(false);
        }

        self.remove(options, unregister, remove_package)
    }

    fn remove(
        &self,
        options: UninstallOptions,
        unregister: impl FnOnce() -> Result<(), PlatformError>,
        remove_package: impl FnOnce() -> Result<(), PlatformError>,
    ) -> Result<bool, UiError> {
        let plan = plan_uninstall(&self.paths, &options);
        if self.platform.desktop == DesktopEnvironment::Gnome
            && (options.remove_config || options.remove_package)
        {
            unregister()?;
        }
        execute_uninstall(&plan, false)?;
        if plan.remove_package() {
            remove_package()?;
        }
        Ok(plan.remove_package())
    }
}

impl UiFrontend for NativeDialogFrontend {
    fn open_hotkey_settings(&self) -> Result<(), UiError> {
        if let Some(result) = popover::open(self, Page::Hotkey) {
            return result.map(|_| ());
        }
        let dialog = |args: &[&str], input: Option<&str>| zenity(args, input, &self.cancelled);
        report_error(self.configure_hotkey(dialog), "Configure Hotkey", dialog)
    }

    fn open_history(&self) -> Result<(), UiError> {
        if let Some(result) = popover::open(self, Page::History) {
            return result.map(|_| ());
        }
        let dialog = |args: &[&str], input: Option<&str>| zenity(args, input, &self.cancelled);
        report_error(
            self.show_history(dialog, |text| copy_to_clipboard(&self.platform, text)),
            "STT History",
            dialog,
        )
    }

    fn open_uninstall(&self) -> Result<bool, UiError> {
        if let Some(result) = popover::open(self, Page::Uninstall) {
            return result;
        }
        let dialog = |args: &[&str], input: Option<&str>| zenity(args, input, &self.cancelled);
        report_error(
            self.uninstall(dialog, unregister_gnome_hotkey, remove_installed_package),
            "Uninstall",
            dialog,
        )
    }
}

fn has_uninstall_selection(options: UninstallOptions) -> bool {
    options.remove_package
        || options.remove_autostart
        || options.remove_config
        || options.remove_history_and_logs
        || options.remove_models_and_data
        || options.remove_cache
}

pub fn parse_uninstall_selection(raw: &str) -> UninstallOptions {
    let selected = |name| {
        raw.split(|ch: char| ch == '|' || ch.is_whitespace())
            .any(|token| token == name)
    };
    UninstallOptions {
        remove_config: selected("config"),
        remove_history_and_logs: selected("history"),
        remove_models_and_data: selected("models"),
        remove_cache: selected("cache"),
        remove_autostart: selected("autostart"),
        remove_package: selected("package"),
    }
}

fn zenity(args: &[&str], input: Option<&str>, cancelled: &AtomicBool) -> DialogResult {
    let mut command = Command::new("zenity");
    command
        .args(args)
        .stdin(Stdio::null())
        .env("LC_ALL", "C.UTF-8")
        .env("ZENITY_OK", "0")
        .env("ZENITY_CANCEL", ZENITY_CANCEL.to_string())
        .env("ZENITY_ESC", ZENITY_CANCEL.to_string())
        .env("ZENITY_ERROR", "255");
    if let Some(input) = input {
        let mut file = tempfile::tempfile()?;
        file.write_all(input.as_bytes())?;
        file.rewind()?;
        command.stdin(file);
    }
    run_dialog(command, cancelled)
}

fn run_dialog(mut command: Command, cancelled: &AtomicBool) -> DialogResult {
    if cancelled.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let mut child = command.spawn().map_err(UiError::ZenityIo)?;
    let status = loop {
        if cancelled.load(Ordering::Relaxed) {
            child.kill().map_err(UiError::ZenityIo)?;
            child.wait().map_err(UiError::ZenityIo)?;
            return Ok(None);
        }
        if let Some(status) = child.try_wait().map_err(UiError::ZenityIo)? {
            break status;
        }
        thread::sleep(Duration::from_millis(25));
    };
    stdout.rewind()?;
    stderr.rewind()?;
    let mut output = Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout.read_to_end(&mut output.stdout)?;
    stderr.read_to_end(&mut output.stderr)?;
    dialog_output(output)
}

fn dialog_output(output: Output) -> DialogResult {
    match output.status.code() {
        Some(0) => Ok(Some(String::from_utf8(output.stdout)?)),
        Some(ZENITY_CANCEL) => Ok(None),
        _ => Err(UiError::ZenityFailed {
            status: output.status,
            message: String::from_utf8_lossy(&output.stderr).trim().into(),
        }),
    }
}

fn report_error<T>(
    result: Result<T, UiError>,
    title: &str,
    dialog: impl FnOnce(&[&str], Option<&str>) -> DialogResult,
) -> Result<T, UiError> {
    if let Err(error) = &result {
        if let Err(dialog_error) = dialog(
            &[
                "--error",
                "--no-markup",
                &format!("--title={title}"),
                &format!("--text={error}"),
            ],
            None,
        ) {
            tracing::error!(%error, %dialog_error, "could not display the dialog error");
        }
    }
    result
}

#[cfg(test)]
mod tests;
