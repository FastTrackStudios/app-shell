//! app-shell's windows with no screen.
//!
//! A [`Window`] is any Dioxus root laid out and drawn by Blitz on the
//! CPU: no display server, no GPU, no winit. It is the same document
//! `app-shell-native` puts in an OS window, driven by hand:
//!
//! - **Time** is a [`SteppedClock`]. It moves only when the caller says
//!   ([`Window::advance`]), and it is the thread's clock while the
//!   window lives, so `ui::motion::now` and `ui::use_clicks` follow it.
//! - **Input** is synthetic and goes through Blitz's own event driver:
//!   hit testing, bubbling, focus, the view's handlers. Pointer presses
//!   with any button, moves, a cancel, the wheel, keys, and the two
//!   things a window does to its views: [`Window::resize`] and
//!   [`Window::set_scale`].
//! - **What is there** is read back by CSS selector, as laid out
//!   ([`Window::rect`], [`Window::attr`], [`Window::text`]), and as
//!   pixels ([`Window::pixels`]).
//!
//! The root gets what a native window's root gets: the window's
//! [`WindowMetrics`] in context, so `ui::use_window_metrics` and
//! `AppShell`'s phone or desktop choice behave as on a screen.
//!
//! ```ignore
//! let mut window = Window::new(VirtualDom::new(app), Config::default());
//! window.click(Point::new(40.0, 12.0));
//! window.advance(Duration::from_millis(16));
//! window.resize(390, 844);
//! assert_eq!(window.attr("[data-form]", "data-form")?, "phone");
//! ```
//!
//! One thing is still Blitz's and still on the wall clock: its own
//! `dblclick` event (`ondoubleclick`). A view that counts clicks with
//! `ui::use_clicks` is on this window's clock; one that listens for
//! `ondoubleclick` is not.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_shell::ui::{WindowMetricsHandle, motion};
use app_shell::{Button, Clock, Point, Rect, SteppedClock, SystemClock, WindowMetrics};
use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::events::{
    BlitzKeyEvent, BlitzPointerEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, KeyState,
    MouseEventButton, MouseEventButtons, PointerCoords, PointerDetails, UiEvent,
};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus::prelude::{ScopeId, Signal, VirtualDom, WritableExt as _};
use dioxus_native_dom::DioxusDocument;
pub use keyboard_types::Modifiers;
use keyboard_types::{Code, Key, Location};

/// How many times a window runs what is due and lays out again before it
/// stops waiting for the document to come to rest.
const SETTLE_ROUNDS: usize = 16;

/// How a headless window starts.
#[derive(Debug, Clone)]
pub struct Config {
    /// The surface's width, physical pixels.
    pub width: u32,
    /// The surface's height, physical pixels.
    pub height: u32,
    /// Physical pixels per logical point.
    pub scale: f64,
    /// Whether the system's colour scheme is dark.
    pub dark: bool,
    /// The one font the window draws text with, as the bytes of a font
    /// file, so text measures the same on every machine. `None`: Blitz's
    /// own choice, which depends on the machine's fonts.
    pub font: Option<Vec<u8>>,
    /// The window's clock. `None`: a new one at zero. Give two windows
    /// the same clock to step them together.
    pub clock: Option<SteppedClock>,
}

impl Default for Config {
    /// 1280 by 800 at a scale of one, light.
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            scale: 1.0,
            dark: false,
            font: None,
            clock: None,
        }
    }
}

impl Config {
    /// A window `width` by `height` physical pixels at `scale`.
    #[must_use]
    pub fn sized(width: u32, height: u32, scale: f64) -> Self {
        Self {
            width,
            height,
            scale,
            ..Self::default()
        }
    }
}

/// Why something could not be read from a window.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The selector is not CSS Blitz can parse.
    #[error("`{0}` is not a selector")]
    BadSelector(String),
    /// Nothing in the window matches the selector.
    #[error("nothing matches `{0}`")]
    Missing(String),
    /// The element has no such attribute.
    #[error("`{selector}` has no `{name}` attribute")]
    NoAttribute { selector: String, name: String },
}

/// A window drawn on the CPU: RGBA, `width × height`, rows from the top.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    /// The pixel at `(x, y)` as `[r, g, b, a]`; `None` outside the
    /// picture.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = usize::try_from(u64::from(y) * u64::from(self.width) + u64::from(x)).ok()?;
        let rgba = self.rgba.get(at.checked_mul(4)?..)?.get(..4)?;
        <[u8; 4]>::try_from(rgba).ok()
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

