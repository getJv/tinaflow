mod daemon;
mod ipc;
mod setup;

use std::{error::Error, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use tinaflow_core::{
    execute_uninstall, plan_uninstall, Config, HistoryStore, UninstallOptions, XdgPaths,
};
use tinaflow_platform::{
    copy_to_clipboard, remove_installed_package, unregister_gnome_hotkey, DesktopEnvironment,
    PlatformEnv,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Parser)]
#[command(name = "tinaflow", version, about = "Local voice dictation for Linux")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the dictation service in the foreground.
    Daemon,
    /// Set up Tinaflow and start the daemon in the background.
    #[command(visible_alias = "init")]
    Setup,
    /// Start dictation, or stop it if confirmation is disabled.
    Toggle,
    /// Stop recording and transcribe it.
    Stop,
    /// Show the daemon's current dictation state.
    Status,
    /// Show Tinaflow's file and directory locations.
    Paths,
    /// Print the current configuration as TOML.
    Config,
    /// List saved transcriptions.
    History,
    /// Copy a saved transcription to the clipboard.
    Copy { id: String },
    /// Show the detected desktop and session type.
    DesktopInfo,
    /// Start Tinaflow automatically on login.
    InstallAutostart,
    /// Preview or apply selective removal of Tinaflow.
    Uninstall(UninstallArgs),
}

#[derive(Args, Default)]
struct UninstallArgs {
    /// Execute the removal instead of previewing it.
    #[arg(long)]
    apply: bool,
    /// Include history, logs, models, and data, honoring any --keep flags.
    #[arg(long)]
    all: bool,
    /// Remove transcription history and logs.
    #[arg(long)]
    remove_history: bool,
    /// Remove speech models and data.
    #[arg(long)]
    remove_models: bool,
    /// Keep the configuration.
    #[arg(long)]
    keep_config: bool,
    /// Keep temporary files and cache.
    #[arg(long)]
    keep_cache: bool,
    /// Keep the autostart entry.
    #[arg(long)]
    keep_autostart: bool,
    /// Keep the installed package.
    #[arg(long)]
    keep_package: bool,
}

