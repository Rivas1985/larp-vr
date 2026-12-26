// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
//! Native stereo for the 1.0.2.1 renderer. Replay the scene from the same
//! simulation tick, sharing world passes and the planar mirror. Per-eye
//! screen-space GI rays use the shared scene origin.
//!
//! Hook sites
//! - `DoRenderFrame -> CDrawListMgr::ExecuteDrawLists` call site (`RVA 0x023C_F4ED`)
//! - `CDrawListMgr::SubrenderExecOne` (`RVA 0x043C_4370`)
//! - `CDrawListMgr::FreeDrawList` call sites (`RVA 0x043C_3FF7` serial, `RVA 0x043C_4614` parallel)
//! - `grcViewport::UploadGlobalMatricesCore` (`RVA 0x04FA_2DC0`)

use core::cell::{Cell, UnsafeCell};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::vr::dual::afw_state::{self, AfwFrameRecord};

/// Sole call site of `CDrawListMgr::ExecuteDrawLists` (`0x1443C38A0`) inside `DoRenderFrame`
/// (`0x1423CF4C0`): `0x1423CF4ED: E8 AE 43 FF 01` (`call sub_1443C38A0`).
pub const RVA_CALL_EXECUTE_DRAW_LISTS: usize = 0x023C_F4ED;
pub const BYTES_CALL_EXECUTE_DRAW_LISTS: [u8; 5] = [0xE8, 0xAE, 0x43, 0xFF, 0x01];

pub const RVA_SUBRENDER_EXEC_ONE: usize = 0x043C_4370;
pub const ENTRY_SUBRENDER_EXEC_ONE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28,
];

/// Sole two call sites of `CDrawListMgr::FreeDrawList` (`0x144EA5B20`), avoiding `larp.exe`'s
/// `gs:[0x58]` guest-TLS binary translation inside `FreeDrawList`'s prologue!
pub const RVA_CALL_FREE_DL_SERIAL: usize = 0x043C_3FF7;
pub const BYTES_CALL_FREE_DL_SERIAL: [u8; 5] = [0xE8, 0x24, 0x1B, 0xAE, 0x00];
pub const RVA_CALL_FREE_DL_PARALLEL: usize = 0x043C_4614;
pub const BYTES_CALL_FREE_DL_PARALLEL: [u8; 5] = [0xE8, 0x07, 0x15, 0xAE, 0x00];

pub const RVA_UPLOAD_GLOBAL_MATRICES_CORE: usize = 0x04FA_2DC0;
pub const ENTRY_UPLOAD_GLOBAL_MATRICES_CORE: &[u8] = &[
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xF8,
    0x02, 0x00, 0x00,
];

/// `grcComputeContext::UploadGlobalMatricesCore(compute_ctx, world_ptr, blk_ptr, sector_ptr)`
/// (`sub_1452A0AC0`, called via `sub_1452A0A00` from 15 async-compute passes including `dl58`
/// StrandHair visibility rasterization `qword_14855F5B0`/`qword_14855FCE0`!). Shares the exact
/// same 19-byte RIP-independent prologue, argument layout, and `dword_1475E8F34` CB dedup cache
/// as graphics `UploadGlobalMatricesCore` (`0x04FA_2DC0`).
pub const RVA_COMPUTE_UPLOAD_GLOBAL_MATRICES_CORE: usize = 0x052A_0AC0;

/// Call sites inside `dl58` StrandHair dispatch (`sub_143295C10`) for the 8 world-space GPU
/// hair skinning/physics/constraint/velocity compute passes (`sub_142BD5340..sub_142BDA650`).
/// These mutate `ymmword_147C177E0` in place once per game frame; re-running them on Pass 1
/// double-steps hair physics & corrupts hair strands/velocities on Right Eye only! Skipping
/// ONLY these 8 calls on Pass 1 (while still running `sub_142BDA780` UAV->SRV transition +
/// `sub_143295D90` visibility clear + per-eye async hair rasterization + `F5A0`/`F5A8` fences)
/// keeps barriers 100% balanced and eliminates Right-Eye arm-hair speckles!
const HAIR_SIM_CALL_SITES: [(usize, [u8; 5]); 8] = [
    (0x0329_5CAC, [0xE8, 0x8F, 0xF6, 0x93, 0xFF]), // sub_142BD5340
    (0x0329_5CB4, [0xE8, 0x67, 0x08, 0x94, 0xFF]), // sub_142BD6520
    (0x0329_5CBC, [0xE8, 0xCF, 0x1D, 0x94, 0xFF]), // sub_142BD7A90
    (0x0329_5CC4, [0xE8, 0x27, 0x24, 0x94, 0xFF]), // sub_142BD80F0
    (0x0329_5CCC, [0xE8, 0xEF, 0x25, 0x94, 0xFF]), // sub_142BD82C0
    (0x0329_5CD4, [0xE8, 0x57, 0x47, 0x94, 0xFF]), // sub_142BDA430
    (0x0329_5CDC, [0xE8, 0x5F, 0x48, 0x94, 0xFF]), // sub_142BDA540
    (0x0329_5CE4, [0xE8, 0x67, 0x49, 0x94, 0xFF]), // sub_142BDA650
];

/// All 31 pure-skip IDA-verified `void` Group-C 3D World-Space Radiance Probe Cascade update call
/// sites inside `sub_1415B4AB0` (`dl16`). The 32nd site (`0x015B_5550` -> `sub_143589E60`) is hooked
/// separately by `hk_world_probe_89e60` so Pass 1 STILL calls `sub_143574440()` to bind the
/// `indirect_light_probes` CB (`&qword_14876D038`) onto `dl16`'s command list for Group B froxels!
const WORLD_PROBE_UPDATE_CALL_SITES: [(usize, [u8; 5]); 31] = [
    (0x015B_5546, [0xE8, 0x55, 0xAB, 0xA7, 0x00]), // sub_1420300A0
    (0x015B_5717, [0xE8, 0x84, 0xFC, 0x51, 0xFF]), // sub_140AD53A0
    (0x015B_572D, [0xE8, 0xAE, 0xED, 0xFB, 0x01]), // sub_1435744E0
    (0x015B_5753, [0xE8, 0x88, 0xE7, 0xFC, 0x01]), // sub_143583EE0
    (0x015B_587F, [0xE8, 0x6C, 0x0C, 0xFC, 0x01]), // sub_1435764F0
    (0x015B_58B8, [0xE8, 0xF3, 0x9F, 0xCC, 0xFE]), // sub_14027F8B0
    (0x015B_58BD, [0xE8, 0x2E, 0x94, 0xA7, 0x00]), // sub_14202ECF0
    (0x015B_59B4, [0xE8, 0x17, 0x3E, 0xFC, 0x01]), // sub_1435797D0
    (0x015B_59B9, [0xE8, 0x12, 0x68, 0xFC, 0x01]), // sub_14357C1D0
    (0x015B_5A06, [0xE8, 0x35, 0x46, 0xFC, 0x01]), // sub_14357A040
    (0x015B_5A0B, [0xE8, 0xE0, 0x4E, 0xFC, 0x01]), // sub_14357A8F0
    (0x015B_5A7C, [0xE8, 0xBF, 0x45, 0xFC, 0x01]), // sub_14357A040 (2nd branch)
    (0x015B_5A81, [0xE8, 0x6A, 0x4E, 0xFC, 0x01]), // sub_14357A8F0 (2nd branch)
    (0x015B_5C19, [0xE8, 0x92, 0x50, 0xFC, 0x01]), // sub_14357ACB0
    (0x015B_5C1E, [0xE8, 0xCD, 0x94, 0xA7, 0x00]), // sub_14202F0F0
    (0x015B_5C23, [0xE8, 0xC8, 0xEF, 0xFB, 0x01]), // sub_143574BF0
    (0x015B_5C28, [0xE8, 0xB3, 0x6B, 0xFC, 0x01]), // sub_14357C7E0
    (0x015B_5C2D, [0xE8, 0xFE, 0xFC, 0xFB, 0x01]), // sub_143575930
    (0x015B_5C32, [0xE8, 0x59, 0x5D, 0xFC, 0x01]), // sub_14357B990
    (0x015B_5C37, [0xE8, 0xF4, 0xE8, 0xFC, 0x01]), // sub_143584530
    (0x015B_5C6B, [0xE8, 0x40, 0x70, 0xFC, 0x01]), // sub_14357CCB0
    (0x015B_5C70, [0xE8, 0x0B, 0x7E, 0xFC, 0x01]), // sub_14357DA80
    (0x015B_5C75, [0xE8, 0x56, 0x9A, 0xA7, 0x00]), // sub_14202F6D0
    (0x015B_5C7A, [0xE8, 0x41, 0xA9, 0xFC, 0x01]), // sub_1435805C0
    (0x015B_5DCF, [0xE8, 0xEC, 0xA4, 0xA7, 0x00]), // sub_1420302C0
    (0x015B_5DD4, [0xE8, 0xF7, 0xF2, 0xFC, 0x01]), // sub_1435850D0
    (0x015B_5DD9, [0xE8, 0x92, 0xE3, 0xFC, 0x01]), // sub_143584170
    (0x015B_5E4C, [0xE8, 0x8F, 0xF7, 0xFC, 0x01]), // sub_1435855E0
    (0x015B_5E51, [0xE8, 0x8A, 0xA9, 0xA7, 0x00]), // sub_1420307E0
    (0x015B_5E56, [0xE8, 0xB5, 0x22, 0xFD, 0x01]), // sub_143588110
    (0x015B_5E5B, [0xE8, 0x90, 0x28, 0xFD, 0x01]), // sub_1435886F0
];

const RVA_CALL_WORLD_PROBE_89E60: usize = 0x015B_5550;
const BYTES_CALL_WORLD_PROBE_89E60: [u8; 5] = [0xE8, 0x0B, 0x49, 0xFD, 0x01];
const RVA_PROBE_BIND_CB_74440: usize = 0x0357_4440;
const RVA_CALL_PROBE_CLEAR_88FB0_A: usize = 0x0358_9B2D;
const BYTES_CALL_PROBE_CLEAR_88FB0_A: [u8; 5] = [0xE8, 0x7E, 0xF4, 0xFF, 0xFF];
const RVA_CALL_PROBE_CLEAR_88FB0_B: usize = 0x0358_9B47;
const BYTES_CALL_PROBE_CLEAR_88FB0_B: [u8; 5] = [0xE8, 0x64, 0xF4, 0xFF, 0xFF];

static ORIG_WORLD_PROBE_89E60: AtomicUsize = AtomicUsize::new(0);
static ORIG_PROBE_CLEAR_88FB0: AtomicUsize = AtomicUsize::new(0);

/// Share 3D World-Space Radiance Probe Cascades once per frame (computed on Pass 0, read-only SRVs
/// on Pass 1. Both eyes see the same cached world probes.
#[inline]
pub fn shared_world_probes_enabled() -> bool {
    true
}

static DP_SKIP_WORLD_PROBES_PASS1: AtomicBool = AtomicBool::new(false);

/// Call-site hook for `sub_143589E60` (`0x015B_5550` inside `sub_1415B4AB0`): on Pass 1, skips the
/// Group-C World-Probe update while STILL calling `sub_143574440()` so `&qword_14876D038` is bound
/// onto `dl16`'s command list for Eye 1's per-eye Group-B froxel passes (`sub_143580E20..83000`)!
unsafe extern "system" fn hk_world_probe_89e60() {
    if DP_SKIP_WORLD_PROBES_PASS1.load(Ordering::Acquire) {
        let base = afw_state::game_base();
        if base != 0 {
            let bind_cb: unsafe extern "system" fn() =
                unsafe { core::mem::transmute(base + RVA_PROBE_BIND_CB_74440) };
            unsafe { bind_cb() };
        }
        return;
    }
    let orig: unsafe extern "system" fn() =
        unsafe { core::mem::transmute(ORIG_WORLD_PROBE_89E60.load(Ordering::Acquire)) };
    unsafe { orig() };
}

/// Call-site hook for `sub_143588FB0(idx)` inside `dl82` (`sub_143589A40`): on Pass 1, temporarily
/// redirects the 3 shared World-Probe UAVs (`C930[idx]`, `C7A0[idx]`, `CAD0[idx]`) to pre-allocated
/// throwaway scratch clones so `sub_143588FB0` zeroes Eye 1's `C6A0/C6B0/C6C0` & `CB10[idx]`
/// cleanly WITHOUT wiping Pass 0's shared `C920/C790/CAC0` World-Space Probe tables!
unsafe extern "system" fn hk_world_probe_clear_88fb0(idx: usize) -> usize {
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(ORIG_PROBE_CLEAR_88FB0.load(Ordering::Acquire)) };
    if DP_SKIP_WORLD_PROBES_PASS1.load(Ordering::Acquire) && idx < 2 {
        let base = afw_state::game_base();
        if base != 0 {
            let slot_rvas = [
                0x0876_C930 + idx * 8,
                0x0876_C7A0 + idx * 8,
                0x0876_CAD0 + idx * 8,
            ];
            let mut saved = [(0usize, 0usize); 3];
            let mut n = 0usize;
            for rva in slot_rvas {
                let slot = (base + rva) as *mut usize;
                let p0 = unsafe { slot.read_volatile() };
                if let Some(scratch) =
                    crate::vr::dual::stereo_temporal::lookup_world_probe_clear_scratch(p0)
                {
                    unsafe { slot.write_volatile(scratch) };
                    saved[n] = (slot as usize, p0);
                    n += 1;
                }
            }
            let r = unsafe { orig(idx) };
            for &(slot_addr, p0) in &saved[..n] {
                unsafe { (slot_addr as *mut usize).write_volatile(p0) };
            }
            return r;
        }
    }
    unsafe { orig(idx) }
}

/// `grcViewport::SetCurrent(grcViewport* vp, bool upload)` (`sub_145003F30`, 141 + 74 xrefs):
/// Sets `TLS[+4792]`, calls `UploadGlobalMatrices(vp)`, and calls `sub_145004200 -> sub_144E6C030`
/// (uploading `gDeferredProjParams` + `gEyeX/Y/Z` screen-to-world rays with native `+0x6F8/+0x6FC`
/// asymmetric shear!). First 8 bytes are 100% RIP-independent (`push rsi..rbx; sub rsp, 28h`).
pub const RVA_SET_CURRENT_VIEWPORT: usize = 0x0500_3F30;
pub const ENTRY_SET_CURRENT_VIEWPORT: &[u8] = &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28];

/// `ComputeDeferredProjParams(out_proj_params, out_eye_x, out_eye_y, out_eye_z, grcViewport* vp)`
/// (`sub_144E6C030`, 15 xrefs across `SetCurrent`, `dl36`, `dl01`, RT/Shadows/Volumetrics):
/// Computes screen-to-world ray basis directly from `vp` (including callers that `memcpy`
/// `g_FrameViewports` before `dl27`/`dl01`!). First 17 bytes are 100% RIP-independent.
pub const RVA_COMPUTE_DEFERRED_PROJ: usize = 0x04E6_C030;
pub const ENTRY_COMPUTE_DEFERRED_PROJ: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0xC5, 0xF8, 0x29, 0x74, 0x24,
    0x20,
];

/// `CRtDirectionalShadows::UploadCB(CRtDirectionalShadows* self)` (`sub_140D262F0`, called by
/// `sub_140D26250` and `sub_143284420` inside `dl01`): uploads the 240-byte CB at
/// `self + 240 * render_slot + 96` (containing `prev_gEyeX/Y/Z`, `cameraDelta`, `rot_view * proj`,
/// and `tan_h / width`) which `sub_143284140` pre-baked on the Update Thread from the SYMMETRIC
/// Two-Eye Union viewport (`shift=0`). Hooking it lets us substitute exact per-eye asymmetric
/// temporal reprojection parameters for BOTH Eye 0 and Eye 1, eliminating the 1px `16×16`
/// shifted shadow tile-border staircase! First 10 bytes are 100% RIP-independent.
pub const RVA_RTDIR_UPLOAD_CB: usize = 0x00D2_62F0;
pub const ENTRY_RTDIR_UPLOAD_CB: &[u8] =
    &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB0, 0x00, 0x00, 0x00];

/// `CCascadeShadows::UploadCB` (`sub_140F66BB0`, called via `sub_140F66B90` from `dl27`, `dl01`,
/// `sub_1410738C0` `5576e58d`, `sub_143290F50`): uploads the 560-byte Cascade Shadow constant
/// buffer (`word_1484DCE0C`), copying `_RSI[0x00..0x40]` (camera basis + `tan_h/v` + `EyePos`) and
/// `_RSI[0x80..0x90]` (`shift_x + jitter_x, shift_y + jitter_y`) that `sub_14097DB60` pre-baked on
/// the Update Thread from the SYMMETRIC Two-Eye Union viewport!
/// Patching those 80 bytes from Eye `e`'s active asymmetric `grcViewport` fixes BOTH:
/// 1. Far-range (`>10 m`) Cascade Shadow Map `±32 mm` IPD self-shadowing (e.g. Left-Eye black walls!)
/// 2. `16×16` shadow tile vertical `1 px` asymmetric-shear staircase ticks on shaded surfaces!
/// First 17 bytes are 100% RIP-independent.
pub const RVA_CASCADE_SHADOW_UPLOAD_CB: usize = 0x00F6_6BB0;
pub const ENTRY_CASCADE_SHADOW_UPLOAD_CB: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x20, 0x0B, 0x00,
    0x00,
];
const RVA_CASCADE_SHADOW_DATA: usize = 0x084D_C9C0;
const RVA_CASCADE_SHADOW_PARITY: usize = 0x0852_7A90;
/// `sub_140980910(out_64b_aligned16, grcViewport* vp)`: builds `_RSI[0x00..0x40]` directly from `vp`.
const RVA_CASCADE_BUILD_VP_MAT: usize = 0x0098_0910;

/// `DispatchInstanceCulling(batch_ctx, dl_type)` (`sub_14047E1B0`, sole caller of `InstanceCulling`
/// `sub_1425D8590` on the Render Thread for all GBuffer draw lists `dl35, dl65..=dl83`!):
/// `sub_140C4B900` pre-bakes the 972-byte GPU culling CB `*(a1 + 328)` on the **Update Thread**
/// from the `122° Symmetric Union` `grcViewport` (`shift=0`), baking Union `projMtx` at `+0x144`,
/// `128x72` Union CPU SoftOcclusion at `+924`, and Eye 0's `depth_pyramid` descriptor index at `+928`!
/// In Asymmetric Dual-Pass (`98.2°`, `shift_x=±0.2425, shift_y=-0.1805`), projecting scene meshlets
/// with `122° Symmetric` into a `98.2° Asymmetric` `depth_pyramid` falsely occlusion-culled tree
/// trunks, poles, and lower foliage below the skyline!
/// Rebuilding the 972-byte CB per eye on the Render Thread with Eye `e`'s exact asymmetric
/// `grcViewport` + live Eye `e` `depth_pyramid` (`qword_148769F60`) + zero-depth fallback for the
/// Union `128x72` CPU SoftOcclusion (`+924`) gives 0.00 px asymmetric Hi-Z culling alignment!
/// Verified 21-byte RIP-independent prologue (`push r15..rbx; sub rsp, 28h; cmp word [rcx+18Eh], 0`).
pub const RVA_DISPATCH_INSTANCE_CULLING: usize = 0x0047_E1B0;
pub const ENTRY_DISPATCH_INSTANCE_CULLING: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x66, 0x83, 0xB9,
    0x8E, 0x01, 0x00, 0x00, 0x00,
];
const RVA_BUILD_GPU_CULL_CB: usize = 0x00C4_B900;
const ENTRY_BUILD_GPU_CULL_CB: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x28,
    0x01, 0x00, 0x00,
];
/// CPU `128x72` Software-Occlusion light visibility test (`sub_140226BF0`, called by `sub_1402267A0`
/// and `sub_141842C30` after frustum culling `sub_144F87E50` & distance fade `sub_144FF5EB0`).
/// Under wide VR FOV (~110°) & stereo IPD, coarse `128x72` occluder cells (`0.86°/px`) falsely
/// occlude peripheral lights (e.g. motel porch fluorescent tube popping off/on at the left edge
/// of Left Eye). Returning `1` (visible) bypasses coarse CPU SoftOcclusion while keeping 100% of
/// frustum culling & distance fade intact!
const RVA_LIGHT_SOFTOCC_TEST: usize = 0x0022_6BF0;
const ENTRY_LIGHT_SOFTOCC_TEST: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x70, 0x01, 0x00, 0x00, 0xC5, 0x79, 0x7F, 0xBC, 0x24, 0x60,
    0x01, 0x00, 0x00,
];
const RVA_FLUSH_GPU_RING_CB: usize = 0x04E4_B670;
/// `qword_149F361D0` (`sub_145BFE430` line 155): 1×1 `R8G8B8A8_UNORM` filled with `0xFFFFFFFF`
/// (`1.0f` = far plane in Standard-Z SoftOcc `+924`, exact fallback Rockstar writes in `sub_140C4B900`
/// line 298 for `v65 == 2`!).
const RVA_SOFT_OCC_FAR_RT: usize = 0x09F3_61D0;
/// `qword_14876A850` (`sub_145BFE430` line 251): 1×1 `DXGI_FORMAT_R32_FLOAT` filled with `0.0f`
/// (`0x00000000` = far plane in Reversed-Z `depth_pyramid` Hi-Z `+928`!). Previously putting
/// `qword_149F361D0` (`1.0f` WHITE) into Reversed-Z `+928` created a solid near-plane occlusion
/// wall that culled lower palm trunks (`flags=0x140`) or ALL trees (`flags=0x160`)!
const RVA_HIZ_ZERO_FLOAT_RT: usize = 0x0876_A850;
const RVA_DESC_HEAP_BASE: usize = 0x0A94_3AA8;

/// `deferred_tiled` local-light bounding-volume draw (`sub_143560980`):
/// Called 4× per `sub_1416C8260` (`light_kind = 1..=4`: Point, Capsule, Area, Spot) with a stack
/// array of 136-byte light volume descriptors whose `[+0..+12]` position was computed as
/// `light_world - [TLS[+4792] + 0xF0]` (`light_world - EyePos`). All 4 vertex shaders (`vs_428c`,
/// `vs_5534`, `vs_8b11`, `vs_8f7c`) transform `[+0..+12]` by `CB #2 + 0x160` (`eye_rel_view * proj`),
/// which ALSO subtracts `delta = EyePos - UnionPos` -> double-shifting every local light bounding
/// box by `-2 * delta`! Adding `+delta` to `[+0..+12]` before `orig` (and restoring after) aligns
/// all 4 tiled light-binning VSs to 0.000mm exact EyePos clip space (while `ps_82396e6130959a28`
/// only reads `+12/+44/+128` of the 136B buffer, never `+0..+12`).
const RVA_TILED_LIGHT_VOL_DRAW: usize = 0x0356_0980;
const ENTRY_TILED_LIGHT_VOL_DRAW: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
];
/// Per-eye interior portal light culling (`sub_1402DEE20` -> `sub_1451A12B0`, consumed by
/// `sub_1416C8260` `deferred_tiled` light-volume binning):
/// On the Update Thread, `sub_1402DEE20` projects interior room portal quads through
/// `g_FrameViewports[update_slot]` (the 122° Symmetric Union viewport, `shift=(0,0)`) into screen UV
/// clip rects (`ymmword_148769E10`, uploaded to `word_148769CF4`), per-light clip offsets
/// (`ymmword_148769E30`, packed into `light_desc[+0x2C]`), and 96B frustum header (`xmmword_148769E50`).
/// Under Asymmetric Dual-Pass (`shift_x = ±0.2425, shift_y = -0.1805`), projecting portals with the
/// unshifted Union VP shifted every portal clip rect by `±4` `32×32` tiles, causing interior point
/// lights to bleed in blinding white `32×32` staircases on arm-straddling depth-discontinuity tiles!
/// Re-projecting `sub_1451A12B0` for Eye 0 & Eye 1 on the Update Thread (zero data races, using
/// Rockstar's own `RegeneratePerspective` + `sub_1451A12B0`) and loading the active eye's snapshot
/// on the Render Thread inside `sub_1416C8260` aligns every portal clip rect to 0.000 px!
const RVA_PORTAL_LIGHT_CULL_UPDATE: usize = 0x002D_EE20;
const ENTRY_PORTAL_LIGHT_CULL_UPDATE: &[u8] =
    &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38];
const RVA_PORTAL_LIGHT_CULL_BUILD: usize = 0x051A_12B0;
const RVA_DEFERRED_TILED_LIGHTS: usize = 0x016C_8260;
const ENTRY_DEFERRED_TILED_LIGHTS: &[u8] = &[
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0x78, 0x63, 0x00,
    0x00,
];
const RVA_PORTAL_CULL_ENABLE: usize = 0x08D4_229A;
const RVA_PORTAL_CULL_PARAM5: usize = 0x06B4_D754;
const RVA_PORTAL_ARR_DD0: usize = 0x0876_9DD0;
const RVA_PORTAL_ARR_DF0: usize = 0x0876_9DF0;
const RVA_PORTAL_ARR_E10: usize = 0x0876_9E10;
const RVA_PORTAL_ARR_E30: usize = 0x0876_9E30;
const RVA_PORTAL_CB_E50: usize = 0x0876_9E50;
/// `tiled_lighting` per-bucket ExecuteIndirect draw (`sub_1435DC270(ctx_holder, bucket_idx)`):
/// Out of all 30 `tiled_lighting_standard` pixel shaders (`bkt_00..29`), the 4 `quadOp` skin/hair
/// buckets (`bkt_08, bkt_17, bkt_26, bkt_27`) load `*(cb48 + 0x60)` (`gProj[2].xy` from the 480B
/// `UploadGlobalMatricesCore` buffer `qword_1475E9580[60 * ctx_slot]`) assuming it contains ONLY
/// sub-pixel TAA jitter, and subtract it from `(ndc_x, ndc_y)` BEFORE multiplying by `M_deferred_proj`
/// (which ALREADY baked `m20, m21` asymmetric shear via `sub_144E6C030`) and BEFORE sampling `t_440`!
/// Under Asymmetric projection (`m20 = ±0.145`), subtracting `m20` from `ndc_x` shifts reconstructed
/// world positions & shadow/depth UVs by ~100 px (~0.5 m) ONLY inside `bkt_08/17/26/27` `32×32`
/// arm-boundary tiles — producing the blinding white `32×32` tiled staircase halo around VRIK hands!
/// Stripping `(m20, m21)` from `cb48 + 0x60` (preserving exact Halton TAA jitter AND leaving
/// `cb48 + 0x160` asymmetric `ViewProj` untouched for `bkt_10`) around `bkt in {8, 17, 26, 27}`
/// eliminates the tiled halo 100% cleanly across all 8 RT/wetness/underwater/glints pass groups.
const RVA_TILED_LIGHTING_DRAW_BKT: usize = 0x035D_C270;
const ENTRY_TILED_LIGHTING_DRAW_BKT: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x48,
];
const RVA_GLOBAL_MAT_CB48: usize = 0x075E_9580; // qword_1475E9580[60 * ctx_slot] (480B/slot)
const RVA_GLOBAL_MAT_CB48_SLOT: usize = 0x075E_ACBA; // word_1475EACBA
const RVA_MARK_CB_DIRTY: usize = 0x04DA_8E20; // sub_144DA8E20(ctx, slot_word, 0)
/// `grcViewport::SetWorldMtxSector` (`sub_144E3D5C0`) & `grcViewport::SetWorldMtx` (`sub_14513FA50`):
/// The ONLY two functions in `game_scarlett_master.exe` that upload `gWorld` (`qword_1475E8F80`,
/// slot +28) for forward/glass/transparent/taillight/sunglasses/POS-screen meshes (`dl11/13/14`).
/// Both compute `gWorld.pos = EntityWorldPos - decode(vp + 0x400)`! Whenever `vp + 0x280` (`rel_view`)
/// already holds `-delta = -(EyePos - UnionPos)` (`|vp+0x330| > 1e-4`), `vp + 0x400` MUST hold
/// `UnionPos` during `SetWorldMtx` — otherwise `cb48 + 0x160` (`rel_view * proj`) subtracts `delta`
/// a SECOND time (`2x IPD` = `+3.2 cm` right in Left eye, `-3.2 cm` left in Right eye!).
const RVA_SET_WORLD_MTX_SECTOR: usize = 0x04E3_D5C0;
const ENTRY_SET_WORLD_MTX_SECTOR: &[u8] = &[
    0x56, 0x57, 0x48, 0x81, 0xEC, 0xB8, 0x00, 0x00, 0x00, 0xC5, 0x78, 0x29, 0xAC, 0x24, 0xA0, 0x00,
    0x00, 0x00,
];
const RVA_SET_WORLD_MTX: usize = 0x0513_FA50;
const ENTRY_SET_WORLD_MTX: &[u8] = &[
    0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00, 0xC5, 0x78, 0x29, 0x54, 0x24, 0x70,
];
/// Per-eye Asymmetric `dl83` (`InstanceCulling`) helpers (IDA-verified):
/// - `sub_144E319C0(size, align_shift, kind)`: per-frame GPU upload-ring allocator used by `BuildGpuCullCb`.
/// - `sub_1425D7E60(cb, planes, view, proj, pos, rect0, rect1)`: fills 6 frustum planes (`+0x08`),
///   `CamPos` (`+0x108`), `View` 3x3 (`+0x120`), and `ProjMtx` (`+0x144`) in a 972-byte cull CB.
/// - `byte_1477D8D10[render_slot]`: read ONLY by `sub_14522DD70` (`UseAsyncComputeForInstanceCulling`);
///   clearing it on the Render Thread routes `dl83` inline on the main Graphics Queue (`FIFO`) so
///   Pass 0 (Eye 0) and Pass 1 (Eye 1) execute `dl83 -> dl65..82` sequentially with ZERO GPU race!
const RVA_ALLOC_GPU_RING_CB: usize = 0x04E3_19C0;
const RVA_FILL_GPU_CULL_CB_VP: usize = 0x025D_7E60;
const RVA_GPU_RING_PTR_TO_IDX: usize = 0x04DA_8E10;
const RVA_ASYNC_CULL_FLAG_TABLE: usize = 0x077D_8D10;
const RVA_CULL_SCREEN_RECTS: usize = 0x077D_8D20;
const RVA_DEPTH_PYRAMID_DEFAULT_SRV: usize = 0x0876_9F60;
/// Call site inside `sub_14047E1B0` (`DispatchInstanceCulling`, `dl83`) at `0x14047E2D9`:
/// `call sub_144E4AF00(a1 + 400, dl_type, batch_a3, batch_a4, out_buf)`.
/// On Pass 0, `sub_144E4AF00` populates the `a1 + 400` SwissTable buckets, appends `*(out_buf + 104)`
/// (incrementing `*(out_buf + 20)`), and writes each batch's 92-byte GPU-ring descriptor `v81 = *(batch_a3 + 96)`
/// with `eye0_cb_idx`. Re-running `sub_144E4AF00` verbatim on Pass 1 doubles every bucket, overflows
/// `*(out_buf + 104)`, and overwrites Pass 0's live `v81` (`DXGI_ERROR_DEVICE_HUNG`).
/// Skipping `orig` on Pass 1 and cloning ONLY each batch's 92-byte `v81` into a fresh GPU-ring buffer
/// with `eye1_cb_idx` (restored immediately after `sub_14047E1B0` returns) gives 100% clean, zero-race
/// per-eye Asymmetric `dl83`!
const RVA_CALL_DL83_ADD_BATCH: usize = 0x0047_E2D9;
const BYTES_CALL_DL83_ADD_BATCH: [u8; 5] = [0xE8, 0x22, 0xCC, 0x9C, 0x04];
static ORIG_DL83_ADD_BATCH: AtomicUsize = AtomicUsize::new(0);
static DP_DL83_PASS0_CB_MAP: Mutex<BTreeMap<(usize, u32), u32>> = Mutex::new(BTreeMap::new());
/// Saved `(out_buf, orig_56, orig_80, orig_88)` allocations swapped for Pass-1 `dl83` so Eye 1
/// gets a fresh `[0, 1, 1, 0]` `DispatchMeshIndirect` arg buffer (`out_buf + 56`, matching
/// `sub_144E31D70` / `sub_144E31E90`) with zero Pass-0 accumulation overflow or GPU read race!
static DP_DL83_PASS1_SAVED_OUTBUFS: Mutex<Vec<(usize, usize, usize, usize)>> =
    Mutex::new(Vec::new());
/// Pass-1 CPU barriers ensuring `dl65` finishes BEFORE `dl83` mutates `out_buf + 56` / `batch_a3 + 96`,
/// and `dl83` finishes BEFORE any parallel `dl66..=82` / `dl09..=14` / `dl35` worker reads `out_buf + 56`
/// (reproducing stock `sync_p` ordering on Pass 1 with zero race window!).
static DP_PASS1_DL65_BARRIER: (Mutex<bool>, Condvar) = (Mutex::new(true), Condvar::new());
static DP_PASS1_DL83_BARRIER: (Mutex<bool>, Condvar) = (Mutex::new(true), Condvar::new());
/// `indirect_diffuse_lighting` (`sub_143566BE0`) per-frame `cameraDelta` (`xmmword_14876A1B0`),
/// copied from Update-Thread Union `xmmword_1498C1460` (`curr_pos - prev_pos`). During head rotation,
/// each eye translates by `±IPD/2 * ΔR` (~5.6mm per 10° yaw) while Union delta is `0.0mm`.
const RVA_IND_DIFF_CAM_DELTA: usize = 0x0876_A1B0;
/// `sr_denoising` (`sub_14358DF90`) per-frame `cameraDelta` (`xmmword_14876E1E0`), also copied from
/// Update-Thread Union `xmmword_1498C1460` inside `sub_14022AEE0`.
const RVA_SR_CAM_DELTA: usize = 0x0876_E1E0;
/// `sr_denoising` CB upload (`sub_14358DF90` @ `0x14358F362`):
/// Retail: `8B 05 44 44 3B 07` (`mov eax, cs:dword_14A9437AC`) writes `grcDevice::sm_FrameCounter`
/// into `CB+0x308`. In Dual-Pass, `dword_14A9437AC` increments 2×/frame (Pass 0 = EVEN, Pass 1 = ODD)
/// while `CB+0x180` (`dword_14876E1F0`) & `qword_14876E190` increment 1×/frame, throwing Left & Right
/// eye RT specular reflections into 180° anti-phase `k % 2` flicker on chrome/glass!
/// Redirecting ONLY this load to `dword_14876E1F0` (`8B 05 88 EE 1D 05`) keeps `CB+0x308` in exact
/// 1×/game-frame lockstep across both eyes without touching `dword_14A9437AC` for GPU ring allocators!
const RVA_SR_CB_FRAME_MOV: usize = 0x0358_F362;
const BYTES_SR_CB_FRAME_ORIG: [u8; 6] = [0x8B, 0x05, 0x44, 0x44, 0x3B, 0x07];
const BYTES_SR_CB_FRAME_PATCH: [u8; 6] = [0x8B, 0x05, 0x88, 0xEE, 0x1D, 0x05];