/// One window with no screen.
pub struct Window {
    document: DioxusDocument,
    clock: SteppedClock,
    /// The thread's clock before this window took its place.
    replaced: Option<Rc<dyn Clock>>,
    metrics: Signal<WindowMetrics>,
    size: (u32, u32),
    scale: f64,
    scheme: ColorScheme,
    held: Modifiers,
    buttons: MouseEventButtons,
    pointer: Point,
}

impl Window {
    /// `vdom` (not yet built) as a window. Its root finds the window's
    /// [`WindowMetrics`] in context; the window's clock becomes the
    /// thread's until the window is dropped.
    #[must_use]
    pub fn new(vdom: VirtualDom, config: Config) -> Self {
        let clock = config.clock.unwrap_or_default();
        let replaced = motion::set_clock(Rc::new(clock.clone()));
        let start = WindowMetrics::from_physical(config.width, config.height, config.scale);
        let metrics = vdom.in_runtime(|| Signal::new_in_scope(start, ScopeId::ROOT));
        vdom.provide_root_context(WindowMetricsHandle(metrics));
        let scheme = if config.dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        };
        let scale = start.scale.get();
        let mut document = DioxusDocument::new(
            vdom,
            DocumentConfig {
                viewport: Some(viewport((config.width, config.height), scale, scheme)),
                font_ctx: config.font.as_deref().map(blitz_dom::build_single_font_ctx),
                ..Default::default()
            },
        );
        document.initial_build();
        let mut window = Self {
            document,
            clock,
            replaced,
            metrics,
            size: (config.width, config.height),
            scale,
            scheme,
            held: Modifiers::empty(),
            buttons: MouseEventButtons::None,
            pointer: Point::default(),
        };
        window.settle();
        window
    }

    // ── time ─────────────────────────────────────────────────────────────

    /// The window's clock. Stepping it directly moves time without
    /// running what became due; [`Window::advance`] does both.
    #[must_use]
    pub const fn clock(&self) -> &SteppedClock {
        &self.clock
    }

    /// Moves time on by `by`, then runs what is due and lays out.
    pub fn advance(&mut self, by: Duration) {
        self.clock.advance(by);
        self.settle();
    }

    /// Runs what is due (handlers' effects, spawned tasks that are
    /// ready, re-renders) and lays out again, until nothing changes.
    /// Every input method ends with this.
    pub fn settle(&mut self) {
        // Blitz takes its animation time in seconds.
        let now = self.clock.now().as_secs_f64();
        for _ in 0..SETTLE_ROUNDS {
            let worked = self.document.poll(None);
            self.document.inner_mut().resolve(now);
            if !worked {
                break;
            }
        }
    }

    /// `f` inside the window's Dioxus runtime, where its signals may be
    /// read and set. Call [`Window::settle`] after a write.
    pub fn in_runtime<R>(&self, f: impl FnOnce() -> R) -> R {
        self.document.vdom.in_runtime(f)
    }

    // ── what the platform does to a window ───────────────────────────────

    /// The window's size and scale now.
    #[must_use]
    pub fn metrics(&self) -> WindowMetrics {
        WindowMetrics::from_physical(self.size.0, self.size.1, self.scale)
    }

    /// The surface is now `width` by `height` physical pixels (a person
    /// dragged the window's edge; a phone turned).
    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = (width, height);
        self.changed();
    }

    /// The window is now at `scale` pixels per point, its surface the
    /// same pixels (it moved to another monitor).
    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.changed();
    }

    /// Tells the document and the root their window changed.
    fn changed(&mut self) {
        let now = self.metrics();
        self.scale = now.scale.get();
        self.document
            .inner_mut()
            .set_viewport(viewport(self.size, self.scale, self.scheme));
        let mut metrics = self.metrics;
        self.document.vdom.in_runtime(|| metrics.set(now));
        self.settle();
    }

    // ── what a person does ───────────────────────────────────────────────

    /// Holds `held` (Ctrl, Alt, Shift, Meta) for the events after.
    pub const fn hold(&mut self, held: Modifiers) {
        self.held = held;
    }

    /// Where the pointer is, window points.
    #[must_use]
    pub const fn pointer(&self) -> Point {
        self.pointer
    }

    /// The pointer moves to `at` (window points), buttons as they are.
    pub fn pointer_move(&mut self, at: Point) {
        self.pointer = at;
        let event = self.pointer_event(MouseEventButton::Main);
        self.send(UiEvent::PointerMove(event));
    }

    /// `button` goes down at `at`.
    pub fn pointer_down(&mut self, at: Point, button: Button) {
        self.pointer = at;
        self.buttons |= held_flag(button);
        let event = self.pointer_event(event_button(button));
        self.send(UiEvent::PointerDown(event));
    }

    /// `button` comes up at `at`.
    pub fn pointer_up(&mut self, at: Point, button: Button) {
        self.pointer = at;
        self.buttons &= !held_flag(button);
        let event = self.pointer_event(event_button(button));
        self.send(UiEvent::PointerUp(event));
    }

    /// The system takes the pointer away mid-press (a touch cancelled, a
    /// window that lost the pointer): every button is let go without a
    /// release.
    pub fn pointer_cancel(&mut self) {
        self.buttons = MouseEventButtons::None;
        let event = self.pointer_event(MouseEventButton::Main);
        self.send(UiEvent::PointerCancel(event));
    }

    /// The pointer leaves the window.
    pub fn pointer_leave(&mut self) {
        let event = self.pointer_event(MouseEventButton::Main);
        self.send(UiEvent::PointerLeave(event));
    }

    /// A click of the primary button at `at`: move there, press, let go.
    pub fn click(&mut self, at: Point) {
        self.pointer_move(at);
        self.pointer_down(at, Button::Primary);
        self.pointer_up(at, Button::Primary);
    }

    /// The wheel turns at `at`: `lines` down (negative: up).
    pub fn wheel(&mut self, at: Point, lines: f64) {
        self.pointer_move(at);
        let event = BlitzWheelEvent {
            delta: BlitzWheelDelta::Lines(0.0, lines),
            coords: coords(at),
            buttons: self.buttons,
            mods: self.held,
            element: Default::default(),
        };
        self.send(UiEvent::Wheel(event));
    }

    /// A key goes down, by its name (`"s"`, `"Enter"`, `"Delete"`,
    /// `"ArrowLeft"`), to whatever has the focus.
    pub fn key_down(&mut self, name: &str) {
        let event = self.key_event(name, KeyState::Pressed);
        self.send(UiEvent::KeyDown(event));
    }

    /// A key comes up.
    pub fn key_up(&mut self, name: &str) {
        let event = self.key_event(name, KeyState::Released);
        self.send(UiEvent::KeyUp(event));
    }

    /// A key pressed and let go.
    pub fn key(&mut self, name: &str) {
        self.key_down(name);
        self.key_up(name);
    }

    fn key_event(&self, name: &str, state: KeyState) -> BlitzKeyEvent {
        let single = name.chars().count() == 1;
        let key = if single {
            Key::Character(name.into())
        } else {
            name.parse().unwrap_or_else(|_| Key::Character(name.into()))
        };
        BlitzKeyEvent {
            key,
            code: Code::Unidentified,
            modifiers: self.held,
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state,
            text: (single && state == KeyState::Pressed).then(|| name.into()),
        }
    }

    fn pointer_event(&self, button: MouseEventButton) -> BlitzPointerEvent {
        BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: coords(self.pointer),
            button,
            buttons: self.buttons,
            mods: self.held,
            details: PointerDetails::default(),
            element: Default::default(),
            active_pointers: Arc::default(),
        }
    }

    fn send(&mut self, event: UiEvent) {
        self.document.handle_ui_event(event);
        self.settle();
    }

    // ── what is there ────────────────────────────────────────────────────

    /// Where the first element matching `selector` is laid out, window
    /// points.
    ///
    /// # Errors
    /// The selector does not parse, or matches nothing.
    pub fn rect(&self, selector: &str) -> Result<Rect, Error> {
        let doc = self.document.inner();
        let id = find(&doc, selector)?;
        let node = doc
            .get_node(id)
            .ok_or_else(|| Error::Missing(selector.to_owned()))?;
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        Ok(Rect::new(at.x, at.y, size.width, size.height))
    }

    /// The middle of the first element matching `selector`: where to
    /// press to press it.
    ///
    /// # Errors
    /// The selector does not parse, or matches nothing.
    pub fn centre(&self, selector: &str) -> Result<Point, Error> {
        let r = self.rect(selector)?;
        Ok(Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0))
    }

    /// The `name` attribute of the first element matching `selector`.
    ///
    /// # Errors
    /// The selector does not parse or matches nothing, or the element
    /// has no such attribute.
    pub fn attr(&self, selector: &str, name: &str) -> Result<String, Error> {
        let doc = self.document.inner();
        let id = find(&doc, selector)?;
        doc.get_node(id)
            .and_then(|node| node.attrs())
            .and_then(|attrs| attrs.iter().find(|a| &*a.name.local == name))
            .map(|a| a.value.clone())
            .ok_or_else(|| Error::NoAttribute {
                selector: selector.to_owned(),
                name: name.to_owned(),
            })
    }

    /// The text inside the first element matching `selector`.
    ///
    /// # Errors
    /// The selector does not parse, or matches nothing.
    pub fn text(&self, selector: &str) -> Result<String, Error> {
        let doc = self.document.inner();
        let id = find(&doc, selector)?;
        doc.get_node(id)
            .map(blitz_dom::Node::text_content)
            .ok_or_else(|| Error::Missing(selector.to_owned()))
    }

    /// How many elements match `selector`.
    ///
    /// # Errors
    /// The selector does not parse.
    pub fn count(&self, selector: &str) -> Result<usize, Error> {
        self.document
            .inner()
            .query_selector_all(selector)
            .map(|all| all.len())
            .map_err(|_| Error::BadSelector(selector.to_owned()))
    }

    /// The window drawn on the CPU, at its physical size, over white.
    pub fn pixels(&mut self) -> Picture {
        use anyrender::PaintScene as _;
        let (width, height) = (self.size.0.max(1), self.size.1.max(1));
        let scale = self.scale;
        let document = &mut self.document;
        let rgba = anyrender::render_to_buffer::<anyrender_vello_cpu::VelloCpuImageRenderer, _>(
            |scene| {
                scene.fill(
                    peniko::Fill::NonZero,
                    peniko::kurbo::Affine::IDENTITY,
                    peniko::Color::WHITE,
                    Option::<peniko::kurbo::Affine>::None,
                    &peniko::kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
                );
                let mut inner = document.inner_mut();
                blitz_paint::paint_scene(scene, &mut inner, scale, width, height, 0, 0);
            },
            width,
            height,
        );
        Picture {
            width,
            height,
            rgba,
        }
    }
}

