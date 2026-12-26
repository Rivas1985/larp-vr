//! Optional VR controls. Only the title's settings thread changes scene detail.
use super::{vr_log, wrap_pi};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

macro_rules! option {
    ($slot:ident,$get:ident,$set:ident,$max:literal) => {
        option!($slot, $get, $set, $max, 0);
    };
    ($slot:ident,$get:ident,$set:ident,$max:literal,$first:literal) => {
        static $slot: AtomicU32 = AtomicU32::new($first);
        pub fn $get() -> u32 {
            $slot.load(Relaxed)
        }
        pub fn $set(n: u32) {
            $slot.store(n.min($max), Relaxed)
        }
    };
}
option!(ADAPTIVE_LOD, adaptive_lod, set_adaptive_lod, 2);
/// How far the crowd and the traffic may thin out to hold the frame rate:
/// 0 not at all, 1 to 70%, 2 to 50%, 3 to 30% of what is set.
option!(ADAPTIVE_CROWD, adaptive_crowd, set_adaptive_crowd, 3);
/// Virtual stock for two-handed weapons: 0 off, 1 low, 2 medium, 3 high.
option!(VIRTUAL_STOCK, virtual_stock, set_virtual_stock, 3);
/// How the left hand takes a weapon: 0 left trigger near it, 1 automatic when near.
option!(TWO_HAND_GRAB, two_hand_grab, set_two_hand_grab, 1);
// Weapon magazines, slides and finger poses by hand.
option!(MANUAL_RELOAD, manual_reload, set_manual_reload, 1, 1);
option!(WEAPON_FINGERS, weapon_fingers, set_weapon_fingers, 1, 1);
/// How a revolver is loaded: 0 round by round, 1 all rounds together.
option!(REVOLVER_RELOAD, revolver_reload, set_revolver_reload, 1, 1);
/// Pump shotguns: 0 the title pumps, 1 the left hand does after each shot.
option!(SHOTGUN_PUMP, shotgun_pump, set_shotgun_pump, 1, 1);
/// Whether the weapon in the hand takes the newest camera's place instead of the last arm pose's.
option!(WEAPON_SYNC, weapon_sync, set_weapon_sync, 1, 1);
/// How hard a shot throws the weapon in the hands: 0 not at all, 1 light, 2 medium, 3 strong.
option!(WEAPON_RECOIL, weapon_recoil, set_weapon_recoil, 3, 2);
/// The red dot where the weapon points, and shots that start at the muzzle along the barrel.
option!(AIM_DOT, aim_dot, set_aim_dot, 1, 1);
option!(BARREL_SHOTS, barrel_shots, set_barrel_shots, 1, 1);
/// The player's body around the hands: 0 the old arms, 1 new arms, 2 new arms and body.
option!(BODY_IK, body_ik, set_body_ik, 2, 2);
option!(PACING_TRACE, pacing_trace, set_pacing_trace, 1);
option!(HUD_FOLLOW, hud_follow, set_hud_follow, 2);
option!(AFW_NEAR, afw_near, set_afw_near, 5);
static AFW_NEAR_VEH: AtomicU32 = AtomicU32::new(1);
pub fn afw_near_veh() -> u32 {
    AFW_NEAR_VEH.load(Relaxed)
}
pub fn set_afw_near_veh(n: u32) {
    AFW_NEAR_VEH.store(n.min(1), Relaxed)
}
option!(HYBRID_FILL, hybrid_fill, set_hybrid_fill, 1);
/// Kestrel Hybrid: keep mirrors, reflections and highlights in place in the projected eye
/// (searched view-dependent shift). 0 Off (default), 1 On, 2 Debug (tints touched pixels).
/// Kestrel Hybrid + DLSS FG: give DLSS-G camera-reprojected motion vectors instead of
/// optical flow alone (which leaves halos on foliage against the sky). Experimental, Off.
/// Kestrel Hybrid edge stabilization: 0 off (default, no visible effect in testing), 1-3 low..high.
static HYBRID_SETTLE: AtomicU32 = AtomicU32::new(0);
pub fn hybrid_settle() -> u32 {
    HYBRID_SETTLE.load(Relaxed)
}
pub fn set_hybrid_settle(n: u32) {
    HYBRID_SETTLE.store(n.min(3), Relaxed)
}
/// Kestrel Hybrid debug view: 0 off, 1 no reconstruction (both eyes show the newest view,
/// flat), 2 colour the reconstruction paths.
static HYBRID_DEBUG: AtomicU32 = AtomicU32::new(0);
pub fn hybrid_debug() -> u32 {
    HYBRID_DEBUG.load(Relaxed)
}
pub fn set_hybrid_debug(n: u32) {
    HYBRID_DEBUG.store(n.min(2), Relaxed)
}
static HYBRID_REFLECT: AtomicU32 = AtomicU32::new(0);
pub fn hybrid_reflect() -> u32 {
    HYBRID_REFLECT.load(Relaxed)
}
pub fn set_hybrid_reflect(n: u32) {
    HYBRID_REFLECT.store(n.min(2), Relaxed)
}
option!(TRACKED_HANDS, tracked_hands, set_tracked_hands, 2);
/// `6DoF Motion Controls` = 1: larp-vr's own arm IK (first person).
pub fn larp_arms() -> bool {
    tracked_hands() == 1
}
/// `6DoF Motion Controls` = 2: an external body mod in `mods\` moves the arms; larp-vr's arm IK and
/// motion aim stay off and the camera mode is left alone. Saved as `skeletal_ik = 2` in
/// vr_settings.ini, which such a mod can read.
pub fn external_arms() -> bool {
    tracked_hands() == 2
}
static TIER: AtomicU32 = AtomicU32::new(0);
pub fn adaptive_tier() -> u32 {
    TIER.load(Relaxed).min(limit(adaptive_lod()))
}
fn limit(mode: u32) -> u32 {
    match mode {
        1 => 6,
        2 => 8,
        _ => 0,
    }
}

