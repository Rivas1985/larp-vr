// Test-only resolve. Do not expose packed title resources to NGX or AFW.
const MR_SOURCE: &str = concat!(
    r#"
#define MR_RS "RootConstants(num32BitConstants=28, b0), DescriptorTable(SRV(t0, numDescriptors=3), UAV(u0, numDescriptors=3))"
cbuffer PC : register(b0) { uint4 ud[1]; uint2 extent; uint2 packedExtent; float2 rawToUV;
    float farLimit; float infinityZ; row_major float4x4 currentToLast; };
"#,
    include_str!("../../../shaders/replace/multires_projection.hlsli"),
    r#"
Texture2D<float4> srcColor : register(t0);
Texture2D<float> srcDepth : register(t1);
Texture2D<float4> srcMotion : register(t2);
RWTexture2D<float4> dstColor : register(u0);
RWTexture2D<float> dstDepth : register(u1);
RWTexture2D<float2> dstMotion : register(u2);

void resolveGuide(uint2 outPix, int2 source) {
    float z = srcDepth.Load(int3(source, 0));
    float2 mv = srcMotion.Load(int3(source, 0)).xy;
    float2 delta = mv * rawToUV;
    if (all(rawToUV != 0.0) && z > 0.0 && isfinite(z)
        && any(mv != 0.0) && all(isfinite(delta)) && all(abs(delta) < 1.0)) {
        // Some MRT shaders subtract packed SV_Position from the previous
        // camera-plane position. Replace the current endpoint alone.
        float2 packedUV = (float2(source) + 0.5) / float2(packedExtent);
        mv += (packedUV - mrCameraUV(packedUV)) / rawToUV;
    }
    // Sky has no finite surface. Reconstruct its direction from the
    // camera without translation. Far surfaces can have camera-space
    // motion already, so keep whichever interpretation fits the pose.
    if (farLimit >= 0 && z >= 0 && z <= farLimit && all(rawToUV != 0.0)) {
        float2 uv = (float2(outPix)+0.5) / float2(extent);
        float4 prev = mul(float4(uv * float2(2,-2) + float2(-1,1),
                                z == 0 ? infinityZ : z, 1), currentToLast);
        if (prev.w > 0.01 && all(isfinite(prev))) {
            float2 camera = (prev.xy/prev.w * float2(0.5,-0.5) + 0.5) - uv;
            float2 rawError = (delta-camera)*extent;
            float2 fixedError = (mv*rawToUV-camera)*extent;
            if (z == 0 || !all(isfinite(delta)) || all(delta == 0.0) || any(abs(delta)>=1.0))
                mv = camera / rawToUV;
            else if (dot(rawError,rawError)+1.0 < dot(fixedError,fixedError))
                mv = delta / rawToUV;
        }
    }
    dstDepth[outPix] = z;
    dstMotion[outPix] = mv;
}

[RootSignature(MR_RS)]
[numthreads(8,8,1)]
void CS_Downsample(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= extent)) return;
    float2 camera = (float2(id.xy) + 0.5) / float2(extent);
    float2 location = clamp(mrStorageUV(camera) * float2(packedExtent), 0.5, float2(packedExtent) - 0.5);
    // Avoid floating-point phase error in the 1:1 central region.
    uint2 logical = (ud[0].xy & 4095u) * 4u;
    uint2 width = ((ud[0].xy >> 12u) & 4095u) * 4u;
    uint2 left = (ud[0].zw & 4095u) * 4u;
    bool uniformY = packedExtent.y == extent.y && logical.y == extent.y && ((ud[0].y >> 26u) & 3u) == 3u;
    if (all(extent == logical) && id.x >= left.x && id.x < left.x + width.x
        && (uniformY || (id.y >= left.y && id.y < left.y + width.y))) {
        uint2 exact = id.xy - left + (left / 4u) * (1u + ((ud[0].xy >> 26u) & 3u));
        dstColor[id.xy] = srcColor.Load(int3(exact,0));
        resolveGuide(id.xy, int2(exact));
        return;
    }
    int2 a = int2(location - 0.5);
    int2 b = min(a + 1, int2(packedExtent) - 1);
    float2 f = location - 0.5 - float2(a);
    // With full-height columns each output row corresponds to one source
    // row. Avoid a second pair of reads and vertical phase error.
    [branch] if (uniformY) {
        dstColor[id.xy] = lerp(srcColor.Load(int3(a.x,id.y,0)), srcColor.Load(int3(b.x,id.y,0)), f.x);
        resolveGuide(id.xy, int2(int(location.x),id.y));
        return;
    }
    dstColor[id.xy] = lerp(
        lerp(srcColor.Load(int3(a,0)), srcColor.Load(int3(b.x,a.y,0)), f.x),
        lerp(srcColor.Load(int3(a.x,b.y,0)), srcColor.Load(int3(b,0)), f.x), f.y);
    // Keep a single surface for both guides.
    resolveGuide(id.xy, int2(location));
}
"#
);

