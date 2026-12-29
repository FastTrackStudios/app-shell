//! app-shell's native side: an app's windows on dioxus-native (Blitz).
//!
//! dioxus-native opens one window, at start. [`launch`] runs its
//! application inside one of its own that opens more while the app runs:
//! each pop-out window of the layout is an OS window with a Blitz view of
//! its own (a document, a `VirtualDom`, a renderer), its root the app's
//! `popout` component. Every window's root gets, in context:
//!
//! - the [`LayoutHub`] all windows share, so a change in one reaches the
//!   others (each dom takes it into its own `Signal<Workspace>`);
//! - [`WindowControls`] for its OS window (minimise, maximise, close,
//!   move), so the shell's title bar draws the window's buttons where the
//!   window has no system frame;
//! - in the main window, [`Windows`]: the main window's shell opens and
//!   closes the pop-outs' OS windows through it.
//!
//! What the main window gets from dioxus-native is untouched (its window
//! events, its document head, hot reload where enabled).
//!
//! This crate uses the published dioxus-native and blitz-shell only; see
//! `docs/migration.md` for the forks' fixes an app may want patched in.

// The roots take the app's component as a fn pointer prop: a stale compare
// only redraws.
#![allow(unpredictable_function_pointer_comparisons)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use app_shell::ui::{
    HubMessage, LayoutHub, ViewportSize, WindowControls, WindowSystem, Windows,
};
use app_shell::{Rect, WindowId};
use blitz_shell::{BlitzShellEvent, BlitzShellProxy, View, WindowConfig};
use dioxus::core::ScopeId;
use dioxus::prelude::*;
use dioxus_native::winit::application::ApplicationHandler;
use dioxus_native::winit::dpi::{LogicalPosition, LogicalSize};
use dioxus_native::winit::event::{StartCause, WindowEvent};
use dioxus_native::winit::event_loop::ActiveEventLoop;
use dioxus_native::winit::window::{Window as OsWindow, WindowAttributes, WindowId as OsId};
use dioxus_native::{
    DioxusDocument, DioxusNativeApplication, DioxusNativeEvent, DioxusNativeWindowRenderer,
    DocumentConfig,
};
use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt;

#[cfg(target_os = "macos")]
use dioxus_native::winit::platform::macos::ApplicationHandlerExtMacOS;

#[cfg(feature = "menu")]
mod menu;
pub mod net;
pub mod shot;
pub mod telemetry;

pub use dioxus_native::winit;

/// How the main window opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub title: String,
    /// Its content's size, logical points.
    pub size: (f64, f64),
    /// Whether the system draws the windows' frames. Off (the default):
    /// the shell's title bar is the frame, its buttons the window's.
    pub system_decorations: bool,
    /// The name of a local control socket to answer on (`shot <path.png>
    /// [window <id>]`: the app writes a window's presented frame to a file;
    /// [`shot`]). `None`, the default: none.
    pub control: Option<String>,
    /// The app's id on Linux (Wayland's app id, X11's class) for every
    /// window it opens: what a window manager's rules match. `None`: the
    /// platform's default (the program's name).
    pub app_id: Option<String>,
    /// The platform's menu bar (macOS's), with the `menu` feature: the
    /// app's menus after its own. `None`, the default: the platform's.
    pub menu: Option<app_shell::menu::MenuBar>,
    /// Told the id of each menu item picked, on the main thread.
    pub on_menu: Option<MenuHandler>,
    /// Consulted before closing the main window or quitting from the frame.
    pub on_close: Option<CloseGuard>,
    /// The top bar's height, points: the row macOS's traffic lights are
    /// centred in (the app's theme says the same, `--as-topbar-h`). A Mac's
    /// own title bar is 28 (Logic's: a strip of tabs, the app's bar under
    /// it); the default, [`app_shell::ui::TOP_BAR_H`], a bar of its own.
    pub top_bar: f64,
    /// How far in the first traffic light sits, points (a Mac's own: 7).
    pub lights_left: f64,
}

/// What's told a picked menu item's id (compared by identity).
#[derive(Clone)]
pub struct MenuHandler(pub Rc<dyn Fn(&str)>);

impl std::fmt::Debug for MenuHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MenuHandler")
    }
}

impl PartialEq for MenuHandler {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Return false to keep the main window open, for instance during a save.
#[derive(Clone)]
pub struct CloseGuard(pub Rc<dyn Fn() -> bool>);

impl std::fmt::Debug for CloseGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CloseGuard")
    }
}

