use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{ALTERNATE_AER_INDEX, GAME_EXE, LauncherConfig, data_dir, normalize_game_dir};

fn set_cpu_profile(cmd: &mut Command, cfg: &LauncherConfig) {
    cmd.env("LARP_CORES", if cfg.cpu_cores == 1 { "free" } else { "fast" });
    if (1..=4).contains(&cfg.cpu_workers) {
        cmd.env("LARP_SUBRENDER_WORKERS", (cfg.cpu_workers + 4).to_string());
    } else {
        // Auto lets the runtime size its worker pool from the available cores.
        cmd.env_remove("LARP_SUBRENDER_WORKERS");
    }
}

fn set_dlss_presets(cmd: &mut Command, cfg: &LauncherConfig) {
    let dlss_preset = match cfg.dlss_preset {
        1 => "K",
        2 => "L",
        _ => "M",
    };
    cmd.env("LARP_DLSS_PRESET", dlss_preset);
    cmd.env("LARP_RR_PRESET", match cfg.rr_preset {
        1 => "e",
        2 => "f",
        _ => "auto",
    });
}

fn set_center_scale(cmd: &mut Command, cfg: &LauncherConfig, nonlinear: bool) {
    if nonlinear {
        cmd.env("LARP_MR_SUPERSAMPLE", cfg.nonlinear_center_pct().to_string());
    } else {
        cmd.env_remove("LARP_MR_SUPERSAMPLE");
    }
}

fn find_dxc(runtime: &std::path::Path) -> std::path::PathBuf {
    let bundled = runtime.join("dxc.exe");
    if bundled.is_file() {
        return bundled;
    }
    let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let pinned = kits.join(r"10.0.22621.0\x64\dxc.exe");
    if pinned.is_file() {
        return pinned;
    }
    if let Ok(entries) = std::fs::read_dir(kits) {
        let mut versions: Vec<_> = entries
            .flatten()
            .map(|e| e.path().join(r"x64\dxc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return latest;
        }
    }
    bundled
}

use crate::config::NATIVE_STEREO;

fn deferred_lists_for_launch(vr_mode: bool, stereo_mode: i32, rt_per_eye: bool, preference: i32) -> &'static str {
    // Per-eye RT needs the camera from the title's recording thread.
    if vr_mode && (stereo_mode == NATIVE_STEREO
        || (rt_per_eye && matches!(stereo_mode, 2 | 3 | 5 | ALTERNATE_AER_INDEX)))
    {
        return "0";
    }
    match preference {
        1 => "0",
        2 => "auto",
        _ => "1",
    }
}