/// Percent of the set crowd and traffic density the title should use now.
static CROWD_PCT: AtomicU32 = AtomicU32::new(100);
pub fn adaptive_crowd_pct() -> u32 {
    if adaptive_crowd() == 0 { 100 } else { CROWD_PCT.load(Relaxed) }
}
fn crowd_floor(mode: u32) -> u32 {
    match mode {
        1 => 70,
        2 => 50,
        3 => 30,
        _ => 100,
    }
}

/// Mean wait in the cap (ms) that counts as real headroom. A held rate alone
/// does not: at the edge the wait is near zero, and with room to spare it is
/// ten and more. Without a reading the rate has to do.
const HEADROOM_MS: f64 = 5.0;

/// One reading of the paced frames: display time, native frames, the time
/// one may take (ns), and the cap's counters.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    now: i64,
    frames: u64,
    budget: u64,
    held: (u64, u64),
}
impl Reading {
    pub(super) fn take(now: i64, frames: u64, period: u64) -> Self {
        // Native Stereo presents each eye of a pair, so two frames a picture.
        // 1x has no cap to hold: half the refresh is what it has to sustain.
        let budget = if super::native_stereo() {
            native_budget(period, super::native_rate())
        } else {
            period * lock_divider()
        };
        Self { now, frames, budget, held: crate::dlssfg::optical_pacing::held_totals() }
    }
}
fn native_budget(period: u64, rate: u32) -> u64 {
    period * u64::from(rate.max(2)) / 2
}
/// Room to spare: the wait in the cap for one picture, or frames well past
/// the target where no cap holds them.
fn has_room(ratio: f64, spare: Option<f64>, presents: f64) -> bool {
    ratio >= 1.15 || spare.is_none_or(|ms| ms * presents >= HEADROOM_MS)
}
/// What a window of about a second gave.
enum Window {
    Open,
    Broken,
    /// Achieved part of the target, and whether there was room to spare.
    Closed(f64, bool),
}
fn window(base: &mut Option<Reading>, r: Reading) -> Window {
    let b = *base.get_or_insert(r);
    let dt = r.now.saturating_sub(b.now);
    if r.budget == 0 || dt < 0 || dt > 2_000_000_000 || r.budget.abs_diff(b.budget) > b.budget / 50 || r.frames < b.frames {
        return Window::Broken;
    }
    if dt < 1_000_000_000 {
        return Window::Open;
    }
    *base = Some(r);
    let spare = crate::dlssfg::optical_pacing::spare_ms(b.held, r.held);
    let ratio = (r.frames - b.frames) as f64 * r.budget as f64 / dt as f64;
    let presents = if super::native_stereo() { 2.0 } else { 1.0 };
    Window::Closed(ratio, has_room(ratio, spare, presents))
}