impl PartialEq for CloseGuard {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl CloseGuard {
    fn permits(guard: Option<&Self>, popout: bool) -> bool {
        popout || guard.is_none_or(|guard| (guard.0)())
    }
}

#[test]
fn a_close_guard_only_intercepts_the_main_window() {
    assert!(CloseGuard::permits(None, false));
    let refuse = CloseGuard(Rc::new(|| false));
    assert!(!CloseGuard::permits(Some(&refuse), false));
    assert!(CloseGuard::permits(Some(&refuse), true));
    assert!(CloseGuard::permits(
        Some(&CloseGuard(Rc::new(|| true))),
        false
    ));
}

impl Default for Config {
    fn default() -> Self {
        Self {
            title: "App".to_owned(),
            size: (1280.0, 800.0),
            system_decorations: false,
            control: None,
            app_id: None,
            menu: None,
            on_menu: None,
            on_close: None,
            top_bar: app_shell::ui::TOP_BAR_H,
            lights_left: app_shell::ui::LIGHTS_LEFT,
        }
    }
}

/// Run `main` in a window, each pop-out of the layout opening as an OS
/// window drawn by `popout` (given the pop-out's id).
///
/// `main` and `popout` each mount an `app_shell::ui::AppShell`: the
/// main one with the app's layout signal, a pop-out's with
/// `app_shell::ui::use_window_layout()` and its `window`.
pub fn launch(main: fn() -> Element, popout: fn(WindowId) -> Element, config: Config) {
    shot::start_clock();
    // blitz-net loads on Tokio, as dioxus-native's launch does: the app's
    // runtime when it entered one, else one here for the app's life.
    let runtime = tokio::runtime::Handle::try_current().is_err().then(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a Tokio runtime for the app's loads")
    });
    let _entered = runtime.as_ref().map(tokio::runtime::Runtime::enter);
    let event_loop = blitz_shell::create_default_event_loop();
    let winit_proxy = event_loop.create_proxy();
    #[cfg(feature = "menu")]
    let menu_wake = winit_proxy.clone();
    // Shots asked on the control socket reach the loop here, and wake it.
    let wake = winit_proxy.clone();
    let (mailbox, inbox) = shot::Mailbox::new(move || wake.wake_up());
    if let Some(name) = config.control.as_deref() {
        shot::serve(name, mailbox.clone());
    }
    // The main window's events go to dioxus-native's queue; the pop-outs'
    // to this one, so neither drops the other's.
    let (proxy, queue) = BlitzShellProxy::new(winit_proxy.clone());
    let (own, own_queue) = BlitzShellProxy::new(winit_proxy);
    // `dx serve`: its hot reload and hot-patches reach the main window as
    // dioxus-native's own launch sends them, on its queue (the pop-outs
    // take theirs when they next render).
    #[cfg(all(feature = "hot-reload", debug_assertions))]
    {
        let proxy = proxy.clone();
        dioxus_devtools::connect(move |message| {
            proxy.send_event(BlitzShellEvent::embedder_event(
                DioxusNativeEvent::DevserverEvent(message),
            ));
        });
    }
    let desk = Rc::new(Desk {
        wake: own.clone(),
        requests: RefCell::new(Vec::new()),
        main: RefCell::new(None),
        open: RefCell::new(Vec::new()),
        hub: LayoutHub::new(),
        decorated: config.system_decorations,
        lights: Lights { row: config.top_bar, left: config.lights_left },
        popped: RefCell::new(Vec::new()),
        app_id: config.app_id.clone(),
        focus: RefCell::new(Vec::new()),
        sizes: RefCell::new(Vec::new()),
        renderer: RefCell::new(None),
        net: net::AppNetProvider::shared(&proxy),
    });
    let vdom = VirtualDom::new_with_props(
        MainRoot,
        MainRootProps {
            app: main,
            desk: DeskHandle(desk.clone()),
        },
    );
    // In context too, as dioxus-native's launch puts it, for what loads
    // through the document's provider from a component.
    vdom.provide_root_context(Arc::clone(&desk.net));
    let doc = DioxusDocument::new(vdom, document_config(&desk.net));
    // The main window's document, for shots (`shot`).
    let main_doc = doc.inner.clone();
    let live = shot::LiveDocument(main_doc.clone());
    doc.vdom
        .in_scope(ScopeId::ROOT, move || provide_context(live));
    let attributes = frame(
        WindowAttributes::default()
            .with_title(config.title.clone())
            .with_surface_size(LogicalSize::new(config.size.0, config.size.1)),
        config.system_decorations,
    );
    let attributes = named(attributes, config.app_id.as_deref());
    let window =
        WindowConfig::with_attributes(Box::new(doc), DioxusNativeWindowRenderer::new(), attributes);
    let app = App {
        inner: DioxusNativeApplication::new(proxy, queue, window),
        desk,
        popout,
        popouts: HashMap::new(),
        closed: Vec::new(),
        own,
        own_queue,
        shots: shot::Shots::new(inbox, mailbox),
        main_doc,
        occluded: HashSet::new(),
        #[cfg(feature = "menu")]
        menu: Menus { asked: config.menu.clone().map(|bar| (bar, Box::new(move || menu_wake.wake_up()) as Box<dyn Fn() + Send + Sync>)), installed: None, picked: Arc::default() },
        on_menu: config.on_menu.clone(),
        on_close: config.on_close.clone(),
    };
    if let Err(error) = event_loop.run_app(app) {
        tracing::error!(app_shell.event_loop = %error, "the event loop could not run");
    }
}

