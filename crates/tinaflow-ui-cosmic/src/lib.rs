use std::{
    fs,
    io::{self, Seek, Write},
    process::{Command, ExitStatus, Output},
    string::FromUtf8Error,
};

use tinaflow_core::{
    execute_uninstall, plan_uninstall, Config, ConfigError, HistoryError, HistoryStore,
    UninstallOptions, XdgPaths,
};
use tinaflow_platform::{
    copy_to_clipboard, register_gnome_hotkey, remove_installed_package, to_gnome_binding,
    unregister_gnome_hotkey, DesktopEnvironment, PlatformEnv, PlatformError,
};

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

pub trait UiFrontend {
    fn open_hotkey_settings(&self) -> Result<(), UiError>;
    fn open_history(&self) -> Result<(), UiError>;
    fn open_uninstall(&self) -> Result<(), UiError>;
}

pub struct NativeDialogFrontend {
    paths: XdgPaths,
    platform: PlatformEnv,
}

type DialogResult = Result<Option<String>, UiError>;

impl NativeDialogFrontend {
    pub fn new(paths: XdgPaths, platform: PlatformEnv) -> Self {
        Self { paths, platform }
    }

    fn configure_hotkey(
        &self,
        mut dialog: impl FnMut(&[&str], Option<&str>) -> DialogResult,
    ) -> Result<(), UiError> {
        let path = self.paths.config_file();
        let mut config = Config::load(&path)?;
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
        config.save(path)?;
        match desktop {
            DesktopEnvironment::Gnome => register_gnome_hotkey(hotkey, HOTKEY_COMMAND)?,
            DesktopEnvironment::Sway | DesktopEnvironment::Cosmic => {
                dialog(
                    &[
                        "--info",
                        "--title=Configure Hotkey",
                        "--no-markup",
                        &format!("--text={}", desktop.manual_hotkey_hint(&config)),
                    ],
                    None,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn show_history(
        &self,
        mut dialog: impl FnMut(&[&str], Option<&str>) -> DialogResult,
        copy: impl FnOnce(&str) -> Result<(), PlatformError>,
    ) -> Result<(), UiError> {
        let config = Config::load(self.paths.config_file())?;
        let entries = HistoryStore::new(self.paths.history_file(), config.history_limit).load()?;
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
    ) -> Result<(), UiError> {
        let defaults = UninstallOptions::default();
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
            return Ok(());
        };
        let options = parse_uninstall_selection(&selection);
        let plan = plan_uninstall(&self.paths, &options);
        if !plan.remove_package() && plan.paths().next().is_none() {
            return Ok(());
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
            return Ok(());
        }

        if self.platform.desktop == DesktopEnvironment::Gnome
            && (options.remove_config || options.remove_package)
        {
            unregister()?;
        }
        execute_uninstall(&plan, false)?;
        if plan.remove_package() {
            remove_package()?;
        }
        Ok(())
    }
}

impl UiFrontend for NativeDialogFrontend {
    fn open_hotkey_settings(&self) -> Result<(), UiError> {
        report_error(self.configure_hotkey(zenity), "Configure Hotkey", zenity)
    }

    fn open_history(&self) -> Result<(), UiError> {
        report_error(
            self.show_history(zenity, |text| copy_to_clipboard(&self.platform, text)),
            "STT History",
            zenity,
        )
    }

    fn open_uninstall(&self) -> Result<(), UiError> {
        report_error(
            self.uninstall(zenity, unregister_gnome_hotkey, remove_installed_package),
            "Uninstall",
            zenity,
        )
    }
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

fn zenity(args: &[&str], input: Option<&str>) -> DialogResult {
    let mut command = Command::new("zenity");
    command
        .args(args)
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
    dialog_output(command.output().map_err(UiError::ZenityIo)?)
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

fn report_error(
    result: Result<(), UiError>,
    title: &str,
    dialog: impl FnOnce(&[&str], Option<&str>) -> DialogResult,
) -> Result<(), UiError> {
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
