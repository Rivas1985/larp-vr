// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
//! Per-Eye Temporal History Isolation for GTA VI (`game_scarlett_master.exe` 1.0.2.1) Native Stereo.
//!
//! ## Root Cause Fixed
//! RAGE 9's temporal RT & lighting denoisers (`rtdirectionalshadows`, `indirect_diffuse_lighting`,
//! `indirect_light_probes`, `sr_denoising`, `Sys148D41`, `PrevDepth`) store double-buffered `[2]`
//! ping-pong history targets and GPU reservoir buffers indexed by per-frame parity globals
//! (`dword_14A210D14`, `dword_14876A128`, `dword_14876AA30`, `byte_14876E13C`, `dword_148D42238`).
//!
//! In Same-Frame Dual-Pass Stereo (Pass 0 = Left Eye, Pass 1 = Right Eye on the SAME game frame):
//! - Pass 0 writes Eye 0 history into `buf[curr]`, then Pass 1 immediately overwrites `buf[curr]`
//!   with Eye 1!
//! - On Frame `N+1` (after parity flips), `buf[prev]` holds **Eye 1** (shifted ~348 px by asymmetric
//!   projection shear!). Pass 1 reads Eye 1 (0 px error -> clean), while Pass 0 reads Eye 1 with
//!   Eye 0's matrices/MVs -> 348 px cross-eye history bleed:
//!   - `64×32` rectangular shadow blocks on shaded asphalt (`rtdirectionalshadows` + `cascadeshadows_classify`)
//!   - Vertical frustum-edge seam (`x ≈ 384 px`) and diagonal bright/dark band on the gas station canopy
//!     (`indirect_diffuse_lighting` + `indirect_light_probes` + `sr_denoising` + `qword_14876EAF0` PrevViewport).
//!
//! ## Architecture
//! 1. Early creation-recorder detours on RAGE 9's 8 leaf resource/view allocators (installed BEFORE
//!    `System Init` via `game_scanner::try_apply_early_hmd_resolution`):
//!    - `sub_141647940` (`CreateRT`), `sub_140CC2520` (`CreateRTEx`)
//!    - `sub_141647220` (`CreateTexUAV` — backs both `sub_1416471A0` & `sub_141647200`)
//!    - `sub_1414A6630` (`CreateTexSRV1` — backs `sub_145708F40`), `sub_140F7D260` (`CreateTexSRV2` — backs `sub_141CE8B90`)
//!    - `sub_1406EBAA0` (`CreateBuf`), `sub_141D47DA0` (`CreateBufPool`), `sub_1406EB740` (`CreateBufUAV`)
//! 2. On the first Dual-Pass frame (and automatically after any resolution change / target resize),
//!    on the Render Thread between Pass 0 and Pass 1, allocates 100% native standalone (`pool = 0`,
//!    zero ESRAM aliasing) Eye-1 twin `grcRenderTarget`s, `grcBuffer`s, `UAV`s, and `SRV`s for every
//!    IDA-verified ping-pong slot across all 6 temporal subsystems.
//! 3. Between Pass 0 and Pass 1, swaps the tracked pointer slots (`Eye 0 -> Eye 1`) AND swaps
//!    `sr_denoising`'s 1840-byte saved `PrevViewport` (`qword_14876EAF0`), restoring Eye 0 via an
//!    RAII guard immediately after Pass 1 completes (< 1 us CPU overhead, 0 GPU copy cost!).

use core::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::vr::dual::game_scanner::is_committed_readable;

const GRC_VIEWPORT_SIZE: usize = 1840;

/// `sr_denoising`'s saved previous-frame `grcViewport` (`qword_14876EAF0`, 1840 bytes).
pub const RVA_SR_PREV_VIEWPORT: usize = 0x0876_EAF0;

/// `indirect_diffuse_lighting` (RTGI diffuse, `sub_143566BE0`) saved previous-frame
/// `(prev_gEyeX, prev_gEyeY, prev_gEyeZ)` (`xmmword_14876A820..0x14876A84F`, 48 bytes).
const RVA_IND_DIFF_PREV_EYE: usize = 0x0876_A820;
const IND_DIFF_PREV_EYE_SIZE: usize = 48;

/// `indirect_light_probes` (`dl82` -> `sub_143589A40` -> `sub_143573AD0`) saved previous-frame
/// `prev_cam_pos` (`xmmword_14876AA20`, 16 B) and `prev_view` + `prev_proj`
/// (`ymmword_146B4DE40..0x146B4DEBF`, 128 B). Without per-eye swap, Pass 0 and Pass 1
/// compute a fake `±6.4 cm` cross-eye `cameraDelta` and reproject with the OTHER eye's view/proj!
const RVA_IND_PROBES_PREV_CAM_POS: usize = 0x0876_AA20;
const IND_PROBES_PREV_CAM_POS_SIZE: usize = 16;
const RVA_IND_PROBES_PREV_VP: usize = 0x06B4_DE40;
const IND_PROBES_PREV_VP_SIZE: usize = 128;

/// `dl36` Volumetrics / Froxels / Clouds / Car Headlight Beams (`sub_14545BFA0`) saved
/// previous-frame `prevCamPos` (`xmmword_14849BC50`, 16 bytes), `prevView` + `prevProj`
/// (`ymmword_146ADD850..0x146ADD8CF`, 128 bytes), and 8-phase froxel jitter sequence counter
/// `dword_14849BC60` (`(seq + 1) & 7`, incremented twice/frame without Pass-1 sync!).
const RVA_VOL_PREV_CAM_POS: usize = 0x0849_BC50;
const VOL_PREV_CAM_POS_SIZE: usize = 16;
const RVA_VOL_JITTER_SEQ: usize = 0x0849_BC60;
const RVA_VOL_PREV_VP: usize = 0x06AD_D850;
const VOL_PREV_VP_SIZE: usize = 128;

/// `deferred_tiled` (`sub_1416C8260`) per-eye local-light temporal SwissTable headers
/// (`ymmword_148769DA0[2]` 32 B) + parity (`dword_148769DC0` 4 B) + prev shadow-light count
/// (`dword_148769DC4` 4 B) = 40 bytes total. Isolating this per eye stops Pass 0 & Pass 1
/// from double-flipping `dword_148769DC0` and cross-feeding Eye-0 `prev_light_index` into Eye-1
/// local-light RT shadow temporal masks!
const RVA_LOCAL_LIGHT_SWISS: usize = 0x0876_9DA0;
const LOCAL_LIGHT_SWISS_SIZE: usize = 40;
/// `dl01` (`sub_1425EDB90` -> `sub_1425EE910`) 2-byte ping-pong parity (`byte_1476B9000`, `byte_1476B9001`)
/// indexing `qword_1476B8FF0[2]` (`sub_141EBC1E0` L90/92). Swapping per eye prevents double-flipping!
const RVA_DL01_8FF0_PARITY: usize = 0x076B_9000;
const DL01_8FF0_PARITY_SIZE: usize = 2;
/// `dl15` (`sub_1411A7BD0` / `sub_1411A8290`) per-eye `prev_fov` float (`dword_147B97C00`, 4 B).
/// Do NOT swap `byte_147B97C04`/`byte_147B97C05` (`+4..+6`): those ping-pong indices for
/// `qword_147B97BE0[2]` / `qword_147B97BF0[2]` are flipped 1x/VR-frame by `sub_140428180 ->
/// sub_1404281D0` (registered under `0xfd6b9b27` at `0x141F066C4`), so swapping them froze
/// Pass 1 permanently at `(0, 1)` and caused a `~0.46-0.60 s` L-vs-R cloud lag!
const RVA_DL15_7BF0_STATE: usize = 0x07B9_7C00;
const DL15_7BF0_STATE_SIZE: usize = 4;

/// `CRtDirectionalShadows*` global pointer (`qword_148FDC570`).
const RVA_RT_DIR_SHADOWS_PTR: usize = 0x08FD_C570;

/// Per-eye 2-slot `LockBuffer` (`sub_144DB7900` / `sub_145121550`) CPU->GPU upload rings that
/// pick `slot = dword_14ABCE29C % 2` (SAME slot on Pass 0 & Pass 1!). Under `overlapped replay`,
/// Pass 1 overwrites Pass 0's in-flight Eye-0 GPU buffer unless Eye 1 uses a dedicated twin ring!
/// - `qword_148FDC530` (`RVA 0x08FD_C530`): `dl01` `deferred_tiled` local lights (`384 × 512 B`, `a5=1`).
/// - `ymmword_147B9A098` (`RVA 0x07B9_A098`): `dl11` `water_shading_surface_detail` (`128 × 152 B`, `a5=2`).
const RVA_INIT_LOCK_BUF: usize = 0x015E_6800; // sub_1415E6800
const RVA_LOCKBUF_DL01_LOCAL_LIGHTS: usize = 0x08FD_C530;
const RVA_LOCKBUF_DL11_WATER_DETAIL: usize = 0x07B9_A098;
/// `dl78` (`sub_1416EF290` L1164..1190) -> `sub_14525BD60` (`%390`) 20-byte/entry camera-relative
/// interior portal plane `LockBuffer*` (`1200 × 20 B`, `a5=1`).
/// `sub_144F57030` computes each portal center relative to `camManager::ms_RenderedFrame.m_Position`
/// (`sub_144F2B0E0()` = `union_cam[3]`), whereas RT/GI shaders (`cs_151` world radiance cache lookup,
/// etc.) test `dot(portal_normal, portal_center - probe_pos_cam_rel)` using per-eye `EyePos[eye]`!
/// Without shifting portal centers by `union_pos - eye_pos` into dedicated Eye-0 / Eye-1 `LockBuffer`s,
/// oblique portal doors/thresholds get shifted by `±3.2 cm` across the portal plane in one eye,
/// classifying exterior door surfaces as dark interior rooms (Bug #2: dark Right-Eye Starlet Motel door!).
const RVA_LOCKBUF_PORTAL_PLANES: usize = 0x0840_6428; // qword_148406428
const RVA_PORTAL_PLANES_COUNT: usize = 0x0840_6484; // DWORD1(xmmword_148406480)
const RVA_PORTAL_PLANES_SRC: usize = 0x0840_6488; // *((void**)&xmmword_148406480 + 1)
const RVA_LOCK_BUFFER: usize = 0x04DB_7900; // sub_144DB7900(lb, &lock_ctx) -> u8
const RVA_UNLOCK_BUFFER: usize = 0x04E8_ABD0; // sub_144E8ABD0(&lock_ctx)
const RVA_LOCKBUF_CUR_SLOT: usize = 0x04E6_CF90; // sub_144E6CF90(lb) -> u32
const RVA_TRANSITION_BUF: usize = 0x04DB_CE00; // sub_144DBCE00(ctx, 0, buf, &subres, 259)
const RVA_TRANSITION_TAG_LIMIT: usize = 0x0A94_3AB8; // word_14A943AB8
const LOCKBUF_STRUCT_SIZE: usize = 64;

type LockBufFn = unsafe extern "system" fn(usize, usize) -> u8;
type UnlockBufFn = unsafe extern "system" fn(usize);
type LockBufCurSlotFn = unsafe extern "system" fn(usize) -> u32;
type TransitionBufFn = unsafe extern "system" fn(usize, u8, usize, usize, u16);

#[repr(C, align(16))]
struct PortalLockCtx([u8; 64]);

static PORTAL_PLANES_EYE1_TWIN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static PORTAL_PLANES_EYE1_TRIED: AtomicBool = AtomicBool::new(false);
static PORTAL_PLANES_EYE1_POPULATED: AtomicBool = AtomicBool::new(false);

/// Ensures Eye 1's dedicated 2-slot `LockBuffer` twin for `qword_148406428` (20-byte portal planes)
/// is allocated on the Main Render Thread before Pass 0 dispatches `dl78` worker threads.
pub unsafe fn ensure_portal_planes_eye1_twin(base: usize) {
    if base == 0 {
        return;
    }
    if PORTAL_PLANES_EYE1_TWIN.load(Ordering::Acquire) >= 0x10000
        || PORTAL_PLANES_EYE1_TRIED.load(Ordering::Acquire)
    {
        return;
    }
    if !is_committed_readable(base + RVA_LOCKBUF_PORTAL_PLANES, 8) {
        return;
    }
    let eye0_lb = unsafe { *((base + RVA_LOCKBUF_PORTAL_PLANES) as *const usize) };
    if eye0_lb < 0x10000 {
        return;
    }
    let buf0 = unsafe { *(eye0_lb as *const usize) };
    if buf0 < 0x10000 {
        return;
    }
    let cap = unsafe { *((buf0 + 8) as *const u32) };
    let stride = unsafe { (*((buf0 + 12) as *const u16)) & 0x0FFF };
    if cap == 0 || cap > 65536 || stride != 20 {
        return;
    }
    if PORTAL_PLANES_EYE1_TRIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let init_lb: InitLockBufFn = unsafe { core::mem::transmute(base + RVA_INIT_LOCK_BUF) };
    let bx = Box::new(AlignedLockBuf([0u8; LOCKBUF_STRUCT_SIZE]));
    let ptr = Box::into_raw(bx) as usize;
    let ok = unsafe { init_lb(ptr, 0, cap as i32, 20, 1, 0, 8, 45, 0) };
    let s0 = unsafe { *(ptr as *const usize) };
    let s1 = unsafe { *((ptr + 8) as *const usize) };
    if ok != 0 && s0 >= 0x10000 && s1 >= 0x10000 {
        PORTAL_PLANES_EYE1_TWIN.store(ptr, Ordering::Release);
        vlog!(
            "[stereo-temporal] allocated Eye-1 twin LockBuffer for dl78 portal planes \
             (qword_148406428): ptr={ptr:#x} cap={cap}x20B slots=({s0:#x},{s1:#x})"
        );
    } else {
        vlog!(
            "[stereo-temporal] WARN dl78 portal-planes LockBuffer twin init failed (ok={ok}, cap={cap})"
        );
    }
}

