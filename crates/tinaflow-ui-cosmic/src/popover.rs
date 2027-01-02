use std::{
    cell::RefCell,
    env, io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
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
                Self::Uninstall => 740.0,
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
    anchor: Option<Anchor>,
    view: Result<View, UiError>,
    reply: mpsc::Sender<NativeResult>,
}

type ContextState = Arc<(Mutex<Option<Result<egui::Context, String>>>, Condvar)>;

struct Runtime {
    sender: mpsc::Sender<Request>,
    context: ContextState,
    stopped: Arc<AtomicBool>,
}

impl Runtime {
    fn start() -> Option<Self> {
        let (sender, receiver) = mpsc::channel();
        let context: ContextState = Arc::new((Mutex::new(None), Condvar::new()));
        let thread_context = Arc::clone(&context);
        let stopped = Arc::new(AtomicBool::new(false));
        let thread_stopped = Arc::clone(&stopped);
        thread::Builder::new()
            .name("tinaflow-popover".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_event_loop(receiver, thread_context);
                }));
                thread_stopped.store(true, Ordering::Relaxed);
            })
            .ok()?;
        Some(Self {
            sender,
            context,
            stopped,
        })
    }

    fn context(&self) -> Option<egui::Context> {
        let (lock, ready) = &*self.context;
        let mut state = lock.lock().ok()?;
        loop {
            if let Some(result) = state.as_ref() {
                return match result {
                    Ok(context) => Some(context.clone()),
                    Err(error) => {
                        tracing::warn!(%error, "could not initialize the native tray popover");
                        None
                    }
                };
            }
            if self.stopped.load(Ordering::Relaxed) {
                tracing::warn!("native popover worker stopped before initializing");
                return None;
            }
            let (next, _) = ready.wait_timeout(state, Duration::from_millis(100)).ok()?;
            state = next;
        }
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME.get_or_init(Runtime::start).as_ref()
}

fn persistent_runtime_supported(backend: DisplayBackend) -> bool {
    matches!(backend, DisplayBackend::X11)
}

pub(super) fn prewarm() {
    if DisplayBackend::detect(|name| env::var(name).is_ok_and(|value| !value.is_empty()))
        .is_some_and(persistent_runtime_supported)
    {
        runtime();
    }
}

fn publish_context(context: &ContextState, value: Result<egui::Context, String>) {
    let (lock, ready) = &**context;
    if let Ok(mut state) = lock.lock() {
        if state.is_none() {
            *state = Some(value);
            ready.notify_all();
        }
    }
}

fn run_event_loop(receiver: mpsc::Receiver<Request>, context: ContextState) {
    let viewport = ViewportBuilder::default()
        .with_app_id("tinaflow-popover")
        .with_title("Tinaflow")
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_taskbar(false)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Dialog)
        .with_mouse_passthrough(true)
        .with_visible(false)
        .with_inner_size(vec2(1.0, 1.0));
    let options = eframe::NativeOptions {
        viewport,
        event_loop_builder: Some(Box::new(|builder| {
            EventLoopBuilderExtX11::with_any_thread(builder, true);
            EventLoopBuilderExtWayland::with_any_thread(builder, true);
        })),
        ..Default::default()
    };
    let creation_context = Arc::clone(&context);
    let result = eframe::run_native(
        "Tinaflow",
        options,
        Box::new(move |creation| {
            configure_style(&creation.egui_ctx);
            publish_context(&creation_context, Ok(creation.egui_ctx.clone()));
            Ok(Box::new(RuntimeApp::new(receiver)))
        }),
    );
    if let Err(error) = result {
        publish_context(&context, Err(error.to_string()));
    }
}

