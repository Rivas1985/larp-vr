//! Opt-in isolated projection experiment. Latch gaze at title present boundaries.
//! Store the current and history strip origins together so readers cannot tear.
use crate::host::HostList;
use std::sync::{
    OnceLock,
    atomic::{AtomicU8, AtomicUsize, Ordering::*},
};
use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;
use windows::Win32::{Foundation::RECT, Graphics::Direct3D12::D3D12_VIEWPORT};
static GROUPED_MESH: AtomicUsize = AtomicUsize::new(0);
static BROADCAST: AtomicUsize = AtomicUsize::new(0);
static MESH: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn columns() -> bool {
    static COLUMNS: OnceLock<bool> = OnceLock::new();
    *COLUMNS.get_or_init(|| std::env::var("LARP_MR_COLUMNS").as_deref() == Ok("1"))
        && fast_enabled()
}

// Keep explicit scale overrides on the established half-rate path.
// A wider than 2:1 resolve can overflow the AFW jitter range.
pub(crate) fn logical_axis(n:u32,pct:u32,rate:u32) -> Option<u32> {
    Some(Strip::new(n,pct,rate)?.extent[1] as u32)
}
pub(crate) fn column_rate(pct: u32) -> u32 {
    if std::env::var("LARP_MR_OUTER").as_deref() == Ok("3") { return 3; }
    if pct >= 35 && std::env::var_os("LARP_MR_CENTER").is_none()
        && std::env::var("LARP_MR_MATCH_CENTER").as_deref() == Ok("1")
        && std::env::var("LARP_MR_OUTER").as_deref() == Ok("1")
    { 1 } else { 2 }
}

// Match the prior central density while trading packed width for height.
pub(crate) fn column_size(base: (i32, i32), display: (i32, i32), pct: u32, stock: bool, outer: u32) -> (i32, i32) {
    let reference = if stock { 4 } else { 3 };
    let [Some(x), Some(y)] = [base.0, base.1].map(|n| Strip::new(n as u32, pct, reference)) else {
        return base;
    };
    if !(1..=3).contains(&outer) { return base; }
    let density = (outer * (100 - pct) + 4 * pct) as f32 / 400.;
    let mut width = ((x.extent[1] * density / 16.).ceil() as i32) * 16;
    if Strip::new(width as u32, pct, outer)
        .is_some_and(|full| full.edge[2] - full.edge[1] < x.edge[2] - x.edge[1])
    {
        width += 16;
    }
    let mut height = ((y.extent[1] / 16.).ceil() as i32) * 16;
    // Identity Y still aligns the Cheeky crop to two four-pixel edges.
    if Strip::new(height as u32, pct, 4)
        .is_some_and(|full| full.edge[2] - full.edge[1] < y.edge[2] - y.edge[1])
    {
        height += 16;
    }
    if width > display.0 || height > display.1 || width < 320 || height < 320 {
        return base;
    }
    (width, height)
}
pub(crate) fn fast_enabled() -> bool {
    static FAST: OnceLock<bool> = OnceLock::new();
    *FAST.get_or_init(|| std::env::var("LARP_MR_FAST").as_deref() == Ok("1")) && active()
}
static DEPTH: AtomicUsize = AtomicUsize::new(0);
static OFFSETS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn tracked() -> bool {
    static TRACK: OnceLock<bool> = OnceLock::new();
    *TRACK.get_or_init(|| std::env::var("LARP_MR_GAZE").as_deref() == Ok("1"))
}
pub(crate) fn present() {
    if MAP.get().is_none() || !tracked() {
        return;
    }
    let (uv, live) = super::eye_gaze_uv();
    let prior = OFFSETS.load(Acquire) as u32;
    // Keep the center within the conservative broadcast bounds. Quantize
    // to 1/64 screen increments and move by at most one increment per frame.
    let mut next = 0u32;
    for i in 0..2 {
        let target = if live && uv[i].is_finite() {
            ((uv[i] - 0.5) * 64.).round().clamp(-8., 8.) as i16
        } else {
            0
        };
        let old = (prior >> (16 * i)) as i16;
        let new = old + (target - old).clamp(-1, 1);
        next |= (new as u16 as u32) << (16 * i);
    }
    OFFSETS.store((u64::from(prior) << 32) | u64::from(next), Release);
    if next != prior {
        static MOVES: AtomicUsize = AtomicUsize::new(0);
        if MOVES.fetch_add(1, Relaxed) % 300 == 0 {
            super::log_msg(&format!(
                "MR gaze live={live} grid=({},{})",
                next as i16,
                (next >> 16) as i16
            ));
        }
    }
}
fn current() -> Option<[Strip; 2]> {
    let mut map = *MAP.get()?;
    let offsets = OFFSETS.load(Acquire);
    if offsets != 0 {
        for (i, s) in map.iter_mut().enumerate() {
            *s = s.shift(
                (offsets >> (i * 16)) as i16,
                (offsets >> (32 + i * 16)) as i16,
            );
        }
    }
    Some(map)
}
static MAP: OnceLock<[Strip; 2]> = OnceLock::new();
// Compute constants follow the current G-buffer. Resolving the main scene
// must survive intervening auxiliary passes until the matching DLSS call.
const PENDING: u8 = 1;
const PROJECTED_PASS: u8 = 2;
static SCENE: AtomicU8 = AtomicU8::new(0);

