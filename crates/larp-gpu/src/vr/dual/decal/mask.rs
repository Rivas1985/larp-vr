//! Rebase contact rays and local shadow occluder tests only when the GPU verifies
//! that the original expects union space.
use super::stereo_hooks;
use crate::{
    descriptor::host::HostHeap,
    host::{HostList, transition},
    pipeline::host::HostPipeline,
};
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use windows::Win32::Graphics::Direct3D12::*;

// Each validated generator has its own root signature and PSO.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Generator {
    Hair,
    Standard,
    Raytraced,
    Atlas,
}
const COUNT: usize = Generator::Atlas as usize + 1;
impl Generator {
    pub(crate) fn from_hash(hash: &str) -> Option<Self> {
        match hash {
            "0a5ecfee6b79e13b" => Some(Self::Hair),
            "bc76c37f9fa3672b" => Some(Self::Standard),
            "12b0005a30bc18a9" => Some(Self::Raytraced),
            "5cf00dc39042edaf" => Some(Self::Atlas),
            _ => None,
        }
    }
}

// The first 26 rows of b129 occupy 416 bytes, rounded up to CBV alignment.
const ALLOCATION: u64 = 512;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
struct Pool {
    pso: [Option<(ID3D12RootSignature, ID3D12PipelineState)>; COUNT],
    buffers: Vec<Arc<ID3D12Resource>>,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    pso: [const { None }; COUNT],
    buffers: Vec::new(),
});

fn pipeline(device: &ID3D12Device, root: &ID3D12RootSignature) -> Option<ID3D12PipelineState> {
    let code = include_bytes!(concat!(env!("OUT_DIR"), "/native-mask.dxil"));
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root.clone())),
        CS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: code.as_ptr().cast(),
            BytecodeLength: code.len(),
        },
        ..Default::default()
    };
    // SAFETY: immutable compiled code and retained root through PSO creation.
    let pso = unsafe { device.CreateComputePipelineState(&desc) };
    drop(ManuallyDrop::into_inner(desc.pRootSignature));
    pso.ok()
}
impl Pool {
    fn acquire(
        &mut self,
        device: &ID3D12Device,
        root: &ID3D12RootSignature,
        generator: Generator,
    ) -> Option<(ID3D12PipelineState, Arc<ID3D12Resource>)> {
        let cached = &mut self.pso[generator as usize];
        if !cached.as_ref().is_some_and(|(r, _)| r == root) {
            *cached = Some((root.clone(), pipeline(device, root)?));
        }
        let pso = cached.as_ref()?.1.clone();
        if let Some(v) = self.buffers.iter().find(|r| Arc::strong_count(r) == 1) {
            return Some((pso, v.clone()));
        }
        if self.buffers.len() >= 32 {
            return None;
        }
        let buf = Arc::new(
            crate::vr::stereo::create_default_resource(
                device,
                &crate::poolheap::buffer_desc(ALLOCATION),
                REST,
            )
            .ok()?,
        );
        self.buffers.push(buf.clone());
        Some((pso, buf))
    }
}

pub(crate) struct Restore {
    list: ID3D12GraphicsCommandList,
    param: u32,
    original: u64,
}
impl Drop for Restore {
    fn drop(&mut self) {
        // SAFETY: scope ends immediately after the real dispatch, on the same open list.
        unsafe {
            self.list
                .SetComputeRootConstantBufferView(self.param, self.original)
        }
    }
}

pub(crate) fn wanted() -> bool {
    stereo_hooks::dual_pass_active_eye().is_some() && stereo_hooks::current_dl_type() == Some(1)
}