pub(super) fn open(frontend: &NativeDialogFrontend, page: Page) -> NativeResult {
    if frontend.cancelled.load(Ordering::Relaxed) {
        return Some(Ok(false));
    }
    let backend =
        DisplayBackend::detect(|name| env::var(name).is_ok_and(|value| !value.is_empty()))?;
    let anchor = match backend {
        DisplayBackend::Wayland => None,
        DisplayBackend::X11 => Anchor::query_x11(),
    };
    let view = View::load(frontend, page);
    let (reply, result) = mpsc::channel();
    let request = Request {
        frontend: frontend.clone(),
        page,
        anchor,
        view,
        reply,
    };
    if persistent_runtime_supported(backend) {
        let runtime = runtime()?;
        let context = runtime.context()?;
        runtime.sender.send(request).ok()?;
        context.request_repaint();
        receive_runtime_outcome(result, runtime)
    } else {
        legacy_worker()?.send(request).ok()?;
        receive_outcome(result)
    }
}

fn receive_runtime_outcome(
    result: mpsc::Receiver<NativeResult>,
    runtime: &Runtime,
) -> NativeResult {
    loop {
        match result.recv_timeout(Duration::from_millis(100)) {
            Ok(outcome) => return outcome,
            Err(mpsc::RecvTimeoutError::Timeout) if runtime.stopped() => {
                tracing::warn!("native popover worker stopped before replying");
                return None;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                tracing::warn!("native popover worker stopped before replying");
                return None;
            }
        }
    }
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

fn legacy_worker() -> Option<&'static mpsc::Sender<Request>> {
    static WORKER: OnceLock<Option<mpsc::Sender<Request>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Request>();
            thread::Builder::new()
                .name("tinaflow-popover-wayland".into())
                .spawn(move || {
                    for request in receiver {
                        let reply = request.reply.clone();
                        let result = show_legacy(request);
                        let _ = reply.send(result);
                    }
                })
                .ok()?;
            Some(sender)
        })
        .as_ref()
}