fn resume_scene(state: &AtomicU8) {
    let _ = state.compare_exchange(PENDING, PENDING | PROJECTED_PASS, AcqRel, Acquire);
}

fn take_scene(state: &AtomicU8, main: Option<[u32; 2]>, packed: [u32; 2]) -> bool {
    main == Some(packed) && state.swap(0, AcqRel) & PENDING != 0
}

#[test]
fn auxiliary_pass_preserves_only_main_resolve() {
    let state = AtomicU8::new(PENDING | PROJECTED_PASS);
    let main = [1152, 2064];
    state.fetch_and(PENDING, AcqRel);
    assert_eq!(state.load(Acquire), PENDING);
    assert!(!take_scene(&state, Some(main), [1024, 1024]));
    resume_scene(&state);
    assert_eq!(state.load(Acquire), PENDING | PROJECTED_PASS);
    assert!(take_scene(&state, Some(main), main));
    resume_scene(&state);
    assert_eq!(state.load(Acquire), 0);
    assert!(!take_scene(&state, Some(main), main));
}
static CALLS: AtomicUsize = AtomicUsize::new(0);
static SKIP: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn active() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LARP_MR_LAB").as_deref() == Ok("1")) && super::active()
}
// The guest store analysis conservatively includes indirect branches.
// DXC disassembly of these unmodified host vertex shaders showed only
// storeOutput. Never extend this exception to replacements or image writes.
pub(crate) fn output_only_vertex(hash: &str) -> bool {
    matches!(
        hash,
        "2ce772544976cd7a"
            | "39936c25c221af47"
            | "531722868851e35a"
            | "5d3a25d932263bb7"
            | "620d8548dbce8898"
            | "67af147c69986fd1"
            | "861bd1a467a31f9b"
            | "9453de2c1f865e27"
            | "a2f648245d70a85c"
            | "afad629131a4d329"
            | "b1c7b63699659817"
            | "be8f89e067461577"
            | "c613c57de497a7a3"
            | "d91fdb5004fdadf1"
            | "ea44aeafa5b7e1aa"
    )
}
pub(crate) fn screen_pass(count: u32, targets: usize, vs: Option<&str>, ps: Option<&str>) -> bool {
    matches!((count, targets, vs, ps),
        (3, 6, Some("58c9487ae46facf1"), None)
        | (6, 6, Some("b1c7b63699659817"), None)
        | (3, 1, Some("4adcfeaa24ae6450"), Some("9ab96b7a002d6ac8"))
        | (3, 1, Some("e2d6ef45c2cec159"), Some("00ae3e9b98a0ae26"))
        | (3, 0, Some("afad629131a4d329" | "be8f89e067461577"), None)
        | (3, 6, Some("620d8548dbce8898"), Some("4af5fbd951bb410a"))
        | (3, 0, Some("c613c57de497a7a3"), Some("f3860f1588999479"))
        | (6, 1, Some("cc6fad3e96a90a14"), Some("5afa4ba534cd6ba7")))
}

#[test]
fn screen_pass_requires_matching_layout_and_shaders() {
    let vs = Some("c613c57de497a7a3");
    let ps = Some("f3860f1588999479");
    assert!(screen_pass(3, 0, vs, ps));
    assert!(!screen_pass(6, 0, vs, ps));
    assert!(!screen_pass(3, 1, vs, ps));
    assert!(!screen_pass(3, 0, vs, None));
    assert!(!screen_pass(3, 0, None, ps));
}