/// What a window's document is made with: the app's loads (`net`) and
/// Blitz's HTML parser, so
/// `dangerous_inner_html` makes nodes.
fn document_config(net: &Arc<dyn blitz_traits::net::NetProvider>) -> DocumentConfig {
    DocumentConfig {
        net_provider: Some(Arc::clone(net)),
        html_parser_provider: Some(Arc::new(blitz_html::HtmlProvider)),
        ..Default::default()
    }
}

/// What the shells asked of the event loop.
enum Ask {
    Open {
        id: WindowId,
        title: String,
        bounds: Option<Rect>,
    },
    Close(WindowId),
    /// Pop the platform's menu up over `window` at `at`, `picked` told what
    /// was picked ([`WindowSystem::popup_menu`]).
    #[cfg_attr(not(all(feature = "menu", target_os = "macos")), allow(dead_code))]
    Popup { window: WindowId, menu: app_shell::menu::Menu, at: (f64, f64), picked: Box<dyn FnOnce(Option<String>)> },
    /// End the event loop: the app quits.
    Quit,
}

/// The app's windows, as the shells see them.
struct Desk {
    wake: BlitzShellProxy,
    requests: RefCell<Vec<Ask>>,
    main: RefCell<Option<Arc<dyn OsWindow>>>,
    /// The pop-outs open now, by id.
    open: RefCell<Vec<(WindowId, Arc<dyn OsWindow>)>>,
    hub: LayoutHub,
    decorated: bool,
    /// Where macOS's traffic lights sit ([`Config::top_bar`]).
    lights: Lights,
    /// Pop-up menus shut since the loop's last turn: who's told, and what
    /// was picked ([`WindowSystem::popup_menu`]).
    popped: RefCell<Vec<(Box<dyn FnOnce(Option<String>)>, Option<String>)>>,
    /// Every window's app id on Linux ([`Config::app_id`]).
    app_id: Option<String>,
    /// Each window's root, told when its window gains or loses the focus.
    focus: RefCell<Vec<(OsId, UnboundedSender<bool>)>>,
    /// Each window's root, told its window's new size (logical points).
    sizes: RefCell<Vec<(OsId, UnboundedSender<Size>)>>,
    /// Every window's loads (`net`): one provider, as one browser has.
    net: Arc<dyn blitz_traits::net::NetProvider>,
    /// The main window's renderer (dioxus-native puts it in the main root's
    /// context): shots ask it for a frame. It shares its state with the
    /// window's own.
    renderer: RefCell<Option<DioxusNativeWindowRenderer>>,
}

impl Desk {
    /// The OS window `os` is now `size` (logical points).
    fn resized(&self, os: OsId, size: (f64, f64)) {
        self.sizes.borrow_mut().retain(|(_, s)| !s.is_closed());
        for (w, s) in self.sizes.borrow().iter() {
            if *w == os {
                let _ = s.unbounded_send(size);
            }
        }
    }

    /// The OS window `os` gained or lost the focus.
    fn focused(&self, os: OsId, on: bool) {
        self.focus.borrow_mut().retain(|(_, s)| !s.is_closed());
        for (w, s) in self.focus.borrow().iter() {
            if *w == os {
                let _ = s.unbounded_send(on);
            }
        }
    }

    fn ask(&self, ask: Ask) {
        self.requests.borrow_mut().push(ask);
        self.wake.wake_up();
    }
}

impl WindowSystem for Desk {
    fn open(&self, id: &WindowId, title: &str, bounds: Option<Rect>) {
        self.ask(Ask::Open {
            id: id.clone(),
            title: title.to_owned(),
            bounds,
        });
    }

    fn close(&self, id: &WindowId) {
        self.ask(Ask::Close(id.clone()));
    }

    fn is_open(&self, id: &WindowId) -> bool {
        self.open.borrow().iter().any(|(open, _)| open == id)
    }

    /// On a Mac with the `menu` feature: shown on the loop's next turn,
    /// outside every window's event handling (the menu runs its own loop
    /// until it's shut).
    fn popup_menu(&self, window: &WindowId, menu: app_shell::menu::Menu, at: (f64, f64), picked: Box<dyn FnOnce(Option<String>)>) -> bool {
        #[cfg(all(feature = "menu", target_os = "macos"))]
        {
            self.ask(Ask::Popup { window: window.clone(), menu, at, picked });
            true
        }
        #[cfg(not(all(feature = "menu", target_os = "macos")))]
        {
            let _ = (window, menu, at, picked);
            false
        }
    }
}

/// The desk, as a prop (compared by identity).
#[derive(Clone)]
struct DeskHandle(Rc<Desk>);