unsafe fn upload_shifted_portal_lockbuf(
    base: usize,
    v560: usize,
    lb_ptr: usize,
    src_ptr: *const u8,
    count: u32,
    delta: [f32; 3],
) -> bool {
    if lb_ptr < 0x10000 || src_ptr.is_null() || count == 0 {
        return false;
    }
    let buf0 = unsafe { *(lb_ptr as *const usize) };
    if buf0 < 0x10000 {
        return false;
    }
    let cap = unsafe { *((buf0 + 8) as *const u32) };
    let stride = unsafe { (*((buf0 + 12) as *const u16)) & 0x0FFF };
    if cap == 0 || stride != 20 {
        return false;
    }
    let n = (count as usize).min(cap as usize);
    let lock_fn: LockBufFn = unsafe { core::mem::transmute(base + RVA_LOCK_BUFFER) };
    let unlock_fn: UnlockBufFn = unsafe { core::mem::transmute(base + RVA_UNLOCK_BUFFER) };
    let cur_slot_fn: LockBufCurSlotFn =
        unsafe { core::mem::transmute(base + RVA_LOCKBUF_CUR_SLOT) };
    let trans_fn: TransitionBufFn = unsafe { core::mem::transmute(base + RVA_TRANSITION_BUF) };

    let mut ctx = PortalLockCtx([0u8; 64]);
    ctx.0[0x3C] = 1;
    let ok = unsafe { lock_fn(lb_ptr, ctx.0.as_mut_ptr() as usize) };
    if ok != 0 {
        let total_bytes = cap.wrapping_mul(stride as u32);
        ctx.0[8..12].copy_from_slice(&total_bytes.to_le_bytes());
        ctx.0[12..16].copy_from_slice(&total_bytes.to_le_bytes());
    }
    let dst_ptr = unsafe { *(ctx.0.as_ptr() as *const usize) } as *mut u8;
    let mut wrote = false;
    if (dst_ptr as usize) >= 0x10000 {
        let total_copy = n * 20;
        unsafe {
            core::ptr::copy_nonoverlapping(src_ptr, dst_ptr, total_copy);
            for i in 0..n {
                let p = dst_ptr.add(i * 20) as *mut f32;
                let x = p.read_unaligned();
                let y = p.add(1).read_unaligned();
                let z = p.add(2).read_unaligned();
                if x.is_finite()
                    && y.is_finite()
                    && z.is_finite()
                    && (x != 0.0 || y != 0.0 || z != 0.0)
                {
                    p.write_unaligned(x + delta[0]);
                    p.add(1).write_unaligned(y + delta[1]);
                    p.add(2).write_unaligned(z + delta[2]);
                }
            }
        }
        wrote = true;
    }
    unsafe { unlock_fn(ctx.0.as_mut_ptr() as usize) };

    let slot = unsafe { cur_slot_fn(lb_ptr) } as usize;
    let cur_buf = unsafe { *((lb_ptr + slot * 8) as *const usize) };
    if cur_buf >= 0x10000 && v560 >= 0x10000 {
        let tag = unsafe { *((cur_buf + 0x12) as *const u16) }.wrapping_sub(1);
        let limit = unsafe { *((base + RVA_TRANSITION_TAG_LIMIT) as *const u16) };
        if tag < limit {
            unsafe {
                *((v560 + 0x121A4) as *mut u8) = 1;
                let subres: [u16; 4] = [0xFFFF, 0xFFFF, 0xFFFF, 0];
                trans_fn(v560, 0, cur_buf, subres.as_ptr() as usize, 0x0103);
            }
        }
    }
    wrote
}

/// Called right after `sub_1416EF290` (`dl78` `DL_BUILD_BVH`) finishes on Pass 0 (while its command
/// list `v560` is still open). Re-uploads Eye 0's `qword_148406428` shifted by
/// `delta0 = union_pos - eye0_pos` and populates Eye 1's twin `LockBuffer` shifted by
/// `delta1 = union_pos - eye1_pos`, giving BOTH eyes exact 0.000 mm portal-plane classification!
pub unsafe fn upload_per_eye_portal_planes(
    base: usize,
    v560: usize,
    delta0: [f32; 3],
    delta1: [f32; 3],
) {
    if base == 0 {
        return;
    }
    let eye0_lb = unsafe { *((base + RVA_LOCKBUF_PORTAL_PLANES) as *const usize) };
    let eye1_lb = PORTAL_PLANES_EYE1_TWIN.load(Ordering::Acquire);
    let count = unsafe { *((base + RVA_PORTAL_PLANES_COUNT) as *const u32) };
    let src_ptr = unsafe { *((base + RVA_PORTAL_PLANES_SRC) as *const usize) } as *const u8;
    if eye0_lb < 0x10000 || (src_ptr as usize) < 0x10000 || count == 0 {
        return;
    }
    let ok0 = unsafe { upload_shifted_portal_lockbuf(base, v560, eye0_lb, src_ptr, count, delta0) };
    let ok1 = if eye1_lb >= 0x10000 {
        unsafe { upload_shifted_portal_lockbuf(base, v560, eye1_lb, src_ptr, count, delta1) }
    } else {
        false
    };
    if ok1 {
        PORTAL_PLANES_EYE1_POPULATED.store(true, Ordering::Release);
    }
}

/// `dl11` Water/Ocean temporal frame seed (`dword_147B99EB0`, incremented `(seed + 1) & 0xFFFF` on
/// every `sub_142915030` pass — step back by 1 before Pass 1 so Eye 0 and Eye 1 share identical
/// wave/foam/specular blue-noise temporal phase, Item #10!).
const RVA_WATER_TEMPORAL_SEED: usize = 0x07B9_9EB0;

#[repr(C, align(32))]
struct AlignedLockBuf([u8; LOCKBUF_STRUCT_SIZE]);

type InitLockBufFn =
    unsafe extern "system" fn(usize, u32, i32, i32, u8, usize, u32, u32, u32) -> u8;

// ---- Verified GTA VI 1.0.2.1 Leaf Resource/View Creator RVAs & 100% RIP-Independent Prologues ----

const RVA_CREATE_RT: usize = 0x0164_7940;
const ENTRY_CREATE_RT: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x68,
];

const RVA_CREATE_RT_EX: usize = 0x00CC_2520;
const ENTRY_CREATE_RT_EX: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x78,
];

const RVA_CREATE_TEX_UAV: usize = 0x0164_7220;
const ENTRY_CREATE_TEX_UAV: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF,
];

const RVA_CREATE_TEX_SRV1: usize = 0x014A_6630;
const ENTRY_CREATE_TEX_SRV1: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0xF6, 0x41, 0x10, 0x04, 0x4C, 0x89, 0xC7,
];

const RVA_CREATE_TEX_SRV2: usize = 0x00F7_D260;
const ENTRY_CREATE_TEX_SRV2: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x4C, 0x89, 0xC6, 0x48, 0x89, 0xD7,
];

const RVA_CREATE_BUF: usize = 0x006E_BAA0;
const ENTRY_CREATE_BUF: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58,
];

const RVA_CREATE_BUF_POOL: usize = 0x01D4_7DA0;
const ENTRY_CREATE_BUF_POOL: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x50,
];

const RVA_CREATE_BUF_UAV: usize = 0x006E_B740;
const ENTRY_CREATE_BUF_UAV: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCB,
];

/// `sub_145A8C840` (`CreateBufSRV(buf, desc_ptr, old_srv) -> srv`): creates GPU buffer SRVs
/// (used by `sub_145C3BF70` for `"Entity batch culled meshlets"` SRVs `qword_14876FDB0[2]`).
const RVA_CREATE_BUF_SRV: usize = 0x05A8_C840;
const ENTRY_CREATE_BUF_SRV: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x4C, 0x89, 0xC3, 0x48, 0x89, 0xD6,
];

type CreateRtFn = unsafe extern "system" fn(
    u64,
    *const u64,
    usize,
    *const u8,
    *const u8,
    u64,
    i32,
    *const u32,
) -> usize;

type CreateRtExFn = unsafe extern "system" fn(
    u32,
    *const u64,
    usize,
    *const u8,
    *const u8,
    u8,
    u64,
    i32,
    u8,
    *const u32,
) -> usize;

type CreateViewFn = unsafe extern "system" fn(usize, *const u8, usize) -> usize;

type CreateBufFn = unsafe extern "system" fn(i32, i32, i32, usize, i32, u8, u8, u8, usize) -> usize;

type CreateBufPoolFn = unsafe extern "system" fn(u32, i32, i32, u8, i32, u8, usize) -> usize;

static ORIG_CREATE_RT: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_RT_EX: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_TEX_UAV: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_TEX_SRV1: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_TEX_SRV2: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_BUF: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_BUF_POOL: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_BUF_UAV: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_BUF_SRV: AtomicUsize = AtomicUsize::new(0);
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Suppresses recording while our own cloner invokes the original creators.
    static TLS_IN_CLONE: Cell<bool> = const { Cell::new(false) };
}

/// Bitmask `temporal mask` (default `0x6FFF` = ALL 11 per-eye temporal subsystems incl. `0x04` `indirect_light_probes` — IDA-verified 0 shared-DL writes and eliminates severe indoor screen-space probe flicker!):
/// - `0x01`: `CRtDirectionalShadows` (`qword_148FDC570`, all 6 persistent `pool=0` RT+UAV targets incl. `+616/+624` 16x16 tile history)
/// - `0x02`: `indirect_diffuse_lighting` (`0x14876A...`, RTGI diffuse ping-pong + persistent `A600..A628` RTs/Bufs/Views)
/// - `0x04`: `indirect_light_probes` (`0x14876C...`, 62 `[2]`/`[3]` RTGI screen-space & cascade probe ping-pong arrays, `dword_14876AA30` — IDA-verified 100% per-eye in `dl01`/`GBuffer`/`dl11`, 0 refs from `dl19`! Required to prevent violent cross-eye indoor wall/ceiling lighting flashes!)
/// - `0x08`: `sr_denoising` full `[3]`/`[6]` arrays (`0x14876E...`, isolates RT specular reflection history per eye!)
/// - `0x10`: `Sys148D41` (`0x148D42090..130`, local shadow mask / screen bounds)
/// - `0x20`: `PrevDepth` / `LinearDepth` (`0x147665B80..BA8`, `pool=0` `[2]` ping-pong)
/// - `0x40`: `sr_denoising` clean `[2]` persistent history pairs (`E960..E998`) + `qword_14876EAF0` `PrevViewport`
/// - `0x80`: `cascadeshadows_classify` (`42432a1c` / `5576e58d`) `16x16` shadow tile mask (`qword_148D7AAD8`/`qword_1485644D8` `%2254`, `qword_148D59C48`/`C40`, `qword_148D7AAC8`/`C18`) + `Sys148D41`/`sub_141EDB000` single-buffered `pool=0` persistent shadow RTs (`2040..2058`, `2A80..2A98`, `A9A0/C20`, `1FF0..20D8`)
/// - `0x100`: `depth_pyramid` Hi-Z occlusion pyramid (`qword_148769F58` RT + `qword_148769F60` full SRV + `qword_148769F70[16]` mip SRVs + `qword_148769FF0[16]` mip UAVs, `sub_145700BA0` / `sub_143565230` / `sub_145378D50`) — eliminates cross-eye 349px asymmetric Hi-Z occlusion culling of trees, trunks, poles, and buildings!
/// - `0x200`: `dl36` Volumetrics / Froxels / Fog / Clouds / Car Headlight Beams (`sub_141EED8F0` persistent `pool=0` `[2]` ping-pong targets + `sub_14545BFA0` `prevCamPos` `0x0849_BC50` & `prevView/prevProj` `0x06AD_D850`) — eliminates cross-eye volumetric fog & headlight-beam swim/shimmer!
/// - `0x400`: Per-eye 2-slot `LockBuffer` CPU->GPU upload rings (`qword_148FDC530` `dl01` local lights `384×512 B` + `ymmword_147B9A098` `dl11` `water_shading_surface_detail` `128×152 B`) — eliminates Pass-1 CPU->GPU overwrite of Pass-0 in-flight GPU buffers under `overlapped replay`!
/// - `0x800`: `dl11` Ocean / Water temporal ping-pong RTs, UAVs, SRVs, and persistent `pool=0` buffers (`sub_145B833D0` `qword_1476AF3A0[2]` + `sub_145875B50` `qword_147B99F00..FC0[2]` & `qword_147B9A010/020/050` + `dword_147B99EB0` temporal noise seed) — eliminates Ocean/Sea L vs R eye disparity (Item #10)!
/// - `0x1000`: (OPT-IN / OFF by default) `meshlet_culling` intra-Direct-Queue scratch ring (`sub_145B03CB0` `qword_1484062D0[2]`/`E0[2]` + `qword_1484062F0[3]`/`310[3]`) — NOT cross-queue (`sub_14325C500` & `sub_14325B4F0` both run strictly serially on the single Direct Queue, and `62D0` uses pool-0 `sub_141D47DA0` aliasing + TLS bit `0x08` init caching so swapping drops Eye-1 static draws!)
/// - `0x2000`: `dl83` `"Entity batch culled meshlets"` & `"Entity batch meshlet alloced"` persistent `pool=0` GPU buffers + UAVs + SRVs (`sub_145C3BF70`: `qword_14876FD10[2]`, `FD50[2]`, `FD90`, `FDA0`, `FDB0[2]`, `FDF0[2]`) — eliminates Pass 1 Async-Compute `dl83`/`dl35` overwriting Pass 0's in-flight Graphics `dl65..dl82` meshlet list under `overlapped replay`!
/// - `0x4000`: `Sys148D41` + `dl01` (`sub_140CBDC00`) + `sub_141EDB000` single-buffered `pool=0` GPU buffers/RTs + UAVs (incl. `384000×4B` local-light cluster grid `qword_148D422D8` & `384×16 B` `dl01` local-light descriptors `qword_148980240`) — eliminates Pass 1 overwriting Pass 0's in-flight local-light clusters under `overlapped replay + LARP_ASYNC_COMPUTE=1`!
pub fn temporal_mask() -> u32 {
    0x6FFF
}

#[derive(Clone, Copy)]
enum RtKind {
    Simple {
        name_hash: u64,
        desc: [u8; 16],
        clear: [u8; 16],
        a7: i32,
        a8_val: Option<u32>,
    },
    Ex {
        name_hash: u64,
        desc: [u8; 16],
        clear: [u8; 16],
        a6: u8,
        a8: i32,
        a9: u8,
        a10_val: Option<u32>,
    },
}

mod initial;
use initial::Initial;

#[derive(Clone)]
struct BufParams {
    count: i32,
    stride: i32,
    flags_r8: i32,
    usage: i32,
    a6: u8,
    a7: u8,
    a8: u8,
    initial: Initial,
}

#[derive(Clone, Copy)]
enum ViewKind {
    TexUav { tex: usize, desc: [u8; 32] },
    TexSrv1 { tex: usize, desc: [u8; 32] },
    TexSrv2 { tex: usize, desc: [u8; 32] },
    BufUav { buf: usize, desc: [u8; 16] },
    BufSrv { buf: usize, desc: [u8; 16] },
}

struct Recorder {
    rts: HashMap<usize, RtKind>,
    tex_to_rt: HashMap<usize, usize>,
    bufs: HashMap<usize, BufParams>,
    views: HashMap<usize, ViewKind>,
}

impl Recorder {
    fn new() -> Self {
        Self {
            rts: HashMap::with_capacity(512),
            tex_to_rt: HashMap::with_capacity(512),
            bufs: HashMap::with_capacity(512),
            views: HashMap::with_capacity(1024),
        }
    }
}

static RECORDER: std::sync::OnceLock<Mutex<Recorder>> = std::sync::OnceLock::new();

fn recorder() -> &'static Mutex<Recorder> {
    RECORDER.get_or_init(|| Mutex::new(Recorder::new()))
}

struct CloneEntry {
    slot_addr: usize,
    p0: usize,
    p1: usize,
}

