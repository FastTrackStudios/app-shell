//! The platform's menu bar from an app's [`MenuBar`]: macOS's, through
//! `muda`. A picked item's id goes to the app's [`MenuHandler`] on the main
//! thread, on the event loop's next turn.

use std::sync::{Arc, Mutex};

use app_shell::menu::{Menu, MenuBar, MenuItem, Standard};
use muda::{IsMenuItem, PredefinedMenuItem, Submenu};

/// The bar as the platform holds it, kept alive while the app runs.
pub(crate) struct NativeMenu {
    _menu: muda::Menu,
    _submenus: Vec<Submenu>,
}

/// The ids picked and not yet handed to the app.
pub(crate) type Picked = Arc<Mutex<Vec<String>>>;

/// Make `bar` the app's menu bar (macOS: after the app has launched, or
/// winit's own default menu replaces it). `wake` wakes the event loop when
/// an item is picked; its id is pushed onto `picked`.
pub(crate) fn install(
    bar: &MenuBar,
    picked: Picked,
    _guarded: bool,
    wake: impl Fn() + Send + Sync + 'static,
) -> NativeMenu {
    let menu = muda::Menu::new();
    let mut submenus = Vec::new();
    // macOS's first menu is the app's own, titled with its name.
    #[cfg(target_os = "macos")]
    {
        let app = Submenu::new("App", true);
        let items: Vec<Box<dyn IsMenuItem>> = vec![
            Box::new(PredefinedMenuItem::about(None, None)),
            Box::new(PredefinedMenuItem::separator()),
            Box::new(PredefinedMenuItem::services(None)),
            Box::new(PredefinedMenuItem::separator()),
            Box::new(PredefinedMenuItem::hide(None)),
            Box::new(PredefinedMenuItem::hide_others(None)),
            Box::new(PredefinedMenuItem::show_all(None)),
            Box::new(PredefinedMenuItem::separator()),
            if _guarded {
                Box::new(muda::MenuItem::with_id(
                    QUIT,
                    "Quit",
                    true,
                    "Cmd+Q".parse().ok(),
                ))
            } else {
                Box::new(PredefinedMenuItem::quit(None))
            },
        ];
        append(&app, &items);
        let _ = menu.append(&app);
        submenus.push(app);
    }
    for each in &bar.menus {
        let submenu = submenu(each);
        let _ = menu.append(&submenu);
        submenus.push(submenu);
    }
    #[cfg(target_os = "macos")]
    menu.init_for_nsapp();
    muda::MenuEvent::set_event_handler(Some(move |event: muda::MenuEvent| {
        if let Ok(mut ids) = picked.lock() {
            ids.push(event.id.0.clone());
        }
        wake();
    }));
    NativeMenu {
        _menu: menu,
        _submenus: submenus,
    }
}

/// A guarded quit takes the same path as the frame button.
pub(crate) const QUIT: &str = "app-shell:quit";

/// What a pop-up menu's items' ids start with: told back to the pop-up, not
/// to the app's menu handler.
pub(crate) const POPUP: &str = "popup:";

/// `menu` as a menu to pop up, its items' ids marked [`POPUP`].
pub(crate) fn popup(menu: &Menu) -> muda::Menu {
    let popup = muda::Menu::new();
    for each in &menu.items {
        let _ = popup.append(marked(each).as_ref());
    }
    popup
}

/// `item` with its ids marked [`POPUP`], its submenus' too.
fn marked(item: &MenuItem) -> Box<dyn IsMenuItem> {
    match item {
        MenuItem::Action { id, label, shortcut, enabled } => item_of(&MenuItem::Action { id: format!("{POPUP}{id}"), label: label.clone(), shortcut: shortcut.clone(), enabled: *enabled }),
        MenuItem::Check { id, label, checked, enabled } => item_of(&MenuItem::Check { id: format!("{POPUP}{id}"), label: label.clone(), checked: *checked, enabled: *enabled }),
        MenuItem::Submenu(menu) => {
            let submenu = Submenu::new(&menu.title, true);
            for each in &menu.items {
                let _ = submenu.append(marked(each).as_ref());
            }
            Box::new(submenu)
        }
        other => item_of(other),
    }
}

/// `menu` as the platform's submenu, its own submenus inside it.
fn submenu(menu: &Menu) -> Submenu {
    let submenu = Submenu::new(&menu.title, true);
    let items: Vec<Box<dyn IsMenuItem>> = menu.items.iter().map(item).collect();
    append(&submenu, &items);
    submenu
}

fn append(submenu: &Submenu, items: &[Box<dyn IsMenuItem>]) {
    for item in items {
        let _ = submenu.append(item.as_ref());
    }
}

fn item(item: &MenuItem) -> Box<dyn IsMenuItem> {
    item_of(item)
}

fn item_of(item: &MenuItem) -> Box<dyn IsMenuItem> {
    match item {
        MenuItem::Action { id, label, shortcut, enabled } => {
            let accelerator = shortcut.as_deref().and_then(|keys| keys.parse::<muda::accelerator::Accelerator>().ok());
            Box::new(muda::MenuItem::with_id(id.clone(), label, *enabled, accelerator))
        }
        MenuItem::Check { id, label, checked, enabled } => Box::new(muda::CheckMenuItem::with_id(id.clone(), label, *enabled, *checked, None)),
        MenuItem::Separator => Box::new(PredefinedMenuItem::separator()),
        MenuItem::Submenu(menu) => Box::new(submenu(menu)),
        MenuItem::Standard(standard) => Box::new(match standard {
            Standard::About => PredefinedMenuItem::about(None, None),
            Standard::Services => PredefinedMenuItem::services(None),
            Standard::Hide => PredefinedMenuItem::hide(None),
            Standard::HideOthers => PredefinedMenuItem::hide_others(None),
            Standard::ShowAll => PredefinedMenuItem::show_all(None),
            Standard::Quit => PredefinedMenuItem::quit(None),
            Standard::Minimize => PredefinedMenuItem::minimize(None),
            Standard::Zoom => PredefinedMenuItem::maximize(None),
            Standard::Fullscreen => PredefinedMenuItem::fullscreen(None),
            Standard::BringAllToFront => PredefinedMenuItem::bring_all_to_front(None),
        }),
    }
}
