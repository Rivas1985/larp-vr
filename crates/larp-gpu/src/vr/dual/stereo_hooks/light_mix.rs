//! DL62 prepares the frame's scene lights and the packed source/destination
//! indices used by LightMixOutputCS_CombinedThrow. The light records are
//! render-buffered, but the maps used to rebuild the indices are live. By
//! the second pass those maps may already describe the next simulation tick.
//! Share only the CPU preparation. Both eyes still run the original GPU work.
use super::{AtomicU64, AtomicUsize, Mutex, Ordering};

const SITE: usize = 0x035C_9875;
const CALL: [u8; 5] = [0xE8, 0xD6, 0, 0, 0];
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static REUSED: AtomicU64 = AtomicU64::new(0);
static FALLBACK: AtomicU64 = AtomicU64::new(0);

// The replay submits the same draw-list object. Never reuse across lists,
// across stereo pairs, or after a failed first pass and a repeated camera.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    pair: u64,
    list: usize,
}

struct Preparation(Mutex<Option<Key>>);
static PREPARED: Preparation = Preparation(Mutex::new(None));

impl Preparation {
    fn reset(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn run(&self, active: Option<(u32, Key)>, build: impl FnOnce()) -> bool {
        let ready = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((1, key)) = active
            && ready == Some(key)
        {
            return true;
        }

        // Do not hold the lock over a call into the renderer. Publish only
        // once all light records, indices and counts have been written.
        build();
        if let Some((0, key)) = active {
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        }
        false
    }
}

pub(super) fn begin_pair() {
    PREPARED.reset();
}

unsafe extern "system" fn prepare() {
    let active = super::dual_pass_active_pass().and_then(|pass| {
        let frame = super::get_dp_frame_ctx()?;
        let list = super::TLS_CUR_DL.with(|dl| dl.get());
        Some((
            pass,
            Key {
                pair: frame.rec.pair,
                list,
            },
        ))
    });
    let reused = PREPARED.run(active, || {
        // SAFETY: this exact call takes no arguments and returns no value.
        let original: unsafe extern "system" fn() =
            unsafe { core::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
        unsafe { original() };
    });
    if let Some((1, key)) = active {
        let counter = if reused { &REUSED } else { &FALLBACK };
        let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 || n % 2048 == 0 {
            crate::vr::log_msg(&format!(
                "[stereo-light] mix-pair={} shared={} fallback={}",
                key.pair,
                REUSED.load(Ordering::Relaxed),
                FALLBACK.load(Ordering::Relaxed)
            ));
        }
    }
}

pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    // Inside the DL62 helper, after it selects the render slot and before
    // it emits its resource barrier. Do not skip the enclosing helper.
    unsafe {
        crate::vr::dual::detour::install_call_site_hook(
            base + SITE,
            &CALL,
            prepare as *const () as usize,
            &ORIGINAL,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: Key = Key {
        pair: 1318,
        list: 62,
    };

    #[test]
    fn both_eyes_mix_the_same_lights_when_the_update_advances() {
        let prepared = Preparation(Mutex::new(None));
        let mut dest = 0;
        // A neutral target is adjacent to a red lamp. Two unrelated lights
        // at slots 8 and 9 both have intensity 5750 in the current record.
        let mut lights = [1.0f32; 16];
        lights[6] = 4.5;
        lights[8] = 5750.0;
        lights[9] = 5750.0;
        let mix = |slot: usize| {
            let mut result = lights;
            result[slot] *= lights[slot - 1];
            result
        };
        assert!(!prepared.run(Some((0, KEY)), || dest = 7));
        let left = mix(dest);
        assert!(prepared.run(Some((1, KEY)), || dest = 9));
        let right = mix(dest);
        assert_eq!(left, right);
        assert_eq!(right[7], 4.5);
        assert_eq!(right[9], 5750.0);
        assert_eq!(mix(9)[9], 33_062_500.0);
        // The next real frame must honor the new mapping.
        let next = Key { pair: 1319, ..KEY };
        assert!(!prepared.run(Some((0, next)), || dest = 9));
        assert_eq!(dest, 9);
    }

    #[test]
    fn only_a_matching_second_pass_can_reuse_a_completed_build() {
        let p = Preparation(Mutex::new(None));
        let mut calls = 0;
        let mut run = |arg| p.run(arg, || calls += 1);
        assert!(!run(Some((1, KEY))));
        assert!(!run(Some((0, KEY))));
        assert!(!run(Some((1, Key { list: 0, ..KEY }))));
        assert!(!run(Some((0, KEY))));
        assert!(!run(Some((1, Key { pair: 1319, ..KEY }))));
        assert!(!run(Some((0, KEY))));
        p.reset();
        assert!(!run(Some((1, KEY))));
        assert!(!run(Some((0, KEY))));
        assert!(!run(None));
        assert!(!run(Some((1, KEY))));
        assert!(!run(Some((0, KEY))));
        assert!(run(Some((1, KEY))));
        assert!(!run(Some((1, KEY))));
        assert_eq!(calls, 12);
    }
}
