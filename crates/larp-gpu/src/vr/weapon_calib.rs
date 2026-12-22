//! Per-weapon grip calibration (LarpCity VR).
//!
//! Right-hand weapons are anchored to one canonical palm socket (`arm_ik`), which suits the
//! pistol but leaves other weapons offset or tilted in the hand. Each weapon model can carry its
//! own correction, set live from the F10 menu while holding it and saved per model in
//! `%LOCALAPPDATA%\larp\weapon_calibration.ini`:
//!
//! ```text
//! # model = forward_mm up_mm right_mm pitch_deg yaw_deg roll_deg
//! 1b06d571 = 12 -8 0 -4 2 0
//! ```
//!
//! Offsets are in the hand's frame: +forward along the forearm, +up out of the back of the
//! hand, +right toward the thumb side of the right hand. Pitch turns the muzzle up, yaw to the
//! right, roll clockwise as seen from behind.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

/// Fields of one calibration, in the order of the F10 rows and the file.
pub const FIELDS: usize = 6;
/// Limits: millimetres for the first three, degrees for the rest.
pub const LIMITS: [i32; FIELDS] = [150, 150, 150, 60, 60, 90];

static CURRENT: AtomicU32 = AtomicU32::new(0);
static SEEN_MS: AtomicU64 = AtomicU64::new(0);
static TABLE: Mutex<Option<HashMap<u32, [i16; FIELDS]>>> = Mutex::new(None);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn path() -> Option<std::path::PathBuf> {
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("larp");
    Some(dir.join("weapon_calibration.ini"))
}

fn parse(text: &str) -> HashMap<u32, [i16; FIELDS]> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, vals)) = line.split_once('=') else { continue };
        let Ok(id) = u32::from_str_radix(key.trim().trim_start_matches("0x"), 16) else { continue };
        let mut out = [0i16; FIELDS];
        let mut n = 0;
        for (slot, v) in out.iter_mut().zip(vals.split_whitespace()) {
            if let Ok(v) = v.parse::<i32>() {
                *slot = v.clamp(-LIMITS[n], LIMITS[n]) as i16;
                n += 1;
            }
        }
        if n == FIELDS && id != 0 {
            map.insert(id, out);
        }
    }
    map
}

fn with_table<R>(f: impl FnOnce(&mut HashMap<u32, [i16; FIELDS]>) -> R) -> R {
    let mut table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let map = table.get_or_insert_with(|| {
        path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
    });
    f(map)
}

fn save(map: &HashMap<u32, [i16; FIELDS]>) {
    let Some(path) = path() else { return };
    let mut keys: Vec<_> = map.keys().copied().collect();
    keys.sort_unstable();
    let mut text = String::from(
        "# LarpCity VR weapon grip calibration, set from F10 > VR > Weapon calibration.\n\
         # model = forward_mm up_mm right_mm pitch_deg yaw_deg roll_deg\n",
    );
    for k in keys {
        let v = map[&k];
        if v == [0; FIELDS] {
            continue;
        }
        text.push_str(&format!("{k:08x} = {} {} {} {} {} {}\n", v[0], v[1], v[2], v[3], v[4], v[5]));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Called by the attachment hook every frame a weapon sits in the right hand.
pub fn note_weapon_in_hand(id: u32) {
    if id != 0 {
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if CURRENT.swap(id, Relaxed) != id && LOGGED.fetch_add(1, Relaxed) < 64 {
            super::log_msg(&format!("vr: weapon in right hand model={id:08x} calibration={:?}", weapon_calib(id)));
        }
        SEEN_MS.store(now_ms(), Relaxed);
    }
}

/// The weapon model in the right hand, or 0 when none was seen in the last second.
pub fn current_weapon() -> u32 {
    if now_ms().saturating_sub(SEEN_MS.load(Relaxed)) > 1000 { 0 } else { CURRENT.load(Relaxed) }
}

/// The calibration of one weapon model (zeros when none was saved).
pub fn weapon_calib(id: u32) -> [i16; FIELDS] {
    if id == 0 {
        return [0; FIELDS];
    }
    with_table(|m| m.get(&id).copied().unwrap_or([0; FIELDS]))
}

/// One field of the weapon now in hand.
pub fn current_calib_field(field: usize) -> i32 {
    weapon_calib(current_weapon()).get(field).copied().unwrap_or(0) as i32
}

/// Sets one field of the weapon now in hand and saves. Returns false without a weapon.
pub fn set_current_calib_field(field: usize, value: i32) -> bool {
    let id = current_weapon();
    if id == 0 || field >= FIELDS {
        return false;
    }
    with_table(|m| {
        let e = m.entry(id).or_insert([0; FIELDS]);
        e[field] = value.clamp(-LIMITS[field], LIMITS[field]) as i16;
        save(m);
    });
    true
}

/// Clears the calibration of the weapon now in hand. Returns false without a weapon.
pub fn reset_current_calib() -> bool {
    let id = current_weapon();
    if id == 0 {
        return false;
    }
    with_table(|m| {
        m.remove(&id);
        save(m);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_clamps() {
        let m = parse("# c\n1b06d571 = 12 -8 0 -4 2 0\n0xdeadbeef = 999 0 0 0 0 0\nbad = 1 2\n");
        assert_eq!(m[&0x1b06d571], [12, -8, 0, -4, 2, 0]);
        assert_eq!(m[&0xdeadbeef][0], 150);
        assert_eq!(m.len(), 2);
    }
}