impl Drop for Window {
    /// The thread gets back the clock it had, or the system's.
    fn drop(&mut self) {
        let back = self
            .replaced
            .take()
            .unwrap_or_else(|| Rc::new(SystemClock::new()));
        motion::set_clock(back);
    }
}

fn find(doc: &blitz_dom::BaseDocument, selector: &str) -> Result<blitz_dom::NodeId, Error> {
    doc.query_selector(selector)
        .map_err(|_| Error::BadSelector(selector.to_owned()))?
        .ok_or_else(|| Error::Missing(selector.to_owned()))
}

#[allow(clippy::cast_possible_truncation, clippy::as_conversions)]
fn viewport(size: (u32, u32), scale: f64, scheme: ColorScheme) -> Viewport {
    // Blitz keeps the scale as an `f32`.
    Viewport::new(size.0, size.1, scale as f32, scheme)
}

const fn coords(at: Point) -> PointerCoords {
    PointerCoords {
        page_x: at.x,
        page_y: at.y,
        screen_x: at.x,
        screen_y: at.y,
        client_x: at.x,
        client_y: at.y,
    }
}

const fn event_button(button: Button) -> MouseEventButton {
    match button {
        Button::Primary => MouseEventButton::Main,
        Button::Secondary => MouseEventButton::Secondary,
        Button::Middle => MouseEventButton::Auxiliary,
        Button::Other(4) => MouseEventButton::Fifth,
        Button::Other(_) => MouseEventButton::Fourth,
    }
}

const fn held_flag(button: Button) -> MouseEventButtons {
    match button {
        Button::Primary => MouseEventButtons::Primary,
        Button::Secondary => MouseEventButtons::Secondary,
        Button::Middle => MouseEventButtons::Auxiliary,
        Button::Other(_) => MouseEventButtons::Fourth,
    }
}
