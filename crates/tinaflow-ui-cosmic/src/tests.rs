use std::{os::unix::process::ExitStatusExt, path::Path};

use tempfile::TempDir;
use tinaflow_core::{DeliveryStatus, HistoryEntry};
use tinaflow_platform::SessionType;

use super::*;

fn frontend(home: &Path, desktop: DesktopEnvironment) -> NativeDialogFrontend {
    NativeDialogFrontend::new(
        XdgPaths::from_base_dirs(home, None, None, None, None).unwrap(),
        PlatformEnv {
            desktop,
            session: SessionType::Wayland,
        },
    )
}

#[test]
fn parses_empty_and_unknown_uninstall_selections_as_unchecked() {
    let unchecked = UninstallOptions {
        remove_package: false,
        remove_autostart: false,
        remove_config: false,
        remove_history_and_logs: false,
        remove_models_and_data: false,
        remove_cache: false,
    };
    assert_eq!(parse_uninstall_selection(""), unchecked);
    assert_eq!(parse_uninstall_selection(" | logs | packaged "), unchecked);
}

#[test]
fn parses_partial_uninstall_selection_and_ignores_unknown_tokens() {
    assert_eq!(
        parse_uninstall_selection("package | autostart unknown\nconfig\t| cache"),
        UninstallOptions::default()
    );
}

#[test]
fn parses_all_six_uninstall_components() {
    assert_eq!(
        parse_uninstall_selection("package|autostart|config|history|models|cache\n"),
        UninstallOptions {
            remove_history_and_logs: true,
            remove_models_and_data: true,
            ..UninstallOptions::default()
        }
    );
}

#[test]
fn saves_hotkey_and_shows_the_sway_and_cosmic_instructions() {
    for (desktop, hint) in [
        (
            DesktopEnvironment::Sway,
            "bindsym Mod4+k exec tinaflow toggle",
        ),
        (
            DesktopEnvironment::Cosmic,
            "add a custom shortcut for 'Super+K'",
        ),
    ] {
        let home = TempDir::new().unwrap();
        let ui = frontend(home.path(), desktop);
        fs::create_dir_all(ui.paths.config_dir()).unwrap();
        let original = Config {
            history_limit: 12,
            ..Config::default()
        };
        original.save(ui.paths.config_file()).unwrap();
        let mut dialogs = 0;
        ui.configure_hotkey(|args, _| {
            dialogs += 1;
            if dialogs == 1 {
                assert!(args.contains(&"--entry-text=Super+Shift+D"));
                Ok(Some(" Super+K \n".into()))
            } else {
                assert!(args.contains(&"--info"));
                assert!(args.iter().any(|arg| arg.contains(hint)));
                Ok(Some(String::new()))
            }
        })
        .unwrap();
        assert_eq!(dialogs, 2);
        assert_eq!(
            Config::load(ui.paths.config_file()).unwrap(),
            Config {
                hotkey: "Super+K".into(),
                ..original
            }
        );
    }
}

#[test]
fn hotkey_cancel_and_empty_input_leave_config_untouched() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    ui.configure_hotkey(|_, _| Ok(None)).unwrap();
    assert!(matches!(
        ui.configure_hotkey(|_, _| Ok(Some(" \n".into()))),
        Err(UiError::EmptyHotkey)
    ));
    assert!(matches!(
        ui.configure_hotkey(|_, _| Ok(Some("Super++".into()))),
        Err(UiError::Platform(PlatformError::InvalidHotkey(_)))
    ));
    assert!(!ui.paths.config_file().exists());
}