const RVA_GET_FRUSTUM_BOUNDS: usize = 0x001C_CB50;
const ENTRY_GET_FRUSTUM_BOUNDS: &[u8] = &[
    0x48, 0x83, 0xEC, 0x58, 0xC5, 0x78, 0x29, 0x54, 0x24, 0x40, 0xC5, 0x78, 0x29, 0x4C, 0x24, 0x30,
];
static ORIG_GET_FRUSTUM_BOUNDS: AtomicUsize = AtomicUsize::new(0);

/// `grcViewport::GetFrustumBounds(out_min, out_max, vp)` (`sub_1401CCB50`, 6 callers):
/// Retail computes the perspective frustum world AABB symmetrically (`|right|*tan_h + |up|*tan_v`),
/// ignoring asymmetric shear `(shx, shy) = (vp+0x6F8, vp+0x6FC)` — clipping `~26.87 m` off the outer
/// edge at `far=100 m` under Quest 3 asymmetric FOV (`shx = ±0.2425`).
unsafe extern "system" fn hk_get_frustum_bounds(
    out_min: *mut [f32; 4],
    out_max: *mut [f32; 4],
    vp: usize,
) {
    let orig: unsafe extern "system" fn(*mut [f32; 4], *mut [f32; 4], usize) =
        unsafe { core::mem::transmute(ORIG_GET_FRUSTUM_BOUNDS.load(Ordering::Acquire)) };
    if out_min.is_null() || out_max.is_null() || vp == 0 {
        unsafe { orig(out_min, out_max, vp) };
        return;
    }
    if unsafe { *((vp + 0x714) as *const u8) } != 1 {
        unsafe { orig(out_min, out_max, vp) };
        return;
    }
    let shx = unsafe { *((vp + 0x6F8) as *const f32) };
    let shy = unsafe { *((vp + 0x6FC) as *const f32) };
    if !shx.is_finite() || !shy.is_finite() || (shx.abs() < 1e-6 && shy.abs() < 1e-6) {
        unsafe { orig(out_min, out_max, vp) };
        return;
    }
    let tan_h = unsafe { *((vp + 0x6F0) as *const f32) };
    let tan_v = unsafe { *((vp + 0x6F4) as *const f32) };
    let near = unsafe { *((vp + 0x6D0) as *const f32) };
    let far = unsafe { *((vp + 0x6D4) as *const f32) };
    let c0 = unsafe { *((vp + 0xC0) as *const [f32; 4]) };
    let c1 = unsafe { *((vp + 0xD0) as *const [f32; 4]) };
    let c2 = unsafe { *((vp + 0xE0) as *const [f32; 4]) };
    let c3 = unsafe { *((vp + 0xF0) as *const [f32; 4]) };
    let sx_lo = (shx - 1.0) * tan_h;
    let sx_hi = (shx + 1.0) * tan_h;
    let sy_lo = (shy - 1.0) * tan_v;
    let sy_hi = (shy + 1.0) * tan_v;
    let mut mn = [0.0f32; 4];
    let mut mx = [0.0f32; 4];
    for k in 0..4 {
        let ax0 = c0[k] * sx_lo;
        let ax1 = c0[k] * sx_hi;
        let ay0 = c1[k] * sy_lo;
        let ay1 = c1[k] * sy_hi;
        let d_lo = -c2[k] + ax0.min(ax1) + ay0.min(ay1);
        let d_hi = -c2[k] + ax0.max(ax1) + ay0.max(ay1);
        mn[k] = (near * d_lo).min(far * d_lo) + c3[k];
        mx[k] = (near * d_hi).max(far * d_hi) + c3[k];
    }
    unsafe {
        out_min.write_unaligned(mn);
        out_max.write_unaligned(mx);
    }
}

/// Additional HOT un-sheared asymmetric frustum consumers found via `.text` audit + live hit counters:
/// 1. `0x0004_B9B0` (`2x/frame`): computes `dword_1488CD9BC = sqrt(1 + tan_h^2 + tan_v^2) * vp[0x6D0]`
///    (~722 m short under Quest 3 asymmetric shear `shx = ±0.2425, shy = -0.1805`).
/// 2. `0x009E_86FF` (`2x/frame`, inside `sub_1409E8620` -> `sub_14537B700`): builds symmetric 4-plane
///    frustum from `scale * (tan_h, tan_v)` with `rdx = vp + 0xC0`, ignoring `(shx, shy)`.
/// 3. `0x0542_1F22` (`1x/frame`, inside `sub_145421E40`): multiplies `(1.4|1.3)*tan_h`, `(1.4|1.0)*tan_v`
///    before calling `sub_14537B700` twice without `(shx, shy)` (`1.0*tan_v` clips 18% bottom!).
/// 4. `0x053B_6AF3` & `0x053B_6B11` (`sub_1453B65E0`, active at gas station & beach!): tests
///    `|x/z| <= tan_h && |y/z| <= tan_v` with zero shear, clipping outer 24.25% H / 18.05% V!
/// 5. `0x0004_6913` (`1x/frame`, inside `sub_140046660`): builds world frustum corner rays from
///    `±tan_h, ±tan_v` without `(shx, shy)`.
const RVA_UPDATE_FRUSTUM_FAR_RADIUS: usize = 0x0004_B9B0;
const ENTRY_UPDATE_FRUSTUM_FAR_RADIUS: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xF8,
    0x00, 0x00, 0x00,
];
const RVA_FRUSTUM_FAR_RADIUS_GLOBAL: usize = 0x088C_D9BC;
static ORIG_UPDATE_FRUSTUM_FAR_RADIUS: AtomicUsize = AtomicUsize::new(0);
static ASYM_FAR_RADIUS_HITS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn hk_update_frustum_far_radius(flag: u8) {
    let orig: unsafe extern "system" fn(u8) =
        unsafe { core::mem::transmute(ORIG_UPDATE_FRUSTUM_FAR_RADIUS.load(Ordering::Acquire)) };
    unsafe { orig(flag) };
    if flag != 0 {
        return;
    }
    let base = afw_state::game_base();
    if base == 0 {
        return;
    }
    unsafe {
        if !crate::vr::dual::game_scanner::is_committed_readable(base + RVA_G_VIEWPORT_IDX_A, 4)
            || !crate::vr::dual::game_scanner::is_committed_readable(
                base + RVA_FRUSTUM_FAR_RADIUS_GLOBAL,
                4,
            )
        {
            return;
        }
        let idx = *((base + RVA_G_VIEWPORT_IDX_A) as *const i32);
        if !(0..=3).contains(&idx) {
            return;
        }
        let vp = base + RVA_G_FRAME_VIEWPORTS + (idx as usize) * GRC_VIEWPORT_SIZE;
        if !crate::vr::dual::game_scanner::is_committed_readable(vp + 0x6D0, 0x48) {
            return;
        }
        if *((vp + 0x714) as *const u8) != 1 {
            return;
        }
        let shx = *((vp + 0x6F8) as *const f32);
        let shy = *((vp + 0x6FC) as *const f32);
        if !shx.is_finite() || !shy.is_finite() || (shx.abs() < 1e-6 && shy.abs() < 1e-6) {
            return;
        }
        let tan_h = *((vp + 0x6F0) as *const f32) * (1.0 + shx.abs().min(4.0));
        let tan_v = *((vp + 0x6F4) as *const f32) * (1.0 + shy.abs().min(4.0));
        let dist = *((vp + 0x6D0) as *const f32);
        if tan_h.is_finite() && tan_v.is_finite() && dist.is_finite() {
            let rad = (1.0 + tan_h * tan_h + tan_v * tan_v).sqrt() * dist;
            let dst = (base + RVA_FRUSTUM_FAR_RADIUS_GLOBAL) as *mut f32;
            if rad > dst.read_volatile() {
                dst.write_volatile(rad);
                let n = ASYM_FAR_RADIUS_HITS.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= 2 {
                    vlog!(
                        "[stereo-asym] expanded frustum far radius (0x0004_B9B0) #{n}: rad={rad:.2} sh=({shx:+.4},{shy:+.4})"
                    );
                }
            }
        }
    }
}

const RVA_CALL_BUILD_4PLANES_9E86FF: usize = 0x009E_86FF;
const BYTES_CALL_BUILD_4PLANES_9E86FF: [u8; 5] = [0xE8, 0xFC, 0x2F, 0x99, 0x04];
static ORIG_BUILD_4PLANES_9E86FF: AtomicUsize = AtomicUsize::new(0);
static ASYM_4PLANES_9E86FF_HITS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn hk_call_build_4planes_9e86ff(
    out: usize,
    cam_mtx: usize,
    sx_ptr: *const [f32; 4],
    sy_ptr: *const [f32; 4],
) {
    let orig: unsafe extern "system" fn(usize, usize, *const [f32; 4], *const [f32; 4]) =
        unsafe { core::mem::transmute(ORIG_BUILD_4PLANES_9E86FF.load(Ordering::Acquire)) };
    if cam_mtx >= 0xD0 && !sx_ptr.is_null() && !sy_ptr.is_null() {
        let vp = cam_mtx - 0xC0;
        if crate::vr::dual::game_scanner::is_committed_readable(vp + 0x6F0, 0x28) {
            unsafe {
                if *((vp + 0x714) as *const u8) == 1 {
                    let shx = *((vp + 0x6F8) as *const f32);
                    let shy = *((vp + 0x6FC) as *const f32);
                    if shx.is_finite() && shy.is_finite() && (shx.abs() > 1e-6 || shy.abs() > 1e-6)
                    {
                        let fx = 1.0 + shx.abs().min(4.0);
                        let fy = 1.0 + shy.abs().min(4.0);
                        let sx = sx_ptr.read_unaligned();
                        let sy = sy_ptr.read_unaligned();
                        let sx_new = AlignedVec4([sx[0] * fx, sx[1] * fx, sx[2] * fx, sx[3] * fx]);
                        let sy_new = AlignedVec4([sy[0] * fy, sy[1] * fy, sy[2] * fy, sy[3] * fy]);
                        let n = ASYM_4PLANES_9E86FF_HITS.fetch_add(1, Ordering::Relaxed) + 1;
                        if n <= 2 {
                            vlog!(
                                "[stereo-asym] expanded 4-plane frustum (0x009E_86FF) #{n}: sh=({shx:+.4},{shy:+.4}) x({fx:.3},{fy:.3})"
                            );
                        }
                        orig(out, cam_mtx, &sx_new.0, &sy_new.0);
                        return;
                    }
                }
            }
        }
    }
    unsafe { orig(out, cam_mtx, sx_ptr, sy_ptr) };
}

fn emit_asym_tan_expand(
    code: &mut Vec<u8>,
    target_xmm: u8,
    vp_is_r14: bool,
    shear_off: u32,
    bcast_xmm2: bool,
) {
    if vp_is_r14 {
        code.extend_from_slice(&[0x41, 0x80, 0xBE]);
    } else {
        code.extend_from_slice(&[0x80, 0xBA]);
    }
    code.extend_from_slice(&0x714u32.to_le_bytes());
    code.push(0x01);
    let jne_pos = code.len();
    code.extend_from_slice(&[0x75, 0x00]);
    if vp_is_r14 {
        code.extend_from_slice(&[0x41, 0x8B, 0x86]);
    } else {
        code.extend_from_slice(&[0x8B, 0x82]);
    }
    code.extend_from_slice(&shear_off.to_le_bytes());
    code.extend_from_slice(&[0x25, 0xFF, 0xFF, 0xFF, 0x7F]); // and eax, 0x7fffffff
    let jz_pos = code.len();
    code.extend_from_slice(&[0x74, 0x00]); // je skip
    code.extend_from_slice(&[0x3D, 0x00, 0x00, 0x80, 0x40]); // cmp eax, 4.0f (0x40800000)
    let ja_pos = code.len();
    code.extend_from_slice(&[0x77, 0x00]); // ja skip
    code.extend_from_slice(&[0xC4, 0x61, 0x79, 0x6E, 0xF0]); // vmovd xmm14, eax
    code.extend_from_slice(&[0xB8, 0x00, 0x00, 0x80, 0x3F]); // mov eax, 1.0f
    code.extend_from_slice(&[0xC4, 0x61, 0x79, 0x6E, 0xF8]); // vmovd xmm15, eax
    code.extend_from_slice(&[0xC4, 0x41, 0x0A, 0x58, 0xF7]); // vaddss xmm14, xmm14, xmm15
    let vv = (((!target_xmm) & 0xF) << 3) | 2;
    let modrm = 0xC0 | ((target_xmm & 7) << 3) | 6;
    code.extend_from_slice(&[0xC4, 0xC1, vv, 0x59, modrm]); // vmulss xmmT, xmmT, xmm14
    if bcast_xmm2 {
        code.extend_from_slice(&[0xC4, 0xE2, 0x79, 0x18, 0xD2]); // vbroadcastss xmm2, xmm2
    }
    let end = code.len();
    code[jne_pos + 1] = (end - (jne_pos + 2)) as u8;
    code[jz_pos + 1] = (end - (jz_pos + 2)) as u8;
    code[ja_pos + 1] = (end - (ja_pos + 2)) as u8;
}

fn build_asym_tan_stub(orig_bytes: &[u8], items: &[(u8, bool, u32, bool)]) -> Vec<u8> {
    let mut code = Vec::with_capacity(orig_bytes.len() + 160);
    code.extend_from_slice(orig_bytes);
    code.extend_from_slice(&[0x9C, 0x50, 0x48, 0x83, 0xEC, 0x20]); // pushfq; push rax; sub rsp, 0x20
    code.extend_from_slice(&[0xC5, 0x78, 0x11, 0x34, 0x24]); // vmovups [rsp], xmm14
    code.extend_from_slice(&[0xC5, 0x78, 0x11, 0x7C, 0x24, 0x10]); // vmovups [rsp+0x10], xmm15
    for &(tx, is_r14, off, bc) in items {
        emit_asym_tan_expand(&mut code, tx, is_r14, off, bc);
    }
    code.extend_from_slice(&[0xC5, 0x78, 0x10, 0x7C, 0x24, 0x10]); // vmovups xmm15, [rsp+0x10]
    code.extend_from_slice(&[0xC5, 0x78, 0x10, 0x34, 0x24]); // vmovups xmm14, [rsp]
    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x20, 0x58, 0x9D]); // add rsp, 0x20; pop rax; popfq
    code
}

const ASYM_TAN_STUB_SITES: &[(usize, &[u8], &[(u8, bool, u32, bool)], &str)] = &[
    (
        0x0542_1F22,
        &[
            0xC4, 0xC1, 0x72, 0x59, 0x8E, 0xF0, 0x06, 0x00, 0x00, 0xC4, 0xC1, 0x7A, 0x59, 0x86,
            0xF4, 0x06, 0x00, 0x00,
        ],
        &[(1, true, 0x6F8, false), (0, true, 0x6FC, false)],
        "0x0542_1F22(sub_145421E40)",
    ),
    (
        0x053B_6AF3,
        &[0xC4, 0xE2, 0x79, 0x18, 0x92, 0xF0, 0x06, 0x00, 0x00],
        &[(2, false, 0x6F8, true)],
        "0x053B_6AF3(sub_1453B65E0.x)",
    ),
    (
        0x053B_6B11,
        &[0xC4, 0xE2, 0x79, 0x18, 0x92, 0xF4, 0x06, 0x00, 0x00],
        &[(2, false, 0x6FC, true)],
        "0x053B_6B11(sub_1453B65E0.y)",
    ),
    (
        0x0004_6913,
        &[
            0xC4, 0xC1, 0x7A, 0x10, 0x86, 0xF4, 0x06, 0x00, 0x00, 0xC4, 0xC1, 0x7A, 0x10, 0xB6,
            0xF0, 0x06, 0x00, 0x00,
        ],
        &[(0, true, 0x6FC, false), (6, true, 0x6F8, false)],
        "0x0004_6913(sub_140046660)",
    ),
];

/// Single-Pass Global Auto-Exposure & Adapted-Luminance hooks (`sub_1417BD7F0` PostFX pipeline):
/// In stock Dual-Pass Stereo, `sub_1417BD7F0` runs on BOTH Pass 0 and Pass 1, flipping
/// `dword_14765A644` (`ExposureBuf[0 <-> 1]`) twice per frame, running `sub_1425F32E0` (Exposure
/// compute) & `sub_14119AB00` (`CalculateAdaptedLuminance`, `word_1487674F0[1 - p]`) twice per
/// frame -> creating a cross-eye exposure feedback oscillator (±2 EV binocular brightness rivalry
/// & full-screen luminance shimmer!). Running exposure computation once per frame and restoring
/// `dword_14765A644` before Pass 1 ensures BOTH eyes tonemap with bit-identical global exposure!
const RVA_POSTFX_MAIN: usize = 0x017B_D7F0;
const ENTRY_POSTFX_MAIN: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53,
];
const RVA_POSTFX_EXP_IDX: usize = 0x0765_A644; // dword_14765A644
const RVA_EXP_READBACK: usize = 0x00B9_6AA0; // sub_140B96AA0
const ENTRY_EXP_READBACK: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x10, 0x01, 0x00, 0x00,
];
const RVA_EXP_COMPUTE: usize = 0x025F_32E0; // sub_1425F32E0
const ENTRY_EXP_COMPUTE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58,
    0x48, 0x89, 0xD3,
];
const RVA_EXP_READBACK_COPY: usize = 0x01FB_4580; // sub_141FB4580
const ENTRY_EXP_READBACK_COPY: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0x00, 0x00, 0x00,
    0x89, 0xCB,
];
const RVA_CALC_ADAPTED_LUM: usize = 0x0119_AB00; // sub_14119AB00
const ENTRY_CALC_ADAPTED_LUM: &[u8] = &[
    0x48, 0x83, 0xEC, 0x48, 0xC5, 0xFA, 0x10, 0x81, 0x10, 0x02, 0x00, 0x00, 0xC5, 0xF0, 0x57, 0xC9,
    0xC5, 0xF8, 0x2E, 0xC1,
];

const RVA_CB1_REG_WORD: usize = 0x075E_ACB8;
const RVA_CB2_REG_WORD: usize = 0x075E_ACBA;
const RVA_CB_DEDUP_CACHE: usize = 0x075E_8F34;
const RVA_G_FRAME_VIEWPORTS: usize = 0x0A94_BBB0;
const RVA_G_VIEWPORT_IDX_A: usize = 0x0A21_0D10;
const RVA_G_VIEWPORT_IDX_B: usize = 0x0A21_0D14;
/// `SetLocalLightCamOffset(const Vec4* offset)` (`sub_14525C1F0`): writes `offset.xyz` into
/// `qword_148FCAEC0[slot] + 0xDC..0xE4` (`g_LightingGlobals + 220`), which `s950_cs`
/// (`tiled_lighting_standard`) adds to `(LightShadowMatrix.t + P_eye)` when sampling local
/// shadow maps. Main-scene passes hardcode `(0,0,0)` assuming `EyePos == UnionPos`; under
/// Stereo we pass `EyePos - UnionPos` (matching Rockstar's own `a2 == 43` reflection path at
/// `0x140205601`) so every local shadow map evaluates at exact `P_world - LightPos` in both eyes!
/// Hooked at all 8 `E8 rel32` call sites so we chain cleanly with VODKA 0.6.3's own inline patch
/// at `sub_14525C1F0` (`e9 ...`).
const CALL_SET_LOCAL_LIGHT_CAM_OFFSET_SITES: [(usize, [u8; 5]); 8] = [
    (0x0020_4DC9, [0xE8, 0x22, 0x74, 0x05, 0x05]), // sub_140204cb0 (main pass)
    (0x0020_5623, [0xE8, 0xC8, 0x6B, 0x05, 0x05]), // sub_140204cb0 (subview a2==43)
    (0x0079_EA67, [0xE8, 0x84, 0xD7, 0xAB, 0x04]), // sub_14079e9b0 (tiled lighting)
    (0x009E_2A43, [0xE8, 0xA8, 0x97, 0x87, 0x04]), // sub_1409e2950
    (0x00A8_BB94, [0xE8, 0x57, 0x06, 0x7D, 0x04]), // sub_140a8bac0
    (0x00B4_80C5, [0xE8, 0x26, 0x41, 0x71, 0x04]), // sub_140b480b0
    (0x00B5_61B1, [0xE8, 0x3A, 0x60, 0x70, 0x04]), // sub_140b56150
    (0x0525_BB1A, [0xE8, 0xD1, 0x06, 0x00, 0x00]), // sub_14525bb00
];

/// `grcViewport::RegeneratePerspective(grcViewport*)` — natively rebuilds `+0x80` proj, `+0x180` prevProj,
/// `+0x2C0`/`+0x3C0` cam-relative projs, and all 6 frustum planes from `+0x6D8/+0x6DC/+0x6F8/+0x708`!
const RVA_REGEN_PERSPECTIVE: usize = 0x04FA_2370;
/// `grcViewport::SetJitterFlagAndRegen(grcViewport*, u8)` (`sub_145355850`).
const RVA_VP_SET_JITTER_FLAG: usize = 0x0535_5850;
/// `grcViewport::SetCameraMatrix(grcViewport*, const Mat4*, u8)` (`sub_144FA32F0`).
const RVA_VP_SET_CAM_MATRIX: usize = 0x04FA_32F0;
/// `grcViewport::BuildViewProj(const grcViewport*, Mat4* out)` (`sub_14022ECA0`).
const RVA_VP_BUILD_VIEW_PROJ: usize = 0x0022_ECA0;
/// `grcViewport::RebuildDerivedMatrices(grcViewport*)` (`sub_145432220`) — pure SIMD rebuild of
/// cached `+0x5C0..+0x5FF` (`ViewProj` read by `SetWorldMtxSector`) & frustum planes.
const RVA_VP_REBUILD_DERIVED: usize = 0x0543_2220;

const GRC_VIEWPORT_SIZE: usize = 1840;

static ORIG_EXECUTE_DRAW_LISTS: AtomicUsize = AtomicUsize::new(0);
static ORIG_SUBRENDER_EXEC_ONE: AtomicUsize = AtomicUsize::new(0);
static ORIG_FREE_DRAW_LIST: AtomicUsize = AtomicUsize::new(0);
static ORIG_UPLOAD_GLOBAL_MATRICES: AtomicUsize = AtomicUsize::new(0);
static ORIG_COMPUTE_UPLOAD_GLOBAL_MATRICES: AtomicUsize = AtomicUsize::new(0);
static ORIG_HAIR_SIM: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];
static ORIG_SET_CURRENT_VIEWPORT: AtomicUsize = AtomicUsize::new(0);
static ORIG_COMPUTE_DEFERRED_PROJ: AtomicUsize = AtomicUsize::new(0);
static ORIG_RTDIR_UPLOAD_CB: AtomicUsize = AtomicUsize::new(0);
static ORIG_CASCADE_SHADOW_UPLOAD_CB: AtomicUsize = AtomicUsize::new(0);
static ORIG_DISPATCH_INSTANCE_CULLING: AtomicUsize = AtomicUsize::new(0);
static ORIG_POSTFX_MAIN: AtomicUsize = AtomicUsize::new(0);
static ORIG_EXP_READBACK: AtomicUsize = AtomicUsize::new(0);
static ORIG_EXP_COMPUTE: AtomicUsize = AtomicUsize::new(0);
static ORIG_EXP_READBACK_COPY: AtomicUsize = AtomicUsize::new(0);
static ORIG_CALC_ADAPTED_LUM: AtomicUsize = AtomicUsize::new(0);
/// Verified Pass 0 <-> Pass 1 Write-Race Call Sites (Static IDA + Live x64dbg + Visual audited):
/// - `dl62` (`sub_142246990`):
///   - `0x0224_69E8` (`call sub_1409F47D0`) & `0x0224_6A10` (`call sub_141F90F20`): frame-constant
///     2-slot `LockBuffer` (`qword_14A9D60C8`, `qword_1485644C0`) re-uploads into the SAME `frame % 2`
///     GPU slot while Pass 0 GPU is still reading it under `overlapped replay`! Skip on Pass 1.
///   - NOTE: `0x0224_6A1A` (`sub_1425E0AC0`, `dword_147651188` + `xmmword_147651190[64]`) MUST run on
///     BOTH Pass 0 & Pass 1: `xmmword_147651190` gates per-eye glass/refraction scene-color copies
///     (`sub_1404D5880`) and flipping `dword_147651188` gives Eye 0 & Eye 1 separate GPU RT slots!
/// - `dl36a` (`sub_140D3AC70`):
///   - `0x00D3_AE49` (`call sub_140B5C790 -> sub_140B5C7B0`): 1.5 MB frame-constant `memcpy` into
///     2-slot `LockBuffer` (`qword_14983C140`). Skipping on Pass 1 eliminates CPU->GPU overwrite + saves 1.5 MB/f!
/// - `dl64` (`sub_142246A40`):
///   - `0x0224_6A44` (`call sub_143EFD050`): `lock inc dword_149930718` (`DeferredDeleteQueue`, `frame + 4`).
///     Skipping on Pass 0 increments 1×/frame at Pass 1 end, preserving full 4-frame GPU resource lifetime!
///   - NOTE: `0x0224_6A49` (`sub_140324090 -> sub_140A9AA30`, `dword_14A92D658`) MUST stay paired with
///     `GpuParticleUpdate` so Pass 1 writes into the opposite GPU particle buffer (`slot 0` vs `slot 1`)!
const RVA_CALL_DL62_LOCKBUF_A: usize = 0x0224_69E8;
const BYTES_CALL_DL62_LOCKBUF_A: [u8; 5] = [0xE8, 0xE3, 0xDD, 0x7A, 0xFE];
const RVA_CALL_DL62_LOCKBUF_B: usize = 0x0224_6A10;
const BYTES_CALL_DL62_LOCKBUF_B: [u8; 5] = [0xE8, 0x0B, 0xA5, 0xD4, 0xFF];
const RVA_CALL_DL36A_LOCKBUF: usize = 0x00D3_AE49;
const BYTES_CALL_DL36A_LOCKBUF: [u8; 5] = [0xE8, 0x42, 0x19, 0xE2, 0xFF];
const RVA_CALL_DL64_DEF_DEL_INC: usize = 0x0224_6A44;
const BYTES_CALL_DL64_DEF_DEL_INC: [u8; 5] = [0xE8, 0x07, 0x66, 0xCB, 0x01];

static ORIG_DL62_LOCKBUF_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL62_LOCKBUF_B: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL36A_LOCKBUF: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL64_DEF_DEL_INC: AtomicUsize = AtomicUsize::new(0);
static DP_RACE_SKIPS: AtomicU64 = AtomicU64::new(0);

static ORIG_SET_LOCAL_LIGHT_CAM_OFFSET: AtomicUsize = AtomicUsize::new(0);
static SAVED_POSTFX_EXP_IDX: AtomicU32 = AtomicU32::new(0);
static SAVED_POSTFX_EXP_VALID: AtomicBool = AtomicBool::new(false);
static HOLD_EXPOSURE: AtomicBool = AtomicBool::new(false);
static DP_EXP_SYNC_SKIPS: AtomicU64 = AtomicU64::new(0);
static DP_LUM_SYNC_SKIPS: AtomicU64 = AtomicU64::new(0);
static DP_CULL_CB_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_VP_SET_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_DEF_PROJ_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_RTDIR_CB_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_CSM_CB_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_COMP_MAT_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_HAIR_SIM_SKIPS: AtomicU64 = AtomicU64::new(0);
static CASCADE_CB_LOCK: Mutex<()> = Mutex::new(());
static INSTALLED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct DualPassFrameCtx {
    rec: AfwFrameRecord,
    eye: usize,
    /// Saved pre-stereo Two-Eye Union matrices from `g_FrameViewports[render_slot] + 0x280`
    /// so `hk_upload_global_matrices` is 100% idempotent (NEVER double-applies IPD or shear!)
    /// and SPS Geometry Pass 0 always gets the exact Union Frustum!
    has_union_snap: bool,
    union_rel_view: [[f32; 4]; 4],
    union_proj: [[f32; 4]; 4],
    union_rel_inv: [[f32; 4]; 4],
    union_prev_rel_view: [[f32; 4]; 4],
    union_prev_proj: [[f32; 4]; 4],
    // Camera-relative translations use a common world sector in both passes.
    eye_rel_view: [[[f32; 4]; 4]; 2],
    eye_rel_inv: [[[f32; 4]; 4]; 2],
    eye_prev_rel_view: [[[f32; 4]; 4]; 2],
    eye_prev_rel_view_eye_origin: [[[f32; 4]; 4]; 2],
}

/// `sub_140CD7320` @ `0x00CD_7552`: `call sub_1401F6330` (10 integer/pointer args).
/// Fires strictly AFTER `qword_1475E0E78` is acquired (proving every prior `Present` on VODKA's
/// flip thread has completely returned!) and strictly BEFORE the new `PresentX` is pushed to the
/// flip thread — arming `DP_PRESENT_PHASE` here makes 1-frame Present phase desync mathematically
/// impossible even with Triple-Buffered 1-stereo-frame CPU/GPU pipelining!
const RVA_CALL_PRESENTX_DISPATCH: usize = 0x00CD_7552;
const BYTES_CALL_PRESENTX_DISPATCH: [u8; 5] = [0xE8, 0xD9, 0xED, 0x51, 0xFF];
static ORIG_PRESENTX_DISPATCH: AtomicUsize = AtomicUsize::new(0);
static DP_PRESENTX_ARMED_TOK: AtomicU64 = AtomicU64::new(0);
unsafe extern "system" fn hk_presentx_dispatch(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
    a9: usize,
    a10: usize,
) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) {
        let pass = DP_ACTIVE_PASS.load(Ordering::Acquire);
        if pass <= 1 {
            let tok = arm_present_phase(pass + 1);
            DP_PRESENTX_ARMED_TOK.store(tok, Ordering::Release);
        }
    }
    let orig: unsafe extern "system" fn(
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> usize = unsafe { core::mem::transmute(ORIG_PRESENTX_DISPATCH.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10) }
}

#[repr(C, align(16))]
struct AlignedSector16([u8; 16]);

#[inline]
fn is_gbuffer_dl_type(dl_type: u32) -> bool {
    dl_type == 35 || (65..=82).contains(&dl_type)
}

/// 3D scene-geometry draw lists (`dl35/65..=82` GBuffer + `dl9/10/12/13/14` Trees/DrawScene/PTFX/Forward
/// Glass/Taillights/Sunglasses/Screens) whose meshes use `UnionPos`-relative transforms (`SetWorldMtx`
/// or Update-Thread instance buffers) and whose shaders reconstruct `P_world = P_rel - cb48[+0xC0]`.
#[inline]
fn is_scene_geometry_dl_type(dl_type: u32) -> bool {
    is_gbuffer_dl_type(dl_type) || matches!(dl_type, 9 | 10 | 12 | 13 | 14)
}

pub fn per_eye_dl83_enabled() -> bool {
    false
}

#[inline]
fn encode_eye_sector(fctx: &DualPassFrameCtx, eye: usize) -> [u8; 16] {
    let e = eye & 1;
    let ep = super::math::Vec3 {
        x: fctx.rec.cam_eye[e][3][0],
        y: fctx.rec.cam_eye[e][3][1],
        z: fctx.rec.cam_eye[e][3][2],
    };
    super::vrik::encode_rage_sector_pos(ep)
}

#[inline]
fn encode_union_sector(fctx: &DualPassFrameCtx) -> [u8; 16] {
    let up = super::math::Vec3 {
        x: fctx.rec.union_cam[3][0],
        y: fctx.rec.union_cam[3][1],
        z: fctx.rec.union_cam[3][2],
    };
    super::vrik::encode_rage_sector_pos(up)
}

static DP_ACTIVE: AtomicBool = AtomicBool::new(false);
static DP_PREV_WAS_DUAL_PASS: AtomicBool = AtomicBool::new(false);
static DP_DEFER_FREE: AtomicBool = AtomicBool::new(false);
static DP_ACTIVE_EYE: AtomicU32 = AtomicU32::new(0);
static DP_ACTIVE_PASS: AtomicU32 = AtomicU32::new(0);
static DP_FRAME_CTX: RwLock<Option<DualPassFrameCtx>> = RwLock::new(None);
static DP_FRAME_CTX_GEN: AtomicU64 = AtomicU64::new(0);
static DP_DEFERRED_DLS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
static DP_FRAMES_COMPLETED: AtomicU64 = AtomicU64::new(0);
static DP_PASS0_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static DP_MAT_OVERRIDES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Present-thread <-> Render-thread FIFO handshake for Stage 1 Dual-Pass / Stage 2 Hybrid SPS Stereo.
///
/// Converting the handshake from a single slot to a bounded FIFO (`len <= 2`) lets the Render Thread
/// wake as soon as `NVSDK_NGX_D3D12_EvaluateFeature` (`afw_state::push_dlss_frame`) finishes on
/// VODKA's Host GPU thread — BEFORE VODKA's `gpu_wait_ms` (`15–68 ms`)!
/// - Pass 1 CPU recording (`~8 ms`) overlaps Pass 0's `gpu_wait_ms` (`100%` free!).
/// - Frame `N+1` Game Update + Pass 0 CPU recording (`~23 ms`) overlaps Pass 1's `gpu_wait_ms`!
/// - `PendingPresent.rec` preserves Frame `N`'s exact `AfwFrameRecord` for `xrEndFrame` (0 pose drift).
struct PendingPresent {
    pass: u32,
    token: u64,
    rec: AfwFrameRecord,
}

struct DualPassSync {
    queue: std::collections::VecDeque<PendingPresent>,
    token: u64,
    completed_token: u64,
    completed_ok: bool,
}

static DP_SYNC: (Mutex<DualPassSync>, Condvar) = (
    Mutex::new(DualPassSync {
        queue: std::collections::VecDeque::new(),
        token: 0,
        completed_token: 0,
        completed_ok: false,
    }),
    Condvar::new(),
);
static DP_EARLY_DLSS_WAKE_HITS: AtomicU64 = AtomicU64::new(0);

/// Early-DLSS Wake pipelining (`early wake`, default `false`): wakes Render Thread
/// once `NVSDK_NGX_D3D12_EvaluateFeature` returns on VODKA's Host thread. Default `false` because
/// under `LARP_ASYNC_COMPUTE=1`, async-compute RT dispatches can still call `SetPipelineState`
/// (`sps_d3d12` `rq` swap) after `dl15` DLSS returns, while `bb=(3,3)` + deferred `EndFrame` fence
/// already keeps GPU utilization at `99.4%–100.0%` with 100% exact `rq=(N,N)` parity!
fn early_dlss_wake_enabled() -> bool {
    false
}

#[repr(C, align(32))]
struct AlignedMatrixBlock([u8; 384]);

#[repr(C, align(64))]
struct AlignedViewport([u8; GRC_VIEWPORT_SIZE]);

