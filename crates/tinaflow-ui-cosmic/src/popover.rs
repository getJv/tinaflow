use std::{
    cell::RefCell,
    env, io,
    sync::{atomic::Ordering, mpsc, OnceLock},
    thread,
    time::Duration,
};

use chrono::{DateTime, Local};
use eframe::egui::{
    self, vec2, Button, Color32, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Vec2,
    ViewportBuilder, ViewportCommand,
};
use tinaflow_core::{Config, DeliveryStatus, HistoryEntry, UninstallOptions};
use tinaflow_platform::{
    copy_to_clipboard, remove_installed_package, unregister_gnome_hotkey, PlatformEnv,
    PlatformError,
};
use winit::platform::{wayland::EventLoopBuilderExtWayland, x11::EventLoopBuilderExtX11};

use super::{has_uninstall_selection, placement::Anchor, NativeDialogFrontend, UiError};

const PANEL: Color32 = Color32::from_rgb(24, 28, 38);
const CARD: Color32 = Color32::from_rgb(32, 38, 50);
const LINE: Color32 = Color32::from_rgb(57, 67, 86);
const TEXT: Color32 = Color32::from_rgb(238, 242, 252);
const MUTED: Color32 = Color32::from_rgb(166, 179, 201);
const ACCENT: Color32 = Color32::from_rgb(164, 198, 255);
const ERROR: Color32 = Color32::from_rgb(255, 165, 163);

#[derive(Clone, Copy)]
pub(super) enum Page {
    Hotkey,
    History,
    Uninstall,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Hotkey => "Configure Hotkey",
            Self::History => "STT History",
            Self::Uninstall => "Uninstall",
        }
    }

    fn size(self) -> Vec2 {
        vec2(
            454.0,
            match self {
                Self::Hotkey => 360.0,
                Self::History => 500.0,
                Self::Uninstall => 570.0,
            },
        )
    }
}

type NativeResult = Option<Result<bool, UiError>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayBackend {
    Wayland,
    X11,
}

impl DisplayBackend {
    fn detect(mut is_set: impl FnMut(&str) -> bool) -> Option<Self> {
        if is_set("WAYLAND_DISPLAY") || is_set("WAYLAND_SOCKET") {
            Some(Self::Wayland)
        } else if is_set("DISPLAY") {
            Some(Self::X11)
        } else {
            None
        }
    }
}

struct Request {
    frontend: NativeDialogFrontend,
    page: Page,
    backend: DisplayBackend,
    reply: mpsc::Sender<NativeResult>,
}

pub(super) fn open(frontend: &NativeDialogFrontend, page: Page) -> NativeResult {
    if frontend.cancelled.load(Ordering::Relaxed) {
        return Some(Ok(false));
    }
    let backend =
        DisplayBackend::detect(|name| env::var(name).is_ok_and(|value| !value.is_empty()))?;

    // eframe caches winit's process-wide event loop on the thread that created it.
    static WORKER: OnceLock<Option<mpsc::Sender<Request>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Request>();
        match thread::Builder::new()
            .name("tinaflow-popover".into())
            .spawn(move || {
                for request in receiver {
                    let result = show(request.frontend, request.page, request.backend);
                    let _ = request.reply.send(result);
                }
            }) {
            Ok(_) => Some(sender),
            Err(error) => {
                tracing::warn!(%error, "could not start the native popover thread");
                None
            }
        }
    });
    let (reply, result) = mpsc::channel();
    worker
        .as_ref()?
        .send(Request {
            frontend: frontend.clone(),
            page,
            backend,
            reply,
        })
        .ok()?;
    receive_outcome(result)
}

fn receive_outcome(result: mpsc::Receiver<NativeResult>) -> NativeResult {
    match result.recv() {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(%error, "native popover worker stopped before replying");
            None
        }
    }
}