pub(crate) fn matches_depth(depth: usize) -> bool {
    depth != 0 && depth == DEPTH.load(Acquire)
}
// A menu or a resolution switch may dispatch DLSS without issuing any
// scene draws. Never unproject its linear buffers with a previous scene map.
pub(crate) fn consume_scene(packed: [u32; 2]) -> bool {
    let main = MAP.get().map(|m| m.map(|a| a.edge[3] as u32));
    take_scene(&SCENE, main, packed)
}
pub(crate) fn seen() -> bool {
    SCENE.load(Acquire) & PROJECTED_PASS != 0
}
#[derive(Clone, Copy, Debug)]
struct Strip {
    edge: [i32; 4],
    origin: [f32; 3],
    extent: [f32; 3],
    description: u32,
    starts: u32,
}
impl Strip {
    fn new(n: u32, pct: u32, outer: u32) -> Option<Self> {
        if n < 320
            || n > 6144
            || n % 16 != 0
            || !(20..=85).contains(&pct)
            || !(1..=4).contains(&outer)
        {
            return None;
        }
        // Three affine regions. Solve packed = center + 2 * outer*side/4
        // with an integer number of four-pixel units in each outer strip.
        // Keep the central strip aligned to groups of four even at 3/4 density.
        let alignment = if outer % 2 != 0 { 2 } else { 1 };
        let denom = alignment * (2 * outer * (100 - pct) + 8 * pct);
        let units = ((n * (100 - pct) + denom / 2) / denom) * alignment;
        let side = units * outer;
        let center = n - 2 * side;
        let logical = center + 8 * units;
        if units == 0 || center % 4 != 0 || logical >= 16384 {
            return None;
        }
        let edge = [0, side as i32, (n - side) as i32, n as i32];
        let origin = [
            0.,
            side as f32 - (4 * units) as f32,
            n as f32 - (logical * outer) as f32 / 4.,
        ];
        let extent = [
            (logical * outer) as f32 / 4.,
            logical as f32,
            (logical * outer) as f32 / 4.,
        ];
        Some(Self {
            edge,
            origin,
            extent,
            description: 0xd0000000
                | (logical / 4)
                | ((center / 4) << 12)
                | (3 << 24)
                | ((outer - 1) << 26),
            starts: 0xb3000000 | units | (units << 12),
        })
    }
    fn shift(mut self, offset: i16, previous: i16) -> Self {
        let units = (self.starts & 4095) as i32;
        let rate = 1 + ((self.description >> 26) & 3) as i32;
        let logical = (self.description & 4095) as i32;
        let start = |o: i16| {
            let delta = (logical * o as i32 / 64).clamp(1 - units, units - 1);
            // Preserve 2x2 hair visibility mask parity when gaze moves the
            // center. The previous frame must use the identical quantizer.
            units + if rate % 2 == 1 { delta / 2 * 2 } else { delta }
        };
        let cur = start(offset);
        let side = cur * rate;
        self.edge[2] += side - self.edge[1];
        self.edge[1] = side;
        self.origin[1] = (side - 4 * cur) as f32;
        self.starts = 0xb3000000 | cur as u32 | ((start(previous) as u32) << 12);
        self
    }
    fn clip(self, i: usize, lo: i32, hi: i32) -> (i32, i32) {
        let f = |x: i32| {
            (self.origin[i] + x as f32 * self.extent[i] / self.edge[3] as f32).round() as i32
        };
        (self.edge[i].max(f(lo)), self.edge[i + 1].min(f(hi)))
    }
}
pub(crate) fn observe(slots: &[(usize, u32)], depth: usize, complete: bool) {
    if !active()
        || !complete
        || depth == 0
        || slots.len() != 6
        || !slots.iter().map(|s| s.1).eq([29, 28, 28, 28, 34, 28])
    {
        return;
    }
    if crate::dlss::upscaler() != crate::dlss::DLSS
        || !(20..=85).contains(&super::active_foveated_dlss_pct())
    {
        DEPTH.store(0, Release);
        return;
    }
    let Some(tex) = crate::resource::host_resource(slots[0].0 as crate::object::This) else {
        return;
    };
    let d = unsafe { tex.GetDesc() };
    let size = [d.Width as u32, d.Height];
    let pct = super::active_foveated_dlss_pct();
    let outer = std::env::var("LARP_MR_OUTER")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let outer = if outer == 1 {
        if columns() { column_rate(pct) } else { 2 }
    } else { outer };
    let [Some(x), Some(y)] = [
        Strip::new(size[0], pct, outer),
        Strip::new(size[1], pct, if columns() { 4 } else { outer }),
    ] else {
        return;
    };
    let map=MAP.get_or_init(||{
    super::log_msg(&format!("MR lab observed packed {size:?}, logical {}x{}, center {pct}% outer {outer}/4 depth={depth:x}",x.extent[1],y.extent[1]));
    [x,y]
 });
    if size == map.map(|s| s.edge[3] as u32) {
        if DEPTH.swap(depth, AcqRel) == depth && SCENE.load(Acquire) == PENDING {
            resume_scene(&SCENE);
        }
    } else {
        // Raster already checks both the main DSV and viewport.
        SCENE.fetch_and(PENDING, AcqRel);
    }
}
pub(crate) fn words() -> [u32; 4] {
    current().map_or([0; 4], |[x, y]| {
        [x.description, y.description, x.starts, y.starts]
    })
}
pub(crate) fn bind(hash: &str, values: &mut [u32]) {
    if !seen() {
        return;
    }
    let n = match hash {
        "c4183d3cbee28e8e" if values.len() == 12 => 0,
        "e4a9f58e3acfcf7b" if values.len() == 12 => 1,
        "191ecaed66eea3b1" if values.len() == 8 => 2,
        "34fb51b8a0312e82" if values.len() == 8 => 3,
        "2dc364df5d3278b8" if values.len() == 8 => 4,
        "940c2635dc1312f4" if values.len() == 8 => 5,
        "f0c91b4d2578f5bf" if values.len() == 8 => 6,
        "f22a76fcb967ee59" if values.len() >= 12 => 7,
        _ => return,
    };
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if SAID.fetch_or(1 << n, Relaxed) & (1 << n) == 0 {
        super::log_msg(&format!("MR lab compute {hash} projection constants"));
    }
    values[..4].copy_from_slice(&words());
    if n == 3 {
        values[6] = if crate::dlss::mr_mixed_motion() {
            0x4d495845
        } else {
            0
        };
    }
}
fn half_view(mut axis: Strip) -> Strip {
    // Scale the exact scene map rather than independently rounding the
    // reduced viewport. Keep the full-size packed metadata unchanged.
    axis.edge = axis.edge.map(|n| n / 2);
    axis.origin = axis.origin.map(|x| x * 0.5);
    axis.extent = axis.extent.map(|x| x * 0.5);
    axis
}