struct TemporalSwapState {
    /// Cached `orig_ptr -> clone_ptr` across all resource/view kinds so aliased slots share one clone!
    orig_to_clone: HashMap<usize, usize>,
    /// Active swapped pointer entries for the current Pass 1.
    active_swaps: Vec<CloneEntry>,
    /// Cached validated slot addresses keyed by `(base, mask, rt_dir)` — eliminates ~170 Win32
    /// `VirtualQuery` kernel syscalls + heap allocation on every single steady-state frame!
    cached_key: (usize, u32, usize),
    cached_slot_addrs: Vec<usize>,
    /// Cached once-per-`base` readability proofs for static `.bss` globals.
    verified_base: usize,
    rt_dir_ptr_ok: bool,
    depth_pyramid_slots_ok: bool,
    sr_prev_vp_ok: bool,
    ind_diff_prev_eye_ok: bool,
    ind_probes_prev_cam_ok: bool,
    ind_probes_prev_vp_ok: bool,
    vol_prev_cam_ok: bool,
    vol_prev_vp_ok: bool,
    local_light_swiss_ok: bool,
    dl01_8ff0_parity_ok: bool,
    dl15_7bf0_state_ok: bool,
    water_seed_ok: bool,
    /// Cached `(rt1_ptr, srv1_ptr)` for `depth_pyramid` default SRV swap.
    cached_depth_srv: (usize, usize),
    /// Per-eye saved copies of `sr_denoising`'s `qword_14876EAF0` (1840-byte `PrevViewport`).
    sr_vp_valid: [bool; 2],
    sr_prev_vp: [[u8; GRC_VIEWPORT_SIZE]; 2],
    sr_swapped: bool,
    /// Per-eye saved copies of `indirect_diffuse_lighting`'s `xmmword_14876A820..84F` (`prev_gEyeX/Y/Z`, 48 B).
    ind_diff_eye_valid: [bool; 2],
    ind_diff_prev_eye: [[u8; IND_DIFF_PREV_EYE_SIZE]; 2],
    ind_diff_eye_swapped: bool,
    /// Per-eye saved copies of `indirect_light_probes` (`sub_143573AD0`) `prev_cam_pos` (16 B) & `prev_view/prev_proj` (128 B).
    ind_probes_cam_valid: [bool; 2],
    ind_probes_prev_cam: [[u8; IND_PROBES_PREV_CAM_POS_SIZE]; 2],
    ind_probes_prev_vp: [[u8; IND_PROBES_PREV_VP_SIZE]; 2],
    ind_probes_cam_swapped: bool,
    /// Per-eye saved copies of `dl36` Volumetrics `prevCamPos` (`0x0849_BC50`, 16 B) & `prevView/prevProj` (`0x06AD_D850`, 128 B).
    vol_cam_valid: [bool; 2],
    vol_prev_cam: [[u8; VOL_PREV_CAM_POS_SIZE]; 2],
    vol_prev_vp: [[u8; VOL_PREV_VP_SIZE]; 2],
    vol_cam_swapped: bool,
    /// Per-eye saved copies of `deferred_tiled` (`sub_1416C8260`) 40-byte local-light SwissTable + parity (`0x0876_9DA0`).
    /// Eye 1 starts all-zeros so `sub_14554BF80` natively allocates Eye 1's own dedicated heap buckets!
    local_light_swiss: [[u8; LOCAL_LIGHT_SWISS_SIZE]; 2],
    local_light_swiss_swapped: bool,
    /// Per-eye parity state for `dl01` `qword_1476B8FF0[2]` (`0x076B_9000`, 2 B) and
    /// `dl15` `dword_147B97C00` `prev_fov` (`0x07B9_7C00`, 4 B; `+4..+6` indices stay shared!).
    dl01_8ff0_valid: [bool; 2],
    dl01_8ff0_parity: [[u8; DL01_8FF0_PARITY_SIZE]; 2],
    dl01_8ff0_swapped: bool,
    dl15_7bf0_valid: [bool; 2],
    dl15_7bf0_state: [[u8; DL15_7BF0_STATE_SIZE]; 2],
    dl15_7bf0_swapped: bool,
    /// Per-eye 2-slot `LockBuffer` twins (`0x400`): `qword_148FDC530` (`dl01` local lights) and
    /// inline `ymmword_147B9A098` (`dl11` `water_shading_surface_detail`).
    lockbuf_slots_ok: bool,
    lockbuf_lights_twin: usize,
    lockbuf_lights_tried: bool,
    lockbuf_water_twin_hdr: [u8; LOCKBUF_STRUCT_SIZE],
    lockbuf_water_eye0_hdr: [u8; LOCKBUF_STRUCT_SIZE],
    lockbuf_water_ready: bool,
    lockbuf_water_tried: bool,
    lockbuf_water_swapped: bool,
    /// Diagnostic counters for first-frame & resize logging.
    log_count: u32,
}

impl TemporalSwapState {
    fn new() -> Self {
        Self {
            orig_to_clone: HashMap::with_capacity(512),
            active_swaps: Vec::with_capacity(512),
            cached_key: (0, 0, 0),
            cached_slot_addrs: Vec::with_capacity(480),
            verified_base: 0,
            rt_dir_ptr_ok: false,
            depth_pyramid_slots_ok: false,
            sr_prev_vp_ok: false,
            ind_diff_prev_eye_ok: false,
            ind_probes_prev_cam_ok: false,
            ind_probes_prev_vp_ok: false,
            vol_prev_cam_ok: false,
            vol_prev_vp_ok: false,
            local_light_swiss_ok: false,
            dl01_8ff0_parity_ok: false,
            dl15_7bf0_state_ok: false,
            water_seed_ok: false,
            cached_depth_srv: (0, 0),
            sr_vp_valid: [false; 2],
            sr_prev_vp: [[0u8; GRC_VIEWPORT_SIZE]; 2],
            sr_swapped: false,
            ind_diff_eye_valid: [false; 2],
            ind_diff_prev_eye: [[0u8; IND_DIFF_PREV_EYE_SIZE]; 2],
            ind_diff_eye_swapped: false,
            ind_probes_cam_valid: [false; 2],
            ind_probes_prev_cam: [[0u8; IND_PROBES_PREV_CAM_POS_SIZE]; 2],
            ind_probes_prev_vp: [[0u8; IND_PROBES_PREV_VP_SIZE]; 2],
            ind_probes_cam_swapped: false,
            vol_cam_valid: [false; 2],
            vol_prev_cam: [[0u8; VOL_PREV_CAM_POS_SIZE]; 2],
            vol_prev_vp: [[0u8; VOL_PREV_VP_SIZE]; 2],
            vol_cam_swapped: false,
            local_light_swiss: [[0u8; LOCAL_LIGHT_SWISS_SIZE]; 2],
            local_light_swiss_swapped: false,
            dl01_8ff0_valid: [false; 2],
            dl01_8ff0_parity: [[0u8; DL01_8FF0_PARITY_SIZE]; 2],
            dl01_8ff0_swapped: false,
            dl15_7bf0_valid: [false; 2],
            dl15_7bf0_state: [[0u8; DL15_7BF0_STATE_SIZE]; 2],
            dl15_7bf0_swapped: false,
            lockbuf_slots_ok: false,
            lockbuf_lights_twin: 0,
            lockbuf_lights_tried: false,
            lockbuf_water_twin_hdr: [0u8; LOCKBUF_STRUCT_SIZE],
            lockbuf_water_eye0_hdr: [0u8; LOCKBUF_STRUCT_SIZE],
            lockbuf_water_ready: false,
            lockbuf_water_tried: false,
            lockbuf_water_swapped: false,
            log_count: 0,
        }
    }
}

static SWAP_STATE: std::sync::OnceLock<Mutex<TemporalSwapState>> = std::sync::OnceLock::new();

fn swap_state() -> &'static Mutex<TemporalSwapState> {
    SWAP_STATE.get_or_init(|| Mutex::new(TemporalSwapState::new()))
}

// ---- Creation Recorder Detours ----

unsafe extern "system" fn hk_create_rt(
    a1: u64,
    a2: *const u64,
    a3: usize,
    a4: *const u8,
    a5: *const u8,
    a6: u64,
    a7: i32,
    a8: *const u32,
) -> usize {
    let orig: CreateRtFn = unsafe { core::mem::transmute(ORIG_CREATE_RT.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8) };
    }
    let name_hash = if !a2.is_null() && is_committed_readable(a2 as usize, 8) {
        unsafe { *a2 }
    } else {
        0
    };
    let mut desc = [0u8; 16];
    if !a4.is_null() && is_committed_readable(a4 as usize, 14) {
        unsafe { core::ptr::copy_nonoverlapping(a4, desc.as_mut_ptr(), 14) };
    }
    let mut clear = [0u8; 16];
    if !a5.is_null() && is_committed_readable(a5 as usize, 16) {
        unsafe { core::ptr::copy_nonoverlapping(a5, clear.as_mut_ptr(), 16) };
    }
    let a8_val = if !a8.is_null() && is_committed_readable(a8 as usize, 4) {
        Some(unsafe { *a8 })
    } else {
        None
    };

    let ret = unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8) };
    if ret >= 0x10000 {
        let tex = if is_committed_readable(ret + 8, 8) {
            unsafe { *((ret + 8) as *const usize) }
        } else {
            0
        };
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.rts.insert(
            ret,
            RtKind::Simple {
                name_hash,
                desc,
                clear,
                a7,
                a8_val,
            },
        );
        if tex >= 0x10000 {
            r.tex_to_rt.insert(tex, ret);
        }
    }
    ret
}

unsafe extern "system" fn hk_create_rt_ex(
    a1: u32,
    a2: *const u64,
    a3: usize,
    a4: *const u8,
    a5: *const u8,
    a6: u8,
    a7: u64,
    a8: i32,
    a9: u8,
    a10: *const u32,
) -> usize {
    let orig: CreateRtExFn =
        unsafe { core::mem::transmute(ORIG_CREATE_RT_EX.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10) };
    }
    let name_hash = if !a2.is_null() && is_committed_readable(a2 as usize, 8) {
        unsafe { *a2 }
    } else {
        0
    };
    let mut desc = [0u8; 16];
    if !a4.is_null() && is_committed_readable(a4 as usize, 14) {
        unsafe { core::ptr::copy_nonoverlapping(a4, desc.as_mut_ptr(), 14) };
    }
    let mut clear = [0u8; 16];
    if !a5.is_null() && is_committed_readable(a5 as usize, 16) {
        unsafe { core::ptr::copy_nonoverlapping(a5, clear.as_mut_ptr(), 16) };
    }
    let a10_val = if !a10.is_null() && is_committed_readable(a10 as usize, 4) {
        Some(unsafe { *a10 })
    } else {
        None
    };

    let ret = unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10) };
    if ret >= 0x10000 {
        let tex = if is_committed_readable(ret + 8, 8) {
            unsafe { *((ret + 8) as *const usize) }
        } else {
            0
        };
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.rts.insert(
            ret,
            RtKind::Ex {
                name_hash,
                desc,
                clear,
                a6,
                a8,
                a9,
                a10_val,
            },
        );
        if tex >= 0x10000 {
            r.tex_to_rt.insert(tex, ret);
        }
    }
    ret
}

unsafe extern "system" fn hk_create_tex_uav(tex: usize, desc_ptr: *const u8, old: usize) -> usize {
    let orig: CreateViewFn =
        unsafe { core::mem::transmute(ORIG_CREATE_TEX_UAV.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(tex, desc_ptr, old) };
    }
    let mut desc = [0u8; 32];
    if !desc_ptr.is_null() && is_committed_readable(desc_ptr as usize, 28) {
        unsafe { core::ptr::copy_nonoverlapping(desc_ptr, desc.as_mut_ptr(), 28) };
    }
    let ret = unsafe { orig(tex, desc_ptr, old) };
    if ret >= 0x10000 && tex >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.views.insert(ret, ViewKind::TexUav { tex, desc });
    }
    ret
}

unsafe extern "system" fn hk_create_tex_srv1(tex: usize, desc_ptr: *const u8, old: usize) -> usize {
    let orig: CreateViewFn =
        unsafe { core::mem::transmute(ORIG_CREATE_TEX_SRV1.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(tex, desc_ptr, old) };
    }
    let mut desc = [0u8; 32];
    if !desc_ptr.is_null() && is_committed_readable(desc_ptr as usize, 24) {
        unsafe { core::ptr::copy_nonoverlapping(desc_ptr, desc.as_mut_ptr(), 24) };
    }
    let ret = unsafe { orig(tex, desc_ptr, old) };
    if ret >= 0x10000 && tex >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.views.insert(ret, ViewKind::TexSrv1 { tex, desc });
    }
    ret
}

unsafe extern "system" fn hk_create_tex_srv2(tex: usize, desc_ptr: *const u8, old: usize) -> usize {
    let orig: CreateViewFn =
        unsafe { core::mem::transmute(ORIG_CREATE_TEX_SRV2.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(tex, desc_ptr, old) };
    }
    let mut desc = [0u8; 32];
    if !desc_ptr.is_null() && is_committed_readable(desc_ptr as usize, 28) {
        unsafe { core::ptr::copy_nonoverlapping(desc_ptr, desc.as_mut_ptr(), 28) };
    }
    let ret = unsafe { orig(tex, desc_ptr, old) };
    if ret >= 0x10000 && tex >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.views.insert(ret, ViewKind::TexSrv2 { tex, desc });
    }
    ret
}

unsafe extern "system" fn hk_create_buf(
    a1: i32,
    a2: i32,
    a3: i32,
    a4: usize,
    a5: i32,
    a6: u8,
    a7: u8,
    a8: u8,
    a9: usize,
) -> usize {
    let orig: CreateBufFn =
        unsafe { core::mem::transmute(ORIG_CREATE_BUF.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8, a9) };
    }
    let initial = Initial::capture(a1, a2, a4);
    let ret = unsafe { orig(a1, a2, a3, a4, a5, a6, a7, a8, a9) };
    if ret >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.bufs.insert(
            ret,
            BufParams {
                count: a1,
                stride: a2,
                flags_r8: a3,
                usage: a5,
                a6,
                a7,
                a8,
                initial,
            },
        );
    }
    ret
}

unsafe extern "system" fn hk_create_buf_pool(
    a1: u32,
    a2: i32,
    a3: i32,
    a4: u8,
    a5: i32,
    a6: u8,
    a7: usize,
) -> usize {
    let orig: CreateBufPoolFn =
        unsafe { core::mem::transmute(ORIG_CREATE_BUF_POOL.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(a1, a2, a3, a4, a5, a6, a7) };
    }
    let ret = unsafe { orig(a1, a2, a3, a4, a5, a6, a7) };
    if ret >= 0x10000 {
        // `sub_141D47DA0`'s standalone fallback is literally `sub_1406EBAA0(a2, a3, 1, 0, a5, 0, a6, a4, a7)`!
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.bufs.insert(
            ret,
            BufParams {
                count: a2,
                stride: a3,
                flags_r8: 1,
                usage: a5,
                a6: 0,
                a7: a6,
                a8: a4,
                initial: Initial::None,
            },
        );
    }
    ret
}

unsafe extern "system" fn hk_create_buf_uav(buf: usize, desc_ptr: *const u8, old: usize) -> usize {
    let orig: CreateViewFn =
        unsafe { core::mem::transmute(ORIG_CREATE_BUF_UAV.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(buf, desc_ptr, old) };
    }
    let mut desc = [0u8; 16];
    if !desc_ptr.is_null() && is_committed_readable(desc_ptr as usize, 12) {
        unsafe { core::ptr::copy_nonoverlapping(desc_ptr, desc.as_mut_ptr(), 12) };
    }
    let ret = unsafe { orig(buf, desc_ptr, old) };
    if ret >= 0x10000 && buf >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.views.insert(ret, ViewKind::BufUav { buf, desc });
    }
    ret
}

