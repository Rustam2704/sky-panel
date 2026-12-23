//! Whole notches out of a wheel's and a touchpad's movement: a touchpad sends a notch in many small pieces, and what is moved by whole
//! notches (a row, a month, a percent) has to add them up instead of dropping each or taking each for a whole one.

/// The part of a notch that is not used up yet, of one direction of one place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Notches(f64);

impl Notches {
    /// `steps` more of movement: the whole notches there are now, with the sign of the movement. A movement the other way starts anew.
    pub fn take(&mut self, steps: f64) -> i32 {
        if !steps.is_finite() {
            return 0;
        }
        if self.0 * steps < 0.0 {
            self.0 = 0.0;
        }
        self.0 += steps;
        // ten tenths are one
        let whole = (self.0 + self.0.signum() * 1e-6).trunc();
        self.0 -= whole;
        whole as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_add_up_to_notches_and_a_turn_starts_anew() {
        let mut n = Notches::default();
        assert_eq!((0..10).map(|_| n.take(0.1)).sum::<i32>(), 1);
        assert_eq!((0..25).map(|_| n.take(-0.1)).sum::<i32>(), -2);
        assert_eq!(n.take(0.9), 0, "the half notch down is not taken off the way up");
        assert_eq!(n.take(0.1), 1);
        assert_eq!((n.take(3.0), n.take(-2.0), n.take(f64::NAN), n.take(0.0)), (3, -2, 0, 0));
    }
}
