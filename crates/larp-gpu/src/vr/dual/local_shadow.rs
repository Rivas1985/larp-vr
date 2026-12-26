//! Local-light shadow rays share a scene acceleration structure. Translate
//! their origins only for eye-specific queries in Full RT mode.
use super::stereo_hooks;
use std::sync::atomic::{AtomicBool, Ordering::*};

static FULL_RT: AtomicBool = AtomicBool::new(false);

pub(super) fn begin() {
    // Snapshot once so both eyes use the same mode if settings change.
    FULL_RT.store(super::super::rt_mode() == 0, Release);
}

fn selected(full: bool, per_eye: bool, delta: [f32; 3]) -> [f32; 3] {
    if full && per_eye { delta } else { [0.; 3] }
}

pub(crate) fn offset(shader: &str) -> [f32; 3] {
    let Some(eye) = stereo_hooks::dual_pass_active_eye() else {
        return [0.; 3];
    };
    if crate::shader_replace::shadow_variant(shader).is_none() {
        return [0.; 3];
    }
    selected(
        FULL_RT.load(Acquire),
        stereo_hooks::local_shadow_eye_pass(eye),
        stereo_hooks::probe_offset(),
    )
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
    assert_eq!(offset("002e93a6cc2aa355"), [0.; 3]);
}
