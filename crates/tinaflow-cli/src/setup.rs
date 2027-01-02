use std::{
    env, fs,
    io::{self, BufRead, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use tinaflow_core::{Config, SttEngine, XdgPaths};
use tinaflow_platform::{
    install_autostart, register_gnome_hotkey, DesktopEnvironment, PlatformEnv,
};
use tinaflow_stt::TinyAsrTranscriber;
use tokio::time::{sleep, Instant};

use crate::{ipc, Result};

pub fn prepare(paths: &XdgPaths, platform: PlatformEnv) -> Result<(Config, TinyAsrTranscriber)> {
    paths.ensure_dirs()?;
    let config = ensure_config(&paths.config_file())?;
    if config.stt.engine != SttEngine::TinyAsr {
        return Err("Only the tiny_asr speech-to-text engine is supported.".into());
    }
    let transcriber = TinyAsrTranscriber::new(&config.stt, paths)?;
    transcriber.ensure_models_downloaded()?;
    if platform.desktop == DesktopEnvironment::Gnome {
        register_gnome_hotkey(&config.hotkey, "tinaflow toggle")?;
    }
    Ok((config, transcriber))
}

fn ensure_config(path: &Path) -> Result<Config> {
    if !path.try_exists()? {
        Config::default().save(path)?;
    }
    Ok(Config::load(path)?)
}

pub async fn run(paths: &XdgPaths, platform: PlatformEnv) -> Result<()> {
    println!("Preparing Tinaflow and checking speech models...");
    let (config, _) = prepare(paths, platform)?;
    if platform.desktop != DesktopEnvironment::Gnome {
        println!("{}", platform.desktop.manual_hotkey_hint(&config));
    }
    if ask_autostart(io::stdin().lock(), io::stdout().lock())? {
        enable_autostart(paths)?;
    }
    launch_daemon(paths).await
}

fn ask_autostart(mut input: impl BufRead, mut output: impl Write) -> io::Result<bool> {
    let mut line = String::new();
    loop {
        write!(output, "Start Tinaflow automatically at login? [Y/n] ")?;
        output.flush()?;
        line.clear();
        if input.read_line(&mut line)? == 0 {
            writeln!(output, "\nSkipping autostart: no input.")?;
            return Ok(false);
        }
        match parse_autostart_answer(&line) {
            Some(answer) => return Ok(answer),
            None => writeln!(output, "Please answer yes or no.")?,
        }
    }
}

fn parse_autostart_answer(line: &str) -> Option<bool> {
    match line.trim().to_ascii_lowercase().as_str() {
        "" | "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

pub fn enable_autostart(paths: &XdgPaths) -> Result<()> {
    let executable = env::current_exe()?;
    install_autostart(paths, &autostart_command(&executable)?)?;
    println!("Autostart enabled: {}", paths.autostart_file().display());
    Ok(())
}

fn autostart_command(executable: &Path) -> Result<String> {
    let path = executable
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or("The executable path cannot be represented in an autostart entry.")?;
    let mut command = String::from("\"");
    for ch in path.chars() {
        match ch {
            '\\' => command.push_str(r"\\\"),
            '"' | '$' | '\x60' => command.push_str(r"\\"),
            '%' => command.push('%'),
            _ => {}
        }
        command.push(ch);
    }
    command.push_str("\" daemon");
    Ok(command)
}

async fn launch_daemon(paths: &XdgPaths) -> Result<()> {
    let bus = ipc::session().await?;
    if let Some(pid) = ipc::daemon_pid(&bus).await? {
        println!("Tinaflow daemon is already running (PID {pid}).");
        return Ok(());
    }
    let log_path = paths.logs_dir().join("daemon.log");
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let mut child = Command::new(env::current_exe()?)
        .arg("daemon")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(format!("Daemon exited ({status}). See {}.", log_path.display()).into());
        }
        if ipc::daemon_pid(&bus).await? == Some(child.id()) {
            println!("Tinaflow daemon started (PID {}).", child.id());
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                format!("Daemon did not start in time. See {}.", log_path.display()).into(),
            );
        }
        sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_prompt_defaults_to_yes_and_accepts_explicit_answers() {
        for (answer, expected) in [
            ("\n", Some(true)),
            (" Y \n", Some(true)),
            ("yes", Some(true)),
            ("N", Some(false)),
            (" no ", Some(false)),
            ("maybe", None),
        ] {
            assert_eq!(parse_autostart_answer(answer), expected);
        }
        let mut output = Vec::new();
        assert!(ask_autostart(&b"maybe\n\n"[..], &mut output).unwrap());
        assert!(String::from_utf8(output).unwrap().contains("[Y/n]"));
        assert!(!ask_autostart(&b""[..], Vec::new()).unwrap());
    }

    #[test]
    fn initialization_preserves_existing_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(ensure_config(&path).unwrap(), Config::default());
        let contents = "# custom hotkey\nhotkey = \"Alt+D\"\n";
        fs::write(&path, contents).unwrap();
        assert_eq!(ensure_config(&path).unwrap().hotkey, "Alt+D");
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }

    #[test]
    fn autostart_uses_the_current_executable_as_one_argument() {
        assert_eq!(
            autostart_command(Path::new("/home/user/my apps/tinaflow")).unwrap(),
            "\"/home/user/my apps/tinaflow\" daemon"
        );
        assert_eq!(
            autostart_command(Path::new("/my\\path/$user\"%f/tinaflow")).unwrap(),
            r#""/my\\\\path/\\$user\\"%%f/tinaflow" daemon"#
        );
    }
}