thread_local! {
    /// Current `dlDrawList*` active on this render / subrender thread.
    static TLS_CUR_DL: Cell<usize> = const { Cell::new(0) };
    /// Current `dlDrawList->type_id` active on this thread (`u32::MAX` when none).
    static TLS_CUR_DL_TYPE: Cell<u32> = const { Cell::new(u32::MAX) };
    /// Per-thread, per-eye 16-slot ring of 64-byte-aligned `grcViewport` scratch copies passed to
    /// `grcViewport::SetCurrent` (`TLS[+4792]`) so nested `prev = SetCurrent(inner); ...; SetCurrent(prev)`
    /// calls and in-place mutations of `TLS[+4792]` (`sub_1411CE1A0` clip-plane scopes in `dl01`)
    /// NEVER alias or overwrite an outer viewport!
    static TLS_EYE_VPS: UnsafeCell<[[AlignedViewport; 16]; 2]> = const {
        UnsafeCell::new([
            [const { AlignedViewport([0u8; GRC_VIEWPORT_SIZE]) }; 16],
            [const { AlignedViewport([0u8; GRC_VIEWPORT_SIZE]) }; 16],
        ])
    };
    static TLS_EYE_VP_RING_IDX: Cell<[usize; 2]> = const { Cell::new([0, 0]) };
    /// Per-thread scratch viewport used by `hk_compute_deferred_proj` (`sub_144E6C030`) so
    /// local-copy callers (e.g. `dl36` `sub_14545BFA0`) NEVER overwrite `TLS_EYE_VPS` or
    /// compute Union screen-to-world rays on Eye 0!
    static TLS_DEFERRED_VP: UnsafeCell<AlignedViewport> = const {
        UnsafeCell::new(AlignedViewport([0u8; GRC_VIEWPORT_SIZE]))
    };
    /// Dedicated per-thread scratch viewport for per-eye `dl83` (`InstanceCulling`) so `*(a1 + 8)`
    /// never aliases `TLS_DEFERRED_VP` or `TLS_EYE_VPS` while `sub_14047E1B0` executes!
    static TLS_CULL_VP: UnsafeCell<AlignedViewport> = const {
        UnsafeCell::new(AlignedViewport([0u8; GRC_VIEWPORT_SIZE]))
    };
    /// Active `(eye0_cb_idx, eye1_cb_idx, new_out56_ptr)` tuple during Pass-1 `dl83` batch re-dispatch
    /// so `hk_dl83_add_batch` skips `sub_144E4AF00` and clones only `*(batch_a3 + 96)` with `eye1_cb_idx`
    /// and `v81[22]` pointing to Eye 1's fresh `[0, 1, 1, 0]` `DispatchMeshIndirect` buffer!
    static TLS_DL83_PASS1_SWAP: Cell<Option<(u32, u32, usize)>> = const { Cell::new(None) };
    /// Saved `(batch_a3, orig_v81)` entries swapped by `hk_dl83_add_batch` on Pass 1, restored
    /// immediately after `sub_14047E1B0` finishes.
    static TLS_DL83_SAVED_V81: UnsafeCell<Vec<(usize, usize)>> = const { UnsafeCell::new(Vec::new()) };
    /// Lock-free generation-cached snapshot of `DP_FRAME_CTX` eliminating RwLock cache-line
    /// contention across VODKA's 8 parallel subrender worker threads!
    static TLS_DP_FCTX: Cell<(u64, Option<DualPassFrameCtx>)> = const { Cell::new((0, None)) };
}

#[inline]
fn get_dp_frame_ctx() -> Option<DualPassFrameCtx> {
    let cur_gen = DP_FRAME_CTX_GEN.load(Ordering::Acquire);
    if cur_gen == 0 {
        return None;
    }
    TLS_DP_FCTX.with(|c| {
        let (cg, val) = c.get();
        if cg == cur_gen {
            return val;
        }
        let fresh = *DP_FRAME_CTX.read().unwrap_or_else(|e| e.into_inner());
        c.set((cur_gen, fresh));
        fresh
    })
}

#[inline]
fn set_dp_frame_ctx(val: Option<DualPassFrameCtx>) {
    {
        let mut ctx = DP_FRAME_CTX.write().unwrap_or_else(|e| e.into_inner());
        *ctx = val;
    }
    let next = DP_FRAME_CTX_GEN
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    if next == 0 {
        DP_FRAME_CTX_GEN.store(1, Ordering::Release);
    }
}

/// Returns the active `dlDrawList->type_id` on the current subrender worker thread, if any.
#[inline]
pub fn current_dl_type() -> Option<u32> {
    let t = TLS_CUR_DL_TYPE.with(|c| c.get());
    if t == u32::MAX { None } else { Some(t) }
}

/// Returns `Some(eye)` (`0` or `1`) while Stage 1 Dual-Pass / Stage 2 Hybrid SPS is executing.
pub fn dual_pass_active_eye() -> Option<usize> {
    if DP_ACTIVE.load(Ordering::Acquire) {
        Some((DP_ACTIVE_EYE.load(Ordering::Acquire) & 1) as usize)
    } else {
        None
    }
}

// Read the actual replay camera, not an assumed left/right sign. Both
// recordings trace the same TLAS built about the union camera. For a point
// reconstructed relative to its eye, P - E + (E - U) = P - U.
fn shared_probe_offset(eye: [f32; 4], union: [f32; 4]) -> [f32; 3] {
    let delta = std::array::from_fn(|i| eye[i] - union[i]);
    if delta.iter().map(|x| x * x).sum::<f32>() <= 0.15 * 0.15 {
        delta
    } else {
        [0.; 3]
    }
}

pub(super) fn local_shadow_eye_pass(eye: usize) -> bool {
    get_dp_frame_ctx().is_some_and(|ctx| ctx.eye == eye)
        && !current_dl_type().is_some_and(|dl| is_shared_once_dl_type(dl) || is_shadow_map_dl_type(dl))
}

pub(crate) fn probe_offset() -> [f32; 3] {
    if !DP_ACTIVE.load(Ordering::Acquire) {
        return [0.; 3];
    }
    let Some(ctx) = get_dp_frame_ctx() else {
        return [0.; 3];
    };
    shared_probe_offset(ctx.rec.cam_eye[ctx.eye & 1][3], ctx.rec.union_cam[3])
}

/// What this thread records now: the frame's generation, the eye and the
/// draw list. Cheap, to be compared at every call.
#[inline]
pub(super) fn recording_key() -> Option<(u64, usize, u32)> {
    let eye = dual_pass_active_eye()?;
    Some((DP_FRAME_CTX_GEN.load(Ordering::Acquire), eye, TLS_CUR_DL_TYPE.with(|c| c.get())))
}

/// The camera of `eye`, negated.
pub(super) fn negative_eye(eye: usize) -> Option<[f32; 3]> {
    let rec = get_dp_frame_ctx()?.rec;
    Some([0, 1, 2].map(|i| -rec.cam_eye[eye & 1][3][i]))
}

/// Returns the active stereo pass (`0` or `1`) while native stereo is executing.
#[allow(dead_code)]
pub fn dual_pass_active_pass() -> Option<u32> {
    if DP_ACTIVE.load(Ordering::Acquire) {
        Some(DP_ACTIVE_PASS.load(Ordering::Acquire))
    } else {
        None
    }
}

/// Returns the active frame record while native stereo is executing.
#[allow(dead_code)]
pub fn active_stereo_record() -> Option<AfwFrameRecord> {
    if !DP_ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    DP_FRAME_CTX
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map(|c| c.rec)
}

/// Returns the oldest queued Dual-Pass frame record and pass (`0` = Eye 0 capture, `1` = Eye 1
/// stereo submit) for `d3d12_hooks::on_present` in strict FIFO order.
pub fn dual_pass_present_phase() -> Option<(u32, u64, AfwFrameRecord)> {
    let (lock, _) = &DP_SYNC;
    let s = lock.lock().unwrap_or_else(|e| e.into_inner());
    let front = s.queue.front()?;
    Some((front.pass, front.token, front.rec))
}

/// Called from `d3d12_hooks::on_present` once Pass 0 (Eye 0 capture) or Pass 1 (Eye 1 submit) completes.
pub fn signal_dual_pass_present_done(token: u64, presented: bool) {
    let (lock, cv) = &DP_SYNC;
    let mut s = lock.lock().unwrap_or_else(|e| e.into_inner());
    while let Some(front) = s.queue.front() {
        if front.token <= token {
            s.queue.pop_front();
        } else {
            break;
        }
    }
    if token > s.completed_token {
        s.completed_token = token;
        s.completed_ok = presented;
    }
    cv.notify_all();
}

/// Called from `afw_state::push_dlss_frame` right after `NVSDK_NGX_D3D12_EvaluateFeature` returns on
/// VODKA's Host GPU thread — BEFORE VODKA's `gpu_wait_ms`! Allows the Render Thread to start recording
/// the next pass / next frame immediately in parallel with GPU execution.
pub fn signal_dual_pass_dlss_done(eye: usize) {
    let (lock, cv) = &DP_SYNC;
    let _s = lock.lock().unwrap_or_else(|e| e.into_inner());
    DP_DLSS_EYE_SEQ[eye & 1].fetch_add(1, Ordering::Release);
    cv.notify_all();
}

static DP_DLSS_EYE_SEQ: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn arm_present_phase(phase_1_or_2: u32) -> u64 {
    let rec = get_dp_frame_ctx()
        .map(|c| c.rec)
        .or_else(afw_state::lookup_render_record);
    let (lock, _) = &DP_SYNC;
    let mut s = lock.lock().unwrap_or_else(|e| e.into_inner());
    s.token = s.token.wrapping_add(1);
    let tok = s.token;
    if let Some(rec) = rec {
        s.queue.push_back(PendingPresent {
            pass: phase_1_or_2.saturating_sub(1),
            token: tok,
            rec,
        });
        while s.queue.len() > 4 {
            s.queue.pop_front();
        }
    }
    tok
}

fn wait_present_phase(
    token: u64,
    early_dlss_eye_target: Option<(usize, u64)>,
    timeout: Duration,
) -> bool {
    let (lock, cv) = &DP_SYNC;
    let mut s = lock.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = Instant::now() + timeout;
    loop {
        if s.completed_token >= token {
            return s.completed_token == token && s.completed_ok;
        }
        if let Some((eye, need_seq)) = early_dlss_eye_target {
            if DP_DLSS_EYE_SEQ[eye & 1].load(Ordering::Acquire) >= need_seq {
                DP_EARLY_DLSS_WAKE_HITS.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            s.queue.retain(|p| p.token > token);
            return false;
        }
        let (guard, res) = cv.wait_timeout(s, rem).unwrap_or_else(|e| e.into_inner());
        s = guard;
        if res.timed_out() && s.completed_token < token {
            if let Some((eye, need_seq)) = early_dlss_eye_target {
                if DP_DLSS_EYE_SEQ[eye & 1].load(Ordering::Acquire) >= need_seq {
                    DP_EARLY_DLSS_WAKE_HITS.fetch_add(1, Ordering::Relaxed);
                    return true;
                }
            }
            s.queue.retain(|p| p.token > token);
            return false;
        }
    }
}

/// Drains any pipelined in-flight `PendingPresent` entries before transitioning back to single-pass/Menu.
fn drain_pending_presents(timeout: Duration) {
    let last_tok = {
        let (lock, _) = &DP_SYNC;
        let s = lock.lock().unwrap_or_else(|e| e.into_inner());
        s.queue.back().map(|p| p.token).unwrap_or(0)
    };
    if last_tok != 0 {
        let _ = wait_present_phase(last_tok, None, timeout);
    }
}

/// Resets `grcContext` CB dedup cache `dword_1475E8F34[0..6]` to `0xFFFF_FFFF` so Eye 1 CB
/// uploads are never skipped by identical context-counter checks.
pub unsafe fn invalidate_cb_dedup_cache(base: usize) {
    if base == 0 {
        return;
    }
    let cache = (base + RVA_CB_DEDUP_CACHE) as *mut u32;
    for i in 0..6 {
        unsafe { cache.add(i).write_volatile(0xFFFF_FFFF) };
    }
}

/// Returns true if draw-list `type_id` is empirically & IDA-verified Shared-Once / One-Shot:
/// - `83..=89`: Shared GPU instance culling batches (`dl83` = `sub_14200DFB0` main GBuffer culling,
///   `dl84` = 5× shadow cascades, `dl85..89` = paraboloid/reflection culling). `dl83` uses an
///   incrementing async-compute fence (`sub_14047DFC0/E030`) so it MUST run once on Pass 0; inside
///   `hk_dispatch_instance_culling` we preserve the 6 Union frustum planes (`+0x08..+0x68`, covering
///   100% of BOTH Eye 0 and Eye 1!) while aligning Hi-Z `projMtx` (`+0x144..+0x183`) 1:1 with Eye 0's
///   asymmetric `depth_pyramid`!
/// - `90`: One-shot Update->Render semaphore sync (`sub_140527B80`)
/// - `21`: `DL_PARABOLOID_SHADOWS` (`0x140657290`, 10x/frame, ~744 local shadow draws/f, `cam_match=0`)
/// - `22..=26`: Sun Cascade Shadow Maps 0..3 (world-space ortho maps, shared once with Union frustum!)
/// - `37, 78`: `DL_BUILD_BVH` (`sub_14093CD30 -> sub_1416EF290`, world-space BVH build, ~14 ms CPU!)
/// - `6, 7, 17, 18, 19, 29, 33, 34, 44`: Bink, Script, WaterSurface sim, ReflectionMap,
///   IndirectLighting probes, Phone RT, VirtualTextureUpdate, HeightMap, TrailMap (`cam_match=0`)
/// - NOTE: `dl30` (`sub_140FDAAE0`, 2D Scaleform HUD) MUST run on BOTH Pass 0 and Pass 1!
///   Skipping `dl30` on Pass 1 caused Eye-0-only monocular HUD rivalry (3 bars + toast boxes drawn
///   on Eye 0 and invisible on Eye 1) and left rotated `UI_PLANE_SWAPCHAIN` buffers empty on Pass 1!
///
/// - `03`, `04`: Pre-Scene / Pre-Lighting frame-constant 20 KB GPU upload (`sub_14082F3D0` copies
///   `qword_14766C550 + 20480 * g_ViewportIdxB` -> single shared `qword_147676560`). Sharing once
///   on Pass 0 eliminates the Pass 0/1 `COPY_DEST` race on `qword_147676560` & saves 4 GPU WFI barriers!
/// - `08`: Ped/Vehicle world-space damage & UV RT updates (`sub_140986AF0 -> sub_144FC67A0`,
///   eye-independent UV decal/damage stamping) — sharing once prevents double-stamping & Pass 0/1 race!
/// - `41`: Aux Reflection / Portal RT (`sub_143299FA0 -> sub_143298770(a1, qword_148527BB8)`),
///   paired with already-shared-once `dl89` GPU cull — eliminates Pass 0/1 overwrite of `qword_148527BB8`!
/// - `42`: `DL_PUDDLE_DETECT` (`sub_14122D9D0` -> `puddleDetectCS`, world-space top-down puddle/rain
///   map, verified in IDA + 0.1/255 Sunset Fog L/R parity; saves ~2.2ms CPU + GPU per frame!)
/// - `45`: `DL_WATER_REFLECTION` (`sub_140F23EB0`, single shared planar water reflection RT `sub_1453CB960()`,
///   paired with already-shared-once `dl87` Union GPU cull — sharing once eliminates Pass 0/1 race on the
///   planar reflection texture & cuts redundant Pass-1 reflection draws + barriers!)
/// - `dl36_b` (`type_id == 36 && exec_rva == 0x0044_13B0` -> `sub_1415298E0`, pre-GBuffer world-space
///   weather/sky pre-pass at index 2, verified 0.3/255 Sunset Fog L/R parity; saves ~3–5ms CPU while
///   keeping `dl36_a` `0x00D3_AC60` -> `sub_14545BFA0` volumetric fog/sun scattering per-eye!).
/// - NOTE: `40, 46, 47, 48` run AFTER GBuffer (`dl82`) & Shadow Maps (`dl23..26`) right before
///   `dl01` (`DL_LIGHTING`), reading per-eye GBuffer/depth/camera. They MUST run per-eye on Pass 0 & 1!
#[inline]
fn is_shared_once_dl_type(type_id: u32) -> bool {
    matches!(
        type_id,
        3 | 4
            | 6
            | 7
            | 8
            | 17
            | 18
            | 19
            | 21
            | 22
            | 23
            | 24
            | 25
            | 26
            | 29
            | 33
            | 34
            | 37
            | 41
            | 42
            | 44
            | 45
            | 78
            | 84..=90
    ) || mono_mirror(type_id)
        || type_id == 83
}

// DL43 uses a single set of mirror constants shared by the two passes.
fn mono_mirror(ty: u32) -> bool {
    ty == 43
}

/// Per-instance shared-once check (distinguishes `dl36_b` pre-GBuffer world-space pass `0x0044_13B0`
/// from `dl36_a` per-eye volumetric fog/scattering `0x00D3_AC60`).
#[inline]
fn is_shared_once_dl_instance(dl_ptr: usize, type_id: u32, base: usize) -> bool {
    if is_shared_once_dl_type(type_id) {
        return true;
    }
    if type_id == 36 && dl_ptr > 0x10000 && base != 0 {
        let exec_rva = unsafe { *((dl_ptr + 8) as *const usize) }.saturating_sub(base);
        if exec_rva == 0x0044_13B0 {
            return true;
        }
    }
    false
}

#[inline]
fn is_shadow_map_dl_type(dl_type: u32) -> bool {
    // Only Sun Cascade Shadow Maps (`dl22..=26`, right after GBuffer `dl82` and right before `dl48/27`)
    // cull against `g_FrameViewports`. `dl21` (`ParaboloidShadows`, `sub_140657290`) runs early in the
    // frame before GBuffer using its own local cubemap viewports (`a1 + 876`) and must NOT trigger the
    // Pass-0 Union viewport switch prematurely!
    matches!(dl_type, 22..=26)
}

struct VpSyncState {
    vp_addr: usize,
    base: usize,
    saved_union: [u8; GRC_VIEWPORT_SIZE],
}

#[repr(C, align(64))]
struct AlignedUnionVp([u8; GRC_VIEWPORT_SIZE]);

static mut PASS0_UNION_VP_COPY: AlignedUnionVp = AlignedUnionVp([0u8; GRC_VIEWPORT_SIZE]);
static PASS0_UNION_VP_VALID: AtomicBool = AtomicBool::new(false);
static ORIG_CSM_FRUSTUM_CULL: AtomicUsize = AtomicUsize::new(0);
static DP_CSM_UNION_FRUSTUM_HITS: AtomicU64 = AtomicU64::new(0);

/// Sole call site of `sub_142050590` inside Sun Cascade Shadows (`sub_14111C550` @ `0x14111C917`).
/// Using a call-site hook avoids touching `sub_142050590`'s prologue (which VODKA already detours!).
const RVA_CALL_CSM_FRUSTUM_CULL: usize = 0x0111_C917;
const BYTES_CALL_CSM_FRUSTUM_CULL: [u8; 5] = [0xE8, 0x74, 0x3C, 0xF3, 0x00];

/// Lock-free Union frustum feeder for Sun Cascade Shadows (`dl23..dl26`):
/// passes `&PASS0_UNION_VP_COPY + 0x560` directly as `a6` so `g_FrameViewports[render_slot]`
/// NEVER has to be mutated back to Union mid-Pass-0 — eliminating the 21 ms `PASS0_VP_TRANSITION_LOCK`
/// spin-wait deadlock between `dl78` (BVH), `dl23..26` (Sun Cascades), and `dl48/27/40/01`!
unsafe extern "system" fn hk_csm_frustum_cull(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: f32,
    a5: f32,
    a6: usize,
) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, usize, f32, f32, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_CSM_FRUSTUM_CULL.load(Ordering::Acquire)) };
    let planes_ptr =
        if DP_ACTIVE.load(Ordering::Acquire) && PASS0_UNION_VP_VALID.load(Ordering::Acquire) {
            DP_CSM_UNION_FRUSTUM_HITS.fetch_add(1, Ordering::Relaxed);
            unsafe { (&raw const PASS0_UNION_VP_COPY.0) as usize + 0x560 }
        } else {
            a6
        };
    unsafe { orig(a1, a2, a3, a4, a5, planes_ptr) }
}

static DP_VP_SYNC_STATE: Mutex<Option<VpSyncState>> = Mutex::new(None);
static PASS0_PRE_SHADOW_INFLIGHT: AtomicU32 = AtomicU32::new(0);
static PASS0_SHADOW_INFLIGHT: AtomicU32 = AtomicU32::new(0);
/// Pass-0 `g_FrameViewports` stage:
/// - `0` = pre-shadow (Eye 0 Asymmetric in Dual-Pass, Union in SPS)
/// - `1` = world-space shadow maps (`dl21..=26`, Union so cascade culling covers BOTH lenses)
/// - `2` = post-shadow / lighting / postFX (`dl48, dl27, dl42, dl40, dl04, dl46, dl47, dl01..dl64`, Eye 0 Asymmetric)
static PASS0_VP_STAGE: AtomicU32 = AtomicU32::new(0);
static PASS0_VP_TRANSITION_LOCK: Mutex<()> = Mutex::new(());

#[inline]
pub fn pass0_vp_stage() -> u32 {
    PASS0_VP_STAGE.load(Ordering::Acquire)
}

/// Returns true for Pass-0 post-Shadow / Lighting / PostFX draw lists that read
/// `g_FrameViewports[render_slot]` for per-eye screen-to-world depth/shadow/GI reconstruction!
#[inline]
fn is_post_lighting_dl_type(dl_type: u32) -> bool {
    matches!(
        dl_type,
        1 | 4 | 11 | 13 | 14 | 15 | 16 | 27 | 30 | 40 | 42 | 46 | 47 | 48 | 64
    )
}

fn ensure_pass0_union_for_shadows() {
    if PASS0_VP_STAGE.load(Ordering::Acquire) >= 1 {
        return;
    }
    let _guard = PASS0_VP_TRANSITION_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if PASS0_VP_STAGE.load(Ordering::Acquire) >= 1 {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(10);
    while PASS0_PRE_SHADOW_INFLIGHT.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    let vp_guard = DP_VP_SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(vs) = vp_guard.as_ref() {
        unsafe {
            core::ptr::copy_nonoverlapping(
                vs.saved_union.as_ptr(),
                vs.vp_addr as *mut u8,
                GRC_VIEWPORT_SIZE,
            );
        }
    }
    PASS0_VP_STAGE.store(1, Ordering::Release);
}

/// Phase-gated Pass-0 `g_FrameViewports[render_slot]` transition (`-> Eye 0 Asymmetric`):
/// drains in-flight pre-shadow & shadow-map workers and atomically switches `g_FrameViewports`
/// to Eye 0 Asymmetric before `dl48/dl27/dl42/dl40/dl46/dl47/dl01..dl64` execute!
fn ensure_pass0_eye0_viewport_applied() {
    if PASS0_VP_STAGE.load(Ordering::Acquire) >= 2 {
        return;
    }
    let _guard = PASS0_VP_TRANSITION_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if PASS0_VP_STAGE.load(Ordering::Acquire) >= 2 {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(10);
    while (PASS0_PRE_SHADOW_INFLIGHT.load(Ordering::Acquire) > 0
        || PASS0_SHADOW_INFLIGHT.load(Ordering::Acquire) > 0)
        && Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    let vp_guard = DP_VP_SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let fctx_guard = DP_FRAME_CTX.read().unwrap_or_else(|e| e.into_inner());
    if let (Some(vs), Some(fctx)) = (vp_guard.as_ref(), fctx_guard.as_ref()) {
        unsafe {
            apply_eye_to_frame_viewport(vs.vp_addr, &vs.saved_union, fctx, fctx.eye, vs.base);
        }
    }
    PASS0_VP_STAGE.store(2, Ordering::Release);
}

/// Checks if a 4x4 projection matrix is a standard perspective projection (`p[2][3] ≈ -1.0`).
#[inline]
fn is_perspective_proj(p: &[[f32; 4]; 4]) -> bool {
    p[2][3].is_finite()
        && (p[2][3] + 1.0).abs() < 0.05
        && p[0][0].is_finite()
        && p[0][0] > 0.1
        && p[1][1].is_finite()
        && p[1][1] > 0.1
}

/// Computes the pure inter-ocular shift `delta = eye_pos - union_pos` (and its view-space
/// projection `-dot(delta, basis)`) for a viewport whose basis is already parallel to `union_cam`.
/// Preserving `orig_proj` / `orig_prev_proj` / `+0x6F0` / frustum planes untouched guarantees
/// EVERY pass (GBuffer, Sky, Volumetrics, Reflections, Light Clusters, Shadow Collector) keeps
/// its exact native projection with zero tiling or shadow artifacts!
#[inline]
fn apply_eye_translation_to_view_pair(
    view: &mut [[f32; 4]; 4],
    view_inv: &mut [[f32; 4]; 4],
    delta: [f32; 3],
) {
    // Rows 0..2 of `view` are columns of camera basis: col0 = Right, col1 = Up, col2 = Back.
    let rx = view[0][0];
    let ry = view[1][0];
    let rz = view[2][0];
    let ux = view[0][1];
    let uy = view[1][1];
    let uz = view[2][1];
    let bx = view[0][2];
    let by = view[1][2];
    let bz = view[2][2];

    view[3][0] -= delta[0] * rx + delta[1] * ry + delta[2] * rz;
    view[3][1] -= delta[0] * ux + delta[1] * uy + delta[2] * uz;
    view[3][2] -= delta[0] * bx + delta[1] * by + delta[2] * bz;

    view_inv[3][0] += delta[0];
    view_inv[3][1] += delta[1];
    view_inv[3][2] += delta[2];
}

#[inline]
fn apply_eye_translation_to_view_only(view: &mut [[f32; 4]; 4], delta: [f32; 3]) {
    let rx = view[0][0];
    let ry = view[1][0];
    let rz = view[2][0];
    let ux = view[0][1];
    let uy = view[1][1];
    let uz = view[2][1];
    let bx = view[0][2];
    let by = view[1][2];
    let bz = view[2][2];

    view[3][0] -= delta[0] * rx + delta[1] * ry + delta[2] * rz;
    view[3][1] -= delta[0] * ux + delta[1] * uy + delta[2] * uz;
    view[3][2] -= delta[0] * bx + delta[1] * by + delta[2] * bz;
}

/// Builds a complete `DualPassFrameCtx` from `g_FrameViewports[render_slot]` (`saved_vp`),
/// precomputing exact idempotent camera-relative views and true asymmetric per-eye projections
/// (preserving native depth `(A, B)` and native TAA/DLSS subpixel jitter!) for BOTH eyes.
unsafe fn build_stereo_frame_ctx(
    rec: AfwFrameRecord,
    saved_vp: Option<&[u8; GRC_VIEWPORT_SIZE]>,
) -> DualPassFrameCtx {
    let mut ctx = DualPassFrameCtx {
        rec,
        eye: 0,
        has_union_snap: false,
        union_rel_view: [[0.0; 4]; 4],
        union_proj: [[0.0; 4]; 4],
        union_rel_inv: [[0.0; 4]; 4],
        union_prev_rel_view: [[0.0; 4]; 4],
        union_prev_proj: [[0.0; 4]; 4],
        eye_rel_view: [[[0.0; 4]; 4]; 2],
        eye_rel_inv: [[[0.0; 4]; 4]; 2],
        eye_prev_rel_view: [[[0.0; 4]; 4]; 2],
        eye_prev_rel_view_eye_origin: [[[0.0; 4]; 4]; 2],
    };
    let Some(sv) = saved_vp else {
        return ctx;
    };
    let base_p = sv.as_ptr();
    let (u_rv, u_p, u_ri, u_prv, u_pp) = unsafe {
        (
            *(base_p.add(0x280) as *const [[f32; 4]; 4]),
            *(base_p.add(0x2C0) as *const [[f32; 4]; 4]),
            *(base_p.add(0x300) as *const [[f32; 4]; 4]),
            *(base_p.add(0x380) as *const [[f32; 4]; 4]),
            *(base_p.add(0x3C0) as *const [[f32; 4]; 4]),
        )
    };
    if !is_perspective_proj(&u_p) {
        return ctx;
    }
    let u_pos = [
        rec.union_cam[3][0],
        rec.union_cam[3][1],
        rec.union_cam[3][2],
    ];
    let prev_u = [
        rec.prev_union_cam[3][0],
        rec.prev_union_cam[3][1],
        rec.prev_union_cam[3][2],
    ];

    ctx.has_union_snap = true;
    ctx.union_rel_view = u_rv;
    ctx.union_proj = u_p;
    ctx.union_rel_inv = u_ri;
    ctx.union_prev_rel_view = u_prv;
    ctx.union_prev_proj = u_pp;

    for e in 0..2 {
        let delta = [
            rec.cam_eye[e][3][0] - u_pos[0],
            rec.cam_eye[e][3][1] - u_pos[1],
            rec.cam_eye[e][3][2] - u_pos[2],
        ];
        let prev_delta = [
            rec.prev_cam_eye[e][3][0] - prev_u[0],
            rec.prev_cam_eye[e][3][1] - prev_u[1],
            rec.prev_cam_eye[e][3][2] - prev_u[2],
        ];
        let mut rv = u_rv;
        let mut ri = u_ri;
        let mut prv = u_prv;
        apply_eye_translation_to_view_pair(&mut rv, &mut ri, delta);
        apply_eye_translation_to_view_only(&mut prv, prev_delta);
        ctx.eye_rel_view[e] = rv;
        ctx.eye_rel_inv[e] = ri;
        ctx.eye_prev_rel_view[e] = prv;
        // DL65 culls in coordinates relative to the current eye.
        let mut prv_eye = u_prv;
        let delta_since_eye = std::array::from_fn(|i| prev_delta[i] - delta[i]);
        apply_eye_translation_to_view_only(&mut prv_eye, delta_since_eye);
        ctx.eye_prev_rel_view_eye_origin[e] = prv_eye;
    }
    ctx
}

/// Applies Eye `eye`'s exact view translation AND true asymmetric projection (`+0x80`, `+0x180`,
/// `+0x2C0`, `+0x3C0`, `+0x6D8`, `+0x6DC`, `+0x6F0..+0x704`, and all 6 frustum planes via native
/// `grcViewport::RegeneratePerspective @ 0x04FA_2370`) to `g_FrameViewports[render_slot]` so ALL
/// 83 engine readers (Deferred Lighting, Shadow Collector, Contact Shadows, Volumetrics, Water,
/// Velocity, PostFX/DLSS) reconstruct exact per-eye asymmetric world rays!
unsafe fn apply_eye_to_frame_viewport(
    vp_addr: usize,
    saved_union: &[u8; GRC_VIEWPORT_SIZE],
    ctx: &DualPassFrameCtx,
    eye: usize,
    base: usize,
) {
    if vp_addr < 0x10000 || !ctx.has_union_snap {
        return;
    }
    let e = eye & 1;
    unsafe {
        // Restore clean Union snapshot before applying Eye `e` so Pass 0 & Pass 1 never accumulate drift!
        core::ptr::copy_nonoverlapping(saved_union.as_ptr(), vp_addr as *mut u8, GRC_VIEWPORT_SIZE);

        let u_pos = [
            ctx.rec.union_cam[3][0],
            ctx.rec.union_cam[3][1],
            ctx.rec.union_cam[3][2],
        ];
        let delta = [
            ctx.rec.cam_eye[e][3][0] - u_pos[0],
            ctx.rec.cam_eye[e][3][1] - u_pos[1],
            ctx.rec.cam_eye[e][3][2] - u_pos[2],
        ];
        let prev_u = [
            ctx.rec.prev_union_cam[3][0],
            ctx.rec.prev_union_cam[3][1],
            ctx.rec.prev_union_cam[3][2],
        ];
        let prev_delta = [
            ctx.rec.prev_cam_eye[e][3][0] - prev_u[0],
            ctx.rec.prev_cam_eye[e][3][1] - prev_u[1],
            ctx.rec.prev_cam_eye[e][3][2] - prev_u[2],
        ];
        // Update world-space `viewMtx` (+0x40), `cameraMtx` (+0xC0), AND previous-frame world-space
        // `prevViewMtx` (+0x140), `prevCameraMtx` (+0x1C0) with Eye `e`'s exact ±half-IPD offset!
        let mut w_view = *((vp_addr + 0x40) as *const [[f32; 4]; 4]);
        let mut w_cam = *((vp_addr + 0xC0) as *const [[f32; 4]; 4]);
        apply_eye_translation_to_view_pair(&mut w_view, &mut w_cam, delta);
        ((vp_addr + 0x40) as *mut [[f32; 4]; 4]).write_unaligned(w_view);
        ((vp_addr + 0xC0) as *mut [[f32; 4]; 4]).write_unaligned(w_cam);

        let mut pw_view = *((vp_addr + 0x140) as *const [[f32; 4]; 4]);
        let mut pw_cam = *((vp_addr + 0x1C0) as *const [[f32; 4]; 4]);
        apply_eye_translation_to_view_pair(&mut pw_view, &mut pw_cam, prev_delta);
        ((vp_addr + 0x140) as *mut [[f32; 4]; 4]).write_unaligned(pw_view);
        ((vp_addr + 0x1C0) as *mut [[f32; 4]; 4]).write_unaligned(pw_cam);

        // Shift the view, preserving the union sector and the game projection.
        ((vp_addr + 0x280) as *mut [[f32; 4]; 4]).write_unaligned(ctx.eye_rel_view[e]);
        ((vp_addr + 0x300) as *mut [[f32; 4]; 4]).write_unaligned(ctx.eye_rel_inv[e]);
        ((vp_addr + 0x380) as *mut [[f32; 4]; 4]).write_unaligned(ctx.eye_prev_rel_view[e]);
        // Rebuild cached derived `+0x5C0..+0x5FF` (`ViewProj` read by `SetWorldMtxSector`) & frustum
        // planes from the final `+0x040/+0x080/+0x280/+0x2C0` in BOTH Symmetric and Asymmetric modes!
        if base != 0 {
            let rebuild_derived: unsafe extern "system" fn(usize) =
                core::mem::transmute(base + RVA_VP_REBUILD_DERIVED);
            rebuild_derived(vp_addr);
        }

        // Sync the 3 Update-Thread pre-baked Union-Camera ray-basis CBs (`sub_142914AE0` / `sub_142914CF0`):
        //   - `*qword_147B9A790` (RVA 0x07B9_A790): `+0x00..0x2F` gEyeX/Y/Z + `+0x90..0x9F` CamPos
        //   - `*qword_147B9A460` (RVA 0x07B9_A460): `+0x00..0x2F` gEyeX/Y/Z
        //   - `*qword_1476B4600` (RVA 0x076B_4600): `+0x00..0x2F` gEyeX/Y/Z (water/ocean/sky/atmosphere!)
        // Replaces 122° Symmetric Union eye rays with Eye `e`'s exact active asymmetric `vp_addr` eye rays!
        let orig_cdp_addr = ORIG_COMPUTE_DEFERRED_PROJ.load(Ordering::Acquire);
        if orig_cdp_addr != 0 && base != 0 {
            let mut out_p = AlignedVec4([0.0; 4]);
            let mut gx = AlignedVec4([0.0; 4]);
            let mut gy = AlignedVec4([0.0; 4]);
            let mut gz = AlignedVec4([0.0; 4]);
            let orig_cdp: unsafe extern "system" fn(usize, usize, usize, usize, usize) -> usize =
                core::mem::transmute(orig_cdp_addr);
            orig_cdp(
                &mut out_p as *mut AlignedVec4 as usize,
                &mut gx as *mut AlignedVec4 as usize,
                &mut gy as *mut AlignedVec4 as usize,
                &mut gz as *mut AlignedVec4 as usize,
                vp_addr,
            );
            gx.0[3] = 0.0;
            gy.0[3] = 0.0;
            gz.0[3] = 0.0;
            let eye_cam_pos = *((vp_addr + 0xF0) as *const [f32; 4]);
            const RVA_CB_ATMOS_MAIN: usize = 0x07B9_A790;
            const RVA_CB_ATMOS_RAY: usize = 0x07B9_A460;
            const RVA_CB_WATER_RAY: usize = 0x076B_4600;
            static PREBAKED_VERIFIED_BASE: AtomicUsize = AtomicUsize::new(0);
            static PREBAKED_OK: AtomicBool = AtomicBool::new(false);
            if PREBAKED_VERIFIED_BASE.load(Ordering::Acquire) != base {
                let ok = crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_CB_ATMOS_MAIN,
                    8,
                ) && crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_CB_ATMOS_RAY,
                    48,
                ) && crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_CB_WATER_RAY,
                    48,
                );
                PREBAKED_OK.store(ok, Ordering::Release);
                PREBAKED_VERIFIED_BASE.store(base, Ordering::Release);
            }
            if PREBAKED_OK.load(Ordering::Acquire) {
                // `qword_147B9A790` (`mov r13, [rip+...]`) is a persistent heap pointer to the 192B atmos CB.
                static VERIFIED_P_MAIN: AtomicUsize = AtomicUsize::new(0);
                let p_main = *((base + RVA_CB_ATMOS_MAIN) as *const usize);
                let p_main_ok = p_main >= 0x10000
                    && p_main < 0x0000_7FFF_FFFF_0000
                    && (VERIFIED_P_MAIN.load(Ordering::Acquire) == p_main
                        || if crate::vr::dual::game_scanner::is_committed_readable(p_main, 0xA0) {
                            VERIFIED_P_MAIN.store(p_main, Ordering::Release);
                            true
                        } else {
                            false
                        });
                if p_main_ok {
                    ((p_main + 0x00) as *mut [f32; 4]).write_unaligned(gx.0);
                    ((p_main + 0x10) as *mut [f32; 4]).write_unaligned(gy.0);
                    ((p_main + 0x20) as *mut [f32; 4]).write_unaligned(gz.0);
                    ((p_main + 0x90) as *mut [f32; 4]).write_unaligned(eye_cam_pos);
                }
                // `qword_147B9A460` & `qword_1476B4600` (`lea rcx/rsi, [rip+...]`) are INLINE global structs!
                for rva in [RVA_CB_ATMOS_RAY, RVA_CB_WATER_RAY] {
                    let dst = base + rva;
                    ((dst + 0x00) as *mut [f32; 4]).write_unaligned(gx.0);
                    ((dst + 0x10) as *mut [f32; 4]).write_unaligned(gy.0);
                    ((dst + 0x20) as *mut [f32; 4]).write_unaligned(gz.0);
                }
            }
            // Also sync `indirect_diffuse_lighting` (`xmmword_14876A1B0`) & `sr_denoising`
            // (`xmmword_14876E1E0`) `cameraDelta` with Eye `e`'s exact `curr_eye_pos - prev_eye_pos`!
            static IND_DIFF_DELTA_BASE: AtomicUsize = AtomicUsize::new(0);
            static IND_DIFF_DELTA_OK: AtomicBool = AtomicBool::new(false);
            static SR_DELTA_OK: AtomicBool = AtomicBool::new(false);
            if IND_DIFF_DELTA_BASE.load(Ordering::Acquire) != base {
                let ok = crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_IND_DIFF_CAM_DELTA,
                    16,
                );
                let ok_sr = crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_SR_CAM_DELTA,
                    16,
                );
                IND_DIFF_DELTA_OK.store(ok, Ordering::Release);
                SR_DELTA_OK.store(ok_sr, Ordering::Release);
                IND_DIFF_DELTA_BASE.store(base, Ordering::Release);
            }
            if IND_DIFF_DELTA_OK.load(Ordering::Acquire) || SR_DELTA_OK.load(Ordering::Acquire) {
                let eye_delta_t = [
                    ctx.rec.cam_eye[e][3][0] - ctx.rec.prev_cam_eye[e][3][0],
                    ctx.rec.cam_eye[e][3][1] - ctx.rec.prev_cam_eye[e][3][1],
                    ctx.rec.cam_eye[e][3][2] - ctx.rec.prev_cam_eye[e][3][2],
                    0.0,
                ];
                if IND_DIFF_DELTA_OK.load(Ordering::Acquire) {
                    ((base + RVA_IND_DIFF_CAM_DELTA) as *mut [f32; 4]).write_unaligned(eye_delta_t);
                }
                if SR_DELTA_OK.load(Ordering::Acquire) {
                    ((base + RVA_SR_CAM_DELTA) as *mut [f32; 4]).write_unaligned(eye_delta_t);
                }
            }
        }
    }
}

