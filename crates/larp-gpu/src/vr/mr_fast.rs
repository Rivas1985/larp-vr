//! One geometry invocation per triangle. Broadcast only to intersected tiles.
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

fn source(vs: &[u8]) -> Option<String> {
    let container = larp_shader::Container::parse(vs).ok()?;
    let data = container.part(larp_shader::FourCC::OSG1)?.data;
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
    };
    let count = word(0)? as usize;
    let base = word(4)? as usize;
    if count == 0 || count > 128 {
        return None;
    }
    let mut fields = String::new();
    let mut copy = String::new();
    let mut position = None;
    let mut components = 2;
    for i in 0..count {
        let at = base + 32 * i;
        if word(at)? != 0 {
            return None;
        }
        let tail = data.get(word(at + 4)? as usize..)?;
        let name = std::str::from_utf8(&tail[..tail.iter().position(|&c| c == 0)?]).ok()?;
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return None;
        }
        let idx = word(at + 8)?;
        let ty = match word(at + 16)? {
            1 => "uint",
            2 => "int",
            3 => "float",
            _ => return None,
        };
        let mask = *data.get(at + 24)?;
        let width = mask.count_ones();
        components += width;
        if mask == 0 || mask > 15 {
            return None;
        }
        let semantic = match word(at + 12)? {
            1 if mask == 15 && ty == "float" && idx == 0 => {
                position = Some(i);
                "SV_Position".to_owned()
            }
            0 | 2 | 3 => format!("{name}{idx}"),
            _ => return None,
        };
        writeln!(fields, "{ty}{width} f{i} : {semantic};").ok()?;
        writeln!(copy, "o.f{i}=v[j].f{i};").ok()?;
    }
    let pos = position?;
    let regions = if super::mr_lab::columns() { 3 } else { 9 };
    let (instances, vertices) = if regions == 3 && components * 9 <= 1024 {
        (1, 9)
    } else if components * 27 <= 1024 {
        (1, 27)
    } else if components * 9 <= 1024 {
        (3, 9)
    } else {
        return None;
    };
    let fovea = (super::active_foveated_dlss_pct().clamp(20, 85) as f32) / 100.0;
    let (near, far) = if super::mr_lab::tracked() {
        ((fovea - 0.275).max(0.0), (fovea + 0.275).min(1.0))
    } else {
        ((fovea - 0.02).max(0.0), (fovea + 0.02).min(1.0))
    };
    Some(format!(
        r#"
struct VSOut {{ {fields} }};
struct GSOut {{ {fields} uint vp : SV_ViewportArrayIndex; uint id : SV_PrimitiveID; }};
// Homogeneous half spaces avoid divisions at the near plane. Overlap the
// split by 0.02 NDC on either side so alignment rounding cannot open gaps.
uint bands(float3 p, float3 w) {{
    uint lo = any(p <= -{near}*w) ? 1u : 0u;
    uint mid = any(p >= -{far}*w) && any(p <= {far}*w) ? 2u : 0u;
    uint hi = any(p >= {near}*w) ? 4u : 0u;
    return lo | mid | hi;
}}
[instance({instances})]
[maxvertexcount({vertices})]
void main(triangle VSOut v[3], uint primitive : SV_PrimitiveID, uint row : SV_GSInstanceID, inout TriangleStream<GSOut> streamOut) {{
    GSOut o;
    float4 a=v[0].f{pos}, b=v[1].f{pos}, c=v[2].f{pos};
    float3 w=float3(a.w,b.w,c.w);
    uint x=bands(float3(a.x,b.x,c.x),w);
    uint y=bands(-float3(a.y,b.y,c.y),w);
    uint mask=((y&1u)?x:0u) | ((y&2u)?(x<<3):0u) | ((y&4u)?(x<<6):0u);
    if ({regions}u==3u) mask=x;
    if (!all(w>0)) mask = 511u;
    [loop] for(uint k = row * ({regions}u/{instances}u); k < (row+1u)*({regions}u/{instances}u); ++k) {{
        if ((mask & (1u<<k)) == 0u) continue;
        [unroll] for(uint j=0;j<3;j++) {{
            {copy}
            o.vp = k;
            o.id = primitive;
            streamOut.Append(o);
        }}
        streamOut.RestartStrip();
    }}
}}
"#
    ))
}

// Offline compiler for the lab. Never invoke a tool on the game path.
fn compile_dxil(src: &str) -> Option<Arc<[u8]>> {
    use std::os::windows::process::CommandExt;
    let exe = std::path::PathBuf::from(std::env::var_os("LARP_MR_DXC")?);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_MR_GS_CACHE")?);
    if !exe.is_absolute() || !dir.is_absolute() {
        return None;
    }
    let stem = dir.join(blake3::hash(src.as_bytes()).to_hex().as_str());
    let input = stem.with_extension("hlsl");
    let output = stem.with_extension("dxil");
    std::fs::write(&input, src).ok()?;
    let result = std::process::Command::new(exe)
        .creation_flags(0x08000000)
        .args(["-T", "gs_6_6", "-E", "main", "-HV", "2021", "-O3", "-Fo"])
        .arg(&output)
        .arg(&input)
        .output()
        .ok()?;
    if !result.status.success() {
        tracing::warn!(
            "MR GS compile failed {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return None;
    }
    Some(Arc::from(std::fs::read(output).ok()?))
}
fn shader(vs: &[u8]) -> Option<Arc<[u8]>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<[u8]>>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().ok()?;
    cache
        .entry(source(vs)?)
        .or_insert_with_key(|src| {
            if std::env::var_os("LARP_MR_DXC").is_some() {
                compile_dxil(src)
            } else {
                crate::host::compile(src, s!("main"), s!("gs_5_1"))
                    .ok()
                    .map(Arc::from)
            }
        })
        .clone()
}

pub(crate) fn make(
    device: &ID3D12Device,
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    vs: &[u8],
) -> Option<ID3D12PipelineState> {
    if desc.GS.BytecodeLength != 0
        || desc.HS.BytecodeLength != 0
        || desc.DS.BytecodeLength != 0
        || desc.StreamOutput.NumEntries != 0
        || desc.PrimitiveTopologyType != D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE
    {
        return None;
    }
    let code = shader(vs)?;
    // SAFETY: the root signature is ManuallyDrop and all other fields are
    // plain data. Borrow the original COM reference through the synchronous call.
    let mut modified = unsafe { std::ptr::read(desc) };
    modified.GS = D3D12_SHADER_BYTECODE {
        pShaderBytecode: code.as_ptr().cast(),
        BytecodeLength: code.len(),
    };
    modified.CachedPSO = Default::default();
    // No vendor extensions. The root signature has no geometry bindings.
    match unsafe { device.CreateGraphicsPipelineState(&modified) } {
        Ok(p) => Some(p),
        Err(e) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| tracing::warn!(?e, "MR geometry PSO rejected"));
            None
        }
    }
}