/// Thins the crowd and the traffic once Adaptive LOD has nothing left to
/// give. The density only governs who spawns, so the effect takes seconds:
/// every step waits, and a step back that did not hold makes the next wait
/// longer.
pub(super) struct Crowd {
    base: Option<Reading>,
    pct: u32,
    low: u32,
    stable: u32,
    hold: u32,
    /// Windows since the last step up, and since the last step down.
    raised: u32,
    lowered: u32,
}
impl Default for Crowd {
    fn default() -> Self {
        Self {
            base: None, pct: 100, low: 0, stable: 0,
            hold: Self::HOLD, raised: u32::MAX, lowered: 0,
        }
    }
}
impl Crowd {
    const STEP: u32 = 10;
    const LOW: u32 = 4;
    const HOLD: u32 = 20;
    const HOLD_MAX: u32 = 160;
    fn observe(&mut self, r: Reading, floor: u32, lod: (u32, u32)) {
        if floor >= 100 {
            *self = Self::default();
            return;
        }
        self.pct = self.pct.max(floor);
        let (ratio, room) = match window(&mut self.base, r) {
            Window::Open => return,
            // A menu, a load or a new refresh rate: count again, keep the rest.
            Window::Broken => return self.pause(),
            Window::Closed(ratio, room) => (ratio, room),
        };
        self.raised = self.raised.saturating_add(1);
        self.lowered = self.lowered.saturating_add(1);
        if self.lowered >= 300 {
            self.hold = Self::HOLD;
        }
        let (tier, tier_max) = lod;
        if ratio < 0.96 {
            self.stable = self.stable.saturating_sub(5);
            self.low = if ratio > 0.25 && tier >= tier_max { self.low + 1 } else { 0 };
            if self.low >= Self::LOW && self.pct > floor {
                if self.raised < 90 {
                    self.hold = (self.hold * 2).min(Self::HOLD_MAX);
                    self.raised = u32::MAX;
                }
                self.pct = self.pct.saturating_sub(Self::STEP).max(floor);
                self.low = 0;
                self.stable = 0;
                self.lowered = 0;
            }
        } else {
            self.low = 0;
            if ratio >= 0.97 && room && tier <= 1 {
                self.stable += 1;
            }
            if self.stable >= self.hold && self.pct < 100 {
                self.pct = (self.pct + Self::STEP).min(100);
                self.stable = 0;
                self.raised = 0;
            }
        }
    }
    fn pause(&mut self) {
        self.base = None;
        self.low = 0;
    }
    pub(super) fn frame(&mut self, live: bool, r: Reading) {
        let floor = crowd_floor(adaptive_crowd());
        if !live && floor < 100 {
            self.pause();
            return;
        }
        self.observe(r, floor, (adaptive_tier(), limit(adaptive_lod())));
        if CROWD_PCT.swap(self.pct, Relaxed) != self.pct {
            vr_log(&format!(
                "vr: adaptive crowd={}% target={:.1}Hz",
                self.pct,
                1e9 / r.budget.max(1) as f64
            ));
        }
    }
}
impl Drop for Crowd {
    fn drop(&mut self) {
        CROWD_PCT.store(100, Relaxed);
    }
}

fn lock_divider() -> u64 {
    match super::fps_lock_mode() {
        3 => 4,
        2 => 3,
        1 => 2,
        _ if super::afw_fg_selected() => 2,
        _ => 1,
    }
}