#[test]
fn reduced_scene_keeps_hair_quad_phase_and_tile_coverage() {
    for rate in 1..=4 {
        for gaze in -8..=8 {
            let full = Strip::new(1872, 35, rate).unwrap().shift(gaze, -gaze);
            let half = half_view(full);
            assert_eq!(half.edge.map(|x| x * 2), full.edge);
            assert_eq!(half.description, full.description);
            for i in 0..3 {
                assert_eq!(half.clip(i, 0, 936), (half.edge[i], half.edge[i+1]));
                assert_eq!(half.origin[i] * 2., full.origin[i]);
                assert_eq!(half.extent[i] * 2., full.extent[i]);
            }
        }
    }
}

pub(crate) fn raster(
    list: &HostList,
    views: &[D3D12_VIEWPORT],
    rects: &[RECT],
    depth: usize,
    fast: Option<(&ID3D12PipelineState, &ID3D12PipelineState)>,
    mesh: bool,
    half_scene: bool,
    strands: bool,
    single_draw_only: bool,
    mut draw: impl FnMut(),
) {
    if depth == 0 || DEPTH.load(Acquire) != depth {
        return draw();
    }
    let Some([x, y]) = current() else {
        return draw();
    };
    let ([v], [s]) = (views, rects) else {
        SKIP.fetch_add(1, Relaxed);
        return draw();
    };
    let reduced = half_scene && v.Width * 2. == x.edge[3] as f32
        && v.Height * 2. == y.edge[3] as f32;
    let [x, y] = if reduced { [half_view(x), half_view(y)] } else { [x, y] };
    if v.TopLeftX != 0.
        || v.TopLeftY != 0.
        || v.Width != x.edge[3] as f32
        || v.Height != y.edge[3] as f32
    {
        if SKIP.fetch_add(1, Relaxed) < 4 {
            super::log_msg(&format!("MR lab skip viewport {v:?}"));
        }
        return draw();
    }
    if reduced || strands {
        static PROBED: AtomicU8 = AtomicU8::new(0);
        let bit = if reduced { 1 } else { 2 };
        if PROBED.fetch_or(bit, Relaxed) & bit == 0 {
            super::log_msg(&format!("MR visibility strands={strands} reduced={reduced} viewport={}x{}", v.Width, v.Height));
        }
    }
    let count = CALLS.fetch_add(1, Relaxed);
    if mesh {
        MESH.fetch_add(1, Relaxed);
    }
    if count % 100000 == 0 {
        super::log_msg(&format!(
            "MR broadcast={} mesh={} grouped_mesh={} total={count}",
            BROADCAST.load(Relaxed),
            MESH.load(Relaxed),
            GROUPED_MESH.load(Relaxed)
        ));
        super::log_msg(&format!(
            "MR lab raster draw {count}, skipped {} scissor={s:?}",
            SKIP.load(Relaxed)
        ));
    }
    SCENE.store(PENDING | PROJECTED_PASS, Release);
    // The fast geometry shader addresses viewports by fixed bit number.
    // Empty scissor slots cannot be compacted. Retain the variant through
    // execution and restore the original PSO to keep the binding cache valid.
    if let Some((variant, original)) = fast.filter(|_| {
        mesh || [x, y].iter().all(|m| {
            let fraction = ((m.description >> 12) & 4095) as f32 / (m.description & 4095) as f32;
            let target = super::active_foveated_dlss_pct() as f32 / 100.0;
            ((target - 0.025).max(0.0)..=(target + 0.025).min(1.0)).contains(&fraction)
        })
    }) {
        if single_draw_only {
            // The geometry shader broadcasts after a single vertex pass.
            if mesh { return draw(); }
            static INFO: std::sync::Once = std::sync::Once::new();
            INFO.call_once(||super::log_msg("MR writable vertex projection single draw active"));
        }
        let mut tiles = [*v; 9];
        let mut scissors = [RECT::default(); 9];
        let count = if columns() { 3 } else { 9 };
        for k in 0..count {
            let (i, j) = (k % 3, k / 3);
            let (left, right) = x.clip(i, s.left, s.right);
            let (top, bottom) = if count == 3 {
                (s.top.max(0), s.bottom.min(y.edge[3]))
            } else {
                y.clip(j, s.top, s.bottom)
            };
            tiles[k] = D3D12_VIEWPORT {
                TopLeftX: x.origin[i],
                TopLeftY: y.origin[j],
                Width: x.extent[i],
                Height: y.extent[j],
                ..*v
            };
            if left < right && top < bottom {
                scissors[k] = RECT {
                    left,
                    right,
                    top,
                    bottom,
                };
            }
        }
        list.keep(variant);
        // Each mesh instance selects one of three disjoint viewport/scissor
        // pairs. Original clip positions remain unchanged, including w.
        // The conventional geometry shader addresses every region directly.
        let stride = if mesh { 3 } else { count };
        unsafe {
            list.list.SetPipelineState(variant);
        }
        for (vs, rs) in tiles[..count]
            .chunks_exact(stride)
            .zip(scissors[..count].chunks_exact(stride))
        {
            if rs.iter().all(|r| r.left == r.right) {
                continue;
            }
            unsafe {
                list.list.RSSetViewports(vs);
                list.list.RSSetScissorRects(rs);
            }
            draw();
        }
        unsafe {
            list.list.SetPipelineState(original);
            list.list.RSSetViewports(views);
            list.list.RSSetScissorRects(rects);
        }
        if mesh {
            GROUPED_MESH.fetch_add(1, Relaxed);
        } else {
            BROADCAST.fetch_add(1, Relaxed);
        }
        return;
    }
    if single_draw_only { return draw(); }
    // No list cuts or barriers between the draws. Restore both registers
    // before returning to the cached command translator.
    let rows = if columns() { 1 } else { 3 };
    for j in 0..rows {
        let (top, bottom) = if rows == 1 {
            (s.top.max(0), s.bottom.min(y.edge[3]))
        } else {
            y.clip(j, s.top, s.bottom)
        };
        if bottom <= top {
            continue;
        }
        for i in 0..3 {
            let (left, right) = x.clip(i, s.left, s.right);
            if right <= left {
                continue;
            }
            let tile = D3D12_VIEWPORT {
                TopLeftX: x.origin[i],
                TopLeftY: y.origin[j],
                Width: x.extent[i],
                Height: y.extent[j],
                ..*v
            };
            unsafe {
                list.list.RSSetViewports(&[tile]);
                list.list.RSSetScissorRects(&[RECT {
                    left,
                    right,
                    top,
                    bottom,
                }]);
            }
            draw();
        }
    }
    unsafe {
        list.list.RSSetViewports(views);
        list.list.RSSetScissorRects(rects);
    }
}
#[test]
fn strip_coverage() {
    for n in [1888, 1760, 2176, 2016, 3264, 3024] {
        for density in 2..=4 {
            for pct in 20..=85 {
                let m = Strip::new(n, pct, density).unwrap();
                for i in 0..3 {
                    assert_eq!(m.clip(i, 0, n as i32), (m.edge[i], m.edge[i + 1]));
                    assert!(m.edge[i] < m.edge[i + 1]);
                }
                assert_eq!((m.description & 4095) * 4, m.extent[1] as u32);
                assert_eq!((m.starts & 4095) * density, m.edge[1] as u32);
            }
        }
    }
}