impl PartialEq for DeskHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A window's frame: the system's (`decorated`), or the shell's top bar.
/// On macOS the system's traffic lights stay, over a transparent title
/// bar the content runs under (placed in the top bar's row by
/// [`fit_lights`]); elsewhere the window has no system frame and the
/// shell draws the lights.
fn frame(attributes: WindowAttributes, decorated: bool) -> WindowAttributes {
    if decorated {
        return attributes.with_decorations(true);
    }
    #[cfg(target_os = "macos")]
    {
        attributes.with_platform_attributes(Box::new(
            dioxus_native::winit::platform::macos::WindowAttributesMacOS::default()
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        attributes.with_decorations(false)
    }
}

/// The window's app id on Linux (Wayland's app id, X11's class), when the
/// app gives one.
fn named(attributes: WindowAttributes, app_id: Option<&str>) -> WindowAttributes {
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    if let Some(id) = app_id {
        return attributes.with_platform_attributes(Box::new(
            dioxus_native::winit::platform::wayland::WindowAttributesWayland::default()
                .with_name(id, id),
        ));
    }
    #[cfg(not(all(target_os = "linux", not(target_os = "android"))))]
    let _ = app_id;
    attributes
}

/// The room after the system's traffic lights, points.
const LIGHTS_AFTER: f64 = 4.0;

/// Where macOS's traffic lights sit: centred in a top bar `row` points
/// tall, the first `left` points in.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lights {
    row: f64,
    left: f64,
}

impl Default for Lights {
    fn default() -> Self {
        Lights { row: app_shell::ui::TOP_BAR_H, left: app_shell::ui::LIGHTS_LEFT }
    }
}

/// Puts macOS's traffic lights in the top bar's row; nothing elsewhere.
/// `AppKit` lays its title bar out again on a resize, so this runs after
/// each.
fn fit_lights(window: &dyn OsWindow, decorated: bool, lights: Lights) {
    #[cfg(target_os = "macos")]
    if !decorated && window.fullscreen().is_none() {
        mac::fit_traffic_lights(window.rwh_06_window_handle(), Some(lights.row), lights.left);
    }
    let _ = (window, decorated, lights);
}

/// The controls of `window`, closing it with `close`, its lights lit
/// while `focused`.
fn controls(
    window: &Arc<dyn OsWindow>,
    close: Callback<()>,
    focused: Signal<bool>,
    lights: Lights,
) -> WindowControls {
    let (mini, zoom, drag) = (window.clone(), window.clone(), window.clone());
    let system = cfg!(target_os = "macos");
    WindowControls {
        // On macOS the system's own lights do these.
        minimize: (!system).then(|| Callback::new(move |()| mini.set_minimized(true))),
        toggle_maximize: Some(Callback::new(move |()| {
            zoom.set_maximized(!zoom.is_maximized());
        })),
        close: (!system).then_some(close),
        drag: Some(Callback::new(move |()| {
            if let Err(error) = drag.drag_window() {
                tracing::debug!(app_shell.drag = %error, "the platform refused a window drag");
            }
        })),
        focused: Some(focused),
        #[allow(clippy::cast_possible_truncation, clippy::as_conversions)]
        // The room the system's lights take: as far in as they sit, the three
        // and their gaps, and a little after.
        system_lights: system.then_some((lights.left + 3.0 * app_shell::ui::LIGHT + 2.0 * app_shell::ui::LIGHT_GAP + LIGHTS_AFTER) as f32),
    }
}

/// A window root's frame: its focus heard from the event loop, and its
/// controls in context (unless the system draws the frame).
fn use_frame(desk: &Rc<Desk>, window: &Arc<dyn OsWindow>, close: Callback<()>) {
    let focused = use_signal(|| true);
    let size = use_signal(|| logical_size(window.as_ref()));
    use_context_provider(|| ViewportSize(size));
    let desk = desk.clone();
    let window = window.clone();
    use_hook(move || {
        let (tx, mut rx) = unbounded::<(f64, f64)>();
        desk.sizes.borrow_mut().push((window.id(), tx));
        spawn(async move {
            let mut size = size;
            while let Some(s) = rx.next().await {
                if *size.peek() != s {
                    size.set(s);
                }
            }
        });
        let (tx, mut rx) = unbounded::<bool>();
        desk.focus.borrow_mut().push((window.id(), tx));
        spawn(async move {
            let mut focused = focused;
            while let Some(on) = rx.next().await {
                if *focused.peek() != on {
                    focused.set(on);
                }
            }
        });
        if !desk.decorated {
            provide_context(controls(&window, close, focused, desk.lights));
        }
    });
}

#[derive(Props, Clone, PartialEq)]
struct MainRootProps {
    app: fn() -> Element,
    desk: DeskHandle,
}

/// The main window's root: the windows, the hub and the window's
/// controls in context, then the app.
#[allow(non_snake_case, clippy::needless_pass_by_value)]
fn MainRoot(props: MainRootProps) -> Element {
    let desk = props.desk.0.clone();
    use_context_provider(|| Windows(desk.clone() as Rc<dyn WindowSystem>));
    use_context_provider(|| desk.hub.clone());
    let window = dioxus_native::use_window();
    let quit = desk.clone();
    let seen = desk.clone();
    let main = window.clone();
    use_hook(move || {
        *seen.main.borrow_mut() = Some(main.clone());
        *seen.renderer.borrow_mut() = try_consume_context::<DioxusNativeWindowRenderer>();
        fit_lights(main.as_ref(), seen.decorated, seen.lights);
    });
    use_frame(&desk, &window, Callback::new(move |()| quit.ask(Ask::Quit)));
    (props.app)()
}

#[derive(Props, Clone, PartialEq)]
struct PopoutRootProps {
    app: fn(WindowId) -> Element,
    id: WindowId,
    desk: DeskHandle,
}

/// A pop-out's root: the hub and the OS window are put in by
/// [`App::open`]; its frame here; then the app's pop-out component.
#[allow(non_snake_case, clippy::needless_pass_by_value)]
fn PopoutRoot(props: PopoutRootProps) -> Element {
    let desk = props.desk.0.clone();
    // The windows, as the main window has them (a pop-out's own menus pop
    // up through them).
    use_context_provider(|| Windows(desk.clone() as Rc<dyn WindowSystem>));
    let window = use_context::<Arc<dyn OsWindow>>();
    // Closing a pop-out gives its tabs back: the main window's shell hears
    // it, and closes this window.
    let hub = desk.hub.clone();
    let closing = props.id.clone();
    use_frame(
        &desk,
        &window,
        Callback::new(move |()| hub.tell_main(HubMessage::Closed(closing.clone()))),
    );
    (props.app)(props.id.clone())
}

/// A pop-out on screen.
struct Open {
    id: WindowId,
    view: View<DioxusNativeWindowRenderer>,
    /// Its document, for a shot's fallback.
    doc: Rc<RefCell<blitz_dom::BaseDocument>>,
}

/// dioxus-native's application, and the pop-outs beside its window.
/// The menu bar: asked for, installed once the app has launched, and what
/// was picked since the loop's last turn.
#[cfg(feature = "menu")]
struct Menus {
    asked: Option<(app_shell::menu::MenuBar, Box<dyn Fn() + Send + Sync>)>,
    installed: Option<menu::NativeMenu>,
    picked: menu::Picked,
}

struct App {
    inner: DioxusNativeApplication,
    #[cfg(feature = "menu")]
    menu: Menus,
    on_menu: Option<MenuHandler>,
    on_close: Option<CloseGuard>,
    desk: Rc<Desk>,
    popout: fn(WindowId) -> Element,
    popouts: HashMap<OsId, Open>,
    /// Pop-outs closed, off the screen and kept until the app ends:
    /// destroying a window's Vulkan swapchain while the app runs crashed
    /// NVIDIA's driver (a null call in `NativeSwapchain`'s drop).
    closed: Vec<Open>,
    own: BlitzShellProxy,
    own_queue: Receiver<BlitzShellEvent>,
    /// Shots asked on the control socket, of any window.
    shots: shot::Shots,
    /// The main window's document, for a shot's fallback.
    main_doc: Rc<RefCell<blitz_dom::BaseDocument>>,
    /// The windows the system says are entirely hidden (they draw no
    /// frames).
    occluded: HashSet<OsId>,
}

impl Drop for App {
    /// The loop has ended and the process with it: the pop-outs, closed or
    /// still open, are left to it. Destroying the swapchains of two or more
    /// here, the main window's gone already, is the same null call in
    /// NVIDIA's driver ([`closed`](Self::closed)).
    fn drop(&mut self) {
        let open = self.popouts.drain().map(|(_, open)| open);
        self.closed.drain(..).chain(open).for_each(std::mem::forget);
    }
}

/// The app's windows as shots find them, by id.
struct ShotWindows<'a> {
    desk: &'a Desk,
    main_doc: &'a Rc<RefCell<blitz_dom::BaseDocument>>,
    popouts: &'a mut HashMap<OsId, Open>,
    occluded: &'a HashSet<OsId>,
}