fn show(frontend: NativeDialogFrontend, page: Page, backend: DisplayBackend) -> NativeResult {
    if frontend.cancelled.load(Ordering::Relaxed) {
        return Some(Ok(false));
    }

    let anchor = match backend {
        DisplayBackend::Wayland => None,
        DisplayBackend::X11 => Anchor::query_x11(),
    };
    let mut viewport = ViewportBuilder::default()
        .with_app_id("tinaflow-popover")
        .with_title(page.title())
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_taskbar(false)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Dialog)
        .with_inner_size(page.size());
    if let Some(anchor) = &anchor {
        let (position, size) = anchor.layout(page.size(), 1.0);
        viewport = viewport.with_position(position).with_inner_size(size);
    }
    let options = eframe::NativeOptions {
        viewport,
        event_loop_builder: Some(Box::new(|builder| {
            EventLoopBuilderExtX11::with_any_thread(builder, true);
            EventLoopBuilderExtWayland::with_any_thread(builder, true);
        })),
        ..Default::default()
    };
    let mut opened = false;
    let mut outcome = Ok(false);
    match eframe::run_native(
        "Tinaflow",
        options,
        Box::new(|creation| {
            opened = true;
            configure_style(&creation.egui_ctx);
            let (view, issue) = match View::load(&frontend, page) {
                Ok(view) => (view, None),
                Err(error) => {
                    let issue = error.to_string();
                    outcome = Err(error);
                    (View::LoadError, Some(issue))
                }
            };
            Ok(Box::new(Popover {
                view,
                frontend,
                page,
                anchor,
                dismissal: Dismissal::default(),
                issue,
                removal: None,
                outcome: &mut outcome,
            }))
        }),
    ) {
        Ok(()) => Some(outcome),
        Err(error) if !opened => {
            tracing::warn!(%error, "could not initialize the native tray popover");
            None
        }
        Err(error) => Some(Err(io::Error::other(error.to_string()).into())),
    }
}

#[derive(Default)]
struct Dismissal {
    had_focus: bool,
}

impl Dismissal {
    fn should_close(&mut self, focused: bool, escape: bool, cancelled: bool) -> bool {
        self.had_focus |= focused;
        escape || cancelled || (self.had_focus && !focused)
    }
}

struct HotkeyEditor {
    current: Config,
    input: String,
}

struct History {
    entries: Vec<HistoryEntry>,
    copied: Option<usize>,
}

struct Uninstall {
    options: UninstallOptions,
    confirming: bool,
}

impl Default for Uninstall {
    fn default() -> Self {
        Self {
            options: UninstallOptions::complete(),
            confirming: false,
        }
    }
}

impl Uninstall {
    fn confirm_selection(&mut self) -> bool {
        self.confirming = has_uninstall_selection(self.options);
        self.confirming
    }
}

enum View {
    Hotkey(HotkeyEditor),
    HotkeyHint(String),
    History(History),
    Uninstall(Uninstall),
    LoadError,
}

impl View {
    fn load(frontend: &NativeDialogFrontend, page: Page) -> Result<Self, UiError> {
        Ok(match page {
            Page::Hotkey => {
                let current = Config::load(frontend.paths.config_file())?;
                Self::Hotkey(HotkeyEditor {
                    input: current.hotkey.clone(),
                    current,
                })
            }
            Page::History => Self::History(History {
                entries: frontend.history_entries()?,
                copied: None,
            }),
            Page::Uninstall => Self::Uninstall(Uninstall::default()),
        })
    }
}

struct Popover<'a> {
    frontend: NativeDialogFrontend,
    page: Page,
    view: View,
    dismissal: Dismissal,
    anchor: Option<Anchor>,
    issue: Option<String>,
    removal: Option<thread::JoinHandle<Result<bool, UiError>>>,
    outcome: &'a mut Result<bool, UiError>,
}

#[derive(Clone, Copy)]
enum Action {
    Close,
    SaveHotkey,
    Copy(usize),
    Remove,
}