// Center density as a percentage of display resolution. The separate
// peripheral ratio is in quarters of that density, before title alignment.
pub(crate) fn packed_scale(pct: u32) -> Option<f32> {
    static SETTING: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    let (center, outer) = (*SETTING.get_or_init(|| {
        Some((
            std::env::var("LARP_MR_CENTER").ok()?.parse().ok()?,
            std::env::var("LARP_MR_OUTER").ok()?.parse().ok()?,
        ))
    }))?;
    if !(20..=85).contains(&pct) || !(2..=4).contains(&outer) || !(55..=100).contains(&center) {
        return None;
    }
    let scale = (center * (4 * pct + (100 - pct) * outer)) as f32 / 40000.;
    (scale >= 0.5).then_some(scale)
}
#[test]
fn gaze_tiles_and_history_are_aligned() {
    for n in [1888, 1760, 2176, 2016] {
        for rate in 1..=4 {
            let fixed = Strip::new(n, 35, rate).unwrap();
            for offset in -8..=8 {
                let strip = fixed.shift(offset, -offset);
                let a = (strip.starts & 4095) as i32;
                let b = ((strip.starts >> 12) & 4095) as i32;
                assert_eq!(a + b, 2 * (fixed.starts & 4095) as i32);
                assert_eq!(strip.edge[1], a * rate as i32);
                for i in 0..3 {
                    assert_eq!(
                        strip.clip(i, 0, n as i32),
                        (strip.edge[i], strip.edge[i + 1])
                    );
                    assert!(strip.edge[i] < strip.edge[i + 1]);
                }
            }
        }
    }
}

