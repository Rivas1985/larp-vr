//! Keep the present token until the host has captured a real eye. In late
//! submission mode retire the previous eye on each boundary, including the
//! boundary between consecutive stereo pairs.
use std::sync::Mutex;

static PREVIOUS: Mutex<[u64; 2]> = Mutex::new([0; 2]);

fn overlap(eye: u32, presented: bool, late: bool) -> bool {
    presented && eye < 2 && late
}

pub(super) fn drain() {
    let mut previous = PREVIOUS.lock().unwrap_or_else(|e| e.into_inner());
    crate::host::retire_dual_eye(std::mem::take(&mut *previous));
    crate::host::settle_for_fence();
}

pub(crate) struct Present {
    eye: u32,
    token: u64,
    pub(crate) presented: bool,
    started: std::time::Instant,
}
impl Present {
    pub(super) fn new(eye: u32, token: u64) -> Self {
        Self {
            eye,
            token,
            presented: false,
            started: std::time::Instant::now(),
        }
    }
}
impl Drop for Present {
    fn drop(&mut self) {
        super::timing::add(super::timing::Stage::Present, self.started.elapsed());
        if overlap(self.eye, self.presented, crate::host::late()) {
            let mut previous = PREVIOUS.lock().unwrap_or_else(|e| e.into_inner());
            *previous = crate::host::dual_eye_boundary(*previous);
        } else {
            drain();
        }
        super::stereo_hooks::signal_dual_pass_present_done(self.token, self.presented);
    }
}
#[test]
fn overlap_both_eyes_and_pairs_only_on_successful_late_present() {
    for eye in 0..2 {
        assert!(overlap(eye, true, true));
        assert!(!overlap(eye, false, true));
        assert!(!overlap(eye, true, false));
    }
    assert!(!overlap(2, true, true));
}