impl eframe::App for Popover<'_> {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (focused, escape) = ctx.input(|i| {
            (
                i.viewport().focused.unwrap_or(false),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if self.finish_removal(ctx) {
            return;
        }
        if self.removal.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if self.removal.is_none()
            && self.dismissal.should_close(
                focused,
                escape,
                self.frontend.cancelled.load(Ordering::Relaxed),
            )
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));

        if let Some(anchor) = self.anchor.take() {
            let (position, size) = anchor.layout(self.page.size(), ctx.pixels_per_point());
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
        }
        let mut action = None;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, LINE))
                    .corner_radius(16)
                    .inner_margin(Margin::same(18)),
            )
            .show(ctx, |ui| {
                action = header(ui, self.page.title(), self.removal.is_none());
                ui.add_space(5.0);
                ui.separator();
                ui.add_space(4.0);
                if let Some(issue) = self.issue.as_deref() {
                    ui.label(RichText::new(issue).color(ERROR));
                    ui.add_space(6.0);
                }
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let body = match &mut self.view {
                            View::Hotkey(editor) => hotkey(ui, editor),
                            View::HotkeyHint(hint) => hotkey_hint(ui, hint),
                            View::History(history) => history_list(ui, history),
                            View::Uninstall(_) if self.removal.is_some() => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Removing the selected components…");
                                });
                                None
                            }
                            View::Uninstall(uninstall) => {
                                uninstall_view(ui, uninstall, &mut self.issue)
                            }
                            View::LoadError => None,
                        };
                        action = action.or(body);
                    });
            });
        if let Some(action) = action {
            self.act(ctx, action);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

impl Popover<'_> {
    fn finish_removal(&mut self, ctx: &egui::Context) -> bool {
        if !self.removal.as_ref().is_some_and(|job| job.is_finished()) {
            return false;
        }
        let result = self
            .removal
            .take()
            .expect("removal finished")
            .join()
            .unwrap_or_else(|_| {
                Err(io::Error::other("uninstall worker stopped unexpectedly").into())
            });
        match result {
            Ok(removed) => {
                *self.outcome = Ok(removed);
                ctx.send_viewport_cmd(ViewportCommand::Close);
                true
            }
            Err(error) => {
                self.issue = Some(error.to_string());
                // Package authentication can take focus away from the popover.
                self.dismissal = Dismissal::default();
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                false
            }
        }
    }

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        self.issue = None;
        let result = match (action, &mut self.view) {
            (Action::Close, _) => {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            (Action::SaveHotkey, View::Hotkey(editor)) => self
                .frontend
                .save_hotkey(&mut editor.current, &editor.input)
                .map(|hint| {
                    if let Some(hint) = hint {
                        self.view = View::HotkeyHint(hint);
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }),
            (Action::Copy(index), View::History(history)) => {
                history.copied = None;
                copy(&self.frontend.platform, &history.entries[index].text)
                    .map(|()| history.copied = Some(index))
                    .map_err(UiError::from)
            }
            (Action::Remove, View::Uninstall(uninstall)) if uninstall.confirming => {
                let frontend = self.frontend.clone();
                let options = uninstall.options;
                thread::Builder::new()
                    .name("tinaflow-uninstall".into())
                    .spawn(move || {
                        frontend.remove(options, unregister_gnome_hotkey, remove_installed_package)
                    })
                    .map(|job| self.removal = Some(job))
                    .map_err(UiError::from)
            }
            _ => return,
        };
        if let Err(error) = result {
            self.issue = Some(error.to_string());
        }
    }
}

fn copy(platform: &PlatformEnv, text: &str) -> Result<(), PlatformError> {
    // Keep ownership after the popover closes, even without a clipboard manager.
    thread_local! {
        static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
    }
    let copied = CLIPBOARD.with(|clipboard| {
        let mut clipboard = clipboard.borrow_mut();
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new().ok();
        }
        clipboard
            .as_mut()
            .is_some_and(|clipboard| clipboard.set_text(text).is_ok())
    });
    if copied {
        Ok(())
    } else {
        copy_to_clipboard(platform, text)
    }
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_stroke.color = LINE;
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(62, 77, 103);
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.active.bg_fill = Color32::from_rgb(70, 89, 120);
    visuals.widgets.active.weak_bg_fill = visuals.widgets.active.bg_fill;
    visuals.selection.bg_fill = Color32::from_rgb(54, 78, 119);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.button_padding = vec2(12.0, 5.0);
        style.url_in_tooltip = false;
    });
}

