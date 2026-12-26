//! Local-light shadow rays share a scene acceleration structure. Translate
//! their origins only for eye-specific queries in Full RT mode.
use std::sync::atomic::{AtomicBool, Ordering::*};

static FULL_RT: AtomicBool = AtomicBool::new(false);

pub(super) fn begin() {
    // Snapshot once so both eyes use the same mode if settings change.
    FULL_RT.store(super::super::rt_mode() == 0, Release);
}

pub(super) fn selected(full: bool, per_eye: bool, delta: [f32; 3]) -> [f32; 3] {
    if full && per_eye { delta } else { [0.; 3] }
}

pub(super) fn full_rt() -> bool {
    FULL_RT.load(Acquire)
}

#[test]
fn only_full_rt_native_eye_uses_delta() {
    let delta = [0.031, 0.008, -0.002];
    for full in [false, true] {
        for per_eye in [false, true] {
            assert_eq!(
                selected(full, per_eye, delta),
                if full && per_eye { delta } else { [0.; 3] }
            );
        }
    }
}
