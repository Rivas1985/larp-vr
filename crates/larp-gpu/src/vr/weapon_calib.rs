//! Per-weapon grip calibration (LarpCity VR).
//!
//! Right-hand weapons are anchored to one canonical palm socket (`arm_ik`), which suits the
//! pistol but leaves other weapons offset or tilted in the hand. Each weapon model can carry its
//! own correction, tuned live in F10 > VR > Weapon Calibration and written on request to
//! `weapon_calibration.ini` beside `larp.exe` (like `bindings.ini`), which players can share:
//!
//! ```text
//! # model = weapon: forward up right (mm) pitch yaw roll (deg), support hand: the same six
//! 1b06d571 = 12 -8 0 -4 2 0 30 0 -10 0 0 15 @ 0.01 0.7 0 0.71
//! ```
//!
//! Offsets are in the hand's frame: +forward along the forearm, +up out of the back of the
//! hand, +right to the right. Pitch turns the muzzle up, yaw to the right, roll clockwise as
//! seen from behind. The second six place the left hand while it steadies the weapon
//! (`arm_ik::apply_two_hand`), along the weapon's own axes; files with only six still load.
//!
//! After an `@` comes the grip the correction was made on: the weapon's rotation in the hand, as
//! a quaternion. The title's animations hold a weapon differently while it is drawn, aimed or
//! reloaded, so without a fixed grip the same correction gave a different result each time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Fields of one calibration, in the order of the F10 rows and the file.
pub const FIELDS: usize = 12;
/// Limits: of each six, millimetres for the first three and degrees for the rest.
pub const LIMITS: [i32; FIELDS] = [400, 300, 300, 60, 60, 90, 500, 300, 300, 90, 90, 180];
/// What a weapon without its own calibration uses: 11 degrees of pitch down.
const DEFAULT: Calib = [0, 0, 0, -11, 0, 0, 0, 0, 0, 0, 0, 0];
/// Fields of the weapon itself, the whole of a line in older files.
const WEAPON_FIELDS: usize = 6;

type Calib = [i16; FIELDS];
/// A weapon's rotation in the hand's frame, `x y z w`.
pub type Grip = [f32; 4];

struct Table {
    /// In use now. Models without a correction are absent.
    live: HashMap<u32, Calib>,
    /// What the file holds, to tell unsaved changes.
    saved: HashMap<u32, Calib>,
    /// Models without a readable hash: their key is valid for this session only.
    session: HashSet<u32>,
    /// The grip of each model: from the file, or learned while it was held still.
    grips: HashMap<u32, Grip>,
    /// The grips the file holds.
    saved_grips: HashMap<u32, Grip>,
    /// Models adjusted this session: their grip stays, the player set the values on it.
    edited: HashSet<u32>,
}

impl Table {
    /// Calibrated models whose grip is known but not in the file yet.
    fn grips_unsaved(&self) -> bool {
        self.live.keys().any(|id| !self.session.contains(id) && self.grips.get(id) != self.saved_grips.get(id))
    }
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

fn parse_grip(text: &str) -> Option<Grip> {
    let v: Vec<f32> = text.split_whitespace().map_while(|v| v.parse().ok()).collect();
    let v: Grip = v.try_into().ok()?;
    let n = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    (n.is_finite() && (0.9..1.1).contains(&n)).then(|| v.map(|c| c / n))
}

/// The grips of the lines [`parse`] accepts.
fn parse_grips(text: &str) -> HashMap<u32, Grip> {
    let calibrated = parse(text);
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.split(['#', ';']).next()?;
            let (key, vals) = line.split_once('=')?;
            let id = u32::from_str_radix(key.trim().trim_start_matches("0x"), 16).ok()?;
            let grip = parse_grip(vals.split_once('@')?.1)?;
            calibrated.contains_key(&id).then_some((id, grip))
        })
        .collect()
}

fn parse(text: &str) -> HashMap<u32, Calib> {
    let mut map = HashMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        // Players may name their weapons after a `#` or `;`.
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        let Some((key, vals)) = line.split_once('=') else { continue };
        let Ok(id) = u32::from_str_radix(key.trim().trim_start_matches("0x"), 16) else { continue };
        let vals = vals.split('@').next().unwrap_or("");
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
        if out != DEFAULT {
            map.insert(id, out);
        }
    }
    map
}

/// Marks a file whose support hand values start from the weapon's own support point. Older
/// ones started from the line between the controllers and would put the hand elsewhere.
const SUPPORT_KEY: &str = "support_from_model";

fn support_from_model(text: &str) -> bool {
    text.lines().any(|l| l.split_once('=').is_some_and(|(k, v)| k.trim() == SUPPORT_KEY && v.trim() == "1"))
}

