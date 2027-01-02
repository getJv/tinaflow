# Tinaflow

Tinaflow is a Linux voice dictation tool. It records microphone audio, transcribes
it locally with TinyASR, and can type the result at the cursor or copy it to the
clipboard. The default models are downloaded on first run.

## Installation

### Debian / Pop!_OS

From the repository root, with a current Rust toolchain, a C toolchain and
`dpkg-deb`, run:

```sh
./packaging/deb/build-deb.sh
sudo apt install "./target/deb/tinaflow_0.1.0_$(dpkg --print-architecture).deb"
```

Build on the distribution where you plan to install the package. Recording uses
PipeWire (`pw-record`) or ALSA (`arecord`).

### Arch Linux / Sway

With Arch's `base-devel` installed, build from this checkout as a regular user:

```sh
cd packaging/arch
makepkg -si
```

The package depends on PipeWire. Install `wtype` and `wl-clipboard` for
typing and clipboard support on Sway, or `xdotool` and `xclip` on X11.

### Tray popovers

Use the tray menu to change your hotkey, copy recent transcriptions, or
choose components to uninstall. The dark popover opens near the pointer
on X11 (including XWayland when available). On native Wayland without
XWayland, the compositor controls window placement. Press Esc or click
away to dismiss a focused popover.

The Rust UI uses your desktop's OpenGL runtime; no extra development
headers are needed. Tinaflow only tries `zenity` if there is no display
or the native popover cannot initialize.

## Usage

Run `tinaflow setup` in your desktop session. It prepares the models, offers
to enable login autostart, and launches the daemon. GNOME gets the default
Super+Shift+D shortcut automatically; on other desktops, bind it to
`tinaflow toggle`. On Sway, add the following to your config:

```text
bindsym Mod4+Shift+d exec tinaflow toggle
```

If your Sway session does not run XDG autostart entries, add
`exec tinaflow daemon` there to launch Tinaflow at login.

Use the shortcut or `tinaflow toggle` to start recording, then run
`tinaflow stop` to transcribe. To let the same shortcut stop recording, set
`confirm_stop_with_enter = false` in the configuration and restart the daemon.

| Command (after `tinaflow`) | Purpose |
| --- | --- |
| `setup` (alias `init`) | Prepare models, configure shortcuts, and start the daemon. |
| `daemon` | Run the service in the foreground. |
| `toggle` / `stop` / `status` | Start dictation, stop and transcribe, or show the current state. |
| `paths` / `config` | Show file locations or print the current TOML configuration. |
| `history` / `copy <id>` | List saved transcriptions or copy one to the clipboard. |
| `desktop-info` | Show the detected desktop and session type. |
| `install-autostart` | Enable autostart on login for the current user. |
| `uninstall` | Preview removal; add `--apply` to stop the daemon and perform removal. Include `--all` to also remove history, logs, models, and data. |

## Workspace

| Crate | Role |
| --- | --- |
| `tinaflow-cli` | The `tinaflow` binary, daemon, setup, and D-Bus IPC. |
| `tinaflow-core` | Configuration, XDG paths, history, dictation state, and uninstall planning. |
| `tinaflow-audio` | Microphone recording and WAV decoding. |
| `tinaflow-stt` | TinyASR model management and transcription. |
| `tinaflow-platform` | Linux desktop detection, hotkeys, text delivery, and installation helpers. |
| `tinaflow-tray` | Status tray icon and menu. |
| `tinaflow-ui-cosmic` | Floating tray popovers for hotkeys, history, and uninstall. |

Run `cargo test --workspace --lib --bins` to test the workspace.

Licensed under the [PolyForm Shield License 1.0.0](LICENSE). See [NOTICE](NOTICE).