impl shot::Windows for ShotWindows<'_> {
    fn with_target(&mut self, id: &str, f: &mut dyn FnMut(shot::Target<'_>)) -> Result<(), String> {
        if id == shot::MAIN {
            let window = self
                .desk
                .main
                .borrow()
                .clone()
                .ok_or("the main window isn't open yet")?;
            // A clone shares the window's renderer.
            let mut renderer = self
                .desk
                .renderer
                .borrow()
                .clone()
                .ok_or("the main window has no renderer yet")?;
            let redraw = || window.request_redraw();
            f(shot::Target {
                renderer: &mut renderer,
                scale: window.scale_factor(),
                redraw: &redraw,
                doc: Rc::clone(self.main_doc),
                occluded: self.occluded.contains(&window.id()),
            });
            return Ok(());
        }
        if !self.popouts.values().any(|o| o.id.0 == id) {
            let open: Vec<&str> = std::iter::once(shot::MAIN)
                .chain(self.popouts.values().map(|o| o.id.0.as_str()))
                .collect();
            return Err(format!("no window {id:?} (open: {})", open.join(", ")));
        }
        let Some(open) = self.popouts.values_mut().find(|o| o.id.0 == id) else {
            return Err(format!("no window {id:?}"));
        };
        let window = Arc::clone(&open.view.window);
        let redraw = || window.request_redraw();
        f(shot::Target {
            renderer: &mut open.view.renderer,
            scale: window.scale_factor(),
            redraw: &redraw,
            doc: Rc::clone(&open.doc),
            occluded: self.occluded.contains(&window.id()),
        });
        Ok(())
    }
}

