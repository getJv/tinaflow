# Tinaflow

Tinaflow is a Linux voice dictation tool. It records microphone audio, transcribes
it locally with TinyASR, and can type the result at the cursor or copy it to the
clipboard. The default models are downloaded on first run.

## Installation

### Debian / Pop!_OS

Download the `.deb` and `SHA256SUMS` for a release or prerelease from
[GitHub Releases](https://github.com/getJv/tinaflow/releases). With the GitHub
CLI, use the release tag shown on that page:

```sh
mkdir tinaflow-deb && cd tinaflow-deb
tag=v0.1.0  # replace with the release tag
gh release download "$tag" --repo getJv/tinaflow \
    --pattern '*.deb' --pattern 'SHA256SUMS'
sha256sum --check SHA256SUMS
sudo apt install ./tinaflow_*.deb
```

Recording uses PipeWire (`pw-record`) or ALSA (`arecord`).

#### Test prereleases

From a checkout on Debian or Pop!_OS, install the latest prerelease build of
`main` with:

```sh
./scripts/local-install.sh
```

The script reuses a matching prerelease or in-progress workflow run when one
exists. Otherwise it starts the **Release Debian package** workflow, waits for
it, verifies `SHA256SUMS`, reinstalls the `.deb`, and runs `tinaflow setup`.
Downloaded files stay in a temporary directory that is removed automatically.

Useful options:

```sh
./scripts/local-install.sh --tag beta       # use another prerelease channel
./scripts/local-install.sh --tag v0.1.0-rc.1 # use an exact tag
./scripts/local-install.sh --force          # rebuild even if up to date
./scripts/local-install.sh --no-setup       # install without running setup
./scripts/local-install.sh --dry-run        # print the plan without changing anything
```

The script needs the authenticated GitHub CLI (`gh`), `apt`, `sudo`, and
`sha256sum`. A channel creates a unique prerelease tag from the next patch
version and workflow run number; an exact version tag is used as given.

#### Build the package locally

From the repository root, with a current Rust toolchain, a C toolchain and
`dpkg-deb`, run:

```sh
./packaging/deb/build-deb.sh
version=$(sed -n 's/^Version: //p' packaging/deb/control)
sudo apt install \
    "./target/deb/tinaflow_${version}_$(dpkg --print-architecture).deb"
```

Build on the distribution where you plan to install the package.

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
on X11. On Wayland, Tinaflow uses native Wayland and the compositor
controls window placement. Press Esc or click away to dismiss a focused
popover. The [visual identity specification](docs/design/popover-visual-identity.md)
records the approved layout, color tokens, copy, and mockups.

The Rust UI uses your desktop's OpenGL runtime; no extra development
headers are needed. Tinaflow only tries `zenity` if there is no display
or the native popover cannot start.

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
| `uninstall` | Preview removal; add `--apply` to stop the daemon and remove selected components. |

## Configuration

`tinaflow setup` creates `config.toml` in Tinaflow's XDG configuration
directory, usually `~/.config/tinaflow/config.toml`. Run `tinaflow paths` to
see the exact locations on your system. The daemon reads the file when it
starts.

| Setting | Default | Purpose |
| --- | --- | --- |
| `hotkey` | `Super+Shift+D` | Dictation shortcut registered on GNOME. On other desktops, bind `tinaflow toggle` yourself. |
| `confirm_stop_with_enter` | `true` | When true, run `tinaflow stop` to finish recording. When false, the same hotkey stops recording. |
| `auto_copy_on_focus_failure` | `true` | Copy the transcription when typing at the cursor fails. |
| `history_limit` | `200` | Maximum number of saved transcriptions. |
| `stt.engine` | `tiny_asr` | Speech-to-text engine. Only `tiny_asr` is supported. |
| `stt.language` | `auto` | Language code passed to TinyASR. Use `auto` for automatic detection. |
| `stt.model_name` | `en-es-it-pt` | TinyASR model name. A custom `<name>.tzf` file must already exist in the models directory. |

## Uninstall

Run `tinaflow uninstall` to preview the removal plan. Add `--apply` to stop
the daemon and remove the selected components. By default, this removes the
installed package, autostart entry, configuration, and cache while keeping
transcriptions, logs, speech models, and other data. Add `--all` to remove
that data as well. To add only one group, use `--remove-history` for
transcriptions and logs or `--remove-models` for speech models and data.
Use `--keep-config`, `--keep-cache`, `--keep-autostart`, or `--keep-package`
to keep a component that the default plan would remove.

The tray uninstall dialog selects every component by default, including
history and models. Clear any components you want to keep before confirming.

System package removal calls `pkexec`; the desktop's Polkit agent handles
authentication. If neither dpkg nor pacman has a Tinaflow package, uninstall
removes `~/.local/bin/tinaflow` instead.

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

### X11 tray-popover E2E test

`./scripts/e2e-ui-test.sh` builds Tinaflow, starts an isolated Xvfb/Openbox
session with a docked test top panel and a StatusNotifier tray, clicks the
real D-Bus menu entries with `xdotool`, and checks that each popover opens and
closes with one click. Screenshots, daemon stderr, tray-host logs, image
analysis, and a summary report are written to a timestamped directory under
`target/e2e-ui/`; `target/e2e-ui/latest` points to the most recent run.

The Ubuntu dependencies can be installed automatically with:

```sh
./scripts/e2e-ui-test.sh --install-deps
```

Useful options:

```sh
./scripts/e2e-ui-test.sh --binary /path/to/tinaflow
./scripts/e2e-ui-test.sh --installed
./scripts/e2e-ui-test.sh --deb /path/to/tinaflow.deb
./scripts/e2e-ui-test.sh --build-deb
./scripts/e2e-ui-test.sh --out-dir /tmp/tinaflow-e2e
```

The harness exits nonzero when a responsiveness, rendering, anchoring, layout,
or unexpected-log check fails.

Licensed under the [PolyForm Shield License 1.0.0](LICENSE). See [NOTICE](NOTICE).
