//! LarpCity VR: the player's own body around the tracked hands and head. Shoulders, elbows and
//! forearms hang on the chest, the torso leans and squats under the headset, and the legs keep
//! the title's feet on the ground.
//!
//! Ported to this mod's own arm code from dariulone/VI-vr-port (GPL-3.0-or-later),
//! crates/vr-runtime/src/vrik.rs and crates/vi-vr-proxy/src/vrik_hooks.rs, which brings it from
//! dariulone/cyberpunk-vr-port (MIT): the classes of helper bones and how much of each turn they
//! take, the shoulder girdle, where the elbow points, the forearm's twist, the hip hinge and the
//! knees. Everything stands on the skeleton's rest pose, so no animation leaks into the arms.
//!
//! Model space: +X right, +Y ahead, +Z up. Bones are named by their index in the skeleton.
use super::*;

/// What a bone hangs on, and so what moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// Not under the pelvis: only goes along when the whole body does.
    Loose,
    Pelvis,
    Spine(usize),
    Neck,
    Clavicle(usize),
    /// Skin between the chest and the arm: takes this much of the arm's swing.
    Shoulder(usize, f32),
    /// The ball of the shoulder: the swing without the roll.
    Cap(usize),
    Upper(usize),
    /// Takes the forearm's twist, by how far along it is.
    Twist(usize),
    Forearm(usize),
    /// Watches and cuffs, all with one turn.
    Cuff(usize),
    Hand(usize),
    Thigh(usize),
    Calf(usize),
    Foot(usize),
}

pub(super) struct Map {
    parts: Vec<Part>,
    rest: Vec<(Q, V)>,
    pelvis: usize,
    spine: Vec<usize>,
    neck: usize,
    /// Clavicle, upper arm, forearm, hand; left and right.
    arms: [[usize; 4]; 2],
    /// Thigh, calf, foot.
    legs: [[usize; 3]; 2],
}

const SIDES: [&str; 2] = ["l", "r"];

/// The skeleton's body, or what it lacks.
pub(super) fn map(names: &[String], parents: &[i16], rest: &[(Q, V)]) -> Result<Map, String> {
    let map = find(names, parents, rest).ok_or_else(|| {
        let main: Vec<&str> = names.iter().map(String::as_str).filter(|n| n.starts_with("skel_") && !n.contains("finger")).collect();
        format!("bones not found among [{}]", main.join(" "))
    })?;
    if map.sane() {
        return Ok(map);
    }
    let at = |b: usize| map.rest[b].1;
    Err(format!("rest pose hips={:.2?} neck={:.2?} arms={:.2?}", at(map.pelvis), at(map.neck), map.arms.map(|a| a.map(at))))
}

fn find(names: &[String], parents: &[i16], rest: &[(Q, V)]) -> Option<Map> {
    let n = names.len().min(parents.len()).min(rest.len());
    let find = |name: &str| names[..n].iter().position(|x| x == name);
    let pelvis = find("skel_pelvis")?;
    let neck = names[..n].iter().position(|x| x.starts_with("skel_neck")).or_else(|| find("skel_head"))?;
    let spine: Vec<usize> = (0..7).filter_map(|i| find(&format!("skel_spine{i}"))).collect();
    if spine.len() < 2 {
        return None;
    }
    let limb = |side: &str, bones: &[&str]| -> Option<Vec<usize>> { bones.iter().map(|b| find(&format!("skel_{side}_{b}"))).collect() };
    let mut arms = [[0; 4]; 2];
    let mut legs = [[0; 3]; 2];
    for (i, side) in SIDES.into_iter().enumerate() {
        arms[i].copy_from_slice(&limb(side, &["clavicle", "upperarm", "forearm", "hand"])?);
        legs[i].copy_from_slice(&limb(side, &["thigh", "calf", "foot"])?);
    }
    let mut main = vec![None; n];
    main[pelvis] = Some(Part::Pelvis);
    main[neck] = Some(Part::Neck);
    if let Some(head) = find("skel_head") {
        main[head] = Some(Part::Neck);
    }
    for (k, &b) in spine.iter().enumerate() {
        main[b] = Some(Part::Spine(k));
    }
    for s in 0..2 {
        let [c, u, f, h] = arms[s];
        let [t, k, e] = legs[s];
        for (b, p) in [(c, Part::Clavicle(s)), (u, Part::Upper(s)), (f, Part::Forearm(s)), (h, Part::Hand(s)), (t, Part::Thigh(s)), (k, Part::Calf(s)), (e, Part::Foot(s))] {
            main[b] = Some(p);
        }
    }
    let parts = (0..n)
        .map(|i| {
            if let Some(p) = main[i] {
                return p;
            }
            let has = |words: &[&str]| words.iter().any(|w| names[i].contains(w));
            let mut at = i;
            for _ in 0..128 {
                let Some(up) = usize::try_from(parents[at]).ok().filter(|&p| p < n && p != at) else { break };
                at = up;
                let Some(p) = main[at] else { continue };
                return match p {
                    Part::Clavicle(s) if has(&["tricep", "bicep"]) => Part::Upper(s),
                    Part::Clavicle(s) if has(&["humerus"]) => Part::Cap(s),
                    Part::Clavicle(s) if has(&["deltoid"]) => Part::Shoulder(s, 0.55),
                    Part::Clavicle(s) if has(&["armpit", "teres", "shoulder"]) => Part::Shoulder(s, 0.25),
                    Part::Upper(s) if has(&["deltoid", "humerus", "shoulder01"]) => Part::Cap(s),
                    Part::Forearm(s) if has(&["watch", "bracelet", "cuff"]) => Part::Cuff(s),
                    Part::Forearm(s) if has(&["elbow"]) => Part::Forearm(s),
                    Part::Forearm(s) if has(&["roll", "twist", "wrist"]) => Part::Twist(s),
                    p => p,
                };
            }
            Part::Loose
        })
        .collect();
    // The title's rest pose looks the other way from its people: the left shoulder at +X.
    let mut rest = rest[..n].to_vec();
    if rest[arms[0][1]].1[0] > rest[arms[1][1]].1[0] {
        for (q, p) in &mut rest {
            *q = qnorm(qmul([0.0, 0.0, 1.0, 0.0], *q));
            *p = [-p[0], -p[1], p[2]];
        }
    }
    Some(Map { parts, rest, pelvis, spine, neck, arms, legs })
}

