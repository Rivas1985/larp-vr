//! Real-frame cap for stereo OFA. Headset ticks guide the coarse
//! wait. Only the monotonic refresh grid determines the release deadline.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::vr;

const GUARD: Duration = Duration::from_millis(2);
const RECOVERY: Duration = Duration::from_micros(200);

#[derive(Clone, Copy)]
struct Beat {
    grid: Instant,
    released: Instant,
    period: Duration,
}

impl Beat {
    fn finish(grid: Instant, released: Instant, period: Duration) -> Self {
        // Rebase after a stall. Only routine wakeup jitter can be recovered.
        let grid = if released.saturating_duration_since(grid) > GUARD { released } else { grid };
        Self { grid, released, period }
    }

    fn next(self, period: Duration) -> (Instant, Instant) {
        // Switching multiplier or refresh starts a new grid. Ignore nanosecond
        // variations in the runtime's display period.
        let base = if self.period.abs_diff(period) > RECOVERY { self.released } else { self.grid };
        let grid = base + period;
        // Never get ahead of the ideal grid. If the last sleep overshot,
        // recover at most 0.2 ms of that debt in any one interval.
        let due = grid.max(self.released + period.saturating_sub(RECOVERY));
        (grid, due)
    }
}

/// Wake on the penultimate tick at the latest. A stalled or drifting worker
/// cannot move the deadline or make us wait for an extra refresh.
fn coarse_wait(due: Instant, now: Instant, tick: Instant, refresh: Duration) -> Option<(u64, Duration)> {
    let budget = due.saturating_duration_since(now).saturating_sub(GUARD);
    if budget.is_zero() || refresh.is_zero() || now.saturating_duration_since(tick) > refresh + refresh / 2 {
        return None;
    }
    let distance = due.saturating_duration_since(tick) + refresh / 2;
    let ticks = u64::try_from(distance.as_nanos() / refresh.as_nanos()).ok()?;
    (ticks > 1).then(|| (ticks - 1, budget))
}

// Track physical passes, independent of the displayed eye swap. Only a
// complete R(n-1) -> L(n) -> R(n) sequence can consume a pair deadline.
#[derive(Default)]
struct Schedule {
    last: Option<Beat>,
    right: Option<u64>,
    pending: Option<(u64, Beat)>,
}

impl Schedule {
    fn next(&mut self, period: Duration, rate: u32, key: Option<(u64, u32)>)
        -> Option<(Instant, Instant)>
    {
        let right = self.right.take();
        let pending = self.pending.take();
        let last = self.last?;
        let (grid, due) = last.next(period);
        if matches!(rate, 3 | 4) && last.period.abs_diff(period) <= RECOVERY {
            match key {
                Some((id, 0)) if right.and_then(|n| n.checked_add(1)) == Some(id) => {
                    self.pending = Some((id, last));
                }
                Some((id, 1)) => {
                    if let Some((expected, anchor)) = pending
                        && expected == id && anchor.period.abs_diff(period) <= RECOVERY
                    {
                        // Each pair gets two eye budgets. Spend the first eye's
                        // overrun only inside this pair, never across a stall.
                        // Leave at least one physical refresh between presents.
                        let refresh = if rate == 3 { period - period / 3 } else { period / 2 };
                        let pair_grid = anchor.grid + period * 2;
                        let pair_due = pair_grid
                            .max(anchor.released + period * 2 - RECOVERY)
                            .max(last.released + refresh);
                        return Some((pair_grid, pair_due));
                    }
                }
                _ => {}
            }
        }
        Some((grid, due))
    }

    fn finish(&mut self, key: Option<(u64, u32)>, beat: Beat) {
        self.right = key.and_then(|(id, eye)| (eye == 1).then_some(id));
        self.last = Some(beat);
    }
}

/// Time the real present thread was held back by the cap (ns), and frames
/// paced. With the frame interval it gives what a real frame costs.
static HELD_NS: AtomicU64 = AtomicU64::new(0);
static PACED: AtomicU64 = AtomicU64::new(0);

/// The two counters since the start: a reader keeps the pair it saw last.
pub(crate) fn held_totals() -> (u64, u64) {
    (HELD_NS.load(Relaxed), PACED.load(Relaxed))
}

/// Mean wait of a frame in the cap between two readings, in ms.
pub(crate) fn spare_ms(from: (u64, u64), to: (u64, u64)) -> Option<f64> {
    let frames = to.1.saturating_sub(from.1);
    (frames != 0).then(|| to.0.saturating_sub(from.0) as f64 / frames as f64 / 1e6)
}

pub(super) fn pace(period: Duration, divisor: Option<u64>) {
    let entered = Instant::now();
    hold(period, divisor);
    HELD_NS.fetch_add(entered.elapsed().as_nanos() as u64, Relaxed);
    PACED.fetch_add(1, Relaxed);
}

