//! What the translation of a list has to know of the eye it was recorded for.
//! It is in globals and in the TLS of the title's recording thread, so a list
//! written down (`crate::list::thin`) takes it at the title's call and
//! carries it in its stream. Without the deferral it is read where it is used.
use super::{local_shadow, stereo_hooks};

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub(crate) struct Recorded {
    pub(super) eye: u32,
    /// The title's draw list, `u32::MAX` outside of one.
    pub(super) list: u32,
    /// The list is drawn once per eye.
    pub(super) per_eye: u32,
    pub(super) full_rt: u32,
    /// The eye from the union camera, which the shared scene is built about.
    pub(super) offset: [f32; 3],
    pub(super) negative_eye: [f32; 3],
}

pub(crate) type Key = Option<(u64, usize, u32)>;

/// Changes whenever [`now`] may: compared at every call written down.
#[inline]
pub(crate) fn key() -> Key {
    stereo_hooks::recording_key()
}

/// Only valid on the title's own recording thread.
pub(crate) fn now() -> Option<Recorded> {
    let (_, eye, list) = stereo_hooks::recording_key()?;
    Some(Recorded {
        eye: eye as u32,
        list,
        per_eye: stereo_hooks::local_shadow_eye_pass(eye).into(),
        full_rt: local_shadow::full_rt().into(),
        offset: stereo_hooks::probe_offset(),
        // Not finite: refused by the one reader.
        negative_eye: stereo_hooks::negative_eye(eye).unwrap_or([f32::NAN; 3]),
    })
}

impl Recorded {
    pub(super) fn draws(&self, eye: u32, list: u32) -> bool {
        self.eye == eye && self.list == list
    }

    pub(crate) fn probe_offset(&self) -> [f32; 3] {
        self.offset
    }

    /// Local shadow rays leave from the eye only in Full RT mode.
    pub(crate) fn shadow_offset(&self, shader: &str) -> [f32; 3] {
        if crate::shader_replace::shadow_variant(shader).is_none() {
            return [0.; 3];
        }
        local_shadow::selected(self.full_rt != 0, self.per_eye != 0, self.offset)
    }
}

#[test]
fn the_eye_is_plain_words() {
    // Copied into and out of the stream of words, no padding.
    assert_eq!(size_of::<Recorded>(), 40);
    assert!(align_of::<Recorded>() <= align_of::<u64>());
    let r = Recorded { eye: 1, list: 81, per_eye: 1, full_rt: 0, offset: [1.; 3], negative_eye: [2.; 3] };
    assert!(r.draws(1, 81) && !r.draws(0, 81) && !r.draws(1, 1));
    assert_eq!(r.shadow_offset(""), [0.; 3]);
}
