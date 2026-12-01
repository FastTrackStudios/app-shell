//! Click counting as a value: which press is a single, a double or a
//! triple click, decided from the press's place, its button and a time
//! the caller hands in.
//!
//! Blitz counts double clicks itself, against the wall clock
//! (`Instant::now()` in its pointer handling), so a scripted run cannot
//! make one on purpose or avoid one by accident. [`Clicks`] reads no
//! clock: the caller passes [`Clock::now`](crate::Clock::now).

use std::time::Duration;

/// A place in a window, points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// The straight-line distance to `other`, points.
    #[must_use]
    pub fn distance(self, other: Self) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// A pointer's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Button {
    /// The left button, a finger, a pen's tip.
    #[default]
    Primary,
    /// The right button.
    Secondary,
    /// The wheel's button.
    Middle,
    /// Any other, by the platform's number.
    Other(u16),
}

/// When a press continues the run of clicks before it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickRule {
    /// The longest gap between two presses of one run.
    pub within: Duration,
    /// How far (points) a press may be from the one before it.
    pub slop: f32,
    /// The longest run: the press after it starts again at one.
    pub max: u8,
}

impl ClickRule {
    /// 500 ms, 4 points, up to a triple click.
    pub const DEFAULT: Self = Self {
        within: Duration::from_millis(500),
        slop: 4.0,
        max: 3,
    };
}

impl Default for ClickRule {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The run of presses so far.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Clicks {
    last: Option<Press>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    at: Point,
    button: Button,
    time: Duration,
    count: u8,
}

impl Clicks {
    /// No presses yet.
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Records a press and says which click of its run it is: 1 for a
    /// single, 2 for a double, up to `rule.max`, then 1 again.
    ///
    /// A press continues the run when it is the same button, no later
    /// than `rule.within` after the press before it, and within
    /// `rule.slop` points of it. `now` is the caller's clock; a `now`
    /// before the last press (a clock that was replaced) starts a new
    /// run.
    pub fn press(&mut self, at: Point, button: Button, now: Duration, rule: ClickRule) -> u8 {
        let continues = self.last.is_some_and(|last| {
            last.button == button
                && last.count < rule.max
                && now
                    .checked_sub(last.time)
                    .is_some_and(|gap| gap <= rule.within)
                && last.at.distance(at) <= rule.slop
        });
        let count = match self.last {
            Some(last) if continues => last.count + 1,
            _ => 1,
        };
        self.last = Some(Press {
            at,
            button,
            time: now,
            count,
        });
        count
    }

    /// Forgets the run: the next press is a single click. For a press
    /// that turned into a drag, or a pointer the system cancelled.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, SteppedClock};

    const SPOT: Point = Point::new(100.0, 40.0);
    const RULE: ClickRule = ClickRule::DEFAULT;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn two_presses_inside_the_window_are_a_double_click() {
        let clock = SteppedClock::new();
        let mut clicks = Clicks::new();
        assert_eq!(clicks.press(SPOT, Button::Primary, clock.now(), RULE), 1);
        clock.advance(ms(499));
        assert_eq!(clicks.press(SPOT, Button::Primary, clock.now(), RULE), 2);
    }

    #[test]
    fn two_presses_past_the_window_are_two_single_clicks() {
        let clock = SteppedClock::new();
        let mut clicks = Clicks::new();
        assert_eq!(clicks.press(SPOT, Button::Primary, clock.now(), RULE), 1);
        clock.advance(ms(501));
        assert_eq!(clicks.press(SPOT, Button::Primary, clock.now(), RULE), 1);
    }

    #[test]
    fn an_hour_between_presses_is_a_single_click_with_no_time_passing() {
        let clock = SteppedClock::new();
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, clock.now(), RULE);
        clock.advance(Duration::from_secs(3600));
        assert_eq!(clicks.press(SPOT, Button::Primary, clock.now(), RULE), 1);
    }

    #[test]
    fn two_presses_at_one_moment_are_a_double_click() {
        // What a script that wants a double click sends.
        let mut clicks = Clicks::new();
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(10), RULE), 1);
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(10), RULE), 2);
    }

    #[test]
    fn a_run_counts_to_three_then_starts_again() {
        let mut clicks = Clicks::new();
        let counts: Vec<u8> = (0..5)
            .map(|i| clicks.press(SPOT, Button::Primary, ms(i * 100), RULE))
            .collect();
        assert_eq!(counts, [1, 2, 3, 1, 2]);
    }

    #[test]
    fn the_window_is_measured_from_the_press_before_not_the_first() {
        let mut clicks = Clicks::new();
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(0), RULE), 1);
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(400), RULE), 2);
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(800), RULE), 3);
    }

    #[test]
    fn a_press_somewhere_else_is_a_single_click() {
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(0), RULE);
        let away = Point::new(SPOT.x + 5.0, SPOT.y);
        assert_eq!(clicks.press(away, Button::Primary, ms(100), RULE), 1);
    }

    #[test]
    fn a_press_within_the_slop_continues_the_run() {
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(0), RULE);
        let near = Point::new(SPOT.x + 3.0, SPOT.y);
        assert_eq!(clicks.press(near, Button::Primary, ms(100), RULE), 2);
    }

    #[test]
    fn another_button_is_a_single_click() {
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(0), RULE);
        assert_eq!(clicks.press(SPOT, Button::Secondary, ms(100), RULE), 1);
    }

    #[test]
    fn a_clock_that_went_back_starts_a_new_run() {
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(1000), RULE);
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(900), RULE), 1);
    }

    #[test]
    fn a_reset_run_starts_again() {
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(0), RULE);
        clicks.reset();
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(100), RULE), 1);
    }

    #[test]
    fn a_rule_of_one_never_makes_a_double_click() {
        let rule = ClickRule { max: 1, ..RULE };
        let mut clicks = Clicks::new();
        clicks.press(SPOT, Button::Primary, ms(0), rule);
        assert_eq!(clicks.press(SPOT, Button::Primary, ms(1), rule), 1);
    }
}