#[test]
fn history_displays_rows_and_copies_the_original_selected_text() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Cosmic);
    ui.paths.ensure_dirs().unwrap();
    let store = HistoryStore::new(ui.paths.history_file(), 10);
    for (timestamp_unix, text) in [(1, "--option\n第二行"), (2, "Most recent")] {
        store
            .append(HistoryEntry {
                id: "duplicate | ID".into(),
                timestamp_unix,
                language: "en".into(),
                text: text.into(),
                delivery: DeliveryStatus::SavedForCopy,
            })
            .unwrap();
    }
    let mut copied = None;
    ui.show_history(
        |args, input| {
            for arg in [
                "--column=ID",
                "--column=Language",
                "--column=Text",
                "--ok-label=Copy",
            ] {
                assert!(args.contains(&arg));
            }
            assert_eq!(
                input,
                Some(
                    "duplicate | ID\nen\nMost recent\n0\nduplicate | ID\nen\n--option 第二行\n1\n"
                )
            );
            Ok(Some("1\n".into()))
        },
        |text| {
            copied = Some(text.to_owned());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(copied.as_deref(), Some("--option\n第二行"));
    assert!(matches!(
        ui.show_history(|_, _| Ok(Some("2".into())), |_| panic!("nothing to copy")),
        Err(UiError::InvalidHistorySelection)
    ));
    ui.show_history(|_, _| Ok(None), |_| panic!("nothing to copy"))
        .unwrap();
}

#[test]
fn empty_history_shows_information_without_copying() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Cosmic);
    ui.show_history(
        |args, input| {
            assert!(args.contains(&"--text=No transcriptions yet."));
            assert_eq!(input, None);
            Ok(Some(String::new()))
        },
        |_| panic!("nothing to copy"),
    )
    .unwrap();
}

#[test]
fn uninstall_defaults_and_cancel_leave_files_intact() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    ui.paths.ensure_dirs().unwrap();
    let mut dialogs = 0;
    let removed_package = ui
        .uninstall(
            |args, _| {
                dialogs += 1;
                if dialogs == 1 {
                    assert!(args.contains(&"--checklist"));
                    let rows = args.split(|arg| *arg == "--").nth(1).unwrap();
                    let (rows, remainder) = rows.as_chunks::<3>();
                    assert!(remainder.is_empty());
                    assert_eq!(
                        rows.iter().map(|row| (row[0], row[1])).collect::<Vec<_>>(),
                        [
                            ("TRUE", "package"),
                            ("TRUE", "autostart"),
                            ("TRUE", "config"),
                            ("TRUE", "history"),
                            ("TRUE", "models"),
                            ("TRUE", "cache"),
                        ]
                    );
                    Ok(Some("config|package".into()))
                } else {
                    assert!(args.contains(&"--default-cancel"));
                    Ok(None)
                }
            },
            || panic!("no shortcut removal before confirmation"),
            || panic!("no package removal before confirmation"),
        )
        .unwrap();
    assert!(!removed_package);
    assert_eq!(dialogs, 2);
    assert!(ui.paths.config_dir().is_dir());
}

#[test]
fn an_empty_uninstall_selection_never_reaches_confirmation() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    let removed_package = ui
        .uninstall(
            |args, _| {
                assert!(args.contains(&"--checklist"));
                Ok(Some(String::new()))
            },
            || panic!("no shortcut removal"),
            || panic!("no package removal"),
        )
        .unwrap();
    assert!(!removed_package);
}

#[test]
fn uninstall_removes_only_selected_files_and_unregisters_the_gnome_hotkey() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    ui.paths.ensure_dirs().unwrap();
    let mut unregistered = false;
    let removed_package = ui
        .uninstall(
            |args, _| {
                Ok(Some(if args.contains(&"--checklist") {
                    "config|cache".into()
                } else {
                    String::new()
                }))
            },
            || {
                unregistered = true;
                Ok(())
            },
            || panic!("package was not selected"),
        )
        .unwrap();
    assert!(!removed_package);
    assert!(unregistered);
    assert!(!ui.paths.config_dir().exists());
    assert!(!ui.paths.cache_dir().exists());
    assert!(ui.paths.models_dir().is_dir());
    assert!(ui.paths.logs_dir().is_dir());
}