/// Patches a 384-byte `UploadGlobalMatricesCore` block (`blk_ptr`) idempotently for `eye` (or `Union`),
/// applying BOTH exact eye translation AND true asymmetric per-eye projection (`+0x40`, `+0x140`)!
unsafe fn patch_matrix_block_for_eye(
    dst: &mut AlignedMatrixBlock,
    src_blk: usize,
    sector_ptr: usize,
    fctx: &DualPassFrameCtx,
    eye: usize,
    force_union: bool,
) -> bool {
    if src_blk < 0x10000 || sector_ptr < 0x10000 {
        return false;
    }
    unsafe {
        let enc = *(sector_ptr as *const [u8; 16]);
        let pos = super::vrik::decode_rage_sector_pos(enc);
        let u_pos = [
            fctx.rec.union_cam[3][0],
            fctx.rec.union_cam[3][1],
            fctx.rec.union_cam[3][2],
        ];
        let dx = pos.x - u_pos[0];
        let dy = pos.y - u_pos[1];
        let dz = pos.z - u_pos[2];
        if !(dx * dx + dy * dy + dz * dz < 0.25) {
            return false;
        }
        let orig_proj = *((src_blk + 0x40) as *const [[f32; 4]; 4]);
        if !is_perspective_proj(&orig_proj) {
            return false;
        }
        core::ptr::copy_nonoverlapping(src_blk as *const u8, dst.0.as_mut_ptr(), 384);
        let p = dst.0.as_mut_ptr();

        if force_union {
            // SPS Pass 0 GBuffer geometry: `src_blk` is ALREADY the exact Union camera!
            return false;
        }

        // Always transform `src_blk`'s OWN matrices directly (NEVER overwrite with a stale
        // `g_FrameViewports` snapshot that can differ across sub-viewports or Update ticks!).
        let e = eye & 1;
        let eye_cam = &fctx.rec.cam_eye[e];
        let prev_eye_cam = &fctx.rec.prev_cam_eye[e];
        let delta = [
            eye_cam[3][0] - u_pos[0],
            eye_cam[3][1] - u_pos[1],
            eye_cam[3][2] - u_pos[2],
        ];
        let prev_u = [
            fctx.rec.prev_union_cam[3][0],
            fctx.rec.prev_union_cam[3][1],
            fctx.rec.prev_union_cam[3][2],
        ];
        let prev_delta = [
            prev_eye_cam[3][0] - prev_u[0],
            prev_eye_cam[3][1] - prev_u[1],
            prev_eye_cam[3][2] - prev_u[2],
        ];

        let mut rel_view = *(p.add(0x00) as *const [[f32; 4]; 4]);
        let mut rel_inv = *(p.add(0x80) as *const [[f32; 4]; 4]);
        let mut prev_rel_view = *(p.add(0x100) as *const [[f32; 4]; 4]);

        // Idempotency guard when `vp_sync = true`:
        // - In Eye-origin mode (`sector_ptr == EyePos`, `rel_inv[3] == 0`), `pos` ALREADY equals
        //   `eye_cam[3]` (< 5 mm) so `rel_view`/`rel_inv`/`prev_rel_view` are already Eye `e` exact!
        // - In legacy Union-origin mode (`rel_inv[3] == delta`), `rel_inv[3]` already matches `delta`.
        let eye_pos_err = (pos.x - eye_cam[3][0]).abs()
            + (pos.y - eye_cam[3][1]).abs()
            + (pos.z - eye_cam[3][2]).abs();
        let sector_already_eye = eye_pos_err < 0.005
            && (rel_inv[3][0].abs() + rel_inv[3][1].abs() + rel_inv[3][2].abs()) < 0.002;
        let already_shifted = sector_already_eye
            || (rel_inv[3][0] - delta[0]).abs()
                + (rel_inv[3][1] - delta[1]).abs()
                + (rel_inv[3][2] - delta[2]).abs()
                < 0.002;
        if already_shifted {
            return false;
        }
        apply_eye_translation_to_view_pair(&mut rel_view, &mut rel_inv, delta);
        apply_eye_translation_to_view_only(&mut prev_rel_view, prev_delta);
        (p.add(0x00) as *mut [[f32; 4]; 4]).write_unaligned(rel_view);
        (p.add(0x80) as *mut [[f32; 4]; 4]).write_unaligned(rel_inv);
        (p.add(0x100) as *mut [[f32; 4]; 4]).write_unaligned(prev_rel_view);
    }
    true
}

/// Executes Stage 1 Native Same-Frame Dual-Pass Stereo inside `CDrawListMgr::ExecuteDrawLists`:
/// - Pass 0 (Eye 0 L): runs all 59 draw lists (Shared-Once shadows/reflections/UI + Per-Eye Scene Eye 0),
///   defers `FreeDrawList`, captures Eye 0 output in `on_present`.
/// - Pass 1 (Eye 1 R): freezes `g_RenderFrameIdx` & double-buffers, skips Shared-Once draw lists,
///   replays Per-Eye Scene draw lists with Eye 1 matrices + Eye 1 `PrevViewProj` + `TWINS[1]` DLSS,
///   pairs Eye 0 + Eye 1 into ONE native stereo `xrEndFrame`, then frees all 59 deferred draw lists!
unsafe fn run_dual_pass_frame(
    orig: unsafe extern "system" fn(usize, usize),
    mgr: usize,
    a2: usize,
    base: usize,
    rec: AfwFrameRecord,
) {
    use super::timing::{self, Stage};
    timing::begin_pair();
    super::local_shadow::begin();
    super::decal::begin_pair();
    light_mix::begin_pair();
    if super::begin_history_pair() {
        for h in RTDIR_EYE_HIST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
        {
            h.valid = false;
        }
    }
    let start_read_idx = unsafe { *((mgr + 0x454) as *const u32) };
    SAVED_POSTFX_EXP_VALID.store(false, Ordering::Release);
    HOLD_EXPOSURE.store(false, Ordering::Release);
    // Snapshot Render Thread's active `g_FrameViewports[render_slot]` (`RVA_G_VIEWPORT_IDX_B = 0x0A21_0D14`)
    // BEFORE Pass 0 so we can swap it cleanly to Eye 0 Asymmetric (Pass 0) -> Eye 1 Asymmetric (Pass 1)
    // and restore the untouched Union snapshot before returning!
    let mut saved_vp = [0u8; GRC_VIEWPORT_SIZE];
    let mut render_vp_addr: usize = 0;
    if base != 0 {
        let vb = unsafe { *((base + RVA_G_VIEWPORT_IDX_B) as *const i32) };
        let va = unsafe { *((base + RVA_G_VIEWPORT_IDX_A) as *const i32) };
        let u_pos = [
            rec.union_cam[3][0],
            rec.union_cam[3][1],
            rec.union_cam[3][2],
        ];
        for cand in [vb, va] {
            if !(0..=3).contains(&cand) {
                continue;
            }
            let addr = base + RVA_G_FRAME_VIEWPORTS + (cand as usize) * GRC_VIEWPORT_SIZE;
            let p = unsafe { *((addr + 0xF0) as *const [f32; 3]) };
            let dx = p[0] - u_pos[0];
            let dy = p[1] - u_pos[1];
            let dz = p[2] - u_pos[2];
            if dx * dx + dy * dy + dz * dz < 0.25 {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        addr as *const u8,
                        saved_vp.as_mut_ptr(),
                        GRC_VIEWPORT_SIZE,
                    );
                }
                render_vp_addr = addr;
                break;
            }
        }
    }
    let mut base_fctx =
        unsafe { build_stereo_frame_ctx(rec, (render_vp_addr != 0).then_some(&saved_vp)) };

    // ---- PASS 0 (Eye 0 Left) ----
    {
        let mut dls = DP_DEFERRED_DLS.lock().unwrap_or_else(|e| e.into_inner());
        dls.clear();
    }
    {
        let mut m = DP_DL83_PASS0_CB_MAP
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        m.clear();
    }
    base_fctx.eye = 0;
    set_dp_frame_ctx(Some(base_fctx));
    // Symmetric 3-phase `g_FrameViewports[render_slot]` sync for Pass 0:
    // - Dual-Pass mode (non-SPS): apply Eye 0 Asymmetric RIGHT AT START of Pass 0 so ALL 202
    //   `g_FrameViewports` readers during `dl36, dl58, dl65..dl82` match Pass 1 (Eye 1) 1:1!
    //   Temporarily restore Union ONLY during `dl21..=26` (world-space Sun Cascade Shadow frustum
    //   culling at `0x14111c851`), then immediately switch back to Eye 0 Asymmetric at `dl48/dl27`!
    // - Stage 2 SPS mode: keep Union during SPS GBuffer + Shadows, then switch to Eye 0 at `dl48/dl27`.
    PASS0_PRE_SHADOW_INFLIGHT.store(0, Ordering::Release);
    PASS0_SHADOW_INFLIGHT.store(0, Ordering::Release);
    PASS0_VP_STAGE.store(0, Ordering::Release);
    PASS0_UNION_VP_VALID.store(false, Ordering::Release);
    if render_vp_addr != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                saved_vp.as_ptr(),
                (&raw mut PASS0_UNION_VP_COPY.0) as *mut u8,
                GRC_VIEWPORT_SIZE,
            );
        }
        PASS0_UNION_VP_VALID.store(true, Ordering::Release);
        let mut vs = DP_VP_SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        *vs = Some(VpSyncState {
            vp_addr: render_vp_addr,
            base,
            saved_union: saved_vp,
        });
        drop(vs);
        {
            unsafe {
                apply_eye_to_frame_viewport(render_vp_addr, &saved_vp, &base_fctx, 0, base);
            }
            // In Dual-Pass mode, `hk_csm_frustum_cull` feeds `&PASS0_UNION_VP_COPY + 0x560` directly
            // to `dl23..dl26` lock-free, so `g_FrameViewports[render_slot]` stays Eye 0 Asymmetric for
            // the entire Pass 0 with ZERO mid-pass transitions or worker barrier stalls!
            if ORIG_CSM_FRUSTUM_CULL.load(Ordering::Acquire) != 0 {
                PASS0_VP_STAGE.store(2, Ordering::Release);
            }
        }
    }
    DP_ACTIVE_EYE.store(0, Ordering::Release);
    DP_ACTIVE_PASS.store(0, Ordering::Release);
    DP_DEFER_FREE.store(true, Ordering::Release);
    DP_ACTIVE.store(true, Ordering::Release);

    unsafe { invalidate_cb_dedup_cache(base) };

    // When entering Dual-Pass Stereo from single-pass boot or pause menu, drain any trailing
    // single-pass GPU Present first so it can NEVER steal Pass 0's `tok0` handshake (`pres=0.00ms`,
    // `rq=(3:0,10)` race on VODKA)!
    if !DP_PREV_WAS_DUAL_PASS.swap(true, Ordering::AcqRel) {
        super::overlap::drain();
        std::thread::sleep(Duration::from_millis(16));
    }

    let use_px_arm = ORIG_PRESENTX_DISPATCH.load(Ordering::Acquire) != 0;
    let tok0_pre = if use_px_arm {
        DP_PRESENTX_ARMED_TOK.store(0, Ordering::Release);
        0
    } else {
        arm_present_phase(1)
    };
    unsafe { crate::vr::dual::stereo_temporal::ensure_portal_planes_eye1_twin(base) };

    {
        let _timed = timing::Timed::new(Stage::RecordLeft);
        unsafe { orig(mgr, a2) };
    }

    // Collect the exact ordered frame draw-list sequence from the ring before Pass 1!
    let end_write_idx = unsafe { *((mgr + 0x450) as *const u32) };
    let end_read_idx = unsafe { *((mgr + 0x454) as *const u32) };
    let end_count = unsafe { *((mgr + 0x458) as *const u32) };

    let mut frame_dls: Vec<(usize, u32, usize)> = Vec::with_capacity(64);
    let mut idx = (start_read_idx + 1) & 127;
    for _ in 0..128 {
        let dl_ptr = unsafe { *((mgr + 0x50 + (idx as usize) * 8) as *const usize) };
        if dl_ptr == 0 || idx == end_read_idx {
            break;
        }
        let ty = unsafe { *((dl_ptr + 28) as *const u32) };
        let sync_p = unsafe { *(dl_ptr as *const usize) };
        frame_dls.push((dl_ptr, ty, sync_p));
        idx = (idx + 1) & 127;
    }

    // Allow generous Present handshake timeout during initial shader/PSO warmup (first 8 frames)
    // and mid-gameplay streaming hitches so a late Pass-0 Present can NEVER collide with Frame N+1!
    let pres_timeout = Duration::from_millis(if DP_FRAMES_COMPLETED.load(Ordering::Relaxed) < 8 {
        5000
    } else {
        1500
    });
    let tok0 = if use_px_arm {
        DP_PRESENTX_ARMED_TOK.load(Ordering::Acquire)
    } else {
        tok0_pre
    };
    let pass0_ok = if tok0 != 0 {
        let _timed = timing::Timed::new(Stage::WaitLeft);
        wait_present_phase(tok0, None, pres_timeout)
    } else {
        false
    };

    if pass0_ok && !frame_dls.is_empty() && end_count == 0 {
        // ---- PASS 1 (Eye 1 Right, SAME Frame N!) ----
        let mut pass1_dls: Vec<usize> = Vec::with_capacity(frame_dls.len());
        let mut saved_syncs: Vec<(usize, usize)> = Vec::with_capacity(frame_dls.len());
        for &(dl_ptr, ty, sync_p) in &frame_dls {
            if unsafe { is_vodka_synthetic_split_phase(dl_ptr, ty, base) } {
                continue;
            }
            if mono_mirror(ty) || is_shared_once_dl_instance(dl_ptr, ty, base) {
                continue;
            }
            if sync_p != 0 {
                saved_syncs.push((dl_ptr, sync_p));
                unsafe { (dl_ptr as *mut usize).write_volatile(0) };
            }
            pass1_dls.push(dl_ptr);
        }

        // Back up ring slots we will reuse for Pass 1 (count == 0 -> ring exclusively owned by Render Thread).
        let replay_total = pass1_dls.len() + 1; // +1 for NULL sentinel
        let mut backup_slots: Vec<(usize, usize)> = Vec::with_capacity(replay_total);
        for (i, &dl_ptr) in pass1_dls.iter().enumerate() {
            let slot = ((end_read_idx as usize) + 1 + i) & 127;
            let addr = mgr + 0x50 + slot * 8;
            let prev = unsafe { *(addr as *const usize) };
            backup_slots.push((slot, prev));
            unsafe { (addr as *mut usize).write_volatile(dl_ptr) };
        }
        let null_slot = ((end_read_idx as usize) + 1 + pass1_dls.len()) & 127;
        let null_addr = mgr + 0x50 + null_slot * 8;
        backup_slots.push((null_slot, unsafe { *(null_addr as *const usize) }));
        unsafe { (null_addr as *mut usize).write_volatile(0) };
        unsafe {
            ((mgr + 0x454) as *mut u32).write_volatile(end_read_idx);
            ((mgr + 0x450) as *mut u32).write_volatile(null_slot as u32);
            ((mgr + 0x458) as *mut u32).write_volatile(replay_total as u32);
        }

        unsafe { invalidate_cb_dedup_cache(base) };
        base_fctx.eye = 1;
        set_dp_frame_ctx(Some(base_fctx));
        if render_vp_addr != 0 {
            unsafe {
                apply_eye_to_frame_viewport(render_vp_addr, &saved_vp, &base_fctx, 1, base);
            }
        }
        // Swap all temporal RT/GI/Shadow/SR ping-pong history buffers + SR PrevViewport from Eye 0 -> Eye 1
        // so Pass 0 and Pass 1 never overwrite each other's temporal history! RAII guard restores Eye 0.
        let _eye1_temporal = unsafe { crate::vr::dual::stereo_temporal::activate_eye1_guard(base) };
        DP_ACTIVE_EYE.store(1, Ordering::Release);
        DP_ACTIVE_PASS.store(1, Ordering::Release);
        {
            DP_DL83_PASS1_SAVED_OUTBUFS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            let has_p1_dl65 = pass1_dls
                .iter()
                .any(|&p| unsafe { *((p + 28) as *const u32) } == 65);
            let has_p1_dl83 = pass1_dls
                .iter()
                .any(|&p| unsafe { *((p + 28) as *const u32) } == 83);
            {
                let mut r65 = DP_PASS1_DL65_BARRIER
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *r65 = !has_p1_dl65;
            }
            {
                let mut ready = DP_PASS1_DL83_BARRIER
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *ready = !has_p1_dl83;
            }
        }

        let tok1_pre = if use_px_arm {
            DP_PRESENTX_ARMED_TOK.store(0, Ordering::Release);
            0
        } else {
            arm_present_phase(2)
        };
        struct WorldProbeSkipGuard;
        impl Drop for WorldProbeSkipGuard {
            fn drop(&mut self) {
                DP_SKIP_WORLD_PROBES_PASS1.store(false, Ordering::Release);
            }
        }
        DP_SKIP_WORLD_PROBES_PASS1.store(true, Ordering::Release);
        let _world_probe_skip = WorldProbeSkipGuard;
        {
            let _timed = timing::Timed::new(Stage::RecordRight);
            unsafe { orig(mgr, a2) };
        }
        drop(_world_probe_skip);
        {
            let mut r65 = DP_PASS1_DL65_BARRIER
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *r65 = true;
            DP_PASS1_DL65_BARRIER.1.notify_all();
        }
        {
            let mut ready = DP_PASS1_DL83_BARRIER
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *ready = true;
            DP_PASS1_DL83_BARRIER.1.notify_all();
        }
        {
            let saved = core::mem::take(
                &mut *DP_DL83_PASS1_SAVED_OUTBUFS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            for (out_buf, orig_56, orig_80, orig_88) in saved {
                unsafe {
                    ((out_buf + 56) as *mut usize).write_unaligned(orig_56);
                    ((out_buf + 80) as *mut usize).write_unaligned(orig_80);
                    ((out_buf + 88) as *mut usize).write_unaligned(orig_88);
                }
            }
        }

        let tok1 = if use_px_arm {
            DP_PRESENTX_ARMED_TOK.load(Ordering::Acquire)
        } else {
            tok1_pre
        };
        let pass1_ok = if tok1 != 0 {
            let _timed = timing::Timed::new(Stage::WaitRight);
            wait_present_phase(tok1, None, pres_timeout)
        } else {
            false
        };
        if !pass1_ok {
            super::overlap::drain();
            vlog!(
                "[dual_pass] Right present missing, gidx={} token={tok1}",
                rec.game_frame_idx
            );
        }
        drop(_eye1_temporal);

        // Restore `dl + 0` sync pointers and ring indices cleanly!
        for &(dl_ptr, sync_p) in &saved_syncs {
            unsafe { (dl_ptr as *mut usize).write_volatile(sync_p) };
        }
        for &(slot, prev) in &backup_slots {
            unsafe { ((mgr + 0x50 + slot * 8) as *mut usize).write_volatile(prev) };
        }
        unsafe {
            ((mgr + 0x450) as *mut u32).write_volatile(end_write_idx);
            ((mgr + 0x454) as *mut u32).write_volatile(end_read_idx);
            ((mgr + 0x458) as *mut u32).write_volatile(0);
        }

        DP_FRAMES_COMPLETED.fetch_add(1, Ordering::Relaxed);
        timing::end_pair();
    } else if !pass0_ok {
        super::overlap::drain();
        let t = DP_PASS0_TIMEOUTS.fetch_add(1, Ordering::Relaxed) + 1;
        if t <= 5 || t % 30 == 0 {
            vlog!(
                "[dual_pass] Pass 0 Present failed or timed out (#{t}, dls={}, end_count={end_count}) — skipping Pass 1 safely",
                frame_dls.len()
            );
        }
    }

    if render_vp_addr != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                saved_vp.as_ptr(),
                render_vp_addr as *mut u8,
                GRC_VIEWPORT_SIZE,
            );
        }
    }
    DP_ACTIVE.store(false, Ordering::Release);
    DP_DEFER_FREE.store(false, Ordering::Release);
    PASS0_VP_STAGE.store(0, Ordering::Release);
    PASS0_PRE_SHADOW_INFLIGHT.store(0, Ordering::Release);
    PASS0_SHADOW_INFLIGHT.store(0, Ordering::Release);
    {
        let mut vs = DP_VP_SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        *vs = None;
    }
    set_dp_frame_ctx(None);
    let to_free: Vec<(usize, usize)> = {
        let mut g = DP_DEFERRED_DLS.lock().unwrap_or_else(|e| e.into_inner());
        core::mem::take(&mut *g)
    };
    let orig_free: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_FREE_DRAW_LIST.load(Ordering::Acquire)) };
    // Deduplicate (in case a DL was executed on both Pass 0 and Pass 1, free it ONCE!).
    let mut freed = std::collections::BTreeSet::new();
    for (m, dl) in to_free {
        if freed.insert(dl) {
            unsafe { orig_free(m, dl) };
        }
    }
}

unsafe extern "system" fn hk_execute_draw_lists(mgr: usize, a2: usize) {
    let orig: unsafe extern "system" fn(usize, usize) =
        unsafe { core::mem::transmute(ORIG_EXECUTE_DRAW_LISTS.load(Ordering::Acquire)) };

    let base = afw_state::game_base();

    // Stage 1 Dual-Pass & Stage 2 Hybrid SPS Stereo (active during 3D gameplay, not boot/pause menus!).
    if afw_state::is_native_stereo_mode()
        && afw_state::vr_enabled()
        && afw_state::world_seen()
        && base != 0
        && mgr > 0x10000
        && !crate::vr::dual::ped_hooks::is_menu_or_pause_active(base)
    {
        if let Some(rec) = afw_state::lookup_render_record() {
            unsafe { run_dual_pass_frame(orig, mgr, a2, base, rec) };
            return;
        }
    }
    if DP_PREV_WAS_DUAL_PASS.swap(false, Ordering::AcqRel) {
        drain_pending_presents(Duration::from_millis(1500));
        super::overlap::drain();
        if crate::submitahead::trial() {
            crate::submitahead::take_from_now(false);
        }
        super::HISTORY_RESET.store(true, Ordering::Release);
    }

    unsafe { orig(mgr, a2) };
}

unsafe extern "system" fn hk_subrender_exec_one(
    job: *mut usize,
    ctx: usize,
    async_ctx: usize,
) -> usize {
    let dl = if !job.is_null() { unsafe { *job } } else { 0 };
    let dl_type = if dl > 0x10000 {
        unsafe { *((dl + 28) as *const u32) }
    } else {
        u32::MAX
    };
    TLS_CUR_DL.with(|c| c.set(dl));
    TLS_CUR_DL_TYPE.with(|c| c.set(dl_type));
    let _timed = super::timing::ListTimed::new(dl_type);
    let orig: unsafe extern "system" fn(*mut usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_SUBRENDER_EXEC_ONE.load(Ordering::Acquire)) };
    let dp_on = DP_ACTIVE.load(Ordering::Relaxed);
    let dp_pass = if dp_on {
        DP_ACTIVE_PASS.load(Ordering::Relaxed)
    } else {
        99
    };
    let is_p0_shadow =
        dp_on && dp_pass == 0 && dl_type != u32::MAX && is_shadow_map_dl_type(dl_type);
    let is_p0_post =
        dp_on && dp_pass == 0 && dl_type != u32::MAX && is_post_lighting_dl_type(dl_type);
    let is_p0_pre = dp_on && dp_pass == 0 && dl_type != u32::MAX && !is_p0_shadow && !is_p0_post;
    if is_p0_pre {
        PASS0_PRE_SHADOW_INFLIGHT.fetch_add(1, Ordering::AcqRel);
    } else if is_p0_shadow {
        ensure_pass0_union_for_shadows();
        PASS0_SHADOW_INFLIGHT.fetch_add(1, Ordering::AcqRel);
    } else if is_p0_post {
        ensure_pass0_eye0_viewport_applied();
    }
    let is_p1_dl65 = dp_on && dp_pass == 1 && dl_type == 65;
    let is_p1_dl83 = dp_on && dp_pass == 1 && dl_type == 83;
    let wait_for_p1_dl83 = dp_on
        && dp_pass == 1
        && ((66..=82).contains(&dl_type) || (9..=14).contains(&dl_type) || dl_type == 35);
    if is_p1_dl83 {
        let r65 = DP_PASS1_DL65_BARRIER
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !*r65 {
            let (_g, _) = DP_PASS1_DL65_BARRIER
                .1
                .wait_timeout_while(r65, Duration::from_millis(500), |r| !*r)
                .unwrap_or_else(|e| e.into_inner());
        }
    } else if wait_for_p1_dl83 {
        let ready = DP_PASS1_DL83_BARRIER
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !*ready {
            let (_g, _) = DP_PASS1_DL83_BARRIER
                .1
                .wait_timeout_while(ready, Duration::from_millis(500), |r| !*r)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
    let r = unsafe { orig(job, ctx, async_ctx) };
    if is_p1_dl65 {
        let mut r65 = DP_PASS1_DL65_BARRIER
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *r65 = true;
        DP_PASS1_DL65_BARRIER.1.notify_all();
    } else if is_p1_dl83 {
        let mut ready = DP_PASS1_DL83_BARRIER
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *ready = true;
        DP_PASS1_DL83_BARRIER.1.notify_all();
    }
    if is_p0_pre {
        PASS0_PRE_SHADOW_INFLIGHT.fetch_sub(1, Ordering::AcqRel);
    } else if is_p0_shadow {
        PASS0_SHADOW_INFLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
    TLS_CUR_DL.with(|c| c.set(0));
    TLS_CUR_DL_TYPE.with(|c| c.set(u32::MAX));
    r
}

/// Returns `true` for VODKA 0.7.4+ static synthetic split phases (`PART_A2_PHASE`, `PART_B_PHASE`,
/// `PART_C_PHASE` for `phase=1`, and `P11_B_PHASE` for `phase=11`), whose `fn_ptr` lives inside
/// `vodka.exe` rather than `game_scarlett_master.exe`.
///
/// On Pass 0, VODKA's `run_phases` injects these alongside the title's source phase (`0x015B_4AA0`
/// / `0x0125_8AD0`), and `take_split_source` consumes the source phase once. On Pass 1 (which replays
/// the ring without re-entering `run_phases`), the title's source phase runs unsplit — so skipping
/// VODKA's synthetic split phases on Pass 1 (and letting `safe_free_phase` immediately clear TLS on
/// Pass 0 without deferring them) preserves full Pass 0 4-way split speed while preventing Pass 1
/// from running Lighting/P11 concurrently twice (which otherwise corrupts `sub_1455ACD50` into an
/// infinite linked-list cycle!).
#[inline]
unsafe fn is_vodka_synthetic_split_phase(dl_ptr: usize, ty: u32, base: usize) -> bool {
    if dl_ptr <= 0x10000 || base == 0 || (ty != 1 && ty != 11) {
        return false;
    }
    let fn_ptr = unsafe { *((dl_ptr + 8) as *const usize) };
    fn_ptr != 0 && (fn_ptr < base || fn_ptr >= base.saturating_add(0x0C00_0000))
}

unsafe extern "system" fn hk_free_draw_list(mgr: usize, dl: usize) -> usize {
    if DP_DEFER_FREE.load(Ordering::Acquire) && dl > 0x10000 {
        let ty = unsafe { *((dl + 28) as *const u32) };
        if !unsafe { is_vodka_synthetic_split_phase(dl, ty, afw_state::game_base()) } {
            let mut g = DP_DEFERRED_DLS.lock().unwrap_or_else(|e| e.into_inner());
            g.push((mgr, dl));
            return 0;
        }
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_FREE_DRAW_LIST.load(Ordering::Acquire)) };
    unsafe { orig(mgr, dl) }
}

unsafe extern "system" fn hk_upload_global_matrices(
    ctx: usize,
    world_ptr: usize,
    blk_ptr: usize,
    sector_ptr: usize,
) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_UPLOAD_GLOBAL_MATRICES.load(Ordering::Acquire)) };

    // Stage 1 Dual-Pass & Stage 2 Hybrid SPS:
    // - In Stage 2 SPS Pass 0 GBuffer geometry DLs (`65..=77, 79, 81`), feed exact Two-Eye Union `U`
    //   matrices into CB #2 (so in-shader meshlet culling covers BOTH asymmetric lenses!) while
    //   `ResourceDescriptorHeap[999_990]` holds full asymmetric `[M_{U->Eye0}, M_{U->Eye1}]`!
    // - In all other passes (Stage 1 Dual-Pass + Stage 2 Deferred/Lighting/Water/PostFX/DLSS),
    //   write exact Eye `e` view + exact asymmetric projection idempotently into CB #2!
    if DP_ACTIVE.load(Ordering::Acquire) {
        if let Some(fctx) = get_dp_frame_ctx() {
            // Never override Union matrices on Pass-0 shared-once DLs (e.g. `dl78` DL_BUILD_BVH,
            // `dl83` global RT/GI setup, `dl22..26` world-space shadow maps): they must stay at Union U!
            if fctx.eye == 0
                && current_dl_type()
                    .is_some_and(|t| is_shared_once_dl_type(t) || is_shadow_map_dl_type(t))
            {
                return unsafe { orig(ctx, world_ptr, blk_ptr, sector_ptr) };
            }

            let mut local_blk = AlignedMatrixBlock([0u8; 384]);
            let eye = fctx.eye;
            let patched = unsafe {
                patch_matrix_block_for_eye(&mut local_blk, blk_ptr, sector_ptr, &fctx, eye, false)
            };
            if patched {
                DP_MAT_OVERRIDES[eye & 1].fetch_add(1, Ordering::Relaxed);
                return unsafe { orig(ctx, world_ptr, local_blk.0.as_ptr() as usize, sector_ptr) };
            }
        }
    }

    unsafe { orig(ctx, world_ptr, blk_ptr, sector_ptr) }
}

