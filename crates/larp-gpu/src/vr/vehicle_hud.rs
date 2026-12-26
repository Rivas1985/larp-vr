//! Vehicle gamepad aim follows the actual HUD. L1 and R1 never latch the mode.
use super::{
    elapsed_ms,
    reticle::{self, Mark},
    vr_log,
};
use std::{
    mem::ManuallyDrop,
    sync::atomic::{
        AtomicBool, AtomicU64,
        Ordering::{AcqRel, Acquire, Release},
    },
};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};
const N: u32 = reticle::N as u32;
const BYTES: usize = (N * N * 4) as usize;
const TIMEOUT_MS: u64 = 220;
static ENABLED: AtomicBool = AtomicBool::new(true);
static PAD: AtomicBool = AtomicBool::new(false);
static SEAT: AtomicU64 = AtomicU64::new(0);
static SESSION: AtomicU64 = AtomicU64::new(1);
static VISIBLE_UNTIL: AtomicU64 = AtomicU64::new(0);
static DRIVING_AIM: AtomicBool = AtomicBool::new(false);
pub fn enabled() -> bool {
    ENABLED.load(Acquire)
}
fn reset() {
    SESSION.fetch_add(1, AcqRel);
    VISIBLE_UNTIL.store(0, Release);
}
pub fn set_enabled(v: bool) {
    if ENABLED.swap(v, AcqRel) != v {
        reset();
    }
}
pub fn gamepad(used: bool) {
    if PAD.swap(used, AcqRel) != used {
        reset();
    }
}
/// Zero is on foot. A change of seat invalidates pending GPU observations.
pub fn seat(idx: u64) {
    if SEAT.swap(idx, AcqRel) != idx {
        reset();
    }
}
fn eligible() -> bool {
    enabled()
        && SEAT.load(Acquire) != 0
        && PAD.load(Acquire)
        && super::in_vehicle()
        && !super::motion_controls()
        && super::tracked_hands() == 0
        && !super::radial_wheel_open()
        && !super::in_cutscene()
        && super::head_tracking_live()
}
pub fn active() -> bool {
    DRIVING_AIM.load(Acquire) && eligible() && elapsed_ms() < VISIBLE_UNTIL.load(Acquire)
}
// Latch on the VR tick that routes head deltas. Vrcam reads the same state
// before deciding whether to apply a separate in-place rotation.
pub(super) fn sync(live: bool) -> bool {
    let ready = live && eligible();
    let on = ready && elapsed_ms() < VISIBLE_UNTIL.load(Acquire);
    if !ready && VISIBLE_UNTIL.load(Acquire) != 0 {
        reset();
    }
    if DRIVING_AIM.swap(on, AcqRel) != on {
        super::clear_head_delta();
        vr_log(&format!(
            "vehicle head aim: {} ms={} seat={} third={}",
            if on { "on" } else { "off" },
            elapsed_ms(),
            SEAT.load(Acquire),
            super::third_person_active()
        ));
    }
    on
}
#[derive(Default)]
struct Latch {
    session: u64,
    last: u64,
    positive: bool,
    missed: bool,
}
impl Latch {
    fn observe(&mut self, session: u64, at: u64, mark: Mark) {
        if SESSION.load(Acquire) != session || !eligible() {
            return;
        }
        if self.session != session || at.saturating_sub(self.last) > TIMEOUT_MS {
            *self = Self {
                session,
                ..Default::default()
            };
            VISIBLE_UNTIL.store(0, Release);
        }
        let was_on = at < VISIBLE_UNTIL.load(Acquire);
        if mark == Mark::Reticle {
            if self.positive || was_on {
                VISIBLE_UNTIL.store(at + TIMEOUT_MS, Release);
            }
            self.positive = true;
            self.missed = false;
        } else {
            self.positive = false;
            if self.missed {
                VISIBLE_UNTIL.store(0, Release);
            }
            self.missed = true;
        }
        self.last = at;
    }
}
#[derive(Default)]
pub(super) struct Probe {
    buffer: Option<ID3D12Resource>,
    due: u64,
    pending: Option<(u64, u64, u64)>,
    scratch: Vec<u8>,
    latch: Latch,
}

fn allocate(device: &ID3D12Device) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: BYTES as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let mut result = None;
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut result,
            )
            .ok()?
    }
    result
}
impl Probe {
    pub(super) fn retire(&mut self, completed: u64) {
        if completed == u64::MAX || !self.pending.is_some_and(|p| p.0 <= completed) {
            return;
        }

        let (_, session, ms) = self.pending.take().unwrap();
        if SESSION.load(Acquire) != session || !eligible() || elapsed_ms().saturating_sub(ms) > 170
        {
            return;
        }
        let rb = self.buffer.as_ref().unwrap();
        let mut ptr = std::ptr::null_mut();
        // Map only after the existing copy fence. Sequentially copy the small tile
        // before scanning it, without holding the mapped buffer or requesting a wait.
        self.scratch.resize(BYTES, 0);
        unsafe {
            if rb.Map(0, None, Some(&mut ptr)).is_err() || ptr.is_null() {
                return;
            }
            std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), self.scratch.as_mut_ptr(), BYTES);
            rb.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
        self.latch
            .observe(session, ms, reticle::detect(&self.scratch));
    }
    pub(super) fn cancel(&mut self, ticket: u64) {
        if self.pending.is_some_and(|p| p.0 == ticket) {
            self.pending = None;
        }
    }
    pub(super) fn record(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        tex: &ID3D12Resource,
        ticket: u64,
    ) {
        if self.pending.is_some() || !eligible() {
            return;
        }
        let now = elapsed_ms();
        if now < self.due {
            return;
        }
        self.due = now + 20;
        let session = SESSION.load(Acquire);
        let desc = unsafe { tex.GetDesc() };
        let (w, h) = (desc.Width as u32, desc.Height);
        let bgra = matches!(
            desc.Format,
            DXGI_FORMAT_B8G8R8A8_UNORM
                | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                | DXGI_FORMAT_B8G8R8A8_TYPELESS
        );
        let rgba = matches!(
            desc.Format,
            DXGI_FORMAT_R8G8B8A8_UNORM
                | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                | DXGI_FORMAT_R8G8B8A8_TYPELESS
        );
        if (!rgba && !bgra) || w < N || h < N || desc.SampleDesc.Count != 1 {
            return;
        }
        if self.buffer.is_none() {
            self.buffer = allocate(device);
        }
        let Some(rb) = self.buffer.as_ref() else {
            return;
        };
        let (x, y) = ((w - N) / 2, (h - N) / 2);
        let area = D3D12_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + N,
            bottom: y + N,
            back: 1,
        };
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: desc.Format,
                Width: N,
                Height: N,
                Depth: 1,
                RowPitch: N * 4,
            },
        };
        let mut dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(rb.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        };
        let mut src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(tex.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        // UI is already in COPY_SOURCE here. The copy ring owns both resources through ticket.
        unsafe {
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, Some(&area));
            ManuallyDrop::drop(&mut dst.pResource);
            ManuallyDrop::drop(&mut src.pResource);
        }
        self.pending = Some((ticket, session, now));
    }
}
