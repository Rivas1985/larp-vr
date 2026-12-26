//! DL81 rasterizes only the visible decal triangles. Its second pass reuses
//! the first eye's attachment. Uncovered texels must not keep valid IDs.
use crate::vr::dual::recorded::Recorded;
use crate::{host::HostList, object::This};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::*},
};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::DXGI_FORMAT_R32G32B32A32_UINT};

static PENDING: AtomicUsize = AtomicUsize::new(0);
static BACKING: AtomicUsize = AtomicUsize::new(0);
/// [`PENDING`]'s id until the pair is over.
static BACKED: AtomicUsize = AtomicUsize::new(0);
/// Since the start of a report: lists of the right eye that draw to the
/// attachment, clears claimed at the title's call and clears recorded.
static COUNTS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
pub(in crate::vr::dual) fn counts() -> [usize; 3] {
    std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed))
}

/// The attachment, if it is among the targets a list written down sets for
/// the right eye and this pair's clear is still to be claimed or was not
/// needed: its id, to be claimed by [`claim_first`] at the first draw.
pub(crate) fn target_of(targets: impl Iterator<Item = usize>, eye: u32, list: u32) -> usize {
    if eye != 1 || list != 81 {
        return 0;
    }
    let id = BACKED.load(Acquire);
    if id == 0 || !targets.into_iter().any(|t| t == id) {
        return 0;
    }
    COUNTS[0].fetch_add(1, Relaxed);
    id
}

/// Lists are translated in any order, but the clear has to stand in the
/// first of them: whoever records the first draw claims it, at the call.
pub(crate) fn claim_first(id: usize) -> bool {
    let first = claim(&PENDING, id, true);
    COUNTS[1].fetch_add(usize::from(first), Relaxed);
    first
}

pub(super) fn begin() {
    BACKED.store(0, Release);
    PENDING.store(0, Release);
    BACKING.store(0, Release);
}

// Called only after the resolve has bound its tables. Keep identities, not
// borrowed GPU resources. Reacquire from the live RTV on the second eye.
pub(crate) fn observe(id: usize, eye: Option<&Recorded>) {
    if id == 0 || !eye.is_some_and(|e| e.draws(0, 81)) {
        return;
    }
    let Some(tex) = crate::resource::host_copy_made(id as This) else {
        return;
    };
    let d = unsafe { tex.texture.GetDesc() };
    if !valid(&d) {
        return;
    }
    BACKING.store(Arc::as_ptr(&tex) as usize, Release);
    BACKED.store(id, Release);
    PENDING.store(id, Release);
}

fn valid(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.Format == DXGI_FORMAT_R32G32B32A32_UINT
        && d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
        && d.DepthOrArraySize == 1
        && d.MipLevels == 1
        && d.SampleDesc.Count == 1
}
fn claim(pending: &AtomicUsize, id: usize, right: bool) -> bool {
    id != 0
        && right
        && pending.compare_exchange(id, 0, AcqRel, Acquire).is_ok()
}
pub(crate) fn before_draw(list: &HostList, targets: &[usize], eye: Option<&Recorded>) {
    let id = PENDING.load(Acquire);
    let right = eye.is_some_and(|e| e.draws(1, 81));
    if id == 0 || !right || !targets.contains(&id) {
        return;
    }
    clear_target(list, id, || claim(&PENDING, id, right));
}

/// The clear of a list written down that has claimed it: whether it was recorded.
pub(crate) fn before_first_draw(list: &HostList, targets: &[usize], id: usize) -> bool {
    targets.contains(&id) && clear_target(list, id, || true)
}

