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
    self, pos2, vec2, Align, Align2, Color32, FontId, Frame, Layout, Margin, Pos2, RichText,
    ScrollArea, Stroke, StrokeKind, Vec2, ViewportBuilder, ViewportCommand,
};
use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use tinaflow_core::{Config, DeliveryStatus, HistoryEntry, UninstallOptions};
use tinaflow_platform::{
    copy_to_clipboard, remove_installed_package, unregister_gnome_hotkey, PlatformEnv,
    PlatformError,
};
use winit::platform::{wayland::EventLoopBuilderExtWayland, x11::EventLoopBuilderExtX11};
use x11rb::protocol::xproto::ConnectionExt as _;

use super::{has_uninstall_selection, placement::Anchor, NativeDialogFrontend, UiError};

const BG_PANEL: Color32 = Color32::from_rgb(20, 23, 31);
const BG_SURFACE: Color32 = Color32::from_rgb(27, 31, 42);
const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(35, 40, 54);
const BG_INPUT: Color32 = Color32::from_rgb(16, 19, 26);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(39, 45, 61);
const DIVIDER: Color32 = Color32::from_rgb(34, 39, 54);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(240, 243, 249);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(156, 165, 184);
const TEXT_MUTED: Color32 = Color32::from_rgb(110, 119, 139);
const ACCENT_FILL: Color32 = Color32::from_rgb(43, 116, 228);
const ACCENT_FILL_HOVER: Color32 = Color32::from_rgb(58, 130, 240);
const ACCENT_TEXT: Color32 = Color32::from_rgb(104, 173, 255);
const ACCENT_SUBTLE: Color32 = Color32::from_rgb(24, 38, 60);
const ACCENT_BORDER: Color32 = Color32::from_rgb(43, 76, 126);
const SUCCESS_TEXT: Color32 = Color32::from_rgb(62, 207, 142);
const SUCCESS_SUBTLE: Color32 = Color32::from_rgb(21, 44, 36);
const DANGER_FILL: Color32 = Color32::from_rgb(185, 50, 59);
const DANGER_FILL_HOVER: Color32 = Color32::from_rgb(207, 61, 71);
const DANGER_BORDER: Color32 = Color32::from_rgb(223, 90, 99);
const DANGER_TEXT: Color32 = Color32::from_rgb(242, 116, 116);
const DANGER_SUBTLE: Color32 = Color32::from_rgb(44, 24, 29);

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
            380.0,
            match self {
                Self::Hotkey => 252.0,
                Self::History => 412.0,
                Self::Uninstall => 396.0,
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
        wake_runtime(context);
        receive_runtime_outcome(result, runtime)
    } else {
        legacy_worker()?.send(request).ok()?;
        receive_outcome(result)
    }
}

