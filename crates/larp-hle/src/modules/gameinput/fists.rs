//! LarpCity VR: the two triggers of empty hands. Together they are fists and not the title's.
use std::time::{Duration, Instant};

/// Time for the other trigger to follow the first.
const WAIT: Duration = Duration::from_millis(220);
/// A shorter squeeze of one alone reaches the title this long, once it is let go.
const TAP: Duration = Duration::from_millis(90);

pub(super) struct FistGate {
    since: [Option<Instant>; 2],
    tap: [Option<Instant>; 2],
    both: bool,
}

impl FistGate {
    pub(super) const fn new() -> Self {
        Self { since: [None; 2], tap: [None; 2], both: false }
    }

    /// What the title sees of the left and right trigger.
    pub(super) fn pass(&mut self, triggers: [f32; 2], now: Instant) -> [f32; 2] {
        let held = triggers.map(|t| t >= 0.15);
        // Fists last until both are let go.
        self.both = if self.both { held[0] || held[1] } else { held[0] && held[1] };
        if self.both {
            self.since = [None; 2];
            self.tap = [None; 2];
            return [0.0; 2];
        }
        std::array::from_fn(|i| {
            if held[i] {
                let since = *self.since[i].get_or_insert(now);
                return if now.saturating_duration_since(since) >= WAIT { triggers[i] } else { 0.0 };
            }
            if self.since[i].take().is_some_and(|s| now.saturating_duration_since(s) < WAIT) {
                self.tap[i] = Some(now);
            }
            self.tap[i] = self.tap[i].filter(|t| now.saturating_duration_since(*t) < TAP);
            if self.tap[i].is_some() { 1.0 } else { 0.0 }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_make_fists_and_one_alone_passes() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut g = FistGate::new();
        // The second follows: neither is ever seen, also while one is let go before the other.
        assert_eq!(g.pass([1.0, 0.0], at(0)), [0.0; 2]);
        assert_eq!(g.pass([1.0, 1.0], at(150)), [0.0; 2]);
        assert_eq!(g.pass([1.0, 0.0], at(2000)), [0.0; 2]);
        assert_eq!(g.pass([0.0, 0.0], at(2100)), [0.0; 2]);
        // One held.
        assert_eq!(g.pass([0.8, 0.0], at(3000)), [0.0; 2]);
        assert_eq!(g.pass([0.8, 0.0], at(3230)), [0.8, 0.0]);
        assert_eq!(g.pass([0.0, 0.0], at(3300)), [0.0; 2]);
        // One tapped.
        assert_eq!(g.pass([0.0, 0.9], at(4000)), [0.0; 2]);
        assert_eq!(g.pass([0.0, 0.0], at(4080)), [0.0, 1.0]);
        assert_eq!(g.pass([0.0, 0.0], at(4200)), [0.0; 2]);
    }
}