#[test]
fn complete_uninstall_signals_shutdown_after_all_removals() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    ui.paths.ensure_dirs().unwrap();
    fs::create_dir_all(ui.paths.autostart_file().parent().unwrap()).unwrap();
    fs::write(ui.paths.autostart_file(), "autostart").unwrap();
    fs::write(ui.paths.history_file(), "history").unwrap();
    let mut unregistered = false;
    let mut removed_package = false;
    let should_shutdown = ui
        .uninstall(
            |args, _| {
                Ok(Some(if args.contains(&"--checklist") {
                    "package|autostart|config|history|models|cache".into()
                } else {
                    String::new()
                }))
            },
            || {
                unregistered = true;
                Ok(())
            },
            || {
                for path in [
                    ui.paths.autostart_file(),
                    ui.paths.config_dir(),
                    ui.paths.history_file(),
                    ui.paths.logs_dir(),
                    ui.paths.data_dir(),
                    ui.paths.cache_dir(),
                ] {
                    assert!(!path.exists(), "{} was not removed", path.display());
                }
                removed_package = true;
                Ok(())
            },
        )
        .unwrap();
    assert!(unregistered);
    assert!(removed_package);
    assert!(should_shutdown);
}

#[test]
fn uninstall_package_failure_displays_an_error_without_reporting_success() {
    let home = TempDir::new().unwrap();
    let ui = frontend(home.path(), DesktopEnvironment::Gnome);
    ui.paths.ensure_dirs().unwrap();
    let mut unregistered = false;
    let result = ui.uninstall(
        |args, _| {
            Ok(Some(if args.contains(&"--checklist") {
                "package".into()
            } else {
                String::new()
            }))
        },
        || {
            unregistered = true;
            Ok(())
        },
        || {
            Err(PlatformError::CommandFailed {
                program: "pkexec",
                status: ExitStatus::from_raw(126 << 8),
            })
        },
    );
    assert!(unregistered);
    assert!(ui.paths.config_dir().is_dir());
    let mut showed_error = false;
    let result = report_error(result, "Uninstall", |args, _| {
        assert!(args.contains(&"--error"));
        assert!(args
            .iter()
            .any(|arg| arg.contains("pkexec exited unsuccessfully")));
        showed_error = true;
        Ok(Some(String::new()))
    });
    assert!(showed_error);
    assert!(matches!(result, Err(UiError::Platform(_))));
}

#[test]
fn zenity_distinguishes_cancellation_from_launch_and_output_failures() {
    let output = |code, stdout: &[u8], stderr: &[u8]| Output {
        status: ExitStatus::from_raw(code << 8),
        stdout: stdout.into(),
        stderr: stderr.into(),
    };
    assert_eq!(
        dialog_output(output(0, b"yes\n", b"")).unwrap(),
        Some("yes\n".into())
    );
    assert_eq!(
        dialog_output(output(ZENITY_CANCEL, b"", b"")).unwrap(),
        None
    );
    assert!(matches!(
        dialog_output(output(1, b"", b"cannot open display\n")),
        Err(UiError::ZenityFailed { message, .. }) if message == "cannot open display"
    ));
    assert!(matches!(
        dialog_output(output(0, &[255], b"")),
        Err(UiError::ZenityEncoding(_))
    ));
}

#[test]
fn dialog_process_preserves_output_and_does_not_start_after_shutdown() {
    let cancelled = AtomicBool::new(false);
    let mut success = Command::new("sh");
    success.args(["-c", "printf selection"]);
    assert_eq!(
        run_dialog(success, &cancelled).unwrap().as_deref(),
        Some("selection")
    );

    let mut failure = Command::new("sh");
    failure.args(["-c", "printf failure >&2; exit 1"]);
    assert!(matches!(
        run_dialog(failure, &cancelled),
        Err(UiError::ZenityFailed { message, .. }) if message == "failure"
    ));

    cancelled.store(true, Ordering::Relaxed);
    assert_eq!(
        run_dialog(Command::new("/missing/zenity"), &cancelled).unwrap(),
        None
    );
}