fn wake_runtime(context: egui::Context) {
    let _ = thread::Builder::new()
        .name("tinaflow-popover-wake".into())
        .spawn(move || {
            for _ in 0..10 {
                context.request_repaint();
                thread::sleep(Duration::from_millis(40));
            }
        });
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
            let mut popover = Popover::new(request);
            popover.mark_revealed();
            *creation_popover.borrow_mut() = Some(popover);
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
        let mut popover = Popover::new(request);
        let (size, position) = window_layout(ctx, popover.page, popover.anchor.as_ref());
        popover.window_size = size;
        popover.window_position = position;
        prepare_window(ctx, popover.page, size, position);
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
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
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
        let popover = self.active.as_mut().expect("active popover");
        let should_close = popover.update(ctx, frame);
        if !popover.revealed {
            let size_ready = ctx
                .input(|input| input.viewport().inner_rect.map(|rect| rect.size()))
                .is_some_and(|size| (size - popover.window_size).length() < 2.0);
            if size_ready || popover.prepare_started.elapsed() > Duration::from_secs(1) {
                reveal_window(ctx, popover);
                popover.mark_revealed();
            }
            ctx.request_repaint();
        }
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

fn window_layout(ctx: &egui::Context, page: Page, anchor: Option<&Anchor>) -> (Vec2, Option<Pos2>) {
    let mut size = page.size();
    let position = anchor.map(|anchor| {
        let (position, anchored_size) = anchor.layout(size, ctx.pixels_per_point());
        size = anchored_size;
        position
    });
    (size, position)
}

fn prepare_window(ctx: &egui::Context, page: Page, size: Vec2, position: Option<Pos2>) {
    ctx.send_viewport_cmd(ViewportCommand::Title(page.title().into()));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    if let Some(position) = position {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
    }
    ctx.request_repaint();
}

fn reveal_window(ctx: &egui::Context, popover: &Popover) {
    ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    if let Some(position) = popover.window_position {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
    }
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    ctx.request_repaint();
}

// winit's X11 button events carry no coordinates, so egui can reuse a stale
// motion position after a synthetic or fast pointer warp. The X server is the
// authoritative source for those clicks.
fn corrected_click_id() -> egui::Id {
    egui::Id::new("tinaflow-corrected-click")
}

fn set_corrected_click(ctx: &egui::Context, position: Option<Pos2>) {
    ctx.data_mut(|data| {
        if let Some(position) = position {
            data.insert_temp(corrected_click_id(), position);
        } else {
            data.remove::<Pos2>(corrected_click_id());
        }
    });
}

fn response_or_corrected_click(response: &egui::Response) -> bool {
    if let Some(position) = response
        .ctx
        .data(|data| data.get_temp::<Pos2>(corrected_click_id()))
    {
        return response.interact_rect.shrink(0.5).contains(position);
    }
    response.clicked()
}

fn x11_window(frame: &eframe::Frame) -> Option<u32> {
    let handle = frame.window_handle().ok()?;
    let RawWindowHandle::Xlib(xlib) = handle.as_raw() else {
        return None;
    };
    u32::try_from(xlib.window).ok()
}

fn x11_pointer_position(
    connection: &x11rb::rust_connection::RustConnection,
    window: u32,
    scale: f32,
) -> Option<Pos2> {
    let reply = connection.query_pointer(window).ok()?.reply().ok()?;
    Some(pos2(
        f32::from(reply.win_x) / scale,
        f32::from(reply.win_y) / scale,
    ))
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
    fn should_close(
        &mut self,
        focused: bool,
        escape: bool,
        cancelled: bool,
        close_on_focus_loss: bool,
    ) -> bool {
        self.had_focus |= focused;
        escape || cancelled || (close_on_focus_loss && self.had_focus && !focused)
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
        title: "App & CLI",
        detail: "Binary & package",
    },
    UninstallItem {
        component: UninstallComponent::Autostart,
        title: "Autostart",
        detail: "Login entry",
    },
    UninstallItem {
        component: UninstallComponent::Config,
        title: "Config & hotkey",
        detail: "Settings & shortcut",
    },
    UninstallItem {
        component: UninstallComponent::History,
        title: "History & logs",
        detail: "Transcripts & logs",
    },
    UninstallItem {
        component: UninstallComponent::Models,
        title: "Speech models",
        detail: "Downloaded models",
    },
    UninstallItem {
        component: UninstallComponent::Cache,
        title: "Cache",
        detail: "Temp files",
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
    window_size: Vec2,
    window_position: Option<Pos2>,
    prepare_started: Instant,
    revealed: bool,
    revealed_at: Option<Instant>,
    focus_until: Option<Instant>,
    physical_press_position: Option<Pos2>,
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
            window_size: page.size(),
            window_position: None,
            prepare_started: Instant::now(),
            revealed: false,
            revealed_at: None,
            focus_until: None,
            physical_press_position: None,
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

    fn mark_revealed(&mut self) {
        if self.revealed {
            return;
        }
        self.revealed = true;
        self.revealed_at = Some(Instant::now());
        self.focus_until = Some(Instant::now() + Duration::from_secs(2));
    }

    fn update(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> bool {
        let (focused, escape, pointer_buttons) = ctx.input(|i| {
            (
                i.viewport().focused.unwrap_or(false),
                i.key_pressed(egui::Key::Escape),
                i.events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            ..
                        } => Some((*pos, *pressed)),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let corrected_click =
            self.track_corrected_click(frame, ctx.pixels_per_point(), &pointer_buttons);
        set_corrected_click(ctx, corrected_click);
        let viewport_height =
            ctx.input(|input| input.viewport().inner_rect.map(|rect| rect.height()));
        if self.revealed {
            if focused {
                self.focus_until = None;
            } else if self.focus_until.is_some_and(|until| Instant::now() < until) {
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            } else {
                self.focus_until = None;
            }
        }
        self.reapply_anchor(ctx);
        if self.finish_removal(ctx) {
            return true;
        }
        let close_on_focus_loss = self.revealed
            && self
                .revealed_at
                .is_some_and(|shown| shown.elapsed() >= Duration::from_millis(500));
        if self.removal.is_none()
            && self.dismissal.should_close(
                focused,
                escape,
                self.frontend.cancelled.load(Ordering::Relaxed),
                close_on_focus_loss,
            )
        {
            return true;
        }

        let mut action = None;
        let accent = match self.page {
            Page::Uninstall => DANGER_TEXT,
            _ => ACCENT_TEXT,
        };
        let history_count = match &self.view {
            View::History(history) => Some(history.entries.len()),
            _ => None,
        };
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(14, 12)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                action = header(
                    ui,
                    self.page.title(),
                    accent,
                    self.removal.is_none(),
                    history_count,
                );
                ui.add_space(10.0);
                divider(ui);
                ui.add_space(10.0);
                if let Some(issue) = self.issue.as_deref() {
                    ui.label(RichText::new(issue).size(11.5).color(DANGER_TEXT));
                    ui.add_space(6.0);
                }
                let body = match &mut self.view {
                    View::Hotkey(editor) => {
                        fixed_height_view(ui, self.page, viewport_height, |ui| hotkey(ui, editor))
                    }
                    View::HotkeyHint(hint) => {
                        fixed_height_view(ui, self.page, viewport_height, |ui| {
                            hotkey_hint(ui, hint)
                        })
                    }
                    View::History(history) => history_list(ui, history),
                    View::Uninstall(_) if self.removal.is_some() => {
                        fixed_height_view(ui, self.page, viewport_height, uninstall_removing)
                    }
                    View::Uninstall(uninstall) => {
                        fixed_height_view(ui, self.page, viewport_height, |ui| {
                            uninstall_view(ui, uninstall, &mut self.issue)
                        })
                    }
                    View::LoadError => None,
                };
                action = action.or(body);
            });
        action.is_some_and(|action| self.act(action))
    }

    fn track_corrected_click(
        &mut self,
        frame: &eframe::Frame,
        scale: f32,
        buttons: &[(Pos2, bool)],
    ) -> Option<Pos2> {
        let window = x11_window(frame)?;
        let (connection, _) = x11rb::connect(None).ok()?;
        let mut click = None;
        for (_, pressed) in buttons {
            let position = x11_pointer_position(&connection, window, scale);
            if *pressed {
                self.physical_press_position = position;
            } else if let Some(release) = position {
                let close_enough = self
                    .physical_press_position
                    .take()
                    .is_none_or(|press| press.distance(release) <= 8.0);
                if close_enough {
                    click = Some(release);
                }
            }
        }
        click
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
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        let should_close = {
            let mut shared = self.popover.borrow_mut();
            let Some(popover) = shared.as_mut() else {
                return;
            };
            if popover.removal.is_some() && close_requested {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            popover.update(ctx, frame)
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

fn fixed_height_view(
    ui: &mut egui::Ui,
    page: Page,
    viewport_height: Option<f32>,
    content: impl FnOnce(&mut egui::Ui) -> Option<Action>,
) -> Option<Action> {
    // Compact pages normally avoid scrolling so their first painted frame has
    // deterministic geometry. Very small work areas shrink the fixed window,
    // and there scrolling is the only way to reach their footer controls.
    if fixed_view_needs_scroll(page, viewport_height) {
        // Reserve space for the scrollbar instead of letting it float above
        // footer actions that corrected X11 hit-testing might otherwise hit.
        ui.spacing_mut().scroll.floating = false;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, content)
            .inner
    } else {
        content(ui)
    }
}

fn fixed_view_needs_scroll(page: Page, viewport_height: Option<f32>) -> bool {
    viewport_height.is_some_and(|height| height + 0.5 < page.size().y)
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.weak_text_color = Some(TEXT_SECONDARY);
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_PANEL;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.extreme_bg_color = BG_INPUT;
    visuals.text_edit_bg_color = Some(BG_INPUT);
    visuals.faint_bg_color = BG_SURFACE;
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_INPUT;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = 6.into();
    visuals.widgets.hovered.bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.bg_fill = BG_INPUT;
    visuals.widgets.active.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_BORDER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_SUBTLE;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_TEXT);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, FontId::monospace(12.5));
        style
            .text_styles
            .insert(egui::TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(12.5));
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.url_in_tooltip = false;
    });
}

fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0_f32, DIVIDER),
    );
}

