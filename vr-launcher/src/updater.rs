use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use ring::digest;
use serde::Deserialize;
use ureq::http::Response;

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
    sha256: [u8; 32],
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
    digest: Option<String>,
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
    // Local builds can carry SemVer build metadata. The same upstream
    // release must not be offered as an upgrade over a local preview.
    let installed = normalize_tag(installed);
    let latest = normalize_tag(latest);
    installed.split('+').next() != latest.split('+').next()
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

    standalone_release(gh)
}

fn standalone_release(gh: GhRelease) -> Result<ReleaseInfo> {
    let asset = gh
        .assets
        .iter()
        .find(|a| a.name.ends_with(".zip") && a.name.contains("standalone"))
        .or_else(|| gh.assets.iter().find(|a| a.name.ends_with(".zip")))
        .context("No standalone .zip asset found on latest GitHub release")?;

    // Only the selected LARP-VR ZIP requires a digest. Other assets and
    // third-party mod releases may have a missing or null digest.
    let hex = asset.digest.as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("GitHub did not supply a valid SHA-256 for the update ZIP. Check Updates again later.")?;
    let mut sha256 = [0; 32];
    for (i, byte) in sha256.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(ReleaseInfo {
        tag: gh.tag_name.clone(),
        title: gh.name.unwrap_or_else(|| gh.tag_name.clone()),
        notes: gh.body.unwrap_or_default(),
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        size_bytes: asset.size,
        sha256,
    })
}

fn append_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    std::path::PathBuf::from(s)
}

/// Removes leftover `<exe>.old` and `<exe>.new` files created by a previous self-update.
pub fn cleanup_old_launcher() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = fs::remove_file(append_suffix(&exe, ".old"));
    let _ = fs::remove_file(append_suffix(&exe, ".new"));
}

fn files_identical(a: &Path, b: &Path) -> Result<bool> {
    let ma = fs::metadata(a)?;
    let mb = fs::metadata(b)?;
    if ma.len() != mb.len() {
        return Ok(false);
    }
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = vec![0u8; 64 * 1024];
    let mut bb = vec![0u8; 64 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Replaces the running launcher binary using Windows' rename-in-place pattern.
/// Returns `Ok(true)` if the binary changed and was replaced.
fn apply_self_update(current_exe: &Path, staged_new: &Path) -> Result<bool> {
    if !staged_new.is_file() {
        return Ok(false);
    }
    if files_identical(current_exe, staged_new).unwrap_or(false) {
        let _ = fs::remove_file(staged_new);
        return Ok(false);
    }
    let backup = append_suffix(current_exe, ".old");
    let _ = fs::remove_file(&backup);
    fs::rename(current_exe, &backup)
        .with_context(|| format!("Failed to move running launcher to {}", backup.display()))?;
    if let Err(e) = fs::rename(staged_new, current_exe) {
        // Roll back so the user is never left without the launcher executable.
        let _ = fs::rename(&backup, current_exe);
        return Err(e).with_context(|| {
            format!("Failed to install updated launcher to {}", current_exe.display())
        });
    }
    Ok(true)
}

/// Hash the download as it arrives. Keep one file handle through extraction
/// so a second updater cannot replace a verified file between close and open.
fn verified_download<R: Read>(
    release: &ReleaseInfo,
    mut request: impl FnMut(u64) -> Result<Response<R>>,
    install_dir: &Path,
    mut on_progress: impl FnMut(f32, String),
) -> Result<File> {
    let mut file = tempfile::tempfile_in(install_dir).context("Failed to create temporary download file")?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    let total = release.size_bytes;
    let mut downloaded = 0u64;
    if total == 0 {
        bail!("Empty update archive. Run Check Updates again.");
    }
    // Resume only within this operation. No partial ZIP is kept after an error or exit.
    const RETRIES: usize = 2;
    'transfer: for attempt in 0..=RETRIES {
        if attempt > 0 {
            on_progress(
                0.05 + 0.70 * (downloaded as f32 / total as f32),
                format!("Reconnecting to resume {} ({attempt}/{RETRIES})...", release.tag),
            );
        }
        let response = request(downloaded)?;
        let headers = response.headers().get_all("content-range");
        let mut ranges = headers.iter();
        match response.status().as_u16() {
            200 if ranges.next().is_none() => {
                // A server that ignores Range has started again from byte zero.
                if downloaded != 0 {
                    file.set_len(0)?;
                    file.rewind()?;
                    hash = digest::Context::new(&digest::SHA256);
                    downloaded = 0;
                }
            }
            206 if downloaded > 0 => {
                let expected = format!("bytes {downloaded}-{}/{total}", total - 1);
                if ranges.next().map(|v| v.as_bytes()) != Some(expected.as_bytes())
                    || ranges.next().is_some()
                {
                    bail!("Unexpected Content-Range while resuming update.");
                }
            }
            status => bail!("Unexpected update response (HTTP {status})."),
        }

        let mut reader = response.into_body();
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) if downloaded == total => break 'transfer,
                Ok(0) => continue 'transfer,
                Err(_) if downloaded < total && attempt < RETRIES => continue 'transfer,
                result => result.context("Download interrupted")?,
            };
            if n as u64 > total - downloaded {
                bail!("Update exceeds GitHub's reported size. Run Check Updates again.");
            }
            file.write_all(&buf[..n]).context("Disk write failed")?;
            hash.update(&buf[..n]);
            downloaded += n as u64;
            let frac = downloaded as f32 / total as f32;
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let tot_mb = total as f64 / (1024.0 * 1024.0);
            on_progress(
                0.05 + frac * 0.70,
                format!("Downloading {} ({mb:.1} / {tot_mb:.1} MB)...", release.tag),
            );
        }
    }
    if downloaded != total {
        bail!("Update download incomplete. Run Check Updates again.");
    }
    if hash.finish().as_ref() != release.sha256 {
        bail!("Update failed SHA-256 verification. No files were installed. Run Check Updates again.");
    }
    file.flush()?;
    file.rewind()?;
    Ok(file)
}