// Logical mode reconstructs the entire linear plane at the center's density.
// If that exceeds the output, cap it before NGX. The packed source is unchanged.
pub(super) fn logical_rect(packed: [u32; 2], output: [u32; 2]) -> Option<FoveatedRect> {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("LARP_MR_LOGICAL").as_deref() == Ok("1")) {
        return None;
    }
    let rect = logical_layout(crate::vr::mr_lab::words(), packed, output)?;
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, Relaxed) {
        crate::vr::log_msg(&format!(
            "vr: MR logical packed={packed:?} render={:?} center={:?} -> {:?}",
            rect.render, rect.fov_ren, rect.fov_out
        ));
    }
    Some(rect)
}

fn logical_layout(words: [u32; 4], packed: [u32; 2], upscale: [u32; 2]) -> Option<FoveatedRect> {
    let mut render = [0; 2];
    let mut fov_ren = [0; 2];
    let mut fov_out = [0; 2];
    for i in 0..2 {
        let d = words[i];
        let n = (d & 4095) * 4;
        let center = ((d >> 12) & 4095) * 4;
        let side = words[2 + i] & 4095;
        let outer = ((d >> 26) & 3) + 1;
        if d >> 28 != 0xd
            || words[2 + i] >> 24 != 0xb3
            || (d >> 24) & 3 != 3
            || side == 0
            || center < 128
            || n <= center + side * 4
            || packed[i] != center + (n - center) / 4 * outer
            || upscale[i] < packed[i]
        {
            return None;
        }
        render[i] = n.min(upscale[i]);
        let scaled = |axis: u32| ((center * axis + n) / (2 * n)) * 2;
        fov_ren[i] = scaled(render[i]);
        fov_out[i] = scaled(upscale[i]);
    }
    let base = |extent: [u32; 2], size: [u32; 2]| {
        std::array::from_fn(|i| {
            let n = (words[i] & 4095) * 4;
            let left = (words[i + 2] & 4095) * 4;
            ((left * extent[i] + n / 2) / n).min(extent[i] - size[i])
        })
    };
    Some(FoveatedRect {
        render,
        upscale,
        fov_ren,
        fov_out,
        ren_base: base(render, fov_ren),
        out_base: base(upscale, fov_out),
        feather: 24.min(fov_out[0].min(fov_out[1]) / 10),
    })
}

pub(super) fn logical_guides(
    packed: [u32; 2],
    render: [u32; 2],
    mut scale: [f32; 2],
    mut jitter: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    // The resolve shader never changes vector values. Convert the FFX unit
    // multiplier exactly once, including when it already converts UVs to pixels.
    for i in 0..2 {
        let ratio = render[i] as f32 / packed[i] as f32;
        scale[i] = (if scale[i] == 0.0 { 1.0 } else { scale[i] }) * ratio;
        jitter[i] *= ratio;
    }
    (scale, jitter)
}

#[test]
fn mr_logical_preserves_center_and_converts_mvs_once() {
    let d = 0xd7000000 | (245 << 12) | 699;
    let start = 0xb3000000 | 227 | (227 << 12);
    let words = [d, d, start, start];
    let rect = logical_layout(words, [1888; 2], [3264; 2]).unwrap();
    assert_eq!(rect.render, [2796; 2]);
    assert_eq!(rect.fov_ren, [980; 2]);
    assert_eq!(rect.ren_base, [908; 2]);
    let limited = logical_layout(words, [1888; 2], [2176; 2]).unwrap();
    assert_eq!(limited.render, [2176; 2]);
    assert_eq!(limited.fov_ren, limited.fov_out);
    assert!(logical_layout(words, [1920; 2], [3264; 2]).is_none());
    let (s, j) = logical_guides([1000; 2], [1500; 2], [1.0, -1000.0], [0.5, -0.5]);
    assert_eq!(s, [1.5, -1500.0]);
    assert_eq!(j, [0.75, -0.75]);
}