impl UninstallArgs {
    fn options(&self) -> UninstallOptions {
        UninstallOptions {
            remove_config: !self.keep_config,
            remove_history_and_logs: self.all || self.remove_history,
            remove_models_and_data: self.all || self.remove_models,
            remove_cache: !self.keep_cache,
            remove_autostart: !self.keep_autostart,
            remove_package: !self.keep_package,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse().command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<()> {
    let platform = PlatformEnv::detect();
    let method = match command {
        Command::Toggle => Some(ipc::DictationMethod::Toggle),
        Command::Stop => Some(ipc::DictationMethod::Stop),
        Command::Status => Some(ipc::DictationMethod::Status),
        _ => None,
    };
    if let Some(method) = method {
        println!("{}", ipc::call(method).await?);
        return Ok(());
    }
    if let Command::DesktopInfo = command {
        println!(
            "Desktop: {:?}\nSession: {:?}",
            platform.desktop, platform.session
        );
        return Ok(());
    }

    let paths = XdgPaths::from_env()?;
    match command {
        Command::Daemon => daemon::run(paths, platform).await?,
        Command::Setup => setup::run(&paths, platform).await?,
        Command::Paths => print_paths(&paths),
        Command::Config => print!(
            "{}",
            toml::to_string_pretty(&Config::load(paths.config_file())?)?
        ),
        Command::History => {
            let entries = history(&paths)?.load()?;
            if entries.is_empty() {
                println!("No transcriptions saved.");
            } else {
                println!("ID\tLanguage\tText");
                for entry in entries {
                    println!("{}\t{}\t{}", entry.id, entry.language, entry.text);
                }
            }
        }
        Command::Copy { id } => {
            let entry = history(&paths)?
                .load()?
                .into_iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| format!("No transcription with ID {id}."))?;
            copy_to_clipboard(&platform, &entry.text)?;
            println!("Copied transcription {id}.");
        }
        Command::InstallAutostart => setup::enable_autostart(&paths)?,
        Command::Uninstall(args) => uninstall(&paths, platform, &args).await?,
        Command::Toggle | Command::Stop | Command::Status | Command::DesktopInfo => unreachable!(),
    }
    Ok(())
}

fn print_paths(paths: &XdgPaths) {
    for (name, path) in [
        ("Config directory", paths.config_dir()),
        ("Config file", paths.config_file()),
        ("Data directory", paths.data_dir()),
        ("State directory", paths.state_dir()),
        ("Cache directory", paths.cache_dir()),
        ("History", paths.history_file()),
        ("Logs", paths.logs_dir()),
        ("Models", paths.models_dir()),
        ("Temporary audio", paths.temp_audio_dir()),
        ("Autostart", paths.autostart_file()),
    ] {
        println!("{name}: {}", path.display());
    }
}

fn history(paths: &XdgPaths) -> Result<HistoryStore> {
    let config = Config::load(paths.config_file())?;
    Ok(HistoryStore::new(
        paths.history_file(),
        config.history_limit,
    ))
}

async fn uninstall(paths: &XdgPaths, platform: PlatformEnv, args: &UninstallArgs) -> Result<()> {
    let options = args.options();
    let plan = plan_uninstall(paths, &options);
    let remove_hotkey = platform.desktop == DesktopEnvironment::Gnome
        && (options.remove_config || options.remove_package);
    if !args.apply {
        println!("Dry run: nothing will be removed. Use --apply to uninstall.");
        println!("Would stop the Tinaflow daemon if running.");
        for path in plan.paths() {
            println!("Would remove: {}", path.display());
        }
        if remove_hotkey {
            println!("Would unregister the GNOME hotkey.");
        }
        if plan.remove_package() {
            println!("Would remove the Tinaflow installation.");
        }
        return Ok(());
    }

    ipc::stop_daemon()
        .await
        .map_err(|error| format!("Failed to stop the Tinaflow daemon: {error}"))?;
    if remove_hotkey {
        unregister_gnome_hotkey()?;
    }
    execute_uninstall(&plan, false)?;
    if plan.remove_package() {
        remove_installed_package()
            .map_err(|error| format!("Failed to remove the Tinaflow package: {error}"))?;
    }
    println!("Uninstall complete.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_alias_and_copy_id_are_parsed() {
        for name in ["setup", "init"] {
            assert!(matches!(
                Cli::parse_from(["tinaflow", name]).command,
                Command::Setup
            ));
        }
        assert!(matches!(
            Cli::parse_from(["tinaflow", "copy", "entry-1"]).command,
            Command::Copy { id } if id == "entry-1"
        ));
        assert!(Cli::try_parse_from(["tinaflow", "copy"]).is_err());
    }

    #[test]
    fn uninstall_defaults_to_dry_run_and_maps_selection_flags() {
        let Command::Uninstall(defaults) = Cli::parse_from(["tinaflow", "uninstall"]).command
        else {
            panic!("expected uninstall");
        };
        assert!(!defaults.apply);
        assert_eq!(defaults.options(), UninstallOptions::default());

        let Command::Uninstall(args) = Cli::parse_from([
            "tinaflow",
            "uninstall",
            "--all",
            "--apply",
            "--keep-config",
            "--keep-cache",
            "--keep-autostart",
            "--keep-package",
        ])
        .command
        else {
            panic!("expected uninstall");
        };
        assert!(args.apply);
        assert_eq!(
            args.options(),
            UninstallOptions {
                remove_config: false,
                remove_history_and_logs: true,
                remove_models_and_data: true,
                remove_cache: false,
                remove_autostart: false,
                remove_package: false,
            }
        );
        for flag in ["--remove-history", "--remove-models"] {
            let Command::Uninstall(args) = Cli::parse_from(["tinaflow", "uninstall", flag]).command
            else {
                panic!("expected uninstall");
            };
            assert_eq!(
                args.options().remove_history_and_logs,
                flag == "--remove-history"
            );
            assert_eq!(
                args.options().remove_models_and_data,
                flag == "--remove-models"
            );
        }
    }
}
