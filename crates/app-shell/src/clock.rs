//! Time as the shell sees it: a [`Clock`] the caller supplies.
//!
//! Nothing that decides behaviour (a double click, an animation's
//! progress) reads the wall clock itself; it is handed the time, so a
//! headless run stepped by a [`SteppedClock`] behaves exactly as a
//! desktop does, with no real time passing.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use web_time::Instant;

/// Monotonic time. The origin is arbitrary: only differences mean
/// anything.
pub trait Clock {
    /// The time since this clock's origin.
    fn now(&self) -> Duration;
}

impl<C: Clock + ?Sized> Clock for Rc<C> {
    fn now(&self) -> Duration {
        (**self).now()
    }
}

impl<C: Clock + ?Sized> Clock for &C {
    fn now(&self) -> Duration {
        (**self).now()
    }
}

/// The real clock: the time since it was made.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock starting now. This is the one place the shell reads the
    /// system's time.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A clock that moves only when told: a test's, or a scripted run's.
/// Clones share the one time.
#[derive(Debug, Clone, Default)]
pub struct SteppedClock(Rc<Cell<Duration>>);

impl SteppedClock {
    /// A clock at zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves the time on by `by`.
    pub fn advance(&self, by: Duration) {
        self.0.set(self.0.get().saturating_add(by));
    }

    /// Puts the time at `to`. A clock is monotonic, so a `to` before the
    /// present leaves it where it is.
    pub fn set(&self, to: Duration) {
        self.0.set(self.0.get().max(to));
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> Duration {
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stepped_clock_moves_only_when_told() {
        let clock = SteppedClock::new();
        assert_eq!(clock.now(), Duration::ZERO);
        clock.advance(Duration::from_millis(16));
        clock.advance(Duration::from_millis(16));
        assert_eq!(clock.now(), Duration::from_millis(32));
    }

    #[test]
    fn clones_of_a_stepped_clock_share_one_time() {
        let clock = SteppedClock::new();
        let seen_by_the_shell: Rc<dyn Clock> = Rc::new(clock.clone());
        clock.advance(Duration::from_secs(3600));
        assert_eq!(seen_by_the_shell.now(), Duration::from_secs(3600));
    }

    #[test]
    fn a_stepped_clock_never_goes_back() {
        let clock = SteppedClock::new();
        clock.set(Duration::from_secs(5));
        clock.set(Duration::from_secs(2));
        assert_eq!(clock.now(), Duration::from_secs(5));
    }

    #[test]
    fn the_system_clock_does_not_go_back() {
        let clock = SystemClock::new();
        let a = clock.now();
        assert!(clock.now() >= a);
    }
}
