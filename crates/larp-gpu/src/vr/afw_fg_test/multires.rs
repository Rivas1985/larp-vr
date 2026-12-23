//! D3D12 reference rasterizer for the AFW readback test. Only records a
//! self-contained scene, never replays arbitrary guest draws or UAV writes.
use super::*;
use windows::{Win32::Foundation::RECT, core::s};
fn source() -> String {
    include_str!("multires.hlsl").replace(
        "// MR_MAPPING",
        include_str!("../../../../../shaders/replace/multires_projection.hlsli"),
    )
}
#[derive(Clone, Copy, Debug)]
struct Axis {
    linear: [f32; 4],
    packed: [f32; 4],
}
impl Axis {
    // Align strip boundaries so the same atlas fits every gaze position.
    fn new(n: u32, gaze: f32, center: u32, outer: u32) -> Self {
        assert!(
            n >= 64 && n % 4 == 0 && (1..=4).contains(&center) && (1..=center).contains(&outer)
        );
        let width = (n * 35 / 400) * 4;
        let start =
            ((gaze * n as f32 - width as f32 * 0.5).round() as u32 / 4 * 4).clamp(4, n - width - 4);
        let end = start + width;
        let left = start * outer / 4;
        let right = left + width * center / 4;
        Self {
            linear: [0, start, end, n].map(|v| v as f32),
            packed: [0, left, right, right + (n - end) * outer / 4].map(|v| v as f32),
        }
    }
    fn encode(self, old: Self, [center, outer]: [u32; 2]) -> [u32; 2] {
        let extent = self.linear[3] as u32 / 4;
        let width = (self.linear[2] - self.linear[1]) as u32 / 4;
        assert!(extent < 4096 && self.linear[3] == old.linear[3]);
        let current = self.linear[1] as u32 / 4;
        let previous = old.linear[1] as u32 / 4;
        [
            0xd0000000 | extent | width << 12 | (center - 1) << 24 | (outer - 1) << 26,
            0xb3000000 | current | previous << 12,
        ]
    }
    fn viewport(self, i: usize) -> (f32, f32) {
        let scale = (self.packed[i + 1] - self.packed[i]) / (self.linear[i + 1] - self.linear[i]);
        (
            self.packed[i] - scale * self.linear[i],
            scale * self.linear[3],
        )
    }
}
#[test]
fn tile_edges_are_contiguous() {
    for n in [1080, 1920, 3024, 3264] {
        for center in 1..=4 {
            for outer in 1..=center {
                for g in 0..=100 {
                    let a = Axis::new(n, g as f32 / 100., center, outer);
                    assert_eq!(a.packed[3], Axis::new(n, 0.5, center, outer).packed[3]);
                    for i in 0..3 {
                        let (origin, extent) = a.viewport(i);
                        assert!(a.packed[i + 1] > a.packed[i]);
                        for j in i..=i + 1 {
                            assert!(
                                (origin + extent * a.linear[j] / n as f32 - a.packed[j]).abs()
                                    < 0.001
                            );
                        }
                    }
                }
            }
        }
    }
}
pub(super) struct Raster {
    root: ID3D12RootSignature,
    raster: ID3D12PipelineState,
    resolve: ID3D12PipelineState,
    atlas: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    targets: ID3D12DescriptorHeap,
    size: [u32; 2],
    rates: [[u32; 2]; 2],
}
impl Raster {
    pub(super) fn new(device: &ID3D12Device, size: [u32; 2], rates: [[u32; 2]; 2]) -> Self {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 40,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: 2,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        // All descriptors and temporaries stay alive through the device calls.
        unsafe {
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .unwrap();
            let blob = blob.unwrap();
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            let root = device.CreateRootSignature(0, bytes).unwrap();
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let targets: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .unwrap();
            let [w, h] = [0, 1].map(|k| Axis::new(size[k], 0.5, rates[k][0], rates[k][1]).packed[3] as u32);
            let format = DXGI_FORMAT_R32G32B32A32_FLOAT;
            let atlas = stereo::create_default_resource(
                device,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: w as u64,
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )
            .unwrap();
            device.CreateRenderTargetView(
                &atlas,
                None,
                targets.GetCPUDescriptorHandleForHeapStart(),
            );
            device.CreateShaderResourceView(
                &atlas,
                None,
                views.GetCPUDescriptorHandleForHeapStart(),
            );
            let raster = Self::pipeline(device, &root, s!("raster"), &[format]);
            let resolve = Self::pipeline(
                device,
                &root,
                s!("resolve"),
                &[
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    DXGI_FORMAT_R32_FLOAT,
                    DXGI_FORMAT_R16G16_FLOAT,
                ],
            );
            println!(
                "raster {w}x{h} -> {}x{}, rates {rates:?} quarters",
                size[0], size[1]
            );
            Self {
                root,
                raster,
                resolve,
                atlas,
                views,
                targets,
                size,
                rates,
            }
        }
    }
    pub(super) fn render(
        &self,
        list: &ID3D12GraphicsCommandList,
        rtvs: &[D3D12_CPU_DESCRIPTOR_HANDLE],
        seq: u64,
        scene: [f32; 4],
    ) {
        let axes = |i: u64| {
            let i = if std::env::var_os("LARP_TEST_FIXED_CENTER").is_some() { 0 } else { i };
            let gaze = [[0.50, 0.50], [0.31, 0.72], [0.80, 0.13], [0.04, 0.96]][i as usize % 4];
            [0, 1].map(|k| Axis::new(self.size[k], gaze[k], self.rates[k][0], self.rates[k][1]))
        };
        let [x, y] = axes(seq);
        let lag = if std::env::var_os("LARP_TEST_SAME_EYE_HISTORY").is_some() {
            2
        } else {
            1
        };
        let [px, py] = axes(seq.saturating_sub(lag));
        let [dx, sx] = x.encode(px, self.rates[0]);
        let [dy, sy] = y.encode(py, self.rates[1]);
        let data = [
            x.linear,
            y.linear,
            x.packed,
            y.packed,
            px.linear,
            py.linear,
            px.packed,
            py.packed,
            [dx, dy, sx, sy].map(f32::from_bits),
            scene,
        ];
        let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
        let ps = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        // The caller owns the open list, and keeps all resources live through its fence.
        unsafe {
            let target = self.targets.GetCPUDescriptorHandleForHeapStart();
            list.ClearRenderTargetView(target, &[-1.; 4], None);
            list.SetGraphicsRootSignature(&self.root);
            list.SetGraphicsRoot32BitConstants(1, 40, data.as_ptr().cast(), 0);
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootDescriptorTable(0, self.views.GetGPUDescriptorHandleForHeapStart());
            list.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4),
            );
            list.SetPipelineState(&self.raster);
            list.OMSetRenderTargets(1, Some(&target), false, None);
            for j in 0..3 {
                for i in 0..3 {
                    let (left, width) = x.viewport(i);
                    let (top, height) = y.viewport(j);
                    list.RSSetViewports(&[D3D12_VIEWPORT {
                        TopLeftX: left,
                        TopLeftY: top,
                        Width: width,
                        Height: height,
                        MinDepth: 0.,
                        MaxDepth: 1.,
                    }]);
                    list.RSSetScissorRects(&[RECT {
                        left: x.packed[i] as i32,
                        right: x.packed[i + 1] as i32,
                        top: y.packed[j] as i32,
                        bottom: y.packed[j + 1] as i32,
                    }]);
                    list.DrawInstanced(12, 1, 0, 0);
                }
            }
            // The legacy fixture already populated these targets. Poison the
            // guides so an incomplete resolve cannot inherit a passing value.
            list.ClearRenderTargetView(rtvs[1], &[-3.; 4], None);
            list.ClearRenderTargetView(rtvs[2], &[900.; 4], None);
            list.ClearRenderTargetView(rtvs[0], &[0.; 4], None);
            list.OMSetRenderTargets(3, Some(rtvs.as_ptr()), false, None);
            list.ResourceBarrier(&[transition(&self.atlas, rt, ps)]);
            list.SetPipelineState(&self.resolve);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: x.linear[3],
                Height: y.linear[3],
                MaxDepth: 1.,
                ..Default::default()
            }]);
            list.RSSetScissorRects(&[RECT {
                left: 0,
                right: self.size[0] as i32,
                top: 0,
                bottom: self.size[1] as i32,
            }]);
            list.DrawInstanced(12, 1, 0, 0);
            list.OMSetRenderTargets(0, None, false, None);
            list.ResourceBarrier(&[transition(&self.atlas, ps, rt)]);
        }
    }
    fn pipeline(
        device: &ID3D12Device,
        root: &ID3D12RootSignature,
        entry: windows::core::PCSTR,
        formats: &[DXGI_FORMAT],
    ) -> ID3D12PipelineState {
        let source = source();
        let vs = crate::host::compile(&source, s!("surface_vertex"), s!("vs_5_1")).unwrap();
        let ps = crate::host::compile(&source, entry, s!("ps_5_1")).unwrap();
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        };
        let mut blending = D3D12_BLEND_DESC::default();
        blending.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut targets = [DXGI_FORMAT_UNKNOWN; 8];
        targets[..formats.len()].copy_from_slice(formats);
        // SAFETY: the description points at live data through the call.
        unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                BlendState: blending,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: formats.len() as u32,
                RTVFormats: targets,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            device.CreateGraphicsPipelineState(&desc).unwrap()
        }
    }
}
