//! Single-flight AFW preparation. Only the VR owner records commands. The
//! wait thread never borrows the device, the plugin or a swapchain image.
use super::*;

// The final warp owns a separate list/allocator. Its commands are enqueued
// after the prepass on the same direct queue; only reuse waits for retirement.
pub(super) fn command_pair(
    device: &ID3D12Device,
) -> windows::core::Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> {
    unsafe {
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        list.Close()?;
        Ok((allocator, list))
    }
}

pub(super) fn consecutive(previous: u64, ids: [u64; 2], completed: u64) -> bool {
    let newest = ids[0].max(ids[1]);
    previous != 0
        && ids[0].min(ids[1]) == previous
        && previous.checked_add(1) == Some(newest)
        && completed >= newest
        // Allow 1 newer game copy to finish during `xrWaitFrame` without discarding
        // an already-rendered & pinned prepass (which would call `post.interrupt()` and
        // wipe DLSS-FG history). `pinned_pair` + `endpoint_due` defer the newer copy by
        // one refresh so `N-0.5 -> N -> N+0.5` plays smoothly; 2+ copies behind catches up.
        && completed.saturating_sub(newest) <= 1
}

pub(super) fn shared_left(last: u64, left: u64, age: u64) -> bool {
    age <= 65 && left >= last
}

pub(super) struct Prepared {
    pub ids: [u64; 2],
    pub baseline: u32,
    pub near: u32,
    pub other: ID3D12Resource,
    pub generated: Option<[ID3D12Resource; 2]>,
}

impl Prepared {
    pub fn matches(&self, ids: Option<[u64; 2]>, c: &StereoConstants) -> bool {
        ids == Some(self.ids)
            && self.baseline == c.afw_baseline.to_bits()
            && self.near == pd::bypass_distance().to_bits()
    }
}

fn valid_pair(last: u64, ids: [u64; 2], sent: [u64; 2], elapsed: u64) -> bool {
    // Without a consecutive real pair, run the normal recovery path.
    last != 0
        && ids == sent
        && ids[0].abs_diff(ids[1]) == 1
        && ids[0].min(ids[1]) == last
        && elapsed <= 80
}

pub(super) fn pin(mailbox: &VrMailbox, last: u64) -> Option<[SharedFrame; 2]> {
    let done = unsafe { mailbox.copy_fence.GetCompletedValue() };
    if done <= last || done == u64::MAX {
        return None;
    }
    // Producer lock order. Validate slot generations under the same lock
    // the producer uses to choose a destination, then release before NGX.
    let guard = COPY_RING.try_lock().ok()?;
    let ring = guard.as_ref()?;
    if !std::ptr::eq(mailbox, ring.mailbox.as_ref()) {
        return None;
    }
    let eyes = mailbox.aer_eyes.try_lock().ok()?;
    let ready = |i: usize| eyes[i].iter().rev().find(|f| f.fence_val <= done);
    let (l, r) = (ready(0)?, ready(1)?);
    if !valid_pair(
        last,
        [l.fence_val, r.fence_val],
        [ring.sent[l.slot], ring.sent[r.slot]],
        l.pose_ms.abs_diff(r.pose_ms),
    ) || (l.width, l.height, l.format) != (r.width, r.height, r.format)
    {
        return None;
    }
    let (old, new) = if l.fence_val < r.fence_val {
        (l, r)
    } else {
        (r, l)
    };
    let (a, b) = (old.depth.as_ref()?, new.depth.as_ref()?);
    if b.reset || !b.depth_inverted || b.cam_mtx.is_none() || !afw_pair(a, b, false) {
        return None;
    }
    mailbox.active_aer_slots[0].store(l.slot as u32, Ordering::Release);
    mailbox.active_aer_slots[1].store(r.slot as u32, Ordering::Release);
    Some([l.clone(), r.clone()])
}

pub(super) fn record(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    list: &ID3D12GraphicsCommandList,
    post: &mut crate::dlssfg::afw::Interpolator,
    eyes: &[SharedFrame; 2],
    baseline: f32,
) -> Option<Prepared> {
    let ids = eyes.each_ref().map(|f| f.fence_val);
    let stale = usize::from(ids[1] < ids[0]);
    let (old, fresh) = (&eyes[stale], &eyes[1 - stale]);
    let c = StereoConstants {
        src_w: fresh.width,
        src_h: fresh.height,
        asw_stale_eye: stale as u32,
        afw_baseline: baseline,
        ..Default::default()
    };
    let d = fresh.depth.as_ref()?;
    let near = pd::bypass_distance().to_bits();
    let other = pd::record(
        device,
        queue,
        list,
        &fresh.color,
        d,
        &c,
        &old.color,
        old.depth.as_ref()?,
    )?;
    let generated = pd::interpolate(post, list, d, &c);
    Some(Prepared {
        ids,
        baseline: baseline.to_bits(),
        near,
        other,
        generated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newer_copies_and_stale_fallbacks_never_rewind_display() {
        assert!(consecutive(41, [42, 41], 42));
        assert!(consecutive(41, [42, 41], 43)); // 1 copy ahead during xrWaitFrame is still valid
        assert!(!consecutive(41, [42, 41], 44)); // 2+ copies behind must catch up
        assert!(!consecutive(42, [42, 41], 42));
        assert!(!consecutive(41, [41, 43], 43));
        assert!(!shared_left(42, 41, 28));
        assert!(!shared_left(42, 43, 80));
        assert!(shared_left(42, 43, 28));
    }

    #[test]
    fn only_consecutive_completed_unrecycled_eyes_are_prepared() {
        for ids in [[11, 12], [12, 11]] {
            assert!(valid_pair(11, ids, ids, 28));
            assert!(!valid_pair(12, ids, ids, 28));
            assert!(!valid_pair(11, ids, [19, 20], 28));
            assert!(!valid_pair(11, ids, ids, 81));
        }
        assert!(!valid_pair(11, [11, 14], [11, 14], 28));
        assert!(!valid_pair(10, [11, 12], [11, 12], 28));
    }
}
