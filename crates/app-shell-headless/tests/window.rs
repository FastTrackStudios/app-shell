//! A window with no screen, used as a person uses one: what a view is
//! told when its window changes, which click a press is on the window's
//! own clock, which panel a key goes to, and what is drawn.

use std::rc::Rc;
use std::time::Duration;

use app_shell::ui::{
    AppShell, KeyRun, TabCtx, TabKind, TabKinds, Tabs, use_clicks, use_pane_keys,
    use_window_metrics,
};
use app_shell::{Button, KeyChord, Pane, Point, Side, Target, Workspace};
use app_shell_headless::{Config, Error, Window};
use dioxus::prelude::*;

/// A view that draws what it is told about its window, in a box as wide
/// as the window.
#[allow(non_snake_case)]
fn Told() -> Element {
    let m = *use_window_metrics().read();
    rsx! {
        div {
            id: "told",
            "data-width": "{m.width}",
            "data-height": "{m.height}",
            "data-scale": "{m.scale.get()}",
            style: "width: 100%; height: 40px;",
        }
    }
}

/// How wide the document is laid out, measured: the box that fills its
/// parent, and the body's margin on each side of it.
fn across(window: &Window) -> f32 {
    let told = window.rect("#told").unwrap();
    told.w + 2.0 * told.x
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.5
}

#[test]
fn a_view_hears_a_resize_and_is_laid_out_at_the_new_size() {
    let mut window = Window::new(VirtualDom::new(Told), Config::sized(800, 600, 1.0));
    assert_eq!(window.attr("#told", "data-width").unwrap(), "800");
    assert!(near(across(&window), 800.0));

    window.resize(420, 900);
    assert_eq!(window.attr("#told", "data-width").unwrap(), "420");
    assert_eq!(window.attr("#told", "data-height").unwrap(), "900");
    assert!(near(across(&window), 420.0));
}

#[test]
fn a_view_hears_a_change_of_scale_with_no_resize() {
    let mut window = Window::new(VirtualDom::new(Told), Config::sized(800, 600, 1.0));
    window.set_scale(2.0);
    // The same pixels are half as many points.
    assert_eq!(window.attr("#told", "data-scale").unwrap(), "2");
    assert_eq!(window.attr("#told", "data-width").unwrap(), "400");
    assert!(near(across(&window), 400.0));
    assert_eq!(window.metrics().physical(), (800, 600));
}

/// A box that shows which click its last press was.
#[allow(non_snake_case)]
fn Counter() -> Element {
    let clicks = use_clicks();
    let mut count = use_signal(|| 0_u8);
    let mut presses = use_signal(|| 0_u32);
    rsx! {
        div {
            id: "target",
            "data-count": "{count}",
            "data-presses": "{presses}",
            style: "width: 200px; height: 100px;",
            onpointerdown: move |event| {
                count.set(clicks.press_event(&event));
                presses += 1;
            },
        }
    }
}

#[test]
fn a_double_click_is_decided_by_the_windows_clock() {
    let mut window = Window::new(VirtualDom::new(Counter), Config::default());
    let spot = Point::new(50.0, 50.0);
    let count = |w: &Window| w.attr("#target", "data-count").unwrap();

    // Two presses at one moment: a double click, however long the test
    // really took between them.
    window.pointer_down(spot, Button::Primary);
    window.pointer_up(spot, Button::Primary);
    assert_eq!(count(&window), "1");
    window.pointer_down(spot, Button::Primary);
    window.pointer_up(spot, Button::Primary);
    assert_eq!(count(&window), "2");

    // A second later on the window's clock (no real time): a new run,
    // on the very same spot.
    window.advance(Duration::from_secs(1));
    window.pointer_down(spot, Button::Primary);
    assert_eq!(count(&window), "1");
    window.pointer_up(spot, Button::Primary);

    // 100 ms after that: a double click again.
    window.advance(Duration::from_millis(100));
    window.pointer_down(spot, Button::Primary);
    assert_eq!(count(&window), "2");
}

