//! Per-weapon grip calibration (LarpCity VR).
//!
//! Right-hand weapons are anchored to one canonical palm socket (`arm_ik`), which suits the
//! pistol but leaves other weapons offset or tilted in the hand. Each weapon model can carry its
//! own correction, tuned live in F10 > VR > Weapon Calibration and written on request to
//! `weapon_calibration.ini` beside `larp.exe` (like `bindings.ini`), which players can share:
//!
//! ```text
//! # model = forward_mm up_mm right_mm pitch_deg yaw_deg roll_deg
//! 1b06d571 = 12 -8 0 -4 2 0
//! ```
//!
//! Offsets are in the hand's frame: +forward along the forearm, +up out of the back of the
//! hand, +right to the right. Pitch turns the muzzle up, yaw to the right, roll clockwise as
//! seen from behind.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

/// Fields of one calibration, in the order of the F10 rows and the file.
pub const FIELDS: usize = 6;
/// Limits: millimetres for the first three, degrees for the rest.
pub const LIMITS: [i32; FIELDS] = [150, 150, 150, 60, 60, 90];

type Calib = [i16; FIELDS];

struct Table {
    /// In use now. Models without a correction are absent.
    live: HashMap<u32, Calib>,
    /// What the file holds, to tell unsaved changes.
    saved: HashMap<u32, Calib>,
    /// Models without a readable hash: their key is valid for this session only.
    session: HashSet<u32>,
}

static CURRENT: AtomicU32 = AtomicU32::new(0);
static SEEN_MS: AtomicU64 = AtomicU64::new(0);
static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("weapon_calibration.ini"))
}

fn parse(text: &str) -> HashMap<u32, Calib> {
    let mut map = HashMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        // Players may name their weapons after a `#` or `;`.
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        let Some((key, vals)) = line.split_once('=') else { continue };
        let Ok(id) = u32::from_str_radix(key.trim().trim_start_matches("0x"), 16) else { continue };
        let vals: Vec<i32> = vals.split_whitespace().map_while(|v| v.parse().ok()).collect();
        if vals.len() != FIELDS || id == 0 {
            continue;
        }
        let mut out = [0i16; FIELDS];
        for i in 0..FIELDS {
            out[i] = vals[i].clamp(-LIMITS[i], LIMITS[i]) as i16;
        }
        if out != [0; FIELDS] {
            map.insert(id, out);
        }
    }
    map
}

fn format(map: &HashMap<u32, Calib>) -> String {
    let mut keys: Vec<_> = map.keys().copied().collect();
    keys.sort_unstable();
    let mut text = String::from(
        "# LarpCity VR weapon calibration. Keep this file beside larp.exe; it loads by itself.\n\
         # Written by F10 > VR > Weapon Calibration > Save.\n\
         # model = forward_mm up_mm right_mm pitch_deg yaw_deg roll_deg\n",
    );
    for k in keys {
        let v = map[&k];
        text.push_str(&format!("{k:08x} = {} {} {} {} {} {}\n", v[0], v[1], v[2], v[3], v[4], v[5]));
    }
    text
}

fn with_table<R>(f: impl FnOnce(&mut Table) -> R) -> R {
    let mut table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    f(table.get_or_insert_with(|| {
        let saved = path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default();
        super::log_msg(&format!("vr: weapon calibration loaded for {} models", saved.len()));
        Table { live: saved.clone(), saved, session: HashSet::new() }
    }))
}

/// Called by the attachment hook every frame a weapon sits in the right hand. `stable` is
/// false when the key is not the model's hash. Returns true when the weapon has changed.
pub fn note_weapon_in_hand(id: u32, stable: bool) -> bool {
    if id == 0 {
        return false;
    }
    SEEN_MS.store(now_ms(), Relaxed);
    if CURRENT.swap(id, Relaxed) == id {
        return false;
    }
    if !stable {
        with_table(|t| t.session.insert(id));
    }
    true
}

/// The weapon model in the right hand, or 0 when none was seen in the last second.
pub fn current_weapon() -> u32 {
    if now_ms().saturating_sub(SEEN_MS.load(Relaxed)) > 1000 { 0 } else { CURRENT.load(Relaxed) }
}

/// The calibration of one weapon model (zeros when it has none).
pub fn weapon_calib(id: u32) -> [i16; FIELDS] {
    if id == 0 {
        return [0; FIELDS];
    }
    with_table(|t| t.live.get(&id).copied().unwrap_or([0; FIELDS]))
}

/// Uses `calib` for one weapon model from now on; [`save_weapon_calib`] writes it to the file.
pub fn set_weapon_calib(id: u32, calib: [i16; FIELDS]) {
    if id == 0 {
        return;
    }
    with_table(|t| {
        if calib == [0; FIELDS] {
            t.live.remove(&id);
        } else {
            t.live.insert(id, calib);
        }
    });
}

/// True while the calibration in use differs from the file.
pub fn weapon_calib_unsaved() -> bool {
    with_table(|t| t.live != t.saved)
}

/// Writes the calibration file. Returns how many weapons it holds and how many were left
/// out because their model could not be identified.
pub fn save_weapon_calib() -> Result<(usize, usize), String> {
    let path = path().ok_or("no folder for larp.exe")?;
    with_table(|t| {
        let mut keep = t.live.clone();
        keep.retain(|id, _| !t.session.contains(id));
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, format(&keep)).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
        let counts = (keep.len(), t.live.len() - keep.len());
        t.saved = keep;
        Ok(counts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clamps_and_round_trips() {
        let m = parse(
            "\u{feff}# c\r\n1b06d571 = 12 -8 0 -4 2 0 # pistol\r\n0xdeadbeef = 999 0 0 0 0 0\nbad = 1 2\n2 = 1 x 3 4 5 6\n3 = 0 0 0 0 0 0\n",
        );
        assert_eq!(m[&0x1b06d571], [12, -8, 0, -4, 2, 0]);
        assert_eq!(m[&0xdeadbeef][0], 150);
        assert_eq!(m.len(), 2);
        assert_eq!(parse(&format(&m)), m);
    }
}
