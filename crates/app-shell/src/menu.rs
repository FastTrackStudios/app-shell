//! A menu bar as an app describes it: its menus, each item an id the app
//! is told back when the item is picked, its shortcut, and the platform's
//! standard items (About, Hide, Quit…). Plain data: `app-shell-native`
//! makes it the platform's own menu bar (macOS's, with its `menu` feature).

/// The bar: its menus, left to right (on macOS, after the app's own).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MenuBar {
    pub menus: Vec<Menu>,
}

/// A menu: its title and its items, top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
}

/// An item of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuItem {
    /// One the app acts on: `id` is what it's told when the item is picked.
    /// `shortcut` as the platform writes it: `CmdOrCtrl+Shift+Comma`.
    Action { id: String, label: String, shortcut: Option<String>, enabled: bool },
    /// One the app acts on, ticked while `checked` (a choice of several).
    Check { id: String, label: String, checked: bool, enabled: bool },
    Separator,
    Submenu(Menu),
    /// The platform's own, which it does itself.
    Standard(Standard),
}

/// The platform's standard items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standard {
    About,
    Services,
    Hide,
    HideOthers,
    ShowAll,
    Quit,
    Minimize,
    Zoom,
    Fullscreen,
    BringAllToFront,
}

impl MenuItem {
    /// An item the app acts on, enabled.
    pub fn action(id: impl Into<String>, label: impl Into<String>, shortcut: Option<&str>) -> MenuItem {
        MenuItem::Action { id: id.into(), label: label.into(), shortcut: shortcut.map(str::to_owned), enabled: true }
    }
}

impl Menu {
    pub fn new(title: impl Into<String>, items: Vec<MenuItem>) -> Menu {
        Menu { title: title.into(), items }
    }

    /// Every id of an item the app acts on, in this menu and its submenus.
    pub fn ids(&self) -> Vec<&str> {
        self.items
            .iter()
            .flat_map(|item| match item {
                MenuItem::Action { id, .. } | MenuItem::Check { id, .. } => vec![id.as_str()],
                MenuItem::Submenu(menu) => menu.ids(),
                MenuItem::Separator | MenuItem::Standard(_) => Vec::new(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menus_ids_are_its_items_and_its_submenus_items() {
        let menu = Menu::new(
            "View",
            vec![
                MenuItem::action("view.mixer", "Mixer", Some("X")),
                MenuItem::Separator,
                MenuItem::Submenu(Menu::new("Zoom", vec![MenuItem::action("view.zoom_in", "Zoom In", None)])),
                MenuItem::Standard(Standard::Fullscreen),
            ],
        );
        assert_eq!(menu.ids(), ["view.mixer", "view.zoom_in"]);
    }
}
