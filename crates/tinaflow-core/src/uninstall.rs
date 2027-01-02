use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::XdgPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UninstallOptions {
    pub remove_config: bool,
    pub remove_history_and_logs: bool,
    pub remove_models_and_data: bool,
    pub remove_cache: bool,
    pub remove_autostart: bool,
    pub remove_package: bool,
}

impl UninstallOptions {
    pub fn complete() -> Self {
        Self {
            remove_config: true,
            remove_history_and_logs: true,
            remove_models_and_data: true,
            remove_cache: true,
            remove_autostart: true,
            remove_package: true,
        }
    }
}

impl Default for UninstallOptions {
    fn default() -> Self {
        Self {
            remove_config: true,
            remove_history_and_logs: false,
            remove_models_and_data: false,
            remove_cache: true,
            remove_autostart: true,
            remove_package: true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Removal {
    path: PathBuf,
    directory: bool,
    guarded_parent: Option<PathBuf>,
}

impl Removal {
    fn directory(path: PathBuf) -> Self {
        Self {
            path,
            directory: true,
            guarded_parent: None,
        }
    }

    fn guarded(path: PathBuf, directory: bool, parent: PathBuf) -> Self {
        Self {
            path,
            directory,
            guarded_parent: Some(parent),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct UninstallPlan {
    removals: Vec<Removal>,
    retained: Vec<PathBuf>,
    remove_package: bool,
}

impl UninstallPlan {
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.removals.iter().map(|removal| removal.path.as_path())
    }

    pub fn remove_package(&self) -> bool {
        self.remove_package
    }
}

pub fn plan_uninstall(paths: &XdgPaths, options: &UninstallOptions) -> UninstallPlan {
    let candidates = [
        (
            options.remove_config,
            Removal::directory(paths.config_dir()),
        ),
        (
            options.remove_history_and_logs,
            Removal::guarded(paths.history_file(), false, paths.state_dir()),
        ),
        (
            options.remove_history_and_logs,
            Removal::guarded(paths.logs_dir(), true, paths.state_dir()),
        ),
        (
            options.remove_models_and_data,
            Removal::directory(paths.data_dir()),
        ),
        (options.remove_cache, Removal::directory(paths.cache_dir())),
        (
            options.remove_autostart,
            Removal::guarded(paths.autostart_file(), false, paths.autostart_dir()),
        ),
    ];
    let mut plan = UninstallPlan {
        removals: Vec::new(),
        retained: Vec::new(),
        remove_package: options.remove_package,
    };
    for (selected, removal) in candidates {
        if selected {
            plan.removals.push(removal);
        } else {
            plan.retained.push(removal.path);
        }
    }
    plan
}

/// Applies filesystem removals only. The caller handles package removal.
pub fn execute_uninstall(plan: &UninstallPlan, dry_run: bool) -> io::Result<()> {
    if dry_run || plan.removals.is_empty() {
        return Ok(());
    }

    let retained = plan
        .retained
        .iter()
        .map(|path| resolved_location(path))
        .collect::<io::Result<Vec<_>>>()?;
    for removal in &plan.removals {
        if let Some(parent) = &removal.guarded_parent {
            if metadata(parent)?.is_some_and(|metadata| metadata.is_symlink()) {
                return Err(invalid_target(parent, "refusing to traverse a symlink"));
            }
        }
        let location = resolved_location(&removal.path)?;
        if retained
            .iter()
            .any(|path| path == &location || (removal.directory && path.starts_with(&location)))
        {
            return Err(invalid_target(
                &removal.path,
                "overlaps a path selected for retention",
            ));
        }
    }
    for removal in &plan.removals {
        let result = match metadata(&removal.path)? {
            None => continue,
            Some(meta) if removal.directory && meta.is_dir() => fs::remove_dir_all(&removal.path),
            Some(_) => fs::remove_file(&removal.path),
        };
        match result {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn resolved_location(path: &Path) -> io::Result<PathBuf> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(path.into());
    };
    match fs::canonicalize(parent) {
        Ok(dir) => Ok(dir.join(name)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(resolved_location(parent)?.join(name))
        }
        Err(error) => Err(error),
    }
}

fn invalid_target(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{}: {reason}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(home: &Path) -> XdgPaths {
        XdgPaths::from_base_dirs(home, None, None, None, None).unwrap()
    }

    #[test]
    fn default_plan_selects_config_cache_autostart_and_package() {
        let paths = paths(Path::new("/home/test"));
        let plan = plan_uninstall(&paths, &UninstallOptions::default());
        assert_eq!(
            plan.paths().collect::<Vec<_>>(),
            [
                paths.config_dir(),
                paths.cache_dir(),
                paths.autostart_file(),
            ]
        );
        assert!(plan.remove_package());
    }

    #[test]
    fn allows_a_package_only_plan_without_touching_the_filesystem() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let options = UninstallOptions {
            remove_config: false,
            remove_cache: false,
            remove_autostart: false,
            ..Default::default()
        };
        let plan = plan_uninstall(&paths, &options);
        assert_eq!(plan.paths().count(), 0);
        assert!(plan.remove_package());
        execute_uninstall(&plan, false).unwrap();
        assert!(fs::read_dir(temp.path()).unwrap().next().is_none());
    }

    #[test]
    fn dry_run_preserves_all_files_and_apply_only_removes_selected_paths() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        paths.ensure_dirs().unwrap();
        fs::create_dir_all(paths.autostart_dir()).unwrap();
        let plan = plan_uninstall(
            &paths,
            &UninstallOptions {
                remove_config: false,
                remove_history_and_logs: true,
                remove_models_and_data: true,
                remove_cache: false,
                remove_autostart: true,
                remove_package: false,
            },
        );
        assert_eq!(
            plan.paths().collect::<Vec<_>>(),
            [
                paths.history_file(),
                paths.logs_dir(),
                paths.data_dir(),
                paths.autostart_file(),
            ]
        );
        assert!(!plan.remove_package());

        let selected = [
            paths.history_file(),
            paths.logs_dir().join("app.log"),
            paths.models_dir().join("model"),
            paths.autostart_file(),
        ];
        let retained = [
            paths.config_file(),
            paths.temp_audio_dir().join("audio.wav"),
            paths.autostart_dir().join("other.desktop"),
            paths.state_dir().join("other-file"),
        ];
        for path in selected.iter().chain(&retained) {
            fs::write(path, "fixture").unwrap();
        }
        execute_uninstall(&plan, true).unwrap();
        assert!(selected.iter().chain(&retained).all(|path| path.is_file()));

        execute_uninstall(&plan, false).unwrap();
        assert!(selected.iter().all(|path| !path.exists()));
        assert!(retained.iter().all(|path| path.is_file()));
        execute_uninstall(&plan, false).unwrap();
    }

    #[test]
    fn refuses_to_remove_a_shared_xdg_path_with_retained_files() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().to_path_buf();
        let paths =
            XdgPaths::from_base_dirs(&base, Some(base.clone()), Some(base.clone()), None, None)
                .unwrap();
        paths.ensure_dirs().unwrap();
        let plan = plan_uninstall(&paths, &UninstallOptions::default());
        let error = execute_uninstall(&plan, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(paths.config_dir().is_dir());
        assert!(paths.models_dir().is_dir());
    }

    #[test]
    #[cfg(unix)]
    fn refuses_to_traverse_an_application_directory_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let outside = temp.path().join("unrelated");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("history.json"), "unrelated").unwrap();
        fs::create_dir_all(paths.state_dir().parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, paths.state_dir()).unwrap();
        let options = UninstallOptions {
            remove_history_and_logs: true,
            ..Default::default()
        };
        let plan = plan_uninstall(&paths, &options);
        assert_eq!(
            execute_uninstall(&plan, false).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(outside.join("history.json").is_file());
    }
}