#[cold]
pub(crate) fn record(
    list: &HostList,
    p: &HostPipeline,
    generator: Generator,
    heap: &HostHeap,
    constants: u32,
    camera: u32,
    original: u64,
    previous: [u32; 7],
    allocate: impl FnOnce() -> Option<u32>,
) -> Option<Restore> {
    let eye = stereo_hooks::dual_pass_active_eye().filter(|&e| e < 2)?;
    if stereo_hooks::current_dl_type() != Some(1) || !stereo_hooks::local_shadow_eye_pass(eye) {
        return None;
    }
    let rec = stereo_hooks::active_stereo_record()?;
    let neg_eye = [0, 1, 2].map(|i| -rec.cam_eye[eye][3][i]);
    let delta = stereo_hooks::probe_offset();
    if !neg_eye.iter().chain(delta.iter()).all(|d| d.is_finite()) {
        return None;
    }
    let host = crate::host::host()?;
    let (pso, output) =
        POOL.lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(&host.device, &p.root, generator)?;
    let index = allocate().filter(|&i| i > 0 && i < 1_000_000)?;
    let [x, y, z] = neg_eye.map(f32::to_bits);
    let [dx, dy, dz] = delta.map(f32::to_bits);
    let args = [index, x, y, z, dx, dy, dz];
    let buf = output.as_ref();
    let l = &list.list;
    heap.raw_uav_at(index, buf, 0, ALLOCATION);
    list.hold(Box::new(output.clone()));
    list.keep(&pso);
    // SAFETY: the private PSO gets seven dwords. Restore all seven, including
    // the title's table offset in dword 5, before running the original PSO.
    // Dword 7 (the layout shifts used by both programs) is never touched.
    // The host list keeps the private constant buffer alive until retirement.
    unsafe {
        l.ResourceBarrier(&[transition(buf, REST, WRITE)]);
        l.SetPipelineState(&pso);
        l.SetComputeRoot32BitConstants(constants, 7, args.as_ptr().cast(), 0);
        l.Dispatch(1, 1, 1);
        l.SetComputeRoot32BitConstants(constants, 7, previous.as_ptr().cast(), 0);
        l.SetPipelineState(&p.pso);
        l.ResourceBarrier(&[transition(buf, WRITE, REST)]);
        l.SetComputeRootConstantBufferView(camera, buf.GetGPUVirtualAddress());
    }
    Some(Restore {
        list: l.clone(),
        param: camera,
        original,
    })
}

#[test]
fn contact_cb_is_private_and_bounded() {
    let src = include_str!("mask.hlsl");
    assert_eq!(ALLOCATION % 256, 0);
    assert!(ALLOCATION >= 26 * 16);
    assert!(
        src.contains("register(b129, space1)") && src.contains("valid?asuint(candidate):rows[25]")
    );
    assert!(src.contains("Store4(400u,chosen)") && src.contains("expected-delta"));
    assert!(src.contains("globals.Load3") && !src.contains("globals.Store"));
}

#[test]
fn absolute_shadow_origin_uses_the_eye_once() {
    // Measured point light and two eye offsets.
    let centre = [2004.4814_f32, 5360.383, -6.9647393];
    let rel = [
        [0.27282715_f32, 1.9760742, 1.8344555],
        [0.21276855, 2.0073242, 1.8371592],
    ];
    let delta = [-0.030029297_f32, 0.015625, 0.0013518333];
    for i in 0..3 {
        let l = rel[0][i] - (centre[i] - delta[i]);
        let r = rel[1][i] - (centre[i] + delta[i]);
        assert!((l - r).abs() < 0.00001);
    }
    let src = include_str!("mask.hlsl");
    assert!(src.contains("idx!=12u") && src.contains("192u,uint4(usedWorld,rows[12].w)"));
    assert!(src.contains("sameEye && atUnion && !atEye") && src.contains("negativeEye+delta"));
}
#[test]
fn only_verified_shadow_generators_are_matched() {
    use Generator::*;
    for (hash, want) in [
        ("0a5ecfee6b79e13b", Hair),
        ("bc76c37f9fa3672b", Standard),
        ("12b0005a30bc18a9", Raytraced),
        ("5cf00dc39042edaf", Atlas),
    ] {
        assert_eq!(Generator::from_hash(hash), Some(want));
    }
    for other in [
        "",
        "559d9f0184e15fe3",
        "5cf00dc39042edae",
        "804b342cb4b9d1e9",
        "bc76c37f9fa3672c",
    ] {
        assert_eq!(Generator::from_hash(other), None);
    }
}