fn hold(period: Duration, divisor: Option<u64>) {
    // Only the real present thread uses this lock. The OpenXR worker never
    // takes it, and the caller has released PRESENTING before entering.
    static LAST: Mutex<Schedule> = Mutex::new(Schedule { last: None, right: None, pending: None });
    let rate = if vr::native_stereo() { vr::native_rate() } else { 0 };
    let key = if matches!(rate, 3 | 4) { vr::dual::present_key() } else { None };
    let mut last = super::held(&LAST);
    if let Some((grid, due)) = last.next(period, rate, key) {
        if Instant::now() < due {
            if let Some(div) = divisor.filter(|d| (2..=4).contains(d))
                && let Some((seq, tick, _)) = vr::last_headset_frame()
                && let Some((frames, budget)) = coarse_wait(due, Instant::now(), tick, period / div as u32)
            {
                vr::wait_headset_frames(seq, frames, budget);
            }
            let remaining = due.saturating_duration_since(Instant::now());
            if remaining > GUARD { std::thread::sleep(remaining - GUARD); }
            while Instant::now() < due { std::hint::spin_loop(); }
            let released = Instant::now();
            last.finish(key, Beat::finish(grid, released, period));
            return;
        }
    }
    // A real frame already arrived late. Do not repay slow game rendering.
    let now = Instant::now();
    last.finish(key, Beat::finish(now, now, period));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_three_and_four_recover_only_the_late_first_pass() {
        for (hz, rate) in [72, 75, 80, 90, 120].into_iter().flat_map(|hz| [(hz, 3), (hz, 4)]) {
            let period = Duration::from_nanos(1_000_000_000 / hz) * rate / 2;
            let start = Instant::now();
            let mut s = Schedule::default();
            s.finish(Some((0, 1)), Beat::finish(start, start, period));
            for id in 1..=240u64 {
                let left = Some((id, 0));
                let right = Some((id, 1));
                let (_, due) = s.next(period, rate, left).unwrap();
                let slip = Duration::from_micros(2550);
                let actual = due + slip;
                s.finish(left, Beat::finish(actual, actual, period));
                let (grid, due) = s.next(period, rate, right).unwrap();
                assert_eq!(due, start + period * (2 * id as u32));
                assert_eq!(actual + period - due, slip);
                s.finish(right, Beat::finish(grid, due, period));
            }
        }
    }

    #[test]
    fn native_pair_cap_is_bounded_and_drops_stale_anchors() {
        let start = Instant::now();
        let p = Duration::from_millis(22);
        let prepare = |first, slip| {
            let mut s = Schedule::default();
            s.finish(Some((7, 1)), Beat::finish(start, start, p));
            let (_, due) = s.next(p, 4, first).unwrap();
            let at = due + slip;
            s.finish(first, Beat::finish(at, at, p));
            s
        };
        let late = Duration::from_millis(3);
        for (first, second) in [(None, None), (Some((8, 0)), None), (None, Some((8, 1))),
                                (Some((9, 0)), Some((9, 1))), (Some((8, 0)), Some((9, 1))),
                                (Some((8, 0)), Some((8, 0)))] {
            let mut s = prepare(first, late);
            assert_eq!(s.next(p, 4, second).unwrap().1, start + p * 2 + late);
        }
        let mut s = prepare(Some((8, 0)), late);
        assert_eq!(s.next(p * 2, 4, Some((8, 1))).unwrap().1, start + p * 3 + late);
        let mut s = prepare(Some((8, 0)), p * 4);
        let mut three = prepare(Some((8, 0)), p * 4);
        let gap = three.next(p, 3, Some((8, 1))).unwrap().1 - (start + p * 5);
        assert!(gap >= p * 2 / 3 && gap <= p * 2 / 3 + Duration::from_nanos(1));
        let mut two = prepare(Some((8, 0)), late);
        assert_eq!(two.next(p, 2, Some((8, 1))).unwrap().1, start + p * 2 + late);
        let (g, due) = s.next(p, 4, Some((8, 1))).unwrap();
        assert_eq!(due, start + p * 5 + p / 2);
        s.finish(Some((8, 1)), Beat::finish(g, due, p));
        assert_eq!(s.next(p, 4, Some((9, 0))).unwrap().1, due + p);
    }

    #[test]
    fn optical_presents_never_outrun_the_display_divisor() {
        for hz in [72, 80, 90, 120] {
            let refresh = Duration::from_nanos(1_000_000_000 / hz);
            for divisor in [1, 2, 3, 4] {
                let period = refresh * divisor;
                let start = Instant::now();
                let mut last = Beat::finish(start, start, period);
                for i in 1..=240 {
                    let (grid, due) = last.next(period);
                    // Delayed xrWaitFrame must never accumulate into the next beat.
                    let tick = last.released + refresh + Duration::from_micros(900);
                    if let Some((frames, budget)) = coarse_wait(due, tick, tick, refresh) {
                        assert!(frames < u64::from(divisor));
                        assert!(tick + budget + GUARD <= due);
                    }
                    assert_eq!(due, start + period * i);
                    last = Beat::finish(grid, due, period);
                }
            }
        }
    }

    #[test]
    fn one_ms_sleep_overrun_every_ten_frames_does_not_accumulate() {
        for divisor in [1, 2, 3, 4] {
            let period = Duration::from_nanos(11_111_111) * divisor;
            let start = Instant::now();
            let mut last = Beat::finish(start, start, period);
            for i in 1..=1005 {
                let (grid, due) = last.next(period);
                let slip = if i % 10 == 0 { Duration::from_millis(1) } else { Duration::ZERO };
                let release = due + slip;
                assert_eq!(grid, start + period * i);
                assert!(release >= grid && release - grid <= Duration::from_millis(1));
                assert!(release - last.released >= period - RECOVERY);
                if i % 10 == 5 { assert_eq!(release, grid); }
                last = Beat::finish(grid, release, period);
            }
        }
    }

    #[test]
    fn stalls_and_multiplier_changes_rebase_without_a_burst() {
        let p = Duration::from_millis(10);
        let start = Instant::now();
        let due = start + p * 3;
        assert_eq!(coarse_wait(due, start, start, p), Some((2, p * 3 - GUARD)));
        assert_eq!(coarse_wait(due, start + p * 2, start, p), None);
        assert_eq!(coarse_wait(due, due - GUARD, due - GUARD, p), None);
        let late = Beat::finish(due, due + p * 2, p * 3);
        assert_eq!(late.next(p * 3).1, late.released + p * 3);
        let jitter = Beat::finish(due, due + Duration::from_millis(1), p * 3);
        assert_eq!(jitter.next(p * 2).1, jitter.released + p * 2);
    }
}
