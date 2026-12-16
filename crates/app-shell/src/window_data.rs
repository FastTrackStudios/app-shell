//! What an app hands a window it opens, kept here by the window's id: a
//! pop-out's root takes no props, so it reads what it shows from here.
//!
//! Kept in app-shell, not in the app: under `dx serve --hot-patch`, the
//! app's patched code has its own copy of the app's statics and
//! thread-locals, while app-shell's are shared by old and patched code
//! alike. A pop-out reading its data here still finds it after a patch.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use crate::model::WindowId;

thread_local! {
    static DATA: RefCell<Vec<(WindowId, Rc<dyn Any>)>> = const { RefCell::new(Vec::new()) };
}

/// Hand `data` to window `id`, in place of what it had.
pub fn hand(id: &WindowId, data: Rc<dyn Any>) {
    DATA.with(|all| {
        let mut all = all.borrow_mut();
        all.retain(|(each, _)| each != id);
        all.push((id.clone(), data));
    });
}

/// What window `id` was handed, as a `T`.
pub fn of<T: 'static>(id: &WindowId) -> Option<Rc<T>> {
    DATA.with(|all| all.borrow().iter().find(|(each, _)| each == id).and_then(|(_, data)| Rc::clone(data).downcast::<T>().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_reads_what_it_was_handed_last() {
        let id = WindowId::new("settings");
        assert!(of::<u32>(&id).is_none());
        hand(&id, Rc::new(1u32));
        hand(&id, Rc::new(2u32));
        assert_eq!(of::<u32>(&id).as_deref(), Some(&2));
        assert!(of::<String>(&id).is_none(), "as another type: none");
    }
}