#[test]
fn a_press_outside_a_box_does_not_reach_it() {
    let mut window = Window::new(VirtualDom::new(Counter), Config::default());
    window.click(Point::new(600.0, 400.0));
    assert_eq!(window.attr("#target", "data-presses").unwrap(), "0");
    window.click(window.centre("#target").unwrap());
    assert_eq!(window.attr("#target", "data-presses").unwrap(), "1");
}

/// A shell with two panels of one kind side by side. Each counts the
/// Delete keys it hears as its pane's own.
#[allow(non_snake_case)]
fn TwoEditors() -> Element {
    let layout = use_signal(|| {
        let mut ws = Workspace::new();
        ws.open(Pane::new("a", "editor", "A"), Target::Tab)
            .expect("the first pane opens");
        ws.open(Pane::new("b", "editor", "B"), Target::Split(Side::Right))
            .expect("the second opens beside it");
        ws
    });
    let kinds = TabKinds::new().with(TabKind::new("editor", "Editor", |ctx: TabCtx| {
        let deleted = use_signal(|| 0_u32);
        let run: KeyRun = Rc::new(move |_| {
            let mut deleted = deleted;
            deleted += 1;
            true
        });
        let delete = KeyChord::parse("Delete", false).expect("a key's name");
        use_pane_keys(&ctx.pane.id, vec![(delete, run)]);
        rsx! {
            div {
                id: "editor-{ctx.pane.id.0}",
                "data-deleted": "{deleted}",
                style: "flex: 1 1 0px; min-width: 0; min-height: 0;",
            }
        }
    }));
    rsx! { AppShell { layout, kinds, tabs: Tabs::On } }
}

#[test]
fn delete_goes_to_the_panel_last_pressed_in_and_not_the_one_beside_it() {
    let mut window = Window::new(VirtualDom::new(TwoEditors), Config::sized(1000, 600, 1.0));
    let deleted = |w: &Window, id: &str| w.attr(&format!("#editor-{id}"), "data-deleted").unwrap();
    let (a, b) = (
        window.rect("#editor-a").unwrap(),
        window.rect("#editor-b").unwrap(),
    );
    assert!(a.w > 100.0 && b.w > 100.0, "both are laid out: {a:?} {b:?}");
    assert!(b.x >= a.x + a.w - 0.5, "side by side: {a:?} {b:?}");

    window.click(window.centre("#editor-a").unwrap());
    window.key("Delete");
    assert_eq!(
        (deleted(&window, "a"), deleted(&window, "b")),
        ("1".into(), "0".into())
    );

    window.click(window.centre("#editor-b").unwrap());
    window.key("Delete");
    assert_eq!(
        (deleted(&window, "a"), deleted(&window, "b")),
        ("1".into(), "1".into())
    );
}

#[test]
fn the_shell_chooses_the_phone_layout_when_its_window_narrows() {
    let mut window = Window::new(VirtualDom::new(TwoEditors), Config::sized(1000, 600, 1.0));
    assert_eq!(window.attr("[data-form]", "data-form").unwrap(), "desktop");
    window.resize(390, 844);
    assert_eq!(window.attr("[data-form]", "data-form").unwrap(), "phone");
    window.resize(1000, 600);
    assert_eq!(window.attr("[data-form]", "data-form").unwrap(), "desktop");
}

#[allow(non_snake_case)]
fn Red() -> Element {
    rsx! {
        div { id: "red", style: "width: 100px; height: 60px; background-color: rgb(255, 0, 0);" }
    }
}

#[test]
fn a_window_is_drawn_at_its_physical_size() {
    let mut window = Window::new(VirtualDom::new(Red), Config::sized(300, 200, 1.0));
    let picture = window.pixels();
    assert_eq!((picture.width, picture.height), (300, 200));
    assert_eq!(picture.pixel(10, 10), Some([255, 0, 0, 255]));
    assert_eq!(picture.pixel(200, 150), Some([255, 255, 255, 255]));
    assert_eq!(picture.pixel(300, 0), None);

    // At twice the scale the same 100-point box covers 200 pixels.
    let mut window = Window::new(VirtualDom::new(Red), Config::sized(300, 200, 2.0));
    let picture = window.pixels();
    assert_eq!((picture.width, picture.height), (300, 200));
    assert_eq!(picture.pixel(150, 100), Some([255, 0, 0, 255]));
    assert_eq!(picture.pixel(250, 100), Some([255, 255, 255, 255]));
}