pub(super) struct Governor {
    base: Option<Reading>,
    tier: u32,
    pressure: u8,
    stable: u32,
    /// Windows with headroom before a level comes back. Doubles when the
    /// last one did not hold, so the detail does not go back and forth.
    hold: u32,
    raised: u32,
    lowered: u32,
}
impl Default for Governor {
    fn default() -> Self {
        Self { base: None, tier: 0, pressure: 0, stable: 0, hold: Self::HOLD, raised: u32::MAX, lowered: 0 }
    }
}
impl Governor {
    const HOLD: u32 = 10;
    const HOLD_MAX: u32 = 40;
    // Count native submissions over a window, never interpolated frames. At a
    // half-rate cap the best sustainable ratio is 1, so the wait in the cap
    // tells whether there is room for more detail.
    fn observe(&mut self, r: Reading, max: u32) -> u32 {
        if max == 0 || r.budget == 0 {
            *self = Self::default();
            return 0;
        }
        self.tier = self.tier.min(max);
        let (ratio, room) = match window(&mut self.base, r) {
            Window::Open => return self.tier,
            Window::Broken => {
                *self = Self::default();
                return 0;
            }
            Window::Closed(ratio, room) => (ratio, room),
        };
        self.raised = self.raised.saturating_add(1);
        self.lowered = self.lowered.saturating_add(1);
        if self.lowered >= 120 {
            self.hold = Self::HOLD;
        }
        if ratio < 0.96 && ratio > 0.25 {
            self.stable = 0;
            self.pressure += 1;
            if self.pressure >= if self.tier >= 6 { 4 } else { 2 } {
                if self.tier < max {
                    if self.raised < 15 {
                        self.hold = (self.hold * 2).min(Self::HOLD_MAX);
                    }
                    self.raised = u32::MAX;
                    self.lowered = 0;
                    self.tier += 1;
                }
                self.pressure = 0;
            }
        } else {
            self.pressure = 0;
            self.stable = if ratio < 0.985 { 0 } else if room { self.stable + 1 } else { self.stable.saturating_sub(1) };
            if self.stable >= self.hold && self.tier > 0 {
                self.tier -= 1;
                self.stable = 0;
                self.raised = 0;
            }
        }
        self.tier
    }
    pub(super) fn frame(&mut self, live: bool, r: Reading) {
        let mode = adaptive_lod();
        if mode == 0 && self.base.is_none() && TIER.load(Relaxed) == 0 {
            return;
        }
        let tier = self.observe(r, if live { limit(mode) } else { 0 });
        if TIER.swap(tier, Relaxed) != tier {
            vr_log(&format!(
                "vr: adaptive LOD tier={tier} target={:.1}Hz",
                1e9 / r.budget.max(1) as f64
            ));
        }
    }
}
impl Drop for Governor {
    fn drop(&mut self) {
        TIER.store(0, Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Follow {
    anchor: Option<(f32, f32)>,
    time: i64,
    generation: u32,
    mode: u32,
}
impl Follow {
    pub(super) fn update(
        &mut self,
        mode: u32,
        now: i64,
        generation: u32,
        yaw: f32,
        pitch: f32,
    ) -> [f32; 2] {
        let dt = now.saturating_sub(self.time);
        if mode != self.mode || generation != self.generation || !(1..=150_000_000).contains(&dt) {
            self.anchor = None;
        }
        self.time = now;
        self.generation = generation;
        self.mode = mode;
        if mode == 0 {
            self.anchor = None;
            return [0.; 2];
        }
        let (y, p) = self
            .anchor
            .get_or_insert(if mode == 2 { (0., 0.) } else { (yaw, pitch) });
        if mode == 1 {
            let alpha = 1. - (-(dt as f32) * 1e-8).exp();
            let dy = wrap_pi(yaw - *y);
            let dp = pitch - *p;
            *y = wrap_pi(*y + (dy - dy.clamp(-0.20, 0.20)) * alpha);
            *p += (dp - dp.clamp(-0.12, 0.12)) * alpha;
        }
        [
            wrap_pi(yaw - *y).clamp(-1.5, 1.5).tan(),
            (pitch - *p).clamp(-1.5, 1.5).tan(),
        ]
    }
}

/// Where one pass of the OpenXR worker went, for the log line of a stall.
pub(super) struct Stages {
    last: std::time::Instant,
    parts: [(&'static str, u64); 8],
    n: usize,
}
impl Stages {
    /// A pass this long (after `xrWaitFrame`) shows an old image in the headset.
    const STALL_US: u64 = 50_000;
    pub(super) fn new() -> Self {
        Self { last: std::time::Instant::now(), parts: [("", 0); 8], n: 0 }
    }
    pub(super) fn mark(&mut self, name: &'static str) {
        let now = std::time::Instant::now();
        if let Some(part) = self.parts.get_mut(self.n) {
            *part = (name, now.duration_since(self.last).as_micros() as u64);
            self.n += 1;
        }
        self.last = now;
    }
    fn line(&self) -> Option<String> {
        let parts = &self.parts[..self.n];
        let total: u64 = parts.iter().map(|p| p.1).sum();
        (total >= Self::STALL_US).then(|| {
            let parts: Vec<_> = parts.iter().map(|(name, us)| format!("{name}={:.1}", *us as f64 / 1000.0)).collect();
            format!("vr: worker stall {:.0} ms: {}", total as f64 / 1000.0, parts.join(" "))
        })
    }
    /// At most two lines a second: a run of stalls must not fill the log.
    pub(super) fn report(&self, last_ms: &mut u64, skipped: &mut u32) {
        let Some(line) = self.line() else { return };
        let now = super::elapsed_ms();
        if *last_ms != 0 && now.saturating_sub(*last_ms) < 500 {
            *skipped += 1;
            return;
        }
        *last_ms = now;
        vr_log(&format!("{line} at_ms={now} unlogged={}", std::mem::take(skipped)));
    }
}

#[derive(Default)]
pub(super) struct Trace {
    start: i64,
    last: i64,
    missed: u64,
    work: Vec<u64>,
    base: u64,
    held: (u64, u64),
}
impl Trace {
    pub(super) fn record(
        &mut self,
        now: i64,
        period: u64,
        real: u64,
        work: Option<std::time::Instant>,
    ) {
        let Some(work) = work else {
            if self.last != 0 {
                *self = Self::default();
            }
            return;
        };
        if period == 0 {
            return;
        }
        if self.last == 0 || now <= self.last || now - self.last > 1_000_000_000 {
            self.start = now;
            self.base = real;
            self.work.clear();
            self.missed = 0;
        } else {
            self.missed += (((now - self.last) as u64 + period / 2) / period).saturating_sub(1);
        }
        self.last = now;
        self.work.push(work.elapsed().as_micros() as u64);
        let elapsed = now - self.start;
        if elapsed >= 5_000_000_000 {
            let held = crate::dlssfg::optical_pacing::held_totals();
            let spare = crate::dlssfg::optical_pacing::spare_ms(self.held, held);
            self.held = held;
            self.work.sort_unstable();
            let n = self.work.len();
            vr_log(&format!(
                "vr: timing native={:.1}fps xr_gaps={} worker_us p50={} p95={} max={} over_budget={} tier={} crowd={}% cap_wait_ms={} gpu_busy={} deferred_lists={}",
                real.saturating_sub(self.base) as f64 * 1e9 / elapsed as f64,
                self.missed,
                self.work[n / 2],
                self.work[n * 95 / 100],
                self.work[n - 1],
                self.work.iter().filter(|v| **v > period / 1000).count(),
                adaptive_tier(),
                adaptive_crowd_pct(),
                // Time a real frame waited in the cap, on average. The
                // frame interval less this is what a frame costs.
                spare.map_or("n/a".into(), |v| format!("{v:.1}")),
                crate::overlay::perf::gpu_busy().map_or("n/a".into(), |v| format!("{v:.0}%")),
                u8::from(crate::list::thin_on()),
            ));
            self.start = now;
            self.base = real;
            self.missed = 0;
            self.work.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stall_names_its_stages_and_a_normal_pass_says_nothing() {
        let mut s = Stages::new();
        s.parts[0] = ("fence", 2_000);
        s.n = 1;
        assert_eq!(s.line(), None);
        s.parts[1] = ("end_frame", 200_000);
        s.n = 2;
        assert_eq!(s.line().unwrap(), "vr: worker stall 202 ms: fence=2.0 end_frame=200.0");
        for _ in 0..20 {
            s.mark("more");
        }
        assert_eq!(s.n, 8);
    }
    #[test]
    fn native_stereo_counts_both_presents_of_a_pair() {
        let period = 12_500_000; // 80 Hz
        // Presents a second: 1x and 2x hold 40 pairs, 4x holds 20.
        for (rate, presents) in [(1, 80), (2, 80), (4, 40)] {
            assert_eq!(1_000_000_000 / native_budget(period, rate), presents);
        }
        assert!(!has_room(1.0, Some(2.0), 1.0));
        assert!(!has_room(1.0, Some(2.0), 2.0));
        assert!(has_room(1.0, Some(3.0), 2.0));
        assert!(has_room(1.2, Some(0.0), 2.0));
        assert!(has_room(1.0, None, 1.0));
    }
    /// One reading a second at the given native rates; `ms` is the wait in the cap.
    struct Run(Reading);
    impl Run {
        fn new(hz: u64) -> Self {
            Self(Reading { now: 0, frames: 0, budget: 2_000_000_000 / hz, held: (0, 0) })
        }
        fn go(&mut self, secs: u32, fps: u64, ms: u64, mut each: impl FnMut(Reading)) {
            for _ in 0..secs {
                self.0.now += 1_000_000_000;
                self.0.frames += fps;
                self.0.held.0 += fps * ms * 1_000_000;
                self.0.held.1 += fps;
                each(self.0);
            }
        }
    }
    #[test]
    fn governor_recovers_and_limits_distance() {
        for hz in [72, 80, 90, 120] {
            let (full, slow) = (hz / 2, hz / 2 - 3);
            let (mut g, mut t) = (Governor::default(), Run::new(hz));
            t.go(23, slow, 0, |r| assert!(g.observe(r, limit(1)) <= 6));
            assert_eq!(g.tier, 6);
            t.go(8, slow, 0, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 8);
            // The rate holds with nothing to spare: no more detail yet.
            t.go(60, full, 1, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 8);
            t.go(9, full, 12, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 8);
            t.go(1, full, 12, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 7);
            // That level did not hold: the next one waits twice as long.
            t.go(4, slow, 0, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 8);
            t.go(19, full, 12, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 8);
            t.go(1, full, 12, |r| { g.observe(r, limit(2)); });
            assert_eq!(g.tier, 7);
            t.go(1, full, 12, |r| assert_eq!(g.observe(r, 0), 0));
        }
    }
    #[test]
    fn crowd_thins_last_and_comes_back_slowly() {
        for hz in [72, 80, 90, 120] {
            let (full, slow) = (hz / 2, hz / 2 - 3);
            let (mut c, mut t) = (Crowd::default(), Run::new(hz));
            macro_rules! run {
                ($secs:expr, $fps:expr, $ms:expr, $floor:expr, $lod:expr) => {{
                    t.go($secs, $fps, $ms, |r| c.observe(r, $floor, $lod));
                    c.pct
                }};
            }
            // Adaptive LOD still has steps left: the crowd stays.
            assert_eq!(run!(30, slow, 0, 70, (3, 6)), 100);
            assert_eq!(run!(4, slow, 0, 70, (6, 6)), 90);
            // Never under the floor.
            assert_eq!(run!(60, slow, 0, 70, (6, 6)), 70);
            // The detail comes back first, and only with room to spare.
            assert_eq!(run!(60, full, 12, 70, (4, 6)), 70);
            assert_eq!(run!(60, full, 1, 70, (0, 6)), 70);
            assert_eq!(run!(20, full, 12, 70, (0, 6)), 80);
            // That did not hold: the next try waits twice as long.
            assert_eq!(run!(4, slow, 0, 70, (6, 6)), 70);
            assert_eq!(run!(39, full, 12, 70, (0, 6)), 70);
            assert_eq!(run!(1, full, 12, 70, (0, 6)), 80);
            // A pause keeps the crowd; a stall (a load) does not thin it.
            c.pause();
            assert_eq!(run!(20, 3, 0, 70, (6, 6)), 80);
            assert_eq!(run!(120, full, 12, 70, (0, 6)), 100);
            assert_eq!(run!(60, slow, 0, 70, (6, 6)), 70);
            // Off restores everything.
            assert_eq!(run!(1, full, 12, 100, (0, 6)), 100);
        }
        // With Adaptive LOD off the crowd is the first to give.
        let (mut c, mut t) = (Crowd::default(), Run::new(90));
        t.go(5, 38, 0, |r| c.observe(r, 70, (0, 0)));
        assert_eq!(c.pct, 90);
    }
    #[test]
    fn timing_gaps_and_discontinuities() {
        let mut trace = Trace::default();
        for t in [1, 2, 4, 7] {
            trace.record(t * 13_888_889, 13_888_889, 0, Some(std::time::Instant::now()));
        }
        assert_eq!(trace.missed, 3);
        trace.record(3_000_000_000, 13_888_889, 0, Some(std::time::Instant::now()));
        assert_eq!(trace.missed, 0);
        trace.record(3_013_888_889, 13_888_889, 0, None);
        assert!(trace.work.is_empty());
    }

    #[test]
    fn hud_wrap_recenter_and_modes() {
        let mut f = Follow::default();
        assert_eq!(f.update(1, 1, 0, 3.13, 0.), [0.; 2]);
        assert!(f.update(1, 13_888_889, 0, -3.13, 0.)[0].abs() < 0.03);
        let a = f.update(1, 27_777_778, 0, -2.5, 0.)[0];
        assert!(a > f.update(1, 41_666_667, 0, -2.5, 0.)[0]);
        assert_eq!(f.update(1, 55_555_556, 1, -2.5, 0.), [0.; 2]);
        assert!(f.update(2, 69_444_445, 1, 0.3, 0.)[0] > 0.3);
        assert_eq!(f.update(0, 83_333_334, 1, 0.3, 0.), [0.; 2]);
    }
}