fn text_width(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, TEXT_PRIMARY)
            .size()
            .x
    })
}

fn paint_frame_rect(
    ui: &egui::Ui,
    rect: egui::Rect,
    radius: u8,
    fill: Color32,
    stroke: Option<Color32>,
) {
    ui.painter().rect_filled(rect, radius, fill);
    if let Some(stroke) = stroke {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
    }
}

fn close_button(ui: &mut egui::Ui, closable: bool) -> bool {
    let sense = if closable {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(26.0, 26.0), sense);
    let response = response.on_hover_text("Close (Esc)");
    if closable && response.hovered() {
        ui.painter().rect_filled(rect, 6, BG_SURFACE_HOVER);
    }
    let color = if closable && response.hovered() {
        TEXT_PRIMARY
    } else if closable {
        TEXT_SECONDARY
    } else {
        TEXT_MUTED
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "×",
        FontId::proportional(15.0),
        color,
    );
    closable && response_or_corrected_click(&response)
}

fn count_pill(ui: &mut egui::Ui, label: &str) {
    let width = (text_width(ui, label, FontId::proportional(11.0)) + 14.0).max(28.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 20.0), egui::Sense::hover());
    paint_frame_rect(ui, rect, 6, BG_SURFACE, Some(BORDER_SUBTLE));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        TEXT_SECONDARY,
    );
}