unsafe extern "system" fn hk_create_buf_srv(buf: usize, desc_ptr: *const u8, old: usize) -> usize {
    let orig: CreateViewFn =
        unsafe { core::mem::transmute(ORIG_CREATE_BUF_SRV.load(Ordering::Acquire)) };
    if TLS_IN_CLONE.with(|c| c.get()) {
        return unsafe { orig(buf, desc_ptr, old) };
    }
    let mut desc = [0u8; 16];
    if !desc_ptr.is_null() && is_committed_readable(desc_ptr as usize, 12) {
        unsafe { core::ptr::copy_nonoverlapping(desc_ptr, desc.as_mut_ptr(), 12) };
    }
    let ret = unsafe { orig(buf, desc_ptr, old) };
    if ret >= 0x10000 && buf >= 0x10000 {
        let mut r = recorder().lock().unwrap_or_else(|e| e.into_inner());
        r.views.insert(ret, ViewKind::BufSrv { buf, desc });
    }
    ret
}

/// Installs the 8 leaf resource/view creation recorder detours (idempotent; call early before
/// `System Init` so 100% of temporal ping-pong RTs, Buffers, UAVs, and SRVs are captured).
pub unsafe fn install_early_recorder_hooks(base: usize) -> Result<(), String> {
    if temporal_mask() == 0 {
        return Ok(());
    }
    if HOOKS_INSTALLED.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let res: Result<(), String> = (|| unsafe {
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_RT,
            ENTRY_CREATE_RT,
            hk_create_rt as *const () as usize,
            &ORIG_CREATE_RT,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_RT_EX,
            ENTRY_CREATE_RT_EX,
            hk_create_rt_ex as *const () as usize,
            &ORIG_CREATE_RT_EX,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_TEX_UAV,
            ENTRY_CREATE_TEX_UAV,
            hk_create_tex_uav as *const () as usize,
            &ORIG_CREATE_TEX_UAV,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_TEX_SRV1,
            ENTRY_CREATE_TEX_SRV1,
            hk_create_tex_srv1 as *const () as usize,
            &ORIG_CREATE_TEX_SRV1,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_TEX_SRV2,
            ENTRY_CREATE_TEX_SRV2,
            hk_create_tex_srv2 as *const () as usize,
            &ORIG_CREATE_TEX_SRV2,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_BUF,
            ENTRY_CREATE_BUF,
            hk_create_buf as *const () as usize,
            &ORIG_CREATE_BUF,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_BUF_POOL,
            ENTRY_CREATE_BUF_POOL,
            hk_create_buf_pool as *const () as usize,
            &ORIG_CREATE_BUF_POOL,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_BUF_UAV,
            ENTRY_CREATE_BUF_UAV,
            hk_create_buf_uav as *const () as usize,
            &ORIG_CREATE_BUF_UAV,
        )?;
        crate::vr::dual::detour::install_inline_detour(
            base + RVA_CREATE_BUF_SRV,
            ENTRY_CREATE_BUF_SRV,
            hk_create_buf_srv as *const () as usize,
            &ORIG_CREATE_BUF_SRV,
        )?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            vlog!(
                "[stereo-temporal] installed 9 leaf RT/Buf/UAV/SRV creation recorder hooks (mask={:#x})",
                temporal_mask()
            );
            Ok(())
        }
        Err(e) => {
            HOOKS_INSTALLED.store(false, Ordering::Release);
            Err(e)
        }
    }
}

// ---- IDA-Verified Ping-Pong Global Slot Tables (GTA VI 1.0.2.1 RVAs) ----

/// System 1 (`0x01`): `CRtDirectionalShadows` (`*(qword_148FDC570) + offset`), allocated in `0x145D42AD0`.
/// Includes ALL persistent (`pool = 0`) targets: 3 `[2]` ping-pong pairs + 3 single-buffered persistent
/// targets (`+616/+624` = `16×16` shadow tile classifier history, `+744/+752`, `+832/+840`).
const RT_DIR_SHADOW_OFFSETS: &[usize] = &[
    584, 592, // Shadow history RT [0..2]
    600, 608, // Shadow history UAV [0..2]
    616, 624, // Persistent 69x69 (16x16 tile) shadow classifier history RT + UAV!
    712, 720, // Moments/variance RT [0..2]
    696, 704, // Moments/variance UAV [0..2]
    744, 752, // Persistent temporal shadow RT + UAV!
    832, 840, // Persistent half-res shadow RT + UAV!
    848, 856, // Shadow mask RT [0..2]
    864, 872, // Shadow mask UAV [0..2]
];

/// System 2 (`0x02`): `indirect_diffuse_lighting` (RTGI diffuse), allocated in `0x141EE7BC0` (parity `dword_14876A128`).
const IND_DIFF_ARRAYS: &[(usize, usize)] = &[
    (0x0876_A1F0, 2),
    (0x0876_A200, 2),
    (0x0876_A210, 2),
    (0x0876_A240, 2),
    (0x0876_A250, 2),
    (0x0876_A260, 2),
    (0x0876_A270, 2),
    (0x0876_A280, 2),
    (0x0876_A290, 2),
    (0x0876_A2A0, 2),
    (0x0876_A2B0, 2),
    (0x0876_A2C0, 2),
    (0x0876_A310, 2),
    (0x0876_A320, 2),
    (0x0876_A3B0, 2),
    (0x0876_A3C0, 2),
    (0x0876_A3D0, 2),
    (0x0876_A3E0, 2),
    (0x0876_A3F0, 8), // [2][4]
    (0x0876_A450, 2),
    (0x0876_A460, 2),
    (0x0876_A470, 2),
    (0x0876_A480, 2),
    (0x0876_A490, 2),
    (0x0876_A4A0, 2),
    (0x0876_A520, 2),
    (0x0876_A530, 2),
    (0x0876_A540, 2),
    (0x0876_A550, 2),
    (0x0876_A5C0, 2),
    (0x0876_A5D0, 2),
    // Single-buffered persistent (`pool = 0`) RTGI diffuse RT + UAV pairs (`0x141EE7BC0` L929..974).
    (0x0876_A600, 2),
    (0x0876_A610, 2),
    (0x0876_A620, 2),
    // Single-buffered persistent (`pool = 0`, `sub_1406EBAA0`, `a4 = 0`) RTGI diffuse indirect-dispatch
    // args (`usage = 144`) & tile-list buffers + UAVs (`0x141EE7BC0` L542..565, L911..915, L1035..1156).
    // Without per-eye isolation, Eye 1 overwrites Eye 0's in-flight indirect-dispatch args / tile lists
    // when Pass 0 and Pass 1 overlap on the GPU (`overlapped replay` / `LARP_ASYNC_COMPUTE=1`)!
    (0x0876_A4B0, 2),  // buf + UAV (L542)
    (0x0876_A560, 2),  // buf + UAV (L551)
    (0x0876_A5E0, 2),  // buf + UAV (L911)
    (0x0876_A5F0, 2),  // buf + UAV (L558)
    (0x0876_A660, 6),  // A660/68 indirect args (8x4B) + A670/78 + A680/88 (L1075..1106)
    (0x0876_A6A0, 10), // A6A0/A8 + A6B0/B8 + A6C0/C8 + A6D0/D8 indirect args + A6E0/E8 (L1114..1156)
    (0x0876_A710, 2),  // A710/18 indirect args (16x4B, L1035)
    // Remaining `pool = 0` RTGI diffuse RT/buffer + UAV pairs allocated in `0x141EE7BC0` and bound
    // strictly inside `indirect_diffuse_lighting` (verified 0 external xrefs across `.text`):
    (0x0876_A630, 6), // A630/38 + A640/48 + A650/58 usage=0x88 tile buffers + UAVs
    (0x0876_A690, 2), // A690/98 fmt=0x2a RT + UAV
    (0x0876_A6F0, 4), // A6F0/F8 fmt=0x39 RT + UAV + A700/08
    (0x0876_A720, 4), // A720/28 + A730/38 16x16 tile buffer + UAV
];

/// System 3a (`0x04`): `indirect_light_probes` Group B — view/frustum-aligned `32×32×64` screen-space
/// froxel probe grid + shared indirect-dispatch args (`sub_143589A40` / `sub_143583000`, `0x140CD3B40`).
/// ALWAYS twinned per eye so each eye's asymmetric frustum has its own froxel grid & temporal history.
const IND_PROBES_FROXEL_ARRAYS: &[(usize, usize)] = &[
    // Persistent (`pool = 0`, `sub_1406EBAA0`) indirect-dispatch args (`192x4B`, `48x4B`) & counter (`22`) + UAVs (`0x140CD3B40` L1371..1387).
    (0x0876_C698, 6),
    // Group B per-eye froxel buffers written by `sub_143589A40` & `sub_143583000`.
    (0x0876_CB00, 2),
    (0x0876_CB10, 2),
    // Ping-pong RT array `qword_14876CD80[3]` (indexed by `dword_14876AA0C`) paired 1:1 with UAVs `CDA0[3]` (`0x140CD3B40` L848..876)!
    (0x0876_CD80, 3),
    (0x0876_CDA0, 3),
    (0x0876_CDC0, 3),
    (0x0876_CDE0, 3),
    // Group B froxel tile-list & indirect-dispatch buffers + UAVs (`0x140CD3B40` L979, L1214..1237).
    (0x0876_CE48, 2),
    (0x0876_CF28, 8),
];

/// System 3b (`0x04`, ONLY when `per-eye world probes`): `indirect_light_probes` Group C —
/// 3D world-space radiance probe cascades (`qword_14876C6D0..CD60`, `0x140CD3B40`, parity `dword_14876AA30`).
/// When `shared world probes` (default), these 3D world-space cascades are computed ONCE on
/// Pass 0 and read identically as SRVs on Pass 1 (skipping the 32 Group-C update calls in
/// `sub_1415B4AB0`), eliminating stochastic cross-eye GI color bleed & saving ~32 RT/Compute passes!
const IND_PROBES_WORLD_ARRAYS: &[(usize, usize)] = &[
    (0x0876_C6D0, 2),
    (0x0876_C6E0, 2),
    (0x0876_C6F0, 2),
    (0x0876_C700, 2),
    (0x0876_C710, 2),
    (0x0876_C720, 2),
    (0x0876_C730, 2),
    (0x0876_C740, 2),
    (0x0876_C750, 2),
    (0x0876_C760, 2),
    (0x0876_C770, 2),
    (0x0876_C780, 2),
    (0x0876_C790, 2),
    (0x0876_C7A0, 2),
    (0x0876_C7B0, 2),
    (0x0876_C7C0, 2),
    (0x0876_C7D0, 2),
    (0x0876_C7E0, 2),
    (0x0876_C830, 2),
    (0x0876_C840, 2),
    (0x0876_C850, 2),
    (0x0876_C860, 2),
    (0x0876_C870, 2),
    (0x0876_C880, 2),
    (0x0876_C890, 2),
    (0x0876_C8A0, 2),
    (0x0876_C8B0, 4), // [2][2]
    (0x0876_C8D0, 4), // [2][2]
    (0x0876_C8F0, 4), // [2][2]
    (0x0876_C920, 2),
    (0x0876_C930, 2),
    (0x0876_CA10, 2),
    (0x0876_CA20, 2),
    (0x0876_CA30, 2),
    (0x0876_CA40, 2),
    (0x0876_CA50, 2),
    (0x0876_CA60, 2),
    (0x0876_CAC0, 2),
    (0x0876_CAD0, 2),
    (0x0876_CB20, 2),
    (0x0876_CB30, 2),
    (0x0876_CB40, 2),
    (0x0876_CB50, 2),
    (0x0876_CB60, 2),
    (0x0876_CB70, 2),
    (0x0876_CB80, 2),
    (0x0876_CB90, 2),
    (0x0876_CBA0, 2),
    (0x0876_CBB0, 2),
    (0x0876_CBC0, 2),
    (0x0876_CBD0, 2),
    (0x0876_CCA0, 2),
    (0x0876_CCB0, 2),
    (0x0876_CCE0, 2),
    (0x0876_CCF0, 2),
    (0x0876_CD50, 2),
    (0x0876_CD60, 2),
    // Single-buffered persistent (`pool = 0`) world-probe RT + UAV pairs (`0x140CD3B40` L609..646, L750..787).
    (0x0876_CA90, 2), // RT + UAV
    (0x0876_CAA0, 2), // RT + UAV
    (0x0876_CCC0, 2), // RT + UAV
    (0x0876_CCD0, 2), // RT + UAV
    // Single-buffered persistent (`pool = 0`, `a4 = 0`) world-probe indirect-dispatch args & tile lists + UAVs (`0x140CD3B40` L1045, L1140..1274).
    (0x0876_CAB0, 2), // pool=0 buf + UAV (L1045)
    (0x0876_CE68, 8), // CE68/70 + CE78/80 + CE88/90 indirect args + CE98/A0 (L1140..1166)
    (0x0876_CEC8, 8), // CEC8/D0 + CED8/E0 + CEE8/F0 indirect args + CEF8/F00 (L1251..1274)
];

/// System 4 (`0x08`): `sr_denoising` (Stochastic Reflections), allocated in `0x141EEA9E0` (parity `byte_14876E13C`).
const SR_DENOISE_ARRAYS: &[(usize, usize)] = &[
    (0x0876_E210, 3),
    (0x0876_E230, 3),
    (0x0876_E250, 3),
    (0x0876_E270, 3),
    (0x0876_E290, 3),
    (0x0876_E2B0, 3),
    (0x0876_E2D0, 3),
    (0x0876_E2F0, 3),
    (0x0876_E310, 3),
    (0x0876_E330, 3),
    (0x0876_E350, 3),
    (0x0876_E370, 3),
    (0x0876_E3A0, 3),
    (0x0876_E3C0, 3),
    (0x0876_E3E0, 3),
    (0x0876_E400, 3),
    (0x0876_E480, 3),
    (0x0876_E4A0, 3),
    (0x0876_E570, 6), // [3][2]
    (0x0876_E5A0, 6), // [3][2]
    (0x0876_E5E0, 3),
    (0x0876_E600, 3),
    (0x0876_E640, 3),
    (0x0876_E660, 3),
    (0x0876_E680, 3),
    (0x0876_E6A0, 3),
    (0x0876_E6C0, 3),
    (0x0876_E6E0, 3),
    (0x0876_E7A0, 3),
    (0x0876_E7C0, 3),
    (0x0876_E7E0, 6), // [3][2]
    (0x0876_E810, 6), // [3][2]
    (0x0876_E840, 3),
    (0x0876_E860, 3),
    (0x0876_E880, 3),
    (0x0876_E8A0, 3),
    (0x0876_E8C0, 6), // [3][2]
    (0x0876_E8F0, 6), // [3][2]
    (0x0876_E920, 6), // [3][2]
    // Single-buffered persistent (`pool = 0`, `sub_1406EBAA0`, `a4 = 0`) Stochastic Reflection
    // indirect-dispatch args (`usage = 144/152`) & tile-list/counter buffers + UAVs (`0x141EEA9E0`
    // L688..809, L1090..1094, L1198..1201). Eliminates Pass-0/Pass-1 overlap races on glossy car,
    // puddle, chrome, and water specular reflections under `PASS0_DRAIN=0` / `LARP_ASYNC_COMPUTE=1`!
    (0x0876_E388, 2),  // E388/E390 indirect args (8x4B) + UAV
    (0x0876_E458, 4),  // E458/E460 + E468/E470 tile lists + UAVs
    (0x0876_E4B8, 2),  // E4B8/E4C0 tile list + UAV
    (0x0876_E4D0, 20), // E4D0..E568 tile lists + E530/E538 indirect args + UAVs
    (0x0876_E5D0, 2),  // E5D0/E5D8 counter + UAV
    (0x0876_E618, 4),  // E618/E620 tile list + E628/E630 counter + UAVs
    (0x0876_E6F8, 2),  // E6F8/E700 indirect args (32x4B) + UAV
    (0x0876_E778, 2),  // E778/E780 indirect args (8x4B) + UAV
    // `sub_140CCAD00` L265..293 (`sub_14359C170` / `sub_14359B070` / `sub_14359AAE0` inside `dl01`):
    // per-eye `pool=0` RT, 256x4B indirect-dispatch args, and tile-list buffer + UAVs.
    (0x0876_F720, 2), // F720/F728 RT + UAV
    (0x0876_F738, 2), // F738/F740 indirect args (256x4B) + UAV
    (0x0876_F750, 2), // F750/F758 tile list + UAV
];