fn header(ui: &mut egui::Ui, title: &str, closable: bool) -> Option<Action> {
    let mut close = false;
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 12.0), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.0, ACCENT);
        ui.label(RichText::new("TINAFLOW").color(ACCENT).size(12.0).strong());
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            close = ui
                .add_enabled(closable, Button::new("×"))
                .on_hover_text("Close (Esc)")
                .clicked();
        });
    });
    ui.label(RichText::new(title).size(24.0).strong());
    close.then_some(Action::Close)
}

fn hotkey(ui: &mut egui::Ui, editor: &mut HotkeyEditor) -> Option<Action> {
    ui.label(RichText::new("Change the shortcut that starts dictation.").color(MUTED));
    ui.horizontal(|ui| {
        ui.label("Current shortcut");
        card().show(ui, |ui| {
            ui.label(
                RichText::new(&editor.current.hotkey)
                    .monospace()
                    .color(ACCENT),
            );
        });
    });
    ui.add_space(4.0);
    let label = ui.label(RichText::new("New shortcut").strong());
    ui.add(
        egui::TextEdit::singleline(&mut editor.input)
            .font(egui::TextStyle::Monospace)
            .hint_text("e.g. Super+Shift+D")
            .margin(Margin::symmetric(8, 6))
            .background_color(CARD)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id);
    ui.label(
        RichText::new("Separate the keys with + (for example, Super+Shift+D).")
            .size(12.0)
            .color(MUTED),
    );
    ui.add_space(4.0);
    buttons(ui, "Save", "Cancel", Action::SaveHotkey, false, true)
}

fn hotkey_hint(ui: &mut egui::Ui, hint: &str) -> Option<Action> {
    ui.label(RichText::new("Shortcut saved").color(ACCENT).strong());
    card().show(ui, |ui| {
        ui.add(egui::Label::new(hint).wrap().selectable(true));
    });
    ui.add_space(4.0);
    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
        ui.button("Done").clicked().then_some(Action::Close)
    })
    .inner
}

fn history_list(ui: &mut egui::Ui, history: &History) -> Option<Action> {
    if history.entries.is_empty() {
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("No transcriptions yet.").strong());
            ui.label(
                RichText::new("Your dictation will appear here after you record it.").color(MUTED),
            );
        });
        return None;
    }
    ui.label(RichText::new("Recent dictation, newest first.").color(MUTED));
    let mut action = None;
    for (index, entry) in history.entries.iter().enumerate() {
        card().show(ui, |ui| {
            ui.horizontal(|ui| {
                let delivery = match entry.delivery {
                    DeliveryStatus::InsertedAtCursor => "Inserted",
                    DeliveryStatus::SavedForCopy => "Saved",
                };
                ui.vertical(|ui| {
                    ui.label(RichText::new(history_time(entry.timestamp_unix)).strong());
                    ui.label(
                        RichText::new(format!("{}  ·  {delivery}", entry.language))
                            .color(MUTED)
                            .size(12.0),
                    );
                });
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if history.copied == Some(index) {
                        "Copied"
                    } else {
                        "Copy"
                    };
                    if ui
                        .add(
                            Button::new(RichText::new(label).color(ACCENT))
                                .stroke(Stroke::new(1.0_f32, LINE)),
                        )
                        .on_hover_text("Copy transcription")
                        .clicked()
                    {
                        action = Some(Action::Copy(index));
                    }
                });
            });
            ui.add(egui::Label::new(&entry.text).wrap().selectable(true));
        });
    }
    action
}

fn history_time(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .map_or_else(
            || "Unknown date".into(),
            |time| {
                time.with_timezone(&Local)
                    .format("%b %-d, %Y · %H:%M")
                    .to_string()
            },
        )
}