fn header(
    ui: &mut egui::Ui,
    title: &str,
    accent: Color32,
    closable: bool,
    count: Option<usize>,
) -> Option<Action> {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.set_height(28.0);
        let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 28.0), egui::Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 3.0, accent);
        ui.add_space(2.0);
        ui.label(RichText::new(title).size(15.0).strong().color(TEXT_PRIMARY));
        if let Some(count) = count {
            ui.add_space(2.0);
            count_pill(ui, &count.to_string());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = close_button(ui, closable);
        });
    });
    close.then_some(Action::Close)
}

#[derive(Clone, Copy)]
struct ButtonStyle {
    fill: Color32,
    hover: Color32,
    stroke: Color32,
    text: Color32,
    horizontal_padding: f32,
}

fn paint_button(
    ui: &mut egui::Ui,
    label: &str,
    height: f32,
    style: ButtonStyle,
    enabled: bool,
) -> bool {
    let font = FontId::proportional(if height <= 24.0 { 11.5 } else { 12.5 });
    let width = text_width(ui, label, font.clone()) + style.horizontal_padding * 2.0;
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width.max(48.0), height), sense);
    let mut fill = if response.hovered() && enabled {
        style.hover
    } else {
        style.fill
    };
    let mut stroke = style.stroke;
    let mut text = style.text;
    if !enabled {
        fill = fill.gamma_multiply(0.45);
        stroke = stroke.gamma_multiply(0.55);
        text = text.gamma_multiply(0.55);
    }
    paint_frame_rect(ui, rect, 6, fill, Some(stroke));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, text);
    enabled && response_or_corrected_click(&response)
}

fn secondary_button_style() -> ButtonStyle {
    ButtonStyle {
        fill: BG_SURFACE,
        hover: BG_SURFACE_HOVER,
        stroke: BORDER_SUBTLE,
        text: TEXT_PRIMARY,
        horizontal_padding: 14.0,
    }
}