/// Drops the support hand values of an older file.
fn drop_old_support(text: &str, map: &mut HashMap<u32, Calib>) {
    if !support_from_model(text) {
        map.values_mut().for_each(|c| c[WEAPON_FIELDS..].fill(0));
        map.retain(|_, c| *c != DEFAULT);
    }
}

fn format(map: &HashMap<u32, Calib>, grips: &HashMap<u32, Grip>) -> String {
    let mut keys: Vec<_> = map.keys().copied().collect();
    keys.sort_unstable();
    let mut text = String::from(
        "# LarpCity VR weapon calibration. Keep this file beside larp.exe; it loads by itself.\n\
         # Written by F10 > VR > Weapon Calibration > Save.\n\
         # model = weapon: forward up right (mm) pitch yaw roll (deg), support hand: the same six\n\
         # After @: the grip these values were set on. Leave it as it is.\n",
    );
    text.push_str(&format!("{SUPPORT_KEY} = 1\n"));
    for k in keys {
        let v = map[&k];
        let v: Vec<String> = v.iter().map(i16::to_string).collect();
        let grip = grips.get(&k).map_or(String::new(), |g| format!(" @ {:.5} {:.5} {:.5} {:.5}", g[0], g[1], g[2], g[3]));
        text.push_str(&format!("{k:08x} = {}{grip}\n", v.join(" ")));
    }
    text
}

fn with_table<R>(f: impl FnOnce(&mut Table) -> R) -> R {
    let mut table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    f(table.get_or_insert_with(|| {
        let text = path().and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| include_str!("weapon_defaults.ini").to_owned());
        let (mut saved, grips) = (parse(&text), parse_grips(&text));
        drop_old_support(&text, &mut saved);
        super::log_msg(&format!("vr: weapon calibration loaded for {} models, {} with their grip", saved.len(), grips.len()));
        Table {
            live: saved.clone(),
            saved,
            session: HashSet::new(),
            saved_grips: grips.clone(),
            grips,
            edited: HashSet::new(),
        }
    }))
}