fn uninstall_view(
    ui: &mut egui::Ui,
    state: &mut Uninstall,
    issue: &mut Option<String>,
) -> Option<Action> {
    if state.confirming {
        ui.label(
            RichText::new("Permanently remove the selected components?")
                .size(17.0)
                .strong(),
        );
        ui.label(
            RichText::new("This cannot be undone. Unchecked components will be kept.").color(MUTED),
        );
        ui.add_space(8.0);
        return ui
            .with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                let remove = ui.add(destructive("Uninstall")).clicked();
                if ui.button("Back").clicked() {
                    state.confirming = false;
                    *issue = None;
                }
                remove.then_some(Action::Remove)
            })
            .inner;
    }
    ui.label(RichText::new("Choose what to remove from this computer.").color(MUTED));
    let options = &mut state.options;
    for (value, title, detail) in [
        (
            &mut options.remove_package,
            "Tinaflow installation",
            "Remove the installed app and command.",
        ),
        (
            &mut options.remove_autostart,
            "Start at login",
            "Remove the automatic startup entry.",
        ),
        (
            &mut options.remove_config,
            "Configuration and hotkey",
            "Remove saved preferences and shortcut.",
        ),
        (
            &mut options.remove_history_and_logs,
            "Transcriptions and logs",
            "Delete dictated text and diagnostic logs.",
        ),
        (
            &mut options.remove_models_and_data,
            "Speech models and data",
            "Remove downloaded models and app data.",
        ),
        (
            &mut options.remove_cache,
            "Temporary files and cache",
            "Clear cached files and temporary recordings.",
        ),
    ] {
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().interact_size.y = 19.0;
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, MUTED);
            ui.checkbox(value, RichText::new(title).strong());
            ui.horizontal(|ui| {
                ui.add_space(23.0);
                ui.label(RichText::new(detail).size(12.0).color(MUTED));
            });
        });
    }
    match buttons(
        ui,
        "Uninstall…",
        "Cancel",
        Action::Remove,
        true,
        has_uninstall_selection(state.options),
    ) {
        Some(Action::Remove) => {
            state.confirm_selection();
            *issue = None;
            None
        }
        action => action,
    }
}

fn card() -> Frame {
    Frame::new()
        .fill(CARD)
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 6))
}

fn destructive(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).color(Color32::WHITE).strong())
        .fill(Color32::from_rgb(156, 48, 59))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(202, 90, 103)))
}

