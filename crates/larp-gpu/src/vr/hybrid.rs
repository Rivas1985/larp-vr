//! Hybrid stereo compositor. Shares the stereo worker's fenced descriptor heap.
use super::super::DepthSnapshot;
use super::*;
use crate::dlssfg::afw::{Interpolator, Pair};
use windows::core::s;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
const SOURCE_H: &str = include_str!("hybrid.hlsl");

pub(crate) struct Hybrid {
    size: (u32, u32, DXGI_FORMAT),
    stages: [ID3D12PipelineState; 3],
    textures: [ID3D12Resource; 5],
    cached: Option<(u64, u64, u32, u32, bool)>,
}
impl Hybrid {
    fn new(dev: &ID3D12Device, size: (u32, u32, DXGI_FORMAT)) -> Result<Self, String> {
        let sh = shared(dev)?;
        let compile = |name| -> Result<ID3D12PipelineState, String> {
            let bc = crate::host::compile(SOURCE_H, name, s!("cs_5_1"))
                .map_err(|e| format!("Hybrid shader: {e}"))?;
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(sh.root.clone())),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bc.as_ptr().cast(),
                    BytecodeLength: bc.len(),
                },
                ..Default::default()
            };
            let p = unsafe { dev.CreateComputePipelineState(&desc) };
            drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
            p.map_err(|e| format!("Hybrid pipeline: {e}"))
        };
        let stages = [
            compile(s!("ClearMap"))?,
            compile(s!("Project"))?,
            compile(s!("Resolve"))?,
        ];
        let tex = |format| {
            create_default_resource(
                dev,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: size.0 as u64,
                    Height: size.1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                READ,
            )
        };
        let textures = [
            tex(DXGI_FORMAT_R32_UINT)?,
            tex(size.2)?,
            tex(DXGI_FORMAT_R32_FLOAT)?,
            tex(DXGI_FORMAT_R32_FLOAT)?,
            tex(DXGI_FORMAT_R16G16_FLOAT)?,
        ];
        Ok(Self {
            size,
            stages,
            textures,
            cached: None,
        })
    }

    pub(crate) fn record(
        slot: &mut Option<Self>,
        dev: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        colors: [&ID3D12Resource; 2],
        old: &DepthSnapshot,
        d: &DepthSnapshot,
        c: &StereoConstants,
        post: Option<&mut Interpolator>,
    ) -> Result<(ID3D12Resource, Option<[ID3D12Resource; 2]>), String> {
        let stale = c.asw_stale_eye as usize;
        if stale > 1
            || c.src_w > 16384
            || !(0.01..3.14).contains(&d.fov_rad)
            || !(d.near > 0. && d.far > d.near)
        {
            return Err("invalid hybrid view".into());
        }
        let current = 1 - stale;
        let (w, h) = (c.src_w, c.src_h);
        let desc = unsafe { colors[current].GetDesc() };
        let size = (w, h, color_srv_format(desc.Format));
        if slot.as_ref().is_none_or(|v| v.size != size) {
            *slot = Some(Self::new(dev, size)?);
        }
        let state = slot.as_mut().unwrap();
        let sh = shared(dev)?;
        let flow = d.motion.as_deref().filter(|m| {
            old.seq.checked_add(1) == Some(d.seq)
                && super::super::valid_afw_vectors(m, d.render)
                && d.motion_scale.iter().all(|v| v.is_finite())
        });
        let sources = [
            colors[current],
            colors[stale],
            d.depth.as_deref().ok_or("missing depth")?,
            old.depth.as_deref().ok_or("missing history")?,
            flow.unwrap_or(colors[current]), // valid unused SRV when vectors are unavailable
        ];
        for tex in &sources[2..4] {
            let info = unsafe { tex.GetDesc() };
            if d.render.contains(&0) || d.render[0] as u64 > info.Width || d.render[1] > info.Height
            {
                return Err("depth active rectangle exceeds allocation".into());
            }
        }
        let key = (
            old.seq,
            d.seq,
            c.asw_stale_eye,
            c.afw_baseline.to_bits(),
            post.is_some(),
        );
        let t = &state.textures;
        // Same camera-history test as `params[22]` below.
        let mv_on = crate::vr::hybrid_fg_mv() != 0
            && post.is_some()
            && match (d.cam_mtx, old.cam_mtx) {
                (Some(a), Some(b)) => {
                    let base = if current == 0 { c.afw_baseline } else { -c.afw_baseline };
                    let diff: [f32; 3] = std::array::from_fn(|i| a[3][i] + base * a[0][i] - b[3][i]);
                    let dot = |x: &[f32], y: &[f32]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
                    old.seq != d.seq && dot(&diff, &diff) < 4. && dot(&a[2], &b[2]) > 0.90
                }
                _ => false,
            };
        if state.cached != Some(key) {
            let mut params = [0f32; 32];
            params[0] = f32::from_bits(w);
            params[1] = f32::from_bits(h);
            let half = (d.fov_rad * 0.5).tan();
            let base = if current == 0 {
                c.afw_baseline
            } else {
                -c.afw_baseline
            };
            params[2] = -base * h as f32 / (2. * half * d.near);
            params[3] = d.near;
            if flow.is_some() {
                params[28..30].copy_from_slice(&d.motion_scale);
                params[30] = 1.;
                params[31] = if d.vectors_jittered { 1. } else { 0. };
            }
            // Vehicle cockpit bypass (same distance as PureDark AFW's): packed into the
            // `jittered` slot as jitter flag + 2 * round(cutoff * 1e5); the root constants are full.
            let bypass = crate::vr::pd::bypass_distance();
            let cutoff = if bypass > 0. && d.depth_inverted && old.render == d.render { d.near / bypass } else { 0. };
            params[31] += 2. * (cutoff * 1e5).round();
            params[4] = d.far;
            params[5] = if d.depth_inverted { 1. } else { 0. };
            for i in 0..2 {
                params[6 + i] = d.jitter[i];
                params[24 + i] = d.render[i] as f32;
                params[26 + i] = old.jitter[i];
            }
            params[23] = if post.is_some() { 1. } else { 0. };
            params[20] = half * w as f32 / h as f32;
            params[21] = half;
            if let (Some(a), Some(b)) = (d.cam_mtx, old.cam_mtx) {
                let diff: [f32; 3] = std::array::from_fn(|i| a[3][i] + base * a[0][i] - b[3][i]);
                let dot = |x: &[f32], y: &[f32]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
                if old.seq != d.seq && dot(&diff, &diff) < 4. && dot(&a[2], &b[2]) > 0.90 {
                    for i in 0..3 {
                        for j in 0..3 {
                            params[8 + 4 * i + j] = dot(&a[j], &b[i]);
                        }
                        params[11 + 4 * i] = dot(&diff, &b[i]);
                    }
                    // 2 = camera history plus the view-dependent (mirror/reflection) search.
                    // 3 = the same plus a debug tint on the pixels it touches.
                    params[22] = match crate::vr::hybrid_reflect() {
                        0 => 1.,
                        1 => 2.,
                        _ => 3.,
                    };
                }
            }
            // Camera-reprojected motion vectors for DLSS-G (option, needs camera history):
            // flagged by a negative `jittered` slot, -(packed + 0.5).
            if mv_on {
                params[31] = -(params[31] + 0.5);
            }
            // Each dispatch table is immutable until the worker fence retires.
            unsafe {
                list.ResourceBarrier(&t.each_ref().map(|v| transition(v, READ, WRITE)));
                list.SetDescriptorHeaps(&[Some(sh.views.clone())]);
                list.SetComputeRootSignature(&sh.root);
                list.SetComputeRoot32BitConstants(0, 32, params.as_ptr().cast(), 0);
                for (stage, pipeline) in state.stages.iter().enumerate() {
                    if stage < 2 {
                        let (cpu, gpu) = sh.alloc_table();
                        let handle = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                            ptr: cpu + (i * sh.step) as usize,
                        };
                        for (i, src) in sources.iter().copied().enumerate() {
                            let fmt = src.GetDesc().Format;
                            let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                                Format: if i == 4 && flow.is_some() {
                                    motion_format(fmt).unwrap()
                                } else if i < 2 || i == 4 {
                                    color_srv_format(fmt)
                                } else {
                                    depth_srv_format(fmt)
                                },
                                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                                    Texture2D: D3D12_TEX2D_SRV {
                                        MipLevels: 1,
                                        ..Default::default()
                                    },
                                },
                            };
                            dev.CreateShaderResourceView(src, Some(&srv), handle(i as u32));
                        }
                        for i in 0..4 {
                            let k = if i == 1 && stage == 0 { 4 } else { i };
                            dev.CreateUnorderedAccessView(
                                &t[k],
                                None,
                                None,
                                handle(SRVS + i as u32),
                            );
                        }
                        list.SetComputeRootDescriptorTable(
                            1,
                            D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu },
                        );
                    }
                    list.SetPipelineState(pipeline);
                    list.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
                    if stage < 2 {
                        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                                    pResource: std::mem::ManuallyDrop::new(None),
                                }),
                            },
                        }]);
                    }
                }
                list.ResourceBarrier(&t.each_ref().map(|v| transition(v, WRITE, READ)));
            }
            state.cached = Some(key);
        }
        let mut pair = colors;
        pair[stale] = &t[1];
        let mut depth = [&t[2]; 2];
        depth[stale] = &t[3];
        let generated = post.and_then(|p| {
            let Some(matrix) = d.cam_mtx else {
                p.interrupt();
                return None;
            };
            p.record(
                list,
                Pair {
                    color: pair,
                    depth,
                    motion: &t[4],
                    current,
                    baseline: c.afw_baseline,
                    seq: d.seq,
                    vectors: mv_on,
                    camera: crate::dlssfg::Camera {
                        matrix,
                        near: d.near,
                        far: d.far,
                        fov_degrees: d.fov_rad.to_degrees(),
                        aspect: w as f32 / h as f32,
                    },
                },
            )
        });
        Ok((t[1].clone(), generated))
    }
}