/// Intercepts `grcComputeContext::UploadGlobalMatricesCore` (`RVA 0x052A_0AC0`) so async-compute
/// passes (including `dl58` StrandHair visibility rasterization `qword_14855F5B0`/`qword_14855FCE0`)
/// receive exact per-eye asymmetric matrices instead of Update-Thread Symmetric Union matrices!
unsafe extern "system" fn hk_compute_upload_global_matrices(
    ctx: usize,
    world_ptr: usize,
    blk_ptr: usize,
    sector_ptr: usize,
) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, usize, usize) -> usize = unsafe {
        core::mem::transmute(ORIG_COMPUTE_UPLOAD_GLOBAL_MATRICES.load(Ordering::Acquire))
    };

    if DP_ACTIVE.load(Ordering::Acquire) {
        if let Some(fctx) = get_dp_frame_ctx() {
            let skip_shared_p0 = fctx.eye == 0
                && current_dl_type()
                    .is_some_and(|t| is_shared_once_dl_type(t) || is_shadow_map_dl_type(t));
            if !skip_shared_p0 {
                let mut local_blk = AlignedMatrixBlock([0u8; 384]);
                let eye = fctx.eye;
                let patched = unsafe {
                    patch_matrix_block_for_eye(
                        &mut local_blk,
                        blk_ptr,
                        sector_ptr,
                        &fctx,
                        eye,
                        false,
                    )
                };
                if patched {
                    DP_COMP_MAT_OVERRIDES[eye & 1].fetch_add(1, Ordering::Relaxed);
                    return unsafe {
                        orig(ctx, world_ptr, local_blk.0.as_ptr() as usize, sector_ptr)
                    };
                }
                return unsafe { orig(ctx, world_ptr, blk_ptr, sector_ptr) };
            }
        }
    }

    unsafe { orig(ctx, world_ptr, blk_ptr, sector_ptr) }
}

#[inline]
unsafe fn dispatch_hair_sim_or_skip<const IDX: usize>(v4: usize) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        DP_HAIR_SIM_SKIPS.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(ORIG_HAIR_SIM[IDX].load(Ordering::Acquire)) };
    unsafe { orig(v4) }
}

unsafe extern "system" fn hk_hair_sim_0(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<0>(v4) }
}
unsafe extern "system" fn hk_hair_sim_1(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<1>(v4) }
}
unsafe extern "system" fn hk_hair_sim_2(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<2>(v4) }
}
unsafe extern "system" fn hk_hair_sim_3(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<3>(v4) }
}
unsafe extern "system" fn hk_hair_sim_4(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<4>(v4) }
}
unsafe extern "system" fn hk_hair_sim_5(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<5>(v4) }
}
unsafe extern "system" fn hk_hair_sim_6(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<6>(v4) }
}
unsafe extern "system" fn hk_hair_sim_7(v4: usize) -> usize {
    unsafe { dispatch_hair_sim_or_skip::<7>(v4) }
}

/// Converts a main-scene Union `grcViewport` (`src_vp`) into Eye `e` Asymmetric inside `dst_vp`
/// (preserving `src_vp`'s own jitter, near/far, sector origin, and target dimensions!).
/// Returns `true` if `src_vp` matched the main Union camera and was converted.
unsafe fn convert_union_viewport_to_eye(
    dst_vp: usize,
    src_vp: usize,
    fctx: &DualPassFrameCtx,
    e: usize,
    base: usize,
) -> bool {
    if !fctx.has_union_snap || src_vp < 0x10000 || dst_vp < 0x10000 || base == 0 {
        return false;
    }
    let u_pos = [
        fctx.rec.union_cam[3][0],
        fctx.rec.union_cam[3][1],
        fctx.rec.union_cam[3][2],
    ];
    let p = unsafe { *((src_vp + 0xF0) as *const [f32; 3]) };
    let dx = p[0] - u_pos[0];
    let dy = p[1] - u_pos[1];
    let dz = p[2] - u_pos[2];
    if !(dx * dx + dy * dy + dz * dz < 0.25) {
        return false;
    }
    let vp_proj = unsafe { *((src_vp + 0x2C0) as *const [[f32; 4]; 4]) };
    let is_main_union = is_perspective_proj(&vp_proj)
        && (vp_proj[0][0] - fctx.union_proj[0][0]).abs() < 0.08
        && (vp_proj[1][1] - fctx.union_proj[1][1]).abs() < 0.08;
    if !is_main_union {
        return false;
    }
    // Never double-shift a `g_FrameViewports` copy that already has Eye `e`'s `delta`
    // (check BOTH world camera position `+0xF0 == EyePos` AND legacy `rel_inv[3] == delta`!).
    let delta_chk = [
        fctx.rec.cam_eye[e][3][0] - u_pos[0],
        fctx.rec.cam_eye[e][3][1] - u_pos[1],
        fctx.rec.cam_eye[e][3][2] - u_pos[2],
    ];
    let cam_pos_err = (p[0] - fctx.rec.cam_eye[e][3][0]).abs()
        + (p[1] - fctx.rec.cam_eye[e][3][1]).abs()
        + (p[2] - fctx.rec.cam_eye[e][3][2]).abs();
    let ri_chk = unsafe { *((src_vp + 0x300) as *const [[f32; 4]; 4]) };
    let already_shifted = cam_pos_err < 0.005
        || (ri_chk[3][0] - delta_chk[0]).abs()
            + (ri_chk[3][1] - delta_chk[1]).abs()
            + (ri_chk[3][2] - delta_chk[2]).abs()
            < 0.002;
    if already_shifted {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src_vp as *const u8, dst_vp as *mut u8, GRC_VIEWPORT_SIZE);
        let delta = [
            fctx.rec.cam_eye[e][3][0] - u_pos[0],
            fctx.rec.cam_eye[e][3][1] - u_pos[1],
            fctx.rec.cam_eye[e][3][2] - u_pos[2],
        ];
        let prev_u = [
            fctx.rec.prev_union_cam[3][0],
            fctx.rec.prev_union_cam[3][1],
            fctx.rec.prev_union_cam[3][2],
        ];
        let prev_delta = [
            fctx.rec.prev_cam_eye[e][3][0] - prev_u[0],
            fctx.rec.prev_cam_eye[e][3][1] - prev_u[1],
            fctx.rec.prev_cam_eye[e][3][2] - prev_u[2],
        ];
        if !already_shifted {
            let mut w_view = *((dst_vp + 0x40) as *const [[f32; 4]; 4]);
            let mut w_cam = *((dst_vp + 0xC0) as *const [[f32; 4]; 4]);
            apply_eye_translation_to_view_pair(&mut w_view, &mut w_cam, delta);
            ((dst_vp + 0x40) as *mut [[f32; 4]; 4]).write_unaligned(w_view);
            ((dst_vp + 0xC0) as *mut [[f32; 4]; 4]).write_unaligned(w_cam);

            let mut pw_view = *((dst_vp + 0x140) as *const [[f32; 4]; 4]);
            let mut pw_cam = *((dst_vp + 0x1C0) as *const [[f32; 4]; 4]);
            apply_eye_translation_to_view_pair(&mut pw_view, &mut pw_cam, prev_delta);
            ((dst_vp + 0x140) as *mut [[f32; 4]; 4]).write_unaligned(pw_view);
            ((dst_vp + 0x1C0) as *mut [[f32; 4]; 4]).write_unaligned(pw_cam);

            let mut rv = *((dst_vp + 0x280) as *const [[f32; 4]; 4]);
            let mut ri = *((dst_vp + 0x300) as *const [[f32; 4]; 4]);
            let mut prv = *((dst_vp + 0x380) as *const [[f32; 4]; 4]);
            apply_eye_translation_to_view_pair(&mut rv, &mut ri, delta);
            apply_eye_translation_to_view_only(&mut prv, prev_delta);
            ((dst_vp + 0x280) as *mut [[f32; 4]; 4]).write_unaligned(rv);
            ((dst_vp + 0x300) as *mut [[f32; 4]; 4]).write_unaligned(ri);
            ((dst_vp + 0x380) as *mut [[f32; 4]; 4]).write_unaligned(prv);
        }
        let rebuild_derived: unsafe extern "system" fn(usize) =
            core::mem::transmute(base + RVA_VP_REBUILD_DERIVED);
        rebuild_derived(dst_vp);
    }
    true
}

/// Intercepts `grcViewport::SetCurrent(grcViewport* vp, bool upload)` (`RVA 0x0500_3F30`).
/// Draw lists (`dl27` cascade shadow collector, `dl01` deferred lighting, `dl11` water, `dl13/14`
/// alpha, `dl15` postFX, RTGI/RT reflections) pass their own baked-in Union `grcViewport` snapshot
/// (`a1 + 1968`) or stack-allocated viewports (`sub_1411CE1A0`) here, which sets `TLS[+4792]` AND
/// uploads `gDeferredProjParams` + `gEyeX/Y/Z` screen-to-world rays (`sub_144E6C030`, which
/// natively honors `+0x6F8/+0x6FC` asymmetric shear!).
/// Using a fresh slot from the per-thread 16-slot `TLS_EYE_VPS` ring on every conversion prevents
/// nested `prev = SetCurrent(inner); ...; SetCurrent(prev)` scopes and in-place mutations of
/// `TLS[+4792]` (`sub_1411CE1A0` clip planes in `dl01`) from aliasing or returning stale state!
unsafe extern "system" fn hk_set_current_viewport(vp: usize, upload: u8) -> usize {
    let orig: unsafe extern "system" fn(usize, u8) -> usize =
        unsafe { core::mem::transmute(ORIG_SET_CURRENT_VIEWPORT.load(Ordering::Acquire)) };

    if vp >= 0x10000 && DP_ACTIVE.load(Ordering::Acquire) {
        let dl_ty = current_dl_type();
        let pass = DP_ACTIVE_PASS.load(Ordering::Relaxed);
        let keep_union = pass == 0 && dl_ty.is_some_and(is_shared_once_dl_type);
        if !keep_union {
            let base = afw_state::game_base();
            // `qword_14876EAF0` (`sr_denoising` saved PrevViewport) is already isolated per-eye!
            if base != 0 && vp == base + crate::vr::dual::stereo_temporal::RVA_SR_PREV_VIEWPORT {
                return unsafe { orig(vp, upload) };
            }
            if let (Some(fctx), true) = (get_dp_frame_ctx(), base != 0) {
                let e = fctx.eye & 1;
                let is_tls_self = TLS_EYE_VPS.with(|cell| {
                    let base_p = cell.get() as usize;
                    vp >= base_p && vp < base_p + core::mem::size_of::<[[AlignedViewport; 16]; 2]>()
                });
                if !is_tls_self {
                    let slot = TLS_EYE_VP_RING_IDX.with(|r| {
                        let mut a = r.get();
                        let s = a[e] & 15;
                        a[e] = (s + 1) & 15;
                        r.set(a);
                        s
                    });
                    let tls_ptr = TLS_EYE_VPS
                        .with(|cell| unsafe { (*cell.get())[e][slot].0.as_mut_ptr() as usize });
                    if unsafe { convert_union_viewport_to_eye(tls_ptr, vp, &fctx, e, base) } {
                        DP_VP_SET_OVERRIDES[e].fetch_add(1, Ordering::Relaxed);
                        return unsafe { orig(tls_ptr, upload) };
                    }
                }
            }
        }
    }

    unsafe { orig(vp, upload) }
}

/// Intercepts `ComputeDeferredProjParams(out_proj, out_eye_x, out_eye_y, out_eye_z, vp)` (`RVA 0x04E6_C030`).
/// Catches callers like `dl36` (`sub_14545BFA0`) that `memcpy` `g_FrameViewports[render_slot]`
/// during Pass 0 (while it is still Union for SPS GBuffer & Shadows!) and compute global
/// screen-to-world ray/volumetric/shadow CBs — ensuring Eye 0 and Eye 1 have 100% identical
/// asymmetric ray precision across EVERY pass!
unsafe extern "system" fn hk_compute_deferred_proj(
    out_proj: usize,
    out_x: usize,
    out_y: usize,
    out_z: usize,
    vp: usize,
) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_COMPUTE_DEFERRED_PROJ.load(Ordering::Acquire)) };

    if vp >= 0x10000 && DP_ACTIVE.load(Ordering::Acquire) {
        let dl_ty = current_dl_type();
        let pass = DP_ACTIVE_PASS.load(Ordering::Relaxed);
        let keep_union = pass == 0 && dl_ty.is_some_and(is_shared_once_dl_type);
        if !keep_union {
            let base = afw_state::game_base();
            // `qword_14876EAF0` (`sr_denoising` saved PrevViewport) is already isolated per-eye!
            if base != 0 && vp == base + crate::vr::dual::stereo_temporal::RVA_SR_PREV_VIEWPORT {
                return unsafe { orig(out_proj, out_x, out_y, out_z, vp) };
            }
            if let (Some(fctx), true) = (get_dp_frame_ctx(), base != 0) {
                let e = fctx.eye & 1;
                let dst_ptr =
                    TLS_DEFERRED_VP.with(|cell| unsafe { (*cell.get()).0.as_mut_ptr() as usize });
                if vp != dst_ptr
                    && unsafe { convert_union_viewport_to_eye(dst_ptr, vp, &fctx, e, base) }
                {
                    DP_DEF_PROJ_OVERRIDES[e].fetch_add(1, Ordering::Relaxed);
                    return unsafe { orig(out_proj, out_x, out_y, out_z, dst_ptr) };
                }
            }
        }
    }

    unsafe { orig(out_proj, out_x, out_y, out_z, vp) }
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct AlignedVec4([f32; 4]);

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct AlignedMat4([[f32; 4]; 4]);

#[derive(Clone, Copy)]
struct RtDirEyeHist {
    last_frame_idx: u64,
    valid: bool,
    prev_basis: [[f32; 4]; 3],
    curr_basis: [[f32; 4]; 3],
    prev_pos: [f32; 3],
    curr_pos: [f32; 3],
}

impl Default for RtDirEyeHist {
    fn default() -> Self {
        Self {
            last_frame_idx: u64::MAX,
            valid: false,
            prev_basis: [[0.0; 4]; 3],
            curr_basis: [[0.0; 4]; 3],
            prev_pos: [0.0; 3],
            curr_pos: [0.0; 3],
        }
    }
}

static RTDIR_EYE_HIST: Mutex<[RtDirEyeHist; 2]> = Mutex::new([
    RtDirEyeHist {
        last_frame_idx: u64::MAX,
        valid: false,
        prev_basis: [[0.0; 4]; 3],
        curr_basis: [[0.0; 4]; 3],
        prev_pos: [0.0; 3],
        curr_pos: [0.0; 3],
    },
    RtDirEyeHist {
        last_frame_idx: u64::MAX,
        valid: false,
        prev_basis: [[0.0; 4]; 3],
        curr_basis: [[0.0; 4]; 3],
        prev_pos: [0.0; 3],
        curr_pos: [0.0; 3],
    },
]);

/// Intercepts `CRtDirectionalShadows::UploadCB(CRtDirectionalShadows* rtdir)` (`sub_140D262F0`).
/// Replaces the Update-Thread Union-viewport `prev_gEyeX/Y/Z` (`+0x00..0x2F`), `cameraDelta`
/// (`+0x30..0x3B`), `rot_only_view * proj` (`+0x40..0x7F`), and `tan_h / width` (`+0xD0`) inside
/// `rtdir + 240 * render_slot + 96` with exact per-eye asymmetric values before uploading to the
/// GPU, then restores the original 240-byte staging struct cleanly.
unsafe extern "system" fn hk_rtdir_upload_cb(rtdir: usize) -> f64 {
    let orig: unsafe extern "system" fn(usize) -> f64 =
        unsafe { core::mem::transmute(ORIG_RTDIR_UPLOAD_CB.load(Ordering::Acquire)) };

    if rtdir < 0x10000 || !DP_ACTIVE.load(Ordering::Acquire) {
        return unsafe { orig(rtdir) };
    }

    let base = afw_state::game_base();
    if base == 0 {
        return unsafe { orig(rtdir) };
    }

    let render_slot = unsafe { *((base + RVA_G_VIEWPORT_IDX_B) as *const i32) };
    if !(0..=3).contains(&render_slot) {
        return unsafe { orig(rtdir) };
    }

    let (eye, frame_idx, eye_pos) = {
        let Some(fctx) = get_dp_frame_ctx() else {
            return unsafe { orig(rtdir) };
        };
        let e = fctx.eye & 1;
        (
            e,
            fctx.rec.game_frame_idx as u64,
            [
                fctx.rec.cam_eye[e][3][0],
                fctx.rec.cam_eye[e][3][1],
                fctx.rec.cam_eye[e][3][2],
            ],
        )
    };

    let render_vp = base + RVA_G_FRAME_VIEWPORTS + (render_slot as usize) * GRC_VIEWPORT_SIZE;
    let cb_ptr = rtdir + 240 * (render_slot as usize) + 96;
    static VERIFIED_VP_BASE: AtomicUsize = AtomicUsize::new(0);
    static VERIFIED_RTDIR: AtomicUsize = AtomicUsize::new(0);
    if VERIFIED_VP_BASE.load(Ordering::Acquire) != base {
        if !crate::vr::dual::game_scanner::is_committed_readable(
            base + RVA_G_FRAME_VIEWPORTS,
            4 * GRC_VIEWPORT_SIZE,
        ) {
            return unsafe { orig(rtdir) };
        }
        VERIFIED_VP_BASE.store(base, Ordering::Release);
    }
    if VERIFIED_RTDIR.load(Ordering::Acquire) != rtdir {
        if !crate::vr::dual::game_scanner::is_committed_readable(rtdir + 96, 4 * 240) {
            return unsafe { orig(rtdir) };
        }
        VERIFIED_RTDIR.store(rtdir, Ordering::Release);
    }

    // Synchronize in-place staging struct mutation across VODKA 0.7.6 4-way Lighting Split workers!
    static RTDIR_CB_LOCK: Mutex<()> = Mutex::new(());
    let _rtdir_guard = RTDIR_CB_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Save the original Update-Thread 240-byte CB so we leave game memory pristine after upload.
    let mut orig_cb = [0u8; 240];
    unsafe {
        core::ptr::copy_nonoverlapping(cb_ptr as *const u8, orig_cb.as_mut_ptr(), 240);
    }

    // Copy the Render Thread's active Eye `e` Asymmetric `grcViewport` (`render_vp`) into an aligned
    // local buffer so our temporary `SetJitterFlag`/`SetCameraMatrix` calls never mutate global state.
    let mut vp_copy = AlignedViewport([0u8; GRC_VIEWPORT_SIZE]);
    unsafe {
        core::ptr::copy_nonoverlapping(
            render_vp as *const u8,
            vp_copy.0.as_mut_ptr(),
            GRC_VIEWPORT_SIZE,
        );
    }
    let vp_ptr = vp_copy.0.as_mut_ptr() as usize;

    // 1. Compute current-frame asymmetric `(gEyeX, gEyeY, gEyeZ)` via original `ComputeDeferredProjParams`.
    let mut out_proj = AlignedVec4([0.0; 4]);
    let mut cur_x = AlignedVec4([0.0; 4]);
    let mut cur_y = AlignedVec4([0.0; 4]);
    let mut cur_z = AlignedVec4([0.0; 4]);
    let orig_cdp: unsafe extern "system" fn(usize, usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_COMPUTE_DEFERRED_PROJ.load(Ordering::Acquire)) };
    unsafe {
        orig_cdp(
            &mut out_proj as *mut AlignedVec4 as usize,
            &mut cur_x as *mut AlignedVec4 as usize,
            &mut cur_y as *mut AlignedVec4 as usize,
            &mut cur_z as *mut AlignedVec4 as usize,
            vp_ptr,
        );
    }

    // Advance per-eye temporal basis once per `(frame_idx, eye)` (`UploadCB` is invoked twice per eye).
    let (prev_basis, cam_delta) = {
        let mut hist = RTDIR_EYE_HIST.lock().unwrap_or_else(|e| e.into_inner());
        let h = &mut hist[eye];
        let cur_basis = [cur_x.0, cur_y.0, cur_z.0];
        if !h.valid {
            h.prev_basis = cur_basis;
            h.curr_basis = cur_basis;
            h.prev_pos = eye_pos;
            h.curr_pos = eye_pos;
            h.last_frame_idx = frame_idx;
            h.valid = true;
        } else if h.last_frame_idx != frame_idx {
            h.prev_basis = h.curr_basis;
            h.prev_pos = h.curr_pos;
            h.curr_basis = cur_basis;
            h.curr_pos = eye_pos;
            h.last_frame_idx = frame_idx;
        }
        (
            h.prev_basis,
            [
                h.curr_pos[0] - h.prev_pos[0],
                h.curr_pos[1] - h.prev_pos[1],
                h.curr_pos[2] - h.prev_pos[2],
            ],
        )
    };

    // 2. Build rotation-only `View * Proj` (`+0x40..0x7F`) mirroring `sub_143284140` L75-L92 exactly.
    let set_jitter: unsafe extern "system" fn(usize, u8) -> u8 =
        unsafe { core::mem::transmute(base + RVA_VP_SET_JITTER_FLAG) };
    let set_cam: unsafe extern "system" fn(usize, usize, u8) -> usize =
        unsafe { core::mem::transmute(base + RVA_VP_SET_CAM_MATRIX) };
    let build_vp: unsafe extern "system" fn(usize, usize) =
        unsafe { core::mem::transmute(base + RVA_VP_BUILD_VIEW_PROJ) };

    let mut rot_cam = AlignedMat4(unsafe { *((vp_ptr + 0xC0) as *const [[f32; 4]; 4]) });
    rot_cam.0[3] = [0.0, 0.0, 0.0, 0.0];
    let mut out_vp_mat = AlignedMat4([[0.0; 4]; 4]);
    unsafe {
        set_jitter(vp_ptr, 1);
        set_cam(vp_ptr, &rot_cam as *const AlignedMat4 as usize, 0);
        build_vp(vp_ptr, &mut out_vp_mat as *mut AlignedMat4 as usize);
    }

    // 3. Patch the 240-byte CB fields (`+0x00..0x2F` prev_gEye, `+0x30..0x3B` camDelta, `+0x40..0x7F` VP, `+0xD0` tan_h/width).
    unsafe {
        ((cb_ptr + 0x00) as *mut [f32; 4]).write_unaligned(prev_basis[0]);
        ((cb_ptr + 0x10) as *mut [f32; 4]).write_unaligned(prev_basis[1]);
        ((cb_ptr + 0x20) as *mut [f32; 4]).write_unaligned(prev_basis[2]);
        ((cb_ptr + 0x30) as *mut [f32; 3]).write_unaligned(cam_delta);
        ((cb_ptr + 0x40) as *mut [[f32; 4]; 4]).write_unaligned(out_vp_mat.0);

        let half_w = *((vp_ptr + 0x200) as *const f32);
        let tan_h = *((vp_ptr + 0x6F0) as *const f32);
        let w_px = ((2.0 * half_w + 0.5) as i32) as f32;
        if w_px > 0.0 && tan_h.is_finite() {
            ((cb_ptr + 0xD0) as *mut f32).write_unaligned(tan_h / w_px);
        }
    }

    DP_RTDIR_CB_OVERRIDES[eye].fetch_add(1, Ordering::Relaxed);
    let ret = unsafe { orig(rtdir) };

    unsafe {
        core::ptr::copy_nonoverlapping(orig_cb.as_ptr(), cb_ptr as *mut u8, 240);
    }
    ret
}

/// Intercepts `CCascadeShadows::UploadCB` (`sub_140F66BB0`): replaces the Update-Thread Union
/// `_RSI[0x00..0x40]` (camera basis + `tan_h/v` + `EyePos`) and `_RSI[0x80..0x90]` (`shift + jitter`)
/// with Eye `e`'s active asymmetric `grcViewport` (`render_vp`) right before uploading the 560-byte
/// Cascade Shadow CB (`word_1484DCE0C`), then restores the original Union bytes cleanly!
unsafe extern "system" fn hk_cascade_shadow_upload_cb(a1: usize, a2: usize) {
    let orig: unsafe extern "system" fn(usize, usize) =
        unsafe { core::mem::transmute(ORIG_CASCADE_SHADOW_UPLOAD_CB.load(Ordering::Acquire)) };

    if !DP_ACTIVE.load(Ordering::Acquire) {
        unsafe { orig(a1, a2) };
        return;
    }
    let base = afw_state::game_base();
    if base == 0 {
        unsafe { orig(a1, a2) };
        return;
    }
    let render_slot = unsafe { *((base + RVA_G_VIEWPORT_IDX_B) as *const i32) };
    if !(0..=3).contains(&render_slot) {
        unsafe { orig(a1, a2) };
        return;
    }
    let eye = (DP_ACTIVE_EYE.load(Ordering::Acquire) & 1) as usize;
    let render_vp = base + RVA_G_FRAME_VIEWPORTS + (render_slot as usize) * GRC_VIEWPORT_SIZE;
    let parity = (unsafe { *((base + RVA_CASCADE_SHADOW_PARITY) as *const u32) } as usize) ^ 1;
    let rsi_ptr = base + RVA_CASCADE_SHADOW_DATA + 4 * (3288 * (parity & 1) + 3028);

    static VERIFIED_CASCADE_BASE: AtomicUsize = AtomicUsize::new(0);
    if VERIFIED_CASCADE_BASE.load(Ordering::Acquire) != base {
        if !crate::vr::dual::game_scanner::is_committed_readable(
            base + RVA_G_FRAME_VIEWPORTS,
            4 * GRC_VIEWPORT_SIZE,
        ) || !crate::vr::dual::game_scanner::is_committed_readable(
            base + RVA_CASCADE_SHADOW_DATA + 4 * 3028,
            4 * 3288 + 0x90,
        ) {
            unsafe { orig(a1, a2) };
            return;
        }
        VERIFIED_CASCADE_BASE.store(base, Ordering::Release);
    }

    let _guard = CASCADE_CB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut saved_0 = AlignedMat4([[0.0; 4]; 4]);
    let mut saved_80 = AlignedVec4([0.0; 4]);
    let mut new_0 = AlignedMat4([[0.0; 4]; 4]);
    let mut new_80 = AlignedVec4([0.0; 4]);

    unsafe {
        core::ptr::copy_nonoverlapping(rsi_ptr as *const u8, saved_0.0.as_mut_ptr() as *mut u8, 64);
        core::ptr::copy_nonoverlapping(
            (rsi_ptr + 0x80) as *const u8,
            saved_80.0.as_mut_ptr() as *mut u8,
            16,
        );

        let build_vp_mat: unsafe extern "system" fn(usize, usize) =
            core::mem::transmute(base + RVA_CASCADE_BUILD_VP_MAT);
        build_vp_mat(&mut new_0 as *mut AlignedMat4 as usize, render_vp);

        let shx = *((render_vp + 0x6F8) as *const f32);
        let shy = *((render_vp + 0x6FC) as *const f32);
        let jx = *((render_vp + 0x708) as *const f32);
        let jy = *((render_vp + 0x70C) as *const f32);
        new_80.0 = [shx + jx, shy + jy, 0.0, 0.0];

        core::ptr::copy_nonoverlapping(new_0.0.as_ptr() as *const u8, rsi_ptr as *mut u8, 64);
        core::ptr::copy_nonoverlapping(
            new_80.0.as_ptr() as *const u8,
            (rsi_ptr + 0x80) as *mut u8,
            16,
        );
    }

    DP_CSM_CB_OVERRIDES[eye].fetch_add(1, Ordering::Relaxed);
    unsafe { orig(a1, a2) };

    unsafe {
        core::ptr::copy_nonoverlapping(saved_0.0.as_ptr() as *const u8, rsi_ptr as *mut u8, 64);
        core::ptr::copy_nonoverlapping(
            saved_80.0.as_ptr() as *const u8,
            (rsi_ptr + 0x80) as *mut u8,
            16,
        );
    }
}

static ORIG_BUILD_GPU_CULL_CB: AtomicUsize = AtomicUsize::new(0);
static ORIG_MESHLET_CULL_UPLOAD_CB: AtomicUsize = AtomicUsize::new(0);
static ORIG_MESHLET_CULL_GET_HIZ: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL83_CLEAR_GET_HIZ: AtomicUsize = AtomicUsize::new(0);
static DP_MESHLET_CB_FIXES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_MESHLET_HIZ_ZEROES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static ORIG_LIGHT_SOFTOCC_TEST: AtomicUsize = AtomicUsize::new(0);

/// Surgical 5-byte call sites inside `meshlet_culling` (`sub_14325C500`, Items #1 & #7):
/// - `0x0325_C992`: `call sub_144D9DCC0(*v14, word_14840632A, *v7 + 96, 456, 456, 0)` — uploads the
///   456-byte `meshlet_culling` CB (`cb + 0x0C = RelView`, `cb + 0x4C = Proj`, `cb + 0x8C = ViewProj`,
///   `cb + 0xE8 = ri[3]`). Because `sub_14325B4F0` ALREADY subtracted `grcViewport[+0x0F0]` (`EyePos`!)
///   from every entity world matrix, keeping `RelView[3] = -R^T * delta` double-shifted every meshlet
///   by `2 * IPD` (`6.4 cm`), culling close car roofs/visors/A-pillars! Zeroing the duplicate translation
///   row & recomputing `ViewProj = RelView_eye * Proj` aligns meshlet culling to 0.000 mm!
/// - `0x0325_C9D3`: `call sub_145250410()` — fetches `depth_pyramid` SRV for `dl65` Hi-Z meshlet
///   occlusion culling. Returning Rockstar's own native Hi-Z-disabled zero-depth fallback
///   `*(_QWORD *)(*(base + 0x0A95_8670) + 40)` (`qword_14A958670->default_srv`) eliminates false
///   asymmetric border-clamp Hi-Z occlusion of car roof/sun visor/A-pillar & trees while preserving
///   100% of GPU frustum + backface + small-triangle meshlet culling!
const RVA_CALL_MESHLET_CULL_UPLOAD_CB: usize = 0x0325_C992;
const BYTES_CALL_MESHLET_CULL_UPLOAD_CB: [u8; 5] = [0xE8, 0x29, 0x13, 0xB4, 0x01];
const RVA_CALL_MESHLET_CULL_GET_HIZ: usize = 0x0325_C9D3;
const BYTES_CALL_MESHLET_CULL_GET_HIZ: [u8; 5] = [0xE8, 0x38, 0x3A, 0xFF, 0x01];
/// Unhooked caller of `sub_145250410()` inside `sub_1435B76C0` (called by `sub_1403DE930` inside
/// `dl35`/`dl83` InstanceCulling!): returns `depth_pyramid` SRV to `sub_1432BFDE0` even when
/// `hk_dispatch_instance_culling` zeroed `orig_cb + 928`!
const RVA_CALL_DL83_CLEAR_GET_HIZ: usize = 0x035B_775F;
const BYTES_CALL_DL83_CLEAR_GET_HIZ: [u8; 5] = [0xE8, 0xAC, 0x8C, 0xC9, 0x01];
static ORIG_SOFTOCC_KICK_RASTER: AtomicUsize = AtomicUsize::new(0);
static ORIG_SCAN_PACK_ENTITIES_1: AtomicUsize = AtomicUsize::new(0);
static ORIG_SCAN_PACK_ENTITIES_2: AtomicUsize = AtomicUsize::new(0);
static DP_LIGHT_SOFTOCC_CLEARS: AtomicU64 = AtomicU64::new(0);

/// `sub_140B7E2E0` (`COcclusion::KickRasterizeJobs(rstContext*, fence*)`) & `qword_14928E5E0[0]`
/// (main-view `128x72` CPU SoftOcclusion rasterizer context).
/// Kept active by default (`occluder layers`) so 100% of static building/terrain/prop/vehicle
/// occlusion culling runs for maximum Dual-Pass FPS (+18–24%), while `hk_scan_pack_entities_1/2`
/// (`sub_144F2DA60`/`sub_144F2E420`) selectively clears the `128x72` SoftOcc occluded mask ONLY
/// for `CLightEntity` (`entity_type == 9`) so exterior porch lights never pop behind car A-pillars!
const RVA_SOFTOCC_KICK_RASTER: usize = 0x00B7_E2E0;
const ENTRY_SOFTOCC_KICK_RASTER: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
const RVA_SOFTOCC_RASTERIZERS: usize = 0x0928_E5E0;
/// `sub_144DE9760(rst_worker, verts, indices, n_idx, n_vert, needs_clip)`:
/// Software `128x72` occluder triangle submitter (`verts` = 16-byte aligned `[x,y,z,w]` array,
/// `rst_worker + 0xA0` = world camera position). Under VR's `~110°` vertical FOV (2.2× wider than
/// Xbox's `49.6°` TV FOV), `64×36` Hi-Z SoftOcc cells are `3.06°` tall (vs `1.38°`), plus `±32 mm`
/// stereo eye parallax (`IPD/2`). Inseting submitted occluder geometry inward by 1 VR cell + IPD
/// margin (`inset_z = 0.08 + dist * 0.055`, `inset_xy = 0.08 + dist * 0.035`) keeps ALL 3 CPU
/// SoftOcc layers (`boxes + meshes + portals`) 100% active at full FPS while preventing rooflines
/// from falsely swallowing distant trees/objects in VR!
const RVA_SOFTOCC_RASTER_PRIM: usize = 0x04DE_9760;
const ENTRY_SOFTOCC_RASTER_PRIM: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0xB8, 0x78, 0x10, 0x00,
    0x00,
];
static ORIG_SOFTOCC_RASTER_PRIM: AtomicUsize = AtomicUsize::new(0);

/// `sub_144F2DA60` and `sub_144F2E420` (`fwScanEntities` entity-visibility output packers):
/// Both take `(scan_ctx, out_buf, soa_batch, count, world_ptr)` right after `sub_140096F50`
/// populates `soa_batch[21]` (`+0xA8`, per-entity 64-bit `128x72` SoftOcc occluded mask) and
/// `soa_batch[4]` (`+0x20`, per-entity type/flags where `(flags >> 16) & 0xF == 9` is `CLightEntity`).
const RVA_SCAN_PACK_ENTITIES_1: usize = 0x04F2_DA60;
const RVA_SCAN_PACK_ENTITIES_2: usize = 0x04F2_E420;
const ENTRY_SCAN_PACK_ENTITIES: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0xB8, 0xB8, 0xCC, 0x00,
    0x00,
];