fn mixed_units(enabled: bool, packed: [u32; 2], scale: [f32; 2]) -> [f32; 2] {
    if !enabled || packed.contains(&0) || !scale.iter().all(|s| s.is_finite()) {
        return [0.; 2];
    }
    std::array::from_fn(|i| (if scale[i] == 0. { 1. } else { scale[i] }) / packed[i] as f32)
}

#[test]
fn mr_mixed_motion_corrects_only_the_current_endpoint() {
    let size = [1888, 1760];
    assert_eq!(mixed_units(false, size, [1.; 2]), [0.; 2]);
    assert_eq!(mixed_units(true, size, [f32::NAN, 1.]), [0.; 2]);
    for scales in [[1., 1.], [1888., -1760.], [0., 0.]] {
        let units = mixed_units(true, size, scales);
        for unit in units {
            for (storage, camera, previous) in [(0.3_f32, 0.36, 0.36), (0.9, 0.83, 0.8)] {
                let raw = (previous - storage) / unit;
                let corrected = raw + (storage - camera) / unit;
                assert!((camera + corrected * unit - previous).abs() < 1e-6);
            }
        }
    }
}

pub(super) fn resolve_projection(
    host_list: &crate::host::HostList,
    color: &ID3D12Resource,
    depth: &ID3D12Resource,
    mv: &ID3D12Resource,
    packed: [u32; 2],
    render: [u32; 2],
    packed_scale: [f32; 2],
    nonlinear: bool,
    far_motion: Option<([[f32; 4]; 4], f32, f32)>,
) -> Option<[ID3D12Resource; 3]> {
    static PASS_MR: OnceLock<Option<DsPass>> = OnceLock::new();
    let pass = ds_pass(&PASS_MR, MR_SOURCE)?;
    let host = crate::host::host()?;
    let list = &host_list.list;
    for src in [color, depth, mv] {
        let d = unsafe { src.GetDesc() };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || d.SampleDesc.Count != 1
            || d.DepthOrArraySize != 1
            || d.Width < u64::from(packed[0])
            || d.Height < packed[1]
            || d.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        {
            return None;
        }
    }
    let cfmt = typed_format(unsafe { color.GetDesc() }.Format);
    let dfmt = typed_depth_srv(unsafe { depth.GetDesc() }.Format);
    let mfmt = super::stereo_mvec::mv_srv_format(unsafe { mv.GetDesc() }.Format);
    // The lease reserves a descriptor table as well as all three outputs.
    // DLSS and guide capture run on this list. AFW reads separate copies.
    let lease = MrLease::take(&host.device, render, cfmt)?;
    let idx = lease.slot;
    let textures = lease.textures.clone();
    host_list.hold(Box::new(lease));
    let [x, y, left, top] = if nonlinear { crate::vr::mr_lab::words() } else {
        static LOGGED_LINEAR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED_LINEAR.swap(true, Relaxed) { crate::vr::log_msg("MR linear input retained logical DLSS dimensions"); }
        [0;4]
    };
    let units = mixed_units(super::mr_mixed_motion(), packed, packed_scale);
    let (matrix, limit, sky) = far_motion.unwrap_or(([[0.; 4]; 4], -1., 0.));
    let mut pc = [0u32; 28];
    pc[..12].copy_from_slice(&[
        x,
        y,
        left,
        top,
        render[0],
        render[1],
        packed[0],
        packed[1],
        units[0].to_bits(),
        units[1].to_bits(),
        limit.to_bits(),
        sky.to_bits(),
    ]);
    for (dst, value) in pc[12..].iter_mut().zip(matrix.into_iter().flatten()) {
        *dst = value.to_bits();
    }
    let base_off = (idx * 6) as usize * pass.step as usize;
    let cpu = |slot: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: pass.cpu + base_off + slot * pass.step as usize,
    };
    let gpu0 = D3D12_GPU_DESCRIPTOR_HANDLE {
        ptr: pass.gpu + base_off as u64,
    };
    let mk_srv = |fmt: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    };
    let mk_uav = |fmt: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };
    // Match the initial and final states even if the recording is abandoned
    // before execution. No cross-list dependency on a previous transition.
    emit_transitions(
        list,
        textures
            .iter()
            .map(|r| {
                transition(
                    r,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )
            })
            .collect(),
    );
    unsafe {
        host.device
            .CreateShaderResourceView(color, Some(&mk_srv(cfmt)), cpu(0));
        host.device
            .CreateShaderResourceView(depth, Some(&mk_srv(dfmt)), cpu(1));
        host.device
            .CreateShaderResourceView(mv, Some(&mk_srv(mfmt)), cpu(2));
        host.device
            .CreateUnorderedAccessView(&textures[0], None, Some(&mk_uav(cfmt)), cpu(3));
        host.device.CreateUnorderedAccessView(
            &textures[1],
            None,
            Some(&mk_uav(DXGI_FORMAT_R32_FLOAT)),
            cpu(4),
        );
        host.device.CreateUnorderedAccessView(
            &textures[2],
            None,
            Some(&mk_uav(DXGI_FORMAT_R16G16_FLOAT)),
            cpu(5),
        );
        list.SetDescriptorHeaps(&[Some(pass.heap.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetComputeRoot32BitConstants(0, pc.len() as u32, pc.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, gpu0);
        list.SetPipelineState(&pass.pso);
        list.Dispatch(render[0].div_ceil(8), render[1].div_ceil(8), 1);
    }
    emit_transitions(
        list,
        textures
            .iter()
            .map(|r| {
                transition(
                    r,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                )
            })
            .collect(),
    );
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, Relaxed) {
        crate::vr::log_msg(&format!(
            "vr: MR lab resolved color/depth/raw motion for DLSS and AFW at {}x{} mixed_units={units:?}",
            render[0], render[1]
        ));
    }
    Some(textures)
}

// Keep at most two spare sets. Other sets remain exclusively owned by
// in-flight lists until HostList releases its deferred holds on reset.
struct MrLease {
    slot: u32,
    render: [u32; 2],
    format: DXGI_FORMAT,
    textures: [ID3D12Resource; 3],
}

struct MrPool {
    in_use: [bool; TABLES as usize],
    idle: Vec<([u32; 2], DXGI_FORMAT, [ID3D12Resource; 3])>,
}
static MR_POOL: std::sync::Mutex<MrPool> = std::sync::Mutex::new(MrPool {
    in_use: [false; TABLES as usize],
    idle: Vec::new(),
});

impl MrLease {
    fn take(device: &ID3D12Device, render: [u32; 2], format: DXGI_FORMAT) -> Option<Self> {
        let cached = {
            let mut pool = MR_POOL.lock().unwrap_or_else(|e| e.into_inner());
            pool.idle
                .retain(|(size, fmt, _)| *size == render && *fmt == format);
            pool.idle.pop()
        };
        let textures = if let Some((_, _, textures)) = cached {
            textures
        } else {
            let make = |fmt: DXGI_FORMAT| {
                let heap = D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(render[0]),
                    Height: render[1],
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: fmt,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                };
                let mut res: Option<ID3D12Resource> = None;
                // SAFETY: the device is live and the output is initialized by D3D12.
                unsafe {
                    device
                        .CreateCommittedResource(
                            &heap,
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            None,
                            &mut res,
                        )
                        .ok()?;
                }
                res
            };
            [
                make(format)?,
                make(DXGI_FORMAT_R32_FLOAT)?,
                make(DXGI_FORMAT_R16G16_FLOAT)?,
            ]
        };
        let mut pool = MR_POOL.lock().unwrap_or_else(|e| e.into_inner());
        let slot = pool.in_use.iter().position(|used| !used)?;
        pool.in_use[slot] = true;
        Some(Self {
            slot: slot as u32,
            render,
            format,
            textures,
        })
    }
}

impl Drop for MrLease {
    fn drop(&mut self) {
        let mut pool = MR_POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.in_use[self.slot as usize] = false;
        if pool.idle.len() < 2 {
            pool.idle
                .push((self.render, self.format, self.textures.clone()));
        }
    }
}

#[test]
fn verify_mr_resolve_shader() {
    crate::host::compile(MR_SOURCE, s!("CS_Downsample"), s!("cs_5_1")).unwrap();
}