fn buttons(
    ui: &mut egui::Ui,
    primary: &str,
    secondary: &str,
    action: Action,
    danger: bool,
    enabled: bool,
) -> Option<Action> {
    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
        let button = if danger {
            destructive(primary)
        } else {
            Button::new(RichText::new(primary).color(ACCENT).strong())
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(91, 123, 169)))
        };
        let clicked = ui.add_enabled(enabled, button).clicked();
        let close = ui.button(secondary).clicked();
        clicked.then_some(action).or(close.then_some(Action::Close))
    })
    .inner
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;
    use tinaflow_core::{HistoryStore, XdgPaths};
    use tinaflow_platform::{DesktopEnvironment, SessionType};

    use super::*;

    fn frontend(home: &TempDir) -> NativeDialogFrontend {
        NativeDialogFrontend::new(
            XdgPaths::from_base_dirs(home.path(), None, None, None, None).unwrap(),
            PlatformEnv {
                desktop: DesktopEnvironment::Cosmic,
                session: SessionType::Wayland,
            },
        )
    }

    #[test]
    fn waits_for_initial_focus_then_dismisses_on_focus_loss() {
        let mut dismissal = Dismissal::default();
        assert!(!dismissal.should_close(false, false, false));
        assert!(!dismissal.should_close(true, false, false));
        assert!(dismissal.should_close(false, false, false));
    }

    #[test]
    fn escape_and_daemon_cancellation_do_not_require_initial_focus() {
        assert!(Dismissal::default().should_close(false, true, false));
        assert!(Dismissal::default().should_close(false, false, true));
        let home = tempfile::tempdir().unwrap();
        let ui = frontend(&home);
        ui.cancel_dialogs();
        assert!(matches!(open(&ui, Page::Hotkey), Some(Ok(false))));
    }

    #[test]
    fn native_worker_outcomes_preserve_cancellation_and_enable_fallback() {
        let (reply, result) = mpsc::channel();
        reply.send(Some(Ok(false))).unwrap();
        assert!(matches!(receive_outcome(result), Some(Ok(false))));

        let (reply, result) = mpsc::channel();
        reply.send(None).unwrap();
        assert!(receive_outcome(result).is_none());

        let (reply, result) = mpsc::channel();
        drop(reply);
        assert!(receive_outcome(result).is_none());
    }

    #[test]
    fn display_detection_matches_winits_wayland_first_selection() {
        for wayland in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
            assert_eq!(
                DisplayBackend::detect(|name| [wayland, "DISPLAY"].contains(&name)),
                Some(DisplayBackend::Wayland)
            );
        }
        assert_eq!(
            DisplayBackend::detect(|name| name == "DISPLAY"),
            Some(DisplayBackend::X11)
        );
        assert_eq!(DisplayBackend::detect(|_| false), None);
    }

    #[test]
    fn uninstall_checks_all_six_components_but_requires_confirmation() {
        let mut state = Uninstall::default();
        assert_eq!(state.options, UninstallOptions::complete());
        assert!(!state.confirming);
        assert!(state.confirm_selection());
        assert!(state.confirming);
        state.options = crate::parse_uninstall_selection("");
        assert!(!state.confirm_selection());
        let selection = crate::parse_uninstall_selection("history");
        state.options = selection;
        assert!(state.confirm_selection());
        assert_eq!(state.options, selection);
    }

    #[test]
    fn loads_current_hotkey_and_preserves_validation_errors() {
        let home = tempfile::tempdir().unwrap();
        let ui = frontend(&home);
        ui.paths.ensure_dirs().unwrap();
        let config = Config {
            hotkey: "Super+K".into(),
            ..Config::default()
        };
        config.save(ui.paths.config_file()).unwrap();
        let View::Hotkey(mut editor) = View::load(&ui, Page::Hotkey).unwrap() else {
            panic!("expected a hotkey editor");
        };
        assert_eq!(editor.current, config);
        assert_eq!(editor.input, "Super+K");
        assert!(matches!(
            ui.save_hotkey(&mut editor.current, " "),
            Err(UiError::EmptyHotkey)
        ));
        assert_eq!(Config::load(ui.paths.config_file()).unwrap(), config);
        fs::write(ui.paths.config_file(), "hotkey = ]").unwrap();
        assert!(matches!(
            View::load(&ui, Page::Hotkey),
            Err(UiError::Config(_))
        ));
    }

    #[test]
    fn history_loads_empty_and_populated_states_and_reports_bad_data() {
        let home = tempfile::tempdir().unwrap();
        let ui = frontend(&home);
        ui.paths.ensure_dirs().unwrap();
        let View::History(history) = View::load(&ui, Page::History).unwrap() else {
            panic!("expected the history view");
        };
        assert!(history.entries.is_empty());
        let store = HistoryStore::new(ui.paths.history_file(), 10);
        let entry = HistoryEntry {
            id: "entry".into(),
            timestamp_unix: 1_717_171_717,
            text: "First line\nSecond line".into(),
            language: "en".into(),
            delivery: DeliveryStatus::SavedForCopy,
        };
        store.append(entry.clone()).unwrap();
        let View::History(history) = View::load(&ui, Page::History).unwrap() else {
            panic!("expected the history view");
        };
        assert_eq!(history.entries, [entry]);
        assert_eq!(history.copied, None);
        fs::write(ui.paths.history_file(), "bad history").unwrap();
        assert!(matches!(
            View::load(&ui, Page::History),
            Err(UiError::History(_))
        ));
        assert_eq!(history_time(u64::MAX), "Unknown date");
    }
}