impl Map {
    /// Whose shoulder it is: 0 the left, 1 the right.
    pub(super) fn side_of(&self, shoulder: usize) -> Option<usize> {
        self.arms.iter().position(|a| a[1] == shoulder)
    }
    /// Skin and clothes of the torso and legs, which a hand passing by never carries.
    pub(super) fn is_torso(&self, bone: usize) -> bool {
        matches!(self.parts.get(bone), Some(Part::Pelvis | Part::Spine(_) | Part::Neck | Part::Thigh(_) | Part::Calf(_) | Part::Foot(_)))
    }
    /// The rest pose stands upright, looks ahead and has the size of a person.
    fn sane(&self) -> bool {
        let at = |b: usize| self.rest[b].1;
        let whole = |b: usize| self.rest[b].0.iter().chain(&self.rest[b].1).all(|x| x.is_finite());
        let main = self.spine.iter().copied().chain([self.pelvis, self.neck]).chain(self.arms.concat()).chain(self.legs.concat());
        main.into_iter().all(whole)
            && (0.25..0.9).contains(&(at(self.neck)[2] - at(self.pelvis)[2]))
            && (0..2).all(|s| {
                let [c, u, f, h] = self.arms[s].map(at);
                let out = if s == 1 { 1.0 } else { -1.0 };
                (0.08..0.35).contains(&(u[0] * out))
                    && (0.04..0.35).contains(&length(sub(u, c)))
                    && (0.13..0.46).contains(&length(sub(f, u)))
                    && (0.13..0.45).contains(&length(sub(h, f)))
            })
    }
}

/// The head and the weapon, once per camera.
#[derive(Clone, Copy, Debug)]
pub(super) struct Posture {
    /// How far the neck went from the title's own place, in model space.
    pub lean: V,
    /// How far the head is turned to the left of the body, in radians.
    pub yaw: f32,
    pub armed: bool,
}

/// How far the neck moved, from the eye's move: looking down swings the eyes about the neck
/// without the body going anywhere. `ahead` and `up` are the view's, all in model space.
pub(super) fn posture(eye: V, ahead: V, up: V, armed: bool) -> Posture {
    let level = unit([ahead[0], ahead[1], 0.0]).unwrap_or([0.0, 1.0, 0.0]);
    let eye_from_neck = |a: V, u: V| add(scale(a, 0.09), scale(u, 0.10));
    let nod = sub(eye_from_neck(ahead, up), eye_from_neck(level, [0.0, 0.0, 1.0]));
    Posture { lean: sub(eye, nod), yaw: (-level[0]).atan2(level[1]), armed }
}

#[derive(Clone, Copy, Default)]
struct ArmState {
    pole: Option<V>,
    twist: f32,
}
#[derive(Clone, Default)]
pub(super) struct State {
    when: Option<Instant>,
    /// Where the feet went after the head, along the ground.
    ground: [f32; 2],
    armed: f32,
    drop: f32,
    arms: [ArmState; 2],
}

/// Farther than this from the feet the body steps after the head.
const LEAN: f32 = 0.30;

impl State {
    /// Time since the last camera; none within the same one, which is drawn several times.
    fn tick(&mut self, when: Instant) -> f32 {
        let dt = self.when.map_or(1.0, |w| when.saturating_duration_since(w).as_secs_f32());
        if self.when.is_none_or(|w| when > w) {
            self.when = Some(when);
        }
        if dt > 1.0 {
            *self = State { when: self.when, ..State::default() };
        }
        dt.min(0.1)
    }
    fn follow(&mut self, p: &Posture, dt: f32) {
        let ease = |tau: f32| 1.0 - (-dt / tau).exp();
        self.armed += (f32::from(p.armed) - self.armed) * ease(0.15);
        // Small moves of the head are not a squat.
        let drop = (-p.lean[2] - 0.03).clamp(0.0, 0.60);
        self.drop += (drop - self.drop) * ease(0.05);
        for i in 0..2 {
            self.ground[i] += (p.lean[i] - self.ground[i]) * ease(3.0);
        }
        let off = [p.lean[0] - self.ground[0], p.lean[1] - self.ground[1]];
        let far = off[0].hypot(off[1]);
        if far > LEAN {
            for i in 0..2 {
                self.ground[i] += off[i] * (1.0 - LEAN / far);
            }
        }
    }
}

/// A joint's place now, and the turn of what hangs on it.
#[derive(Clone, Copy)]
struct Joint {
    was: V,
    at: V,
    turn: Q,
}
impl Joint {
    fn carry(&self, p: V) -> V {
        add(self.at, qrot(self.turn, sub(p, self.was)))
    }
}