fn primary_button_style() -> ButtonStyle {
    ButtonStyle {
        fill: ACCENT_FILL,
        hover: ACCENT_FILL_HOVER,
        stroke: ACCENT_FILL,
        text: Color32::WHITE,
        horizontal_padding: 14.0,
    }
}

fn danger_button_style() -> ButtonStyle {
    ButtonStyle {
        fill: DANGER_FILL,
        hover: DANGER_FILL_HOVER,
        stroke: DANGER_BORDER,
        text: Color32::WHITE,
        horizontal_padding: 14.0,
    }
}

fn footer_buttons(
    ui: &mut egui::Ui,
    primary: &str,
    secondary: &str,
    action: Action,
    danger: bool,
    enabled: bool,
) -> Option<Action> {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let style = if danger {
            danger_button_style()
        } else {
            primary_button_style()
        };
        let clicked = paint_button(ui, primary, 30.0, style, enabled);
        ui.add_space(8.0);
        let close = paint_button(ui, secondary, 30.0, secondary_button_style(), true);
        clicked.then_some(action).or(close.then_some(Action::Close))
    })
    .inner
}

fn hotkey_badge(ui: &mut egui::Ui, hotkey: &str) {
    let font = FontId::monospace(12.5);
    let width = text_width(ui, hotkey, font.clone()) + 16.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(48.0), 23.0), egui::Sense::hover());
    paint_frame_rect(ui, rect, 6, ACCENT_SUBTLE, Some(ACCENT_BORDER));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        hotkey,
        font,
        ACCENT_TEXT,
    );
}

fn hotkey(ui: &mut egui::Ui, editor: &mut HotkeyEditor) -> Option<Action> {
    ui.horizontal(|ui| {
        ui.set_height(24.0);
        ui.label(RichText::new("Current").size(12.0).color(TEXT_SECONDARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            hotkey_badge(ui, &editor.current.hotkey);
        });
    });
    ui.add_space(10.0);
    let label = ui.label(
        RichText::new("New shortcut")
            .size(12.5)
            .strong()
            .color(TEXT_PRIMARY),
    );
    ui.add_space(6.0);
    ui.add(
        egui::TextEdit::singleline(&mut editor.input)
            .font(egui::TextStyle::Monospace)
            .hint_text("Super+Shift+D")
            .margin(Margin::symmetric(10, 8))
            .background_color(BG_INPUT)
            .text_color(TEXT_PRIMARY)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id);
    ui.add_space(6.0);
    ui.label(
        RichText::new("Join keys with + (e.g. Super+Shift+D).")
            .size(11.5)
            .color(TEXT_MUTED),
    );
    ui.add_space(12.0);
    divider(ui);
    ui.add_space(12.0);
    footer_buttons(ui, "Save", "Cancel", Action::SaveHotkey, false, true)
}

fn hotkey_hint(ui: &mut egui::Ui, hint: &str) -> Option<Action> {
    ui.label(
        RichText::new("Shortcut saved")
            .size(13.0)
            .strong()
            .color(ACCENT_TEXT),
    );
    ui.add_space(6.0);
    surface_card().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.add(
            egui::Label::new(RichText::new(hint).size(12.0).color(TEXT_PRIMARY))
                .wrap()
                .selectable(true),
        );
    });
    ui.add_space(12.0);
    divider(ui);
    ui.add_space(12.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        paint_button(ui, "Done", 30.0, primary_button_style(), true).then_some(Action::Close)
    })
    .inner
}

fn copy_button(ui: &mut egui::Ui, copied: bool) -> bool {
    let style = if copied {
        ButtonStyle {
            fill: SUCCESS_SUBTLE,
            hover: SUCCESS_SUBTLE,
            stroke: SUCCESS_TEXT,
            text: SUCCESS_TEXT,
            horizontal_padding: 10.0,
        }
    } else {
        ButtonStyle {
            fill: BG_PANEL,
            hover: BG_SURFACE_HOVER,
            stroke: BORDER_SUBTLE,
            text: ACCENT_TEXT,
            horizontal_padding: 10.0,
        }
    };
    paint_button(
        ui,
        if copied { "Copied" } else { "Copy" },
        24.0,
        style,
        true,
    )
}