/// Where `window`'s content is on screen, logical points.
fn content_rect(window: &dyn OsWindow) -> Option<Rect> {
    let scale = window.scale_factor();
    let outer = window.outer_position().ok()?;
    let inset = window.surface_position();
    let size = window.surface_size();
    let to = |v: f64| narrow(v / scale);
    Some(Rect::new(
        to(f64::from(outer.x) + f64::from(inset.x)),
        to(f64::from(outer.y) + f64::from(inset.y)),
        to(f64::from(size.width)),
        to(f64::from(size.height)),
    ))
}

impl App {
    /// Hand the app each menu item picked since the last turn.
    fn menu_picks(&mut self) {
        #[cfg(feature = "menu")]
        {
            let picked: Vec<String> = self.menu.picked.lock().map(|mut ids| std::mem::take(&mut *ids)).unwrap_or_default();
            for id in picked.into_iter().filter(|id| !id.starts_with(menu::POPUP)) {
                if id == menu::QUIT && self.on_close.is_some() {
                    self.desk.ask(Ask::Quit);
                } else if let Some(handler) = &self.on_menu {
                    (handler.0)(&id);
                }
            }
        }
    }

    /// Take the shots asked on the control socket.
    fn shots(&mut self) {
        let mut windows = ShotWindows {
            desk: &self.desk,
            main_doc: &self.main_doc,
            popouts: &mut self.popouts,
            occluded: &self.occluded,
        };
        self.shots.turn(&mut windows);
    }

    /// Do what the shells asked.
    fn asks(&mut self, event_loop: &dyn ActiveEventLoop) {
        // Pop-ups shut since: who asked is told what was picked.
        let popped = std::mem::take(&mut *self.desk.popped.borrow_mut());
        for (told, picked) in popped {
            told(picked);
        }
        let asks = std::mem::take(&mut *self.desk.requests.borrow_mut());
        for ask in asks {
            match ask {
                Ask::Open { id, title, bounds } => self.open(event_loop, id, &title, bounds),
                Ask::Close(id) => {
                    let os = self
                        .popouts
                        .iter()
                        .find(|(_, o)| o.id == id)
                        .map(|(os, _)| *os);
                    if let Some(os) = os {
                        self.forget(os);
                    }
                }
                Ask::Popup { window, menu, at, picked } => self.popup(&window, &menu, at, picked),
                Ask::Quit => {
                    if CloseGuard::permits(self.on_close.as_ref(), false) {
                        event_loop.exit();
                    }
                }
            }
        }
    }

    /// Pop `menu` up over `window` at `at`, then tell `picked` what was
    /// picked (the menu runs its own loop until it's shut; the pick comes
    /// through the menu events, marked as the pop-up's).
    #[cfg(all(feature = "menu", target_os = "macos"))]
    fn popup(&mut self, window: &WindowId, menu: &app_shell::menu::Menu, at: (f64, f64), picked: Box<dyn FnOnce(Option<String>)>) {
        use dioxus_native::winit::raw_window_handle::RawWindowHandle;
        use muda::ContextMenu;
        let os: Option<Arc<dyn OsWindow>> = if window.is_main() {
            self.desk.main.borrow().clone()
        } else {
            self.popouts.values().find(|open| &open.id == window).map(|open| open.view.window.clone())
        };
        let view = os.as_ref().and_then(|os| match os.rwh_06_window_handle().window_handle().ok()?.as_raw() {
            RawWindowHandle::AppKit(handle) => Some(handle.ns_view.as_ptr().cast_const()),
            _ => None,
        });
        let Some(view) = view else {
            picked(None);
            return;
        };
        let popup = menu::popup(menu);
        // The menu runs its own loop until it's shut: shown from the main
        // run loop once this event's handling is done, never inside it
        // (winit refuses an event while it's handling one). What was picked
        // is left for the loop's next turn, and the loop woken for it.
        let (ids, desk) = (Arc::clone(&self.menu.picked), Rc::clone(&self.desk));
        let told = RefCell::new(Some(picked));
        let shown = block2::RcBlock::new(move || {
            let _held = &os;
            // SAFETY: an AppKit window handle's `ns_view` is the window's
            // content view, alive while the window is (held by the block);
            // this runs on the main thread, from its run loop.
            unsafe {
                popup.show_context_menu_for_nsview(view, Some(dioxus_native::winit::dpi::Position::Logical(dioxus_native::winit::dpi::LogicalPosition::new(at.0, at.1))));
            }
            let id = ids.lock().ok().and_then(|mut ids| {
                let at = ids.iter().position(|id| id.starts_with(menu::POPUP))?;
                let id = ids.remove(at);
                ids.retain(|id| !id.starts_with(menu::POPUP));
                Some(id[menu::POPUP.len()..].to_owned())
            });
            if let Some(told) = told.borrow_mut().take() {
                desk.popped.borrow_mut().push((told, id));
                desk.wake.wake_up();
            }
        });
        // SAFETY: the block is run once on the main thread by its run loop;
        // what it holds is the main thread's and lives in the block.
        unsafe { objc2_foundation::NSRunLoop::mainRunLoop().performBlock(&shown) };
    }