pub fn launch_game(cfg: &LauncherConfig, vr_mode: bool) -> Result<()> {
    let nonlinear = vr_mode && cfg.stereo_mode == 8;
    let runtime = if nonlinear { cfg.install_dir.join("nonlinear") } else { cfg.install_dir.clone() };
    let larp_exe = runtime.join("larp.exe");
    let dxc = find_dxc(&runtime);
    if nonlinear {
        if cfg.upscaler != 1 || !(20..=85).contains(&cfg.foveated_dlss_pct) || cfg.vrs_mode != 0 || cfg.foveal_scale_index != 0 {
            bail!("Nonlinear AFW requires NVIDIA DLSS, Cheeky foveated DLSS enabled (20-85%), VRS off and the default foveal render scale.");
        }
        // Install-PureDark-AFW.cmd verifies the plugin before staging both copies.
        let nl_pd = runtime.join("PDAFWPlugin.dll");
        for path in [larp_exe.clone(), dxc.clone(), nl_pd,
            runtime.join("lights/48e74d16cbfa45e3.dxil"), runtime.join("lights/48e74d16cbfa45e3.key"),
            runtime.join("shader-replace/191ecaed66eea3b1.compute.dxil")] {
            if !path.is_file() { bail!("Nonlinear component missing at {}. Select regular AFW or restore the test components.",path.display()); }
        }
    }
    if !larp_exe.is_file() {
        bail!(
            "larp.exe not found in {}. Click Install / Update first.",
            cfg.install_dir.display()
        );
    }
    let game_dir = normalize_game_dir(&cfg.game_dir);
    let game_exe = game_dir.join(GAME_EXE);
    if !game_exe.is_file() {
        bail!(
            "{GAME_EXE} not found in {}. Select your game folder first.",
            game_dir.display()
        );
    }

    cfg.save_for_mode(vr_mode)
        .context("Failed to save settings before launch")?;

    let mut cmd = Command::new(&larp_exe);
    if !nonlinear {
        set_cpu_profile(&mut cmd, cfg);
    }
    cmd.current_dir(&runtime)
        .arg("run")
        .arg(&game_exe)
        .arg("--execute");

    set_center_scale(&mut cmd, cfg, nonlinear);
    // Bundled shaders & upscaler runtimes
    if nonlinear {
        for key in ["LAB","NATIVE_XR","FAST","MIXED","MATCH_CENTER","STOCK_DENSITY","LOGICAL"] {
            cmd.env(format!("LARP_MR_{key}"),"1");
        }
        let outer = match cfg.nonlinear_outer {
            1 => "2",
            2 => "1",
            _ => "3",
        };
        let columns = if cfg.nonlinear_grid == 1 { "0" } else { "1" };
        cmd.env("LARP_MR_COLUMNS", columns)
            .env("LARP_MR_OUTER", outer).env("LARP_MR_STEREO_SCALE","1.00")
            .env("LARP_MR_FAR_MOTION","0").env("LARP_MR_DXC",&dxc)
            .env("LARP_MR_LIGHTS", runtime.join("lights"))
            .env("LARP_MR_GS_CACHE",runtime.join("gs-cache"))
            .env_remove("LARP_MR_CENTER")
            .env_remove("LARP_VR_FAKE_HEAD").env_remove("LARP_TEST_POSE_FILE");
        if cfg.nonlinear_gaze {
            cmd.env("LARP_MR_GAZE", "1");
        } else {
            cmd.env_remove("LARP_MR_GAZE");
        }
    }
    let shader_dir = runtime.join("shader-replace");
    if shader_dir.is_dir() {
        cmd.env("LARP_SHADER_REPLACE", &shader_dir);
    }
    let dlss_dir = cfg.install_dir.join("dlss");
    if dlss_dir.is_dir() {
        cmd.env("LARP_DLSS_PATH", &dlss_dir);
    }
    let fsr_dir = cfg.install_dir.join("fsr");
    if fsr_dir.is_dir() {
        cmd.env("LARP_FSR_PATH", &fsr_dir);
    }

    let data_dir = data_dir();
    cmd.env("LARP_DATA_DIR", &data_dir);
    cmd.env("LARP_TITLE_WATCHDOG", "0");
    if std::env::var_os("RUST_LOG").is_none_or(|v| v.is_empty()) {
        cmd.env("RUST_LOG", "warn,larp_gpu::vr=info");
    }

    if vr_mode {
        if !nonlinear && cfg.level_recenter { cmd.env("LARP_LEVEL_RECENTER", "1"); }
        if !nonlinear && cfg.pitched_yaw { cmd.env("LARP_PITCHED_YAW", "1"); }
        if !nonlinear && cfg.osr_cabin { cmd.env("LARP_OSR_CABIN", "1"); }
        cmd.env("LARP_VR", "1");
        cmd.env("LARP_VR_HEAD", "1");
        cmd.env("LARP_VR_MAX_EYE", "auto");
        cmd.env("LARP_VR_FOV", "auto");
        cmd.env("LARP_VR_ROOMSTEP", if cfg.roomstep { "1" } else { "0" });
        cmd.env(
            "LARP_VR_VEH_TILT",
            format!("{:.2}", cfg.veh_tilt_pct as f32 / 100.0),
        );
        if cfg.pose_export {
            cmd.env("LARP_VR_POSE_EXPORT", "1");
        }
    } else {
        cmd.env("LARP_VR", "0");
    }

    // Explicit title diagnostics can remove the histories entirely.
    let denoisers = std::env::var("LARP_TITLE_DENOISERS").unwrap_or_default();
    let histories = denoisers.trim() != "0" && !denoisers.trim().eq_ignore_ascii_case("histories");
    cmd.env(
        "LARP_DEFER_LISTS",
        deferred_lists_for_launch(vr_mode, cfg.stereo_mode, cfg.rt_per_eye && histories, cfg.defer_lists),
    );

    let mip_bias = match cfg.mip_bias {
        1 => "auto",
        2 => "-1.0",
        3 => "-1.5",
        4 => "-2.0",
        5 => "off",
        _ => "auto-soft",
    };
    cmd.env("LARP_MIP_BIAS", mip_bias);

    let ram_trim = match cfg.ram_trim {
        1 => "1",
        2 => "0",
        _ => "auto",
    };
    cmd.env("LARP_RAM_TRIM", ram_trim);

    cmd.env("LARP_ANISOTROPY", "16");

    set_dlss_presets(&mut cmd, cfg);

    // Enable mimalloc 2 MB Large OS Pages on systems with > 16 GiB RAM (safe fallback if
    // SeLockMemoryPrivilege is not granted; adapted from larp-more-better v0.8.0).
    if system_ram_gb() > 16 && std::env::var_os("MIMALLOC_ALLOW_LARGE_OS_PAGES").is_none() {
        cmd.env("MIMALLOC_ALLOW_LARGE_OS_PAGES", "1");
    }

    if cfg.skip_intro {
        cmd.arg("--").arg("-skipToIIS");
    }

    cmd.spawn()
        .with_context(|| format!("Failed to start {}", larp_exe.display()))?;
    Ok(())
}