/// Zero `+928` (`depth_pyramid`) inside shared-Union `dl83` (`InstanceCulling`).
/// Default `false`: keeping `dl83` Hi-Z active culls occluded geometry behind walls for a massive
/// +45–75% Dual-Pass FPS speedup, while RAGE 9's two-pass Hi-Z (`dl66` `BuildDepthPyramid` +
/// `dl67..=dl82` re-test with per-eye isolated `depth_pyramid` `0x100` & 0.000 mm
/// `hk_meshlet_cull_upload_cb`) recovers any rare cross-eye false occlusions cleanly!
fn cull_dl83_hiz_zero() -> bool {
    false
}

/// Zero `+924` (`128x72` Union CPU SoftOcclusion) inside shared-Union `dl83` (`InstanceCulling`).
fn cull_dl83_softocc_zero() -> bool {
    true
}

/// Zero previous-frame `depth_pyramid` inside `dl65` (main opaque Z-prepass meshlet culling).
/// Default `false`: `hk_meshlet_cull_upload_cb` fixes `dl65`'s `cb+0x8C` (`PrevViewProj`) to
/// 0.000 mm eye-relative alignment against THIS EYE's isolated `depth_pyramid` (`0x100`).
fn cull_dl65_hiz_zero() -> bool {
    false
}

/// Zero current-frame per-eye `depth_pyramid` inside `dl66..=dl82` & `dl12..=dl14` meshlet culling.
/// Default `false`: `dl66` (`sub_140CEF7F0 -> sub_143565230(0)`) has already built THIS EYE's
/// exact current-frame asymmetric `depth_pyramid`, and `hk_meshlet_cull_upload_cb` strips the
/// 2×-IPD shift on `cb+0x8C` (`CurViewProj`) to 0.000 mm!
fn cull_gbuf_hiz_zero() -> bool {
    false
}

#[inline]
fn mul_row_mat4(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] =
                a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j];
        }
    }
    out
}

/// Surgical call-site hook of `sub_144D9DCC0` inside `meshlet_culling` (`sub_14325C500` @ `0x0325_C992`):
/// eliminates the 2× IPD double-shift on close interior/car/prop meshlets (Item #7)!
///
/// CRITICAL: `sub_144D9DCE0` creates a LIVE GPU descriptor pointing directly at `cb_ptr`
/// (translated via `qword_149E1DAD0 + (cb_ptr - lpAddress)` inside GTA VI's GPU upload ring),
/// NOT a CPU-side memcpy! We MUST patch `cb_ptr` IN-PLACE and flush it via `RVA_FLUSH_GPU_RING_CB`
/// — passing a stack pointer causes dead-stack GPU reads (single-eye static-meshlet blackouts &
/// `0x887A0006` GPU hangs!). Also note `sub_140399BE0` line 83: `cb + 0x8C` is `PrevViewProj` on
/// `dl65` (main opaque GBuffer Hi-Z reprojection) and `CurViewProj` on `dl != 65`, so we only
/// rewrite `cb + 0x8C` when `dl != 65`.
/// CRITICAL ABI: `sub_144D9DCE0` takes 64-bit `a4: usize` and 64-bit `a5: usize` (`v14 = a4 / a5`)!
/// Declaring `size_b: u32` leaves non-zero upper 32 bits in `[rsp+20h]`, causing `456 / 0x7FFB000001C8 == 0`
/// (`count=0` null buffer view in `larp_gpu` -> 100% culled static meshlets!). MUST be `usize`!
unsafe extern "system" fn hk_meshlet_cull_upload_cb(
    ctx: usize,
    reg_word: u32,
    cb_ptr: usize,
    size_a: usize,
    size_b: usize,
    flag: u8,
) -> usize {
    let orig: unsafe extern "system" fn(usize, u32, usize, usize, usize, u8) -> usize =
        unsafe { core::mem::transmute(ORIG_MESHLET_CULL_UPLOAD_CB.load(Ordering::Acquire)) };

    let dl_opt = current_dl_type();
    let is_main_eye_dl =
        dl_opt.is_some_and(|t| t == 35 || (65..=82).contains(&t) || (12..=14).contains(&t));
    if is_main_eye_dl && DP_ACTIVE.load(Ordering::Acquire) && size_a == 456 && cb_ptr >= 0x10000 {
        let base = afw_state::game_base();
        if base != 0 {
            unsafe {
                let p = cb_ptr as *mut u8;
                let mut rv = (p.add(0x0C) as *const [[f32; 4]; 4]).read_unaligned();
                let proj = (p.add(0x4C) as *const [[f32; 4]; 4]).read_unaligned();
                let trans_mag = rv[3][0].abs() + rv[3][1].abs() + rv[3][2].abs();
                let strip_ipd = trans_mag > 1e-4 && trans_mag < 0.25;
                let need_dl65_prev = dl_opt == Some(65);
                if is_perspective_proj(&proj) && (strip_ipd || need_dl65_prev) {
                    let eye = (DP_ACTIVE_EYE.load(Ordering::Relaxed) & 1) as usize;
                    if strip_ipd {
                        // `sub_14325B4F0` already subtracted `grcViewport[+0xF0]` (= `EyePos`), so the
                        // camera-relative view matrix around `EyePos` MUST have zero translation row!
                        rv[3] = [0.0, 0.0, 0.0, 1.0];
                        (p.add(0x0C) as *mut [[f32; 4]; 4]).write_unaligned(rv);
                        (p.add(0xE8) as *mut [f32; 3]).write_unaligned([0.0, 0.0, 0.0]);
                    }
                    if dl_opt != Some(65) {
                        let vp_cur = mul_row_mat4(&rv, &proj);
                        (p.add(0x8C) as *mut [[f32; 4]; 4]).write_unaligned(vp_cur);
                    } else if need_dl65_prev {
                        // On `dl65`, `cb+0x8C` is `PrevViewProj` (`sub_14415D3F0`), mapping meshlet
                        // coordinates `(P - CurEyePos)` into previous-frame eye clip space!
                        // ALWAYS sync `cb+0x8C` on `dl65` (even when `rv[3]` is already 0!) so `dl65`
                        // never tests Eye `e`'s Asymmetric `depth_pyramid` against Union `PrevViewProj`!
                        if let Some(fctx) = get_dp_frame_ctx() {
                            if fctx.has_union_snap && is_perspective_proj(&fctx.union_prev_proj) {
                                let vp_prev = mul_row_mat4(
                                    &fctx.eye_prev_rel_view_eye_origin[eye],
                                    &fctx.union_prev_proj,
                                );
                                (p.add(0x8C) as *mut [[f32; 4]; 4]).write_unaligned(vp_prev);
                            }
                        }
                    }
                    // `0x20c7eb95f29749e1.dxil` (`meshlet_culling` Path A, lines 647..727) subtracts
                    // `cb + 0xCC` (`sector_pos`) from world-sector static meshlets on the GPU!
                    // Syncing `cb + 0xCC` to `EyePos` aligns BOTH Path A (static trees/buildings) AND
                    // Path B (`sub_14325B4F0` dynamic props) to 0.000 mm around `EyePos` matching `rv[3]=0`!
                    if let Some(fctx) = get_dp_frame_ctx() {
                        let eye_sec = encode_eye_sector(&fctx, eye);
                        (p.add(0xCC) as *mut [u8; 16]).write_unaligned(eye_sec);
                    }
                    let flush_cb: unsafe extern "system" fn(usize, usize) =
                        core::mem::transmute(base + RVA_FLUSH_GPU_RING_CB);
                    flush_cb(cb_ptr, 456);
                }
            }
        }
    }
    unsafe { orig(ctx, reg_word, cb_ptr, size_a, size_b, flag) }
}

/// Surgical call-site hook of `sub_145250410()` inside `meshlet_culling` (`sub_14325C500` @ `0x0325_C9D3`):
/// returns the `grcTextureView*` SRV of GTA VI's `0.0f R32_FLOAT` zero-depth texture
/// (`*(_QWORD *)(qword_14876A850 + 40)`, matching `sub_1425CF5B0` line 9 & `InstanceCulling`)
/// on main-eye asymmetric GBuffer/transparent passes so turning inside cars NEVER falsely Hi-Z-culls
/// roof/sun-visor/A-pillar/tree meshlets against asymmetric border-clamped previous-frame depth!
/// (NOTE: `qword_14A958670` is `g_WhiteTex` = `1.0f` = near plane in Reversed-Z — NEVER return it
/// while the Hi-Z-enabled compute shader is active or it culls 100% of `dl65` meshlets!)
unsafe extern "system" fn hk_dl83_clear_get_hiz() -> usize {
    let orig: unsafe extern "system" fn() -> usize =
        unsafe { core::mem::transmute(ORIG_DL83_CLEAR_GET_HIZ.load(Ordering::Acquire)) };
    if DP_ACTIVE.load(Ordering::Acquire)
        && !afw_state::symmetric_projection_enabled()
        && (cull_dl83_hiz_zero() || !per_eye_dl83_enabled())
    {
        let base = afw_state::game_base();
        if base != 0 {
            let zero_tex = unsafe { *((base + RVA_HIZ_ZERO_FLOAT_RT) as *const usize) };
            if zero_tex >= 0x10000 {
                let zero_srv = unsafe { *((zero_tex + 40) as *const usize) };
                if zero_srv >= 0x10000 {
                    return zero_srv;
                }
            }
        }
    }
    unsafe { orig() }
}

unsafe extern "system" fn hk_meshlet_cull_get_hiz() -> usize {
    let orig: unsafe extern "system" fn() -> usize =
        unsafe { core::mem::transmute(ORIG_MESHLET_CULL_GET_HIZ.load(Ordering::Acquire)) };

    let dl_opt = current_dl_type();
    let is_main_eye_dl =
        dl_opt.is_some_and(|t| t == 35 || (65..=82).contains(&t) || (12..=14).contains(&t));
    let zero_this_dl = if dl_opt == Some(65) {
        cull_dl65_hiz_zero()
    } else {
        cull_gbuf_hiz_zero()
    };
    if is_main_eye_dl
        && zero_this_dl
        && DP_ACTIVE.load(Ordering::Acquire)
        && !afw_state::symmetric_projection_enabled()
    {
        let base = afw_state::game_base();
        if base != 0 {
            let zero_tex = unsafe { *((base + RVA_HIZ_ZERO_FLOAT_RT) as *const usize) };
            if zero_tex >= 0x10000 {
                let zero_srv = unsafe { *((zero_tex + 40) as *const usize) };
                if zero_srv >= 0x10000 {
                    return zero_srv;
                }
            }
        }
    }
    unsafe { orig() }
}

/// Bitmask of main-view `128x72` CPU SoftOcc occluder layers to KEEP (`mask`, default `7`):
/// bit 0 (`1`) = static mesh occluders, bit 1 (`2`) = static box occluders, bit 2 (`4`) = interior/portal quads.
fn softocc_keep_mask() -> u32 {
    7
}

/// Bitmask of `eEntityType` (`(flags >> 16) & 0xF`) exempted from `128x72` CPU SoftOcc in `fwScan`
/// (`layers`, default `0x200` = `1 << 9` = `CLightEntity`).
fn softocc_bypass_type_mask() -> u32 {
    1 << 9
}

#[inline]
unsafe fn clear_light_softocc_masks(soa: usize, count: i32) {
    if !afw_state::vr_enabled()
        || !afw_state::world_seen()
        || soa < 0x10000
        || count <= 0
        || count > 4096
    {
        return;
    }
    let type_arr = unsafe { *((soa + 0x20) as *const usize) };
    let occ_arr = unsafe { *((soa + 0xA8) as *const usize) };
    if type_arr < 0x10000 || occ_arr < 0x10000 {
        return;
    }
    let bypass_mask = softocc_bypass_type_mask();
    let mut cleared = 0u64;
    for i in 0..(count as usize) {
        let occ_ptr = (occ_arr + 8 * i) as *mut u64;
        let occ_val = unsafe { occ_ptr.read_unaligned() };
        if occ_val != 0 {
            let flags = unsafe { *((type_arr + 4 * i) as *const u32) };
            let etype = (flags >> 16) & 0xF;
            if ((bypass_mask >> etype) & 1) != 0 {
                unsafe { occ_ptr.write_unaligned(0) };
                cleared += 1;
            }
        }
    }
}

unsafe extern "system" fn hk_scan_pack_entities_1(
    a1: usize,
    a2: usize,
    soa: usize,
    count: i32,
    a5: usize,
) -> usize {
    unsafe { clear_light_softocc_masks(soa, count) };
    let orig: unsafe extern "system" fn(usize, usize, usize, i32, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_SCAN_PACK_ENTITIES_1.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2, soa, count, a5) }
}

unsafe extern "system" fn hk_scan_pack_entities_2(
    a1: usize,
    a2: usize,
    soa: usize,
    count: i32,
    a5: usize,
) -> usize {
    unsafe { clear_light_softocc_masks(soa, count) };
    let orig: unsafe extern "system" fn(usize, usize, usize, i32, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_SCAN_PACK_ENTITIES_2.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2, soa, count, a5) }
}

/// Conservative VR SoftOcc angular inset scale (`scale`, default `0.055`, `0` = off).
/// Compensates `128x72 -> 64x36` cell coarsening from `49.6°` flat TV FOV (`1.38°`/cell) to
/// `~110°` VR FOV (`3.06°`/cell) + `±32 mm` stereo eye IPD parallax without disabling SoftOcc!
fn softocc_vr_inset_k() -> f32 {
    0.055
}

unsafe extern "system" fn hk_softocc_raster_prim(
    rst_worker: usize,
    verts: usize,
    indices: usize,
    n_idx: i32,
    n_vert: u32,
    needs_clip: u8,
) {
    let orig: unsafe extern "system" fn(usize, usize, usize, i32, u32, u8) =
        unsafe { core::mem::transmute(ORIG_SOFTOCC_RASTER_PRIM.load(Ordering::Acquire)) };
    let k = softocc_vr_inset_k();
    if k > 0.0
        && afw_state::vr_enabled()
        && afw_state::world_seen()
        && rst_worker >= 0x10000
        && verts >= 0x10000
        && (3..=256).contains(&n_vert)
    {
        #[repr(C, align(16))]
        struct AlignedVerts([[f32; 4]; 256]);
        let mut shrunk = AlignedVerts([[0.0; 4]; 256]);
        let nv = n_vert as usize;
        unsafe {
            let src = verts as *const [f32; 4];
            let cam = *((rst_worker + 0xA0) as *const [f32; 4]);
            let mut cx = 0.0f32;
            let mut cy = 0.0f32;
            let mut cz = 0.0f32;
            for i in 0..nv {
                let v = src.add(i).read_unaligned();
                shrunk.0[i] = v;
                cx += v[0];
                cy += v[1];
                cz += v[2];
            }
            let inv_n = 1.0 / (nv as f32);
            cx *= inv_n;
            cy *= inv_n;
            cz *= inv_n;
            let dx_c = cx - cam[0];
            let dy_c = cy - cam[1];
            let dz_c = cz - cam[2];
            let dist = (dx_c * dx_c + dy_c * dy_c + dz_c * dz_c).sqrt();
            let is_persp = *((rst_worker + 0xE4) as *const u8) == 1;
            if is_persp && dist.is_finite() && dist < 2000.0 {
                // Only shrink perspective main-view occluders. Pull vertical faces inward by
                // `min(0.08 + dist * k, 1.8m)` (~1 VR 64x36 cell) and horizontal faces radially
                // inward by `min(0.08 + dist * 0.65 * k, 1.2m)` (yaw-invariant!), so nearby
                // rooflines never swallow trees behind them while distant hills/skyscrapers keep
                // full occlusion culling speed!
                let inset_z = (0.08 + dist * k).min(1.8);
                let inset_xy = (0.08 + dist * (k * 0.65)).min(1.2);
                let mut max_rz = 0.0f32;
                let mut max_rxy = 0.0f32;
                for i in 0..nv {
                    let v = shrunk.0[i];
                    let rx = v[0] - cx;
                    let ry = v[1] - cy;
                    let rz = (v[2] - cz).abs();
                    let rxy = (rx * rx + ry * ry).sqrt();
                    if rz > max_rz {
                        max_rz = rz;
                    }
                    if rxy > max_rxy {
                        max_rxy = rxy;
                    }
                }
                if max_rz <= inset_z || max_rxy <= inset_xy {
                    // Occluder is thinner/shorter than 1 VR 64x36 cell — skip to avoid false culling.
                    return;
                }
                let s_xy = ((max_rxy - inset_xy) / max_rxy).clamp(0.0, 1.0);
                let s_z = ((max_rz - inset_z) / max_rz).clamp(0.0, 1.0);
                for i in 0..nv {
                    let v = &mut shrunk.0[i];
                    v[0] = cx + (v[0] - cx) * s_xy;
                    v[1] = cy + (v[1] - cy) * s_xy;
                    v[2] = cz + (v[2] - cz) * s_z;
                }
                orig(
                    rst_worker,
                    shrunk.0.as_ptr() as usize,
                    indices,
                    n_idx,
                    n_vert,
                    needs_clip,
                );
                return;
            }
        }
    }
    unsafe { orig(rst_worker, verts, indices, n_idx, n_vert, needs_clip) };
}

unsafe extern "system" fn hk_softocc_kick_raster(rst_ctx: usize, fence: usize) -> usize {
    let keep = softocc_keep_mask();
    if afw_state::vr_enabled() && afw_state::world_seen() && keep != 7 && rst_ctx >= 0x10000 {
        let base = afw_state::game_base();
        if base != 0 {
            let main_rst = unsafe { *((base + RVA_SOFTOCC_RASTERIZERS) as *const usize) };
            if rst_ctx == main_rst {
                let n_mesh = unsafe { *((rst_ctx + 672) as *const u32) };
                let n_box = unsafe { *((rst_ctx + 416) as *const u32) };
                let dyn_ptr = unsafe { *((rst_ctx + 152) as *const usize) };
                unsafe {
                    if (keep & 1) == 0 {
                        ((rst_ctx + 672) as *mut u32).write_unaligned(0);
                    }
                    if (keep & 2) == 0 {
                        ((rst_ctx + 416) as *mut u32).write_unaligned(0);
                    }
                    if (keep & 4) == 0 {
                        ((rst_ctx + 152) as *mut usize).write_unaligned(0);
                    }
                }
                static LOG_N: AtomicU64 = AtomicU64::new(0);
                let n = LOG_N.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= 4 {
                    vlog!(
                        "[softocc-mask] main-view 128x72 CPU occluders #{n} keep={keep:#x}: \
                         meshes={n_mesh} boxes={n_box} dyn={dyn_ptr:#x}"
                    );
                }
            }
        }
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_SOFTOCC_KICK_RASTER.load(Ordering::Acquire)) };
    unsafe { orig(rst_ctx, fence) }
}

/// Detour of `sub_140226BF0` (CPU `128x72` Software-Occlusion light visibility test):
/// Returns `1` (not occluded) in VR gameplay so peripheral lights (e.g. far-left motel porch
/// fluorescent tubes) never pop off/on against coarse `128x72` single-eye occluder cells while
/// preserving full frustum culling (`sub_144F87E50`) and distance fade (`sub_144FF5EB0`).
unsafe extern "system" fn hk_light_softocc_test(light_ptr: usize) -> u8 {
    if afw_state::vr_enabled() && afw_state::world_seen() {
        static SKIP_LOG: AtomicU64 = AtomicU64::new(0);
        let n = SKIP_LOG.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 4 {
            vlog!("[light-softocc] bypassed coarse 128x72 CPU light SoftOcclusion #{n}");
        }
        return 1;
    }
    let orig: unsafe extern "system" fn(usize) -> u8 =
        unsafe { core::mem::transmute(ORIG_LIGHT_SOFTOCC_TEST.load(Ordering::Acquire)) };
    unsafe { orig(light_ptr) }
}

#[inline]
unsafe fn resolve_srv_obj_idx(base: usize, srv_obj: usize) -> u32 {
    let desc_base = unsafe { *((base + RVA_DESC_HEAP_BASE) as *const usize) };
    if srv_obj > 0x10000 && desc_base > 0x10000 {
        let desc_ptr = unsafe { *((srv_obj + 24) as *const usize) };
        if desc_ptr >= desc_base {
            return ((desc_ptr - desc_base) >> 5) as u32;
        }
    }
    0
}

#[inline]
unsafe fn resolve_rt_srv_idx(base: usize, rt_global_rva: usize) -> u32 {
    let rt = unsafe { *((base + rt_global_rva) as *const usize) };
    if rt > 0x10000 {
        let srv_obj = unsafe { *((rt + 40) as *const usize) };
        return unsafe { resolve_srv_obj_idx(base, srv_obj) };
    }
    0
}

/// Detour of `BuildGpuCullCb(vp, batch_ptr, dl_type)` (`sub_140C4B900`, `RVA 0x00C4_B900`):
/// Intercepts 972-byte GPU culling CBs built on the Update Thread (and Render Thread).
/// In Asymmetric Native Stereo, replaces `+924` (`SoftOcc`, Standard-Z) with `qword_149F361D0`
/// (`1.0f` far plane) and (when `zero Hi-Z`) `+928` (`depth_pyramid`, Reversed-Z
/// `R32_FLOAT`) with `qword_14876A850` (`0.0f` far plane) while keeping `flags` (`+276 = 0x160`)
/// 100% intact.
unsafe extern "system" fn hk_build_gpu_cull_cb(vp: usize, batch_ptr: usize, dl_type: i32) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, i32) -> usize =
        unsafe { core::mem::transmute(ORIG_BUILD_GPU_CULL_CB.load(Ordering::Acquire)) };
    let cb = unsafe { orig(vp, batch_ptr, dl_type) };
    if cb < 0x10000
        || !afw_state::is_native_stereo_mode()
        || afw_state::symmetric_projection_enabled()
    {
        return cb;
    }
    let base = afw_state::game_base();
    if base == 0 {
        return cb;
    }
    unsafe {
        let old_flags = *((cb + 276) as *const u32);
        let old_924 = *((cb + 924) as *const u32);
        let old_928 = *((cb + 928) as *const u32);
        if old_928 != 0 {
            let soft_occ_idx = if cull_dl83_softocc_zero() {
                resolve_rt_srv_idx(base, RVA_SOFT_OCC_FAR_RT)
            } else {
                0
            };
            let hiz_zero_idx = if cull_dl83_hiz_zero() {
                resolve_rt_srv_idx(base, RVA_HIZ_ZERO_FLOAT_RT)
            } else {
                0
            };
            let mut changed = false;
            if soft_occ_idx != 0 {
                ((cb + 924) as *mut u32).write_unaligned(soft_occ_idx);
                changed = true;
            }
            if hiz_zero_idx != 0 {
                ((cb + 928) as *mut u32).write_unaligned(hiz_zero_idx);
                changed = true;
            }
            if changed {
                let flush_cb: unsafe extern "system" fn(usize, usize) =
                    core::mem::transmute(base + RVA_FLUSH_GPU_RING_CB);
                flush_cb(cb, 972);
                static SEEN_DLS: AtomicU64 = AtomicU64::new(0);
                let bit = 1u64 << ((dl_type as u32) & 63);
                let log_it = (SEEN_DLS.fetch_or(bit, Ordering::Relaxed) & bit) == 0;
                if log_it {
                    let new_924 = *((cb + 924) as *const u32);
                    let new_928 = *((cb + 928) as *const u32);
                    vlog!(
                        "[cull-cb] BuildGpuCullCb dl={dl_type}: flags={old_flags:#x}(kept) \
                         soft_occ={old_924}->{new_924} hiz={old_928}->{new_928}"
                    );
                }
            }
        }
    }
    cb
}

/// Detour of `DispatchInstanceCulling(batch_ctx, dl_type)` (`sub_14047E1B0`):
/// Runs **PER-EYE** (`Pass 0 = Eye 0`, `Pass 1 = Eye 1`) inline on the main Graphics Queue
/// (`byte_1477D8D10[render_slot] = 0`, zero Async-Compute race!) with:
/// 1. Eye `e`'s exact Asymmetric `eye_vp` (6 exact asymmetric frustum planes at `+0x560` rebuilt by
///    `RegeneratePerspective`, Eye `e` `View` at `+0x40`, Eye `e` Asymmetric `ProjMtx` at `+0x80`,
///    and Eye `e` `CamPos` at `+0xF0`),
/// 2. A fresh per-eye 972-byte GPU upload-ring CB (`sub_144E319C0(972, 4, 1)`) populated via
///    Rockstar's own `sub_1425D7E60` so Pass 0 & Pass 1 never overwrite each other's in-flight CB,
/// 3. `+928` (`depth_pyramid`) bound to **Eye `e`'s own isolated Asymmetric `depth_pyramid`**
///    (`qword_148769F60`, swapped per-eye by `stereo_temporal.rs` `0x100`) -> **0.000 px mismatch!**
///
/// Previously running `dl83` once with Symmetric `110.4°` Union `ProjMtx` against Eye 0's Asymmetric
/// `99°` (`m20 = ±0.14`, ~250 px shifted) `depth_pyramid` caused `InstanceCulling` (`0x86792d7994f58f6e.dxil`)
/// to falsely Hi-Z-cull visible trees/objects even while standing 100% still looking straight ahead!
unsafe extern "system" fn hk_dispatch_instance_culling(a1: usize, dl_type: u32) {
    let orig: unsafe extern "system" fn(usize, u32) =
        unsafe { core::mem::transmute(ORIG_DISPATCH_INSTANCE_CULLING.load(Ordering::Acquire)) };

    let is_gbuf_cull = dl_type == 35 || dl_type == 83 || (65..=82).contains(&dl_type);
    if !is_gbuf_cull || a1 < 0x10000 || !DP_ACTIVE.load(Ordering::Acquire) {
        unsafe { orig(a1, dl_type) };
        return;
    }

    let count_398 = unsafe { *((a1 + 398) as *const u16) };
    if count_398 == 0 {
        unsafe { orig(a1, dl_type) };
        return;
    }

    let base = afw_state::game_base();
    let orig_vp = unsafe { *((a1 + 8) as *const usize) };
    let orig_cb = unsafe { *((a1 + 328) as *const usize) };
    if base == 0 || orig_cb < 0x10000 {
        unsafe { orig(a1, dl_type) };
        return;
    }

    let eye = (DP_ACTIVE_EYE.load(Ordering::Relaxed) & 1) as usize;
    let use_per_eye = per_eye_dl83_enabled();

    if use_per_eye && orig_vp >= 0x10000 {
        if let Some(fctx) = get_dp_frame_ctx() {
            let eye_vp = TLS_CULL_VP.with(|cell| unsafe { (*cell.get()).0.as_mut_ptr() as usize });
            if unsafe { convert_union_viewport_to_eye(eye_vp, orig_vp, &fctx, eye, base) } {
                let alloc_cb: unsafe extern "system" fn(i32, i32, i32) -> usize =
                    unsafe { core::mem::transmute(base + RVA_ALLOC_GPU_RING_CB) };
                let eye_cb = unsafe { alloc_cb(972, 4, 1) };
                if eye_cb >= 0x10000 {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            orig_cb as *const u8,
                            eye_cb as *mut u8,
                            972,
                        );
                        let fill_vp: unsafe extern "system" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) -> usize = core::mem::transmute(base + RVA_FILL_GPU_CULL_CB_VP);
                        fill_vp(
                            eye_cb,
                            eye_vp + 0x560,
                            eye_vp + 0x40,
                            eye_vp + 0x80,
                            eye_vp + 0xF0,
                            base + RVA_CULL_SCREEN_RECTS,
                            base + RVA_CULL_SCREEN_RECTS + 0x10,
                        );
                        let old_flags = *((eye_cb + 276) as *const u32);
                        let old_924 = *((eye_cb + 924) as *const u32);
                        let old_928 = *((eye_cb + 928) as *const u32);
                        if cull_dl83_softocc_zero() {
                            let soft_occ_idx = resolve_rt_srv_idx(base, RVA_SOFT_OCC_FAR_RT);
                            if soft_occ_idx != 0 {
                                ((eye_cb + 924) as *mut u32).write_unaligned(soft_occ_idx);
                            }
                        }
                        let new_hiz_idx = if cull_dl83_hiz_zero()
                            || (eye == 1 && DP_FRAMES_COMPLETED.load(Ordering::Relaxed) == 0)
                        {
                            resolve_rt_srv_idx(base, RVA_HIZ_ZERO_FLOAT_RT)
                        } else {
                            let eye_hiz_srv =
                                *((base + RVA_DEPTH_PYRAMID_DEFAULT_SRV) as *const usize);
                            resolve_srv_obj_idx(base, eye_hiz_srv)
                        };
                        if new_hiz_idx != 0 {
                            ((eye_cb + 928) as *mut u32).write_unaligned(new_hiz_idx);
                        }
                        let flush_cb: unsafe extern "system" fn(usize, usize) =
                            core::mem::transmute(base + RVA_FLUSH_GPU_RING_CB);
                        flush_cb(eye_cb, 972);

                        let ptr_to_idx: unsafe extern "system" fn(usize) -> usize =
                            core::mem::transmute(base + RVA_GPU_RING_PTR_TO_IDX);
                        let eye_cb_idx = ptr_to_idx(eye_cb) as u32;
                        let active_pass = DP_ACTIVE_PASS.load(Ordering::Acquire);
                        let pass1_eye0_cb_idx = if active_pass == 0 {
                            let mut m = DP_DL83_PASS0_CB_MAP
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            m.insert((a1, dl_type), eye_cb_idx);
                            None
                        } else {
                            let m = DP_DL83_PASS0_CB_MAP
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            m.get(&(a1, dl_type)).copied()
                        };

                        let mut new_out56: usize = 0;
                        let mut dbg_sz56: usize = 0;
                        let mut dbg_sz80: usize = 0;
                        if let Some(eye0_cb_idx) = pass1_eye0_cb_idx {
                            let out_buf = *((a1 + 336) as *const usize);
                            if out_buf >= 0x10000 {
                                let v6 = *((out_buf + 28) as *const u32);
                                // Exact IDA-verified byte sizes (`sub_1435B7830`, `sub_1435B78A0`, `sub_1435E4D30`):
                                //   `*(out_buf + 56)` has byte size `*(out_buf + 48)` (aligned to 16 B),
                                //   `*(out_buf + 80)` has byte size `*(out_buf + 96)` (can exceed `v6 * 4`!).
                                let raw_sz56 = *((out_buf + 48) as *const u32) as usize;
                                let raw_sz80 = *((out_buf + 96) as *const u32) as usize;
                                let orig_56 = *((out_buf + 56) as *const usize);
                                let orig_80 = *((out_buf + 80) as *const usize);
                                let orig_88 = *((out_buf + 88) as *const usize);
                                let bytes_56 = raw_sz56.max((v6 as usize) * 16);
                                let bytes_80 = raw_sz80.max((v6 as usize) * 4);
                                dbg_sz56 = bytes_56;
                                dbg_sz80 = bytes_80;
                                if bytes_56 >= 16
                                    && bytes_56 <= 4 * 1024 * 1024
                                    && orig_56 >= 0x10000
                                {
                                    let fresh_56 = alloc_cb(bytes_56 as i32, 7, 1);
                                    if fresh_56 >= 0x10000 {
                                        let dst = fresh_56 as *mut [u32; 4];
                                        let n_entries = bytes_56 / 16;
                                        for i in 0..n_entries {
                                            // Exact `xmmword_14615D5E0` from `sub_144E31E90`:
                                            // `DispatchMeshIndirect { x=0, y=1, z=1, pad=0 }`.
                                            dst.add(i).write_unaligned([0, 1, 1, 0]);
                                        }
                                        flush_cb(fresh_56, bytes_56);
                                        let fresh_80 = if orig_80 >= 0x10000
                                            && bytes_80 > 0
                                            && bytes_80 <= 4 * 1024 * 1024
                                        {
                                            let p = alloc_cb(bytes_80 as i32, 3, 4);
                                            if p >= 0x10000 {
                                                core::ptr::write_bytes(p as *mut u8, 0, bytes_80);
                                                flush_cb(p, bytes_80);
                                                p
                                            } else {
                                                orig_80
                                            }
                                        } else {
                                            orig_80
                                        };
                                        let fresh_88 = if orig_88 >= 0x10000 {
                                            let p = alloc_cb(32, 5, 4);
                                            if p >= 0x10000 {
                                                core::ptr::write_bytes(p as *mut u8, 0, 32);
                                                flush_cb(p, 32);
                                                p
                                            } else {
                                                orig_88
                                            }
                                        } else {
                                            orig_88
                                        };
                                        ((out_buf + 56) as *mut usize).write_unaligned(fresh_56);
                                        ((out_buf + 80) as *mut usize).write_unaligned(fresh_80);
                                        ((out_buf + 88) as *mut usize).write_unaligned(fresh_88);
                                        DP_DL83_PASS1_SAVED_OUTBUFS
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .push((out_buf, orig_56, orig_80, orig_88));
                                        new_out56 = fresh_56;
                                    }
                                }
                            }
                            TLS_DL83_SAVED_V81.with(|cell| (*cell.get()).clear());
                            TLS_DL83_PASS1_SWAP
                                .with(|c| c.set(Some((eye0_cb_idx, eye_cb_idx, new_out56))));
                        }

                        ((a1 + 8) as *mut usize).write_unaligned(eye_vp);
                        ((a1 + 328) as *mut usize).write_unaligned(eye_cb);
                        DP_CULL_CB_OVERRIDES[eye].fetch_add(1, Ordering::Relaxed);
                        orig(a1, dl_type);
                        ((a1 + 8) as *mut usize).write_unaligned(orig_vp);
                        ((a1 + 328) as *mut usize).write_unaligned(orig_cb);

                        let mut cloned_v81 = 0usize;
                        if pass1_eye0_cb_idx.is_some() {
                            TLS_DL83_PASS1_SWAP.with(|c| c.set(None));
                            TLS_DL83_SAVED_V81.with(|cell| {
                                let v = &mut *cell.get();
                                cloned_v81 = v.len();
                                for &(batch_a3, orig_v81) in v.iter() {
                                    ((batch_a3 + 96) as *mut usize).write_unaligned(orig_v81);
                                }
                                v.clear();
                            });
                        }

                        static CULL_LOG: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
                        let lc = CULL_LOG[eye].fetch_add(1, Ordering::Relaxed) + 1;
                        if lc <= 4 {
                            let new_924 = *((eye_cb + 924) as *const u32);
                            let new_928 = *((eye_cb + 928) as *const u32);
                            let p00 = *((eye_cb + 0x144) as *const f32);
                            let m20 = *((eye_cb + 0x164) as *const f32);
                            let m21 = *((eye_cb + 0x168) as *const f32);
                            vlog!(
                                "[cull-cb] per-eye-asym #{lc} eye={eye} dl={dl_type} batches={count_398} \
                                 cloned_v81={cloned_v81} sz56={dbg_sz56} sz80={dbg_sz80} cb_idx={eye_cb_idx:#x} flags={old_flags:#x} \
                                 p00={p00:.4} m2=({m20:+.4},{m21:+.4}) \
                                 soft_occ={old_924}->{new_924} hiz={old_928}->{new_928}"
                            );
                        }
                    }
                    return;
                }
            }
        }
    }

    // Fallback (shared culling): shared Union cull with safe SoftOcc & zero-HiZ in Asymmetric mode.
    unsafe {
        let soft_occ_idx = if cull_dl83_softocc_zero() {
            resolve_rt_srv_idx(base, RVA_SOFT_OCC_FAR_RT)
        } else {
            0
        };
        let hiz_zero_idx = if cull_dl83_hiz_zero() || !afw_state::symmetric_projection_enabled() {
            resolve_rt_srv_idx(base, RVA_HIZ_ZERO_FLOAT_RT)
        } else {
            0
        };
        let old_flags = *((orig_cb + 276) as *const u32);
        let old_924 = *((orig_cb + 924) as *const u32);
        let old_928 = *((orig_cb + 928) as *const u32);
        let mut changed = false;
        if soft_occ_idx != 0 && old_924 != soft_occ_idx {
            ((orig_cb + 924) as *mut u32).write_unaligned(soft_occ_idx);
            changed = true;
        }
        if hiz_zero_idx != 0 && old_928 != hiz_zero_idx {
            ((orig_cb + 928) as *mut u32).write_unaligned(hiz_zero_idx);
            changed = true;
        }
        if changed {
            let flush_cb: unsafe extern "system" fn(usize, usize) =
                core::mem::transmute(base + RVA_FLUSH_GPU_RING_CB);
            flush_cb(orig_cb, 972);
        }

        static CULL_FB_LOG: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
        let lc = CULL_FB_LOG[eye].fetch_add(1, Ordering::Relaxed) + 1;
        if lc <= 4 {
            let new_924 = *((orig_cb + 924) as *const u32);
            let new_928 = *((orig_cb + 928) as *const u32);
            vlog!(
                "[cull-cb] union-fallback #{lc} eye={eye} dl={dl_type} batches={count_398} flags={old_flags:#x} \
                 soft_occ={old_924}->{new_924} hiz={old_928}->{new_928}"
            );
        }

        DP_CULL_CB_OVERRIDES[eye].fetch_add(1, Ordering::Relaxed);
        orig(a1, dl_type);
    }
}