#[test]
fn crossings_reconstruct_the_original_edge_and_depth() {
    // Project a long edge separately in every overlapping viewport.
    // The inverse maps must recover the same edge and the same depth
    // regardless of which tile owns the sample at a boundary.
    for rate in [1, 2, 3, 4] {
        for shift in [-8, 0, 8] {
            let x = Strip::new(1888, 35, rate).unwrap().shift(shift, 0);
            let y = Strip::new(1760, 35, rate).unwrap().shift(-shift, 0);
            for axis in [x, y] {
                for seam in [1, 2] {
                    let edge = axis.edge[seam] as f32;
                    let uv = |i: usize| (edge - axis.origin[i]) / axis.extent[i];
                    assert!((uv(seam) - uv(seam - 1)).abs() < 1e-6);
                }
            }
            for k in 1..1000 {
                let t = k as f32 / 1000.;
                let screen = [0.01 + 0.98 * t, 0.95 - 0.90 * t];
                let recover = |axis: Strip, u: f32| {
                    let mut hit = None;
                    for i in 0..3 {
                        let p = axis.origin[i] + axis.extent[i] * u;
                        if p >= axis.edge[i] as f32 && p < (axis.edge[i + 1] as f32) {
                            assert!(hit.is_none());
                            hit = Some((p - axis.origin[i]) / axis.extent[i]);
                        }
                    }
                    hit.unwrap()
                };
                let tx = (recover(x, screen[0]) - 0.01) / 0.98;
                let ty = (0.95 - recover(y, screen[1])) / 0.90;
                assert!((tx - ty).abs() < 1e-6);
                assert!(((0.9 - 0.8 * tx) - (0.9 - 0.8 * t)).abs() < 1e-6);
            }
        }
    }
}