/// Downloads the standalone release zip and extracts it into `install_dir`,
/// preserving `game_path.txt`, `PDAFWPlugin.dll`, `xinput1_4.dll`, and `%LOCALAPPDATA%\larp\cache`.
/// If the release contains a newer launcher executable, it is swapped in via rename-in-place
/// and `Ok(true)` is returned so the caller can restart into the new binary.
pub fn download_and_install<F>(
    release: &ReleaseInfo,
    install_dir: &Path,
    mut on_progress: F,
) -> Result<bool>
where
    F: FnMut(f32, String),
{
    fs::create_dir_all(install_dir)
        .with_context(|| format!("create install dir {}", install_dir.display()))?;

    on_progress(0.02, format!("Downloading {}...", release.asset_name));

    let request = |offset: u64| {
        let mut req = ureq::get(&release.download_url)
            .header("User-Agent", "larp-vr-launcher/0.1")
            .header("Accept-Encoding", "identity");
        if offset != 0 {
            req = req.header("Range", format!("bytes={offset}-"));
        }
        req.call()
            .map(|response| response.map(|body| body.into_reader()))
            .context("Failed to download release archive")
    };
    let file = verified_download(release, request, install_dir, &mut on_progress)?;

    on_progress(0.76, format!("Extracting {}...", release.tag));

    let mut archive = zip::ZipArchive::new(file).context("Invalid zip archive")?;
    let total_entries = archive.len().max(1);

    // Stage any updated copy of the currently running launcher binary alongside it
    // (same volume so rename-in-place is atomic on Windows), while preserving user files.
    let current_exe = std::env::current_exe().ok();
    let current_exe_name = current_exe
        .as_ref()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()));
    let mut staged_launcher: Option<std::path::PathBuf> = None;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let mut is_self_exe = false;
        if let Some(fname) = rel_path.file_name().and_then(|n| n.to_str()) {
            let lower = fname.to_ascii_lowercase();
            if lower == "game_path.txt" || lower == "pdafwplugin.dll" || lower == "xinput1_4.dll" {
                continue;
            }
            if !entry.is_dir() && current_exe_name.as_deref() == Some(lower.as_str()) {
                is_self_exe = true;
            }
        }
        let dest = if is_self_exe {
            if let Some(exe) = current_exe.as_ref() {
                let staged = append_suffix(exe, ".new");
                staged_launcher = Some(staged.clone());
                staged
            } else {
                continue;
            }
        } else {
            install_dir.join(&rel_path)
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
                0.76 + frac * 0.22,
                format!("Extracting ({}/{})...", i + 1, total_entries),
            );
        }
    }

    drop(archive);
    if !install_dir.join("larp.exe").is_file() {
        if let Some(staged) = staged_launcher.as_ref() {
            let _ = fs::remove_file(staged);
        }
        bail!("Archive extracted, but larp.exe was not found in {}", install_dir.display());
    }
    fs::write(
        install_dir.join("larp-vr-version.txt"),
        format!("{}\r\n", release.tag),
    )?;
    let mut launcher_updated = false;
    if let (Some(exe), Some(staged)) = (current_exe.as_ref(), staged_launcher.as_ref()) {
        launcher_updated = apply_self_update(exe, staged)?;
    }
    on_progress(
        1.0,
        if launcher_updated {
            format!("Updated to {}! Restarting launcher...", release.tag)
        } else {
            format!("Updated to {}!", release.tag)
        },
    );
    Ok(launcher_updated)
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

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn fixture(hash: Option<&str>) -> GhRelease {
        serde_json::from_value(serde_json::json!({
            "tag_name": "v0.9.33",
            "assets": [
                {"name":"unrelated.zip", "browser_download_url":"https://example.com/ignored", "size":3},
                {"name":"larp-vr-v0.9.33-standalone-win64.zip",
                 "browser_download_url":"https://example.com/release", "size":3, "digest":hash}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn local_build_metadata_does_not_trigger_an_upgrade() {
        assert!(!is_update_available("v0.9.33+rivas", "0.9.33"));
        assert!(is_update_available("v0.9.33+rivas", "v0.9.34"));
        assert!(is_update_available("v0.9.33-beta", "v0.9.33"));
    }

    #[test]
    fn require_valid_digest_for_selected_zip() {
        for hash in [None, Some("sha256:ab"), Some("md5:abc"), Some(&SHA[7..])] {
            assert!(standalone_release(fixture(hash)).is_err());
        }
        let invalid = SHA.replacen("ba", "é", 1);
        assert!(standalone_release(fixture(Some(&invalid))).is_err());
        let release = standalone_release(fixture(Some(SHA))).unwrap();
        assert_eq!(release.download_url, "https://example.com/release");
    }

    #[test]
    fn interrupted_body_resumes_or_restarts_on_full_response() {
        struct Disconnect;
        impl Read for Disconnect {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::ConnectionReset.into())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let release = standalone_release(fixture(Some(SHA))).unwrap();
        for restart in [false, true] {
            let mut offsets = Vec::new();
            let request = |offset| -> Result<Response<Box<dyn Read>>> {
                offsets.push(offset);
                if offset == 0 {
                    return Ok(Response::new(Box::new(b"a".as_slice().chain(Disconnect))));
                }
                if restart {
                    return Ok(Response::new(Box::new(b"abc".as_slice())));
                }
                Ok(Response::builder().status(206)
                    .header("Content-Range", "bytes 1-2/3")
                    .body(Box::new(b"bc".as_slice()) as Box<dyn Read>)?)
            };
            let mut file = verified_download(&release, request, dir.path(), |_, _| {}).unwrap();
            assert_eq!(offsets, [0, 1]);
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"abc");
        }
    }

    #[test]
    fn reject_wrong_ranges_corruption_and_repeated_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let release = standalone_release(fixture(Some(SHA))).unwrap();
        for (range, body, attempts) in [
            ("bytes 0-2/3", "bc", 2),
            ("bytes 1-1/3", "bc", 2),
            ("bytes 1-2/4", "bc", 2),
            ("bytes 1-2/3", "bd", 2),
            ("bytes 1-2/3", "", 3),
        ] {
            let mut calls = 0;
            let request = |offset| {
                calls += 1;
                if offset == 0 {
                    return Ok(Response::new(b"a".as_slice()));
                }
                Ok(Response::builder().status(206)
                    .header("Content-Range", range).body(body.as_bytes())?)
            };
            assert!(verified_download(&release, request, dir.path(), |_, _| {}).is_err());
            assert_eq!(calls, attempts);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn verify_before_rewinding_and_clean_up_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let release = standalone_release(fixture(Some(SHA))).unwrap();
        let mut file = verified_download(&release, |_| Ok(Response::new(&b"abc"[..])), dir.path(), |_, _| {}).unwrap();
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"abc");
        drop(file);
        for input in [b"ab".as_slice(), b"abd", b"abcd"] {
            assert!(verified_download(&release, |_| Ok(Response::new(input)), dir.path(), |_, _| {}).is_err());
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