#[test]
fn what_is_not_there_is_an_error_not_a_panic() {
    let window = Window::new(VirtualDom::new(Red), Config::default());
    assert_eq!(
        window.rect("#nobody"),
        Err(Error::Missing("#nobody".into()))
    );
    assert_eq!(window.count("div").unwrap(), 1);
    assert!(matches!(
        window.attr("#red", "data-none"),
        Err(Error::NoAttribute { .. })
    ));
    assert!(matches!(window.rect("##"), Err(Error::BadSelector(_))));
}

#[test]
fn a_window_gives_the_thread_its_clock_back() {
    let before = app_shell::ui::motion::now();
    {
        let mut window = Window::new(VirtualDom::new(Red), Config::default());
        window.advance(Duration::from_secs(3600));
        assert!((app_shell::ui::motion::now() - 3600.0).abs() < 1e-6);
    }
    // An hour did not pass on the thread's own clock.
    assert!(app_shell::ui::motion::now() - before < 60.0);
}

/// A shell with one panel: a text field, and a Delete of the pane's own.
#[allow(non_snake_case)]
fn EditorWithField() -> Element {
    let layout = use_signal(|| {
        let mut ws = Workspace::new();
        ws.open(Pane::new("a", "editor", "A"), Target::Tab)
            .expect("the pane opens");
        ws
    });
    let kinds = TabKinds::new().with(TabKind::new("editor", "Editor", |ctx: TabCtx| {
        let deleted = use_signal(|| 0_u32);
        let mut typed = use_signal(|| 0_u32);
        let run: KeyRun = Rc::new(move |_| {
            let mut deleted = deleted;
            deleted += 1;
            true
        });
        let delete = KeyChord::parse("Delete", false).expect("a key's name");
        use_pane_keys(&ctx.pane.id, vec![(delete, run)]);
        rsx! {
            div {
                id: "editor",
                "data-deleted": "{deleted}",
                "data-typed": "{typed}",
                style: "flex: 1 1 0px; min-width: 0; min-height: 0; display: flex; flex-direction: column;",
                input {
                    id: "field",
                    style: "width: 200px; height: 24px;",
                    onkeydown: move |_| typed += 1,
                }
                div { id: "canvas", style: "flex: 1 1 0px; min-height: 0;" }
            }
        }
    }));
    rsx! { AppShell { layout, kinds, tabs: Tabs::On } }
}

#[test]
fn a_key_reaches_the_shell_before_anything_is_clicked() {
    let mut window = Window::new(
        VirtualDom::new(EditorWithField),
        Config::sized(800, 600, 1.0),
    );
    window.key("Delete");
    assert_eq!(window.attr("#editor", "data-deleted").unwrap(), "1");
}

#[test]
fn a_text_field_keeps_the_keys_it_is_given_and_a_click_outside_gives_them_back() {
    let mut window = Window::new(
        VirtualDom::new(EditorWithField),
        Config::sized(800, 600, 1.0),
    );
    let read = |w: &Window, name: &str| w.attr("#editor", name).unwrap();

    // In the field: the field hears the key (the root did not take the
    // focus back from it).
    window.click(window.centre("#field").unwrap());
    window.key("x");
    assert_eq!(read(&window, "data-typed"), "1");

    // On the panel's own surface, which Blitz does not focus: the key
    // still arrives, at the pane, and the field no longer hears.
    window.click(window.centre("#canvas").unwrap());
    window.key("Delete");
    assert_eq!(read(&window, "data-deleted"), "1");
    assert_eq!(read(&window, "data-typed"), "1");
}
