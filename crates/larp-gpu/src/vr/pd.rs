use super::*;
use std::ffi::c_void;

unsafe extern "C" {
    fn larp_pd_warp(
        device: *mut c_void,
        queue: *mut c_void,
        list: *mut c_void,
        color: *mut c_void,
        depth: *mut c_void,
        motion: *mut c_void,
        rw: u32,
        rh: u32,
        matrix: *const f32,
        fov: f32,
        near: f32,
        far: f32,
        baseline: f32,
        sx: f32,
        sy: f32,
        eye: i32,
        seq: u64,
        out: *mut *mut c_void,
        jx: f32,
        jy: f32,
        jittered: i32,
    ) -> i32;
}

/// Only called on the single VR worker, after its previous submission has retired.
pub(super) fn record(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    list: &ID3D12GraphicsCommandList,
    color: &ID3D12Resource,
    d: &DepthSnapshot,
    c: &StereoConstants,
) -> Option<ID3D12Resource> {
    if !d.depth_inverted || c.asw_stale_eye > 1 {
        return None;
    }
    let depth = d.depth.as_ref()?;
    let motion = d.motion.as_ref()?;
    let cam = d.cam_mtx.as_ref()?;
    let mut out = std::ptr::null_mut();
    // SAFETY: the bridge records synchronously and retains only its own textures.
    // The VR worker holds all three inputs through fence completion.
    let status = unsafe {
        larp_pd_warp(
            device.as_raw(),
            queue.as_raw(),
            list.as_raw(),
            color.as_raw(),
            depth.as_raw(),
            motion.as_raw(),
            d.render[0],
            d.render[1],
            cam.as_ptr().cast(),
            d.fov_rad,
            d.near,
            d.far,
            c.afw_baseline,
            d.motion_scale[0],
            d.motion_scale[1],
            1 - c.asw_stale_eye as i32,
            d.seq,
            &mut out,
            d.jitter[0],
            d.jitter[1],
            i32::from(d.vectors_jittered),
        )
    };
    static LAST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    let state = status.min(1);
    if LAST.swap(state, Ordering::Relaxed) != state {
        let describe = |t: &ID3D12Resource| {
            let desc = unsafe { t.GetDesc() };
            format!("{}x{}/fmt{}", desc.Width, desc.Height, desc.Format.0)
        };
        vr_log(&format!(
            "vr: PureDark inputs color={} depth={} motion={} render={}x{} fov={:.2} near={:.5} baseline={:.2}mm",
            describe(color), describe(depth), describe(motion), d.render[0], d.render[1],
            d.fov_rad.to_degrees(), d.near, c.afw_baseline * 1000.0
        ));
        if status > 0 {
            vr_log(&format!("vr: PureDark UEVR AFW beta 6 active, full-resolution guides, MV scale={:?}, jittered={}", d.motion_scale, d.vectors_jittered));
        } else {
            vr_log(&format!(
                "vr: PureDark unavailable ({status}), using native AFW"
            ));
        }
    }
    if status <= 0 || out.is_null() {
        AFW_SKIPS[SKIP_PD].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    // Plugin owns the output. Clone the borrowed COM pointer for the recording.
    unsafe { ID3D12Resource::from_raw_borrowed(&out).cloned() }
}

pub(super) fn interpolate(
    state: &mut crate::dlssfg::afw::Interpolator,
    list: &ID3D12GraphicsCommandList,
    d: &DepthSnapshot,
    c: &StereoConstants,
) -> Option<[ID3D12Resource; 2]> {
    unsafe extern "C" {
        fn larp_pd_pair(seq: u64, eye: i32, out: *mut *mut c_void) -> bool;
    }
    let current = 1 - c.asw_stale_eye as usize;
    let mut raw = [std::ptr::null_mut(); 5];
    // SAFETY: only the VR worker accesses the plugin, which retains all five
    // textures until at least the next frame's fence wait.
    if !unsafe { larp_pd_pair(d.seq, current as i32, raw.as_mut_ptr()) } {
        AFW_SKIPS[SKIP_PD_PAIR].fetch_add(1, Ordering::Relaxed);
        state.interrupt();
        return None;
    }
    let [Some(l), Some(r), Some(ld), Some(rd), Some(mv)] =
        raw.each_ref().map(|ptr| unsafe { ID3D12Resource::from_raw_borrowed(ptr) })
    else { return None };
    state.record(list, crate::dlssfg::afw::Pair {
        color: [l, r], depth: [ld, rd], motion: mv,
        camera: crate::dlssfg::Camera {
            matrix: d.cam_mtx?, near: d.near, far: d.far,
            fov_degrees: d.fov_rad.to_degrees(), aspect: c.src_w as f32 / c.src_h as f32,
        },
        current, baseline: c.afw_baseline, seq: d.seq,
    })
}
