//! Builds the D3D12 helpers and the optional VR history pipelines for Windows.

#[path = "../../shaders/dxc.rs"]
mod compiler;

fn vr_history_shaders() {
    let compiler = compiler::dxc();
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let reflection = "src/xr/reflections/snapshot.hlsl";
    let gi = "src/xr/gi/stereo_gi.hlsl";
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-changed=../../shaders/dxc.rs");
    println!("cargo:rerun-if-changed={reflection}");
    println!("cargo:rerun-if-changed={gi}");
    let mask="src/vr/dual/decal/mask.hlsl";
    println!("cargo:rerun-if-changed={mask}");
    for (source, name, define) in [
        (gi, "stereo_gi.dxil", None),
        (mask, "native-mask.dxil", None),
        (reflection, "reflection-p35-opaque.dxil", Some("REFLECTION_ALPHA=0")),
        (reflection, "reflection-p35-alpha.dxil", Some("REFLECTION_ALPHA=1")),
    ] {
        let mut command = std::process::Command::new(&compiler);
        command.args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"]);
        if let Some(value) = define {
            command.args(["-D", value]);
        }
        let result = command.arg(source).arg("-Fo").arg(output.join(name))
            .output().unwrap_or_else(|e| panic!("cannot start {} for {source}: {e}", compiler.display()));
        assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    }
}

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    vr_history_shaders();
    native_probe_shaders();
    println!("cargo:rerun-if-changed=src/vr/pd.cpp");
    println!("cargo:rerun-if-changed=src/vr/pd_list.inl");
    println!("cargo:rerun-if-changed=src/vr/pd_prepare.inl");
    println!("cargo:rustc-link-lib=d3dcompiler");
    println!("cargo:rustc-link-lib=bcrypt");
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        // Avoid MSVC 17.10+ constexpr std::mutex ABI break (0xc0000005 in MSVCP140.dll!_Mtx_lock
        // on machines with Visual C++ Redistributable < 14.40).
        .define("_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR", None)
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .file("src/vr/pd.cpp")
        .warnings(false);
    // The shim catches what its counts throw (`d3d12ma/shim.cpp`); without
    // `/EHsc` MSVC catches it but runs no destructor on the way, so a lock
    // taken by a guard stays taken. GCC and Clang unwind by default.
    // (LarpCity PR #5691.)
    if build.get_compiler().is_like_msvc() {
        build.flag("/EHsc");
    }
    build.compile("larp_d3d12ma");
    // Keep MSVC's SEH in plain C, separate from the C++ shim's /EHsc.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    {
        cc::Build::new().file("d3d12ma/seh_guard.c").compile("larp_seh_guard");
    }
    // MinGW needs libuuid.a for D3D12MA's IID_IUnknown (PR #356).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-lib=uuid");
    }
}

include!("native_probes.rs");

// Keep stock shaders and the non-VR package intact. Compile an embedded version
// of each screen-space GI shader with one extra float3 in the host root data.
// Transform the ray once, just before traversal, including near/far retries.
fn native_probe_shaders() {
    use std::{fs, path::PathBuf, process::Command};
    println!("cargo:rerun-if-changed=native_probes.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let compiler = compiler::dxc();
    let mut variants = String::from("&[\n");
    let common_path = "../../shaders/replace/trace_shadow_rays.hlsli";
    println!("cargo:rerun-if-changed={common_path}");
    let common = fs::read_to_string(common_path).unwrap();
    let gi = PROBES.iter().map(|&(id, count, _, _)| (id, count, false));
    let local = LOCAL_SHADOWS.iter().map(|&(id, _)| (id, 1, true));
    for (id, count, shadow) in gi.chain(local) {
        let path = format!("../../shaders/replace/{id}.compute.hlsl");
        println!("cargo:rerun-if-changed={path}");
        let source = fs::read_to_string(path).unwrap();
        // Five tracers share a ray query helper, two have an inline query.
        // Expand only this private copy so the shipped shaders stay unchanged.
        let source = if shadow {
            source.replace("#include \"trace_shadow_rays.hlsli\"", &common)
        } else { source };
        let mut hlsl = String::new();
        let mut sites = 0;
        let mut cb = false;
        for line in source.lines() {
            if line.trim_start().starts_with("cbuffer ") && line.contains("register(b0, space0)") {
                cb = true;
            }
            if let Some((_, args)) = line.trim().split_once(".TraceRayInline(")
                && !line.trim_start().starts_with("//")
            {
                let ray = args.rsplit_once(',').unwrap().1.trim().strip_suffix(");").unwrap();
                assert!(ray.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
                if shadow {
                    hlsl.push_str(&format!("if (any(nativeProbeOffset != 0.0f)) {{ {ray}.Origin += nativeProbeOffset; }}\n"));
                } else {
                    hlsl.push_str(&format!("{ray}.Origin += nativeProbeOffset;\n"));
                }
                sites += 1;
            }
            hlsl.push_str(line);
            hlsl.push('\n');
            if cb && line.trim() == "{" {
                hlsl.push_str("    float3 nativeProbeOffset : packoffset(c5);\n");
                cb = false;
            }
        }
        assert_eq!(sites, count, "{id}");
        assert_eq!(hlsl.matches("float3 nativeProbeOffset").count(), 1);
        let src = out.join(format!("{id}.hlsl"));
        fs::write(&src, hlsl).unwrap();
        let result = Command::new(&compiler)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
            .arg(src).arg("-Fo").arg(out.join(format!("{id}.dxil"))).output().unwrap();
        assert!(result.status.success(), "{id}: {}", String::from_utf8_lossy(&result.stderr));
        variants.push_str(&format!("include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{id}.dxil\")) as &[u8],\n"));
    }
    fs::write(out.join("probe_variants.rs"), variants + "]").unwrap();
}