/// The solved arm. Turns are from the rest pose.
struct Limb {
    joints: [V; 4],
    clavicle: Q,
    /// The shoulder with the clavicle only, then with the arm's swing, then with its roll.
    carried: Q,
    swing: Q,
    roll: f32,
    forearm: Q,
    twist: f32,
    axes: [V; 2],
    stretch: f32,
}

pub(super) struct Posed {
    /// Turn and place of every bone that moves, except the tracked hands'.
    pub bones: Vec<Option<(Q, V)>>,
    /// Shoulder, elbow and wrist of each tracked arm.
    pub joints: [Option<[V; 3]>; 2],
    /// For what the title attaches to a bone: where the bone was, where it is, and its turn.
    pub moved: Vec<Option<(V, V, Q)>>,
}

fn smooth(v: f32, lo: f32, hi: f32) -> f32 {
    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn about(axis: V, angle: f32) -> Q {
    let (sn, cs) = (0.5 * angle).sin_cos();
    let [x, y, z] = scale(axis, sn);
    [x, y, z, cs]
}
fn across(v: V, axis: V) -> V {
    sub(v, scale(axis, dot(v, axis)))
}
/// The least turn from `a` to `b`, no more than `most`.
fn toward(a: V, b: V, most: f32) -> Q {
    let Some((a, b)) = unit(a).zip(unit(b)) else { return [0.0, 0.0, 0.0, 1.0] };
    let angle = dot(a, b).clamp(-1.0, 1.0).acos();
    match unit(cross(a, b)) {
        Some(axis) if angle > 1e-4 => about(axis, angle.min(most)),
        _ => [0.0, 0.0, 0.0, 1.0],
    }
}
/// How far `q` turns about `axis`, in -pi..pi.
fn twist_of(q: Q, axis: V) -> f32 {
    let q = if q[3] < 0.0 { q.map(|c| -c) } else { q };
    2.0 * dot([q[0], q[1], q[2]], axis).atan2(q[3])
}
/// The turn taking the direction `a` with `h` beside it to `b` with `k` beside it.
fn align([a, h]: [V; 2], [b, k]: [V; 2]) -> Option<Q> {
    let frame = |a: V, h: V| {
        let h = unit(across(h, a))?;
        Some(qfrom_columns(a, h, cross(a, h)))
    };
    Some(qnorm(qmul(frame(b, k)?, conj(frame(a, h)?))))
}

/// Which way the elbow points from the line between shoulder and hand.
fn elbow_side(right: bool, shoulder: V, hand: V, len: f32) -> Option<V> {
    let (r, f, u): (V, V, V) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let sum = |parts: [(V, f32); 3]| parts.iter().fold([0.0; 3], |s, (v, k)| add(s, scale(*v, *k)));
    let left = if right { -1.0 } else { 1.0 };
    let out = scale(r, -left);
    let v = sub(hand, shoulder);
    let dist = length(v);
    let dir = unit(v)?;
    let back = scale(dir, -1.0);
    let beside = |v: V| across(v, dir);
    // The elbow never bends ahead.
    let behind = |v: V| beside(sub(v, scale(f, v[1].max(0.0))));
    // From a hanging arm with its elbow behind, swung to where the hand is.
    let hanging = unit(sum([(u, -1.0), (f, 0.15), (out, 0.10)]))?;
    let bend = unit(sum([(f, -0.90), (out, 0.35), (u, -0.25)]))?;
    let swung = beside(qrot(qbetween(hanging, dir)?, bend));
    let mut side = if length(swung) > 0.2 {
        let swung = unit(swung)?;
        let [x, y, z] = [v[0] / len, v[1] / len, v[2] / len];
        let short = (0.6 - y).max(0.0);
        let mut deg = -60.0 * z;
        deg += if z > 0.0 { 70.0 } else { 100.0 } * short * z;
        deg -= 50.0 * (x * left + 0.1).max(0.0);
        let a = deg.clamp(-60.0, 25.0).to_radians() * left;
        add(scale(swung, a.cos()), scale(cross(back, swung), a.sin()))
    } else {
        beside(sum([(u, -0.75), (out, 0.45), (f, -0.40)]))
    };
    let outward = unit(beside(out));
    let fallback = || outward.or_else(|| unit(beside(scale(f, -1.0)))).or_else(|| unit(beside(scale(u, -1.0))));
    side = behind(side);
    side = if length(side) < 0.3 { fallback()? } else { unit(side)? };
    // A hand across the chest lifts the elbow away from it.
    let reach = (dist / len).min(1.0);
    if let Some(outward) = outward {
        let over = (v[0] * left).max(0.0) / len;
        let k = 0.65
            * ((over - 0.05) / 0.10).clamp(0.0, 1.0)
            * ((0.90 - reach) / 0.35).clamp(0.0, 1.0)
            * (1.0 - (v[2] / len - 0.05) / 0.30).clamp(0.0, 1.0);
        side = add(scale(side, 1.0 - k), scale(outward, k));
    }
    side = unit(behind(side)).or_else(fallback)?;
    // A nearly straight arm lets it sag.
    if let Some(sag) = unit(beside(sum([(u, -1.0), (f, -0.3), (r, 0.0)]))) {
        let k = ((reach - 0.88) / 0.10).clamp(0.0, 1.0);
        side = unit(add(scale(side, 1.0 - k), scale(sag, k))).unwrap_or(sag);
    }
    // A folded one hangs, too.
    if let Some(rest) = unit(beside(sum([(out, 0.30), (u, -1.0), (f, -2.0)]))) {
        let k = (1.0 - reach / 0.5).clamp(0.0, 1.0) * 0.75;
        side = unit(add(scale(side, 1.0 - k), scale(rest, k))).unwrap_or(rest);
    }
    Some(side)
}

/// The clavicle's turn towards what the hand reaches for: a little ahead, and up with the arm.
fn girdle(right: bool, clavicle: V, shoulder: V, hand: V, len: f32) -> Q {
    let v = sub(hand, shoulder);
    let Some(dir) = unit(v) else { return [0.0, 0.0, 0.0, 1.0] };
    let stretch = smooth(length(v) / len, 0.86, 1.12);
    let (front, rise) = (dir[1].clamp(-0.35, 1.0), dir[2].clamp(-0.20, 1.0));
    let (over, under) = (smooth(rise, 0.15, 0.90), smooth(-dir[2], 0.30, 0.90));
    let early = (0.45 * smooth(rise, -0.15, 0.80) + 0.35 * smooth(front, 0.15, 0.90)).clamp(0.0, 0.65);
    let k = stretch.max(early);
    let out = if right { dir[0].max(0.0) } else { dir[0].min(0.0) };
    let goal = add(shoulder, [stretch * 0.016 * out, k * 0.045 * front, k * ((0.022 + 0.080 * over) * rise - 0.038 * under)]);
    toward(sub(shoulder, clavicle), sub(goal, clavicle), (16.0 + 23.0 * over + 10.0 * under).to_radians())
}

fn limb(map: &Map, side: usize, chest: Joint, goal: Target, state: &mut ArmState, dt: f32) -> Option<Limb> {
    let right = side == 1;
    let bones = map.arms[side];
    let [rc, ru, rf, rh] = bones.map(|b| map.rest[b].1);
    let (upper, fore) = (length(sub(rf, ru)), length(sub(rh, rf)));
    let len = upper + fore;
    let clavicle = chest.carry(rc);
    let mut shoulder = chest.carry(ru);
    let reach = girdle(right, clavicle, shoulder, goal.wrist, len);
    shoulder = add(clavicle, qrot(reach, sub(shoulder, clavicle)));
    let carried = qnorm(qmul(reach, chest.turn));
    // The hand stays on the controller: past the arm's length the shoulder gives a little, then
    // the arm stretches; too near, the shoulder goes back.
    let v = sub(goal.wrist, shoulder);
    let dir = unit(v)?;
    let give = (length(v) - 0.995 * len).clamp(0.0, 0.04) - (0.35 * len - length(v)).clamp(0.0, 0.06);
    shoulder = add(shoulder, scale(dir, give));
    let dist = length(sub(goal.wrist, shoulder));
    let stretch = (dist / (0.995 * len)).clamp(1.0, 1.12);
    let (a, b) = (upper * stretch, fore * stretch);
    let dist = dist.clamp((a - b).abs() + 0.01, 0.9999 * (a + b));
    let hand = add(shoulder, scale(dir, dist));

    let mut pole = elbow_side(right, shoulder, hand, a + b)?;
    if let Some(was) = state.pole {
        let apart = dot(was, pole).clamp(-1.0, 1.0).acos();
        let mut k = 1.0 - (-dt / 0.05).exp();
        if apart * k > 10.0 * dt {
            k = 10.0 * dt / apart;
        }
        pole = unit(add(was, scale(sub(pole, was), k))).unwrap_or(pole);
    }
    state.pole = Some(pole);
    let mut pole = unit(across(pole, dir))?;
    // Clear of the ribs. An arm across the chest has no such side.
    let out = across([if right { 1.0 } else { -1.0 }, 0.0, 0.0], dir);
    let aside = smooth(length(out), 0.4, 0.8);
    if let Some(out) = unit(out) {
        let lack = (0.12 - dot(pole, out)) * aside;
        if lack > 0.0 {
            pole = unit(across(add(pole, scale(out, lack)), dir)).unwrap_or(out);
        }
    }
    let along = (a * a + dist * dist - b * b) / (2.0 * dist);
    let high = (a * a - along * along).max(0.0).sqrt();
    let elbow = add(shoulder, add(scale(dir, along), scale(pole, high)));
    let (up, down) = (unit(sub(elbow, shoulder))?, unit(sub(hand, elbow))?);

    // The elbow's hinge: at rest the arms are out to the sides and bend ahead.
    let (rest_up, rest_down) = (unit(sub(rf, ru))?, unit(sub(rh, rf))?);
    let hinge = |u: V, d: V, straight: V| {
        let c = cross(u, d);
        if length(c) > 0.05 { unit(c) } else { unit(across(straight, u)) }
    };
    let rest_hinge = hinge(rest_up, rest_down, [0.0, 0.0, if right { 1.0 } else { -1.0 }])?;
    let bent = hinge(up, down, cross(up, scale(pole, -1.0)))?;
    let swing = qnorm(qmul(qbetween(qrot(carried, rest_up), up)?, carried));
    // The upper arm rolls only as far as a shoulder does.
    let now = unit(across(qrot(swing, rest_hinge), up)).unwrap_or(bent);
    let apart = dot(cross(now, bent), up).atan2(dot(now, bent));
    let roll = (apart.abs() - 10f32.to_radians()).clamp(0.0, 65f32.to_radians()) * apart.signum();
    let forearm = align([rest_down, rest_hinge], [down, bent])?;

    // How far the hand is turned from a straight wrist, followed past half a turn.
    let straight = qmul(forearm, map.rest[bones[3]].0);
    let mut twist = twist_of(qnorm(qmul(goal.rotation, conj(straight))), down);
    let turn = std::f32::consts::TAU;
    twist += turn * ((state.twist - twist) / turn).round();
    if twist.abs() > 210f32.to_radians() {
        twist -= turn * twist.signum();
    }
    state.twist = twist;
    let twist = twist.clamp(-2.6, 2.6);
    let share = (0.25 * twist).clamp(-0.785, 0.785);
    Some(Limb {
        joints: [clavicle, shoulder, elbow, hand],
        clavicle: carried,
        carried,
        swing,
        roll,
        forearm: qnorm(qmul(about(down, share), forearm)),
        twist: twist - share,
        axes: [up, down],
        stretch,
    })
}

impl Limb {
    /// Where a bone of the arm goes, from the rest pose.
    fn place(&self, map: &Map, bone: usize, part: Part) -> Option<(Q, V)> {
        let (q, p) = map.rest[bone];
        let side = match part {
            Part::Clavicle(s) | Part::Shoulder(s, _) | Part::Cap(s) | Part::Upper(s) | Part::Twist(s) | Part::Forearm(s) | Part::Cuff(s) => s,
            _ => return None,
        };
        let [_, ru, rf, rh] = map.arms[side].map(|b| map.rest[b].1);
        let [clavicle, shoulder, elbow, _] = self.joints;
        // Along the segment, as a share of it, and stretched with it.
        let on = |from: V, to: V| {
            let line = sub(to, from);
            let share = dot(sub(p, from), line) / dot(line, line);
            (share, add(sub(p, from), scale(line, share * (self.stretch - 1.0))))
        };
        let (from, turn, off) = match part {
            Part::Clavicle(_) => (clavicle, self.clavicle, sub(p, map.rest[map.arms[side][0]].1)),
            Part::Shoulder(_, k) => (shoulder, qblend(self.carried, self.swing, k), sub(p, ru)),
            Part::Cap(_) => (shoulder, self.swing, sub(p, ru)),
            Part::Upper(_) => {
                let (share, off) = on(ru, rf);
                let share = if bone == map.arms[side][1] { 1.0 } else { share.clamp(0.0, 1.0) };
                (shoulder, qmul(about(self.axes[0], self.roll * share), self.swing), off)
            }
            Part::Twist(_) => {
                let (share, off) = on(rf, rh);
                (elbow, qmul(about(self.axes[1], self.twist * share.clamp(0.20, 0.95)), self.forearm), off)
            }
            Part::Cuff(_) => (elbow, qmul(about(self.axes[1], self.twist * 0.92), self.forearm), on(rf, rh).1),
            _ => (elbow, self.forearm, on(rf, rh).1),
        };
        // A bone whose rest place is not on the arm (a slot for props at the origin) has none.
        (length(off) < 0.45 && off.iter().all(|x| x.is_finite())).then(|| (qnorm(qmul(turn, q)), add(from, qrot(turn, off))))
    }
}

/// Hip, knee and foot with the foot where it was, or gliding on the ground out of reach.
fn leg([hip, knee, foot]: [V; 3], new_hip: V, mut goal: V) -> Option<[V; 3]> {
    let (a, b) = (length(sub(knee, hip)), length(sub(foot, knee)));
    if ![a, b].iter().all(|x| (0.10..0.80).contains(x)) {
        return None;
    }
    let most = 0.997 * (a + b);
    let v = sub(goal, new_hip);
    if length(v) > most {
        let flat = v[0].hypot(v[1]);
        let left = (most * most - v[2] * v[2]).max(0.0).sqrt();
        if flat > left && flat > 1e-4 {
            goal[0] = new_hip[0] + v[0] * left / flat;
            goal[1] = new_hip[1] + v[1] * left / flat;
        }
    }
    let v = sub(goal, new_hip);
    let dir = unit(v)?;
    let dist = length(v).clamp((a - b).abs() + 0.05, most.max(length(sub(foot, hip)).min(a + b - 1e-4)));
    let goal = add(new_hip, scale(dir, dist));
    // The knee keeps the side the animation has it on, a little ahead.
    let line = unit(sub(foot, hip))?;
    let pole = add(across(sub(knee, hip), line), [0.0, 0.03, 0.0]);
    let pole = unit(across(pole, dir)).or_else(|| unit(across([0.0, 1.0, 0.0], dir)))?;
    let along = (a * a + dist * dist - b * b) / (2.0 * dist);
    let high = (a * a - along * along).max(0.0).sqrt();
    Some([new_hip, add(new_hip, add(scale(dir, along), scale(pole, high))), goal])
}

/// The torso: hips, each vertebra and the neck, and how far the feet went.
struct Torso {
    pelvis: Joint,
    spine: Vec<Joint>,
    ground: V,
}

fn torso(map: &Map, live: &impl Fn(usize) -> Option<(Q, V)>, p: &Posture, state: &State) -> Option<Torso> {
    let at = |b: usize| live(b).map(|(_, p)| p);
    let hips = at(map.pelvis)?;
    let neck = at(map.neck)?;
    let spine: Vec<V> = map.spine.iter().map(|&b| at(b)).collect::<Option<_>>()?;
    let tall = length(sub(neck, hips));
    // Lying, falling or climbing: the animation has the body.
    if !(0.25..0.9).contains(&tall) || neck[2] - hips[2] < 0.6 * tall {
        return None;
    }
    let ground = [state.ground[0], state.ground[1], 0.0];
    let lean = [p.lean[0] - ground[0], p.lean[1] - ground[1], 0.0];
    let off = length(lean);
    let bend = (0.8 * off / tall).min(0.8).asin();
    let hinge = unit(cross([0.0, 0.0, 1.0], lean)).unwrap_or([1.0, 0.0, 0.0]);
    // With a weapon the title stands side on, which would take the weapon's shoulder back.
    let line = sub(at(map.arms[1][1])?, at(map.arms[0][1])?);
    let square = (0.45 * p.yaw).clamp(-0.6, 0.6) - line[1].atan2(line[0]);
    let square = square.clamp(-1.2, 1.2) * state.armed;

    let n = spine.len();
    let turn = |share: f32| qmul(about(hinge, bend * (0.3 + 0.7 * share)), about([0.0, 0.0, 1.0], square * share));
    let pelvis = Joint { was: hips, at: hips, turn: turn(0.0) };
    let mut joints = Vec::with_capacity(n);
    let mut last = pelvis;
    for (k, &was) in spine.iter().enumerate() {
        let share = ((k + 1) * (k + 2)) as f32 / (n * (n + 1)) as f32;
        last = Joint { was, at: last.carry(was), turn: turn(share) };
        joints.push(last);
    }
    // The rest of the way the hips go.
    let goal = add(add(neck, lean), [0.0, 0.0, -state.drop]);
    let lack = sub(goal, last.carry(neck));
    // The hips stop above the heels, also when the title crouches as well.
    let heels = at(map.legs[0][2])?[2].min(at(map.legs[1][2])?[2]);
    let floor = heels + 0.18 - hips[2];
    let shift = [lack[0].clamp(-0.35, 0.35), lack[1].clamp(-0.35, 0.35), lack[2].clamp(-0.55, 0.0).max(floor.min(0.0))];
    let shift = add(shift, ground);
    let go = |j: Joint| Joint { at: add(j.at, shift), ..j };
    Some(Torso { pelvis: go(pelvis), spine: joints.into_iter().map(go).collect(), ground })
}

/// Poses the body around the tracked hands. `live` gives a bone of the title's animation.
pub(super) fn pose(map: &Map, live: impl Fn(usize) -> Option<(Q, V)>, targets: [Option<Target>; 2], p: Option<&Posture>, when: Instant, state: &mut State) -> Option<Posed> {
    let dt = state.tick(when);
    if let Some(p) = p {
        state.follow(p, dt);
    }
    let torso = p.and_then(|p| torso(map, &live, p, state));
    let top = map.spine.len() - 1;
    let (chest_turn, chest_at) = live(map.spine[top])?;
    let chest = torso.as_ref().map_or(Joint { was: chest_at, at: chest_at, turn: [0.0, 0.0, 0.0, 1.0] }, |t| t.spine[top]);
    // The same joint, from the rest pose.
    let (rest_turn, rest_at) = map.rest[map.spine[top]];
    let girdle = Joint { was: rest_at, at: chest.at, turn: qnorm(qmul(qmul(chest.turn, chest_turn), conj(rest_turn))) };
    let mut limbs = [None, None];
    for side in 0..2 {
        match targets[side] {
            Some(goal) => limbs[side] = Some(limb(map, side, girdle, goal, &mut state.arms[side], dt)?),
            None => state.arms[side] = ArmState::default(),
        }
    }
    let legs = [0, 1].map(|s| {
        let t = torso.as_ref()?;
        let was = map.legs[s].map(|b| live(b).map(|x| x.1));
        let was = [was[0]?, was[1]?, was[2]?];
        let new = leg(was, t.pelvis.carry(was[0]), add(was[2], t.ground))?;
        let thigh = qbetween(sub(was[1], was[0]), sub(new[1], new[0]))?;
        let calf = qbetween(sub(was[2], was[1]), sub(new[2], new[1]))?;
        let turns = [thigh, calf, [0.0, 0.0, 0.0, 1.0]];
        Some(std::array::from_fn::<Joint, 3, _>(|i| Joint { was: was[i], at: new[i], turn: turns[i] }))
    });

    let n = map.parts.len();
    let mut out = Posed { bones: vec![None; n], joints: [None, None], moved: vec![None; n] };
    for (side, l) in limbs.iter().enumerate() {
        out.joints[side] = l.as_ref().map(|l| [l.joints[1], l.joints[2], l.joints[3]]);
    }
    for i in 0..n {
        let Some((q, at)) = live(i) else { continue };
        let part = map.parts[i];
        let side = match part {
            Part::Clavicle(s) | Part::Shoulder(s, _) | Part::Cap(s) | Part::Upper(s) | Part::Twist(s) | Part::Forearm(s) | Part::Cuff(s) | Part::Hand(s) => Some(s),
            _ => None,
        };
        let arm = side.and_then(|s| limbs[s].as_ref());
        if arm.is_some() && matches!(part, Part::Hand(_)) {
            continue;
        }
        if let Some((q2, at2)) = arm.and_then(|l| l.place(map, i, part)) {
            out.bones[i] = Some((q2, at2));
            out.moved[i] = Some((at, at2, qnorm(qmul(q2, conj(q)))));
            continue;
        }
        let Some(t) = &torso else { continue };
        let joint = match part {
            Part::Loose => Joint { was: [0.0; 3], at: t.ground, turn: [0.0, 0.0, 0.0, 1.0] },
            Part::Pelvis => t.pelvis,
            Part::Spine(k) => t.spine[k],
            Part::Thigh(s) | Part::Calf(s) | Part::Foot(s) => {
                let k = match part {
                    Part::Thigh(_) => 0,
                    Part::Calf(_) => 1,
                    _ => 2,
                };
                legs[s].map_or(t.pelvis, |l| l[k])
            }
            _ => t.spine[top],
        };
        let (q2, at2) = (qnorm(qmul(joint.turn, q)), joint.carry(at));
        out.bones[i] = Some((q2, at2));
        out.moved[i] = Some((at, at2, joint.turn));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A person in a T pose, with turned bone frames as the title's have.
    fn person() -> (Map, Vec<(Q, V)>) {
        let mut names = Vec::new();
        let mut parents = Vec::new();
        let mut rest = Vec::new();
        let mut bone = |name: &str, parent: i16, at: V| {
            names.push(name.to_string());
            parents.push(parent);
            let i = names.len() as f32;
            rest.push((qnorm([0.3 * i.sin(), 0.2, 0.1 * i.cos(), 0.8]), at));
            names.len() as i16 - 1
        };
        let root = bone("skel_root", -1, [0.0, 0.0, 0.0]);
        let pelvis = bone("skel_pelvis", root, [0.0, 0.0, 0.0]);
        let mut last = pelvis;
        for k in 0..4 {
            last = bone(&format!("skel_spine{k}"), last, [0.0, -0.01, 0.08 + 0.10 * k as f32]);
        }
        let neck = bone("skel_neck0", last, [0.0, 0.0, 0.55]);
        bone("skel_head", neck, [0.0, 0.02, 0.65]);
        for (s, o) in [("l", -1.0), ("r", 1.0)] {
            let c = bone(&format!("skel_{s}_clavicle"), last, [0.03 * o, 0.0, 0.48]);
            bone(&format!("bm_{s}_deltoid"), c, [0.19 * o, 0.0, 0.50]);
            let u = bone(&format!("skel_{s}_upperarm"), c, [0.18 * o, 0.0, 0.47]);
            bone(&format!("rb_{s}_armroll"), u, [0.32 * o, 0.0, 0.47]);
            let f = bone(&format!("skel_{s}_forearm"), u, [0.46 * o, 0.0, 0.47]);
            bone(&format!("rb_{s}_wrist"), f, [0.68 * o, 0.0, 0.47]);
            bone(&format!("ph_{s}_slot"), f, [0.0, 0.0, 0.0]);
            bone(&format!("skel_{s}_hand"), f, [0.72 * o, 0.0, 0.47]);
            let t = bone(&format!("skel_{s}_thigh"), pelvis, [0.09 * o, 0.0, -0.05]);
            let k = bone(&format!("skel_{s}_calf"), t, [0.09 * o, 0.02, -0.48]);
            bone(&format!("skel_{s}_foot"), k, [0.09 * o, 0.0, -0.90]);
        }
        // As the title has it, looking the other way.
        let behind: Vec<(Q, V)> = rest.iter().map(|&(q, p)| (qmul([0.0, 0.0, 1.0, 0.0], q), [-p[0], -p[1], p[2]])).collect();
        let map = super::map(&names, &parents, &behind).unwrap();
        for (a, b) in map.rest.iter().zip(&rest) {
            near(a.1, b.1, 1e-5);
            near(qrot(a.0, [1.0, 0.0, 0.0]), qrot(b.0, [1.0, 0.0, 0.0]), 1e-5);
        }
        assert!(super::map(&names[..5], &parents, &rest).is_err());
        (map, rest)
    }
    fn target(at: V) -> Target {
        Target { wrist: at, rotation: qfrom_columns([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]) }
    }
    fn still() -> Posture {
        Posture { lean: [0.0; 3], yaw: 0.0, armed: false }
    }
    fn near(a: V, b: V, by: f32) {
        assert!(length(sub(a, b)) < by, "{a:?} {b:?}");
    }

    #[test]
    fn hands_are_reached_with_whole_arms_and_elbows_down_or_behind() {
        let (map, rest) = person();
        for x in [-0.25f32, 0.0, 0.2, 0.45] {
            for y in [0.12f32, 0.25, 0.4, 0.5] {
                for z in [-0.1f32, 0.15, 0.35, 0.6] {
                    for side in 0..2 {
                        let o = if side == 1 { 1.0 } else { -1.0 };
                        let goal = [x * o, y, z];
                        if length(sub(goal, rest[map.arms[side][1]].1)) > 0.60 {
                            continue; // Out of anyone's reach.
                        }
                        let mut targets = [None, None];
                        targets[side] = Some(target(goal));
                        let posed = pose(&map, |i| Some(rest[i]), targets, Some(&still()), Instant::now(), &mut State::default()).unwrap();
                        let [s, e, w] = posed.joints[side].unwrap();
                        near(w, goal, 0.002);
                        assert!((0.27..0.315).contains(&length(sub(e, s))) && (0.25..0.292).contains(&length(sub(w, e))));
                        // Not ahead of the hand (but below it, with the hand at the face), nor above both ends.
                        let mid = scale(add(s, w), 0.5);
                        assert!(e[1] < s[1].max(w[1]) + if y < 0.2 { 0.12 } else { 0.03 }, "elbow ahead {goal:?} {e:?}");
                        assert!(e[2] < s[2].max(w[2]) + 0.06, "elbow up {goal:?} {e:?}");
                        assert!(x <= 0.0 || (e[0] - mid[0]) * o > -0.03, "elbow in {goal:?} {e:?}");
                        let [_, u, f, _] = map.arms[side];
                        near(posed.bones[u].unwrap().1, s, 1e-4);
                        near(posed.bones[f].unwrap().1, e, 1e-4);
                        // The forearm bone points at the wrist.
                        let (q, at) = posed.bones[f].unwrap();
                        let local = qrot(conj(rest[f].0), unit(sub(rest[map.arms[side][3]].1, rest[f].1)).unwrap());
                        near(qrot(q, local), unit(sub(w, at)).unwrap(), 0.001);
                        assert!(posed.bones[map.arms[side][3]].is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_moves_while_standing_still_without_hands() {
        let (map, rest) = person();
        let posed = pose(&map, |i| Some(rest[i]), [None, None], Some(&still()), Instant::now(), &mut State::default()).unwrap();
        for (i, b) in posed.bones.iter().enumerate() {
            near(b.unwrap().1, rest[i].1, 0.006);
        }
    }

    #[test]
    fn the_body_follows_the_head_and_the_feet_stay() {
        let (map, rest) = person();
        let mut state = State::default();
        let start = Instant::now();
        pose(&map, |i| Some(rest[i]), [None, None], Some(&still()), start, &mut state);
        // A bow, a lean to the side and a squat.
        for lean in [[0.0, 0.2, -0.05], [0.2, 0.0, -0.05], [0.0, 0.05, -0.35]] {
            let mut state = state.clone();
            let mut posed = None;
            for k in 1..=20 {
                let p = Posture { lean, ..still() };
                posed = pose(&map, |i| Some(rest[i]), [None, None], Some(&p), start + Duration::from_millis(14 * k), &mut state);
            }
            let posed = posed.unwrap();
            let neck = posed.bones[map.neck].unwrap().1;
            near(neck, add(rest[map.neck].1, lean), 0.06);
            for s in 0..2 {
                let [t, k, f] = map.legs[s].map(|b| posed.bones[b].unwrap().1);
                let [rt, rk, rf] = map.legs[s].map(|b| rest[b].1);
                near(f, rf, 0.09);
                assert!((length(sub(k, t)) - length(sub(rk, rt))).abs() < 0.002);
                assert!((length(sub(f, k)) - length(sub(rf, rk))).abs() < 0.002);
                assert!(k[1] > 0.5 * (t[1] + f[1]) - 0.01, "knee behind {k:?}");
            }
        }
        // Standing beside the title's place for long, the feet come along.
        let p = Posture { lean: [0.25, 0.0, 0.0], ..still() };
        let mut posed = None;
        for k in 1..=1500 {
            posed = pose(&map, |i| Some(rest[i]), [None, None], Some(&p), start + Duration::from_millis(14 * k), &mut state);
        }
        let posed = posed.unwrap();
        near(posed.bones[map.legs[0][2]].unwrap().1, add(rest[map.legs[0][2]].1, [0.25, 0.0, 0.0]), 0.02);
    }

    #[test]
    fn a_weapon_squares_the_shoulders() {
        let (map, rest) = person();
        // The title stands with the right shoulder back.
        let aside = about([0.0, 0.0, 1.0], -0.7);
        let live = |i: usize| Some((qmul(aside, rest[i].0), qrot(aside, rest[i].1)));
        let mut state = State::default();
        let start = Instant::now();
        let mut posed = None;
        for k in 0..100 {
            posed = pose(&map, live, [None, None], Some(&Posture { armed: true, ..still() }), start + Duration::from_millis(14 * k), &mut state);
        }
        let posed = posed.unwrap();
        let [l, r] = [0, 1].map(|s| posed.bones[map.arms[s][1]].unwrap().1);
        assert!((r[1] - l[1]).abs() < 0.03, "{l:?} {r:?}");
    }

    #[test]
    fn a_nod_is_no_lean_and_the_twist_passes_half_a_turn() {
        let (sn, cs) = 0.9f32.sin_cos();
        let (ahead, up) = ([0.0, cs, -sn], [0.0, sn, cs]);
        let eye = sub(add(scale(ahead, 0.09), scale(up, 0.10)), [0.0, 0.09, 0.10]);
        near(posture(eye, ahead, up, false).lean, [0.0; 3], 1e-5);

        let (map, rest) = person();
        let mut state = State::default();
        let start = Instant::now();
        let mut last: Option<Q> = None;
        for k in 0..=56 {
            let mut goal = target([0.2, 0.4, 0.2]);
            goal.rotation = qmul(about([0.0, 1.0, 0.0], (5.0 * k as f32 - 140.0).to_radians()), goal.rotation);
            let posed = pose(&map, |i| Some(rest[i]), [None, Some(goal)], None, start + Duration::from_millis(14 * k), &mut state).unwrap();
            let q = posed.bones[map.parts.iter().rposition(|p| *p == Part::Twist(1)).unwrap()].unwrap().0;
            if let Some(was) = last {
                let same = q.iter().zip(was).map(|(a, b)| a * b).sum::<f32>().abs().min(1.0);
                assert!(2.0 * same.acos() < 0.25, "jump at {k}");
            }
            last = Some(q);
        }
    }
}