fn show_legacy(request: Request) -> NativeResult {
    if request.frontend.cancelled.load(Ordering::Relaxed) {
        return Some(Ok(false));
    }
    let page = request.page;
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
    if let Some(anchor) = &request.anchor {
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
    let opened = Arc::new(AtomicBool::new(false));
    let creation_opened = Arc::clone(&opened);
    let shared = Rc::new(RefCell::new(None));
    let creation_popover = Rc::clone(&shared);
    let result = eframe::run_native(
        "Tinaflow",
        options,
        Box::new(move |creation| {
            creation_opened.store(true, Ordering::Relaxed);
            configure_style(&creation.egui_ctx);
            *creation_popover.borrow_mut() = Some(Popover::new(request));
            Ok(Box::new(LegacyPopoverApp {
                popover: Rc::clone(&creation_popover),
            }))
        }),
    );
    let outcome = shared
        .borrow_mut()
        .take()
        .map(|popover: Popover| popover.outcome)
        .unwrap_or(Ok(false));
    match result {
        Ok(()) => Some(outcome),
        Err(error) if !opened.load(Ordering::Relaxed) => {
            tracing::warn!(%error, "could not initialize the native tray popover");
            None
        }
        Err(error) => Some(Err(io::Error::other(error.to_string()).into())),
    }
}

struct RuntimeApp {
    receiver: mpsc::Receiver<Request>,
    active: Option<Popover>,
}

impl RuntimeApp {
    fn new(receiver: mpsc::Receiver<Request>) -> Self {
        Self {
            receiver,
            active: None,
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        if self.active.is_some() {
            return;
        }
        let Ok(request) = self.receiver.try_recv() else {
            return;
        };
        if request.frontend.cancelled.load(Ordering::Relaxed) {
            let _ = request.reply.send(Some(Ok(false)));
            return;
        }
        let popover = Popover::new(request);
        show_window(ctx, popover.page, popover.anchor.as_ref());
        self.active = Some(popover);
    }

    fn close_active(&mut self, ctx: &egui::Context) {
        if let Some(popover) = self.active.take() {
            popover.finish();
        }
        hide_window(ctx);
        ctx.request_repaint();
    }
}

impl eframe::App for RuntimeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self
                .active
                .as_ref()
                .is_some_and(|popover| popover.close_behavior() == CloseBehavior::CloseNow)
            {
                self.close_active(ctx);
                return;
            }
        }
        if self.active.is_none() {
            hide_window(ctx);
            return;
        }
        let should_close = self.active.as_mut().expect("active popover").update(ctx);
        if should_close {
            self.close_active(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

fn show_window(ctx: &egui::Context, page: Page, anchor: Option<&Anchor>) {
    let mut size = page.size();
    let position = anchor.map(|anchor| {
        let (position, anchored_size) = anchor.layout(size, ctx.pixels_per_point());
        size = anchored_size;
        position
    });
    ctx.send_viewport_cmd(ViewportCommand::Title(page.title().into()));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    if let Some(position) = position {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
    }
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    ctx.request_repaint();
}

fn hide_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(true));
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UninstallComponent {
    Package,
    Autostart,
    Config,
    History,
    Models,
    Cache,
}

#[derive(Clone, Copy)]
struct UninstallItem {
    component: UninstallComponent,
    title: &'static str,
    detail: &'static str,
}

const UNINSTALL_ITEMS: [UninstallItem; 6] = [
    UninstallItem {
        component: UninstallComponent::Package,
        title: "Tinaflow installation",
        detail: "Remove the installed app and command.",
    },
    UninstallItem {
        component: UninstallComponent::Autostart,
        title: "Start at login",
        detail: "Remove the automatic startup entry.",
    },
    UninstallItem {
        component: UninstallComponent::Config,
        title: "Configuration and hotkey",
        detail: "Remove saved preferences and shortcut.",
    },
    UninstallItem {
        component: UninstallComponent::History,
        title: "Transcriptions and logs",
        detail: "Delete dictated text and diagnostic logs.",
    },
    UninstallItem {
        component: UninstallComponent::Models,
        title: "Speech models and data",
        detail: "Remove downloaded models and app data.",
    },
    UninstallItem {
        component: UninstallComponent::Cache,
        title: "Temporary files and cache",
        detail: "Clear cached files and temporary recordings.",
    },
];

fn uninstall_option_mut(
    options: &mut UninstallOptions,
    component: UninstallComponent,
) -> &mut bool {
    match component {
        UninstallComponent::Package => &mut options.remove_package,
        UninstallComponent::Autostart => &mut options.remove_autostart,
        UninstallComponent::Config => &mut options.remove_config,
        UninstallComponent::History => &mut options.remove_history_and_logs,
        UninstallComponent::Models => &mut options.remove_models_and_data,
        UninstallComponent::Cache => &mut options.remove_cache,
    }
}

fn uninstall_option(options: &UninstallOptions, component: UninstallComponent) -> bool {
    match component {
        UninstallComponent::Package => options.remove_package,
        UninstallComponent::Autostart => options.remove_autostart,
        UninstallComponent::Config => options.remove_config,
        UninstallComponent::History => options.remove_history_and_logs,
        UninstallComponent::Models => options.remove_models_and_data,
        UninstallComponent::Cache => options.remove_cache,
    }
}

fn selected_uninstall_count(options: &UninstallOptions) -> usize {
    UNINSTALL_ITEMS
        .iter()
        .filter(|item| uninstall_option(options, item.component))
        .count()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseBehavior {
    CloseNow,
    StayOpen,
}

struct Popover {
    frontend: NativeDialogFrontend,
    page: Page,
    view: View,
    dismissal: Dismissal,
    anchor: Option<Anchor>,
    anchor_until: Option<Instant>,
    issue: Option<String>,
    removal: Option<thread::JoinHandle<Result<bool, UiError>>>,
    outcome: Result<bool, UiError>,
    reply: mpsc::Sender<NativeResult>,
}

impl Popover {
    fn new(request: Request) -> Self {
        let Request {
            frontend,
            page,
            anchor,
            view,
            reply,
        } = request;
        let (view, issue, outcome) = match view {
            Ok(view) => (view, None, Ok(false)),
            Err(error) => {
                let issue = error.to_string();
                (View::LoadError, Some(issue), Err(error))
            }
        };
        Self {
            frontend,
            page,
            view,
            dismissal: Dismissal::default(),
            anchor_until: anchor
                .as_ref()
                .map(|_| Instant::now() + Duration::from_secs(2)),
            anchor,
            issue,
            removal: None,
            outcome,
            reply,
        }
    }

    fn finish(self) {
        let _ = self.reply.send(Some(self.outcome));
    }

    fn close_behavior(&self) -> CloseBehavior {
        if self.removal.is_some() {
            CloseBehavior::StayOpen
        } else {
            CloseBehavior::CloseNow
        }
    }

    fn update(&mut self, ctx: &egui::Context) -> bool {
        let (focused, escape) = ctx.input(|i| {
            (
                i.viewport().focused.unwrap_or(false),
                i.key_pressed(egui::Key::Escape),
            )
        });
        self.reapply_anchor(ctx);
        if self.finish_removal(ctx) {
            return true;
        }
        if self.removal.is_none()
            && self.dismissal.should_close(
                focused,
                escape,
                self.frontend.cancelled.load(Ordering::Relaxed),
            )
        {
            return true;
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
        action.is_some_and(|action| self.act(action))
    }

    fn reapply_anchor(&mut self, ctx: &egui::Context) {
        let Some(until) = self.anchor_until else {
            return;
        };
        if Instant::now() >= until {
            self.anchor_until = None;
            return;
        }
        if let Some(anchor) = &self.anchor {
            let (position, _) = anchor.layout(self.page.size(), ctx.pixels_per_point());
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
        }
    }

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
                self.outcome = Ok(removed);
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

    fn act(&mut self, action: Action) -> bool {
        self.issue = None;
        if matches!(action, Action::Close) {
            return true;
        }
        let close_on_success = matches!(action, Action::SaveHotkey);
        let result: Result<Option<String>, UiError> = match (action, &mut self.view) {
            (Action::SaveHotkey, View::Hotkey(editor)) => self
                .frontend
                .save_hotkey(&mut editor.current, &editor.input),
            (Action::Copy(index), View::History(history)) => {
                history.copied = None;
                copy(&self.frontend.platform, &history.entries[index].text)
                    .map(|()| {
                        history.copied = Some(index);
                        None
                    })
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
                    .map(|job| {
                        self.removal = Some(job);
                        None
                    })
                    .map_err(UiError::from)
            }
            _ => return false,
        };
        match result {
            Ok(Some(hint)) => self.view = View::HotkeyHint(hint),
            Ok(None) if close_on_success => return true,
            Ok(None) => {}
            Err(error) => self.issue = Some(error.to_string()),
        }
        false
    }
}

struct LegacyPopoverApp {
    popover: Rc<RefCell<Option<Popover>>>,
}

impl eframe::App for LegacyPopoverApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        let should_close = {
            let mut shared = self.popover.borrow_mut();
            let Some(popover) = shared.as_mut() else {
                return;
            };
            if popover.removal.is_some() && close_requested {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            popover.update(ctx)
        };
        if should_close {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

#[derive(Clone, Copy)]
enum Action {
    Close,
    SaveHotkey,
    Copy(usize),
    Remove,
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
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("REMOVE COMPONENTS")
                .size(11.0)
                .color(ACCENT)
                .strong(),
        );
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!(
                    "{} of {} selected",
                    selected_uninstall_count(&state.options),
                    UNINSTALL_ITEMS.len()
                ))
                .size(12.0)
                .color(MUTED),
            );
        });
    });
    ui.add_space(4.0);
    let options = &mut state.options;
    for item in UNINSTALL_ITEMS {
        uninstall_row(ui, item, uninstall_option_mut(options, item.component));
        ui.add_space(6.0);
    }
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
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