fn history_list(ui: &mut egui::Ui, history: &History) -> Option<Action> {
    if history.entries.is_empty() {
        ui.add_space(104.0);
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            surface_card().show(ui, |ui| {
                ui.set_min_width(238.0);
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.label(
                        RichText::new("No transcriptions yet")
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Press your hotkey to start dictating.")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
        });
        return None;
    }

    let mut action = None;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (index, entry) in history.entries.iter().enumerate() {
                surface_card().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.set_height(24.0);
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(
                            RichText::new(history_time(entry.timestamp_unix))
                                .size(11.5)
                                .color(TEXT_SECONDARY),
                        );
                        let delivery = match entry.delivery {
                            DeliveryStatus::InsertedAtCursor => "Inserted",
                            DeliveryStatus::SavedForCopy => "Saved",
                        };
                        ui.label(
                            RichText::new(format!(" · {} · {delivery}", entry.language))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if copy_button(ui, history.copied == Some(index)) {
                                action = Some(Action::Copy(index));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_preview(&entry.text, 92))
                                .size(13.0)
                                .color(TEXT_PRIMARY),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            }
        });
    action
}

fn surface_card() -> Frame {
    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 8))
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.chars().count() <= max_chars {
        return flattened;
    }
    let mut preview: String = flattened
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    preview.push('…');
    preview
}

fn history_time(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .map_or_else(
            || "Unknown date".into(),
            |time| {
                let time = time.with_timezone(&Local);
                let today = Local::now().date_naive();
                let date = time.date_naive();
                if date == today {
                    time.format("Today · %H:%M").to_string()
                } else if Some(date) == today.pred_opt() {
                    time.format("Yesterday · %H:%M").to_string()
                } else {
                    time.format("%b %-d · %H:%M").to_string()
                }
            },
        )
}

fn uninstall_selection_summary(options: &UninstallOptions) -> String {
    match selected_uninstall_count(options) {
        0 => "Nothing selected".into(),
        6 => "All components".into(),
        count => format!("{count} selected"),
    }
}

fn selected_uninstall_labels(options: &UninstallOptions) -> String {
    UNINSTALL_ITEMS
        .iter()
        .filter(|item| uninstall_option(options, item.component))
        .map(|item| item.title)
        .collect::<Vec<_>>()
        .join(", ")
}

fn uninstall_view(
    ui: &mut egui::Ui,
    state: &mut Uninstall,
    issue: &mut Option<String>,
) -> Option<Action> {
    if state.confirming {
        let count = selected_uninstall_count(&state.options);
        Frame::new()
            .fill(DANGER_SUBTLE)
            .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(format!("Remove {count} components permanently?"))
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(3.0);
                ui.label(
                    RichText::new("This cannot be undone. Unchecked items will be kept.")
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(selected_uninstall_labels(&state.options))
                            .size(11.5)
                            .color(TEXT_MUTED),
                    )
                    .wrap(),
                );
            });
        ui.add_space(12.0);
        divider(ui);
        ui.add_space(12.0);
        return ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                let remove =
                    paint_button(ui, "Remove Permanently", 30.0, danger_button_style(), true);
                ui.add_space(8.0);
                if paint_button(ui, "Back", 30.0, secondary_button_style(), true) {
                    state.confirming = false;
                    *issue = None;
                }
                remove.then_some(Action::Remove)
            })
            .inner;
    }

    ui.horizontal(|ui| {
        ui.set_height(22.0);
        ui.label(
            RichText::new("Select components to remove")
                .size(12.0)
                .color(TEXT_SECONDARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            count_pill(
                ui,
                &format!(
                    "{} of {}",
                    selected_uninstall_count(&state.options),
                    UNINSTALL_ITEMS.len()
                ),
            );
        });
    });
    ui.add_space(10.0);

    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(10)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let options = &mut state.options;
            for item in UNINSTALL_ITEMS {
                uninstall_row(ui, item, uninstall_option_mut(options, item.component));
            }
        });

    ui.add_space(12.0);
    divider(ui);
    ui.add_space(12.0);
    let mut confirm = false;
    let mut close = false;
    ui.horizontal(|ui| {
        ui.set_height(30.0);
        ui.label(
            RichText::new(uninstall_selection_summary(&state.options))
                .size(11.5)
                .color(TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            confirm = paint_button(
                ui,
                "Uninstall",
                30.0,
                danger_button_style(),
                has_uninstall_selection(state.options),
            );
            ui.add_space(8.0);
            close = paint_button(ui, "Cancel", 30.0, secondary_button_style(), true);
        });
    });
    if confirm {
        state.confirm_selection();
        *issue = None;
        None
    } else {
        close.then_some(Action::Close)
    }
}