/// Surgical call-site hook of `sub_144E4AF00` inside `sub_14047E1B0` (`0x0047_E2D9`):
/// On Pass 0 (`TLS_DL83_PASS1_SWAP == None`), runs `orig` untouched to populate `a1 + 400`,
/// `*(out_buf + 104)`, `*(out_buf + 20)`, and each batch's 92-byte `v81 = *(batch_a3 + 96)`.
/// On Pass 1 (`TLS_DL83_PASS1_SWAP == Some((eye0_cb_idx, eye1_cb_idx))`), SKIPS `orig`
/// (zero bucket duplication, zero `*(out_buf + 104)` overflow!) and clones each active batch's
/// 92-byte `v81` into a fresh GPU upload-ring copy with `eye1_cb_idx` so Eye 1 dispatches with
/// its own Asymmetric frustum + Eye 1 `depth_pyramid` and zero Pass-0 GPU write race!
unsafe extern "system" fn hk_dl83_add_batch(
    buckets: usize,
    dl_type: u32,
    batch_a3: usize,
    batch_a4: usize,
    out_buf: usize,
) {
    if let Some((eye0_cb_idx, eye1_cb_idx, new_out56)) = TLS_DL83_PASS1_SWAP.with(|c| c.get()) {
        if batch_a4 >= 0x10000 && batch_a3 >= 0x10000 {
            let base = afw_state::game_base();
            if base != 0 {
                unsafe {
                    let orig_v81 = *((batch_a3 + 96) as *const usize);
                    if orig_v81 >= 0x10000 {
                        let w0 = *(orig_v81 as *const u32);
                        let w1 = *((orig_v81 + 4) as *const u32);
                        let w22 = *((orig_v81 + 88) as *const u32);
                        if w0 == eye0_cb_idx || w1 == eye0_cb_idx {
                            let alloc_cb: unsafe extern "system" fn(i32, i32, i32) -> usize =
                                core::mem::transmute(base + RVA_ALLOC_GPU_RING_CB);
                            let new_v81 = alloc_cb(92, 4, 1);
                            if new_v81 >= 0x10000 {
                                core::ptr::copy_nonoverlapping(
                                    orig_v81 as *const u8,
                                    new_v81 as *mut u8,
                                    92,
                                );
                                if w0 == eye0_cb_idx {
                                    *(new_v81 as *mut u32) = eye1_cb_idx;
                                }
                                if w1 == eye0_cb_idx {
                                    *((new_v81 + 4) as *mut u32) = eye1_cb_idx;
                                }
                                if new_out56 >= 0x10000 && w22 != u32::MAX {
                                    let ptr_to_idx: unsafe extern "system" fn(usize) -> usize =
                                        core::mem::transmute(base + RVA_GPU_RING_PTR_TO_IDX);
                                    let draw_idx = *((batch_a3 + 116) as *const u32) as usize;
                                    let ind_ptr = new_out56 + 16 * draw_idx;
                                    *((new_v81 + 88) as *mut u32) = ptr_to_idx(ind_ptr) as u32;
                                }
                                let flush_cb: unsafe extern "system" fn(usize, usize) =
                                    core::mem::transmute(base + RVA_FLUSH_GPU_RING_CB);
                                flush_cb(new_v81, 92);
                                ((batch_a3 + 96) as *mut usize).write_unaligned(new_v81);
                                TLS_DL83_SAVED_V81.with(|cell| {
                                    (*cell.get()).push((batch_a3, orig_v81));
                                });
                            }
                        }
                    }
                }
            }
        }
        return;
    }
    let orig: unsafe extern "system" fn(usize, u32, usize, usize, usize) =
        unsafe { core::mem::transmute(ORIG_DL83_ADD_BATCH.load(Ordering::Acquire)) };
    unsafe { orig(buckets, dl_type, batch_a3, batch_a4, out_buf) };
}
static ORIG_SET_WORLD_MTX_SECTOR: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_WORLD_MTX: AtomicUsize = AtomicUsize::new(0);
static DP_WORLD_MTX_FIXES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Common helper for `grcViewport::SetWorldMtxSector` (`sub_144E3D5C0`) & `grcViewport::SetWorldMtx`
/// (`sub_14513FA50`). Both subtract `decode(vp + 0x400)` from the entity's world position to upload
/// `gWorld` (`qword_1475E8F80`, CB slot +28). Whenever `vp + 0x280` (`rel_view`) ALREADY contains
/// `-delta = -(EyePos - UnionPos)` (`|vp+0x330| > 1e-4`), `vp + 0x400` MUST hold `UnionPos` during
/// `SetWorldMtx` — otherwise `cb48 + 0x160` (`rel_view * proj`) subtracts `delta` a SECOND time
/// (`2x IPD` shift on car taillights, rear glass, sunglasses lenses, POS screens, and storefront glass!).
#[inline]
unsafe fn call_set_world_mtx_aligned(
    orig_addr: usize,
    vp: usize,
    mat: usize,
    flag: u8,
    kind: &'static str,
) -> usize {
    let orig: unsafe extern "system" fn(usize, usize, u8) -> usize =
        unsafe { core::mem::transmute(orig_addr) };
    if DP_ACTIVE.load(Ordering::Acquire) && vp >= 0x10000 && current_dl_type() != Some(43) {
        let ri3 = unsafe { *((vp + 0x330) as *const [f32; 3]) };
        let delta_mag = ri3[0].abs() + ri3[1].abs() + ri3[2].abs();
        if delta_mag > 1e-4 && delta_mag < 0.25 {
            if let Some(fctx) = get_dp_frame_ctx() {
                let sec_ptr = (vp + 0x400) as *mut [u8; 16];
                let orig_sec = unsafe { sec_ptr.read_unaligned() };
                let cur_pos = super::vrik::decode_rage_sector_pos(orig_sec);
                let u = [
                    fctx.rec.union_cam[3][0],
                    fctx.rec.union_cam[3][1],
                    fctx.rec.union_cam[3][2],
                ];
                let d2 = (cur_pos.x - u[0]).powi(2)
                    + (cur_pos.y - u[1]).powi(2)
                    + (cur_pos.z - u[2]).powi(2);
                if d2 > 1e-6 && d2 < 0.25 {
                    static WORLD_MTX_SEC_LOCK: Mutex<()> = Mutex::new(());
                    let _sec_guard = WORLD_MTX_SEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                    let union_sec = encode_union_sector(&fctx);
                    unsafe { sec_ptr.write_unaligned(union_sec) };
                    let ret = unsafe { orig(vp, mat, flag) };
                    unsafe { sec_ptr.write_unaligned(orig_sec) };
                    let e = fctx.eye & 1;
                    return ret;
                }
            }
        }
    }
    unsafe { orig(vp, mat, flag) }
}

unsafe extern "system" fn hk_set_world_mtx_sector(vp: usize, mat: usize, flag: u8) -> usize {
    unsafe {
        call_set_world_mtx_aligned(
            ORIG_SET_WORLD_MTX_SECTOR.load(Ordering::Acquire),
            vp,
            mat,
            flag,
            "Sector",
        )
    }
}

unsafe extern "system" fn hk_set_world_mtx(vp: usize, mat: usize, flag: u8) -> usize {
    unsafe {
        call_set_world_mtx_aligned(
            ORIG_SET_WORLD_MTX.load(Ordering::Acquire),
            vp,
            mat,
            flag,
            "Float",
        )
    }
}

static ORIG_PORTAL_LIGHT_CULL_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_DEFERRED_TILED_LIGHTS: AtomicUsize = AtomicUsize::new(0);
static ORIG_TILED_LIGHTING_DRAW_BKT: AtomicUsize = AtomicUsize::new(0);
static DP_PORTAL_EYE_BUILDS: AtomicU64 = AtomicU64::new(0);
static DP_PORTAL_EYE_APPLIES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static DP_TILED_JITTER_FIXES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

mod light_mix;

struct PortalEyeSnap {
    valid: bool,
    e10_count: u32,
    e30_count: u32,
    e10_bytes: Vec<u8>,
    e30_bytes: Vec<u8>,
    e50_bytes: [u8; 96],
}

static PORTAL_EYE_CACHE: [Mutex<[PortalEyeSnap; 2]>; 2] = [
    Mutex::new([
        PortalEyeSnap {
            valid: false,
            e10_count: 0,
            e30_count: 0,
            e10_bytes: Vec::new(),
            e30_bytes: Vec::new(),
            e50_bytes: [0u8; 96],
        },
        PortalEyeSnap {
            valid: false,
            e10_count: 0,
            e30_count: 0,
            e10_bytes: Vec::new(),
            e30_bytes: Vec::new(),
            e50_bytes: [0u8; 96],
        },
    ]),
    Mutex::new([
        PortalEyeSnap {
            valid: false,
            e10_count: 0,
            e30_count: 0,
            e10_bytes: Vec::new(),
            e30_bytes: Vec::new(),
            e50_bytes: [0u8; 96],
        },
        PortalEyeSnap {
            valid: false,
            e10_count: 0,
            e30_count: 0,
            e10_bytes: Vec::new(),
            e30_bytes: Vec::new(),
            e50_bytes: [0u8; 96],
        },
    ]),
];

/// Detour of `sub_1402DEE20` (Update Thread): builds per-eye interior portal clip rects & clip
/// planes (`sub_1451A12B0`) using each eye's exact asymmetric `grcViewport` into `PORTAL_EYE_CACHE`,
/// then restores `g_FrameViewports[u_slot]` to the untouched Union viewport.
unsafe extern "system" fn hk_portal_light_cull_update() {
    let orig: unsafe extern "system" fn() =
        unsafe { core::mem::transmute(ORIG_PORTAL_LIGHT_CULL_UPDATE.load(Ordering::Acquire)) };
    unsafe { orig() };

    if !afw_state::is_dual_pass_mode() {
        return;
    }
    let base = afw_state::game_base();
    if base == 0 {
        return;
    }
    let enabled = unsafe { *((base + RVA_PORTAL_CULL_ENABLE) as *const u8) };
    if enabled != 1 {
        return;
    }
    let Some(rec) = afw_state::current_update_record() else {
        return;
    };
    let u_slot_i = unsafe { *((base + RVA_G_VIEWPORT_IDX_A) as *const i32) };
    if !(0..2).contains(&u_slot_i) {
        return;
    }
    let u_slot = u_slot_i as usize;
    let vp_addr = base + RVA_G_FRAME_VIEWPORTS + u_slot * GRC_VIEWPORT_SIZE;
    let vp_pos = unsafe { *((vp_addr + 0xF0) as *const [f32; 3]) };
    let u_pos = [
        rec.union_cam[3][0],
        rec.union_cam[3][1],
        rec.union_cam[3][2],
    ];
    let d2 = (vp_pos[0] - u_pos[0]).powi(2)
        + (vp_pos[1] - u_pos[1]).powi(2)
        + (vp_pos[2] - u_pos[2]).powi(2);
    if !(d2 < 1.0) {
        return;
    }

    let e10_ptr = base + RVA_PORTAL_ARR_E10 + u_slot * 16;
    let e30_ptr = base + RVA_PORTAL_ARR_E30 + u_slot * 16;
    let df0_ptr = base + RVA_PORTAL_ARR_DF0 + u_slot * 16;
    let dd0_ptr = base + RVA_PORTAL_ARR_DD0 + u_slot * 16;
    let e50_ptr = base + RVA_PORTAL_CB_E50 + u_slot * 96;
    let param5 = unsafe { *((base + RVA_PORTAL_CULL_PARAM5) as *const f32) };

    let mut saved_vp = [0u8; GRC_VIEWPORT_SIZE];
    unsafe {
        core::ptr::copy_nonoverlapping(
            vp_addr as *const u8,
            saved_vp.as_mut_ptr(),
            GRC_VIEWPORT_SIZE,
        );
    }

    let regen: unsafe extern "system" fn(usize) -> u8 =
        unsafe { core::mem::transmute(base + RVA_REGEN_PERSPECTIVE) };
    let build_portals: unsafe extern "system" fn(usize, usize, usize, usize, f32, usize) =
        unsafe { core::mem::transmute(base + RVA_PORTAL_LIGHT_CULL_BUILD) };

    let mut cache = PORTAL_EYE_CACHE[u_slot]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let sym = afw_state::symmetric_projection_enabled();
    for e in 0..2 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                saved_vp.as_ptr(),
                vp_addr as *mut u8,
                GRC_VIEWPORT_SIZE,
            );
            let delta = [
                rec.cam_eye[e][3][0] - u_pos[0],
                rec.cam_eye[e][3][1] - u_pos[1],
                rec.cam_eye[e][3][2] - u_pos[2],
            ];
            let mut w_view = *((vp_addr + 0x40) as *const [[f32; 4]; 4]);
            let mut w_cam = *((vp_addr + 0xC0) as *const [[f32; 4]; 4]);
            apply_eye_translation_to_view_pair(&mut w_view, &mut w_cam, delta);
            ((vp_addr + 0x40) as *mut [[f32; 4]; 4]).write_unaligned(w_view);
            ((vp_addr + 0xC0) as *mut [[f32; 4]; 4]).write_unaligned(w_cam);

            let sec = super::vrik::encode_rage_sector_pos(super::math::Vec3 {
                x: rec.cam_eye[e][3][0],
                y: rec.cam_eye[e][3][1],
                z: rec.cam_eye[e][3][2],
            });
            ((vp_addr + 0x400) as *mut [u8; 16]).write_unaligned(sec);

            if !sym {
                let ep = super::math::fov_to_engine_params(&rec.sym_fov[e]);
                let prev_ep = super::math::fov_to_engine_params(&rec.prev_sym_fov[e]);
                let tan_v = (ep.vfov_deg.to_radians() * 0.5).tan();
                ((vp_addr + 0x6D8) as *mut f32).write_unaligned(ep.vfov_deg);
                ((vp_addr + 0x6DC) as *mut f32).write_unaligned(ep.aspect);
                ((vp_addr + 0x6E8) as *mut f32).write_unaligned(prev_ep.vfov_deg);
                ((vp_addr + 0x6EC) as *mut f32).write_unaligned(prev_ep.aspect);
                ((vp_addr + 0x6F0) as *mut f32).write_unaligned(ep.aspect * tan_v);
                ((vp_addr + 0x6F4) as *mut f32).write_unaligned(tan_v);
                ((vp_addr + 0x6F8) as *mut f32).write_unaligned(ep.shift_x);
                ((vp_addr + 0x6FC) as *mut f32).write_unaligned(ep.shift_y);
                ((vp_addr + 0x700) as *mut f32).write_unaligned(prev_ep.shift_x);
                ((vp_addr + 0x704) as *mut f32).write_unaligned(prev_ep.shift_y);
            }
            let _ = regen(vp_addr);
            build_portals(e10_ptr, e30_ptr, df0_ptr, dd0_ptr, param5, e50_ptr);

            let e10_cnt = *((e10_ptr + 4) as *const u32);
            let e10_data = *((e10_ptr + 8) as *const usize);
            let e30_cnt = *((e30_ptr + 4) as *const u32);
            let e30_data = *((e30_ptr + 8) as *const usize);
            let snap = &mut cache[e];
            snap.e10_count = e10_cnt;
            snap.e30_count = e30_cnt;
            snap.e10_bytes.clear();
            if e10_cnt > 0 && e10_cnt <= 8192 && e10_data >= 0x10000 {
                snap.e10_bytes
                    .extend_from_slice(core::slice::from_raw_parts(
                        e10_data as *const u8,
                        e10_cnt as usize * 16,
                    ));
            }
            snap.e30_bytes.clear();
            if e30_cnt > 0 && e30_cnt <= 8192 && e30_data >= 0x10000 {
                snap.e30_bytes
                    .extend_from_slice(core::slice::from_raw_parts(
                        e30_data as *const u8,
                        e30_cnt as usize * 4,
                    ));
            }
            core::ptr::copy_nonoverlapping(e50_ptr as *const u8, snap.e50_bytes.as_mut_ptr(), 96);
            snap.valid = true;
        }
    }
    unsafe {
        core::ptr::copy_nonoverlapping(saved_vp.as_ptr(), vp_addr as *mut u8, GRC_VIEWPORT_SIZE);
    }
}

/// Detour of `sub_1416C8260` (`deferred_tiled` local-light pass on Render Thread):
/// Loads the active eye's pre-projected portal clip rects (`E10`), per-light offsets (`E30`),
/// and 96B frustum header (`E50`) before `sub_1416C8260` builds light descriptors & uploads CBs.
unsafe extern "system" fn hk_deferred_tiled_lights(a1: usize) -> usize {
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(ORIG_DEFERRED_TILED_LIGHTS.load(Ordering::Acquire)) };

    if DP_ACTIVE.load(Ordering::Acquire) {
        let base = afw_state::game_base();
        if base != 0 {
            let r_slot_i = unsafe { *((base + RVA_G_VIEWPORT_IDX_B) as *const i32) };
            if (0..2).contains(&r_slot_i) {
                if let Some(fctx) = get_dp_frame_ctx() {
                    let r_slot = r_slot_i as usize;
                    let e = fctx.eye & 1;
                    let cache = PORTAL_EYE_CACHE[r_slot]
                        .lock()
                        .unwrap_or_else(|x| x.into_inner());
                    let snap = &cache[e];
                    if snap.valid {
                        let e10_ptr = base + RVA_PORTAL_ARR_E10 + r_slot * 16;
                        let e30_ptr = base + RVA_PORTAL_ARR_E30 + r_slot * 16;
                        let e50_ptr = base + RVA_PORTAL_CB_E50 + r_slot * 96;
                        unsafe {
                            let e10_cap = *(e10_ptr as *const u32);
                            let e10_data = *((e10_ptr + 8) as *const usize);
                            if snap.e10_count <= e10_cap
                                && (snap.e10_count == 0
                                    || (e10_data >= 0x10000
                                        && snap.e10_bytes.len() == snap.e10_count as usize * 16))
                            {
                                if !snap.e10_bytes.is_empty() {
                                    core::ptr::copy_nonoverlapping(
                                        snap.e10_bytes.as_ptr(),
                                        e10_data as *mut u8,
                                        snap.e10_bytes.len(),
                                    );
                                }
                                *((e10_ptr + 4) as *mut u32) = snap.e10_count;
                            }
                            let e30_cnt = *((e30_ptr + 4) as *const u32);
                            let e30_data = *((e30_ptr + 8) as *const usize);
                            if snap.e30_count <= e30_cnt
                                && e30_data >= 0x10000
                                && snap.e30_bytes.len() == snap.e30_count as usize * 4
                                && !snap.e30_bytes.is_empty()
                            {
                                core::ptr::copy_nonoverlapping(
                                    snap.e30_bytes.as_ptr(),
                                    e30_data as *mut u8,
                                    snap.e30_bytes.len(),
                                );
                            }
                            core::ptr::copy_nonoverlapping(
                                snap.e50_bytes.as_ptr(),
                                e50_ptr as *mut u8,
                                96,
                            );
                        }
                    }
                }
            }
        }
    }

    unsafe { orig(a1) }
}

/// Flushes the 480-byte global-matrices CB (`word_1475EACBA`, `cb+48`) on `ctx`, mirroring
/// `LABEL_7` of `UploadGlobalMatricesCore` (`sub_144FA2DC0`).
#[inline]
unsafe fn flush_global_mat_cb48(base: usize, ctx: usize, cb48_addr: usize, slot_word: u16) {
    let idx = (slot_word as usize) >> 2;
    let mark_fn: unsafe extern "system" fn(usize, u16, usize) =
        unsafe { core::mem::transmute(base + RVA_MARK_CB_DIRTY) };
    unsafe {
        mark_fn(ctx, slot_word, 0);
        *((ctx + 8 * idx + 21824) as *mut usize) = cb48_addr;
        *((ctx + 2 * idx + 28864) as *mut u16) = 480;
        *((ctx + 32) as *mut u64) |= 4096u64 << (slot_word & 3);
    }
}

/// Detour of `sub_1435DC270(ctx_holder, bucket_idx)` (`tiled_lighting` per-bucket draw):
/// For `quadOp` skin/hair buckets `{8, 17, 26, 27}`, temporarily removes `(m20, m21)` asymmetric
/// shear from `cb48 + 0x60` (`gProj[2].xy`) while preserving exact Halton TAA jitter and leaving
/// `cb48 + 0x160` (`ViewProj`) untouched. Restores `cb48 + 0x60` immediately after the draw.
unsafe extern "system" fn hk_tiled_lighting_draw_bkt(ctx_holder: usize, bkt: i32) -> usize {
    let orig: unsafe extern "system" fn(usize, i32) -> usize =
        unsafe { core::mem::transmute(ORIG_TILED_LIGHTING_DRAW_BKT.load(Ordering::Acquire)) };

    let is_affected_bkt = matches!(bkt, 8 | 17 | 26 | 27);
    if is_affected_bkt
        && !afw_state::symmetric_projection_enabled()
        && DP_ACTIVE.load(Ordering::Acquire)
        && ctx_holder >= 0x10000
    {
        let base = afw_state::game_base();
        if base != 0 {
            if let Some(fctx) = get_dp_frame_ctx() {
                let ctx = unsafe { *(ctx_holder as *const usize) };
                if ctx >= 0x10000 {
                    let v5 = unsafe { *((ctx + 74128) as *const i32) };
                    let slot_word = unsafe { *((base + RVA_GLOBAL_MAT_CB48_SLOT) as *const u16) };
                    if (0..64).contains(&v5) && slot_word != 0 {
                        let cb48_addr = base + RVA_GLOBAL_MAT_CB48 + (v5 as usize) * 480;
                        let e = fctx.eye & 1;
                        let fov = &fctx.rec.sym_fov[e];
                        let l = fov.angle_left.tan();
                        let r = fov.angle_right.tan();
                        let u = fov.angle_up.tan();
                        let d = fov.angle_down.tan();
                        let m20 = (r + l) / (r - l).max(1e-5);
                        let m21 = (u + d) / (u - d).max(1e-5);
                        let p2_ptr = (cb48_addr + 0x60) as *mut [f32; 2];
                        let orig_p2 = unsafe { p2_ptr.read_unaligned() };
                        if (m20.abs() + m21.abs()) > 1e-4
                            && (orig_p2[0] - m20).abs() < 0.05
                            && (orig_p2[1] - m21).abs() < 0.05
                        {
                            let pure_jit = [orig_p2[0] - m20, orig_p2[1] - m21];
                            unsafe {
                                p2_ptr.write_unaligned(pure_jit);
                                flush_global_mat_cb48(base, ctx, cb48_addr, slot_word);
                            }
                            let res = unsafe { orig(ctx_holder, bkt) };
                            unsafe {
                                p2_ptr.write_unaligned(orig_p2);
                                flush_global_mat_cb48(base, ctx, cb48_addr, slot_word);
                            }
                            return res;
                        }
                    }
                }
            }
        }
    }

    unsafe { orig(ctx_holder, bkt) }
}

/// Keeps `dword_14765A644` (`ExposureBuf[0/1]`) locked to the same ping-pong slot across Pass 0
/// and Pass 1 of the SAME game frame so both eyes bind identical `(prev, curr)` exposure buffers!
unsafe extern "system" fn hk_postfx_main(a1: u32, a2: usize) -> usize {
    let orig_addr = ORIG_POSTFX_MAIN.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(u32, usize) -> usize =
        unsafe { core::mem::transmute(orig_addr) };
    if DP_ACTIVE.load(Ordering::Acquire) {
        let base = afw_state::game_base();
        static VERIFIED_POSTFX_EXP_BASE: AtomicUsize = AtomicUsize::new(0);
        let exp_ok = base != 0
            && (VERIFIED_POSTFX_EXP_BASE.load(Ordering::Acquire) == base
                || if crate::vr::dual::game_scanner::is_committed_readable(
                    base + RVA_POSTFX_EXP_IDX,
                    4,
                ) {
                    VERIFIED_POSTFX_EXP_BASE.store(base, Ordering::Release);
                    true
                } else {
                    false
                });
        if exp_ok {
            let ptr = (base + RVA_POSTFX_EXP_IDX) as *mut u32;
            let pass = DP_ACTIVE_PASS.load(Ordering::Acquire);
            if pass == 0 {
                let idx = unsafe { ptr.read_volatile() };
                SAVED_POSTFX_EXP_IDX.store(idx, Ordering::Release);
                SAVED_POSTFX_EXP_VALID.store(true, Ordering::Release);
            } else if pass == 1 && SAVED_POSTFX_EXP_VALID.load(Ordering::Acquire) {
                let saved = SAVED_POSTFX_EXP_IDX.load(Ordering::Acquire);
                unsafe { ptr.write_volatile(saved) };
            }
        }
    }
    let result = unsafe { orig(a1, a2) };
    if DP_ACTIVE.load(Ordering::Acquire)
        && HOLD_EXPOSURE.load(Ordering::Acquire)
        && SAVED_POSTFX_EXP_VALID.load(Ordering::Acquire)
    {
        let ptr = (afw_state::game_base() + RVA_POSTFX_EXP_IDX) as *mut u32;
        unsafe { ptr.write_volatile(SAVED_POSTFX_EXP_IDX.load(Ordering::Acquire)) };
    }
    result
}

unsafe extern "system" fn hk_exp_readback(idx: u32, a2: usize) {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        return;
    }
    let orig_addr = ORIG_EXP_READBACK.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(u32, usize) = unsafe { core::mem::transmute(orig_addr) };
    unsafe { orig(idx, a2) }
}

/// `sub_1425F32E0` (`dl15` `1×1` Adapted Exposure `qword_147B95760[2]` + Exposure Histogram
/// `qword_149AA54D8`): skipped on Pass 1 so Eye 0 and Eye 1 share the exact same `1×1` adapted
/// exposure target (`v853`) and histogram (`qword_149AA54D0`) during Tonemap & Bloom!
unsafe extern "system" fn hk_exp_compute(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: u32,
) -> f64 {
    if DP_ACTIVE.load(Ordering::Acquire)
        && (DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 || HOLD_EXPOSURE.load(Ordering::Acquire))
    {
        return 0.0;
    }
    let orig_addr = ORIG_EXP_COMPUTE.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(usize, usize, usize, usize, usize, u32) -> f64 =
        unsafe { core::mem::transmute(orig_addr) };
    unsafe { orig(a1, a2, a3, a4, a5, a6) }
}

unsafe extern "system" fn hk_exp_readback_copy(idx: u32, a2: usize) -> f64 {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        return 0.0;
    }
    let orig_addr = ORIG_EXP_READBACK_COPY.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(u32, usize) -> f64 =
        unsafe { core::mem::transmute(orig_addr) };
    unsafe { orig(idx, a2) }
}

/// Runs `CalculateAdaptedLuminance` (`sub_14119AB00`) ONCE per frame on Pass 1 (skipping Pass 0)
/// so Pass 0 & Pass 1 BOTH tonemap using the exact same Frame N-1 `word_1487674F0[1 - p]`!
unsafe extern "system" fn hk_calc_adapted_lum(a1: usize) -> f64 {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 0 {
        DP_LUM_SYNC_SKIPS.fetch_add(1, Ordering::Relaxed);
        return 0.0;
    }
    // Continue the normal once-per-frame CPU luminance update.
    let orig_addr = ORIG_CALC_ADAPTED_LUM.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(usize) -> f64 = unsafe { core::mem::transmute(orig_addr) };
    unsafe { orig(a1) }
}

/// Replaces Rockstar's hardcoded `(0, 0, 0)` local-light camera offset with `EyePos - UnionPos`
/// on per-eye main-scene lighting passes so `s950_cs` (`tiled_lighting_standard`) and all shaders
/// reading `qword_148FCAEC0[slot] + 0xDC` evaluate local light shadow maps at exact `P_world - LightPos`.
unsafe extern "system" fn hk_set_local_light_cam_offset(offset_ptr: usize) -> usize {
    let orig_addr = ORIG_SET_LOCAL_LIGHT_CAM_OFFSET.load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(orig_addr) };
    if DP_ACTIVE.load(Ordering::Acquire) && offset_ptr >= 0x10000 {
        if let Some(fctx) = get_dp_frame_ctx() {
            let dl = current_dl_type();
            let skip_shared =
                dl.is_some_and(|t| is_shared_once_dl_type(t) || is_shadow_map_dl_type(t));
            if !skip_shared {
                let in_v = unsafe { *(offset_ptr as *const [f32; 4]) };
                let is_zero = in_v[0] == 0.0 && in_v[1] == 0.0 && in_v[2] == 0.0;
                if is_zero {
                    #[repr(align(16))]
                    struct AlignedVec4([f32; 4]);
                    let eye = fctx.eye & 1;
                    let [x, y, z] = std::array::from_fn(|i| {
                        fctx.rec.cam_eye[eye][3][i] - fctx.rec.union_cam[3][i]
                    });
                    let delta = AlignedVec4([x, y, z, 0.0]);
                    return unsafe { orig(delta.0.as_ptr() as usize) };
                }
            }
        }
    }
    unsafe { orig(offset_ptr) }
}

/// Bug #4 fix (indoor TV / emissive brightness mismatch between Left & Right eyes):
/// `dl18` (`DL_REFLECTION_MAP`, `sub_14107CBC0`) runs immediately before `dl66`/`dl67a` (GBuffer)
/// and ends (`0x14107D002..0x14107D02B`) by dispatching `sub_1435CC350(1, 0)` (`mode=1`,
/// `tech+1`, using `qword_14876CD50[1 - parity]`) to populate `qword_148980240/248` (`384×16 B`
/// per-light radiance/adapted buffer) read by `dl67a` (`0x140FD2E59`, incl. indoor TV screen),
/// `dl73`, and the top of `dl01` (`0x1415B4FC1`). Later in `dl01` (`0x1415B5790`, `0x1415B5E11`),
/// `sub_1435CC350(0, 0/1)` overwrites `qword_148980240/248` with `mode=0` (`tech+0`).
/// Because `dl18` is skipped on Pass 1 (`is_shared_once_dl_type(18)` avoids re-rendering the
/// 6-face cubemap), Pass 1's `dl67a` was reading Pass 0 `dl01`'s stale `mode=0` buffer instead of
/// `dl18`'s `mode=1` buffer! Replaying ONLY `dl18`'s 4-call compute epilogue (`6` threadgroups)
/// at the start of Pass 1 `dl67a` (`0x00FD_2E28`, right after `BeginDrawList` and before `dl67a`
/// transitions `qword_148980240[0]` to SRV at `0x00FD_2E59`) restores 100% Native Mono parity
/// between eyes without re-rendering the reflection cubemap or disabling any pass.
const RVA_CALL_DL67A_CAPTURE_CTX: usize = 0x00FD_2E11;
const BYTES_CALL_DL67A_CAPTURE_CTX: [u8; 5] = [0xE8, 0xDA, 0xA2, 0x4C, 0x01];
const RVA_CALL_DL67A_PRE_LIGHTS: usize = 0x00FD_2E28;
const BYTES_CALL_DL67A_PRE_LIGHTS: [u8; 5] = [0xE8, 0xB3, 0x1F, 0x0F, 0xFF];
const RVA_FN_SET_LIGHT_EXPOSURE_CB: usize = 0x050C_C340;
const RVA_FN_BEGIN_LIGHT_COMPUTE: usize = 0x052D_22E0;
const RVA_FN_COMPUTE_WORLD_LIGHTS: usize = 0x035C_C350;
const RVA_FN_END_LIGHT_COMPUTE: usize = 0x04FA_7AB0;

static ORIG_DL67A_CAPTURE_CTX: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL67A_PRE_LIGHTS: AtomicUsize = AtomicUsize::new(0);
static DP_DL18_PASS1_LIGHT_RUNS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TLS_DL67A_CTX: Cell<usize> = const { Cell::new(0) };
}

unsafe extern "system" fn hk_dl67a_capture_ctx(a1: u8, ctx: usize, tag: u32) -> usize {
    TLS_DL67A_CTX.with(|c| c.set(ctx));
    let orig: unsafe extern "system" fn(u8, usize, u32) -> usize =
        unsafe { core::mem::transmute(ORIG_DL67A_CAPTURE_CTX.load(Ordering::Acquire)) };
    unsafe { orig(a1, ctx, tag) }
}

