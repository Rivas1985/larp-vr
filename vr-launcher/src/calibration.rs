//! Offline editor for the calibration file shared by both renderers.
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const STARTERS: &str = include_str!("../../crates/larp-gpu/src/vr/weapon_defaults.ini");
const FILE: &str = "weapon_calibration.ini";
pub const LIMITS: [i32; 12] = [400, 300, 300, 60, 60, 90, 500, 300, 300, 90, 90, 180];
pub const DEFAULT: [i32; 12] = [0, 0, 0, -11, 0, 0, 0, 0, 0, 0, 0, 0];

// One editor per UI thread. F10 can save while the launcher is still open.
thread_local! {
    static OPEN: RefCell<Option<(PathBuf, u32, Option<String>)>> = const { RefCell::new(None) };
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("Cannot read weapon_calibration.ini"),
    }
}

fn id(key: &str) -> Option<u32> {
    u32::from_str_radix(key.trim().trim_start_matches("0x"), 16)
        .ok()
        .filter(|&k| k >= 0x10000)
}

fn current(text: &str) -> bool {
    text.lines().any(|s| {
        s.split_once('=')
            .is_some_and(|(k, v)| k.trim() == "support_from_model" && v.trim() == "1")
    })
}

fn entry(line: &str) -> Option<(u32, &str)> {
    let data = line
        .trim_start_matches('\u{feff}')
        .split(['#', ';'])
        .next()?;
    let (key, value) = data.split_once('=')?;
    Some((id(key)?, value.split('@').next()?.trim()))
}

fn offsets(raw: &str, modern: bool) -> Result<[i32; 12]> {
    let fields: Vec<i32> = raw
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    ensure!(
        matches!(fields.len(), 6 | 12),
        "Expected six or twelve calibration values"
    );
    let mut values = [0; 12];
    for (i, v) in fields
        .into_iter()
        .take(if modern { 12 } else { 6 })
        .enumerate()
    {
        values[i] = v.clamp(-LIMITS[i], LIMITS[i]);
    }
    Ok(values)
}

pub fn profiles(dir: &Path) -> Result<Vec<String>> {
    let text = read(&dir.join(FILE))?.unwrap_or_default();
    let keys: BTreeSet<_> = STARTERS
        .lines()
        .chain(text.lines())
        .filter_map(entry)
        .map(|(key, _)| format!("{key:08x}"))
        .collect();
    Ok(keys.into_iter().collect())
}

pub fn load(dir: &Path, model: &str) -> Result<[i32; 12]> {
    let key = id(model).context("Invalid weapon model ID")?;
    let path = dir.join(FILE);
    let source = read(&path)?;
    let text = source.as_deref().unwrap_or(STARTERS);
    let mut matches = text.lines().filter_map(entry).filter(|&(k, _)| k == key);
    let values = match matches.next() {
        Some((_, raw)) => offsets(raw, current(text))?,
        None => DEFAULT,
    };
    ensure!(
        matches.next().is_none(),
        "Duplicate calibration for {key:08x}"
    );
    OPEN.set(Some((path, key, source)));
    Ok(values)
}

pub fn save(dir: &Path, model: &str, values: Option<[i32; 12]>) -> Result<()> {
    let key = id(model).context("Invalid weapon model ID")?;
    let path = dir.join(FILE);
    let source = read(&path)?;
    let unchanged = OPEN.with_borrow(|open| {
        open.as_ref()
            .is_some_and(|(p, k, s)| *p == path && *k == key && *s == source)
    });
    ensure!(
        unchanged,
        "Calibration changed. Reload the weapon before saving."
    );
    let text = source.as_deref().unwrap_or(STARTERS);
    let modern = current(text);
    let values = values.filter(|v| *v != DEFAULT);
    if let Some(v) = values {
        for (n, limit) in v.into_iter().zip(LIMITS) {
            ensure!((-limit..=limit).contains(&n), "Offset {n} outside ±{limit}");
        }
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut output = String::new();
    if !modern {
        // Rivas changed the support hand's origin. Migrate existing offsets as F10 does.
        output.push_str("support_from_model = 1");
        output.push_str(newline);
    }
    let format_values = |v: [i32; 12]| v.iter().map(i32::to_string).collect::<Vec<_>>().join(" ");
    let mut found = false;
    // Adding the header must not leave a BOM in front of the first weapon ID.
    for line in text.trim_start_matches('\u{feff}').split_inclusive('\n') {
        let Some((k, raw)) = entry(line) else {
            output.push_str(line);
            continue;
        };
        let replacement = if k == key {
            found = true;
            let Some(v) = values else { continue };
            v
        } else if !modern {
            offsets(raw, false)?
        } else {
            output.push_str(line);
            continue;
        };
        let (prefix, rest) = line.split_once('=').unwrap();
        output.push_str(prefix);
        output.push('=');
        output.push_str(&rest.replacen(raw, &format_values(replacement), 1));
    }
    if !found && let Some(v) = values {
        if !output.ends_with('\n') {
            output.push_str(newline);
        }
        output.push_str(&format!("{key:08x} = {}{newline}", format_values(v)));
    }
    if output == text {
        return Ok(());
    }
    if !modern && !text.is_empty() {
        let mut backup = NamedTempFile::new_in(dir)?;
        backup.write_all(text.as_bytes())?;
        backup
            .persist_noclobber(dir.join("weapon_calibration.old.ini"))
            .context(
                "Cannot back up legacy calibration. Preserve the existing .old.ini separately.",
            )?;
    }
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(output.as_bytes())?;
    tmp.as_file().sync_all()?;
    ensure!(
        read(&path)? == source,
        "Calibration changed during save. Reload the weapon."
    );
    if source.is_some() {
        tmp.persist(&path)?;
    } else {
        tmp.persist_noclobber(&path)?;
    }
    OPEN.set(Some((path, key, Some(output))));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_grip_and_reset() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let d = dir.path();
        let ids = profiles(d)?;
        assert_eq!(ids.len(), 9);
        let mut v = load(d, &ids[0])?;
        assert_eq!(v[0], 45);
        assert!(!d.join(FILE).exists());
        v[11] = -180;
        save(d, &ids[0], Some(v))?;
        assert_eq!(load(d, &ids[0])?, v);
        assert!(fs::read_to_string(d.join(FILE))?.contains("-180 @ -0.53442"));
        save(d, &ids[0], None)?;
        assert_eq!(load(d, &ids[0])?, DEFAULT);
        assert!(!fs::read_to_string(d.join(FILE))?.contains("-0.53442"));
        assert_eq!(load(d, &ids[1])?[0], 59);
        Ok(())
    }

    #[test]
    fn legacy_and_other_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let d = dir.path();
        let old = "\u{feff}0x1aaaa = 800 1 2 3 4 5 # name\n2bbbb = 0 0 0 0 0 0 1 2 3 4 5 6\n";
        fs::write(d.join(FILE), old)?;
        let v = load(d, "1aaaa")?;
        assert_eq!(v[0], 400);
        save(d, "1aaaa", Some(v))?;
        assert_eq!(
            fs::read_to_string(d.join("weapon_calibration.old.ini"))?,
            old
        );
        assert!(fs::read_to_string(d.join(FILE))?.contains("# name"));
        assert_eq!(load(d, "1aaaa")?, v);
        assert_eq!(load(d, "2bbbb")?, [0; 12]);
        fs::write(d.join(FILE), "F10 changed")?;
        assert!(save(d, "2bbbb", None).is_err());
        assert_eq!(fs::read_to_string(d.join(FILE))?, "F10 changed");
        Ok(())
    }
}