fn uninstall_row(ui: &mut egui::Ui, item: UninstallItem, selected: &mut bool) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 38.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 0, BG_SURFACE_HOVER);
    }

    let checkbox = egui::Rect::from_center_size(
        Pos2::new(rect.left() + 19.5, rect.center().y),
        vec2(15.0, 15.0),
    );
    if *selected {
        paint_frame_rect(ui, checkbox, 4, ACCENT_FILL, Some(ACCENT_FILL));
        let stroke = Stroke::new(1.7_f32, Color32::WHITE);
        ui.painter().line_segment(
            [
                Pos2::new(checkbox.left() + 3.3, checkbox.center().y + 0.2),
                Pos2::new(checkbox.left() + 6.4, checkbox.bottom() - 3.7),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                Pos2::new(checkbox.left() + 6.4, checkbox.bottom() - 3.7),
                Pos2::new(checkbox.right() - 2.8, checkbox.top() + 3.1),
            ],
            stroke,
        );
    } else {
        paint_frame_rect(ui, checkbox, 4, BG_INPUT, Some(BORDER_SUBTLE));
    }

    ui.painter().text(
        Pos2::new(rect.left() + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        item.title,
        FontId::proportional(13.0),
        TEXT_PRIMARY,
    );
    ui.painter().text(
        Pos2::new(rect.right() - 12.0, rect.center().y),
        Align2::RIGHT_CENTER,
        item.detail,
        FontId::proportional(11.5),
        TEXT_MUTED,
    );
    if item.component != UninstallComponent::Cache {
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, DIVIDER),
        );
    }
    if response_or_corrected_click(&response) {
        *selected = !*selected;
    }
}

fn uninstall_removing(ui: &mut egui::Ui) -> Option<Action> {
    ui.add_space(104.0);
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        ui.spinner();
        ui.add_space(10.0);
        ui.label(
            RichText::new("Removing selected components…")
                .size(13.0)
                .color(TEXT_SECONDARY),
        );
    });
    None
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
        assert!(!dismissal.should_close(false, false, false, true));
        assert!(!dismissal.should_close(true, false, false, true));
        assert!(dismissal.should_close(false, false, false, true));
    }

    #[test]
    fn escape_and_daemon_cancellation_do_not_require_initial_focus() {
        assert!(Dismissal::default().should_close(false, true, false, false));
        assert!(Dismissal::default().should_close(false, false, true, false));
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

    #[test]
    fn page_sizes_match_the_compact_visual_identity() {
        assert_eq!(Page::Hotkey.size(), vec2(380.0, 252.0));
        assert_eq!(Page::History.size(), vec2(380.0, 412.0));
        assert_eq!(Page::Uninstall.size(), vec2(380.0, 396.0));
    }

    #[test]
    fn compact_fixed_views_scroll_only_below_their_design_height() {
        assert!(!fixed_view_needs_scroll(Page::Uninstall, Some(396.0)));
        assert!(!fixed_view_needs_scroll(Page::Uninstall, None));
        assert!(fixed_view_needs_scroll(Page::Uninstall, Some(395.0)));
        assert!(fixed_view_needs_scroll(Page::Hotkey, Some(250.0)));
    }

    #[test]
    fn history_preview_flattens_and_truncates_deterministically() {
        assert_eq!(
            truncate_preview("first line\nsecond\tline", 92),
            "first line second line"
        );
        let long = "x".repeat(93);
        assert_eq!(truncate_preview(&long, 92), format!("{}…", "x".repeat(91)));
    }
}
