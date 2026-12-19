use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/egaliTechnology/larp-vr/releases/latest";
const KEROSENE_RELEASE_API: &str =
    "https://api.github.com/repos/ACDevkit/Kerosene/releases/latest";

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag: String,
    pub title: String,
    pub notes: String,
    pub asset_name: String,
    pub download_url: String,
    pub size_bytes: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

pub fn normalize_tag(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn is_update_available(installed: &str, latest: &str) -> bool {
    if latest.trim().is_empty() {
        return false;
    }
    if installed.trim().is_empty() || installed.contains("untracked") {
        return true;
    }
    normalize_tag(installed) != normalize_tag(latest)
}

pub fn fetch_latest_release() -> Result<ReleaseInfo> {
    let mut resp = ureq::get(LATEST_RELEASE_API)
        .header("User-Agent", "larp-vr-launcher/0.1")
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("Failed to reach GitHub Releases API")?;

    let gh: GhRelease = resp
        .body_mut()
        .read_json()
        .context("Failed to parse GitHub release JSON")?;

    let asset = gh
        .assets
        .iter()
        .find(|a| a.name.ends_with(".zip") && a.name.contains("standalone"))
        .or_else(|| gh.assets.iter().find(|a| a.name.ends_with(".zip")))
        .context("No standalone .zip asset found on latest GitHub release")?;

    Ok(ReleaseInfo {
        tag: gh.tag_name.clone(),
        title: gh.name.unwrap_or_else(|| gh.tag_name.clone()),
        notes: gh.body.unwrap_or_default(),
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        size_bytes: asset.size,
    })
}

/// Downloads the standalone release zip and extracts it into `install_dir`,
/// preserving `game_path.txt`, `PDAFWPlugin.dll`, and `%LOCALAPPDATA%\larp\cache`.
pub fn download_and_install<F>(
    release: &ReleaseInfo,
    install_dir: &Path,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(f32, String),
{
    fs::create_dir_all(install_dir)
        .with_context(|| format!("create install dir {}", install_dir.display()))?;

    let tmp_zip = install_dir.join(".larp-vr-update.tmp.zip");
    on_progress(0.02, format!("Downloading {}...", release.asset_name));

    let resp = ureq::get(&release.download_url)
        .header("User-Agent", "larp-vr-launcher/0.1")
        .call()
        .context("Failed to download release archive")?;

    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(release.size_bytes)
        .max(1);

    let mut reader = resp.into_body().into_reader();
    let mut out = File::create(&tmp_zip).context("Failed to create temporary download file")?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        let n = reader.read(&mut buf).context("Download interrupted")?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).context("Disk write failed")?;
        downloaded += n as u64;
        let frac = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
        let mb = downloaded as f64 / (1024.0 * 1024.0);
        let tot_mb = total as f64 / (1024.0 * 1024.0);
        on_progress(
            0.05 + frac * 0.70,
            format!("Downloading {} ({mb:.1} / {tot_mb:.1} MB)...", release.tag),
        );
    }
    out.flush()?;
    drop(out);

    on_progress(0.76, format!("Extracting {}...", release.tag));

    let file = File::open(&tmp_zip).context("Open downloaded zip")?;
    let mut archive = zip::ZipArchive::new(file).context("Invalid zip archive")?;
    let total_entries = archive.len().max(1);

    // Never overwrite the currently running launcher binary or user's PDAFWPlugin.dll / game_path.txt
    let current_exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()));

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        if let Some(fname) = rel_path.file_name().and_then(|n| n.to_str()) {
            let lower = fname.to_ascii_lowercase();
            if lower == "game_path.txt" || lower == "pdafwplugin.dll" || lower == "xinput1_4.dll" {
                continue;
            }
            if current_exe_name.as_deref() == Some(lower.as_str()) {
                continue;
            }
        }
        let dest = install_dir.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&dest)?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut dst_file = File::create(&dest).with_context(|| {
                format!(
                    "Could not write {} (is larp.exe still running?)",
                    dest.display()
                )
            })?;
            std::io::copy(&mut entry, &mut dst_file)?;
        }
        if i % 8 == 0 || i + 1 == total_entries {
            let frac = (i + 1) as f32 / total_entries as f32;
            on_progress(
                0.76 + frac * 0.22,
                format!("Extracting ({}/{})...", i + 1, total_entries),
            );
        }
    }

    let _ = fs::remove_file(&tmp_zip);
    if !install_dir.join("larp.exe").is_file() {
        bail!("Archive extracted, but larp.exe was not found in {}", install_dir.display());
    }
    fs::write(
        install_dir.join("larp-vr-version.txt"),
        format!("{}\r\n", release.tag),
    )?;
    on_progress(1.0, format!("Updated to {}!", release.tag));
    Ok(())
}

pub fn fetch_latest_kerosene_tag() -> Result<String> {
    let mut resp = ureq::get(KEROSENE_RELEASE_API)
        .header("User-Agent", "larp-vr-launcher/0.1")
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("Failed to reach Kerosene GitHub Releases API")?;

    let gh: GhRelease = resp
        .body_mut()
        .read_json()
        .context("Failed to parse Kerosene release JSON")?;

    Ok(gh.tag_name)
}