    #[cfg(not(all(feature = "menu", target_os = "macos")))]
    fn popup(&mut self, _window: &WindowId, _menu: &app_shell::menu::Menu, _at: (f64, f64), picked: Box<dyn FnOnce(Option<String>)>) {
        picked(None);
    }

    fn open(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: WindowId,
        title: &str,
        bounds: Option<Rect>,
    ) {
        if let Some(open) = self.popouts.values().find(|o| o.id == id) {
            open.view.window.focus_window();
            return;
        }
        let (w, h) = bounds.map_or((640.0, 480.0), |b| (b.w, b.h));
        let mut attributes = frame(
            WindowAttributes::default()
                .with_title(title.to_owned())
                .with_surface_size(LogicalSize::new(f64::from(w), f64::from(h))),
            self.desk.decorated,
        );
        attributes = named(attributes, self.desk.app_id.as_deref());
        if let Some(b) = bounds {
            attributes =
                attributes.with_position(LogicalPosition::new(f64::from(b.x), f64::from(b.y)));
        }
        let vdom = VirtualDom::new_with_props(
            PopoutRoot,
            PopoutRootProps {
                app: self.popout,
                id: id.clone(),
                desk: DeskHandle(self.desk.clone()),
            },
        );
        vdom.provide_root_context(Arc::clone(&self.desk.net));
        let doc = DioxusDocument::new(vdom, document_config(&self.desk.net));
        let config = WindowConfig::with_attributes(
            Box::new(doc),
            DioxusNativeWindowRenderer::new(),
            attributes,
        );
        let mut view = View::init(config, event_loop, &self.own);
        let window = Arc::clone(&view.window);
        let doc = view.downcast_doc_mut::<DioxusDocument>();
        let document = Rc::clone(&doc.inner);
        let shell = doc.inner.borrow().shell_provider.clone();
        let head: Rc<dyn dioxus::document::Document> = Rc::new(Head {
            window: Arc::clone(&window),
            os: window.id(),
            proxy: self.own.clone(),
        });
        let hub = self.desk.hub.clone();
        let os_window = Arc::clone(&window);
        doc.vdom.in_scope(ScopeId::ROOT, move || {
            provide_context(head);
            provide_context(shell);
            provide_context(hub);
            provide_context(os_window);
        });
        fit_lights(window.as_ref(), self.desk.decorated, self.desk.lights);
        doc.initial_build();
        view.resume();
        view.request_redraw();
        self.desk
            .open
            .borrow_mut()
            .push((id.clone(), Arc::clone(&window)));
        self.popouts.insert(
            view.window_id(),
            Open {
                id,
                view,
                doc: document,
            },
        );
    }

    /// Close the pop-out's window: its document stops drawing (its panes
    /// are gone from the layout) and it leaves the screen.
    fn forget(&mut self, os: OsId) {
        if let Some(open) = self.popouts.remove(&os) {
            self.desk.open.borrow_mut().retain(|(w, _)| *w != open.id);
            open.view.window.set_visible(false);
            // winit can't hide a Wayland window. Minimised at once, where
            // the desktop does that (niri doesn't), and taken off the
            // screen once its last frame has been shown.
            open.view.window.set_minimized(true);
            self.closed.push(open);
            #[cfg(target_os = "linux")]
            {
                let proxy = self.own.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(wayland::LAST_FRAME);
                    proxy.send_event(BlitzShellEvent::embedder_event(wayland::LastFrameShown(os)));
                });
            }
        }
    }

    /// The pop-out `os` has an event from the platform.
    fn popout_event(&mut self, os: OsId, event: WindowEvent) {
        let Some(open) = self.popouts.get_mut(&os) else {
            return;
        };
        match &event {
            WindowEvent::CloseRequested => {
                // The main window's shell gives its tabs back and asks
                // for the window to close.
                self.desk.hub.tell_main(HubMessage::Closed(open.id.clone()));
                return;
            }
            WindowEvent::Moved(_) | WindowEvent::SurfaceResized(_) => {
                if let Some(bounds) = content_rect(open.view.window.as_ref()) {
                    self.desk
                        .hub
                        .tell_main(HubMessage::Moved(open.id.clone(), bounds));
                }
            }
            _ => {}
        }
        open.view.handle_winit_event(event);
        self.own.send_event(BlitzShellEvent::Poll { window_id: os });
    }

    /// What the pop-outs' documents asked of the loop.
    fn own_events(&mut self) {
        while let Ok(event) = self.own_queue.try_recv() {
            match event {
                BlitzShellEvent::Poll { window_id } => {
                    if let Some(open) = self.popouts.get_mut(&window_id) {
                        open.view.poll();
                    }
                }
                BlitzShellEvent::RequestRedraw { doc_id } => {
                    if let Some(open) = self
                        .popouts
                        .values_mut()
                        .find(|o| o.view.doc.id() == doc_id)
                    {
                        open.view.request_redraw();
                    }
                }
                BlitzShellEvent::ResumeReady { window_id } => {
                    if let Some(open) = self.popouts.get_mut(&window_id) {
                        let _ = open.view.complete_resume();
                    }
                }
                BlitzShellEvent::CloseWindow { window_id } => {
                    self.popout_event(window_id, WindowEvent::CloseRequested);
                }
                BlitzShellEvent::Embedder(event) => {
                    #[cfg(target_os = "linux")]
                    if let Some(wayland::LastFrameShown(os)) = event.downcast_ref()
                        && let Some(open) = self.closed.iter().find(|o| o.view.window.id() == *os)
                    {
                        wayland::unmap(open.view.window.as_ref());
                    }
                    if let Some(DioxusNativeEvent::CreateHeadElement {
                        window,
                        name,
                        attributes,
                        contents,
                    }) = event.downcast_ref::<DioxusNativeEvent>()
                        && let Some(open) = self.popouts.get_mut(window)
                    {
                        let doc = open.view.downcast_doc_mut::<DioxusDocument>();
                        doc.create_head_element(name, attributes, contents);
                        open.view.poll();
                    }
                }
                _ => {}
            }
        }
    }
}

