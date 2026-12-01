//! A clock for what a view animates itself: the time in seconds, a wait
//! of about one display frame, and whether motion is reduced.
//!
//! A view that eases a value (a pane sliding over another, a highlight
//! fading) loops: read [`now`], set the value for that time, await
//! [`next_frame`], until it is there. With [`reduced_motion`] on it sets
//! the end at once instead. Drive what Blitz draws cheaply: a
//! `transform`, an `opacity`, a clipped box's `width`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use crate::clock::{Clock, SystemClock};

/// About one display frame at 60 Hz.
pub const FRAME: Duration = Duration::from_micros(16_667);

thread_local! {
    static CLOCK: RefCell<Option<Rc<dyn Clock>>> = const { RefCell::new(None) };
}

/// This thread's clock: the one [`set_clock`] put there, else a
/// [`SystemClock`] started the first time anything asks. Everything in
/// the shell that needs the time ([`now`], the click counter of
/// [`use_clicks`](super::use_clicks)) reads this one.
#[must_use]
pub fn clock() -> Rc<dyn Clock> {
    CLOCK.with(|slot| {
        // Clone out before the borrow ends: a clock's `now` is the
        // caller's code and must not run under this borrow.
        let held = slot.borrow().clone();
        held.unwrap_or_else(|| {
            let system: Rc<dyn Clock> = Rc::new(SystemClock::new());
            *slot.borrow_mut() = Some(Rc::clone(&system));
            system
        })
    })
}

/// Makes `clock` this thread's clock and returns the one it replaces
/// (`None`: the system's had not started). For a headless run or a test
/// that steps time itself with a
/// [`SteppedClock`](crate::SteppedClock); an app on a display never
/// calls it.
pub fn set_clock(clock: Rc<dyn Clock>) -> Option<Rc<dyn Clock>> {
    CLOCK.with(|slot| slot.borrow_mut().replace(clock))
}

/// Seconds on this thread's [`clock`]: what to measure an animation's
/// progress against.
#[must_use]
pub fn now() -> f64 {
    clock().now().as_secs_f64()
}

/// Resolves after about one display frame ([`FRAME`]).
pub async fn next_frame() {
    futures_timer::Delay::new(FRAME).await;
}

/// 0: not set (motion plays); 1: reduced; 2: set to play.
static REDUCED: AtomicU8 = AtomicU8::new(0);

/// Whether animations should jump to their end: what
/// [`set_reduced_motion`] said, else off.
#[must_use]
pub fn reduced_motion() -> bool {
    REDUCED.load(Ordering::Relaxed) == 1
}

/// Reduces motion (`Some(true)`), lets it play (`Some(false)`), or goes
/// back to the default, playing (`None`). For the person's setting, and
/// for tests that want every animation at its end.
pub fn set_reduced_motion(reduced: Option<bool>) {
    let v = match reduced {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    REDUCED.store(v, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_does_not_go_back() {
        let a = now();
        assert!(now() >= a);
    }

    #[test]
    fn now_follows_a_stepped_clock_without_waiting() {
        let stepped = crate::SteppedClock::new();
        let before = set_clock(Rc::new(stepped.clone()));
        assert!(now().abs() < f64::EPSILON);
        stepped.advance(Duration::from_secs(90));
        assert!((now() - 90.0).abs() < 1e-9);
        // Back to what the thread had, so no other test sees this clock.
        match before {
            Some(before) => drop(set_clock(before)),
            None => CLOCK.with(|slot| *slot.borrow_mut() = None),
        }
    }

    #[test]
    fn reduced_motion_is_off_until_set() {
        set_reduced_motion(None);
        assert!(!reduced_motion());
        set_reduced_motion(Some(true));
        assert!(reduced_motion());
        set_reduced_motion(Some(false));
        assert!(!reduced_motion());
        set_reduced_motion(None);
    }
}