unsafe extern "system" fn hk_dl67a_pre_lights(flag: u8) -> u32 {
    let ctx = TLS_DL67A_CTX.with(|c| c.replace(0));
    if DP_ACTIVE.load(Ordering::Acquire)
        && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1
        && ctx > 0x10000
    {
        let base = afw_state::game_base();
        if base > 0x10000 {
            let set_exp: unsafe extern "system" fn(f32) =
                unsafe { core::mem::transmute(base + RVA_FN_SET_LIGHT_EXPOSURE_CB) };
            let begin_cs: unsafe extern "system" fn(usize, u32) =
                unsafe { core::mem::transmute(base + RVA_FN_BEGIN_LIGHT_COMPUTE) };
            let run_lights: unsafe extern "system" fn(u32, u32) =
                unsafe { core::mem::transmute(base + RVA_FN_COMPUTE_WORLD_LIGHTS) };
            let end_cs: unsafe extern "system" fn(usize) =
                unsafe { core::mem::transmute(base + RVA_FN_END_LIGHT_COMPUTE) };
            unsafe {
                set_exp(1.0f32);
                begin_cs(ctx, 4);
                run_lights(1, 0);
                end_cs(ctx);
            }
        }
    }
    let orig: unsafe extern "system" fn(u8) -> u32 =
        unsafe { core::mem::transmute(ORIG_DL67A_PRE_LIGHTS.load(Ordering::Acquire)) };
    unsafe { orig(flag) }
}

unsafe extern "system" fn hk_dl62_lockbuf_a(a1: usize, a2: usize) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        DP_RACE_SKIPS.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_DL62_LOCKBUF_A.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2) }
}

unsafe extern "system" fn hk_dl62_lockbuf_b(a1: usize, a2: usize) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        DP_RACE_SKIPS.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_DL62_LOCKBUF_B.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2) }
}

unsafe extern "system" fn hk_dl36a_lockbuf(a1: usize, a2: usize) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 1 {
        DP_RACE_SKIPS.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_DL36A_LOCKBUF.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2) }
}

unsafe extern "system" fn hk_dl64_def_del_inc(a1: usize, a2: usize) -> usize {
    if DP_ACTIVE.load(Ordering::Acquire) && DP_ACTIVE_PASS.load(Ordering::Acquire) == 0 {
        return 0;
    }
    let orig: unsafe extern "system" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(ORIG_DL64_DEF_DEL_INC.load(Ordering::Acquire)) };
    unsafe { orig(a1, a2) }
}

/// Call site inside `sub_145383100` (`0x0538_3196`: `call sub_1423F45E0`) that reads the Update-Thread
/// Union screen-space portal scissor bounds (`xmmword_147532D20`, FP32 NDC `[minX, minY, maxX, maxY]`)
/// before setting the GPU hardware scissor rect (`sub_1455AF550`) for every portal/interior entity
/// (`entity_flags & 8`) across 20+ render phases (`dl67, dl69, dl70, dl71, dl74, dl75, dl76, dl77, ...`).
/// In Dual-Pass Stereo, eye parallax (+3.2 cm / -3.2 cm) and asymmetric frustum shear shift close
/// doorways/windows 16–350 px horizontally relative to the Union screen-space rect, causing the GPU
/// hardware scissor to clip entire doors (e.g. daytime Starlet Motel door in Right Eye!) and interior
/// rooms! Returning Rockstar's own full-screen NDC sentinel `[-1, -1, +1, +1]` (`xmmword_14615A9D0`,
/// identical to `sub_1423F4580` when `dword_1475311E0 == -1`) disables Union scissor clipping while
/// hardware Z-prepass (`dl65`) cleanly occludes all non-visible interior pixels in each eye!
const RVA_CALL_PORTAL_SCISSOR_BOUNDS: usize = 0x0538_3196;
const BYTES_CALL_PORTAL_SCISSOR_BOUNDS: [u8; 5] = [0xE8, 0x45, 0x14, 0x07, 0xFD];
static ORIG_PORTAL_SCISSOR_BOUNDS: AtomicUsize = AtomicUsize::new(0);
static DP_PORTAL_SCISSOR_WIDENS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

unsafe extern "system" fn hk_portal_scissor_bounds(out_ndc: *mut [f32; 4]) {
    if DP_ACTIVE.load(Ordering::Acquire) && !out_ndc.is_null() {
        let e = (DP_ACTIVE_EYE.load(Ordering::Acquire) & 1) as usize;
        unsafe {
            out_ndc.write([-1.0, -1.0, 1.0, 1.0]);
        }
        return;
    }
    let orig: unsafe extern "system" fn(*mut [f32; 4]) =
        unsafe { core::mem::transmute(ORIG_PORTAL_SCISSOR_BOUNDS.load(Ordering::Acquire)) };
    unsafe { orig(out_ndc) };
}

/// Call sites inside `sub_14093CD30` (`dl78` / `dl37` `DL_BUILD_BVH` wrapper):
/// - `0x0093_CD95`: `call sub_140369A50(v560, 0x29)` — captures `v560 = *(*guest_TLS + 0x12A8)`
///   cleanly without touching `gs:[0x58]` in host code!
/// - `0x0093_CD9C`: `call sub_1416EF290(a1)` — right after `dl78` (`a1 != 0`) finishes (while
///   its command list `v560` is still open before `jmp sub_145004160`), shifts the 20-byte
///   portal plane `LockBuffer` (`qword_148406428`, `%390`) from `union_cam[3]` to `EyePos[0]`
///   and populates Eye 1's twin `LockBuffer` at `EyePos[1]` (Bug #2 fix!).
const RVA_CALL_DL78_PREP_CTX: usize = 0x0093_CD95;
const BYTES_CALL_DL78_PREP_CTX: [u8; 5] = [0xE8, 0xB6, 0xCC, 0xA2, 0xFF];
const RVA_CALL_DL78_BUILD_BVH: usize = 0x0093_CD9C;
const BYTES_CALL_DL78_BUILD_BVH: [u8; 5] = [0xE8, 0xEF, 0x24, 0xDB, 0x00];

static ORIG_DL78_PREP_CTX: AtomicUsize = AtomicUsize::new(0);
static ORIG_DL78_BUILD_BVH: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static TLS_DL78_CTX: Cell<usize> = const { Cell::new(0) };
}

unsafe extern "system" fn hk_dl78_prep_ctx(v560: usize, tag: u32) -> usize {
    TLS_DL78_CTX.with(|c| c.set(v560));
    let orig_addr = ORIG_DL78_PREP_CTX.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    let orig: unsafe extern "system" fn(usize, u32) -> usize =
        unsafe { core::mem::transmute(orig_addr) };
    unsafe { orig(v560, tag) }
}

unsafe extern "system" fn hk_dl78_build_bvh(a1: u8) -> usize {
    let orig_addr = ORIG_DL78_BUILD_BVH.load(Ordering::Acquire);
    let ret = if orig_addr != 0 {
        let orig: unsafe extern "system" fn(u8) -> usize =
            unsafe { core::mem::transmute(orig_addr) };
        unsafe { orig(a1) }
    } else {
        0
    };
    let v560 = TLS_DL78_CTX.with(|c| c.replace(0));
    if a1 != 0 && DP_ACTIVE.load(Ordering::Acquire) {
        if let Some(fctx) = get_dp_frame_ctx() {
            let base = afw_state::game_base();
            let u = fctx.rec.union_cam[3];
            let e0 = fctx.rec.cam_eye[0][3];
            let e1 = fctx.rec.cam_eye[1][3];
            let d0 = [u[0] - e0[0], u[1] - e0[1], u[2] - e0[2]];
            let d1 = [u[0] - e1[0], u[1] - e1[1], u[2] - e1[2]];
            unsafe {
                crate::vr::dual::stereo_temporal::upload_per_eye_portal_planes(base, v560, d0, d1);
            }
        }
    }
    ret
}

/// All 4 call / tail-jmp sites to `sub_14525CB20` (global lighting & irradiance-probe CB uploader;
/// hooked via call/tail-jmp sites so VODKA's own `0x14525CB20` entry detour is preserved 100% intact!):
/// - `0x0525_BBC8` (`sub_14525BB80`, 10 render phases)
/// - `0x0020_5BC8` (`sub_140205B80`, 3 render phases)
/// - `0x0020_562B` (`sub_140204CB0`)
/// - `0x025C_F764` (`sub_1425CF650`)
const CALL_UPLOAD_LIGHTING_PROBE_CB_SITES: [(usize, [u8; 5]); 4] = [
    (0x0525_BBC8, [0xE9, 0x53, 0x0F, 0x00, 0x00]),
    (0x0020_5BC8, [0xE9, 0x53, 0x6F, 0x05, 0x05]),
    (0x0020_562B, [0xE8, 0xF0, 0x74, 0x05, 0x05]),
    (0x025C_F764, [0xE8, 0xB7, 0xD3, 0xC8, 0x02]),
];
static ORIG_UPLOAD_LIGHTING_PROBE_CB: AtomicUsize = AtomicUsize::new(0);

/// Intercepts RAGE 9's global lighting & irradiance-probe CB uploader (`sub_14525CB20`, called by
/// `sub_14525BB80` / `sub_140205B80` / `sub_1425CF650` across 15+ render phases with private
/// Update-Thread Union `grcViewport*` copies stored inside draw lists at `dl + 1984` / `dl + 2000`).
/// Without this hook, `sub_14525EA70` subtracts `UnionPos` instead of `EyePos` from every
/// world-space irradiance probe cascade origin, shifting Left Eye `+3.2 cm` out of walls/doors
/// and Right Eye `-3.2 cm` behind surfaces into dark interiors!
unsafe extern "system" fn hk_upload_lighting_probe_cb(vp: usize) -> usize {
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(ORIG_UPLOAD_LIGHTING_PROBE_CB.load(Ordering::Acquire)) };
    if DP_ACTIVE.load(Ordering::Acquire) && vp >= 0x10000 {
        let keep_union = current_dl_type()
            .is_some_and(|t| is_shared_once_dl_type(t) || is_shadow_map_dl_type(t));
        if !keep_union {
            let base = afw_state::game_base();
            if let (Some(fctx), true) = (get_dp_frame_ctx(), base != 0) {
                let e = fctx.eye & 1;
                let dst_ptr =
                    TLS_DEFERRED_VP.with(|cell| unsafe { (*cell.get()).0.as_mut_ptr() as usize });
                if vp != dst_ptr
                    && unsafe { convert_union_viewport_to_eye(dst_ptr, vp, &fctx, e, base) }
                {
                    return unsafe { orig(dst_ptr) };
                }
            }
        }
    }
    unsafe { orig(vp) }
}

const RVA_CALL_DL79_HAIR_VP0: usize = 0x0119_1DE2;
const BYTES_CALL_DL79_HAIR_VP0: [u8; 5] = [0xE8, 0xF9, 0x20, 0xE7, 0x03];
static ORIG_DL79_HAIR_VP0: AtomicUsize = AtomicUsize::new(0);

const RVA_CALL_DL79_HAIR_VP1: usize = 0x0119_1E15;
const BYTES_CALL_DL79_HAIR_VP1: [u8; 5] = [0xE8, 0xC6, 0x20, 0xE7, 0x03];
static ORIG_DL79_HAIR_VP1: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static TLS_FORCE_UNION_SECTOR_VP: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// `dl79` (`sub_141191BF0`) calls `grcViewport::SetCurrent` (`0x145003EE0`) right before
/// `StrandHair` draw (`0x1409F6E70` -> `sub_143296780`). Those strand shaders transform
/// `UnionPos`-relative strand vertices directly by `cb#2 rel_view` (`+0x280`) while ignoring
/// `cb#48 sector_pos` (`+0xC0`). Under `per-eye world sectors` (`sector_pos = EyePos`,
/// `rel_view[3] = 0`), forearm/body hair rendered at `UnionPos` with `±IPD/2` parallax!
/// Forcing `UnionPos` sector origin ONLY for these two `StrandHair` `SetCurrent` calls keeps
/// `rel_view[3] = -delta * R` / `rel_inv[3] = +delta`, locking hair 0.000 mm onto skin!
#[inline]
unsafe fn call_dl79_hair_vp_union_sector(orig_addr: usize, vp: usize) -> usize {
    let orig: unsafe extern "system" fn(usize) -> usize =
        unsafe { core::mem::transmute(orig_addr) };
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            TLS_FORCE_UNION_SECTOR_VP.with(|c| c.set(false));
        }
    }
    TLS_FORCE_UNION_SECTOR_VP.with(|c| c.set(true));
    let _g = Guard;
    unsafe { orig(vp) }
}

unsafe extern "system" fn hk_dl79_hair_vp0(vp: usize) -> usize {
    unsafe { call_dl79_hair_vp_union_sector(ORIG_DL79_HAIR_VP0.load(Ordering::Acquire), vp) }
}

unsafe extern "system" fn hk_dl79_hair_vp1(vp: usize) -> usize {
    unsafe { call_dl79_hair_vp_union_sector(ORIG_DL79_HAIR_VP1.load(Ordering::Acquire), vp) }
}

pub unsafe fn install(base: usize) -> Result<(), String> {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    unsafe {
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_EXECUTE_DRAW_LISTS,
            &BYTES_CALL_EXECUTE_DRAW_LISTS,
            hk_execute_draw_lists as *const () as usize,
            &ORIG_EXECUTE_DRAW_LISTS,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SUBRENDER_EXEC_ONE,
            ENTRY_SUBRENDER_EXEC_ONE,
            hk_subrender_exec_one as *const () as usize,
            &ORIG_SUBRENDER_EXEC_ONE,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_FREE_DL_SERIAL,
            &BYTES_CALL_FREE_DL_SERIAL,
            hk_free_draw_list as *const () as usize,
            &ORIG_FREE_DRAW_LIST,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_FREE_DL_PARALLEL,
            &BYTES_CALL_FREE_DL_PARALLEL,
            hk_free_draw_list as *const () as usize,
            &ORIG_FREE_DRAW_LIST,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_UPLOAD_GLOBAL_MATRICES_CORE,
            ENTRY_UPLOAD_GLOBAL_MATRICES_CORE,
            hk_upload_global_matrices as *const () as usize,
            &ORIG_UPLOAD_GLOBAL_MATRICES,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_COMPUTE_UPLOAD_GLOBAL_MATRICES_CORE,
            ENTRY_UPLOAD_GLOBAL_MATRICES_CORE,
            hk_compute_upload_global_matrices as *const () as usize,
            &ORIG_COMPUTE_UPLOAD_GLOBAL_MATRICES,
        )?;
        let hair_sim_fns: [usize; 8] = [
            hk_hair_sim_0 as *const () as usize,
            hk_hair_sim_1 as *const () as usize,
            hk_hair_sim_2 as *const () as usize,
            hk_hair_sim_3 as *const () as usize,
            hk_hair_sim_4 as *const () as usize,
            hk_hair_sim_5 as *const () as usize,
            hk_hair_sim_6 as *const () as usize,
            hk_hair_sim_7 as *const () as usize,
        ];
        for (i, &(rva, ref bytes)) in HAIR_SIM_CALL_SITES.iter().enumerate() {
            crate::vr::dual::detour::install_call_site_hook(
                base + rva,
                bytes,
                hair_sim_fns[i],
                &ORIG_HAIR_SIM[i],
            )?;
        }
        crate::vr::dual::detour::install_near_inline_detour(
            base + RVA_SET_CURRENT_VIEWPORT,
            ENTRY_SET_CURRENT_VIEWPORT,
            hk_set_current_viewport as *const () as usize,
            &ORIG_SET_CURRENT_VIEWPORT,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_COMPUTE_DEFERRED_PROJ,
            ENTRY_COMPUTE_DEFERRED_PROJ,
            hk_compute_deferred_proj as *const () as usize,
            &ORIG_COMPUTE_DEFERRED_PROJ,
        )?;
        crate::vr::dual::detour::install_near_inline_detour(
            base + RVA_RTDIR_UPLOAD_CB,
            ENTRY_RTDIR_UPLOAD_CB,
            hk_rtdir_upload_cb as *const () as usize,
            &ORIG_RTDIR_UPLOAD_CB,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CASCADE_SHADOW_UPLOAD_CB,
            ENTRY_CASCADE_SHADOW_UPLOAD_CB,
            hk_cascade_shadow_upload_cb as *const () as usize,
            &ORIG_CASCADE_SHADOW_UPLOAD_CB,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_CSM_FRUSTUM_CULL,
            &BYTES_CALL_CSM_FRUSTUM_CULL,
            hk_csm_frustum_cull as *const () as usize,
            &ORIG_CSM_FRUSTUM_CULL,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_DISPATCH_INSTANCE_CULLING,
            ENTRY_DISPATCH_INSTANCE_CULLING,
            hk_dispatch_instance_culling as *const () as usize,
            &ORIG_DISPATCH_INSTANCE_CULLING,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL83_ADD_BATCH,
            &BYTES_CALL_DL83_ADD_BATCH,
            hk_dl83_add_batch as *const () as usize,
            &ORIG_DL83_ADD_BATCH,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_BUILD_GPU_CULL_CB,
            ENTRY_BUILD_GPU_CULL_CB,
            hk_build_gpu_cull_cb as *const () as usize,
            &ORIG_BUILD_GPU_CULL_CB,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_MESHLET_CULL_UPLOAD_CB,
            &BYTES_CALL_MESHLET_CULL_UPLOAD_CB,
            hk_meshlet_cull_upload_cb as *const () as usize,
            &ORIG_MESHLET_CULL_UPLOAD_CB,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_MESHLET_CULL_GET_HIZ,
            &BYTES_CALL_MESHLET_CULL_GET_HIZ,
            hk_meshlet_cull_get_hiz as *const () as usize,
            &ORIG_MESHLET_CULL_GET_HIZ,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL83_CLEAR_GET_HIZ,
            &BYTES_CALL_DL83_CLEAR_GET_HIZ,
            hk_dl83_clear_get_hiz as *const () as usize,
            &ORIG_DL83_CLEAR_GET_HIZ,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_LIGHT_SOFTOCC_TEST,
            ENTRY_LIGHT_SOFTOCC_TEST,
            hk_light_softocc_test as *const () as usize,
            &ORIG_LIGHT_SOFTOCC_TEST,
        )?;
        crate::vr::dual::detour::install_near_inline_detour(
            base + RVA_SOFTOCC_KICK_RASTER,
            ENTRY_SOFTOCC_KICK_RASTER,
            hk_softocc_kick_raster as *const () as usize,
            &ORIG_SOFTOCC_KICK_RASTER,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SOFTOCC_RASTER_PRIM,
            ENTRY_SOFTOCC_RASTER_PRIM,
            hk_softocc_raster_prim as *const () as usize,
            &ORIG_SOFTOCC_RASTER_PRIM,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SCAN_PACK_ENTITIES_1,
            ENTRY_SCAN_PACK_ENTITIES,
            hk_scan_pack_entities_1 as *const () as usize,
            &ORIG_SCAN_PACK_ENTITIES_1,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SCAN_PACK_ENTITIES_2,
            ENTRY_SCAN_PACK_ENTITIES,
            hk_scan_pack_entities_2 as *const () as usize,
            &ORIG_SCAN_PACK_ENTITIES_2,
        )?;
        crate::vr::dual::detour::install_near_inline_detour(
            base + RVA_POSTFX_MAIN,
            ENTRY_POSTFX_MAIN,
            hk_postfx_main as *const () as usize,
            &ORIG_POSTFX_MAIN,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_EXP_READBACK,
            ENTRY_EXP_READBACK,
            hk_exp_readback as *const () as usize,
            &ORIG_EXP_READBACK,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_EXP_COMPUTE,
            ENTRY_EXP_COMPUTE,
            hk_exp_compute as *const () as usize,
            &ORIG_EXP_COMPUTE,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_EXP_READBACK_COPY,
            ENTRY_EXP_READBACK_COPY,
            hk_exp_readback_copy as *const () as usize,
            &ORIG_EXP_READBACK_COPY,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CALC_ADAPTED_LUM,
            ENTRY_CALC_ADAPTED_LUM,
            hk_calc_adapted_lum as *const () as usize,
            &ORIG_CALC_ADAPTED_LUM,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL79_HAIR_VP0,
            &BYTES_CALL_DL79_HAIR_VP0,
            hk_dl79_hair_vp0 as *const () as usize,
            &ORIG_DL79_HAIR_VP0,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL79_HAIR_VP1,
            &BYTES_CALL_DL79_HAIR_VP1,
            hk_dl79_hair_vp1 as *const () as usize,
            &ORIG_DL79_HAIR_VP1,
        )?;
        vlog!(
            "[stereo] hooked dl79 StrandHair SetCurrent (0x0119_1DE2/1E15) -> UnionPos sector origin (fixes ±IPD/2 floating arm/body hair!)"
        );
        crate::vr::dual::detour::install_near_inline_detour(
            base + RVA_PORTAL_LIGHT_CULL_UPDATE,
            ENTRY_PORTAL_LIGHT_CULL_UPDATE,
            hk_portal_light_cull_update as *const () as usize,
            &ORIG_PORTAL_LIGHT_CULL_UPDATE,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_DEFERRED_TILED_LIGHTS,
            ENTRY_DEFERRED_TILED_LIGHTS,
            hk_deferred_tiled_lights as *const () as usize,
            &ORIG_DEFERRED_TILED_LIGHTS,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_TILED_LIGHTING_DRAW_BKT,
            ENTRY_TILED_LIGHTING_DRAW_BKT,
            hk_tiled_lighting_draw_bkt as *const () as usize,
            &ORIG_TILED_LIGHTING_DRAW_BKT,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SET_WORLD_MTX_SECTOR,
            ENTRY_SET_WORLD_MTX_SECTOR,
            hk_set_world_mtx_sector as *const () as usize,
            &ORIG_SET_WORLD_MTX_SECTOR,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_SET_WORLD_MTX,
            ENTRY_SET_WORLD_MTX,
            hk_set_world_mtx as *const () as usize,
            &ORIG_SET_WORLD_MTX,
        )?;
        for &(rva, ref bytes) in &CALL_SET_LOCAL_LIGHT_CAM_OFFSET_SITES {
            crate::vr::dual::detour::install_call_site_hook(
                base + rva,
                bytes,
                hk_set_local_light_cam_offset as *const () as usize,
                &ORIG_SET_LOCAL_LIGHT_CAM_OFFSET,
            )?;
        }
        light_mix::install(base)?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL62_LOCKBUF_A,
            &BYTES_CALL_DL62_LOCKBUF_A,
            hk_dl62_lockbuf_a as *const () as usize,
            &ORIG_DL62_LOCKBUF_A,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL67A_CAPTURE_CTX,
            &BYTES_CALL_DL67A_CAPTURE_CTX,
            hk_dl67a_capture_ctx as *const () as usize,
            &ORIG_DL67A_CAPTURE_CTX,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL67A_PRE_LIGHTS,
            &BYTES_CALL_DL67A_PRE_LIGHTS,
            hk_dl67a_pre_lights as *const () as usize,
            &ORIG_DL67A_PRE_LIGHTS,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL62_LOCKBUF_B,
            &BYTES_CALL_DL62_LOCKBUF_B,
            hk_dl62_lockbuf_b as *const () as usize,
            &ORIG_DL62_LOCKBUF_B,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL36A_LOCKBUF,
            &BYTES_CALL_DL36A_LOCKBUF,
            hk_dl36a_lockbuf as *const () as usize,
            &ORIG_DL36A_LOCKBUF,
        )?;
        crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_DL64_DEF_DEL_INC,
            &BYTES_CALL_DL64_DEF_DEL_INC,
            hk_dl64_def_del_inc as *const () as usize,
            &ORIG_DL64_DEF_DEL_INC,
        )?;
        for &(rva, ref bytes) in &CALL_UPLOAD_LIGHTING_PROBE_CB_SITES {
            crate::vr::dual::detour::install_call_site_hook(
                base + rva,
                bytes,
                hk_upload_lighting_probe_cb as *const () as usize,
                &ORIG_UPLOAD_LIGHTING_PROBE_CB,
            )?;
        }
        match crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_PORTAL_SCISSOR_BOUNDS,
            &BYTES_CALL_PORTAL_SCISSOR_BOUNDS,
            hk_portal_scissor_bounds as *const () as usize,
            &ORIG_PORTAL_SCISSOR_BOUNDS,
        ) {
            Ok(()) => vlog!(
                "[stereo] hooked PortalScissorBounds (0x0538_3196 -> sub_1423F45E0) -> full NDC in Dual-Pass"
            ),
            Err(e) => vlog!("[stereo] WARN PortalScissorBounds hook skipped: {e}"),
        }
        match (
            crate::vr::dual::detour::install_call_site_hook(
                base + RVA_CALL_DL78_PREP_CTX,
                &BYTES_CALL_DL78_PREP_CTX,
                hk_dl78_prep_ctx as *const () as usize,
                &ORIG_DL78_PREP_CTX,
            ),
            crate::vr::dual::detour::install_call_site_hook(
                base + RVA_CALL_DL78_BUILD_BVH,
                &BYTES_CALL_DL78_BUILD_BVH,
                hk_dl78_build_bvh as *const () as usize,
                &ORIG_DL78_BUILD_BVH,
            ),
        ) {
            (Ok(()), Ok(())) => vlog!(
                "[stereo] hooked dl78 portal-plane LockBuffer stereo shift (0x0093_CD95/CD9C -> qword_148406428)"
            ),
            (e1, e2) => vlog!(
                "[stereo] WARN dl78 portal-plane hooks skipped: {:?} / {:?}",
                e1,
                e2
            ),
        }
        if shared_world_probes_enabled() {
            let sites: Vec<(usize, [u8; 5])> = WORLD_PROBE_UPDATE_CALL_SITES
                .iter()
                .map(|&(rva, bytes)| (base + rva, bytes))
                .collect();
            let r_skip = crate::vr::dual::detour::install_conditional_skip_call_sites(
                &sites,
                &DP_SKIP_WORLD_PROBES_PASS1,
            );
            let r_89e60 = crate::vr::dual::detour::install_call_site_hook(
                base + RVA_CALL_WORLD_PROBE_89E60,
                &BYTES_CALL_WORLD_PROBE_89E60,
                hk_world_probe_89e60 as *const () as usize,
                &ORIG_WORLD_PROBE_89E60,
            );
            let r_88a = crate::vr::dual::detour::install_call_site_hook(
                base + RVA_CALL_PROBE_CLEAR_88FB0_A,
                &BYTES_CALL_PROBE_CLEAR_88FB0_A,
                hk_world_probe_clear_88fb0 as *const () as usize,
                &ORIG_PROBE_CLEAR_88FB0,
            );
            let r_88b = crate::vr::dual::detour::install_call_site_hook(
                base + RVA_CALL_PROBE_CLEAR_88FB0_B,
                &BYTES_CALL_PROBE_CLEAR_88FB0_B,
                hk_world_probe_clear_88fb0 as *const () as usize,
                &ORIG_PROBE_CLEAR_88FB0,
            );
            match (r_skip, r_89e60, r_88a, r_88b) {
                (Ok(n), Ok(()), Ok(()), Ok(())) => vlog!(
                    "[stereo] hooked {n}/{} Group-C World-Space Radiance Probe skip sites + 89E60(CB bind) + 2x 88FB0(scratch clear)",
                    WORLD_PROBE_UPDATE_CALL_SITES.len()
                ),
                (e1, e2, e3, e4) => vlog!(
                    "[stereo] WARN World-Space Radiance Probe hooks partial/failed: {e1:?} / {e2:?} / {e3:?} / {e4:?}"
                ),
            }
        }
        match crate::vr::dual::detour::install_call_site_hook(
            base + RVA_CALL_PRESENTX_DISPATCH,
            &BYTES_CALL_PRESENTX_DISPATCH,
            hk_presentx_dispatch as *const () as usize,
            &ORIG_PRESENTX_DISPATCH,
        ) {
            Ok(()) => vlog!(
                "[stereo] hooked PresentX dispatch (0x00CD_7552 -> sub_1401F6330) for 1:1 phase-locked Present token arming"
            ),
            Err(e) => vlog!("[stereo] WARN PresentX dispatch hook skipped: {e}"),
        }
    }
    vlog!("[dual_pass] renderer hooks installed, symmetric");
    Ok(())
}

#[cfg(test)]
static TEST_RENDER_STATE: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    static OBS: Mutex<Vec<(u32, u32, u64, Vec<u32>)>> = Mutex::new(Vec::new());
    static FREE: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" fn release(_: usize, _: usize) -> usize {
        FREE.fetch_add(1, Ordering::Relaxed);
        0
    }
    unsafe extern "system" fn consume(mgr: usize, _: usize) {
        let Some((eye, token, rec)) = dual_pass_present_phase() else {
            return;
        };
        let mut types = vec![];
        unsafe {
            let w = *((mgr + 0x450) as *const u32);
            let r = (mgr + 0x454) as *mut u32;
            while *r != w {
                *r = (*r + 1) & 127;
                let dl = *((mgr + 0x50 + 8 * (*r as usize)) as *const usize);
                if dl == 0 {
                    break;
                }
                types.push(*((dl + 28) as *const u32));
                hk_free_draw_list(mgr, dl);
            }
            *((mgr + 0x458) as *mut u32) = 0;
        }
        OBS.lock()
            .unwrap()
            .push((eye, rec.game_frame_idx, rec.pair, types));
        signal_dual_pass_present_done(token, true);
    }
    #[test]
    fn replay_same_update_shared_once_deferred_free() {
        let _lock = TEST_RENDER_STATE.lock().unwrap();
        // Synthetic empty renderer globals, no title code or GPU device.
        let mut mem = vec![0u64; 0xc000000 / 8];
        let base = mem.as_mut_ptr() as usize;
        let mut ring = [0u64; 180];
        let mgr = ring.as_mut_ptr() as usize;
        let mut lists = [[0u64; 8]; 4];
        for (i, ty) in [90u32, 43, 15, 30].into_iter().enumerate() {
            let ptr = lists[i].as_mut_ptr() as usize;
            lists[i][0] = 42;
            unsafe {
                *((ptr + 28) as *mut u32) = ty;
            }
            ring[10 + i + 1] = ptr as u64;
        }
        unsafe {
            *((mgr + 0x450) as *mut u32) = 5;
            *((mgr + 0x458) as *mut u32) = 5;
        }
        let f = super::super::math::Fovf {
            angle_left: -1.,
            angle_right: 1.,
            angle_down: -1.,
            angle_up: 1.,
        };
        let mut m = [[0.; 4]; 4];
        m[3] = [16., 18., 0., 1.];
        let cam = super::super::eyes(m, 0.032);
        let rec = AfwFrameRecord {
            game_frame_idx: 51,
            pair: 99,
            tag: 14,
            prev_tag: None,
            space: 0,
            cam_eye: cam,
            prev_cam_eye: cam,
            union_cam: m,
            prev_union_cam: m,
            sym_fov: [f; 2],
            prev_sym_fov: [f; 2],
        };
        ORIG_FREE_DRAW_LIST.store(release as *const () as usize, Ordering::Release);
        unsafe {
            run_dual_pass_frame(consume, mgr, 0, base, rec);
        }
        ORIG_FREE_DRAW_LIST.store(0, Ordering::Release);
        assert_eq!(
            *OBS.lock().unwrap(),
            vec![(0, 51, 99, vec![90, 43, 15, 30]), (1, 51, 99, vec![15, 30])]
        );
        assert_eq!(FREE.load(Ordering::Acquire), 4);
        assert!(lists.iter().all(|l| l[0] == 42));
        assert_eq!(unsafe { *((mgr + 0x454) as *const u32) }, 5);
        assert!(dual_pass_present_phase().is_none());
        assert!(!DP_ACTIVE.load(Ordering::Acquire));
        let next = DP_SYNC.0.lock().unwrap().token + 1;
        signal_dual_pass_present_done(next, false);
        assert!(!wait_present_phase(next, None, Duration::ZERO));
    }
}

#[test]
fn viewports_use_world_sector_and_no_interocular_velocity() {
    let _lock = TEST_RENDER_STATE.lock().unwrap();
    use super::{camera, eyes, math, vrik};
    let position = math::Vec3 {
        x: -1600.25,
        y: 3104.125,
        z: 12.,
    };
    let packed = vrik::encode_rage_sector_pos(position);
    let center = camera([
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        unsafe { std::mem::transmute(packed) },
    ]);
    assert_eq!(center[3], [-1600.25, 3104.125, 12., 1.]);
    let cam = eyes(center, 0.032);
    let f = math::Fovf {
        angle_left: -1.,
        angle_right: 1.,
        angle_down: -1.,
        angle_up: 1.,
    };
    let rec = AfwFrameRecord {
        game_frame_idx: 22,
        pair: 42,
        tag: 9,
        prev_tag: Some(8),
        space: 0,
        cam_eye: cam,
        prev_cam_eye: cam,
        union_cam: center,
        prev_union_cam: center,
        sym_fov: [f; 2],
        prev_sym_fov: [f; 2],
    };
    let mut src = AlignedViewport([0; GRC_VIEWPORT_SIZE]);
    let ptr = src.0.as_mut_ptr() as usize;
    let id = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    let mut proj = id;
    proj[2][3] = -1.;
    unsafe {
        *((ptr + 0x400) as *mut [u8; 16]) = packed;
        for offset in [0x40, 0x140, 0x280, 0x300, 0x380] {
            *((ptr + offset) as *mut super::Matrix) = id;
        }
        for offset in [0xc0, 0x1c0] {
            *((ptr + offset) as *mut super::Matrix) = center;
        }
        for offset in [0x2c0, 0x3c0] {
            *((ptr + offset) as *mut super::Matrix) = proj;
        }
        let ctx = build_stereo_frame_ctx(rec, Some(&src.0));
        assert!(ctx.has_union_snap);
        let mut dst = AlignedViewport([0; GRC_VIEWPORT_SIZE]);
        let out = dst.0.as_mut_ptr() as usize;
        for i in [0usize, 1, 0] {
            apply_eye_to_frame_viewport(out, &src.0, &ctx, i, 0);
            let world = *((out + 0xf0) as *const [f32; 4]);
            let sector = vrik::decode_rage_sector_pos(*((out + 0x400) as *const [u8; 16]));
            assert_eq!(world, cam[i][3]);
            let mut expected = id;
            assert_eq!(
                [sector.x, sector.y, sector.z],
                [position.x, position.y, position.z]
            );
            expected[3][0] = position.x - world[0];
            // A static eye has equal current and previous relative transforms with a shared sector.
            assert_eq!(*((out + 0x280) as *const super::Matrix), expected);
            assert_eq!(*((out + 0x380) as *const super::Matrix), expected);
            assert_eq!(*((out + 0x2c0) as *const super::Matrix), proj);
        }
    }
}

#[test]
fn shared_probe_rays_reach_the_same_surface_for_both_eyes() {
    let center = [10., -4., 3., 1.];
    for eye in [[9.97, -4.01, 3.012, 1.], [10.03, -3.99, 2.988, 1.], center] {
        let d = shared_probe_offset(eye, center);
        for i in 0..3 {
            let surface = [8., 0., 1.][i];
            assert!(((surface - eye[i]) + d[i] - (surface - center[i])).abs() < 1e-5);
        }
    }
    for bad in [[f32::NAN; 4], [0.; 4]] {
        assert_eq!(shared_probe_offset(bad, center), [0.; 3]);
    }
}