impl ApplicationHandler for App {
    #[cfg(target_os = "macos")]
    fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
        self.inner.macos_handler()
    }

    fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.resumed(event_loop);
    }

    fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.suspended(event_loop);
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        for open in self.popouts.values_mut() {
            open.view.suspend();
        }
        self.inner.destroy_surfaces(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.about_to_wait(event_loop);
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.can_create_surfaces(event_loop);
        // The app has launched: the menu bar now, or winit's default
        // (made as the app launches) replaces it.
        #[cfg(feature = "menu")]
        if let Some((bar, wake)) = self.menu.asked.take() {
            self.menu.installed = Some(menu::install(
                &bar,
                Arc::clone(&self.menu.picked),
                self.on_close.is_some(),
                wake,
            ));
        }
        for open in self.popouts.values_mut() {
            open.view.resume();
        }
        self.asks(event_loop);
    }

    fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
        self.inner.new_events(event_loop, cause);
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, window: OsId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested)
            && !CloseGuard::permits(self.on_close.as_ref(), self.popouts.contains_key(&window))
        {
            return;
        }
        match &event {
            WindowEvent::Focused(on) => self.desk.focused(window, *on),
            WindowEvent::Occluded(hidden) => {
                if *hidden {
                    self.occluded.insert(window);
                } else {
                    self.occluded.remove(&window);
                }
            }
            // AppKit lays its title bar out again on a resize.
            WindowEvent::SurfaceResized(_) => {
                let os = self
                    .popouts
                    .get(&window)
                    .map(|o| Arc::clone(&o.view.window))
                    .or_else(|| self.desk.main.borrow().clone());
                if let Some(os) = os {
                    fit_lights(os.as_ref(), self.desk.decorated, self.desk.lights);
                    self.desk.resized(window, logical_size(os.as_ref()));
                }
            }
            _ => {}
        }
        if self.popouts.contains_key(&window) {
            self.popout_event(window, event);
            self.asks(event_loop);
        } else {
            self.inner.window_event(event_loop, window, event);
            self.asks(event_loop);
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.menu_picks();
        self.own_events();
        self.shots();
        self.asks(event_loop);
        self.inner.proxy_wake_up(event_loop);
        // The main window's turn may have asked for more.
        self.asks(event_loop);
    }
}

/// A pop-out's document head: its title is the OS window's; its styles
/// go into its document on the loop's next turn.
struct Head {
    window: Arc<dyn OsWindow>,
    os: OsId,
    proxy: BlitzShellProxy,
}

impl dioxus::document::Document for Head {
    fn eval(&self, js: String) -> dioxus::document::Eval {
        dioxus::document::NoOpDocument.eval(js)
    }

    fn set_title(&self, title: String) {
        self.window.set_title(&title);
    }

    fn create_head_element(
        &self,
        name: &str,
        attributes: &[(&str, String)],
        contents: Option<String>,
    ) {
        if name == "title" {
            if let Some(title) = &contents {
                self.window.set_title(title);
            }
            return;
        }
        self.proxy.send_event(BlitzShellEvent::embedder_event(
            DioxusNativeEvent::CreateHeadElement {
                window: self.os,
                name: name.to_owned(),
                attributes: attributes
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect(),
                contents,
            },
        ));
    }

    fn create_head_component(&self) -> bool {
        true
    }
}

/// A window's size, logical points.
type Size = (f64, f64);

/// `window`'s content size in logical points.
fn logical_size(window: &dyn OsWindow) -> (f64, f64) {
    let scale = window.scale_factor().max(0.1);
    let s = window.surface_size();
    (f64::from(s.width) / scale, f64::from(s.height) / scale)
}

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(feature = "tray")]
pub mod tray;

/// A screen length as the model's points (screens fit an `f32`).
#[allow(clippy::cast_possible_truncation, clippy::as_conversions)]
const fn narrow(v: f64) -> f32 {
    v as f32
}