fn uninstall_row(ui: &mut egui::Ui, item: UninstallItem, selected: &mut bool) {
    Frame::new()
        .fill(CARD)
        .corner_radius(10)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().interact_size.y = 24.0;
            ui.checkbox(selected, RichText::new(item.title).strong());
            ui.horizontal(|ui| {
                ui.add_space(23.0);
                ui.label(RichText::new(item.detail).size(12.0).color(MUTED));
            });
        });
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

    fn popover(home: &TempDir) -> (Popover, mpsc::Receiver<NativeResult>) {
        let (reply, result) = mpsc::channel();
        let request = Request {
            frontend: frontend(home),
            page: Page::Uninstall,
            anchor: None,
            view: Ok(View::Uninstall(Uninstall::default())),
            reply,
        };
        (Popover::new(request), result)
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
    fn finishing_a_popover_replies_without_waiting_for_another_frame() {
        let home = tempfile::tempdir().unwrap();
        let (popover, result) = popover(&home);
        popover.finish();
        assert!(matches!(result.try_recv(), Ok(Some(Ok(false)))));
    }

    #[test]
    fn popover_close_is_immediate_only_when_no_removal_is_running() {
        let home = tempfile::tempdir().unwrap();
        let (mut popover, _) = popover(&home);
        assert_eq!(popover.close_behavior(), CloseBehavior::CloseNow);
        popover.removal = Some(thread::spawn(|| -> Result<bool, UiError> { Ok(false) }));
        assert_eq!(popover.close_behavior(), CloseBehavior::StayOpen);
    }

    #[test]
    fn popover_close_preserves_the_initial_load_error() {
        let home = tempfile::tempdir().unwrap();
        let (reply, result) = mpsc::channel();
        let request = Request {
            frontend: frontend(&home),
            page: Page::Hotkey,
            anchor: None,
            view: Err(UiError::EmptyHotkey),
            reply,
        };
        Popover::new(request).finish();
        assert!(matches!(
            result.try_recv(),
            Ok(Some(Err(UiError::EmptyHotkey)))
        ));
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
    fn a_stopped_runtime_enables_fallback_instead_of_blocking() {
        let (sender, _requests) = mpsc::channel();
        let runtime = Runtime {
            sender,
            context: Arc::new((Mutex::new(None), Condvar::new())),
            stopped: Arc::new(AtomicBool::new(true)),
        };
        assert!(runtime.context().is_none());
        let (_reply, result) = mpsc::channel();
        assert!(receive_runtime_outcome(result, &runtime).is_none());
    }

    #[test]
    fn only_x11_uses_the_persistent_hidden_runtime() {
        assert!(persistent_runtime_supported(DisplayBackend::X11));
        assert!(!persistent_runtime_supported(DisplayBackend::Wayland));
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
    fn uninstall_item_metadata_covers_six_balanced_rows() {
        assert_eq!(UNINSTALL_ITEMS.len(), 6);
        assert_eq!(
            UNINSTALL_ITEMS.map(|item| item.component),
            [
                UninstallComponent::Package,
                UninstallComponent::Autostart,
                UninstallComponent::Config,
                UninstallComponent::History,
                UninstallComponent::Models,
                UninstallComponent::Cache,
            ]
        );
        assert!(UNINSTALL_ITEMS
            .iter()
            .all(|item| !item.title.is_empty() && !item.detail.is_empty()));
        let complete = UninstallOptions::complete();
        assert_eq!(selected_uninstall_count(&complete), UNINSTALL_ITEMS.len());
        assert!(UNINSTALL_ITEMS
            .iter()
            .all(|item| uninstall_option(&complete, item.component)));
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