pub fn run_puredark_installer(cfg: &LauncherConfig) -> Result<()> {
    let script = cfg.install_dir.join("Install-PureDark-AFW.cmd");
    if !script.is_file() {
        bail!(
            "Install-PureDark-AFW.cmd not found in {}",
            cfg.install_dir.display()
        );
    }
    Command::new("cmd")
        .current_dir(&cfg.install_dir)
        .args(["/C", "start", "", "cmd", "/C"])
        .arg(&script)
        .spawn()
        .context("Failed to start PureDark AFW installer")?;
    Ok(())
}

pub fn open_path_in_explorer(path: &std::path::Path) {
    let _ = Command::new("explorer").arg(path).spawn();
}

#[cfg(windows)]
fn system_ram_gb() -> u64 {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut ms = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
        ms.ull_total_phys / (1024 * 1024 * 1024)
    } else {
        0
    }
}

#[cfg(not(windows))]
fn system_ram_gb() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::{ALTERNATE_AER_INDEX, deferred_lists_for_launch, set_center_scale, Command, LauncherConfig};

    #[test]
    fn cpu_profiles_set_concrete_defaults_and_restore_auto_workers() {
        let mut cfg = LauncherConfig::default();
        let mut cmd = Command::new("larp.exe");
        for (index, workers) in [(0, None), (1, Some("5")), (2, Some("6")), (3, Some("7")), (4, Some("8")), (0, None)] {
            cfg.cpu_workers = index;
            for cores in 0..=1 {
                cfg.cpu_cores = cores;
                super::set_cpu_profile(&mut cmd, &cfg);
                let vars = cmd.get_envs().collect::<Vec<_>>();
                assert_eq!(vars.len(), 2);
                assert!(vars.contains(&("LARP_SUBRENDER_WORKERS".as_ref(), workers.map(|w| w.as_ref()))));
                let mode = if cores == 0 { "fast" } else { "free" };
                assert!(vars.contains(&("LARP_CORES".as_ref(), Some(mode.as_ref()))));
            }
        }
    }

    #[test]
    fn rr_preset_does_not_override_super_resolution() {
        let mut cfg = LauncherConfig::default();
        for (sr, model) in [(0, "M"), (1, "K"), (2, "L")] {
            cfg.dlss_preset = sr;
            for (rr, preset) in [(0, "auto"), (1, "e"), (2, "f"), (-1, "auto")] {
                cfg.rr_preset = rr;
                let mut cmd = Command::new("larp.exe");
                super::set_dlss_presets(&mut cmd, &cfg);
                let vars = cmd.get_envs().collect::<Vec<_>>();
                assert!(vars.contains(&("LARP_DLSS_PRESET".as_ref(), Some(model.as_ref()))));
                assert!(vars.contains(&("LARP_RR_PRESET".as_ref(), Some(preset.as_ref()))));
            }
        }
    }

    #[test]
    fn center_scale_is_only_passed_to_nonlinear() {
        let mut cfg = LauncherConfig::default();
        let mut cmd = Command::new("larp.exe");
        for (index, value) in [(0, "100"), (1, "125"), (2, "150"), (3, "175"), (4, "100"), (-1, "100")] {
            cfg.nonlinear_center_index = index;
            set_center_scale(&mut cmd, &cfg, true);
            assert_eq!(cmd.get_envs().next(), Some(("LARP_MR_SUPERSAMPLE".as_ref(), Some(value.as_ref()))));
            set_center_scale(&mut cmd, &cfg, false);
            assert_eq!(cmd.get_envs().next(), Some(("LARP_MR_SUPERSAMPLE".as_ref(), None)));
        }
    }

    #[test]
    fn per_eye_rt_and_native_stereo_disable_deferred_lists_only_in_vr() {
        for (preference, saved) in [(0, "1"), (1, "0"), (2, "auto")] {
            for mode in [2, 3, 5, ALTERNATE_AER_INDEX] {
                assert_eq!(deferred_lists_for_launch(true, mode, true, preference), "0");
                assert_eq!(deferred_lists_for_launch(true, mode, false, preference), saved);
            }
            for fix in [false, true] {
                for mode in [0, 1, 4, 6, 7, 8] {
                    assert_eq!(deferred_lists_for_launch(true, mode, fix, preference), saved);
                }
                assert_eq!(deferred_lists_for_launch(true, super::NATIVE_STEREO, fix, preference), "0");
                for mode in 0..=super::NATIVE_STEREO {
                    assert_eq!(deferred_lists_for_launch(false, mode, fix, preference), saved);
                }
            }
        }
    }
}
