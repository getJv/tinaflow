# Tinaflow agent guide

## Repository shape

Tinaflow is a virtual Cargo workspace. The root `Cargo.toml` has `[workspace]`
but no `[package]`; do not add one. Member crates live under `crates/`, and
shared package metadata such as the version belongs in `[workspace.package]`.
Crates inherit that version instead of keeping independent version numbers.

| Crate | Responsibility |
| --- | --- |
| `tinaflow-cli` | Command line, daemon, setup, and D-Bus IPC |
| `tinaflow-core` | Configuration, XDG paths, history, state, and uninstall planning |
| `tinaflow-audio` | Microphone recording and WAV decoding |
| `tinaflow-stt` | TinyASR model management and transcription |
| `tinaflow-platform` | Linux desktop detection, hotkeys, text delivery, and installation helpers |
| `tinaflow-tray` | Status tray icon and menu |
| `tinaflow-ui-cosmic` | Floating tray popovers for hotkeys, history, and uninstall |

## Commits and pull requests

- Use Semantic Commits in English.
- Keep the subject at most 50 characters.
- Use one focused pull request for each independent change.
- Merge pull requests by rebase.
- Run `cargo fmt --check` and `cargo test --workspace --lib --bins` before
  opening a pull request. For packaging changes, also run
  `./packaging/deb/build-deb.sh` when `dpkg-deb` is available.
- For tray popover changes, run `shellcheck scripts/e2e-ui-test.sh` and
  `./scripts/e2e-ui-test.sh`; inspect screenshots and logs in `target/e2e-ui/`.
- List desktop checks that a headless VM cannot perform, including microphone
  or PipeWire capture, GNOME shortcuts, the tray, `zenity` dialogs, Polkit
  prompts, and `makepkg`.

## Releases

Release Please uses `release-type = "simple"` with `extra-files`. Do not switch
it to `rust`: the virtual workspace root is not a package manifest, and the
Rust strategy rejects it.

Keep versions centralized in `[workspace.package]`. Release Please updates
`Cargo.toml`, `Cargo.lock`, `.config/version.txt`, `packaging/deb/control`, and
`packaging/arch/PKGBUILD`. Do not bump versions manually in ordinary feature or
fix pull requests.

Tags in the form `vX.Y.Z` trigger the Debian package workflow. Manual
prereleases use the **Release Debian package** workflow's channel or exact-tag
input.

## Linux desktop behavior

Tray popovers use the pure-Rust eframe/egui UI. Use
`docs/design/popover-visual-identity.md` as the design reference for window
dimensions, color tokens, copy, and mockups. Keep the implementation and the
specification synchronized when either changes.

On X11, keep the warm persistent popover runtime: prewarm it with the daemon,
then reposition, resize, show, hide, and repaint the same window. Hidden X11
popovers stay mouse-pass-through. Prepare the title, size, and position while
the window is hidden. Reveal it after the viewport reaches the target size,
reapply the outer position briefly after mapping, and retry focus during the
initial activation. Delay focus-loss dismissal long enough to avoid the
initial focus race. Do not tear down and recreate the OpenGL context for
ordinary open and close actions.

Winit X11 mouse-button events do not carry coordinates. Hit-test button
releases against the X server's current pointer position; do not reuse a
stale egui motion position after fast or synthetic pointer warps.

Wayland cannot reliably unmap and refocus a hidden top-level window. Keep the
close-and-recreate lifecycle there and do not force XWayland. The compositor
controls popover placement on Wayland.

`zenity` is only a fallback when no display is available or the native popover
cannot start. Do not make it the primary UI.

System package removal must go through `pkexec` and the desktop Polkit agent
for both dpkg and pacman. Do not replace it with `sudo`, direct root execution,
or a silent package-manager invocation. Preserve the uninstall dry run,
retention flags, symlink and overlap guards, and local `~/.local/bin/tinaflow`
fallback.

## Documentation and local skills

`README.md` is the user guide; keep this file for durable contributor and
agent conventions. Do not create a project-local skill for facts that fit
here. Add a skill under `.agents/skills/<name>/SKILL.md` only for a reusable
multi-step procedure with a clear trigger, and verify that the active agent
runtime discovers that directory before writing it.
