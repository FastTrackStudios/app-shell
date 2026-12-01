//! Click counting for a view: [`use_clicks`] gives a counter that says,
//! for each press, whether it is a single, double or triple click, by
//! this thread's [clock](super::motion::clock) rather than the wall
//! clock.
//!
//! A view calls it from `onpointerdown` and acts on the count, and does
//! not listen for `ondoubleclick`: Blitz times that event itself with
//! `Instant::now()`, so a scripted run can neither make a double click on
//! purpose nor avoid one between two quick steps.

use std::cell::Cell;
use std::rc::Rc;

use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

use super::motion;
use crate::clicks::{Button, ClickRule, Clicks, Point};

/// A component's run of clicks. Clones share the one run.
#[derive(Clone)]
pub struct ClickCounter {
    clicks: Rc<Cell<Clicks>>,
    rule: ClickRule,
}

impl ClickCounter {
    /// A counter with no presses yet.
    #[must_use]
    pub fn new(rule: ClickRule) -> Self {
        Self {
            clicks: Rc::new(Cell::new(Clicks::new())),
            rule,
        }
    }

    /// Records a press at `at` (any one coordinate space, points) and
    /// says which click it is: 1, 2, 3, then 1 again.
    pub fn press(&self, at: Point, button: Button) -> u8 {
        let now = motion::clock().now();
        let mut clicks = self.clicks.get();
        let count = clicks.press(at, button, now, self.rule);
        self.clicks.set(clicks);
        count
    }

    /// Records a `pointerdown` and says which click it is.
    pub fn press_event(&self, event: &PointerEvent) -> u8 {
        let p = event.client_coordinates();
        #[allow(clippy::cast_possible_truncation)]
        let at = Point::new(p.x as f32, p.y as f32);
        self.press(at, button_of(event.trigger_button()))
    }

    /// Forgets the run: the next press is a single click. Call it when
    /// a press turned into a drag.
    pub fn reset(&self) {
        self.clicks.set(Clicks::new());
    }
}

fn button_of(button: Option<MouseButton>) -> Button {
    match button {
        None | Some(MouseButton::Primary) => Button::Primary,
        Some(MouseButton::Secondary) => Button::Secondary,
        Some(MouseButton::Auxiliary) => Button::Middle,
        Some(MouseButton::Fourth) => Button::Other(3),
        Some(MouseButton::Fifth) => Button::Other(4),
        Some(MouseButton::Unknown) => Button::Other(u16::MAX),
    }
}

/// This component's click counter, by the default rule (500 ms, 4
/// points, up to a triple click).
///
/// ```ignore
/// let clicks = use_clicks();
/// rsx! {
///     div {
///         onpointerdown: move |event| {
///             if clicks.press_event(&event) == 2 {
///                 rename.call(());
///             }
///         },
///     }
/// }
/// ```
#[must_use]
pub fn use_clicks() -> ClickCounter {
    use_hook(|| ClickCounter::new(ClickRule::DEFAULT))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::SteppedClock;

    /// Runs `test` with a stepped clock as this thread's clock, and puts
    /// the thread's own back after.
    fn stepped(test: impl FnOnce(&SteppedClock)) {
        let clock = SteppedClock::new();
        let before = motion::set_clock(Rc::new(clock.clone()));
        test(&clock);
        motion::set_clock(before.unwrap_or_else(|| Rc::new(crate::SystemClock::new())));
    }

    const SPOT: Point = Point::new(12.0, 12.0);

    #[test]
    fn a_counter_counts_by_the_threads_clock() {
        stepped(|clock| {
            let clicks = ClickCounter::new(ClickRule::DEFAULT);
            assert_eq!(clicks.press(SPOT, Button::Primary), 1);
            clock.advance(Duration::from_millis(100));
            assert_eq!(clicks.press(SPOT, Button::Primary), 2);
        });
    }

    #[test]
    fn two_scripted_steps_a_second_apart_are_not_a_double_click() {
        // The fault Studio's showcase nudged presses 3 px to avoid: with
        // the wall clock, two steps of a script run microseconds apart.
        stepped(|clock| {
            let clicks = ClickCounter::new(ClickRule::DEFAULT);
            assert_eq!(clicks.press(SPOT, Button::Primary), 1);
            clock.advance(Duration::from_secs(1));
            assert_eq!(clicks.press(SPOT, Button::Primary), 1);
        });
    }

    #[test]
    fn clones_share_the_run() {
        stepped(|_| {
            let clicks = ClickCounter::new(ClickRule::DEFAULT);
            let other = clicks.clone();
            clicks.press(SPOT, Button::Primary);
            assert_eq!(other.press(SPOT, Button::Primary), 2);
            other.reset();
            assert_eq!(clicks.press(SPOT, Button::Primary), 1);
        });
    }

    #[test]
    fn buttons_map_from_the_events() {
        assert_eq!(button_of(None), Button::Primary);
        assert_eq!(button_of(Some(MouseButton::Secondary)), Button::Secondary);
        assert_eq!(button_of(Some(MouseButton::Auxiliary)), Button::Middle);
    }
}