/// System 5 (`0x10`): `Sys148D41` (allocated in `0x140CD0DA0`, parity `dword_148D42238`).
const SYS_148D41_ARRAYS: &[(usize, usize)] = &[
    (0x08D4_2090, 2),
    (0x08D4_20A0, 2),
    (0x08D4_20B0, 2),
    (0x08D4_20C0, 2),
    (0x08D4_20E0, 2),
    (0x08D4_20F0, 2),
    (0x08D4_2100, 2),
    (0x08D4_2110, 2),
    (0x08D4_2120, 2),
    (0x08D4_2130, 2),
];

/// System 6 (`0x20`): `PrevDepth` / `LinearDepth` ping-pong + Main HDR SceneColor (`0x141EDB000`).
/// - `0x0766_5B50/5B58`: Full-res `RGBA16F` persistent (`pool=0`) Main HDR SceneColor RT + UAV
///   (`sub_1452B8C10` / `sub_145425710`), read by `sr_denoising` SSR (`sub_143594A70` / `sub_143599560`)
///   on high/Series-X reflection quality as previous-frame lit color AND read by `dl15` (DLSS/Bloom/PostFX)
///   while `dl01` writes it! Isolating per eye eliminates cross-eye SSR bleed (e.g., Eye-0 off-screen
///   cyan hotel reflecting on Eye-1 wet asphalt at `x=0..56`) and eliminates Pass-0 `dl15` vs Pass-1 `dl01`
///   GPU overlap hazards under `overlapped replay`!
/// - `0x0766_5B80/5B90/5BA0`: `PrevDepth` / `LinearDepth` ping-pong `[2]` RT/UAV/SRV.
const PREV_DEPTH_ARRAYS: &[(usize, usize)] = &[
    (0x0766_5B50, 2), // Main HDR SceneColor RT + UAV (`pool=0`, read by SSR `sr_denoising` & `dl15`!)
    (0x0766_5B80, 2), // RT [0..2]
    (0x0766_5B90, 2), // UAV [0..2]
    (0x0766_5BA0, 2), // SRV [0..2]
    // Full-binary audited `dl01` (`sub_141EBC1E0` -> `sub_1425EDB90`, parity `byte_1476B9000`) &
    // `dl15` (`sub_140FEBD50` -> `sub_1411A7BD0`/`A8290`, parity `byte_147B97C04`) screen-res
    // `pool=0` `[2]` ping-pong temporal targets:
    (0x076B_8FF0, 2), // qword_1476B8FF0[2] `R11G11B10F` RT [0..2] (`dl01`)
    (0x07B9_7BE0, 4), // qword_147B97BE0[2] UAV + qword_147B97BF0[2] `R16F` RT (`dl15`)
];

/// System 7 (`0x40`): `sr_denoising` clean persistent (`pool = 0`) `[2]` history pairs (`0x141EEA9E0` L832..861, L1194..1224).
const SR_PERSISTENT_PAIR_ARRAYS: &[(usize, usize)] = &[
    (0x0876_E960, 2), // RT [0..2]
    (0x0876_E970, 2), // UAV [0..2]
    (0x0876_E980, 2), // RT [0..2]
    (0x0876_E990, 2), // UAV [0..2]
];

/// System 8 (`0x80`): `cascadeshadows_classify` (`42432a1c` / `5576e58d`, `sub_140F67AF0` / `sub_1410738C0`)
/// `16×16` tile history masks (`qword_148D7AAD8`/`qword_1485644D8` = `%2254` `RWTexture2D<4xU32>`,
/// `qword_148D59C48`/`C40`, `qword_148D7AAC8`/`C18`) plus `Sys148D41` & `sub_141EDB000` single-buffered
/// persistent (`pool = 0`) shadow RTs (`sub_1435D6CB0` / `sub_1435D7510` / `sub_141428510`).
const SHADOW_TILE_PERSISTENT_ARRAYS: &[(usize, usize)] = &[
    // 16x16 tile temporal shadow mask (RWTexture2D<4xU32>, read by 42432a1c & 5576e58d & sub_141428510!)
    (0x08D7_AAD8, 1), // RT
    (0x0856_44D8, 1), // UAV
    // Paired 16x16 tile shadow classification buffers
    (0x08D5_9C48, 1), // RT
    (0x08D5_9C40, 1), // UAV
    (0x08D7_AAC8, 1), // RT
    (0x08D5_9C18, 1), // UAV
    // sub_141EDB000 persistent (pool=0) RT + UAV
    (0x08D7_A9A0, 1), // RT
    (0x08D5_9C20, 1), // UAV
    // Sys148D41 single-buffered persistent (pool=0) shadow targets bound by sub_1435D6CB0/D7510/141428510
    (0x08D4_2040, 2), // RT + UAV (pool=0)
    (0x08D4_2050, 2), // RT + UAV (pool=0)
    (0x08D4_2A80, 2), // half-res RT + UAV (pool=0)
    (0x08D4_2A90, 2), // quarter-res RT + UAV (pool=0)
    (0x08D4_1FF0, 2), // RT + UAV (sub_1435D7510)
    (0x08D4_2070, 2), // RT + UAV (sub_141428510)
    (0x08D4_2080, 2), // RT + UAV (sub_141428510)
    (0x08D4_20D0, 2), // RT + UAV (sub_141428510)
];

/// System 9 (`0x100`): `depth_pyramid` Hi-Z Occlusion Pyramid (`sub_145700BA0`, `sub_143565230`, `sub_145378D50`):
/// Single-buffered persistent `R32F` mipmapped Hi-Z texture read by ALL GBuffer `dl65..dl82` + `dl35` + `dl83`
/// GPU instance/meshlet occlusion culling passes (`InstanceCulling` / `meshlet_culling`)!
/// Isolating per eye prevents Eye 1's 349px-sheared asymmetric Hi-Z from falsely occluding Eye 0's trees/buildings!
const RVA_DEPTH_PYRAMID_RT: usize = 0x0876_9F58;
const RVA_DEPTH_PYRAMID_DEFAULT_SRV: usize = 0x0876_9F60;
const DEPTH_PYRAMID_ARRAYS: &[(usize, usize)] = &[
    (RVA_DEPTH_PYRAMID_RT, 1), // grcRenderTarget* (R32F mipmapped depth pyramid)
    (0x0876_9F70, 16),         // per-mip SRVs (`CreateTexSRV2`)
    (0x0876_9FF0, 16),         // per-mip UAVs (`CreateTexUAV`)
];

/// System 10 (`0x200`): `dl36` Volumetrics / Froxels / Fog / Clouds / Car Headlight Beams (`sub_141EED8F0` / `sub_14545BFA0`):
/// Strictly `pool = 0` persistent `[2]` ping-pong temporal volumetric froxel & cloud history targets
/// (never ESRAM-aliased, and NEVER single-slot `len=1` scratch/cluster/LUT textures such as
/// `0x0849_AD18/AD20` local-light 3D cluster grid or `0x0849_BA50..BB70` sky/slice LUTs — swapping
/// those single-slot targets left Right-Eye streetlight volumetric cones missing at night!).
const VOLUMETRICS_ARRAYS: &[(usize, usize)] = &[
    (0x0849_B490, 2), // UAV [0..2]
    (0x0849_B4A0, 2), // RT  [0..2]
    (0x0849_B4B0, 2), // UAV [0..2]
    (0x0849_B4C0, 2), // RT  [0..2]
    (0x0849_B6C0, 2), // UAV [0..2]
    (0x0849_B6D0, 2), // RT  [0..2]
    (0x0849_B6E0, 2), // SRV [0..2]
    (0x0849_B6F0, 2), // UAV [0..2]
    (0x0849_B700, 2), // RT  [0..2]
    (0x0849_B710, 2), // UAV [0..2]
    (0x0849_B720, 2), // RT  [0..2]
    (0x0849_B730, 2), // SRV [0..2]
    (0x0849_B740, 2), // UAV [0..2]
    (0x0849_B750, 2), // RT  [0..2]
    (0x0849_B760, 2), // UAV [0..2]
    (0x0849_B770, 2), // RT  [0..2]
    // Async-compute (Queue 11) volumetric cloud per-eye output + tile-classification / indirect-dispatch
    // `pool=0` buffers (`sub_141EED8F0` L1123..L1256, `sub_143276190` / `sub_143276AC0` / `sub_143277110` /
    // `sub_14327B920`). Eliminates Pass-0/Pass-1 overlap race that stamped Left-Eye building silhouettes
    // with stale daytime cloud radiance into Right Eye's night sky under `PASS0_DRAIN=0`!
    (0x0849_B780, 1), // UAV of B788 (cloud radiance)
    (0x0849_B788, 1), // RT  `pool=0` (RGBA16F v508x506 cloud radiance)
    (0x0849_B790, 1), // UAV of B798 (cloud depth/transmittance)
    (0x0849_B798, 1), // RT  `pool=0` (v508x506 cloud depth/transmittance)
    (0x0849_B7A0, 1), // SRV of B788 (read by `sub_14327B920` cloud composite)
    // Async-compute volumetric cloud intermediate RT+UAV pairs (`sub_141EED8F0` L1155..1546,
    // `sub_143276190/6AC0/7110/8690`): originally ESRAM-aliased (`7143531/7143532/7929963`), which
    // raced Pass 0's Direct Queue under `PASS0_DRAIN=0 + LARP_ASYNC_COMPUTE=1` (causing 1-frame
    // diagonal green-sky corruption in Right Eye on sharp yaw snaps!). Standalone `pool=0` Eye-1
    // clones eliminate the cross-queue ESRAM alias completely!
    (0x0849_B7A8, 6), // B7A8/B7B0 + B7B8/B7C0 + B7C8/B7D0 (cloud intermediate UAV+RT x3)
    (0x0849_B7D8, 1), // Buf `pool=0` (16x4B Indirect Dispatch args)
    (0x0849_B7E0, 1), // BufUAV of B7D8
    (0x0849_B7E8, 1), // Buf `pool=0` (Sky-Tile Classification list)
    (0x0849_B7F0, 1), // BufUAV of B7E8
    (0x0849_B7F8, 16), // B7F8..B870 (cloud raymarch intermediate UAV+RT x8)
    (0x0849_B880, 2), // RT  [0..2] (sub_145BEFF70 -> CreateRT pool=0)
    (0x0849_B890, 2), // UAV [0..2]
    (0x0849_B8A0, 2), // SRV [0..2]
    (0x0849_B8B0, 16), // B8B0..B928 (cloud mip/tile intermediate UAV+RT x8)
    // Async-compute volumetric tile-classification scratch buffers (`sub_143276190` + `sub_143278690`):
    (0x0849_B930, 1), // Buf `pool=0` (256x4B)
    (0x0849_B938, 1), // BufUAV of B930
    (0x0849_B940, 1), // Buf `pool=0` (256x4B)
    (0x0849_B948, 1), // BufUAV of B940
    (0x0849_B950, 1), // Buf `pool=0`
    (0x0849_B958, 1), // BufUAV of B950
    (0x0849_B960, 2), // Sibling Buf `pool=0` + BufUAV (`sub_141EED8F0` L1753..1759)
    (0x0849_B970, 1), // Buf `pool=0`
    (0x0849_B978, 1), // BufUAV of B970
    (0x0849_B980, 2), // Sibling Buf `pool=0` + BufUAV (`sub_141EED8F0` L1767..1773)
    // Paired `[2]` cloud/atmosphere history targets (`sub_141EED8F0` L1742..L1821, sister of ACD0/ACE0):
    (0x0849_B9B0, 2), // UAV [0..2]
    (0x0849_B9C0, 2), // RT  [0..2] `pool=0`
    (0x0849_B9D0, 2), // SRV [0..2]
    (0x0849_ACD0, 2), // RT  [0..2]
    (0x0849_ACE0, 2), // UAV [0..2]
];

/// System 11 (`0x800`): `dl11` Ocean & Water Temporal Ping-Pong History (`sub_145B833D0` & `sub_145875B50`,
/// Item #10): strictly `pool = 0` persistent double-buffered `[2]` water depth/refraction/foam/reflection
/// RTs, UAVs, and SRVs indexed by `dword_1476AF390` & `dword_147B99EB4` (never ESRAM-aliased, never
/// single-frame indirect-dispatch scratch buffers!).
const WATER_TEMPORAL_ARRAYS: &[(usize, usize)] = &[
    (0x076A_F3A0, 2), // qword_1476AF3A0[2] pool=0 water height/depth RT (dword_1476AF390)
    (0x07B9_9F00, 2), // qword_147B99F00[2] pool=0 water temporal RT A (dword_147B99EB4)
    (0x07B9_9F10, 2), // qword_147B99F10[2] UAV A
    (0x07B9_9F20, 2), // qword_147B99F20[2] SRV A
    (0x07B9_9F70, 2), // qword_147B99F70[2] pool=0 water temporal RT B (dword_147B99EB4)
    (0x07B9_9F80, 2), // qword_147B99F80[2] UAV B
    (0x07B9_9F90, 2), // qword_147B99F90[2] SRV B
    (0x07B9_9FB0, 2), // qword_147B99FB0[2] pool=0 water tile history RT C (dword_147B99EB4)
    (0x07B9_9FC0, 2), // qword_147B99FC0[2] UAV C
    // `sub_145875B50` L386..448 (`dl11` `sub_1401A3710`): per-eye `pool=0` 16x16 water tile lists,
    // indirect-dispatch args (`32x4B`, `4x4B`), and coarse tile mask RT + UAVs (PASS0_DRAIN=0 safe!).
    (0x07B9_A010, 10), // A010/18 + A020/28 tile lists, A030/38 + A040/48 indirect args, A050/58 RT+UAV
];

