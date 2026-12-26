//! Per-eye GI and reflection histories for AER and Synced Stereo.
//! The camera producer stamps the same near-plane tag consumed by the
//! upscaler and both denoisers. No queue or thread infers an eye from time.
mod copy;
pub(crate) mod gi;
pub(crate) mod reflections;

use crate::dlssfg::Camera;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

static AT_START: OnceLock<bool> = OnceLock::new();

pub fn supported_mode() -> bool {
    matches!(crate::vr::stereo_mode(), 2 | 3 | 5 | 8 | 10)
}

/// Called once inside VR initialization after the saved profile has been applied.
/// The legacy title patches are fixed for the process.
pub(crate) fn configure_at_launch() {
    let denoisers = std::env::var("LARP_TITLE_DENOISERS").unwrap_or_default();
    let available = denoisers.trim() != "0" && !denoisers.trim().eq_ignore_ascii_case("histories");
    let on = supported_mode() && (crate::vr::rt_per_eye() || crate::vr::stereo_mode() == 10) && available;
    let _ = AT_START.set(on);
    if on {
        crate::vr::vr_log("vr: per-eye RT GI and reflections enabled");
    }
}

pub fn enabled_at_launch() -> bool {
    crate::vr::active() && AT_START.get().copied().unwrap_or(false)
}

pub fn enabled() -> bool {
    enabled_at_launch() && supported_mode()
        && (crate::vr::stereo_mode() != 10 ||
            (crate::vr::native_stereo() && crate::vr::dual::history_active()))
}

/// The passes that need the camera of the frame that recorded them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    Gi,
    Reflection(reflections::Kind),
}

impl Pass {
    pub(crate) fn of(hash: &str) -> Option<Self> {
        if hash == gi::PROGRAM {
            return Some(Self::Gi);
        }
        reflections::Kind::of(hash).map(Self::Reflection)
    }

    pub(crate) fn word(self) -> u64 {
        match self {
            Self::Gi => 0,
            Self::Reflection(reflections::Kind::Opaque) => 1,
            Self::Reflection(reflections::Kind::Alpha) => 2,
        }
    }

    pub(crate) fn from_word(word: u64) -> Option<Self> {
        Some(match word {
            0 => Self::Gi,
            1 => Self::Reflection(reflections::Kind::Opaque),
            2 => Self::Reflection(reflections::Kind::Alpha),
            _ => return None,
        })
    }

    /// Reads the title's camera and pairs it with the upscaler's. Only
    /// valid on the title's own recording thread: the camera is in its TLS.
    pub(crate) fn sample(self) -> Option<gi::camera::Sample> {
        let mut sample = match self {
            Self::Gi => gi::camera::at_record(),
            Self::Reflection(kind) => reflections::camera(kind),
        }?;
        if crate::vr::native_stereo() {
            sample.origin = crate::vr::dual::rt_origin();
        }
        Some(sample)
    }
}

/// What a list written down (`crate::list::thin`) took at the title's call.
/// `None` inside: the call was seen, with no camera fit for a history.
#[derive(Clone, Copy)]
pub(crate) struct Taken {
    pub(crate) pass: Pass,
    pub(crate) sample: Option<gi::camera::Sample>,
}

/// The camera of the pass being recorded. A list written down is translated
/// on another thread, maybe during the next frame, so only what was taken at
/// the call counts there. Without it the title's own pass runs.
pub(crate) fn sample_for(pass: Pass, taken: Option<Taken>) -> Option<gi::camera::Sample> {
    if crate::list::thin_on() {
        taken.filter(|t| t.pass == pass).and_then(|t| t.sample)
    } else {
        pass.sample()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Clone, Copy)]
struct Stamp {
    bits: u32,
    serial: u64,
    at: Instant,
}

// Bits 1..6 name a slot in the VR pose ring. Preserve the full sequence
// number separately so wrapping slot 63 -> 0 cannot break history pairing.
struct Cameras {
    slots: [Option<Stamp>; 64],
    serial: u64,
    origin: u32,
}

impl Cameras {
    const fn new() -> Self {
        Self {
            slots: [None; 64],
            serial: 0,
            origin: 0,
        }
    }

    fn record(&mut self, bits: u32, origin: u32, now: Instant) {
        if self.origin != origin {
            self.slots.fill(None);
            self.origin = origin;
            // Deliberate gap. Both history lanes reject non-consecutive tags.
            self.serial += 1;
        }
        self.serial += 1;
        self.slots[((bits >> 1) & 63) as usize] = Some(Stamp {
            bits,
            serial: self.serial,
            at: now,
        });
    }

    fn lookup(&self, bits: u32, now: Instant) -> Option<(usize, u64)> {
        let stamp = self.slots[((bits >> 1) & 63) as usize]?;
        (stamp.bits == bits && now.saturating_duration_since(stamp.at) < Duration::from_millis(200))
            .then_some(((bits & 1) as usize, stamp.serial))
    }
}

static CAMERAS: Mutex<Cameras> = Mutex::new(Cameras::new());

/// Mode changes can alter the eye cadence without a camera cut or recenter.
pub(crate) fn reset_camera_pairing() {
    let mut cameras = lock(&CAMERAS);
    cameras.slots.fill(None);
    cameras.serial += 1;
}

/// Only called for a tagged, eye-shifted camera. The existing VR pose ring
/// owns the tag allocation. Do not advance it for the denoisers.
pub fn record_camera(near: f32, origin: u32) {
    if enabled() && !crate::vr::native_stereo() {
        lock(&CAMERAS).record(near.to_bits(), origin, Instant::now());
    }
}