/// Called by the attachment hook for everything the right hand carries, every frame. `size` is
/// the model's bounding radius; `stable` is false when `id` lasts for this session only.
/// Returns the weapon whose calibration applies: `id`, or the weapon in hand when this is a
/// smaller part drawn along with it (a magazine), which has to move with the weapon. A `weapon`
/// of the player's own slots is never such a part, however large the one before it was.
pub fn note_weapon_in_hand(id: u32, size: f32, stable: bool, weapon: bool) -> u32 {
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
        if !weapon && held.id != 0 && now.saturating_sub(held.seen_ms) < 150 && size <= held.size {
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

/// The calibration of one weapon model (the default when it has none of its own).
pub fn weapon_calib(id: u32) -> [i16; FIELDS] {
    if id == 0 {
        return [0; FIELDS];
    }
    with_table(|t| t.live.get(&id).copied().unwrap_or(DEFAULT))
}

/// Whether the player calibrated this weapon model.
pub fn weapon_is_calibrated(id: u32) -> bool {
    with_table(|t| t.live.contains_key(&id))
}

/// Uses `calib` for one weapon model from now on; [`save_weapon_calib`] writes it to the file.
pub fn set_weapon_calib(id: u32, calib: [i16; FIELDS]) {
    if id == 0 {
        return;
    }
    with_table(|t| {
        t.edited.insert(id);
        if calib == DEFAULT {
            t.live.remove(&id);
        } else {
            t.live.insert(id, calib);
        }
    });
}

/// Clears a weapon's calibration and its grip, which is then learned again.
pub fn reset_weapon_calib(id: u32) {
    with_table(|t| {
        t.live.remove(&id);
        t.grips.remove(&id);
        t.edited.remove(&id);
    });
}

/// The rotation this weapon is held at, when known.
pub fn weapon_grip(id: u32) -> Option<Grip> {
    with_table(|t| t.grips.get(&id).copied())
}

/// Offers the rotation a weapon was seen held still at. It is kept unless the player already
/// calibrated on another one. Returns whether it was kept.
pub fn learn_weapon_grip(id: u32, grip: Grip) -> bool {
    id != 0
        && with_table(|t| {
            let fixed = t.grips.contains_key(&id) && (t.edited.contains(&id) || t.saved_grips.contains_key(&id));
            if !fixed {
                t.grips.insert(id, grip);
            }
            !fixed
        })
}

/// True while the calibration in use differs from the file.
pub fn weapon_calib_unsaved() -> bool {
    with_table(|t| t.live != t.saved || t.grips_unsaved())
}

/// Writes the calibration file. Returns how many weapons it holds and how many were left
/// out because their model could not be identified.
pub fn save_weapon_calib() -> Result<(usize, usize), String> {
    let path = path().ok_or("no folder for larp.exe")?;
    with_table(|t| {
        let mut keep = t.live.clone();
        keep.retain(|id, _| !t.session.contains(id));
        // An older file keeps a copy: the versions before this one read its support values.
        if std::fs::read_to_string(&path).is_ok_and(|old| !old.is_empty() && !support_from_model(&old)) {
            let _ = std::fs::copy(&path, path.with_file_name("weapon_calibration.old.ini"));
        }
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, format(&keep, &t.grips)).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
        let counts = (keep.len(), t.live.len() - keep.len());
        t.saved_grips = t.grips.iter().filter(|(id, _)| keep.contains_key(id)).map(|(id, g)| (*id, *g)).collect();
        t.saved = keep;
        Ok(counts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_profiles_cover_nine_distinct_models() {
        let defaults = include_str!("weapon_defaults.ini");
        assert!(support_from_model(defaults));
        assert_eq!(parse(defaults).len(), 9);
    }

    #[test]
    fn parses_clamps_and_round_trips() {
        let m = parse(
            "\u{feff}# c\r\n1b06d571 = 12 -8 0 -4 2 0 # pistol\r\n0xdeadbeef = 999 0 0 0 0 0 1 2 3 4 5 -999\n\
             bad = 1 2\n20002 = 1 x 3 4 5 6\n30003 = 0 0 0 -11 0 0\n40004 = 0 0 0 0 0 0\n00000200 = 39 -17 -13 -7 0 0\n",
        );
        assert_eq!(m[&0x1b06d571], [12, -8, 0, -4, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(m[&0xdeadbeef], [400, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, -180]);
        assert_eq!(m[&0x40004], [0; FIELDS]);
        assert_eq!(m.len(), 3);
        assert_eq!(parse(&format(&m, &HashMap::new())), m);
        let grips = HashMap::from([(0x1b06d571, [0.0, 0.6, 0.0, 0.8])]);
        let text = format(&m, &grips);
        assert_eq!((parse(&text), parse_grips(&text)), (m, grips));
        assert!(parse_grips("1b06d571 = 1 2 3 4 5 6 @ 9 9 9 9\n0a0b0c0d = 1 2 3 4 5 6 @ 1 0\n").is_empty());
    }

    #[test]
    fn older_support_values_are_dropped_and_new_ones_kept() {
        let old = "1b06d571 = 12 -8 0 -4 2 0 0 -59 -86 0 0 0\n20002 = 0 0 0 -11 0 0 5 0 0 0 0 0\n";
        let mut m = parse(old);
        drop_old_support(old, &mut m);
        assert_eq!(m, HashMap::from([(0x1b06d571, [12, -8, 0, -4, 2, 0, 0, 0, 0, 0, 0, 0])]));
        let new = HashMap::from([(0x1b06d571, [1; FIELDS])]);
        let text = format(&new, &HashMap::new());
        let mut m = parse(&text);
        drop_old_support(&text, &mut m);
        assert_eq!(m, new);
    }

    #[test]
    fn a_grip_is_relearned_until_the_player_calibrates_on_it() {
        let (id, a, b) = (0x7000_0001, [0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(weapon_grip(id), None);
        assert!(learn_weapon_grip(id, a) && learn_weapon_grip(id, b));
        set_weapon_calib(id, [1; FIELDS]);
        assert!(weapon_calib_unsaved() && !learn_weapon_grip(id, a));
        assert_eq!(weapon_grip(id), Some(b));
        reset_weapon_calib(id);
        assert_eq!((weapon_grip(id), weapon_calib(id)), (None, DEFAULT));
        assert!(learn_weapon_grip(id, a));
        // Edited before a grip was known: the first one learned stays.
        let id = 0x7000_0002;
        set_weapon_calib(id, [1; FIELDS]);
        assert!(learn_weapon_grip(id, a) && !learn_weapon_grip(id, b));
        reset_weapon_calib(id);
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
        assert_eq!(note_weapon_in_hand(0x10001, 0.4, true, false), 0x10001);
        assert_eq!(note_weapon_in_hand(0x10002, 0.1, true, false), 0x10001);
        assert_eq!(current_weapon(), 0x10001);
        assert_eq!(note_weapon_in_hand(0x10003, 0.5, true, false), 0x10003);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(note_weapon_in_hand(0x10002, 0.1, true, false), 0x10002);
        assert_eq!(current_weapon(), 0x10002);
        // A pistol drawn right after a rifle has its own calibration at once.
        assert_eq!(note_weapon_in_hand(0x10003, 0.5, true, true), 0x10003);
        assert_eq!(note_weapon_in_hand(0x10004, 0.1, true, true), 0x10004);
    }
}