/// System 12 (`0x1000`): `meshlet_culling` (`sub_145B03CB0` / `sub_14325C500` / `sub_14325B4F0`, Item #7):
/// persistent `pool = 0` `[2]` meshlet-visibility buffers (`0x80000` B each) + `[3]` DrawIndirect arg
/// buffers (`0x2000 * 4` B each) & their UAVs — eliminates Pass-0 / Pass-1 GPU overlap races under `PASS0_DRAIN=0`!
const MESHLET_CULL_ARRAYS: &[(usize, usize)] = &[
    (0x0840_62D0, 2), // qword_1484062D0[2] pool=0 meshlet cull buf [2]
    (0x0840_62E0, 2), // qword_1484062E0[2] UAV [2]
    (0x0840_62F0, 3), // qword_1484062F0[3] DrawIndirect arg buf [3]
    (0x0840_6310, 3), // qword_148406310[3] UAV [3]
];

/// System 13 (`0x2000`): `dl83` `"Entity batch culled meshlets"` & `"Entity batch meshlet alloced"`
/// (`sub_145C3BF70` / `sub_1435B78A0` / `sub_1450D03B0`): persistent `pool = 0` GPU buffers + UAVs +
/// SRVs (`qword_148406340 = &qword_14876FDB0`) written by `dl83` (`sub_1432C02C0`) and read by ALL
/// `dl65..dl82` Mesh Shaders! Isolating per eye stops Pass 1 `dl83` from zeroing/overwriting
/// Pass 0's in-flight tree/building/prop culled-meshlet list on the GPU under `overlapped replay`!
const ENTITY_BATCH_MESHLET_ARRAYS: &[(usize, usize)] = &[
    (0x0876_FD10, 2), // qword_14876FD10[2] pool=0 "Entity batch culled meshlets" buf [0..2]
    (0x0876_FD50, 2), // qword_14876FD50[2] UAV of FD90/FDA0 ("Entity batch meshlet alloced")
    (0x0876_FD90, 1), // qword_14876FD90    pool=0 "Entity batch meshlet alloced" buf [0]
    (0x0876_FDA0, 1), // qword_14876FDA0    pool=0 "Entity batch meshlet alloced" buf [1]
    (0x0876_FDB0, 2), // qword_14876FDB0[2] SRV of FD10[0..2] (read by sub_1450D03B0!)
    (0x0876_FDF0, 2), // qword_14876FDF0[2] UAV of FD10[0..2] (written by sub_1432C02C0!)
];

/// System 14 (`0x4000`): Single-buffered persistent (`pool = 0`) GPU buffers/RTs + UAVs in
/// `Sys148D41` (`0x140CD0DA0`), `dl01` local-light descriptors (`0x140CBDC00`), and `sub_141EDB000`
/// `16×16` screen-space tile masks — eliminates Pass-1 GPU overwrites of Pass-0's in-flight
/// local-light cluster grid (`384000×4B`) and tile masks under `PASS0_DRAIN=0 + LARP_ASYNC_COMPUTE=1`!
const SYS148D41_DL01_POOL0_ARRAYS: &[(usize, usize)] = &[
    // `Sys148D41` (`sub_140CD0DA0` `sub_1406EBAA0` pool=0 buffers + UAVs)
    (0x08FD_C538, 1),
    (0x08D4_1EB0, 1),
    (0x08D4_1EB8, 2),
    (0x08D4_1EC8, 2),
    (0x08D4_2190, 2),
    (0x08D4_21A0, 2),
    (0x08D4_21B8, 2),
    (0x08D4_21C8, 2),
    (0x08D4_22D8, 2), // 384000x4B local-light cluster grid buf + UAV!
    // `sub_141EDB000` (16x16 screen-space tile mask pool=0 RTs/bufs + UAVs)
    (0x08D5_9C50, 1),
    (0x08D5_9C08, 1),
    (0x08D7_A9A8, 1),
    (0x08D5_9C10, 1),
    (0x08D5_9BD8, 1),
    (0x0766_5BD8, 1),
];

/// Lock-free pre-allocated scratch UAV twins for the 3 shared World-Space Probe UAV arrays
/// cleared by `sub_143588FB0` inside `dl82` (`sub_143589A40`): `C930[2]`, `C7A0[2]`, `CAD0[2]`.
/// On Pass 1 when `shared_world_probes_enabled()` is true, `hk_world_probe_clear_88fb0` temporarily
/// redirects those 3 UAVs to these throwaway clones during `sub_143588FB0` so Pass 1 clears Eye 1's
/// `C6A0/C6B0/C6C0` & `CB10` cleanly WITHOUT wiping Pass 0's shared `C920/C790/CAC0` probe tables!
const WORLD_PROBE_CLEAR_UAV_RVAS: [usize; 6] = [
    0x0876_C930,
    0x0876_C938,
    0x0876_C7A0,
    0x0876_C7A8,
    0x0876_CAD0,
    0x0876_CAD8,
];
static WORLD_PROBE_CLEAR_SCRATCH_ORIG: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
static WORLD_PROBE_CLEAR_SCRATCH_TWIN: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

/// Lock-free lookup of a pre-allocated throwaway UAV clone for `orig_uav` (`C930`/`C7A0`/`CAD0`).
#[inline]
pub fn lookup_world_probe_clear_scratch(orig_uav: usize) -> Option<usize> {
    if orig_uav < 0x10000 {
        return None;
    }
    for i in 0..6 {
        if WORLD_PROBE_CLEAR_SCRATCH_ORIG[i].load(Ordering::Acquire) == orig_uav {
            let twin = WORLD_PROBE_CLEAR_SCRATCH_TWIN[i].load(Ordering::Acquire);
            if twin >= 0x10000 {
                return Some(twin);
            }
        }
    }
    None
}

#[derive(Default)]
struct CloneStats {
    new_rts: u32,
    new_bufs: u32,
    new_tex_uavs: u32,
    new_tex_srvs: u32,
    new_buf_uavs: u32,
    new_buf_srvs: u32,
    swapped: u32,
    missed: u32,
}

unsafe fn clone_rt_unlocked(
    orig_rt: usize,
    map: &mut HashMap<usize, usize>,
    stats: &mut CloneStats,
) -> Option<usize> {
    if let Some(&existing) = map.get(&orig_rt) {
        return Some(existing);
    }
    let kind = {
        let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
        *rec.rts.get(&orig_rt)?
    };
    let cloned = unsafe {
        match kind {
            RtKind::Simple {
                name_hash,
                desc,
                clear,
                a7,
                a8_val,
            } => {
                let f: CreateRtFn = core::mem::transmute(ORIG_CREATE_RT.load(Ordering::Acquire));
                let a8_local = a8_val.unwrap_or(0);
                let a8_ptr = if a8_val.is_some() {
                    &a8_local as *const u32
                } else {
                    core::ptr::null()
                };
                // `a1 = 0` -> standalone VRAM (NEVER transient ESRAM alias pool); `a3 = 0` -> fresh RT!
                f(
                    0,
                    &name_hash as *const u64,
                    0,
                    desc.as_ptr(),
                    clear.as_ptr(),
                    0,
                    a7,
                    a8_ptr,
                )
            }
            RtKind::Ex {
                name_hash,
                desc,
                clear,
                a6,
                a8,
                a9,
                a10_val,
            } => {
                let f: CreateRtExFn =
                    core::mem::transmute(ORIG_CREATE_RT_EX.load(Ordering::Acquire));
                let a10_local = a10_val.unwrap_or(0);
                let a10_ptr = if a10_val.is_some() {
                    &a10_local as *const u32
                } else {
                    core::ptr::null()
                };
                f(
                    0,
                    &name_hash as *const u64,
                    0,
                    desc.as_ptr(),
                    clear.as_ptr(),
                    a6,
                    0,
                    a8,
                    a9,
                    a10_ptr,
                )
            }
        }
    };
    if cloned >= 0x10000 {
        map.insert(orig_rt, cloned);
        stats.new_rts += 1;
        Some(cloned)
    } else {
        None
    }
}

unsafe fn clone_buf_unlocked(
    orig_buf: usize,
    map: &mut HashMap<usize, usize>,
    stats: &mut CloneStats,
) -> Option<usize> {
    if let Some(&existing) = map.get(&orig_buf) {
        return Some(existing);
    }
    let bp = {
        let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
        rec.bufs.get(&orig_buf)?.clone()
    };
    let f: CreateBufFn = unsafe { core::mem::transmute(ORIG_CREATE_BUF.load(Ordering::Acquire)) };
    // Only the input supplied at creation is shared. The new allocation
    // and all subsequent writes belong to the second eye.
    let cloned = bp.initial.create(|a4_init| unsafe {
        f(
            bp.count,
            bp.stride,
            bp.flags_r8,
            a4_init,
            bp.usage,
            bp.a6,
            bp.a7,
            bp.a8,
            0,
        )
    });
    if cloned >= 0x10000 {
        map.insert(orig_buf, cloned);
        stats.new_bufs += 1;
        Some(cloned)
    } else {
        None
    }
}

unsafe fn resolve_or_clone_ptr(
    orig_ptr: usize,
    map: &mut HashMap<usize, usize>,
    stats: &mut CloneStats,
) -> Option<usize> {
    if orig_ptr < 0x10000 {
        return None;
    }
    if let Some(&existing) = map.get(&orig_ptr) {
        return Some(existing);
    }
    let (is_rt, is_buf, view_kind) = {
        let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
        (
            rec.rts.contains_key(&orig_ptr),
            rec.bufs.contains_key(&orig_ptr),
            rec.views.get(&orig_ptr).copied(),
        )
    };
    if is_rt {
        return unsafe { clone_rt_unlocked(orig_ptr, map, stats) };
    }
    if is_buf {
        return unsafe { clone_buf_unlocked(orig_ptr, map, stats) };
    }
    if let Some(vk) = view_kind {
        let cloned = match vk {
            ViewKind::TexUav { tex, desc } => {
                let orig_rt = {
                    let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
                    *rec.tex_to_rt.get(&tex)?
                };
                let twin_rt = unsafe { clone_rt_unlocked(orig_rt, map, stats)? };
                if !is_committed_readable(twin_rt + 8, 8) {
                    return None;
                }
                let twin_tex = unsafe { *((twin_rt + 8) as *const usize) };
                if twin_tex < 0x10000 {
                    return None;
                }
                let f: CreateViewFn =
                    unsafe { core::mem::transmute(ORIG_CREATE_TEX_UAV.load(Ordering::Acquire)) };
                let v = unsafe { f(twin_tex, desc.as_ptr(), 0) };
                if v >= 0x10000 {
                    stats.new_tex_uavs += 1;
                }
                v
            }
            ViewKind::TexSrv1 { tex, desc } => {
                let orig_rt = {
                    let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
                    *rec.tex_to_rt.get(&tex)?
                };
                let twin_rt = unsafe { clone_rt_unlocked(orig_rt, map, stats)? };
                if !is_committed_readable(twin_rt + 8, 8) {
                    return None;
                }
                let twin_tex = unsafe { *((twin_rt + 8) as *const usize) };
                if twin_tex < 0x10000 {
                    return None;
                }
                let f: CreateViewFn =
                    unsafe { core::mem::transmute(ORIG_CREATE_TEX_SRV1.load(Ordering::Acquire)) };
                let v = unsafe { f(twin_tex, desc.as_ptr(), 0) };
                if v >= 0x10000 {
                    stats.new_tex_srvs += 1;
                }
                v
            }
            ViewKind::TexSrv2 { tex, desc } => {
                let orig_rt = {
                    let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
                    *rec.tex_to_rt.get(&tex)?
                };
                let twin_rt = unsafe { clone_rt_unlocked(orig_rt, map, stats)? };
                if !is_committed_readable(twin_rt + 8, 8) {
                    return None;
                }
                let twin_tex = unsafe { *((twin_rt + 8) as *const usize) };
                if twin_tex < 0x10000 {
                    return None;
                }
                let f: CreateViewFn =
                    unsafe { core::mem::transmute(ORIG_CREATE_TEX_SRV2.load(Ordering::Acquire)) };
                let v = unsafe { f(twin_tex, desc.as_ptr(), 0) };
                if v >= 0x10000 {
                    stats.new_tex_srvs += 1;
                }
                v
            }
            ViewKind::BufUav { buf, desc } => {
                let twin_buf = unsafe { clone_buf_unlocked(buf, map, stats)? };
                let f: CreateViewFn =
                    unsafe { core::mem::transmute(ORIG_CREATE_BUF_UAV.load(Ordering::Acquire)) };
                let v = unsafe { f(twin_buf, desc.as_ptr(), 0) };
                if v >= 0x10000 {
                    stats.new_buf_uavs += 1;
                }
                v
            }
            ViewKind::BufSrv { buf, desc } => {
                let twin_buf = unsafe { clone_buf_unlocked(buf, map, stats)? };
                let f: CreateViewFn =
                    unsafe { core::mem::transmute(ORIG_CREATE_BUF_SRV.load(Ordering::Acquire)) };
                let v = unsafe { f(twin_buf, desc.as_ptr(), 0) };
                if v >= 0x10000 {
                    stats.new_buf_srvs += 1;
                }
                v
            }
        };
        if cloned >= 0x10000 {
            map.insert(orig_ptr, cloned);
            return Some(cloned);
        }
    }
    None
}

fn collect_slot_addrs(base: usize, mask: u32, rt_dir: usize, out: &mut Vec<usize>) {
    out.clear();
    if (mask & 0x01) != 0 && rt_dir >= 0x10000 && is_committed_readable(rt_dir + 584, 300) {
        for &off in RT_DIR_SHADOW_OFFSETS {
            out.push(rt_dir + off);
        }
    }
    let groups: &[(u32, &[(usize, usize)])] = &[
        (0x02, IND_DIFF_ARRAYS),
        (0x04, IND_PROBES_FROXEL_ARRAYS),
        (0x08, SR_DENOISE_ARRAYS),
        (0x10, SYS_148D41_ARRAYS),
        (0x20, PREV_DEPTH_ARRAYS),
        (0x40, SR_PERSISTENT_PAIR_ARRAYS),
        (0x80, SHADOW_TILE_PERSISTENT_ARRAYS),
        (0x100, DEPTH_PYRAMID_ARRAYS),
        (0x200, VOLUMETRICS_ARRAYS),
        (0x800, WATER_TEMPORAL_ARRAYS),
        (0x1000, MESHLET_CULL_ARRAYS),
        (0x2000, ENTITY_BATCH_MESHLET_ARRAYS),
        (0x4000, SYS148D41_DL01_POOL0_ARRAYS),
    ];
    for &(bit, arrs) in groups {
        if (mask & bit) == 0 {
            continue;
        }
        // `0x2000` (`dl83` Entity batch culled meshlets) MUST ONLY be swapped when Pass 1 actually
        // re-runs `dl83` (`per_eye_dl83_enabled()`). When `dl83` runs once on Pass 0 (Union frustum),
        // swapping `0x2000` redirects Eye 1 to an unwritten buffer, causing missing trees & stretched foliage!
        if bit == 0x2000 && !crate::vr::dual::stereo_hooks::per_eye_dl83_enabled() {
            continue;
        }
        for &(rva, count) in arrs {
            let start = base + rva;
            if !is_committed_readable(start, count * 8) {
                continue;
            }
            for i in 0..count {
                out.push(start + i * 8);
            }
        }
    }
    if (mask & 0x04) != 0 && !crate::vr::dual::stereo_hooks::shared_world_probes_enabled() {
        for &(rva, count) in IND_PROBES_WORLD_ARRAYS {
            let start = base + rva;
            if !is_committed_readable(start, count * 8) {
                continue;
            }
            for i in 0..count {
                out.push(start + i * 8);
            }
        }
    }
}

