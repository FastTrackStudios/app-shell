//! A closed window off the screen on Wayland, its surface kept.
//!
//! winit has no hiding a window there, and minimising is the desktop's to
//! do or not: niri doesn't, so a closed window stayed, dead. A surface with
//! no buffer is one the desktop no longer shows, or lists.

use std::time::Duration;

use dioxus_native::winit::raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use dioxus_native::winit::window::{Window, WindowId};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy};

/// How long after a window's document stopped drawing its last frame is
/// surely shown. One the driver still had to show after the surface left
/// the screen would be a protocol error, and end the app.
pub(crate) const LAST_FRAME: Duration = Duration::from_millis(150);

/// Told the loop [`LAST_FRAME`] after a window closed: [`unmap`] it.
pub(crate) struct LastFrameShown(pub(crate) WindowId);

/// Take `window` off the screen; nothing on X11. The window must draw no
/// more, and be kept: its surface is still the driver's.
pub(crate) fn unmap(window: &dyn Window) {
    let surface = window.rwh_06_window_handle().window_handle();
    let display = window.rwh_06_display_handle().display_handle();
    let (Ok(surface), Ok(display)) = (surface, display) else {
        return;
    };
    let (RawWindowHandle::Wayland(surface), RawDisplayHandle::Wayland(display)) =
        (surface.as_raw(), display.as_raw())
    else {
        return;
    };
    // SAFETY: the display is winit's, open for as long as `display` is
    // borrowed; a foreign one is left open when this backend is dropped.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    // SAFETY: a Wayland window handle's surface is a live `wl_surface` of
    // that display for as long as `surface` is borrowed.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) };
    let Ok(surface) = id.and_then(|id| WlSurface::from_id(&connection, id)) else {
        tracing::warn!("a closed window stays on the screen: its surface isn't one");
        return;
    };
    surface.attach(None, 0, 0);
    surface.commit();
    if let Err(why) = connection.flush() {
        tracing::warn!(%why, "a closed window may stay on the screen");
    }
}