pub(crate) fn drop_temporal_inputs() {
    gi::at_sr(None, [0;2]);
    reflections::at_sr(None, [0;2]);
}

fn denoiser_camera() -> (Option<(usize,u64)>, Option<Camera>) {
    let camera = crate::dlssfg::current_camera();
    if crate::vr::native_stereo() {
        return camera.and_then(crate::vr::dual::rt_camera)
            .map_or((None,None), |(tag,c)| (Some(tag), Some(c)));
    }
    (sr_eye(camera),camera)
}

fn sr_eye(camera: Option<Camera>) -> Option<(usize, u64)> {
    let bits = camera?.near.to_bits();
    lock(&CAMERAS).lookup(bits, Instant::now())
}

/// Confirm the actual title viewport before accepting temporal samples.
/// A cut or unsupported depth convention drops both independent histories.
pub(crate) fn at_upscale(render: [u32; 2], reset: bool, inverted: bool) {
    if enabled() {
        let pair = if reset || !inverted {
            None
        } else {
            denoiser_camera().0
        };
        gi::at_sr(pair, render);
        reflections::at_sr(pair, render);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_eye_startup_uses_saved_projection_and_preference() {
        const CHILD: &str = "LARP_TEST_RT_LAUNCH";
        if let Ok(expected) = std::env::var(CHILD) {
            let on = expected == "1";
            assert_eq!(enabled_at_launch(), on);
            assert_eq!(enabled(), on);
            crate::vr::set_rt_per_eye(!on);
            for mode in [6, 3, 5, 8, 2, 4, 7] {
                crate::vr::set_stereo_mode(mode);
                assert_eq!(enabled_at_launch(), on);
                assert_eq!(enabled(), on && matches!(mode, 2 | 3 | 5 | 8));
            }
            return;
        }
        // Each child gets fresh process-wide VR, title patch and deferred-list decisions.
        let root = std::env::temp_dir().join(format!("larp-rt-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("larp")).unwrap();
        for (vr, mode, pref, denoisers, deferred, expected) in [
            ("1", 2, "", "", "1", "0"),
            ("1", 2, "1", "", "auto", "1"),
            ("1", 3, "1", "", "1", "1"),
            ("1", 5, "1", "reflections", "0", "1"),
            ("1", 5, "", "", "1", "0"),
            ("1", 2, "0", "", "1", "0"),
            ("1", 3, "0", "", "auto", "0"),
            ("1", 2, "1", " Histories ", "1", "0"),
            ("1", 5, "1", "0", "1", "0"),
            ("0", 2, "1", "", "1", "0"),
            ("1", 0, "1", "", "1", "0"),
            ("1", 1, "1", "", "1", "0"),
            ("1", 4, "1", "", "1", "0"),
            ("1", 6, "1", "", "1", "0"),
            ("1", 7, "1", "", "1", "0"),
            ("1", 8, "", "", "1", "0"),
            ("1", 8, "1", "", "1", "1"),
        ] {
            let mut profile = format!("stereo_mode = {mode}\n");
            if !pref.is_empty() {
                profile.push_str(&format!("rt_per_eye = {pref}\n"));
            }
            std::fs::write(root.join("larp/vr_settings.ini"), &profile).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                .env(CHILD, expected)
                .env("LOCALAPPDATA", &root)
                .env("LARP_VR", vr)
                .env("LARP_VR_STEREO", "4")
                .env("LARP_TITLE_DENOISERS", denoisers)
                .env("LARP_DEFER_LISTS", deferred)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{profile}{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn passes_survive_the_stream_of_words() {
        use reflections::Kind::{Alpha, Opaque};
        for pass in [Pass::Gi, Pass::Reflection(Opaque), Pass::Reflection(Alpha)] {
            assert_eq!(Pass::from_word(pass.word()), Some(pass));
        }
        assert_eq!(Pass::from_word(3), None);
        assert_eq!(Pass::of(gi::PROGRAM), Some(Pass::Gi));
        assert_eq!(Pass::of("71883e40620a567a"), Some(Pass::Reflection(Opaque)));
        assert_eq!(Pass::of("0000000000000000"), None);
    }

    #[test]
    fn exact_eye_stamps_survive_wrap_and_reversed_recording_order() {
        let mut cameras = Cameras::new();
        let now = Instant::now();
        let near = 0.1_f32.to_bits() & !127;
        for i in 0..66 {
            let tag = near | ((i & 63) << 1) | (i & 1);
            cameras.record(tag, 0, now);
            assert_eq!(
                cameras.lookup(tag, now),
                Some(((i & 1) as usize, u64::from(i + 1)))
            );
            assert_eq!(cameras.lookup(tag ^ 1, now), None);
        }
        assert_eq!(cameras.lookup(near, now), Some((0, 65)));
        assert_eq!(cameras.lookup(near | 127, now), Some((1, 64)));
        assert_eq!(cameras.lookup(near ^ 128, now), None);
    }

    #[test]
    fn stale_cameras_and_recenters_break_temporal_continuity() {
        let mut cameras = Cameras::new();
        let now = Instant::now();
        let near = 0.1_f32.to_bits() & !127;
        cameras.record(near, 0, now);
        assert!(
            cameras
                .lookup(near, now + Duration::from_millis(200))
                .is_none()
        );
        cameras.record(near | 3, 1, now);
        assert_eq!(cameras.lookup(near, now), None);
        assert_eq!(cameras.lookup(near | 3, now), Some((1, 3)));
    }
}