/// RAII guard that keeps Eye-1 temporal history active during Pass 1 and guarantees clean
/// restoration of Eye-0 pointers & `qword_14876EAF0` before `run_dual_pass_frame` returns!
pub struct Eye1TemporalGuard {
    base: usize,
    active: bool,
}

impl Drop for Eye1TemporalGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe { restore_eye0(self.base) };
            self.active = false;
        }
    }
}

/// Swaps all enabled temporal ping-pong history slots + `sr_denoising` `PrevViewport` from Eye 0
/// to Eye 1 on the Render Thread immediately before Pass 1 executes.
pub unsafe fn activate_eye1_guard(base: usize) -> Eye1TemporalGuard {
    let mask = temporal_mask();
    if base == 0 || !HOOKS_INSTALLED.load(Ordering::Acquire) {
        return Eye1TemporalGuard {
            base,
            active: false,
        };
    }

    let mut st = swap_state().lock().unwrap_or_else(|e| e.into_inner());
    st.active_swaps.clear();

    if st.verified_base != base {
        st.verified_base = base;
        st.rt_dir_ptr_ok = is_committed_readable(base + RVA_RT_DIR_SHADOWS_PTR, 8);
        st.depth_pyramid_slots_ok = is_committed_readable(base + RVA_DEPTH_PYRAMID_RT, 8)
            && is_committed_readable(base + RVA_DEPTH_PYRAMID_DEFAULT_SRV, 8);
        st.sr_prev_vp_ok = is_committed_readable(base + RVA_SR_PREV_VIEWPORT, GRC_VIEWPORT_SIZE);
        st.ind_diff_prev_eye_ok =
            is_committed_readable(base + RVA_IND_DIFF_PREV_EYE, IND_DIFF_PREV_EYE_SIZE);
        st.ind_probes_prev_cam_ok = is_committed_readable(
            base + RVA_IND_PROBES_PREV_CAM_POS,
            IND_PROBES_PREV_CAM_POS_SIZE,
        );
        st.ind_probes_prev_vp_ok =
            is_committed_readable(base + RVA_IND_PROBES_PREV_VP, IND_PROBES_PREV_VP_SIZE);
        st.vol_prev_cam_ok =
            is_committed_readable(base + RVA_VOL_PREV_CAM_POS, VOL_PREV_CAM_POS_SIZE);
        st.vol_prev_vp_ok = is_committed_readable(base + RVA_VOL_PREV_VP, VOL_PREV_VP_SIZE);
        st.local_light_swiss_ok =
            is_committed_readable(base + RVA_LOCAL_LIGHT_SWISS, LOCAL_LIGHT_SWISS_SIZE);
        st.dl01_8ff0_parity_ok =
            is_committed_readable(base + RVA_DL01_8FF0_PARITY, DL01_8FF0_PARITY_SIZE);
        st.dl15_7bf0_state_ok =
            is_committed_readable(base + RVA_DL15_7BF0_STATE, DL15_7BF0_STATE_SIZE);
        st.water_seed_ok = is_committed_readable(base + RVA_WATER_TEMPORAL_SEED, 4);
        st.lockbuf_slots_ok = is_committed_readable(base + RVA_LOCKBUF_DL01_LOCAL_LIGHTS, 8)
            && is_committed_readable(base + RVA_LOCKBUF_DL11_WATER_DETAIL, LOCKBUF_STRUCT_SIZE);
        st.cached_key = (0, 0, 0);
        st.cached_depth_srv = (0, 0);
    }

    let rt_dir = if (mask & 0x01) != 0 && st.rt_dir_ptr_ok {
        unsafe { *((base + RVA_RT_DIR_SHADOWS_PTR) as *const usize) }
    } else {
        0
    };
    let key = (base, mask, rt_dir);
    if st.cached_key != key {
        let mut addrs = core::mem::take(&mut st.cached_slot_addrs);
        collect_slot_addrs(base, mask, rt_dir, &mut addrs);
        st.cached_slot_addrs = addrs;
        st.cached_key = key;
    }

    struct CloneFlagGuard;
    impl Drop for CloneFlagGuard {
        fn drop(&mut self) {
            TLS_IN_CLONE.with(|c| c.set(false));
        }
    }
    TLS_IN_CLONE.with(|c| c.set(true));
    let _cfg = CloneFlagGuard;

    let mut stats = CloneStats::default();
    let mut non_null_slots = 0u32;
    let mut missed_samples: Vec<(usize, usize)> = Vec::new();

    let total_slots = st.cached_slot_addrs.len();
    for i in 0..total_slots {
        let slot_addr = st.cached_slot_addrs[i];
        let p0 = unsafe { *(slot_addr as *const usize) };
        if p0 < 0x10000 {
            continue;
        }
        non_null_slots += 1;
        if let Some(p1) = unsafe { resolve_or_clone_ptr(p0, &mut st.orig_to_clone, &mut stats) } {
            unsafe { (slot_addr as *mut usize).write_volatile(p1) };
            st.active_swaps.push(CloneEntry { slot_addr, p0, p1 });
            stats.swapped += 1;
        } else {
            stats.missed += 1;
            if missed_samples.len() < 8 {
                missed_samples.push((slot_addr.saturating_sub(base), p0));
            }
        }
    }

    // Pre-allocate scratch clones for the 3 shared World-Probe UAV arrays (`C930/C7A0/CAD0[0..2]`)
    // on the Main Render Thread so Pass 1's `sub_143588FB0` in `dl82` can clear Eye 1's `C6A0/C6B0/C6C0`
    // without wiping Pass 0's shared `C920/C790/CAC0` World-Space Probe tables!
    if (mask & 0x04) != 0 && crate::vr::dual::stereo_hooks::shared_world_probes_enabled() {
        for (i, &rva) in WORLD_PROBE_CLEAR_UAV_RVAS.iter().enumerate() {
            let slot_addr = base + rva;
            if !is_committed_readable(slot_addr, 8) {
                continue;
            }
            let p0 = unsafe { *(slot_addr as *const usize) };
            if p0 < 0x10000 {
                continue;
            }
            if WORLD_PROBE_CLEAR_SCRATCH_ORIG[i].load(Ordering::Acquire) == p0
                && WORLD_PROBE_CLEAR_SCRATCH_TWIN[i].load(Ordering::Acquire) >= 0x10000
            {
                continue;
            }
            if let Some(p1) = unsafe { resolve_or_clone_ptr(p0, &mut st.orig_to_clone, &mut stats) }
            {
                WORLD_PROBE_CLEAR_SCRATCH_TWIN[i].store(p1, Ordering::Release);
                WORLD_PROBE_CLEAR_SCRATCH_ORIG[i].store(p0, Ordering::Release);
            }
        }
    }

    // Swap `depth_pyramid`'s default full-pyramid SRV (`qword_148769F60 = *(*(rt + 8) + 40)`)
    // directly from the cloned Eye-1 `grcRenderTarget` so `sub_145250430()` / `sub_145378D50`
    // (`meshlet_culling` / `InstanceCulling`) binds Eye 1's own Hi-Z pyramid on Pass 1!
    if (mask & 0x100) != 0 && st.depth_pyramid_slots_ok {
        let srv_slot = base + RVA_DEPTH_PYRAMID_DEFAULT_SRV;
        let rt1 = unsafe { *((base + RVA_DEPTH_PYRAMID_RT) as *const usize) };
        let srv0 = unsafe { *(srv_slot as *const usize) };
        if rt1 >= 0x10000 && srv0 >= 0x10000 {
            let srv1 = if st.cached_depth_srv.0 == rt1 && st.cached_depth_srv.1 >= 0x10000 {
                st.cached_depth_srv.1
            } else if is_committed_readable(rt1 + 8, 8) {
                let tex1 = unsafe { *((rt1 + 8) as *const usize) };
                if tex1 >= 0x10000 && is_committed_readable(tex1 + 40, 8) {
                    let s = unsafe { *((tex1 + 40) as *const usize) };
                    if s >= 0x10000 {
                        st.cached_depth_srv = (rt1, s);
                    }
                    s
                } else {
                    0
                }
            } else {
                0
            };
            if srv1 >= 0x10000 && srv1 != srv0 {
                unsafe { (srv_slot as *mut usize).write_volatile(srv1) };
                st.active_swaps.push(CloneEntry {
                    slot_addr: srv_slot,
                    p0: srv0,
                    p1: srv1,
                });
                stats.swapped += 1;
            }
        }
    }

    // Swap `sr_denoising`'s saved `PrevViewport` (`qword_14876EAF0`, 1840 bytes) so Eye 0 and Eye 1
    // each reproject against their OWN previous-frame asymmetric viewport!
    st.sr_swapped = false;
    if (mask & 0x48) != 0 && st.sr_prev_vp_ok {
        let sr_vp_ptr = (base + RVA_SR_PREV_VIEWPORT) as *mut u8;
        unsafe {
            // Pass 0 just wrote Eye 0's current viewport into `qword_14876EAF0` -> save as Eye 0!
            core::ptr::copy_nonoverlapping(
                sr_vp_ptr,
                st.sr_prev_vp[0].as_mut_ptr(),
                GRC_VIEWPORT_SIZE,
            );
            st.sr_vp_valid[0] = true;
            if st.sr_vp_valid[1] {
                // Load Eye 1's saved previous-frame viewport!
                core::ptr::copy_nonoverlapping(
                    st.sr_prev_vp[1].as_ptr(),
                    sr_vp_ptr,
                    GRC_VIEWPORT_SIZE,
                );
            }
            st.sr_swapped = true;
        }
    }

    // Swap `indirect_diffuse_lighting` (`sub_143566BE0`) saved `prev_gEyeX/Y/Z` (`0x0876_A820`, 48 bytes)
    // so Eye 0 and Eye 1 each reproject RTGI diffuse history with their OWN asymmetric eye rays!
    st.ind_diff_eye_swapped = false;
    if (mask & 0x02) != 0 && st.ind_diff_prev_eye_ok {
        let p = (base + RVA_IND_DIFF_PREV_EYE) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                p,
                st.ind_diff_prev_eye[0].as_mut_ptr(),
                IND_DIFF_PREV_EYE_SIZE,
            );
            st.ind_diff_eye_valid[0] = true;
            if st.ind_diff_eye_valid[1] {
                core::ptr::copy_nonoverlapping(
                    st.ind_diff_prev_eye[1].as_ptr(),
                    p,
                    IND_DIFF_PREV_EYE_SIZE,
                );
            }
            st.ind_diff_eye_swapped = true;
        }
    }

    // Swap `indirect_light_probes` (`dl82` -> `sub_143573AD0`) saved `prev_cam_pos` (`0x0876_AA20`, 16 B)
    // and `prev_view`/`prev_proj` (`0x06B4_DE40`, 128 B) so Eye 0 and Eye 1 each compute true
    // per-eye `cameraDelta` and previous-frame probe reprojection with zero `±6.4 cm` cross-eye jump!
    st.ind_probes_cam_swapped = false;
    if (mask & 0x04) != 0 && st.ind_probes_prev_cam_ok && st.ind_probes_prev_vp_ok {
        let pc = (base + RVA_IND_PROBES_PREV_CAM_POS) as *mut u8;
        let pv = (base + RVA_IND_PROBES_PREV_VP) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pc,
                st.ind_probes_prev_cam[0].as_mut_ptr(),
                IND_PROBES_PREV_CAM_POS_SIZE,
            );
            core::ptr::copy_nonoverlapping(
                pv,
                st.ind_probes_prev_vp[0].as_mut_ptr(),
                IND_PROBES_PREV_VP_SIZE,
            );
            st.ind_probes_cam_valid[0] = true;
            if st.ind_probes_cam_valid[1] {
                core::ptr::copy_nonoverlapping(
                    st.ind_probes_prev_cam[1].as_ptr(),
                    pc,
                    IND_PROBES_PREV_CAM_POS_SIZE,
                );
                core::ptr::copy_nonoverlapping(
                    st.ind_probes_prev_vp[1].as_ptr(),
                    pv,
                    IND_PROBES_PREV_VP_SIZE,
                );
            }
            st.ind_probes_cam_swapped = true;
        }
    }

    // Swap `dl36` Volumetrics (`sub_14545BFA0`) saved `prevCamPos` (`0x0849_BC50`, 16 B) &
    // `prevView/prevProj` (`0x06AD_D850`, 128 B) so fog/clouds/headlight froxels reproject per eye!
    st.vol_cam_swapped = false;
    if (mask & 0x200) != 0 && st.vol_prev_cam_ok && st.vol_prev_vp_ok {
        let pc = (base + RVA_VOL_PREV_CAM_POS) as *mut u8;
        let pv = (base + RVA_VOL_PREV_VP) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pc,
                st.vol_prev_cam[0].as_mut_ptr(),
                VOL_PREV_CAM_POS_SIZE,
            );
            core::ptr::copy_nonoverlapping(pv, st.vol_prev_vp[0].as_mut_ptr(), VOL_PREV_VP_SIZE);
            st.vol_cam_valid[0] = true;
            if st.vol_cam_valid[1] {
                core::ptr::copy_nonoverlapping(
                    st.vol_prev_cam[1].as_ptr(),
                    pc,
                    VOL_PREV_CAM_POS_SIZE,
                );
                core::ptr::copy_nonoverlapping(st.vol_prev_vp[1].as_ptr(), pv, VOL_PREV_VP_SIZE);
            }
            // Step `dword_14849BC60` (`(seq + 1) & 7`) back by 1 before Pass 1 so Pass 1's
            // `sub_14545BFA0` increments to the EXACT same 8-phase froxel jitter index as Pass 0,
            // cycling through all 8 phases per eye instead of splitting odd/even across eyes!
            let jseq = (base + RVA_VOL_JITTER_SEQ) as *mut u32;
            let cur_seq = jseq.read_volatile();
            jseq.write_volatile(cur_seq.wrapping_sub(1) & 7);
            st.vol_cam_swapped = true;
        }
    }

    // Step `dl11` water temporal noise seed (`dword_147B99EB0`, `(seed + 1) & 0xFFFF` in `sub_142915030`)
    // back by 1 before Pass 1 so Eye 0 and Eye 1 get identical ocean wave/foam/specular phase (Item #10)!
    if (mask & 0x800) != 0 && st.water_seed_ok {
        unsafe {
            let wseed = (base + RVA_WATER_TEMPORAL_SEED) as *mut u32;
            let cur = wseed.read_volatile();
            wseed.write_volatile(cur.wrapping_sub(1) & 0xFFFF);
        }
    }

    // Swap `deferred_tiled` (`sub_1416C8260`) 40-byte local-light temporal SwissTable + parity
    // (`0x0876_9DA0..0x0876_9DC8`) so Pass 0 & Pass 1 never double-flip `dword_148769DC0` or
    // cross-feed Eye-0 `prev_light_index` into Eye-1 local-light RT shadow temporal masks!
    st.local_light_swiss_swapped = false;
    if (mask & 0x10) != 0 && st.local_light_swiss_ok {
        let lp = (base + RVA_LOCAL_LIGHT_SWISS) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                lp,
                st.local_light_swiss[0].as_mut_ptr(),
                LOCAL_LIGHT_SWISS_SIZE,
            );
            core::ptr::copy_nonoverlapping(
                st.local_light_swiss[1].as_ptr(),
                lp,
                LOCAL_LIGHT_SWISS_SIZE,
            );
            st.local_light_swiss_swapped = true;
        }
    }

    // Swap `dl01` `qword_1476B8FF0[2]` parity (`0x076B_9000`, 2 B; flipped per pass by `sub_1425EE910`)
    // & `dl15` `dword_147B97C00` `prev_fov` (`0x07B9_7C00`, 4 B; `+4..+6` indices flip 1x/VR-frame in `0x1404281D0`).
    st.dl01_8ff0_swapped = false;
    if (mask & 0x20) != 0 && st.dl01_8ff0_parity_ok {
        let pp = (base + RVA_DL01_8FF0_PARITY) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pp,
                st.dl01_8ff0_parity[0].as_mut_ptr(),
                DL01_8FF0_PARITY_SIZE,
            );
            st.dl01_8ff0_valid[0] = true;
            if st.dl01_8ff0_valid[1] {
                core::ptr::copy_nonoverlapping(
                    st.dl01_8ff0_parity[1].as_ptr(),
                    pp,
                    DL01_8FF0_PARITY_SIZE,
                );
            }
            st.dl01_8ff0_swapped = true;
        }
    }
    st.dl15_7bf0_swapped = false;
    if (mask & 0x20) != 0 && st.dl15_7bf0_state_ok {
        let sp = (base + RVA_DL15_7BF0_STATE) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                sp,
                st.dl15_7bf0_state[0].as_mut_ptr(),
                DL15_7BF0_STATE_SIZE,
            );
            st.dl15_7bf0_valid[0] = true;
            if st.dl15_7bf0_valid[1] {
                core::ptr::copy_nonoverlapping(
                    st.dl15_7bf0_state[1].as_ptr(),
                    sp,
                    DL15_7BF0_STATE_SIZE,
                );
            }
            st.dl15_7bf0_swapped = true;
        }
    }

    // Per-eye camera-relative portal planes (`qword_148406428`, 20 B/portal, Bug #2 fix):
    // Always active in Dual-Pass Stereo (even if `disabled temporal mask`) so Pass 1 shaders
    // (`cs_151`, etc.) evaluate portal plane side tests relative to `EyePos[1]` with 0.000 mm error!
    if PORTAL_PLANES_EYE1_POPULATED.load(Ordering::Acquire) {
        let p1_portal = PORTAL_PLANES_EYE1_TWIN.load(Ordering::Acquire);
        if p1_portal >= 0x10000 && is_committed_readable(base + RVA_LOCKBUF_PORTAL_PLANES, 8) {
            let portal_slot = base + RVA_LOCKBUF_PORTAL_PLANES;
            let p0_portal = unsafe { *(portal_slot as *const usize) };
            if p0_portal >= 0x10000 && p0_portal != p1_portal {
                unsafe { (portal_slot as *mut usize).write_volatile(p1_portal) };
                st.active_swaps.push(CloneEntry {
                    slot_addr: portal_slot,
                    p0: p0_portal,
                    p1: p1_portal,
                });
                stats.swapped += 1;
            }
        }
    }

    // Isolate the 2 per-eye 2-slot `LockBuffer` CPU->GPU rings (`0x400`):
    // 1. `qword_148FDC530` (`dl01` `deferred_tiled` local lights, `384 × 512 B`)
    // 2. `ymmword_147B9A098` (`dl11` `water_shading_surface_detail`, `128 × 152 B`)
    st.lockbuf_water_swapped = false;
    if (mask & 0x400) != 0 && st.lockbuf_slots_ok {
        let init_lb: InitLockBufFn = unsafe { core::mem::transmute(base + RVA_INIT_LOCK_BUF) };
        let lights_slot = base + RVA_LOCKBUF_DL01_LOCAL_LIGHTS;
        let p0_lights = unsafe { *(lights_slot as *const usize) };
        if p0_lights >= 0x10000 {
            if st.lockbuf_lights_twin == 0 && !st.lockbuf_lights_tried {
                st.lockbuf_lights_tried = true;
                let bx = Box::new(AlignedLockBuf([0u8; LOCKBUF_STRUCT_SIZE]));
                let ptr = Box::into_raw(bx) as usize;
                let ok = unsafe { init_lb(ptr, 0, 384, 512, 1, 0, 8, 45, 0) };
                let s0 = unsafe { *(ptr as *const usize) };
                let s1 = unsafe { *((ptr + 8) as *const usize) };
                if ok != 0 && s0 >= 0x10000 && s1 >= 0x10000 {
                    st.lockbuf_lights_twin = ptr;
                    stats.new_bufs += 2;
                    vlog!(
                        "[stereo-temporal] allocated Eye-1 twin LockBuffer for dl01 local lights \
                         (qword_148FDC530): ptr={ptr:#x} slots=({s0:#x},{s1:#x})"
                    );
                } else {
                    vlog!(
                        "[stereo-temporal] WARN dl01 local-lights LockBuffer twin init failed (ok={ok})"
                    );
                }
            }
            if st.lockbuf_lights_twin >= 0x10000 {
                let p1 = st.lockbuf_lights_twin;
                unsafe { (lights_slot as *mut usize).write_volatile(p1) };
                st.active_swaps.push(CloneEntry {
                    slot_addr: lights_slot,
                    p0: p0_lights,
                    p1,
                });
                stats.swapped += 1;
            }
        }

        let water_addr = base + RVA_LOCKBUF_DL11_WATER_DETAIL;
        let p0_w0 = unsafe { *(water_addr as *const usize) };
        if p0_w0 >= 0x10000 {
            if !st.lockbuf_water_ready && !st.lockbuf_water_tried {
                st.lockbuf_water_tried = true;
                let mut twin = AlignedLockBuf([0u8; LOCKBUF_STRUCT_SIZE]);
                let ok =
                    unsafe { init_lb(twin.0.as_mut_ptr() as usize, 0, 128, 152, 2, 0, 8, 45, 0) };
                let s0 = unsafe { *(twin.0.as_ptr() as *const usize) };
                let s1 = unsafe { *(twin.0.as_ptr().add(8) as *const usize) };
                if ok != 0 && s0 >= 0x10000 && s1 >= 0x10000 {
                    st.lockbuf_water_twin_hdr = twin.0;
                    st.lockbuf_water_ready = true;
                    stats.new_bufs += 2;
                    vlog!(
                        "[stereo-temporal] allocated Eye-1 twin LockBuffer for dl11 water detail \
                         (ymmword_147B9A098): slots=({s0:#x},{s1:#x})"
                    );
                } else {
                    vlog!(
                        "[stereo-temporal] WARN dl11 water LockBuffer twin init failed (ok={ok})"
                    );
                }
            }
            if st.lockbuf_water_ready {
                let wp = water_addr as *mut u8;
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        wp,
                        st.lockbuf_water_eye0_hdr.as_mut_ptr(),
                        LOCKBUF_STRUCT_SIZE,
                    );
                    core::ptr::copy_nonoverlapping(
                        st.lockbuf_water_twin_hdr.as_ptr(),
                        wp,
                        LOCKBUF_STRUCT_SIZE,
                    );
                }
                st.lockbuf_water_swapped = true;
                stats.swapped += 1;
            }
        }
    }

    let created_any = stats.new_rts
        + stats.new_bufs
        + stats.new_tex_uavs
        + stats.new_tex_srvs
        + stats.new_buf_uavs
        + stats.new_buf_srvs
        > 0;
    if st.log_count < 3 || created_any {
        let (rec_rts, rec_bufs, rec_views) = {
            let rec = recorder().lock().unwrap_or_else(|e| e.into_inner());
            (rec.rts.len(), rec.bufs.len(), rec.views.len())
        };
        st.log_count += 1;
        vlog!(
            "[stereo-temporal] eye1 active (mask={:#x} slots={}/{} swapped={} missed={} sr_vp={} | \
             new: rt={} buf={} tex_uav={} tex_srv={} buf_uav={} buf_srv={} | rec: rt={} buf={} view={})",
            mask,
            non_null_slots,
            total_slots,
            stats.swapped,
            stats.missed,
            st.sr_swapped,
            stats.new_rts,
            stats.new_bufs,
            stats.new_tex_uavs,
            stats.new_tex_srvs,
            stats.new_buf_uavs,
            stats.new_buf_srvs,
            rec_rts,
            rec_bufs,
            rec_views,
        );
        if !missed_samples.is_empty() {
            vlog!(
                "[stereo-temporal] missed sample (rva, ptr): {:x?}",
                missed_samples
            );
        }
    }

    Eye1TemporalGuard { base, active: true }
}