#[test]
fn columns_preserve_center_and_vertical_positions() {
    let wide = column_size((2224, 2064), (3840, 3552), 35, true, 3);
    assert_eq!(wide, (1872, 2064));
    let strip = Strip::new(wide.0 as u32, 35, 3).unwrap();
    assert_eq!(strip.extent[1], 2236.);
    assert_eq!(strip.edge[2] - strip.edge[1], 780);
    assert_eq!(column_size((1888, 1760), (3264, 3024), 35, true, 2), (1280, 1760));
    let size = column_size((1888, 1760), (3264, 3024), 35, false, 2);
    let narrow = column_size((1888, 1760), (3264, 3024), 35, true, 1);
    let strip = Strip::new(narrow.0 as u32, 35, 1).unwrap();
    assert!(strip.edge[2] - strip.edge[1] >= 660);
    assert!(narrow.0 < 1000 && narrow.1 == 1760);
    assert_eq!(size, (1536, 2128));
    let x = Strip::new(size.0 as u32, 35, 2).unwrap();
    let y = Strip::new(size.1 as u32, 35, 4).unwrap();
    assert!(x.edge[2] - x.edge[1] >= 784);
    assert!(y.edge[2] - y.edge[1] >= 740);
    for row in 0..3 {
        assert_eq!(y.extent[row], 2128.);
        assert_eq!(y.origin[row], 0.);
    }
}

// Lighting uses packed integer texture addresses, but its world position
// must be reconstructed from a camera-plane ray (see tools/mr-lighting).
pub(crate) fn lighting(hash: &str, original: &[u8]) -> Option<(std::sync::Arc<[u8]>, bool)> {
    if !active() || original.len() < 20 { return None; }
    let root = std::path::PathBuf::from(std::env::var_os("LARP_MR_LIGHTS")?);
    let key = std::fs::read(root.join(format!("{hash}.key"))).ok()?;
    let dynamic = match key.get(24..)? {
        b"MR02" => true,
        b"" if columns() && column_rate(35) == 3 && !tracked()
            && super::active_foveated_dlss_pct() == 35 && crate::dlss::upscaler() == crate::dlss::DLSS => false,
        _ => return None,
    };
    if key[..20] != original[..20] || key[20..24] != (original.len() as u32).to_le_bytes() { return None; }
    let bytes = std::fs::read(root.join(format!("{hash}.dxil"))).ok()?;
    if !bytes.starts_with(b"DXBC") || bytes.len() < 32 { return None; }
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Relaxed);
    if n % 50 == 0 { super::log_msg(&format!("MR camera lighting active {} {hash} dynamic={dynamic}", n+1)); }
    Some((bytes.into(), dynamic))
}

// Only MR02 shaders read CB0[0]. The generator checks existing CB0 reads
// before adding camera coordinates. Texture fetches retain packed coordinates.
pub(crate) fn bind_lighting(values: &mut [u32]) {
    if values.len() < 4 { return; }
    let map = if seen() { current() } else { None };
    if let Some(axes) = map {
        static INFO: std::sync::Once = std::sync::Once::new();
        INFO.call_once(||super::log_msg("MR dynamic lighting map bound"));
        for (i, strip) in axes.iter().enumerate() {
            let rate = 1 + ((strip.description >> 26) & 3);
            values[i] = strip.edge[1] as u32 | ((strip.edge[2] as u32) << 13) | (rate << 26);
            values[i + 2] = (strip.edge[3] as f32 / strip.extent[1]).to_bits();
        }
    } else {
        values[..4].copy_from_slice(&[4 << 26, 4 << 26, 1f32.to_bits(), 1f32.to_bits()]);
    }
}

#[test]
fn verified_vertex_replay_excludes_buffer_writers() {
    assert!(output_only_vertex("a2f648245d70a85c"));
    for hash in ["a0bf9b1825ed73b8", "7b14ea1622ec2d1e", "37ab3687378a8761", "2634f1e308bc9ae1"] {
        assert!(!output_only_vertex(hash));
    }
}