/// Downloads and installs the optional Kerosene mod menu (kerosene.gg / ViceHook)
/// for `larp` into `install_dir`: places `xinput1_4.dll` beside `larp.exe` and
/// `ViceHook.dll`, `Kerosene.asi`, and `Kerosene/` inside `install_dir\mods\`.
pub fn install_kerosene<F>(install_dir: &Path, mut on_progress: F) -> Result<String>
where
    F: FnMut(f32, String),
{
    fs::create_dir_all(install_dir)
        .with_context(|| format!("create install dir {}", install_dir.display()))?;

    on_progress(0.05, "Checking latest Kerosene release...".to_string());
    let mut resp = ureq::get(KEROSENE_RELEASE_API)
        .header("User-Agent", "larp-vr-launcher/0.1")
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("Failed to reach Kerosene GitHub Releases API")?;

    let gh: GhRelease = resp
        .body_mut()
        .read_json()
        .context("Failed to parse Kerosene release JSON")?;

    let asset = gh
        .assets
        .iter()
        .find(|a| a.name.ends_with("-larp.zip"))
        .context("No larp-compatible zip asset found on latest Kerosene release")?;

    let tmp_zip = install_dir.join(".kerosene-install.tmp.zip");
    on_progress(0.12, format!("Downloading {}...", asset.name));

    let dl = ureq::get(&asset.browser_download_url)
        .header("User-Agent", "larp-vr-launcher/0.1")
        .call()
        .context("Failed to download Kerosene archive")?;

    let total = dl
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(asset.size);

    let mut reader = dl.into_body().into_reader();
    let mut out = File::create(&tmp_zip).context("Create temporary Kerosene zip")?;
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = reader.read(&mut buf).context("Read Kerosene download stream")?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).context("Write temporary Kerosene zip")?;
        done += n as u64;
        if total > 0 {
            let frac = (done as f64 / total as f64).clamp(0.0, 1.0) as f32;
            on_progress(
                0.12 + frac * 0.58,
                format!(
                    "Downloading {} ({:.1} / {:.1} MB)...",
                    asset.name,
                    done as f64 / (1024.0 * 1024.0),
                    total as f64 / (1024.0 * 1024.0)
                ),
            );
        }
    }
    drop(out);

    on_progress(0.72, format!("Extracting Kerosene {}...", gh.tag_name));
    let file = File::open(&tmp_zip).context("Open downloaded Kerosene zip")?;
    let mut archive = zip::ZipArchive::new(file).context("Invalid Kerosene zip archive")?;
    let total_entries = archive.len().max(1);

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let norm = rel_path.to_string_lossy().replace('\\', "/");
        let lower = norm.to_ascii_lowercase();

        // Kerosene's larp zip ships `bin/xinput1_4.dll` for bin\larp.exe layouts;
        // LARP-VR keeps larp.exe at the root of install_dir, so place the loader beside it.
        let dest = if lower == "bin/xinput1_4.dll" {
            install_dir.join("xinput1_4.dll")
        } else if lower.starts_with("mods/") {
            install_dir.join(&rel_path)
        } else {
            continue;
        };

        if entry.is_dir() {
            fs::create_dir_all(&dest)?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut dst_file = File::create(&dest).with_context(|| {
                format!(
                    "Could not write {} (is larp.exe still running?)",
                    dest.display()
                )
            })?;
            std::io::copy(&mut entry, &mut dst_file)?;
        }
        if i % 8 == 0 || i + 1 == total_entries {
            let frac = (i + 1) as f32 / total_entries as f32;
            on_progress(
                0.72 + frac * 0.26,
                format!("Extracting Kerosene ({}/{})...", i + 1, total_entries),
            );
        }
    }

    let _ = fs::remove_file(&tmp_zip);
    if !install_dir.join("xinput1_4.dll").is_file()
        || !install_dir.join("mods").join("Kerosene.asi").is_file()
    {
        bail!("Kerosene extraction completed, but expected loader/plugin files were missing.");
    }
    let kdir = install_dir.join("mods").join("Kerosene");
    let _ = fs::create_dir_all(&kdir);
    let _ = fs::write(kdir.join("kerosene-version.txt"), format!("{}\r\n", gh.tag_name));
    on_progress(1.0, format!("Installed Kerosene {}!", gh.tag_name));
    Ok(gh.tag_name)
}

/// Removes Kerosene & ViceHook from `install_dir` (preserves unrelated user addons if any).
pub fn remove_kerosene(install_dir: &Path) -> Result<()> {
    let loader = install_dir.join("xinput1_4.dll");
    if loader.is_file() {
        fs::remove_file(&loader).context("Could not remove xinput1_4.dll (is larp.exe running?)")?;
    }
    let mods = install_dir.join("mods");
    for name in ["ViceHook.dll", "Kerosene.asi", "ViceHook.log", "ViceHookLoader.log"] {
        let p = mods.join(name);
        if p.is_file() {
            let _ = fs::remove_file(p);
        }
    }
    let kdir = mods.join("Kerosene");
    if kdir.is_dir() {
        let _ = fs::remove_dir_all(kdir);
    }
    if mods.is_dir()
        && fs::read_dir(&mods)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false)
    {
        let _ = fs::remove_dir(&mods);
    }
    Ok(())
}