/// Restores all Eye-0 temporal ping-pong slots & `sr_denoising` `PrevViewport` immediately after
/// Pass 1 finishes.
unsafe fn restore_eye0(base: usize) {
    let mut st = swap_state().lock().unwrap_or_else(|e| e.into_inner());
    for entry in st.active_swaps.drain(..) {
        // Only restore if the game didn't unexpectedly destroy/zero the slot mid-pass.
        let cur = unsafe { *(entry.slot_addr as *const usize) };
        if cur == entry.p1 {
            unsafe { (entry.slot_addr as *mut usize).write_volatile(entry.p0) };
        }
    }
    if st.sr_swapped && st.sr_prev_vp_ok {
        let sr_vp_ptr = (base + RVA_SR_PREV_VIEWPORT) as *mut u8;
        unsafe {
            // Pass 1 just wrote Eye 1's current viewport into `qword_14876EAF0` -> save as Eye 1!
            core::ptr::copy_nonoverlapping(
                sr_vp_ptr,
                st.sr_prev_vp[1].as_mut_ptr(),
                GRC_VIEWPORT_SIZE,
            );
            st.sr_vp_valid[1] = true;
            // Restore Eye 0's current viewport so Frame N+1 Pass 0 reprojects against Eye 0!
            if st.sr_vp_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.sr_prev_vp[0].as_ptr(),
                    sr_vp_ptr,
                    GRC_VIEWPORT_SIZE,
                );
            }
        }
        st.sr_swapped = false;
    }
    if st.ind_diff_eye_swapped && st.ind_diff_prev_eye_ok {
        let p = (base + RVA_IND_DIFF_PREV_EYE) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                p,
                st.ind_diff_prev_eye[1].as_mut_ptr(),
                IND_DIFF_PREV_EYE_SIZE,
            );
            st.ind_diff_eye_valid[1] = true;
            if st.ind_diff_eye_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.ind_diff_prev_eye[0].as_ptr(),
                    p,
                    IND_DIFF_PREV_EYE_SIZE,
                );
            }
        }
        st.ind_diff_eye_swapped = false;
    }
    if st.ind_probes_cam_swapped && st.ind_probes_prev_cam_ok && st.ind_probes_prev_vp_ok {
        let pc = (base + RVA_IND_PROBES_PREV_CAM_POS) as *mut u8;
        let pv = (base + RVA_IND_PROBES_PREV_VP) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pc,
                st.ind_probes_prev_cam[1].as_mut_ptr(),
                IND_PROBES_PREV_CAM_POS_SIZE,
            );
            core::ptr::copy_nonoverlapping(
                pv,
                st.ind_probes_prev_vp[1].as_mut_ptr(),
                IND_PROBES_PREV_VP_SIZE,
            );
            st.ind_probes_cam_valid[1] = true;
            if st.ind_probes_cam_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.ind_probes_prev_cam[0].as_ptr(),
                    pc,
                    IND_PROBES_PREV_CAM_POS_SIZE,
                );
                core::ptr::copy_nonoverlapping(
                    st.ind_probes_prev_vp[0].as_ptr(),
                    pv,
                    IND_PROBES_PREV_VP_SIZE,
                );
            }
        }
        st.ind_probes_cam_swapped = false;
    }
    if st.vol_cam_swapped && st.vol_prev_cam_ok && st.vol_prev_vp_ok {
        let pc = (base + RVA_VOL_PREV_CAM_POS) as *mut u8;
        let pv = (base + RVA_VOL_PREV_VP) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pc,
                st.vol_prev_cam[1].as_mut_ptr(),
                VOL_PREV_CAM_POS_SIZE,
            );
            core::ptr::copy_nonoverlapping(pv, st.vol_prev_vp[1].as_mut_ptr(), VOL_PREV_VP_SIZE);
            st.vol_cam_valid[1] = true;
            if st.vol_cam_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.vol_prev_cam[0].as_ptr(),
                    pc,
                    VOL_PREV_CAM_POS_SIZE,
                );
                core::ptr::copy_nonoverlapping(st.vol_prev_vp[0].as_ptr(), pv, VOL_PREV_VP_SIZE);
            }
        }
        st.vol_cam_swapped = false;
    }
    if st.local_light_swiss_swapped && st.local_light_swiss_ok {
        let lp = (base + RVA_LOCAL_LIGHT_SWISS) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                lp,
                st.local_light_swiss[1].as_mut_ptr(),
                LOCAL_LIGHT_SWISS_SIZE,
            );
            core::ptr::copy_nonoverlapping(
                st.local_light_swiss[0].as_ptr(),
                lp,
                LOCAL_LIGHT_SWISS_SIZE,
            );
        }
        st.local_light_swiss_swapped = false;
    }
    if st.dl01_8ff0_swapped && st.dl01_8ff0_parity_ok {
        let pp = (base + RVA_DL01_8FF0_PARITY) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                pp,
                st.dl01_8ff0_parity[1].as_mut_ptr(),
                DL01_8FF0_PARITY_SIZE,
            );
            st.dl01_8ff0_valid[1] = true;
            if st.dl01_8ff0_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.dl01_8ff0_parity[0].as_ptr(),
                    pp,
                    DL01_8FF0_PARITY_SIZE,
                );
            }
        }
        st.dl01_8ff0_swapped = false;
    }
    if st.dl15_7bf0_swapped && st.dl15_7bf0_state_ok {
        let sp = (base + RVA_DL15_7BF0_STATE) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                sp,
                st.dl15_7bf0_state[1].as_mut_ptr(),
                DL15_7BF0_STATE_SIZE,
            );
            st.dl15_7bf0_valid[1] = true;
            if st.dl15_7bf0_valid[0] {
                core::ptr::copy_nonoverlapping(
                    st.dl15_7bf0_state[0].as_ptr(),
                    sp,
                    DL15_7BF0_STATE_SIZE,
                );
            }
        }
        st.dl15_7bf0_swapped = false;
    }
    if st.lockbuf_water_swapped && st.lockbuf_slots_ok {
        let wp = (base + RVA_LOCKBUF_DL11_WATER_DETAIL) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                wp,
                st.lockbuf_water_twin_hdr.as_mut_ptr(),
                LOCKBUF_STRUCT_SIZE,
            );
            core::ptr::copy_nonoverlapping(
                st.lockbuf_water_eye0_hdr.as_ptr(),
                wp,
                LOCKBUF_STRUCT_SIZE,
            );
        }
        st.lockbuf_water_swapped = false;
    }
}
