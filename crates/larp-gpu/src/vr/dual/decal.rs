//! Native stereo fixes for decal visibility and contact-shadow coordinates.
pub(crate) mod mask;
pub(crate) mod visibility;
use super::stereo_hooks;

pub(super) fn begin_pair() {
    visibility::begin();
}
