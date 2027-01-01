use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tinaflow_core::XdgPaths;

use crate::{check_status, PlatformError};

pub fn remove_installed_package() -> Result<(), PlatformError> {
    remove_with(package_installed, remove_system_package, || {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or(PlatformError::InvalidHome)?;
        remove_local_binary(&home)
    })
}

fn remove_with(
    mut installed: impl FnMut(&'static str, &[&str]) -> Result<bool, PlatformError>,
    remove: impl FnOnce(&[&str]) -> Result<(), PlatformError>,
    remove_local: impl FnOnce() -> Result<(), PlatformError>,
) -> Result<(), PlatformError> {
    if installed("dpkg", &["-s", "tinaflow"])? {
        remove(&["dpkg", "--remove", "tinaflow"])
    } else if installed("pacman", &["-Q", "tinaflow"])? {
        remove(&["pacman", "-R", "--noconfirm", "tinaflow"])
    } else {
        remove_local()
    }
}

fn package_installed(program: &'static str, args: &[&str]) -> Result<bool, PlatformError> {
    let status = Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) if status.code() == Some(1) => Ok(false),
        Ok(status) => check_status(program, status).map(|()| true),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(PlatformError::CommandIo { program, source }),
    }
}

fn remove_system_package(args: &[&str]) -> Result<(), PlatformError> {
    let program = "pkexec";
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|source| PlatformError::CommandIo { program, source })?;
    check_status(program, status)
}

fn remove_local_binary(home: &Path) -> Result<(), PlatformError> {
    if !home.is_absolute() {
        return Err(PlatformError::InvalidHome);
    }
    let path = home.join(".local/bin/tinaflow");
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(PlatformError::RemoveLocal { path, source }),
    }
}

/// Installs an autostart entry using a command line in desktop-entry Exec syntax.
pub fn install_autostart(paths: &XdgPaths, exec_cmd: &str) -> io::Result<()> {
    if exec_cmd.trim().is_empty() || exec_cmd.contains(['\n', '\r', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid autostart command",
        ));
    }
    let path = paths.autostart_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        path,
        format!("[Desktop Entry]\nType=Application\nName=Tinaflow\nExec={exec_cmd}\n"),
    )
}

#[cfg(test)]
mod tests {
    use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

    use super::*;

    #[test]
    fn package_removal_uses_the_first_installed_package_manager() {
        for (detected, expected) in [
            ("dpkg", &["dpkg", "--remove", "tinaflow"][..]),
            ("pacman", &["pacman", "-R", "--noconfirm", "tinaflow"][..]),
        ] {
            remove_with(
                |program, args| {
                    assert_eq!(
                        args,
                        if program == "dpkg" {
                            ["-s", "tinaflow"]
                        } else {
                            ["-Q", "tinaflow"]
                        }
                    );
                    assert!(detected != "dpkg" || program == "dpkg");
                    Ok(program == detected)
                },
                |args| {
                    assert_eq!(args, expected);
                    Ok(())
                },
                || unreachable!(),
            )
            .unwrap();
        }
    }

    #[test]
    fn package_removal_propagates_cancellation_without_touching_local_files() {
        let status = ExitStatus::from_raw(126 << 8);
        let result = remove_with(
            |_, _| Ok(true),
            |_| check_status("pkexec", status),
            || unreachable!(),
        );
        assert!(
            matches!(result, Err(PlatformError::CommandFailed { program: "pkexec", status }) if status.code() == Some(126))
        );
    }

    #[test]
    fn removes_local_binary_only_when_no_package_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        let binary = local.join("tinaflow");
        fs::write(&binary, "").unwrap();
        for _ in 0..2 {
            remove_with(
                |_, _| Ok(false),
                |_| unreachable!(),
                || remove_local_binary(dir.path()),
            )
            .unwrap();
            assert!(!binary.exists());
        }
        fs::create_dir(&binary).unwrap();
        assert!(
            matches!(remove_local_binary(dir.path()), Err(PlatformError::RemoveLocal { path, .. }) if path == binary)
        );
    }

    #[test]
    fn autostart_creates_the_desktop_entry_under_the_xdg_config_home() {
        let dir = tempfile::tempdir().unwrap();
        let config_home = dir.path().join("settings");
        let paths =
            XdgPaths::from_base_dirs(dir.path(), Some(config_home.clone()), None, None, None)
                .unwrap();
        let command = "\"/path with spaces/tinaflow\" daemon";
        install_autostart(&paths, command).unwrap();
        assert_eq!(
            fs::read_to_string(config_home.join("autostart/tinaflow.desktop")).unwrap(),
            "[Desktop Entry]\nType=Application\nName=Tinaflow\nExec=\"/path with spaces/tinaflow\" daemon\n"
        );
        install_autostart(&paths, "tinaflow daemon").unwrap();
        assert!(fs::read_to_string(paths.autostart_file())
            .unwrap()
            .ends_with("Exec=tinaflow daemon\n"));
    }

    #[test]
    fn autostart_rejects_empty_or_multiline_commands_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = XdgPaths::from_base_dirs(dir.path(), None, None, None, None).unwrap();
        for command in ["", " ", "tinaflow daemon\nHidden=true", "tinaflow\0"] {
            assert_eq!(
                install_autostart(&paths, command).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert!(!paths.autostart_file().exists());
    }
}
