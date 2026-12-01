//! What a view may know about its window: its size in points and its
//! scale, as one value the platform sends whenever either changes.

/// Physical pixels per logical point. Always finite and at least
/// [`Scale::MIN`], so dividing by it is safe.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Scale(f64);

impl Scale {
    /// The smallest scale a window is taken to have.
    pub const MIN: f64 = 0.1;
    /// One pixel to a point.
    pub const ONE: Self = Self(1.0);

    /// `factor` as a scale: raised to [`Scale::MIN`] when it is below it
    /// (a platform reporting zero before a window is on a screen), and
    /// one when it is not a number.
    #[must_use]
    pub fn new(factor: f64) -> Self {
        if factor.is_finite() {
            Self(factor.max(Self::MIN))
        } else {
            Self::ONE
        }
    }

    /// Pixels per point.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl Default for Scale {
    fn default() -> Self {
        Self::ONE
    }
}

/// A window's content size and scale.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WindowMetrics {
    /// The content's width, logical points.
    pub width: f64,
    /// The content's height, logical points.
    pub height: f64,
    /// Physical pixels per logical point.
    pub scale: Scale,
}

impl WindowMetrics {
    /// A window `width` by `height` points at `scale`.
    #[must_use]
    pub const fn new(width: f64, height: f64, scale: Scale) -> Self {
        Self {
            width,
            height,
            scale,
        }
    }

    /// From what a platform reports: a surface in physical pixels and
    /// its scale factor.
    #[must_use]
    pub fn from_physical(width_px: u32, height_px: u32, scale_factor: f64) -> Self {
        let scale = Scale::new(scale_factor);
        Self {
            width: f64::from(width_px) / scale.get(),
            height: f64::from(height_px) / scale.get(),
            scale,
        }
    }

    /// The size in points, `(width, height)`.
    #[must_use]
    pub const fn size(self) -> (f64, f64) {
        (self.width, self.height)
    }

    /// The size in physical pixels, `(width, height)`, rounded: what to
    /// rasterise at.
    #[must_use]
    pub fn physical(self) -> (u32, u32) {
        (
            to_pixels(self.width * self.scale.get()),
            to_pixels(self.height * self.scale.get()),
        )
    }
}

/// A length in pixels as a whole number: nothing below zero, nothing a
/// `u32` cannot hold.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions
)]
fn to_pixels(v: f64) -> u32 {
    if v.is_finite() {
        v.round().clamp(0.0, f64::from(u32::MAX)) as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_in_pixels_becomes_points_at_its_scale() {
        let m = WindowMetrics::from_physical(2000, 1200, 2.0);
        assert_eq!(m.size(), (1000.0, 600.0));
        assert_eq!(m.scale, Scale::new(2.0));
        assert_eq!(m.physical(), (2000, 1200));
    }

    #[test]
    fn a_fractional_scale_round_trips_to_the_same_pixels() {
        let m = WindowMetrics::from_physical(1920, 1080, 1.25);
        assert_eq!(m.size(), (1536.0, 864.0));
        assert_eq!(m.physical(), (1920, 1080));
    }

    #[test]
    fn a_zero_scale_is_clamped_not_divided_by() {
        let m = WindowMetrics::from_physical(800, 600, 0.0);
        assert_eq!(m.scale.get(), Scale::MIN);
        assert!(m.width.is_finite() && m.height.is_finite());
    }

    #[test]
    fn a_scale_that_is_not_a_number_is_one() {
        assert_eq!(Scale::new(f64::NAN), Scale::ONE);
        assert_eq!(Scale::new(f64::INFINITY), Scale::ONE);
        assert_eq!(Scale::new(-3.0).get(), Scale::MIN);
    }

    #[test]
    fn the_same_pixels_at_a_new_scale_are_a_different_size_in_points() {
        // A window dragged to a monitor of another scale, before the
        // platform resizes its surface: the points change, so a view
        // must be told even though no resize came.
        let before = WindowMetrics::from_physical(2000, 1200, 2.0);
        let after = WindowMetrics::from_physical(2000, 1200, 1.0);
        assert_ne!(before, after);
        assert_eq!(after.size(), (2000.0, 1200.0));
    }

    #[test]
    fn metrics_that_are_not_numbers_rasterise_to_nothing() {
        let m = WindowMetrics::new(f64::NAN, -5.0, Scale::ONE);
        assert_eq!(m.physical(), (0, 0));
    }
}