fn clear_target(list: &HostList, id: usize, claim: impl FnOnce() -> bool) -> bool {
    let Some(tex) = crate::resource::host_copy_made(id as This) else {
        return false;
    };
    if Arc::as_ptr(&tex) as usize != BACKING.load(Acquire) || list.last_use(&tex) != Some(4) {
        return false;
    }
    let Some(host) = crate::host::host() else {
        return false;
    };
    if !claim() {
        return false;
    }
    // The verified typed texture has a single slice, mip and plane.
    // Its default RTV covers exactly that subresource for both 2D and array views.
    let handle = host.rtv(0, Some(&tex.texture), None);
    // targets_used has already put this RTV into the list's write set.
    list.note_gpu_work();
    list.bump_indirect_epoch();
    clear(&list.list, handle);
    COUNTS[2].fetch_add(1, Relaxed);
    true
}

fn clear(list: &ID3D12GraphicsCommandList, handle: D3D12_CPU_DESCRIPTOR_HANDLE) {
    // SAFETY: the live uint4 attachment is in RENDER_TARGET layout.
    // vis.y == 0 is the empty pixel in both classification and resolve.
    unsafe {
        list.ClearRenderTargetView(handle, &[0.; 4], None);
    }
}
#[test]
fn visibility_only_once_for_right_dl81() {
    let pending = AtomicUsize::new(81);
    for (id, right) in [(81, false), (244, true), (0, true)] {
        assert!(!claim(&pending, id, right));
    }
    assert!(claim(&pending, 81, true));
    assert!(!claim(&pending, 81, true));
    assert_eq!(pending.load(Acquire), 0);
}

#[test]
#[ignore = "isolated D3D12 render target clear"]
fn visibility_clear_gpu() {
    use crate::vr::osr_fg::{retire_test_pair, test_queue};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::core::Interface;
    let (device, queue, fence) = test_queue();
    // SAFETY: local device/queue, live resources up to fence retirement.
    unsafe {
        let alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .unwrap();
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32G32B32A32_UINT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        assert!(valid(&desc));
        let tex = crate::vr::stereo::create_default_resource(
            device,
            &desc,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        )
        .unwrap();
        let rtv = crate::host::host().unwrap().rtv(0, Some(&tex), None);
        let snapshot = || {
            let [to, back] =
                crate::barriers::around(&tex, [0; 6], 2, crate::barriers::ACCESS_COPY_SOURCE);
            crate::barriers::record_textures(&list, &[to]);
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut size = 0;
            device.GetCopyableFootprints(
                &desc,
                0,
                1,
                0,
                Some(&mut footprint),
                None,
                None,
                Some(&mut size),
            );
            assert_eq!(footprint.Footprint.RowPitch, 64 * 16);
            let image = crate::host::host()
                .unwrap()
                .read_back_buffer(crate::hostmem::Pool::ReadBack, size)
                .unwrap();
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&image),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: footprint,
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            crate::barriers::record_textures(&list, &[back]);
            image
        };
        let band = |left| RECT {
            left,
            top: 0,
            right: left + 12,
            bottom: 16,
        };
        list.ClearRenderTargetView(rtv, &[0.; 4], None);
        list.ClearRenderTargetView(rtv, &[1., 2., 3., 4.], Some(&[band(40)]));
        let left = snapshot();
        clear(&list, rtv);
        list.ClearRenderTargetView(rtv, &[5., 6., 7., 8.], Some(&[band(14)]));
        let right = snapshot();
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        retire_test_pair(device, &queue, &fence, 1);
        for (image, start, mark) in [(left, 40, [1u32, 2, 3, 4]), (right, 14, [5, 6, 7, 8])] {
            let mut addr = std::ptr::null_mut();
            image.Map(0, None, Some(&mut addr)).unwrap();
            let pixels = std::slice::from_raw_parts(addr.cast::<[u32; 4]>(), 64 * 16);
            for (i, p) in pixels.iter().enumerate() {
                assert_eq!(
                    *p,
                    if (start..start + 12).contains(&(i % 64)) {
                        mark
                    } else {
                        [0; 4]
                    }
                );
            }
            image.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
        device.GetDeviceRemovedReason().unwrap();
    }
}
