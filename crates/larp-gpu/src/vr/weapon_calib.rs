//! Per-weapon grip calibration (LarpCity VR).
//!
//! Right-hand weapons are anchored to one canonical palm socket (`arm_ik`), which suits the
//! pistol but leaves other weapons offset or tilted in the hand. Each weapon model can carry its
//! own correction, tuned live in F10 > VR > Weapon Calibration and written on request to
//! `weapon_calibration.ini` beside `larp.exe` (like `bindings.ini`), which players can share:
//!
//! ```text
//! # model = weapon: forward up right (mm) pitch yaw roll (deg), support hand: the same six
//! 1b06d571 = 12 -8 0 -4 2 0 30 0 -10 0 0 15
//! ```
//!
//! Offsets are in the hand's frame: +forward along the forearm, +up out of the back of the
//! hand, +right to the right. Pitch turns the muzzle up, yaw to the right, roll clockwise as
//! seen from behind. The second six place the left hand while it steadies the weapon
//! (`arm_ik::apply_two_hand`), along the weapon's own axes; files with only six still load.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Fields of one calibration, in the order of the F10 rows and the file.
pub const FIELDS: usize = 12;
/// Limits: of each six, millimetres for the first three and degrees for the rest.
pub const LIMITS: [i32; FIELDS] = [150, 150, 150, 60, 60, 90, 250, 150, 150, 90, 90, 180];
/// Fields of the weapon itself, the whole of a line in older files.
const WEAPON_FIELDS: usize = 6;

type Calib = [i16; FIELDS];

struct Table {
    /// In use now. Models without a correction are absent.
    live: HashMap<u32, Calib>,
    /// What the file holds, to tell unsaved changes.
    saved: HashMap<u32, Calib>,
    /// Models without a readable hash: their key is valid for this session only.
    session: HashSet<u32>,
}

/// The weapon in the right hand: its model, its size and when it was last seen.
struct Held {
    id: u32,
    size: f32,
    seen_ms: u64,
}
static HELD: Mutex<Held> = Mutex::new(Held { id: 0, size: 0.0, seen_ms: 0 });
static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Beside `larp.exe`. The nonlinear renderer is a second `larp.exe` in the mod's `nonlinear`
/// folder and uses the main one's file, so a weapon is calibrated once for both.
fn path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(file_dir(exe.parent()?, |p| p.is_file()).join("weapon_calibration.ini"))
}

fn file_dir(dir: &Path, is_file: impl Fn(&Path) -> bool) -> &Path {
    let nonlinear = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("nonlinear"));
    match dir.parent() {
        Some(main) if nonlinear && is_file(&main.join("larp.exe")) => main,
        _ => dir,
    }
}

fn parse(text: &str) -> HashMap<u32, Calib> {
    let mut map = HashMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        // Players may name their weapons after a `#` or `;`.
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        let Some((key, vals)) = line.split_once('=') else { continue };
        let Ok(id) = u32::from_str_radix(key.trim().trim_start_matches("0x"), 16) else { continue };
        let vals: Vec<i32> = vals.split_whitespace().map_while(|v| v.parse().ok()).collect();
        // Ids below 0x10000 are from the first test build, which read a flags word that is
        // the same for every weapon.
        if !matches!(vals.len(), WEAPON_FIELDS | FIELDS) || id < 0x1_0000 {
            continue;
        }
        let mut out = [0i16; FIELDS];
        for i in 0..vals.len() {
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
         # model = weapon: forward up right (mm) pitch yaw roll (deg), support hand: the same six\n",
    );
    for k in keys {
        let v = map[&k];
        let v: Vec<String> = v.iter().map(i16::to_string).collect();
        text.push_str(&format!("{k:08x} = {}\n", v.join(" ")));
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

/// Called by the attachment hook for everything the right hand carries, every frame. `size` is
/// the model's bounding radius; `stable` is false when `id` lasts for this session only.
/// Returns the weapon whose calibration applies: `id`, or the weapon in hand when this is a
/// smaller part drawn along with it (a magazine), which has to move with the weapon.
pub fn note_weapon_in_hand(id: u32, size: f32, stable: bool) -> u32 {
    if id == 0 {
        return 0;
    }
    let now = now_ms();
    {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if held.id == id {
            held.seen_ms = now;
            return id;
        }
        if held.id != 0 && now.saturating_sub(held.seen_ms) < 150 && size <= held.size {
            return held.id;
        }
        *held = Held { id, size, seen_ms: now };
    }
    if !stable {
        with_table(|t| t.session.insert(id));
    }
    id
}

/// The weapon model in the right hand, or 0 when none was seen in the last second.
pub fn current_weapon() -> u32 {
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if now_ms().saturating_sub(held.seen_ms) > 1000 { 0 } else { held.id }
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
            "\u{feff}# c\r\n1b06d571 = 12 -8 0 -4 2 0 # pistol\r\n0xdeadbeef = 999 0 0 0 0 0 1 2 3 4 5 -999\n\
             bad = 1 2\n20002 = 1 x 3 4 5 6\n30003 = 0 0 0 0 0 0\n00000200 = 39 -17 -13 -7 0 0\n",
        );
        assert_eq!(m[&0x1b06d571], [12, -8, 0, -4, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(m[&0xdeadbeef], [150, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, -180]);
        assert_eq!(m.len(), 2);
        assert_eq!(parse(&format(&m)), m);
    }

    #[test]
    fn nonlinear_renderer_shares_the_main_file() {
        let (main, nl) = (Path::new("mod"), Path::new("mod/nonlinear"));
        assert_eq!(file_dir(main, |_| true), main);
        assert_eq!(file_dir(nl, |_| true), main);
        assert_eq!(file_dir(nl, |_| false), nl);
    }

    #[test]
    fn parts_follow_the_weapon_and_a_new_weapon_takes_over() {
        assert_eq!(note_weapon_in_hand(0x10001, 0.4, true), 0x10001);
        assert_eq!(note_weapon_in_hand(0x10002, 0.1, true), 0x10001);
        assert_eq!(current_weapon(), 0x10001);
        assert_eq!(note_weapon_in_hand(0x10003, 0.5, true), 0x10003);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(note_weapon_in_hand(0x10002, 0.1, true), 0x10002);
        assert_eq!(current_weapon(), 0x10002);
    }
}
