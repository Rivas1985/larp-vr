//! First-person, render-only two-bone controller IK.
//! Quaternion helpers adapted from niansi12580/kestrel-next (GPL-3.0-or-later),
//! 021b70bb2b77b07370dcdbe8bb6bfc3242b89d3b, crates/kn-hle/src/arms.rs.
//! Palette layout, actor identification and hand axes follow the same project.
//! Calculate a complete change set before touching any model-space transforms.
use larp_gpu::vr::{self, GripSample};
use std::sync::{
    Mutex,
    atomic::{
        AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
};
use std::time::{Duration, Instant};

#[path = "gunplay.rs"]
pub mod gunplay;
#[path = "body.rs"]
mod body;

type Matrix = [[f32; 4]; 4];
type Bone = [f32; 12];
const PLAYER_SLOT: usize = 0x0ab5_6e38;
static BASE: AtomicUsize = AtomicUsize::new(0);
static INSTANCE: AtomicUsize = AtomicUsize::new(0);
static ACTOR: Mutex<Option<Frame>> = Mutex::new(None);
static DATA: AtomicUsize = AtomicUsize::new(0);
static SKELETON: AtomicUsize = AtomicUsize::new(0);
static PLAYER: AtomicUsize = AtomicUsize::new(0);

pub fn enable_for_title(base: usize) {
    BASE.store(base, Release);
}

#[derive(Clone, Copy)]
struct Target {
    wrist: V,
    rotation: Q,
}
#[derive(Clone, Copy)]
struct Frame {
    when: Instant,
    player: usize,
    instance: usize,
    body: Matrix,
    view: Matrix,
    targets: [Option<Target>; 2],
    posture: body::Posture,
}

fn xyz(row: [f32; 4]) -> V {
    [row[0], row[1], row[2]]
}
fn world(row: [f32; 4]) -> V {
    let packed = row[3].to_bits();
    [
        row[0] + 32. * (packed as i16 as f32),
        row[1] + 32. * ((packed >> 16) as i16 as f32),
        row[2],
    ]
}
fn basis(m: Matrix) -> Option<[V; 3]> {
    let a = [xyz(m[0]), xyz(m[1]), xyz(m[2])];
    (a.iter().all(|&v| (0.94..1.06).contains(&length(v))) && dot(cross(a[0], a[1]), a[2]) > 0.90)
        .then_some(a)
}
fn convert(camera: Matrix, player: Matrix, grip: GripSample) -> Option<Target> {
    let [r, f, u] = basis(camera)?;
    let axes = basis(player)?;
    let origin = sub(world(camera[3]), world(player[3]));
    // In true first-person the camera sits over the player's body (small horizontal XY offset),
    // whereas automatic third-person cameras (takedowns, finishers, climbs, cover) pull back
    // 1.2–3.5 m horizontally even when total 3D distance is still < 2.75 m.
    if !(0.0..2.75).contains(&length(origin)) || origin[0].hypot(origin[1]) > 0.85 {
        return None;
    }
    let local = |v: V| axes.map(|axis| dot(axis, v));
    let game = |v: V| add(scale(r, v[0]), sub(scale(u, v[1]), scale(f, v[2])));
    let ahead = unit(local(game(grip.forward)))?;
    let right = unit(cross(ahead, local(game(grip.up))))?;
    let up = cross(right, ahead);
    let rotation = qfrom_columns(ahead, up, right);
    let wrist = sub(local(add(origin, game(grip.offset))), scale(ahead, 0.07));
    (length(wrist) < 3.).then_some(Target { wrist, rotation })
}

// Copy only simple numeric types from our own mapped title. A stale player
// during a scene transition should skip this frame, not fault the camera.
fn read<T: Copy + Default>(at: usize) -> Option<T> {
    use windows_sys::Win32::System::{
        Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess,
    };
    if at < 65536 {
        return None;
    }
    let mut result = T::default();
    let mut n = 0;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as _,
            (&mut result as *mut T).cast(),
            size_of::<T>(),
            &mut n,
        )
    };
    (ok != 0 && n == size_of::<T>()).then_some(result)
}
/// Straight ahead in the view (right, forward, up): how knives, bottles and grenades are aimed.
/// Along the thing itself, as with a barrel, the title would throw it at the sky or the feet.
const AHEAD: V = [0.0, 1.0, 0.0];

/// `moved` is how far the headset took the camera from the title's own place.
fn capture(base: usize, cam: Matrix, moved: V) -> Option<Frame> {
    let hands = vr::grip_samples()?;
    let player = read::<usize>(base.checked_add(PLAYER_SLOT)?)?;
    let instance = read::<usize>(player.checked_add(0x28)?)?;
    if instance < 65536 || player < 65536 {
        return None;
    }
    let body = read::<Matrix>(player.checked_add(0x40)?)?;
    let mut targets = hands.map(|h| h.and_then(|g| convert(cam, body, g)));
    let stance = basis(body).map(|axes| Stance { axes });
    let carried = (*HOLD.lock().unwrap_or_else(|e| e.into_inner())).filter(|c| c.still(player));
    let axes = basis(body);
    let head = axes.map(|axes| axes.map(|a| dot(a, sub(world(cam[3]), world(body[3])))));
    let down = axes.map_or([0.0, 0.0, -1.0], |axes| axes.map(|a| -a[2]));
    let busy = gunplay::step(player, &mut targets, carried.as_ref(), head, down);
    let supported = apply_two_hand(&mut targets, carried.filter(|c| !busy && gunplay::is_gun(c.handle)).map(|c| {
        let back = scale(qrot(c.hold.turn, [1.0, 0.0, 0.0]), gunplay::pumped());
        Hold { support: sub(c.hold.support, back), ..c.hold }
    }), stance);
    gunplay::hold_pose(carried.as_ref(), supported, vr::controller_state().right_trigger);
    vr::set_melee_in_hand(carried.is_some_and(|c| gunplay::is_melee(c.handle)));
    if let Some(c) = &carried {
        gunplay::recoil(&mut targets, c.hold.turn, supported);
    }
    gunplay::note_muzzle(player, carried.as_ref(), targets[1], body, cam);
    // The aim follows the weapon in the hand also while the title does not draw it.
    if let Some((c, right)) = carried.zip(targets[1]).filter(|(c, _)| c.drawn.elapsed() > Duration::from_millis(60)) {
        let muzzle = qrot(right.rotation, qrot(c.hold.turn, [1.0, 0.0, 0.0]));
        if let Some((axes, view)) = basis(body).zip(basis(cam)) {
            let v = add(add(scale(axes[0], muzzle[0]), scale(axes[1], muzzle[1])), scale(axes[2], muzzle[2]));
            let axis = if gunplay::is_gun(c.handle) { view.map(|a| dot(a, v)) } else { AHEAD };
            vr::set_visual_attachment(Some(axis));
            static KEPT: AtomicUsize = AtomicUsize::new(0);
            let n = KEPT.fetch_add(1, Relaxed);
            if n < 20 || n % 200 == 0 {
                vr::log_msg(&format!("vr: aim kept on the weapon while it is not drawn ({n}) ms={}", c.drawn.elapsed().as_millis()));
            }
        }
    }
    let to_body = |v: V| axes.map(|axes| axes.map(|a| dot(a, v)));
    let posture = body::posture(to_body(moved)?, to_body(xyz(cam[1]))?, to_body(xyz(cam[2]))?, carried.is_some());
    targets.iter().any(Option::is_some).then_some(Frame {
        player,
        instance,
        body,
        view: cam,
        targets,
        posture,
        when: Instant::now(),
    })
}
pub fn camera(cam: Matrix, moved: V) {
    let base = BASE.load(Acquire);
    if base == 0 {
        return;
    }
    if !vr::larp_arms() && INSTANCE.load(Relaxed) == 0 {
        return;
    }
    let frame = if vr::larp_arms()
        && crate::firstperson::on()
        && !vr::in_vehicle()
        && !crate::vehicle::is_cinematic_camera_active()
        && !crate::mouselook::look_locked()
    {
        capture(base, cam, moved)
    } else {
        None
    };
    static SAMPLES: AtomicUsize = AtomicUsize::new(0);
    if vr::larp_arms() && SAMPLES.fetch_add(1, Relaxed) % 180 == 0 {
        vr::log_msg(&format!(
            "vr: IK camera first_person={} on_foot={} tracking={} targets={:?} matched={} rendered={}",
            crate::firstperson::on(),
            !vr::in_vehicle(),
            vr::grip_samples().is_some(),
            frame.map(|f| f.targets.map(|t| t.is_some())),
            SKELETON.load(Relaxed) != 0,
            COUNT.load(Relaxed)
        ));
    }
    static LOST: AtomicUsize = AtomicUsize::new(0);
    static HAD: AtomicUsize = AtomicUsize::new(0);
    if HAD.swap(usize::from(frame.is_some()), Relaxed) == 1 && frame.is_none() && LOST.fetch_add(1, Relaxed) < 60 {
        vr::log_msg(&format!(
            "vr: IK lost its frame arms={} first_person={} vehicle={} cinematic={} look_locked={} grips={}",
            vr::larp_arms(), crate::firstperson::on(), vr::in_vehicle(),
            crate::vehicle::is_cinematic_camera_active(), crate::mouselook::look_locked(), vr::grip_samples().is_some(),
        ));
    }
    publish(frame);
}

fn publish(frame: Option<Frame>) {
    let player = frame.map_or(0, |x| x.player);
    let instance = frame.map_or(0, |x| x.instance);
    let mut current = ACTOR.lock().unwrap_or_else(|e| e.into_inner());
    if player != PLAYER.load(Relaxed) || instance != INSTANCE.load(Relaxed) {
        *WRISTS.lock().unwrap_or_else(|e| e.into_inner()) = [None, None];
        vr::set_visual_attachment(None);
        *BINDINGS.lock().unwrap_or_else(|e| e.into_inner()) = [None, None];
        *SOCKETS.lock().unwrap_or_else(|e| e.into_inner()) = [None, None];
        SKELETON.store(0, Release);
        DATA.store(0, Release);
    }
    *current = frame;
    PLAYER.store(player, Release);
    INSTANCE.store(instance, Release);
}
type V = [f32; 3];
type Q = [f32; 4];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(a: V) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: V) -> Option<V> {
    let n = length(a);
    (n > 1e-6 && n.is_finite()).then(|| scale(a, 1.0 / n))
}

/// Hamilton product `a b` (`b` first, then `a`).
fn qmul(a: Q, b: Q) -> Q {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
fn qrot(q: Q, v: V) -> V {
    let u = [q[0], q[1], q[2]];
    let t = scale(cross(u, v), 2.0);
    add(add(v, scale(t, q[3])), cross(u, t))
}
fn qnorm(q: Q) -> Q {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3])
        .sqrt()
        .max(1e-9);
    q.map(|c| c / n)
}
/// The least turn taking direction `a` to `b`.
fn qbetween(a: V, b: V) -> Option<Q> {
    let (a, b) = (unit(a)?, unit(b)?);
    let c = cross(a, b);
    let w = 1.0 + dot(a, b);
    if w < 1e-5 {
        // Opposite: half a turn about any axis across.
        let axis = unit(cross(a, [1.0, 0.0, 0.0])).or_else(|| unit(cross(a, [0.0, 1.0, 0.0])))?;
        return Some([axis[0], axis[1], axis[2], 0.0]);
    }
    Some(qnorm([c[0], c[1], c[2], w]))
}
/// The turn whose matrix has columns `x y z` (orthonormal).
fn qfrom_columns(x: V, y: V, z: V) -> Q {
    let (m00, m11, m22) = (x[0], y[1], z[2]);
    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (y[2] - z[1]) / s,
            (z[0] - x[2]) / s,
            (x[1] - y[0]) / s,
            0.25 * s,
        ]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [
            0.25 * s,
            (y[0] + x[1]) / s,
            (z[0] + x[2]) / s,
            (y[2] - z[1]) / s,
        ]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [
            (y[0] + x[1]) / s,
            0.25 * s,
            (z[1] + y[2]) / s,
            (z[0] - x[2]) / s,
        ]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [
            (z[0] + x[2]) / s,
            (z[1] + y[2]) / s,
            0.25 * s,
            (x[1] - y[0]) / s,
        ]
    };
    qnorm(q)
}
fn conj(q: Q) -> Q {
    [-q[0], -q[1], -q[2], q[3]]
}

#[derive(Default)]
struct TwoHandState {
    held: bool,
    blend: f32,
    stock: Stock,
    /// The hold being let go of: the hand eases back from it.
    last: Option<Hold>,
}

static TWO_HAND: Mutex<TwoHandState> = Mutex::new(TwoHandState {
    held: false,
    blend: 0.0,
    stock: Stock { amount: 0.0, aim: None },
    last: None,
});

/// The actor's axes, for [`Stock`].
#[derive(Clone, Copy)]
struct Stance {
    axes: [V; 3],
}

/// LarpCity VR virtual stock (F10). While both hands hold the weapon its direction goes
/// through a speed-adaptive low pass (the One Euro filter of Casiez et al.): hand tremor is
/// damped while a deliberate turn passes nearly unchanged. The filter runs in the title's
/// world frame, so the actor turning under the weapon adds nothing to it.
#[derive(Default)]
struct Stock {
    /// 0 to 1, eased so that taking hold never jumps.
    amount: f32,
    aim: Option<Aim>,
}
#[derive(Clone, Copy)]
struct Aim {
    dir: V,
    /// Low-passed turn rate, rad/s.
    rate: f32,
    raw: V,
    when: Instant,
}

impl Stock {
    /// `dir` is a direction fixed to the weapon, in the actor's frame.
    fn steady(&mut self, level: u32, dir: V, stance: Option<&Stance>, now: Instant) -> V {
        let Some((s, min_hz)) = stance.zip([2.0, 1.0, 0.45].get((level as usize).wrapping_sub(1))) else {
            *self = Self::default();
            return dir;
        };
        let to_world = |v: V| add(add(scale(s.axes[0], v[0]), scale(s.axes[1], v[1])), scale(s.axes[2], v[2]));
        let raw = to_world(dir);
        let previous = self.aim.filter(|a| now.saturating_duration_since(a.when) < Duration::from_millis(250));
        let Some(a) = previous else {
            self.amount = 0.0;
            self.aim = Some(Aim { dir: raw, rate: 0.0, raw, when: now });
            return dir;
        };
        let dt = now.saturating_duration_since(a.when).as_secs_f32();
        if dt <= 0.0 {
            return self.mixed(dir, a.dir, s);
        }
        self.amount = (self.amount + dt / 0.2).min(1.0);
        let pass = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz * dt).exp();
        let turned = dot(a.raw, raw).clamp(-1.0, 1.0).acos() / dt;
        let rate = a.rate + (turned - a.rate) * pass(1.0);
        let out = unit(add(a.dir, scale(sub(raw, a.dir), pass(min_hz + 5.0 * rate)))).unwrap_or(raw);
        self.aim = Some(Aim { dir: out, rate, raw, when: now });
        self.mixed(dir, out, s)
    }

    fn mixed(&self, dir: V, filtered: V, s: &Stance) -> V {
        let f = s.axes.map(|a| dot(a, filtered));
        unit(add(scale(dir, 1.0 - self.amount), scale(f, self.amount))).unwrap_or(dir)
    }
}

/// The weapon in the right hand as the left one finds it, in the right wrist's frame (+X
/// ahead, +Y up, +Z right). It does not depend on where the hands are.
#[derive(Clone, Copy, Debug)]
struct Hold {
    /// Turns the weapon's axes (+X muzzle, +Y left, +Z up) into the wrist's.
    turn: Q,
    /// The weapon's own origin.
    origin: V,
    /// The middle of the right hand's grip.
    grip: V,
    /// Where the left hand belongs.
    support: V,
    /// The support hand's calibration from F10.
    adjust: [i16; 6],
}
/// The weapon last drawn in the right hand, and where the title says it is carried.
#[derive(Clone, Copy)]
struct Carried {
    hold: Hold,
    drawn: Instant,
    entity: usize,
    handle: u32,
    record: usize,
    bones: u32,
}
static HOLD: Mutex<Option<Carried>> = Mutex::new(None);

impl Carried {
    /// Whether the weapon is still in the hand. The title can go without drawing it, for one
    /// when it is aimed far from the view; its attachment record then still tells.
    fn still(&self, player: usize) -> bool {
        let age = self.drawn.elapsed();
        age < Duration::from_millis(300)
            || age < Duration::from_secs(10)
                && read::<u32>(self.entity + 0x9c) == Some(self.handle)
                && attached_to(self.record, player)
                && read::<u32>(self.record + 0x148) == Some(self.bones)
    }
}

/// How the left hand takes the weapon.
#[derive(Clone, Copy)]
struct Take {
    trigger: f32,
    /// Near the weapon is enough, without the trigger.
    automatic: bool,
}

/// The left hand's palm in its wrist's frame. The palm faces +Z on that hand.
const LEFT_PALM: V = [0.080, 0.0, 0.030];
/// How far above the weapon's own point the left hand sits: below it, as seen in the headset.
const SUPPORT_RAISE: f32 = -0.030;
/// From this distance between grip and support on, the left hand steers the weapon.
const STEER_FROM: f32 = 0.09;

fn turn_about(axis: V, deg: f32) -> Q {
    let (s, c) = (deg.to_radians() * 0.5).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

/// From `a` to `b` by `t`, the short way.
fn qblend(a: Q, b: Q, t: f32) -> Q {
    let sign = if a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
    qnorm(std::array::from_fn(|i| a[i] * (1.0 - t) + b[i] * sign * t))
}

/// Distance of `p` from the segment `a`-`b`.
fn off_segment(p: V, a: V, b: V) -> f32 {
    let ab = sub(b, a);
    let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-9)).clamp(0.0, 1.0);
    length(sub(p, add(a, scale(ab, t))))
}

/// Two-handed hold. With the left hand at the weapon and its trigger held, the hand locks to
/// the weapon's own support point. A long weapon then turns about the right wrist until its
/// line through that point passes through the real left palm, keeping the right hand's roll;
/// a pistol keeps the right hand's aim. The left hand's pose on the weapon and the grab and
/// release limits follow dariulone/VI-vr-port (GPL-3.0-or-later), crates/vr-runtime/src/two_hand.rs.
fn apply_two_hand_with(
    state: &mut TwoHandState,
    targets: &mut [Option<Target>; 2],
    hold: Option<Hold>,
    take: Take,
    stock: Option<(u32, Stance, Instant)>,
) -> bool {
    let (Some(left), Some(right)) = (targets[0], targets[1]) else {
        *state = TwoHandState::default();
        return false;
    };
    let at = |v: V| add(right.wrist, qrot(right.rotation, v));
    let palm = add(left.wrist, qrot(left.rotation, LEFT_PALM));
    let mut turn = None;
    let mut keep = false;
    if let Some(h) = hold {
        let ahead = qrot(right.rotation, qrot(h.turn, [1.0, 0.0, 0.0]));
        let (grip, support) = (at(h.grip), at(h.support));
        let steers = length(sub(h.support, h.grip)) >= STEER_FROM;
        let gap = if steers {
            off_segment(palm, sub(support, scale(ahead, 0.05)), add(support, scale(ahead, 0.14)))
        } else {
            length(sub(palm, grip))
        };
        let mut aim = Some((ahead, ahead));
        if steers {
            // The point of the weapon's line as far from the wrist as the palm is.
            let (a, reach) = (sub(support, right.wrist), sub(palm, right.wrist));
            let m = dot(a, ahead);
            let far = m * m - dot(a, a) + dot(reach, reach);
            let point = add(a, scale(ahead, -m + far.max(0.0).sqrt()));
            aim = unit(point).zip(unit(reach)).filter(|(p, q)| dot(*p, *q) > 0.34);
        }
        let (take_at, drop_at) = if take.automatic { (0.11, 0.22) } else { (0.17, 0.65) };
        let wanted = take.automatic || take.trigger >= if state.held { 0.25 } else { 0.5 };
        keep = wanted && aim.is_some() && gap <= if state.held { drop_at } else { take_at };
        if keep && !state.held {
            static TAKEN: AtomicUsize = AtomicUsize::new(0);
            if TAKEN.fetch_add(1, Relaxed) < 60 {
                let turned = aim.map_or(0.0, |(p, q)| dot(p, q).clamp(-1.0, 1.0).acos().to_degrees());
                vr::log_msg(&format!("vr: two-hand hold taken gap_mm={:.0} steers={steers} turn_deg={turned:.1} {h:.3?}", gap * 1000.0));
            }
        }
        turn = aim;
        state.last = Some(h);
    }
    state.held = keep;
    state.blend = (state.blend + if keep { 0.2 } else { -0.2 }).clamp(0.0, 1.0);
    let Some(h) = state.last.filter(|_| state.blend > 0.01) else {
        state.stock = Stock::default();
        return false;
    };
    let mut held = right.rotation;
    if let Some((from, to)) = turn {
        let mut dir = unit(add(scale(from, 1.0 - state.blend), scale(to, state.blend))).unwrap_or(from);
        match stock {
            Some((level, stance, now)) if keep => dir = state.stock.steady(level, dir, Some(&stance), now),
            _ => state.stock = Stock::default(),
        }
        if let Some(q) = qbetween(from, dir) {
            held = qnorm(qmul(q, right.rotation));
            targets[1] = Some(Target { wrist: right.wrist, rotation: held });
        }
    }
    // The left hand on the weapon: under the handguard, or round the right hand on a pistol.
    let at = |v: V| add(right.wrist, qrot(held, v));
    let axis = |v: V| qrot(held, qrot(h.turn, v));
    let (f, u, right_of) = (axis([1.0, 0.0, 0.0]), axis([0.0, 0.0, 1.0]), axis([0.0, -1.0, 0.0]));
    let along = qfrom_columns(f, u, right_of);
    let (pose, point) = if length(sub(h.support, h.grip)) >= STEER_FROM {
        (qmul(turn_about(f, -58.0), qmul(turn_about(u, -14.0), along)), at(h.support))
    } else {
        let yawed = qmul(turn_about(u, -26.0), along);
        let side = qrot(yawed, [0.0, 0.0, 1.0]);
        let point = add(at(h.grip), add(scale(right_of, -0.020), add(scale(f, 0.010), scale(u, -0.012))));
        (qmul(turn_about(side, -12.0), yawed), point)
    };
    let c = h.adjust.map(f32::from);
    let pose = qnorm(qmul(pose, calib_turn(c[3], c[4], c[5])));
    let moved = add(scale(f, c[0] * 0.001), add(scale(u, SUPPORT_RAISE + c[1] * 0.001), scale(right_of, c[2] * 0.001)));
    let wrist = sub(add(point, moved), qrot(pose, LEFT_PALM));
    targets[0] = Some(Target {
        wrist: add(scale(left.wrist, 1.0 - state.blend), scale(wrist, state.blend)),
        rotation: qblend(left.rotation, pose, state.blend),
    });
    state.held
}

fn apply_two_hand(targets: &mut [Option<Target>; 2], hold: Option<Hold>, stance: Option<Stance>) -> bool {
    let level = vr::virtual_stock();
    let stock = stance.filter(|_| level > 0).map(|s| (level, s, Instant::now()));
    let take = Take { trigger: vr::controller_state().left_trigger, automatic: vr::two_hand_grab() == 1 };
    let mut state = TWO_HAND.lock().unwrap_or_else(|e| e.into_inner());
    apply_two_hand_with(&mut state, targets, hold, take, stock)
}

#[derive(Debug)]
struct Arm {
    joints: [usize; 3],
    members: Vec<(usize, usize)>,
}
type Rig = [Arm; 2];

// Finger branches identify the two wrists even if the hands cross.
fn discover(parents: &[i16], poses: &[Bone], map: &[i16]) -> Option<Rig> {
    let n = parents.len();
    let mut children = vec![Vec::new(); n];
    for (i, &p) in parents.iter().enumerate() {
        if p >= 0 && p as usize != i {
            if let Some(kids) = children.get_mut(p as usize) {
                kids.push(i);
            }
        }
    }
    let point = |i: usize| {
        let b = *poses.get(usize::try_from(*map.get(i)?).ok()?)?;
        valid(b).then(|| position(b))
    };
    // Some player models have additional branching chains (hair, cloth)
    // or short helper bones in the arm. Require a plausible pair of limbs
    // on opposite shoulders. Never pick the first two branches by index.
    let parent_joint = |mut i: usize| -> Option<usize> {
        let end = point(i)?;
        for _ in 0..=2 {
            i = usize::try_from(*parents.get(i)?).ok()?;
            let len = length(sub(point(i)?, end));
            if len >= 0.06 {
                // A short inline twist joint is not an elbow. Let the
                // geometric search inspect its ancestors before binding.
                return (0.20..0.45).contains(&len).then_some(i);
            }
        }
        None
    };
    // Preserve the unambiguous original layout even when an outfit
    // omits model-space entries for some individual fingers.
    let mut classic = (0..n).filter(|&i| {
        children[i]
            .iter()
            .filter(|&&j| children[j].iter().any(|&k| !children[k].is_empty()))
            .count()
            >= 4
    });
    let direct = |w: usize| -> Option<[usize; 3]> {
        let e = usize::try_from(parents[w]).ok()?;
        let s = usize::try_from(*parents.get(e)?).ok()?;
        (parent_joint(w)? == e && parent_joint(e)? == s).then_some([s, e, w])
    };
    let original = match (classic.next(), classic.next(), classic.next()) {
        (Some(a), Some(b), None) => direct(a).zip(direct(b)),
        _ => None,
    };
    let mut limbs = [None; 2];
    if let Some((a, b)) = original {
        limbs = [Some(a), Some(b)];
    } else {
        // Additional multi-branch roots (hair, cloth, face) can look
        // like palms. Rank by compact articulated digits and limb geometry
        // instead of failing the whole player on the first extra root.
        let mut best = [f32::NEG_INFINITY; 2];
        let mut runner = best;
        let mut branches = 0;
        for palm in 0..n {
            if children[palm].len() < 3 {
                continue;
            }
            let articulated = children[palm]
                .iter()
                .filter(|&&j| !children[j].is_empty())
                .count();
            if articulated < 3 {
                continue;
            }
            branches += 1;
            // A palm helper may sit below the wrist. Allow unmapped helpers
            // and split twist bones, but only move a mapped, valid chain.
            let mut wrist = palm;
            for _ in 0..=2 {
                let w = wrist;
                let Some(parent) = usize::try_from(parents[w])
                    .ok()
                    .filter(|&i| i < n && i != w)
                else {
                    break;
                };
                wrist = parent;
                let Some(hand) = point(w) else { continue };
                if point(palm).is_some_and(|p| length(sub(p, hand)) > 0.135) {
                    break;
                }
                let digits = children[palm]
                    .iter()
                    .filter(|&&j| {
                        !children[j].is_empty()
                            && std::iter::once(&j)
                                .chain(children[j].iter())
                                .filter_map(|&i| point(i))
                                .any(|p| (0.004..0.19).contains(&length(sub(p, hand))))
                    })
                    .count();
                if digits < 3 {
                    continue;
                }
                let mut joints = [0; 7];
                let mut count = 0;
                let mut i = parent;
                for _ in 0..10 {
                    if i >= n || i == w || joints[..count].contains(&i) {
                        break;
                    }
                    if point(i).is_some() {
                        joints[count] = i;
                        count += 1;
                        if count == joints.len() {
                            break;
                        }
                    }
                    let Ok(next) = usize::try_from(parents[i]) else {
                        break;
                    };
                    i = next;
                }
                let mut candidate = None;
                for (k, &e) in joints[..count].iter().enumerate() {
                    let elbow = point(e)?;
                    let fore = length(sub(hand, elbow));
                    if !(0.13..0.45).contains(&fore) {
                        continue;
                    }
                    // An inline helper stays on its segment. Never skip the
                    // actual bend to treat a twist bone as the elbow.
                    if joints[..k]
                        .iter()
                        .any(|&i| point(i).is_some_and(|p| distance(p, hand, elbow) > 0.045))
                    {
                        continue;
                    }
                    for j in k + 1..count {
                        let s = joints[j];
                        let sh = point(s)?;
                        if joints[k + 1..j]
                            .iter()
                            .any(|&i| point(i).is_some_and(|p| distance(p, elbow, sh) > 0.045))
                        {
                            continue;
                        }
                        let upper = length(sub(sh, elbow));
                        if !(0.13..0.46).contains(&upper) || !(0.055..0.42).contains(&sh[0].abs()) {
                            continue;
                        }
                        let score = digits.min(5) as f32 * 2.0
                            - (fore - 0.255).abs() * 12.
                            - (upper - 0.29).abs() * 12.
                            - (sh[0].abs() - 0.18).abs() * 8.
                            - if w == palm { 0. } else { 0.65 };
                        if candidate.is_none_or(|(v, _, _)| score > v) {
                            candidate = Some((score, usize::from(sh[0] > 0.), [s, e, w]));
                        }
                    }
                }
                if let Some((score, side, chain)) = candidate {
                    if score > best[side] {
                        if limbs[side] != Some(chain) {
                            runner[side] = best[side];
                        }
                        best[side] = score;
                        limbs[side] = Some(chain);
                    } else if limbs[side] != Some(chain) {
                        runner[side] = runner[side].max(score);
                    }
                }
            }
        }
        if (0..2).any(|i| best[i] < 2.5 || best[i] - runner[i] < 0.05) {
            static FAILED: AtomicUsize = AtomicUsize::new(0);
            if FAILED.fetch_add(1, Relaxed) % 600 == 0 {
                vr::log_msg(&format!(
                    "vr: IK branch groups={branches} candidates={limbs:?} scores={best:?} alternatives={runner:?}"
                ));
            }
            return None;
        }
    }
    let mut visited = vec![false; n];
    let mut chain = |[s, e, w]: [usize; 3]| -> Option<Arm> {
        let mut pending = vec![(s, 0)];
        let mut members = Vec::new();
        while let Some((i, part)) = pending.pop() {
            if *visited.get(i)? {
                return None;
            }
            visited[i] = true;
            let part = if i == w {
                2
            } else if i == e {
                1
            } else {
                part
            };
            members.push((i, part));
            pending.extend(children[i].iter().map(|&child| (child, part)));
        }
        Some(Arm {
            joints: [s, e, w],
            members,
        })
    };
    Some([chain(limbs[0]?)?, chain(limbs[1]?)?])
}

fn position(b: Bone) -> V {
    [b[4], b[5], b[6]]
}
fn orientation(b: Bone) -> Q {
    [b[0], b[1], b[2], b[3]]
}
fn valid(b: Bone) -> bool {
    b[..7].iter().all(|x| x.is_finite())
        && length(position(b)) < 8.
        && (0.8..1.2).contains(&b[..4].iter().map(|v| v * v).sum::<f32>())
}
fn distance(p: V, a: V, b: V) -> f32 {
    let v = sub(b, a);
    length(sub(
        sub(p, a),
        scale(v, (dot(sub(p, a), v) / dot(v, v).max(1e-6)).clamp(0., 1.)),
    ))
}

fn solve([s, e, w]: [V; 3], goal: V) -> Option<[V; 3]> {
    let a = length(sub(e, s));
    let b = length(sub(w, e));
    if ![a, b].iter().all(|x| (0.05..0.65).contains(x)) {
        return None;
    }
    let dir = unit(sub(goal, s))?;
    let reach = length(sub(goal, s));
    // Small shoulder excursion at full extension, never stretch a limb.
    // Let the shoulder retreat slightly when the animation pushes it
    // into the tracked wrist, keeping a minimum comfortable bend radius.
    let extension = (reach - a - b + 0.001).clamp(0., 0.12);
    let retreat = (0.42 * (a + b) - reach).clamp(0., 0.09);
    let shoulder = add(s, scale(dir, extension - retreat));
    let d = length(sub(goal, shoulder)).clamp((a - b).abs() + 0.001, a + b - 0.001);
    let pole = |v: V| unit(sub(v, scale(dir, dot(v, dir))));
    // A straight or folded animation has an unstable elbow plane.
    // Bias toward the actor's outside and down, independently of that clip.
    let side = if s[0] > 0. { 1. } else { -1. };
    let bend = pole([side * 0.62, -0.24, -1.]).or_else(|| pole([side, 0., 0.]))?;
    let along = (a * a + d * d - b * b) / (2. * d);
    let height = (a * a - along * along).max(0.).sqrt();
    Some([
        shoulder,
        add(shoulder, add(scale(dir, along), scale(bend, height))),
        add(shoulder, scale(dir, d)),
    ])
}

// Bone poses are in model space, so these are absolute segment turns,
// not parent-relative rotations. Keep the exact tracked hand transform.
fn share_roll(turns: &mut [Q; 3], [s, e, w]: [V; 3]) -> Option<()> {
    let lower = unit(sub(w, e))?;
    let upper = unit(sub(e, s))?;
    // Remove the forearm's reach swing, then project the remaining
    // quaternion onto its long axis. Pure wrist flexion has no twist.
    let [x, y, z, real] = qmul(turns[2], conj(turns[1]));
    let axial = dot([x, y, z], lower);
    let norm = axial * axial + real * real;
    // Smoothly limit extreme rolls. This periodic response is identical
    // for q and -q and has no discontinuity at a half turn.
    let sin = 2. * axial * real / norm.max(0.05);
    let cos = (real * real - axial * axial) / norm.max(0.05);
    let roll = sin * (1.20 - 0.40 * cos);
    for (i, axis, weight) in [(0, upper, 0.30), (1, lower, 1.0)] {
        let (sn, cs) = (0.5 * weight * roll).sin_cos();
        let [a, b, c] = scale(axis, sn);
        turns[i] = qnorm(qmul([a, b, c, cs], turns[i]));
    }
    Some(())
}

fn plan(
    rig: &Rig,
    poses: &[Bone],
    map: &[i16],
    targets: [Option<Target>; 2],
    wrists: &mut [Option<Wrist>; 2],
) -> Option<Vec<(usize, Bone)>> {
    plan_with_fists(rig, &[], poses, map, targets, [0.0, 0.0], None, wrists)
}

fn plan_with_fists(
    rig: &Rig,
    parents: &[i16],
    poses: &[Bone],
    map: &[i16],
    targets: [Option<Target>; 2],
    fists: [f32; 2],
    posed: Option<(&body::Map, &body::Posed)>,
    wrists: &mut [Option<Wrist>; 2],
) -> Option<Vec<(usize, Bone)>> {
    let index = |i: usize| {
        usize::try_from(*map.get(i)?)
            .ok()
            .filter(|&v| v < poses.len())
    };
    let mut changes = Vec::new();
    let mut seen = vec![false; poses.len()];
    let mut sides = [false; 2];
    for arm in rig {
        let [s, e, w] = arm.joints;
        let joints = [poses[index(s)?], poses[index(e)?], poses[index(w)?]];
        if !joints.iter().copied().all(valid) {
            return None;
        }
        let old = joints.map(position);
        // LarpCity VR: by name; or against the other shoulder, for with the torso turned both
        // can be on one side of the body's middle.
        let side = posed.and_then(|(m, _)| m.side_of(s)).unwrap_or_else(|| {
            let across = |arm: &Arm| index(arm.joints[0]).map(|i| poses[i][4]);
            let other = rig.iter().find(|a| a.joints[0] != s).and_then(across);
            usize::from(old[0][0] > other.unwrap_or(0.0))
        });
        if sides[side] {
            return None;
        }
        sides[side] = true;
        let Some(goal) = targets[side] else { continue };
        let new = match posed.and_then(|(_, p)| p.joints[side]) {
            Some(joints) => joints,
            None => solve(old, goal.wrist)?,
        };
        let mut turns = [
            qbetween(sub(old[1], old[0]), sub(new[1], new[0]))?,
            qbetween(sub(old[2], old[1]), sub(new[2], new[1]))?,
            qmul(goal.rotation, conj(qnorm(orientation(joints[2])))),
        ];
        share_roll(&mut turns, new)?;
        let mut wrist = Wrist {
            chain: old,
            from: old[2],
            to: new[2],
            goal: goal.wrist,
            rotation: goal.rotation,
            delta: turns[2],
            bones: [0; 64],
            worn: [0; 64],
        };
        let fist_curl = fists[side].clamp(0.0, 1.0);
        // Hand local `up` axis in model space; right-hand rule curls fingers inward toward the
        // palm (`+up` for right hand -> `-right`, `-up` for left hand -> `+right`).
        let up_axis = qrot(goal.rotation, [0.0, 1.0, 0.0]);
        let curl_axis = if fist_curl > 0.01 && !parents.is_empty() {
            let sign = if side == 1 { 1.0f32 } else { -1.0f32 };
            Some(scale(up_axis, sign))
        } else {
            None
        };
        // Identify the thumb branch so only the 4 fingers curl into a fist (thumb stays natural).
        // The thumb's digit root sits highest along the hand's `+up` axis among the digit roots.
        let mut is_thumb = if curl_axis.is_some() { vec![false; parents.len()] } else { Vec::new() };
        if curl_axis.is_some() {
            let mut depth_map = vec![u8::MAX; parents.len()];
            let mut has_child = vec![false; parents.len()];
            if w < depth_map.len() {
                depth_map[w] = 0;
            }
            for &(i, part) in &arm.members {
                if part == 2 && i != w && i < depth_map.len() {
                    if let Ok(pi) = usize::try_from(*parents.get(i).unwrap_or(&-1)) {
                        if pi < depth_map.len() && depth_map[pi] != u8::MAX {
                            depth_map[i] = depth_map[pi].saturating_add(1);
                            has_child[pi] = true;
                        }
                    }
                }
            }
            let d1_digits: Vec<usize> = arm
                .members
                .iter()
                .filter_map(|&(i, part)| (part == 2 && i < depth_map.len() && depth_map[i] == 1 && has_child[i]).then_some(i))
                .collect();
            let root_depth = if d1_digits.len() >= 3 { 1 } else { 2 };
            let thumb_root = arm
                .members
                .iter()
                .filter_map(|&(i, part)| {
                    if part != 2 || i >= depth_map.len() || depth_map[i] != root_depth || !has_child[i] {
                        return None;
                    }
                    let idx = index(i)?;
                    let p = position(poses[idx]);
                    let world_p = add(new[2], qrot(turns[2], sub(p, old[2])));
                    let score = dot(sub(world_p, new[2]), up_axis);
                    Some((i, score))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i);
            if let Some(tr) = thumb_root {
                is_thumb[tr] = true;
                for &(i, part) in &arm.members {
                    if part == 2 && i < is_thumb.len() {
                        if let Ok(pi) = usize::try_from(*parents.get(i).unwrap_or(&-1)) {
                            if pi < is_thumb.len() && is_thumb[pi] {
                                is_thumb[i] = true;
                            }
                        }
                    }
                }
            }
        }
        // Hierarchical finger state indexed by skeleton bone index (only allocated when curling).
        let mut finger_state: Vec<Option<(u8, V, V, Q)>> = if curl_axis.is_some() {
            vec![None; parents.len()]
        } else {
            Vec::new()
        };
        for &(i, mut part) in &arm.members {
            if part == 2 && i < 4096 {
                wrist.bones[i / 64] |= 1u64 << (i % 64);
            }
            let Some(idx) = index(i) else { continue };
            if seen[idx] {
                return None;
            }
            seen[idx] = true;
            let mut bone = poses[idx];
            if !valid(bone) {
                return None;
            }
            if let Some((q, at)) = posed.filter(|_| part < 2).and_then(|(_, p)| p.bones.get(i).copied().flatten()) {
                bone[..4].copy_from_slice(&q);
                bone[4..7].copy_from_slice(&at);
                if !valid(bone) {
                    return None;
                }
                changes.push((idx, bone));
                continue;
            }
            let p = position(bone);
            if part < 2 && i != s && i != e {
                part = usize::from(distance(p, old[1], old[2]) < distance(p, old[0], old[1]));
            }
            let mut rot = qnorm(qmul(turns[part], orientation(bone)));
            let mut pos = add(new[part], qrot(turns[part], sub(p, old[part])));
            if let Some(axis) = curl_axis {
                if part == 2 && i < finger_state.len() {
                    if i == w {
                        finger_state[i] = Some((0, pos, pos, [0.0, 0.0, 0.0, 1.0]));
                    } else if !is_thumb[i] {
                        let parent_idx = usize::try_from(*parents.get(i).unwrap_or(&-1)).ok();
                        if let Some((p_depth, p_base, p_curled, p_curl)) =
                            parent_idx.and_then(|pi| finger_state.get(pi).copied().flatten())
                        {
                            let depth = p_depth.saturating_add(1);
                            let base_pos = pos;
                            pos = add(p_curled, qrot(p_curl, sub(base_pos, p_base)));
                            let dist_w = length(sub(base_pos, new[2]));
                            let joint_rad = match depth {
                                1 => if dist_w > 0.065 { fist_curl * 1.10 } else { 0.0 },
                                2 => fist_curl * 1.15,
                                3 => fist_curl * 1.25,
                                _ => fist_curl * 0.90,
                            };
                            let cum_curl = if joint_rad > 0.0 {
                                let (sn, cs) = (0.5 * joint_rad).sin_cos();
                                let [ax, ay, az] = scale(axis, sn);
                                qnorm(qmul([ax, ay, az, cs], p_curl))
                            } else {
                                p_curl
                            };
                            rot = qnorm(qmul(cum_curl, rot));
                            finger_state[i] = Some((depth, base_pos, pos, cum_curl));
                        }
                    }
                }
            }
            bone[..4].copy_from_slice(&rot);
            bone[4..7].copy_from_slice(&pos);
            if !valid(bone) {
                return None;
            }
            changes.push((idx, bone));
        }
        wrists[side] = Some(wrist);
    }
    // Carry loose wrist-worn accessories (watches, straps, bracelets) that hang from
    // non-arm bones near either posed wrist (within 10 cm) along with that wrist.
    if !parents.is_empty() && wrists.iter().any(Option::is_some) {
        let mut arm_ancestor = vec![false; parents.len()];
        for arm in rig {
            let mut cur = arm.joints[0];
            for _ in 0..64 {
                if cur >= arm_ancestor.len() || arm_ancestor[cur] {
                    break;
                }
                arm_ancestor[cur] = true;
                let p = parents[cur];
                if p < 0 || p as usize == cur {
                    break;
                }
                cur = p as usize;
            }
        }
        let mut worn_side: Vec<Option<usize>> = vec![None; parents.len()];
        // Two passes handle child bones whose index precedes or follows their parent.
        for _ in 0..2 {
            for i in 0..parents.len() {
                if arm_ancestor[i] || worn_side[i].is_some() || posed.is_some_and(|(m, _)| m.is_torso(i)) {
                    continue;
                }
                let Some(idx) = index(i) else { continue };
                if seen[idx] {
                    continue;
                }
                let bone = poses[idx];
                if !valid(bone) {
                    continue;
                }
                let inherited = usize::try_from(parents[i])
                    .ok()
                    .and_then(|pi| worn_side.get(pi).copied().flatten());
                let chosen = inherited.or_else(|| {
                    let p = position(bone);
                    let mut best: Option<(usize, f32)> = None;
                    for (side, w) in wrists.iter().enumerate() {
                        if let Some(w) = w {
                            let d = length(sub(p, w.from));
                            if d <= 0.10 && best.is_none_or(|(_, bd)| d < bd) {
                                best = Some((side, d));
                            }
                        }
                    }
                    best.map(|(s, _)| s)
                });
                if let Some(side) = chosen {
                    worn_side[i] = Some(side);
                }
            }
        }
        for (i, side) in worn_side.into_iter().enumerate() {
            let Some(side) = side else { continue };
            let Some(w) = wrists[side].as_mut() else { continue };
            let Some(idx) = index(i) else { continue };
            if seen[idx] {
                continue;
            }
            let mut bone = poses[idx];
            if !valid(bone) {
                continue;
            }
            let p = position(bone);
            let rot = qnorm(qmul(w.delta, orientation(bone)));
            let pos = add(w.to, qrot(w.delta, sub(p, w.from)));
            bone[..4].copy_from_slice(&rot);
            bone[4..7].copy_from_slice(&pos);
            if valid(bone) {
                seen[idx] = true;
                if i < 4096 {
                    w.bones[i / 64] |= 1u64 << (i % 64);
                    w.worn[i / 64] |= 1u64 << (i % 64);
                }
                changes.push((idx, bone));
            }
        }
    }
    // LarpCity VR: the rest of the body.
    for (i, place) in posed.iter().flat_map(|(_, p)| p.bones.iter().enumerate()) {
        let Some((q, at)) = *place else { continue };
        let Some(idx) = index(i).filter(|&idx| !seen[idx]) else { continue };
        let mut bone = poses[idx];
        bone[..4].copy_from_slice(&q);
        bone[4..7].copy_from_slice(&at);
        if valid(bone) {
            seen[idx] = true;
            changes.push((idx, bone));
        }
    }
    (!changes.is_empty()).then_some(changes)
}

fn region(at: usize, len: usize, write: bool) -> bool {
    use windows_sys::Win32::System::Memory::*;
    if at < 65536 || len == 0 {
        return false;
    }
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { VirtualQuery(at as _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0
        || info.State != MEM_COMMIT
        || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
    {
        return false;
    }
    if write
        && info.Protect
            & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)
            == 0
    {
        return false;
    }
    at.checked_add(len)
        .is_some_and(|end| end <= (info.BaseAddress as usize).saturating_add(info.RegionSize))
}

struct Cache {
    data: usize,
    parents: Vec<i16>,
    rig: Rig,
    fingers: [Option<gunplay::FingerRig>; 2],
    body: Option<body::Map>,
}
/// The body posed last, for what the title attaches to it.
struct Worn {
    player: usize,
    when: Instant,
    moved: Vec<Option<(V, V, Q)>>,
}
static WORN: Mutex<Option<Worn>> = Mutex::new(None);
static BODY: Mutex<Option<body::State>> = Mutex::new(None);
static RIG: Mutex<Option<Cache>> = Mutex::new(None);
static BUSY: [Mutex<()>; 32] = [const { Mutex::new(()) }; 32];
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Owns the rollback until the original skinning function returns.
#[must_use]
pub struct Restore {
    entries: Vec<(*mut Bone, Bone)>,
    _guard: std::sync::MutexGuard<'static, ()>,
}
impl Drop for Restore {
    fn drop(&mut self) {
        for &(addr, value) in &self.entries {
            // SAFETY: same title call, same leased buffer, no retained pointer.
            unsafe {
                addr.write_unaligned(value);
            }
        }
    }
}

// SAFETY: supplied by a live palette call. No references to game data escape
// that call. Model transforms follow the local run, with a signed index map.
unsafe fn apply(s: usize, frame: Frame, bind: bool) -> Option<Restore> {
    let buffer = read::<usize>(s)?;
    let data = read::<usize>(s.checked_add(0x18)?)?;
    let bones = read::<i32>(s.checked_add(0x1d0)?)?;
    let model = read::<i32>(s.checked_add(0x1d8)?)?;
    if !(32..4096).contains(&bones) || !(bones..4096).contains(&model) || buffer % 4 != 0 {
        return None;
    }
    let guard = BUSY[(buffer >> 6) % BUSY.len()].try_lock().ok()?;
    let (n, m) = (bones as usize, model as usize);
    let parents = read::<usize>(data.checked_add(0x40)?)?;
    let first = buffer.checked_add(0x30 + m * 48)?;
    let table = first.checked_add(m * 48)?;
    if parents % 2 != 0
        || !region(parents, 2 * n, false)
        || !region(first, 48 * m, true)
        || !region(table, 2 * n, false)
    {
        return None;
    }
    // SAFETY: title owns these arrays throughout the callback. Counts, alignment
    // and committed ranges are validated. End all immutable borrows before writes.
    let mut wrists = [None, None];
    let mut posed = None;
    let changes = {
        let p = unsafe { std::slice::from_raw_parts(parents as *const i16, n) };
        let poses = unsafe { std::slice::from_raw_parts(first as *const Bone, m) };
        let indices = unsafe { std::slice::from_raw_parts(table as *const i16, n) };
        let mut cache = RIG.lock().unwrap_or_else(|e| e.into_inner());
        if cache
            .as_ref()
            .is_none_or(|c| c.data != data || c.parents != p)
        {
            let Some(rig) = discover(p, poses, indices) else {
                static REJECTED: AtomicUsize = AtomicUsize::new(0);
                if REJECTED.swap(data, Relaxed) != data {
                    vr::log_msg(&format!(
                        "vr: IK cannot identify two distinct arms bones={n} model={m}"
                    ));
                }
                return None;
            };
            vr::log_msg(&format!(
                "vr: IK player rig bones={n} model={m} arms={:?}",
                rig.each_ref().map(|a| a.joints)
            ));
            let skeleton = gunplay::read_skeleton(data, p);
            let body = skeleton.as_ref().ok_or("no skeleton".to_string()).and_then(|(names, rest)| body::map(names, p, rest));
            vr::log_msg(&format!("vr: body rig found={} {}", body.is_ok(), body.as_ref().err().map_or("", String::as_str)));
            let body = body.ok();
            *cache = Some(Cache {
                body,
                data,
                parents: p.to_vec(),
                rig,
                fingers: gunplay::read_finger_rigs(skeleton, p),
            });
        }
        let cache = cache.as_ref()?;
        let map = cache.body.as_ref().filter(|_| vr::body_ik() != 0);
        let live = |i: usize| {
            let b = *poses.get(usize::try_from(*indices.get(i)?).ok()?)?;
            valid(b).then(|| (qnorm(orientation(b)), position(b)))
        };
        let posture = (vr::body_ik() == 2).then_some(&frame.posture);
        posed = map.and_then(|map| {
            let mut state = BODY.lock().unwrap_or_else(|e| e.into_inner());
            body::pose(map, live, frame.targets, posture, frame.when, state.get_or_insert_default())
        });
        if map.is_some() {
            static POSED: AtomicUsize = AtomicUsize::new(0);
            static FAILED: AtomicUsize = AtomicUsize::new(0);
            let count = if posed.is_some() { &POSED } else { &FAILED };
            let n = count.fetch_add(1, Relaxed);
            if n < 5 || n % 900 == 0 {
                vr::log_msg(&format!(
                    "vr: body posed={} ({n}) {:.2?} wrists={:.2?} joints={:.2?}",
                    posed.is_some(), frame.posture, frame.targets.map(|t| t.map(|t| t.wrist)), posed.as_ref().map(|p| p.joints),
                ));
            }
        }
        let mut changes = plan_with_fists(
            &cache.rig,
            p,
            poses,
            indices,
            frame.targets,
            vr::unarmed_fist_levels(),
            map.zip(posed.as_ref()),
            &mut wrists,
        )
        .or_else(|| {
            static UNPOSED: AtomicUsize = AtomicUsize::new(0);
            let n = UNPOSED.fetch_add(1, Relaxed);
            if n < 10 || n % 300 == 0 {
                let shoulders = cache.rig.each_ref().map(|a| live(a.joints[0]).map(|b| b.1));
                vr::log_msg(&format!("vr: arms left to the title ({n}) body={} shoulders={shoulders:.2?}", posed.is_some()));
            }
            None
        })?;
        // The rig's arms come in the order found; the fingers are left, right.
        let mut hands = [usize::MAX; 2];
        for arm in &cache.rig {
            let shoulder = usize::try_from(indices[arm.joints[0]]).ok().and_then(|i| poses.get(i));
            let side = cache.body.as_ref().and_then(|m| m.side_of(arm.joints[0]));
            hands[side.unwrap_or(usize::from(shoulder.is_some_and(|b| b[4] > 0.0)))] = arm.joints[2];
        }
        let index = |i: usize| indices.get(i).and_then(|&v| usize::try_from(v).ok());
        gunplay::pose_fingers(&cache.fingers, hands, index, &mut changes);
        changes
    };
    let mut saved = Restore {
        entries: Vec::with_capacity(changes.len()),
        _guard: guard,
    };
    for (idx, next) in changes {
        let ptr = (first + idx * 48) as *mut Bone;
        // SAFETY: unique validated model-space indices, complete plan already staged.
        unsafe {
            saved.entries.push((ptr, ptr.read_unaligned()));
            ptr.write_unaligned(next);
        }
    }
    // Publish only from the same player rig used by the main render palette.
    let actor = ACTOR.lock().unwrap_or_else(|e| e.into_inner());
    if !actor
        .as_ref()
        .is_some_and(|a| a.player == frame.player && a.instance == frame.instance)
    {
        return Some(saved);
    }
    if bind {
        SKELETON.store(s, Release);
        DATA.store(data, Release);
    }
    if s == SKELETON.load(Acquire) {
        *WORN.lock().unwrap_or_else(|e| e.into_inner()) =
            posed.map(|p| Worn { player: frame.player, when: frame.when, moved: p.moved });
        *WRISTS.lock().unwrap_or_else(|e| e.into_inner()) = wrists.map(|w| {
            w.map(|motion| Motion {
                motion,
                player: frame.player,
                body: frame.body,

                when: frame.when,
            })
        });
    }
    Some(saved)
}

fn primary(instance: usize, out: usize) -> bool {
    instance != 0 && matches!(out.checked_sub(instance), Some(0x268 | 0x2a8))
}

/// # Safety
/// Called only for a live title palette build. The returned guard must remain
/// on this thread until that build completes, then be dropped immediately.
pub unsafe fn before(s: usize, out: usize) -> Option<Restore> {
    if !vr::larp_arms() || s < 65536 {
        return None;
    }
    gunplay::show(s, 4);
    let instance = INSTANCE.load(Acquire);
    if instance == 0 {
        return None;
    }
    let mut main = primary(instance, out);
    let player = PLAYER.load(Acquire);
    let known = s == SKELETON.load(Acquire);
    // A different player model can submit its first palette in another slot.
    // Only bootstrap it from the exact local actor matrix, never from a
    // shared skeleton definition or a nearby NPC's world position.
    if !main && !known {
        if player == 0
            || unsafe { ((s + 8) as *const usize).read_unaligned() } != player.checked_add(0x40)?
        {
            return None;
        }
        let data = DATA.load(Acquire);
        main = data == 0;
        if !main && unsafe { ((s + 0x18) as *const usize).read_unaligned() } != data {
            return None;
        }
    }
    if !crate::firstperson::on()
        || vr::in_vehicle()
        || !vr::head_tracking_live()
        || crate::vehicle::is_cinematic_camera_active()
        || crate::mouselook::look_locked()
    {
        return None;
    }
    let frame = (*ACTOR.lock().unwrap_or_else(|e| e.into_inner()))?;
    if frame.instance != instance
        || frame.player != player
        || frame.when.elapsed() >= Duration::from_millis(100)
    {
        return None;
    }
    let base = BASE.load(Acquire);
    if base == 0
        || read::<usize>(base.checked_add(PLAYER_SLOT)?)? != player
        || read::<usize>(player.checked_add(0x28)?)? != instance
    {
        return None;
    }
    let data = read::<usize>(s.checked_add(0x18)?)?;
    if !main && DATA.load(Acquire) != data {
        return None;
    }
    let guard = unsafe { apply(s, frame, main && (!known || DATA.load(Acquire) != data)) }?;
    let count = COUNT.fetch_add(1, Relaxed);
    if count % 600 == 0 {
        vr::log_msg(&format!("vr: arm posed {} ms after its camera", frame.when.elapsed().as_millis()));
        vr::log_msg(&format!(
            "vr: skeletal IK active palettes={} left={} right={} changed_bones={}",
            count + 1,
            frame.targets[0].is_some(),
            frame.targets[1].is_some(),
            guard.entries.len()
        ));
    }
    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn close(a: V, b: V) {
        assert!(length(sub(a, b)) < 0.0001, "{a:?} != {b:?}");
    }
    fn identity() -> Matrix {
        [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 0.],
        ]
    }
    #[test]
    fn right_hand_takes_a_long_weapon_only_when_free() {
        let now = Instant::now();
        let ago = |ms| now - Duration::from_millis(ms);
        assert!(right_hand_free(None, 7, now));
        assert!(right_hand_free(Some((7, now)), 7, now));
        assert!(!right_hand_free(Some((9, ago(100))), 7, now));
        assert!(right_hand_free(Some((9, ago(400))), 7, now));
        let mut record = [0usize; 64];
        record[2] = 0x7_0000;
        let at = record.as_ptr() as usize;
        assert!(attached_to(at, 0x7_0000));
        assert!(!attached_to(at, 0x8_0000));
        assert!(!attached_to(at, 0));
    }

    #[test]
    fn camera_and_player_sectors_and_rotation() {
        let mut cam = identity();
        cam[3] = [-15.9, 2., 1.6, f32::from_bits(1)];
        let mut player = identity();
        player[3] = [16., 2., 0., 0.];
        let grip = GripSample {
            offset: [0.2, -0.3, -0.4],
            forward: [0., 0., -1.],
            up: [0., 1., 0.],
        };
        let t = convert(cam, player, grip).unwrap();
        close(t.wrist, [0.3, 0.33, 1.3]);
        close(qrot(t.rotation, [1., 0., 0.]), [0., 1., 0.]);
        close(qrot(t.rotation, [0., 1., 0.]), [0., 0., 1.]);
        cam[0] = [0., 1., 0., 0.];
        cam[1] = [-1., 0., 0., 0.];
        close(convert(cam, player, grip).unwrap().wrist, [-0.23, 0.2, 1.3]);
        cam[3][0] = 100.;
        assert!(convert(cam, player, grip).is_none());
        // Automatic third-person pullback (e.g. takedown camera 1.5 m behind player) must
        // disable arm IK even though total 3D distance (~2.19 m) is still under 2.75 m.
        cam[3] = [-16.0, 0.5, 1.6, f32::from_bits(1)];
        assert!(convert(cam, player, grip).is_none());
    }

    #[test]
    fn roll_reaches_both_segments_without_changing_reach_or_hand() {
        let id = [0., 0., 0., 1.];
        for side in [-1.0f32, 1.] {
            let arm = [[0.; 3], [side, 0., 0.], [side, 1., 0.]];
            for sign in [-1.0f32, 1.] {
                let k = sign * std::f32::consts::FRAC_1_SQRT_2;
                let hand = [0., side * k, 0., k];
                let mut turns = [id, id, hand];
                share_roll(&mut turns, arm).unwrap();
                assert_eq!(turns[2], hand);
                close(qrot(turns[0], arm[1]), arm[1]);
                close(qrot(turns[1], [0., 1., 0.]), [0., 1., 0.]);
                let normal = [0., 0., 1.];
                assert!(qrot(turns[0], normal)[1] < -0.3);
                assert!(qrot(turns[1], normal)[0] * side > 0.9);
            }
            let mut flex = [id, id, [0.6, 0., 0., 0.8]];
            share_roll(&mut flex, arm).unwrap();
            assert_eq!(flex[..2], [id, id]);
        }
    }

    #[test]
    fn elbow_plane_survives_pose_switch() {
        for side in [-1., 1.] {
            let s = [0.19 * side, 0., 1.4];
            let w = [s[0], 0.4, 1.4];
            let goal = [s[0], 0.18, 1.4];
            let pose = |x| solve([s, [s[0] + x, 0.2, 1.4], w], goal).unwrap();
            let a = pose(-0.2);
            let b = pose(0.2);
            close(a[1], b[1]);
            close(a[2], goal);
            assert!(a[1][2] < s[2] && (a[1][0] - s[0]) * side > 0.);
            assert!(a[0][1] < 0.);
        }
    }

    #[test]
    fn proxy_requires_consecutive_distinct_poses() {
        let mut slot = None;
        let key = (1, 2, 3, 4);
        let start = Instant::now();
        let t = |n| start + Duration::from_millis(n);
        for _ in 0..10 {
            assert!(!confirmed(&mut slot, key, start));
        }
        assert!(!confirmed(&mut slot, key, t(20)));
        assert!(confirmed(&mut slot, key, t(40)));
        assert!(!confirmed(&mut slot, key, t(240)));
        assert!(!confirmed(&mut slot, key, t(260)));
        assert!(!confirmed(&mut slot, (1, 2, 5, 4), t(280)));
    }

    #[test]
    fn a_weapon_settles_after_its_draw_once_per_hold() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut slot = None;
        let still = calib_turn(5.0, 0.0, 0.0);
        let mut fired = Vec::new();
        for ms in (0..4000).step_by(28) {
            // Turning until 1.2 s, except a pause at 300-700 ms; then still with a slight sway.
            let q = match ms {
                0..300 | 700..1200 => calib_turn(ms as f32 * 0.1, 0.0, 0.0),
                300..700 => calib_turn(30.0, 0.0, 0.0),
                _ => qmul(still, calib_turn(0.0, (ms as f32 * 0.01).sin() * 0.5, 0.0)),
            };
            if Settle::step(&mut slot, 7, q, at(ms)) {
                fired.push(ms);
            }
        }
        assert_eq!(fired.len(), 1);
        assert!((1900..2000).contains(&fired[0]));
        // Taken in hand again: learned again.
        assert!(!Settle::step(&mut slot, 7, still, at(5000)));
        assert!((5028..7000).step_by(28).any(|ms| Settle::step(&mut slot, 7, still, at(ms))));
    }

    #[test]
    fn a_grip_restores_the_weapon_in_any_hand_pose() {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let grip = calib_turn(20.0, -35.0, 80.0);
        for hand in [calib_turn(0.0, 0.0, 0.0), calib_turn(50.0, 120.0, -30.0)] {
            let mut rows = identity();
            for i in 0..3 {
                rows[i][..3].copy_from_slice(&qrot(hand, qrot(grip, axes[i])));
            }
            let got = grip_of(&rows, axes, hand).unwrap();
            assert!(got.iter().zip(grip).map(|(a, b)| a * b).sum::<f32>().abs() > 0.99999);
        }
    }

    #[test]
    fn the_stock_damps_tremor() {
        let t0 = Instant::now();
        let stance = Stance { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
        // Largest error against the steady direction, in degrees, with a 9 Hz 0.4 degree tremor.
        let run = |level: u32| {
            let mut stock = Stock::default();
            let mut worst = 0.0f32;
            for i in 0..150 {
                let s = i as f32 * 0.02;
                let a = (0.4 * (s * 9.0 * std::f32::consts::TAU).sin()).to_radians();
                let out = stock.steady(level, [a.sin(), a.cos(), 0.0], Some(&stance), t0 + Duration::from_millis(i * 20));
                if i > 75 {
                    worst = worst.max(out[0].atan2(out[1]).to_degrees().abs());
                }
            }
            worst
        };
        assert!(run(0) > 0.36);
        let (low, medium, high) = (run(1), run(2), run(3));
        println!("tremor 0.40 -> low {low:.2} medium {medium:.2} high {high:.2}");
        assert!(high < medium && medium < low && low < 0.32 && high < 0.2);
        // A deliberate 90 degrees/s turn stays close behind the hands.
        let mut stock = Stock::default();
        let mut lag = 0.0f32;
        for i in 0..100u64 {
            let a = (i as f32 * 0.02 * 90.0 - 45.0).clamp(-45.0, 45.0).to_radians();
            let out = stock.steady(3, [a.sin(), a.cos(), 0.0], Some(&stance), t0 + Duration::from_millis(i * 20));
            lag = lag.max((a - out[0].atan2(out[1])).to_degrees().abs());
        }
        println!("turn lag {lag:.2}");
        assert!(lag < 6.0);
    }

    #[test]
    fn the_left_hand_takes_the_support_point_and_steers_the_barrel() {
        // The right wrist looks along +Y; the barrel is 20 degrees left of it, as in the title.
        let right = Target {
            wrist: [0.15, 0.30, 1.25],
            rotation: qfrom_columns([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        };
        let turn = qmul(calib_turn(-18.0, 4.0, -6.0), USUAL_GRIP);
        let grip = [0.10, 0.045, -0.03];
        let hold = |ahead: f32| Hold { turn, origin: grip, grip, support: add(grip, qrot(turn, [ahead, 0.0, 0.02])), adjust: [0; 6] };
        let take = |trigger| Take { trigger, automatic: false };
        let world_of = |t: Target, v: V| add(t.wrist, qrot(t.rotation, v));
        let left_at = |palm: V| {
            let rotation = qnorm([0.2, 0.5, -0.3, 0.7]);
            Target { wrist: sub(palm, qrot(rotation, LEFT_PALM)), rotation }
        };
        let run = |state: &mut TwoHandState, h: Hold, palm: V, trigger: f32, n: usize| {
            let mut t = [None, None];
            for _ in 0..n {
                t = [Some(left_at(palm)), Some(right)];
                apply_two_hand_with(state, &mut t, Some(h), take(trigger), None);
            }
            t.map(Option::unwrap)
        };
        let h = hold(0.30);
        let support = world_of(right, h.support);
        let near = add(support, [0.05, 0.06, -0.04]);
        let mut state = TwoHandState::default();
        // Near without the trigger, or with it but far away: nothing is taken.
        run(&mut state, h, near, 0.0, 4);
        assert!(!state.held && state.blend == 0.0);
        run(&mut state, h, add(support, [-0.40, -0.20, -0.30]), 1.0, 4);
        assert!(!state.held);
        // Taken: the barrel's line through the support point passes through the real palm.
        let t = run(&mut state, h, near, 1.0, 8);
        assert!(state.held);
        let s = world_of(t[1], h.support);
        let f = qrot(t[1].rotation, qrot(turn, [1.0, 0.0, 0.0]));
        let d = sub(near, s);
        assert!(length(sub(d, scale(f, dot(d, f)))) < 1e-3, "{d:?} {f:?}");
        // The visible palm is on the support point, facing up, its thumb side to the left.
        close(world_of(t[0], LEFT_PALM), add(s, scale(qrot(t[1].rotation, qrot(turn, [0.0, 0.0, 1.0])), SUPPORT_RAISE)));
        assert!(qrot(t[0].rotation, [0.0, 0.0, 1.0])[2] > 0.5 && qrot(t[0].rotation, [0.0, 1.0, 0.0])[0] < 0.0);
        // Held while the hand moves off with the trigger down, released with it.
        run(&mut state, h, add(near, [0.25, 0.0, 0.10]), 1.0, 1);
        assert!(state.held);
        let t = run(&mut state, h, near, 0.0, 8);
        assert!(!state.held);
        close(t[1].wrist, right.wrist);
        assert!(dot(qrot(t[1].rotation, [1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]) > 0.9999);
        close(t[0].wrist, left_at(near).wrist);
        // A pistol keeps the right hand's aim; the left palm goes to the grip.
        let h = hold(-0.01);
        let t = run(&mut TwoHandState::default(), h, add(world_of(right, h.grip), [-0.05, 0.02, -0.03]), 1.0, 8);
        assert!(dot(qrot(t[1].rotation, [1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]) > 0.9999);
        assert!(length(sub(world_of(t[0], LEFT_PALM), world_of(right, h.grip))) < 0.05);
    }

    #[test]
    fn grip_points_come_from_the_part_they_are_on() {
        // From the title's submachine gun (model f3c93d44).
        let turned = |x: f32, y: f32| [1., 0., 0., 0., 0., 0., -1., 0., 0., 1., 0., 0., x, y, 0., 0.];
        close(rest_place(&turned(-0.096, -0.010)), [0.096, 0.0, 0.010]);
        let p = |part, first, name: &str, at| Point { part, first, name: name.into(), at };
        let points = [
            p(0, true, "wpn_root", [0.0; 3]),
            p(0, false, "wap_receiver", [0.05, 0.0, 0.01]),
            p(1, true, "aap_receiver", [0.0; 3]),
            p(1, false, "wpn_anim_gripprimary", rest_place(&turned(0.018, 0.020))),
            p(1, false, "wpn_anim_gripsecondary", rest_place(&turned(-0.096, -0.010))),
        ];
        let (grip, support) = grip_points(&points).unwrap();
        close(grip, [0.032, 0.0, -0.010]);
        close(support, [0.146, 0.0, 0.020]);
    }

    #[test]
    fn lengths_preserved_across_near_far_and_crossed_targets() {
        let old = [[0.2, 0., 1.3], [0.35, 0., 1.04], [0.25, 0.3, 1.12]];
        for i in -100..100 {
            let target = [i as f32 * 0.006, 0.3, 1.25];
            let new = solve(old, target).unwrap();
            for j in 0..2 {
                assert!(
                    (length(sub(old[j], old[j + 1])) - length(sub(new[j], new[j + 1]))).abs()
                        < 0.0001
                );
            }
            assert!(length(sub(new[0], old[0])) <= 0.12001);
            if length(sub(target, old[0])) < 0.7 {
                close(target, new[2]);
            }
        }
        assert!(solve(old, [f32::NAN; 3]).is_none());
        assert!(solve([[0.; 3]; 3], [1.; 3]).is_none());
    }

    const N: usize = 220;
    fn fixture() -> (Vec<i16>, Vec<Bone>) {
        let mut parent = vec![-1i16; N];
        let mut pose = vec![[0.; 12]; N];
        for b in &mut pose {
            b[3] = 1.;
            b[8..11].fill(1.);
        }
        for (s, sign) in [(1usize, -1.), (31, 1.)] {
            parent[s] = 0;
            parent[s + 1] = s as i16;
            parent[s + 2] = s as i16 + 1;
            pose[s][4..7].copy_from_slice(&[0.20 * sign, 0., 1.3]);
            pose[s + 1][4..7].copy_from_slice(&[0.30 * sign, 0., 1.0]);
            pose[s + 2][4..7].copy_from_slice(&[0.25 * sign, 0.3, 1.15]);
            for finger in 0..5 {
                for j in 0..3 {
                    let i = s + 3 + finger * 3 + j;
                    parent[i] = if j == 0 { s as i16 + 2 } else { (i - 1) as i16 };
                    pose[i][4..7].copy_from_slice(&[
                        0.25 * sign + 0.02 * (j + 1) as f32,
                        0.30,
                        1.15,
                    ]);
                }
            }
        }
        (parent, pose)
    }
    fn target(sign: f32) -> Target {
        Target {
            wrist: [0.1 * sign, 0.37, 1.25],
            rotation: qfrom_columns([0., 1., 0.], [0., 0., 1.], [1., 0., 0.]),
        }
    }
    #[test]
    fn refreshed_attachment_matches_new_palette_across_reach_limits() {
        let (parents, poses) = fixture();
        let map: Vec<i16> = (0..poses.len() as i16).collect();
        let rig = discover(&parents, &poses, &map).unwrap();
        let pose = |goal| {
            let mut wrists = [None, None];
            plan(&rig, &poses, &map, [None, Some(goal)], &mut wrists).unwrap();
            wrists[1].take().unwrap()
        };
        let original = pose(target(1.));
        for i in 1..=60 {
            let angle = i as f32 * 0.017;
            let next = Target {
                wrist: [0.22, angle, 1.25],
                rotation: [0., 0., angle.sin(), angle.cos()],
            };
            let updated = original.refreshed(next).unwrap();
            let actual = pose(next);
            close(updated.to, actual.to);
            close(
                qrot(updated.delta, [1., 0., 0.]),
                qrot(actual.delta, [1., 0., 0.]),
            );
        }
    }

    #[test]
    fn binding_follows_actor_while_animation_lags() {
        let mut slot = None;
        let key = (1, 2, 3, 4, 5);
        let start = Instant::now();
        let mut w = Wrist {
            goal: [0.; 3],
            chain: [[0.; 3]; 3],
            from: [0.2, 0.4, 1.2],
            to: [0.1, 0.5, 1.3],
            delta: [0., 0., 0., 1.],
            rotation: [0., 0., 0., 1.],
            bones: [0; 64],
            worn: [0; 64],
        };
        let mut prop = identity();
        prop[3] = [0.24, 0.4, 1.2, 0.];
        let first = Binding::place(&mut slot, key, start, &w, identity(), prop).unwrap();
        close(xyz(first[3]), [0.14, 0.5, 1.3]);
        // The source transform remains stationary as the player strafes.
        for n in 1..=60 {
            let mut actor = identity();
            actor[3][0] = n as f32 * 0.05;
            let now = start + Duration::from_millis(n * 16);
            let placed = Binding::place(&mut slot, key, now, &w, actor, prop).unwrap();
            close(xyz(placed[3]), [actor[3][0] + 0.14, 0.5, 1.3]);
        }
        let mut actor = identity();
        actor[0] = [0., 1., 0., 0.];
        actor[1] = [-1., 0., 0., 0.];
        actor[3][0] = 3.;
        w.rotation = qfrom_columns([0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]);
        let now = start + Duration::from_millis(980);
        let turned = Binding::place(&mut slot, key, now, &w, actor, prop).unwrap();
        close(xyz(turned[3]), [2.46, 0.1, 1.3]);
        close(xyz(turned[0]), [-1., 0., 0.]);
        assert!(!slot.as_ref().unwrap().fresh((1, 2, 9, 4, 5), now));
        assert!(
            !slot
                .as_ref()
                .unwrap()
                .fresh(key, now + Duration::from_millis(2100))
        );
    }

    #[test]
    fn attachment_preserves_sector_and_offsets_on_a_rotated_actor() {
        let w = Wrist {
            goal: [0.; 3],
            chain: [[0.; 3]; 3],
            from: [0., 0., 1.],
            to: [0.1, 0., 1.2],
            rotation: [0., 0., 0., 1.],
            delta: qfrom_columns([0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]),
            bones: [0; 64],
            worn: [0; 64],
        };
        let mut body = identity();
        body[0] = [0., 1., 0., 0.];
        body[1] = [-1., 0., 0., 0.];
        body[3] = [0., 0., 0., f32::from_bits(1)];
        let mut prop = identity();
        prop[3] = [32., 0.2, 1., 0.];
        let result = w.transform(body, prop).unwrap();
        close(world(result[3]), [31.8, 0.1, 1.2]);
        assert_eq!(result[3][3].to_bits(), 0);
        close(xyz(result[0]), [0., 1., 0.]);
        prop[3][0] = 0.;
        assert!(w.transform(body, prop).is_none());
    }

    #[test]
    fn alternate_body_with_extra_branches_and_short_helpers() {
        let (mut parents, mut poses) = fixture();
        // A compact body with extra non-hand branches and intervening
        // helper joints. Bone numbers here belong only to the fixture.
        for i in 0..4 {
            let start = 70 + i * 3;
            parents[start] = 60;
            parents[start + 1] = start as i16;
            parents[start + 2] = start as i16 + 1;
        }
        for (w, helper) in [(3, 50), (33, 51)] {
            parents[helper] = parents[w];
            parents[w] = helper as i16;
            poses[helper] = poses[w];
        }
        for b in &mut poses {
            for n in &mut b[4..7] {
                *n *= 0.87;
            }
        }
        let map: Vec<i16> = (0..96).collect();
        let rig = discover(&parents[..96], &poses[..96], &map).unwrap();
        assert_eq!(rig.each_ref().map(|a| a.joints), [[1, 2, 3], [31, 32, 33]]);
        let mut wrists = [None, None];
        let changes = plan(
            &rig,
            &poses,
            &map,
            [Some(target(-1.)), Some(target(1.))],
            &mut wrists,
        )
        .unwrap();
        assert!(changes.iter().all(|(i, _)| *i < 60));
        for (i, sign) in [(3, -1.), (33, 1.)] {
            close(
                position(changes.iter().find(|x| x.0 == i).unwrap().1),
                target(sign).wrist,
            );
        }
        assert!(wrists.iter().all(Option::is_some));
    }

    #[test]
    fn alternate_rig_with_extra_digit_roots_and_split_forearms() {
        let (mut parents, mut pose) = fixture();
        parents.resize(596, -1);
        pose.resize(812, pose[0]);
        let mut map: Vec<i16> = (0..596).collect();
        // Split each forearm and hide the first joint of each digit from
        // the render map. A third branching root must not suppress tracking.
        for (w, h) in [(3, 50), (33, 51)] {
            parents[h] = parents[w];
            parents[w] = h as i16;
            let mid = scale(add(position(pose[w - 1]), position(pose[w])), 0.5);
            pose[h][4..7].copy_from_slice(&mid);
            for j in 0..5 {
                map[w + 1 + j * 3] = -1;
            }
        }
        for i in 0..4 {
            let j = 80 + i * 3;
            parents[j] = 75;
            parents[j + 1] = j as i16;
            parents[j + 2] = j as i16 + 1;
        }
        let rig = discover(&parents, &pose, &map).unwrap();
        assert_eq!(rig.each_ref().map(|a| a.joints), [[1, 2, 3], [31, 32, 33]]);
        for x in [0.05, 0.16] {
            let mut wrists = [None, None];
            let mut goal = target(1.);
            goal.wrist[0] = x;
            let changes = plan(
                &rig,
                &pose,
                &map,
                [Some(target(-1.)), Some(goal)],
                &mut wrists,
            )
            .unwrap();
            close(
                position(changes.iter().find(|p| p.0 == 33).unwrap().1),
                goal.wrist,
            );
            assert!(changes.iter().all(|p| p.0 < 75));
        }
    }

    #[test]
    fn one_hand_only_and_bad_maps() {
        let (mut parents, pose) = fixture();
        let mut indices = (0..N as i16).collect::<Vec<_>>();
        let rig = discover(&parents, &pose, &indices).unwrap();
        let t = [None, Some(target(1.))];
        let changes = plan(&rig, &pose, &indices, t, &mut [None, None]).unwrap();
        assert_eq!(changes.len(), 18);
        assert!(changes.iter().all(|(i, _)| *i >= 31));
        assert!(plan(&rig, &pose, &indices, [None, None], &mut [None, None]).is_none());
        indices[33] = -1;
        assert!(plan(&rig, &pose, &indices, t, &mut [None, None]).is_none());
        indices[33] = 32;
        assert!(plan(&rig, &pose, &indices, t, &mut [None, None]).is_none());
        parents[33] = 500;
        assert!(discover(&parents, &pose, &indices).is_none());
        assert!(!primary(0, 0x268));
        assert!(primary(0x10000, 0x102a8));
        assert!(!primary(0x10000, 0x102b0));
    }

    #[test]
    fn actual_palette_layout_reaches_and_restores_both_arms() {
        let (parents, pose) = fixture();
        let mut buffer = vec![[0f32; 12]; 2 * N + 1 + N.div_ceil(24)];
        buffer[N + 1..2 * N + 1].copy_from_slice(&pose);
        let table = buffer[2 * N + 1..].as_mut_ptr().cast::<i16>();
        for i in 0..N {
            unsafe { table.add(i).write(i as i16) }
        }
        let mut data = [0usize; 10];
        data[8] = parents.as_ptr() as usize;
        let mut skeleton = [0usize; 64];
        skeleton[0] = buffer.as_mut_ptr() as usize;
        skeleton[3] = data.as_ptr() as usize;
        skeleton[0x1d0 / 8] = N;
        skeleton[0x1d8 / 8] = N;
        let s = skeleton.as_ptr() as usize;
        let saved = buffer.clone();
        let frame = Frame {
            when: Instant::now(),
            player: 1,
            instance: 2,
            body: identity(),
            view: identity(),

            targets: [Some(target(-1.)), Some(target(1.))],
            posture: body::Posture { lean: [0.; 3], yaw: 0., armed: false },
        };
        for _ in 0..4 {
            let guard = unsafe { apply(s, frame, false) }.unwrap();
            assert_eq!(guard.entries.len(), 36);
            assert!(unsafe { apply(s, frame, false) }.is_none());
            for (w, sign) in [(3, -1.), (33, 1.)] {
                let wrist = buffer[N + 1 + w];
                close(position(wrist), target(sign).wrist);
                close(qrot(orientation(wrist), [1., 0., 0.]), [0., 1., 0.]);
                close(
                    sub(position(buffer[N + 2 + w]), position(wrist)),
                    [0., 0.02, 0.],
                );
                assert_eq!(&wrist[7..], &pose[w][7..]);
            }
            assert_eq!(buffer[N + 1], saved[N + 1]);
            drop(guard);
            assert_eq!(buffer, saved);
        }
        // Exercise the complete palette callback in an isolated fake-head test process.
        if std::env::var_os("LARP_TEST_IK_CALLBACK").is_some() {
            let mut ped = [0usize; 32];
            ped[5] = 0x123400;
            let actor = ped.as_ptr() as usize;
            let base = std::ptr::addr_of!(actor) as usize - PLAYER_SLOT;
            let frame = Frame {
                when: Instant::now(),
                player: actor,
                instance: ped[5],
                ..frame
            };
            enable_for_title(base);
            INSTANCE.store(frame.instance, Release);
            PLAYER.store(actor, Release);
            *ACTOR.lock().unwrap() = Some(frame);
            crate::firstperson::set(true);
            vr::set_tracked_hands(1);
            let out = frame.instance + 0x268;
            assert!(unsafe { before(s, out + 8) }.is_none());
            for dst in [out, out + 0x40] {
                let guard = unsafe { before(s, dst) }.expect("player callback");
                assert_eq!(guard.entries.len(), 36);
                assert_ne!(saved, buffer);
                drop(guard);
                assert_eq!(saved, buffer);
            }
            // Simulate the title asking for a separate world transform after
            // the skinned palette has been restored to its animation.
            static RECORD: AtomicUsize = AtomicUsize::new(0);
            extern "system" fn lookup(_: u32) -> usize {
                RECORD.load(Acquire)
            }
            let mut record = [0u32; 100];
            RECORD.store(record.as_ptr() as usize, Release);
            let mut entity = [0u32; 64];
            entity[0x9c / 4] = 777;
            let mut prop = identity();
            prop[3] = [0.27, 0.3, 1.15, 0.];
            let draw = || {
                let mut result = prop;
                unsafe { attached(entity.as_ptr() as usize, &mut result, lookup) };
                result
            };
            record[0x148 / 4] = 33;
            record[0xa0 / 4] = 11;
            assert_eq!(draw(), prop); // unverified proxy
            assert_eq!(draw(), prop); // same draw
            for n in 1..=2 {
                let mut wrists = WRISTS.lock().unwrap();
                let right = wrists[1].as_mut().unwrap();
                right.when += Duration::from_millis(1);
                drop(wrists);
                if n == 1 {
                    assert_eq!(draw(), prop);
                } else {
                    close(xyz(draw()[3]), [0.08, 0.37, 1.312]);
                }
            }
            {
                let mut wrists = WRISTS.lock().unwrap();
                wrists[1].as_mut().unwrap().motion.to[2] += 0.15;
            }
            close(xyz(draw()[3]), [0.08, 0.37, 1.462]);
            {
                let mut wrists = WRISTS.lock().unwrap();
                wrists[1].as_mut().unwrap().motion.to[2] -= 0.15;
            }
            // Actor root translation updates immediately while weapon stays glued
            // to the skinned hand's wrist pose (no out-of-band drift from the hand mesh).
            let mut moved = frame;
            moved.when += Duration::from_millis(32);
            moved.body[3][0] = 0.18;
            moved.targets[1] = Some(Target {
                wrist: [0.27, 0.41, 1.32],
                rotation: [0., 0., 0., 1.],
            });
            *ACTOR.lock().unwrap() = Some(moved);
            let immediate = draw();
            close(xyz(immediate[3]), [0.26, 0.37, 1.312]);
            close(xyz(immediate[0]), [0., 1., 0.]);
            assert_eq!(immediate, draw()); // no accumulated root translation
            *ACTOR.lock().unwrap() = Some(frame);
            record[0x148 / 4] = 0xffff0021;
            assert_eq!(draw(), prop); // no socket
            record[0xa0 / 4] = 0;
            record[0x148 / 4] = 0;
            assert_eq!(draw(), prop); // body attachment
            record[0x148 / 4] = 33;
            std::hint::black_box(&record);
            let result = draw();
            close(xyz(result[3]), [0.08, 0.37, 1.312]);
            close(xyz(result[0]), [0., 1., 0.]);
            close(xyz(result[1]), [0., 0., 1.]);
            crate::firstperson::set(false);
            assert_eq!(draw(), prop);
            crate::firstperson::set(true);
            *ACTOR.lock().unwrap() = Some(Frame {
                targets: [frame.targets[0], None],
                ..frame
            });
            assert_eq!(draw(), prop);
            *ACTOR.lock().unwrap() = Some(frame);
            let mut other = skeleton;
            other[1] = 0;
            assert!(unsafe { before(other.as_ptr() as usize, 0x111111) }.is_none());
            vr::set_in_vehicle(true);
            assert!(unsafe { before(s, out) }.is_none());
            vr::set_in_vehicle(false);
            *ACTOR.lock().unwrap() = Some(Frame {
                when: Instant::now() - Duration::from_secs(1),
                ..frame
            });
            assert!(unsafe { before(s, out) }.is_none());
            assert_eq!(draw(), prop);
            // Switch the active player, then render a different slot.
            let mut second = [0usize; 32];
            second[5] = 0x567800;
            let next = second.as_ptr() as usize;
            BASE.store(std::ptr::addr_of!(next) as usize - PLAYER_SLOT, Release);
            publish(Some(Frame {
                player: next,
                instance: second[5],
                when: Instant::now(),
                ..frame
            }));
            assert!(WRISTS.lock().unwrap().iter().all(Option::is_none));
            assert!(unsafe { before(s, out) }.is_none());
            let mut alt = skeleton;
            alt[1] = next + 0x40;
            let alt_s = alt.as_ptr() as usize;
            let guard =
                unsafe { before(alt_s, second[5] + 0x380) }.expect("alternate player palette");
            assert_eq!(guard.entries.len(), 36);
            drop(guard);
            assert_eq!(saved, buffer);
            assert!(
                WRISTS
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|w| w.as_ref().is_some_and(|v| v.player == next))
            );
            assert!(unsafe { before(s, out) }.is_none());
            BASE.store(base, Release);
            publish(Some(Frame {
                when: Instant::now(),
                ..frame
            }));
            assert!(unsafe { before(alt_s, second[5] + 0x380) }.is_none());
            drop(unsafe { before(s, out) }.expect("original player restored"));
            assert_eq!(saved, buffer);
            vr::set_tracked_hands(0);
            assert!(unsafe { before(s, out) }.is_none());
            BASE.store(0, Release);
            INSTANCE.store(0, Release);
            assert_eq!(buffer, saved);
        }
        skeleton[0x1d8 / 8] = N - 1;
        assert!(unsafe { apply(skeleton.as_ptr() as usize, frame, false) }.is_none());
        assert_eq!(buffer, saved);
    }
}

// The title computes independent render matrices for held props. Reuse the
// solved wrist delta even after the animator's original palette is restored.
// Attachment layout from Kestrel Next 021b70b, kn-hle/src/aimtarget.rs.
#[derive(Clone)]
struct Wrist {
    chain: [V; 3],
    from: V,
    to: V,
    /// Where the controller had it; `to` differs only out of the arm's reach.
    goal: V,
    rotation: Q,
    delta: Q,
    bones: [u64; 64],
    /// Of `bones`, those outside the hand that were only near it (a cuff, but also a holster).
    worn: [u64; 64],
}
#[derive(Clone)]
struct Motion {
    motion: Wrist,
    player: usize,
    body: Matrix,

    when: Instant,
}
static WRISTS: Mutex<[Option<Motion>; 2]> = Mutex::new([None, None]);
static PROP_COUNT: AtomicUsize = AtomicUsize::new(0);

fn skipped(reason: &'static str, bone: i16, owner: bool) {
    static SKIPS: AtomicUsize = AtomicUsize::new(0);
    let n = SKIPS.fetch_add(1, Relaxed);
    if n < 12 || n % 1200 == 0 {
        vr::log_msg(&format!(
            "vr: IK attachment skipped={reason} bone={bone} player_parent={owner}"
        ));
    }
}

// Confirm proxy sockets over distinct animation samples. Several draws
// of a single pose cannot establish ownership.
#[derive(Clone, Copy)]
struct Candidate {
    key: (usize, u32, u32, usize),
    seen: Instant,
    count: u8,
}
static SOCKETS: Mutex<[Option<Candidate>; 2]> = Mutex::new([None, None]);

fn confirmed(slot: &mut Option<Candidate>, key: (usize, u32, u32, usize), now: Instant) -> bool {
    if let Some(c) = slot {
        if c.key == key && now.saturating_duration_since(c.seen) < Duration::from_millis(150) {
            if now > c.seen {
                c.count = c.count.saturating_add(1);
                c.seen = now;
            }
            return c.count >= 3;
        }
    }
    *slot = Some(Candidate {
        key,
        seen: now,
        count: 1,
    });
    false
}

/// The model's bounds in its model info (`entity + 0x20`): the sphere's centre and radius at
/// `+ 0x20`, the box's least corner at `+ 0x30`.
fn model_bounds(info: usize) -> Option<[f32; 7]> {
    let v = read::<[f32; 7]>(info.checked_add(0x20)?)?;
    let sane = v.iter().all(|f| f.is_finite() && f.abs() < 10.0)
        && (0.01..5.0).contains(&v[3])
        && (0..3).all(|i| v[4 + i] <= v[i]);
    sane.then_some(v)
}

/// The weapon's key, its size and whether the key stays the same between sessions and players.
/// The title's own model hash has not been located (the word at `+ 0x18` is flags, `0x200` for
/// every weapon), so the key is a hash of the model's exact bounds, which come from the
/// title's data. Without them it is made from the model info's address, for this session.
fn weapon_model(entity: usize) -> (u32, f32, bool) {
    let Some(info) = read::<usize>(entity + 0x20).filter(|&p| p >= 65536) else {
        return (0, 0.0, false);
    };
    // Ids start at 0x10000; `weapon_calib` drops the lower ones.
    match model_bounds(info) {
        Some(v) => (bounds_key(&v), v[3], true),
        None => ((info as u64 ^ (info as u64 >> 32)) as u32 | 0x1_0000, 0.0, false),
    }
}

/// FNV-1a over the exact bits.
fn bounds_key(v: &[f32; 7]) -> u32 {
    let h = v.iter().flat_map(|f| f.to_bits().to_le_bytes()).fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    h | 0x1_0000
}

/// Logs each object newly carried by the right hand (first 64), with what its model info holds.
fn log_weapon_model(entity: usize, handle: u32, model: u32, used: u32, stable: bool, bone: usize, own: i16, source: &str) {
    static LOGGED: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    {
        let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
        if logged.len() >= 64 || logged.contains(&(handle, model)) {
            return;
        }
        logged.push((handle, model));
    }
    let dump = |at: usize, n: usize| -> String {
        (0..n)
            .map(|i| read::<u32>(at.wrapping_add(i * 4)).map_or("--------".into(), |w| format!("{w:08x}")))
            .collect::<Vec<String>>()
            .join(" ")
    };
    let info = read::<usize>(entity + 0x20).unwrap_or(0);
    let at = |off: usize| read::<usize>(info.wrapping_add(off)).unwrap_or(0);
    vr::log_msg(&format!(
        "vr: weapon in right hand model={model:08x} uses={used:08x} stable={stable} handle={handle:08x} \
         bone={bone} own={own} source={source} calibration={:?} info=[{}] +08=[{}] +10=[{}]",
        vr::weapon_calib(used),
        dump(info, 24),
        dump(at(8), 12),
        dump(at(0x10), 12),
    ));
}

/// A short name in the title's memory.
fn read_name(at: usize) -> Option<String> {
    let mut out = String::new();
    for i in 0..6 {
        for b in read::<[u8; 8]>(at.checked_add(i * 8)?)? {
            match b {
                0 => return (out.len() >= 3).then_some(out),
                b if b.is_ascii_alphanumeric() || b"_.-".contains(&b) => out.push(b as char),
                _ => return None,
            }
        }
    }
    None
}

/// Whether `at` looks like a skeleton; the number of its parts. Field offsets are from
/// dariulone/VI-vr-port (GPL-3.0-or-later), crates/vi-vr-proxy/src/vrik_hooks.rs.
fn skeleton_parts(at: usize) -> Option<usize> {
    if at < 0x1_0000 || at >> 47 != 0 || at % 8 != 0 {
        return None;
    }
    let [base, total, active] = read::<[u32; 3]>(at + 0x1d0)?;
    let parts = read::<u32>(at + 20)?;
    let sane = (1..=512).contains(&base) && (base..=1024).contains(&total) && (1..=total).contains(&active);
    if !sane || !(1..=32).contains(&parts) {
        return None;
    }
    let first = read::<usize>(at + 24)?;
    let bones = read::<usize>(first.checked_add(0x28)?)?;
    read_name(read::<usize>(bones.checked_add(0x30)?)?)?;
    Some(parts as usize)
}

/// Finds a weapon's skeleton: how it was reached, its address and its number of parts. It is
/// searched for among the pointers of the entity and one step on; nothing of the title is called.
fn find_skeleton(entity: usize) -> Option<(String, usize, usize)> {
    let known = read::<usize>(entity + 0xf0).and_then(|p| read::<usize>(p.checked_add(0x10)?));
    if let Some((s, n)) = known.and_then(|s| Some((s, skeleton_parts(s)?))) {
        return Some(("+f0+10".to_owned(), s, n));
    }
    let pointers = |at: usize| read::<[usize; 32]>(at).unwrap_or_default();
    let first: Vec<usize> = pointers(entity).into_iter().chain(pointers(entity.wrapping_add(0x100))).collect();
    for (i, &p) in first.iter().enumerate() {
        if let Some(n) = skeleton_parts(p) {
            return Some((format!("+{:x}", i * 8), p, n));
        }
        if p < 0x1_0000 || p >> 47 != 0 {
            continue;
        }
        for (j, q) in pointers(p).into_iter().enumerate() {
            if let Some(n) = skeleton_parts(q) {
                return Some((format!("+{:x}+{:x}", i * 8, j * 8), q, n));
            }
        }
    }
    None
}

/// A bone of a weapon: its part, its name in lower case and its place in that part.
struct Point {
    part: usize,
    first: bool,
    name: String,
    at: V,
}

/// Where a bone is, from the inverse of its rest matrix (row vectors).
fn rest_place(m: &[f32; 16]) -> V {
    std::array::from_fn(|j| -(0..3).map(|k| m[12 + k] * m[j * 4 + k]).sum::<f32>())
}

fn read_points(skeleton: usize, parts: usize) -> Vec<Point> {
    let mut out = Vec::new();
    for part in 0..parts.min(16) {
        let Some(data) = read::<usize>(skeleton + 24 + 8 * part).filter(|&d| d >= 0x1_0000 && d >> 47 == 0) else {
            continue;
        };
        let count = read::<u16>(data + 0x6c).unwrap_or(0).min(256) as usize;
        let (Some(bones), Some(inverse)) = (read::<usize>(data + 0x28), read::<usize>(data + 0x30)) else { continue };
        for bone in 0..count {
            let name = read::<usize>(bones.wrapping_add(bone * 0x50 + 0x30)).and_then(read_name);
            let place = read::<[f32; 16]>(inverse.wrapping_add(bone * 64)).map(|m| rest_place(&m));
            if let Some((name, at)) = name.zip(place).filter(|(_, p)| p.iter().all(|v| v.abs() < 3.0)) {
                out.push(Point { part, first: bone == 0, name: name.to_ascii_lowercase(), at });
            }
        }
    }
    out
}

/// Where a part's origin is on the weapon. A part's first bone `AAP_x` sits on a bone `WAP_x`
/// of another part, up to the weapon's own.
fn part_origin(points: &[Point], part: usize, depth: usize) -> Option<V> {
    if part == 0 {
        return Some([0.0; 3]);
    }
    let root = points.iter().find(|p| p.part == part && p.first)?.name.strip_prefix("aap_")?;
    let on = points.iter().find(|p| p.part != part && p.name.strip_prefix("wap_") == Some(root))?;
    (depth < 6).then(|| part_origin(points, on.part, depth + 1)).flatten().map(|o| add(o, on.at))
}

/// The right hand's grip and the left hand's support point on the weapon (+X muzzle, +Y left,
/// +Z up). Bone names from dariulone/VI-vr-port (GPL-3.0-or-later).
fn grip_points(points: &[Point]) -> Option<(V, V)> {
    let find = |names: &[&str]| {
        names.iter().find_map(|n| {
            points.iter().filter(|p| p.name == *n).find_map(|p| Some(add(part_origin(points, p.part, 0)?, p.at)))
        })
    };
    let grip = find(&["wpn_anim_gripprimary", "wpn_loc_gripprimary", "gun_gripr"])?;
    let support = find(&["wpn_anim_gripsecondary", "wpn_loc_gripsecondary", "gun_gripl", "wpn_anim_frontgrip", "wap_frontgrip"])?;
    let d = sub(support, grip);
    (length(d) < 0.8 && d[0] > -0.10).then_some((grip, support))
}

/// [`grip_points`] of the weapon in hand, read once per model. A model still loading is tried
/// again; without points the usual places on a weapon of its size are used.
fn weapon_points(entity: usize, model: u32, size: f32) -> (V, V) {
    struct Known {
        model: u32,
        points: Option<(V, V)>,
        tries: u32,
        at: Instant,
    }
    static KNOWN: Mutex<Vec<Known>> = Mutex::new(Vec::new());
    let usual = ([-0.02, 0.0, -0.02], if size >= LONG_WEAPON { [0.26, 0.0, 0.01] } else { [-0.03, 0.0, -0.02] });
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let i = known.iter().position(|k| k.model == model).unwrap_or_else(|| {
        known.push(Known { model, points: None, tries: 0, at: Instant::now() });
        known.len() - 1
    });
    let k = &mut known[i];
    if k.points.is_none() && k.tries < 5 && (k.tries == 0 || k.at.elapsed() > Duration::from_secs(1)) {
        k.tries += 1;
        k.at = Instant::now();
        k.points = find_skeleton(entity).and_then(|(_, s, n)| grip_points(&read_points(s, n)));
        vr::log_msg(&format!("vr: weapon hold model={model:08x} size={size:.2} try={} grip,support={:.3?}", k.tries, k.points));
    }
    k.points.unwrap_or(usual)
}

/// Logs the named points of a weapon's skeleton (grips, muzzle, stock) once per model.
fn log_weapon_points(entity: usize, model: u32) {
    static DONE: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    {
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        if done.len() >= 24 || done.contains(&model) {
            return;
        }
        done.push(model);
    }
    let Some((path, skeleton, parts)) = find_skeleton(entity) else {
        vr::log_msg(&format!("vr: weapon points model={model:08x}: no skeleton found"));
        return;
    };
    vr::log_msg(&format!("vr: weapon points model={model:08x} path={path} parts={parts}"));
    for part in 0..parts.min(16) {
        let Some(data) = read::<usize>(skeleton + 24 + 8 * part).filter(|&d| d >= 0x1_0000 && d >> 47 == 0) else {
            continue;
        };
        let count = read::<u16>(data + 0x6c).unwrap_or(0).min(256) as usize;
        let bones = read::<usize>(data + 0x28).unwrap_or(0);
        let inverse = read::<usize>(data + 0x30).unwrap_or(0);
        let mut names = Vec::new();
        for bone in 0..count {
            let name = read::<usize>(bones.wrapping_add(bone * 0x50 + 0x30)).and_then(read_name).unwrap_or_default();
            let low = name.to_ascii_lowercase();
            if ["grip", "muzzle", "stock", "sight"].iter().any(|w| low.contains(w)) {
                let m = read::<[f32; 16]>(inverse.wrapping_add(bone * 64)).unwrap_or_default();
                vr::log_msg(&format!("vr: weapon point model={model:08x} part={part} bone={bone} {name} inverse={m:.3?}"));
            }
            names.push(name);
        }
        vr::log_msg(&format!("vr: weapon bones model={model:08x} part={part} [{}]", names.join(" ")));
    }
}

/// The calibration turn in the hand's frame (+X ahead, +Y up, +Z right): yaw about up,
/// then pitch about right, then roll about ahead, in degrees.
fn calib_turn(pitch: f32, yaw: f32, roll: f32) -> Q {
    let axis = |v: V, deg: f32| {
        let h = deg.to_radians() * 0.5;
        let s = h.sin();
        [v[0] * s, v[1] * s, v[2] * s, h.cos()]
    };
    // Muzzle up for +pitch: turning +X toward +Y is a turn about +Z.
    // Muzzle right for +yaw: turning +X toward +Z is a turn about -Y.
    // Clockwise from behind for +roll: turning +Y toward +Z is a turn about +X.
    qnorm(qmul(qmul(axis([0.0, -1.0, 0.0], yaw), axis([0.0, 0.0, 1.0], pitch)), axis([1.0, 0.0, 0.0], roll)))
}

/// The rotation of `rows` in the hand's frame; `None` unless its axes are a plain rotation.
fn grip_of(rows: &Matrix, axes: [V; 3], hand: Q) -> Option<Q> {
    let mut l = [[0.0; 3]; 3];
    for i in 0..3 {
        let v = unit(xyz(rows[i]))?;
        l[i] = qrot(conj(hand), axes.map(|a| dot(a, v)));
    }
    (dot(cross(l[0], l[1]), l[2]) > 0.98).then(|| qfrom_columns(l[0], l[1], l[2]))
}

/// Learns the rotation a weapon is held at once its draw is over. The animation turns the
/// weapon in the hand while it is drawn or reloaded; whatever rotation was caught then used to
/// stay for as long as the weapon was held.
struct Settle {
    model: u32,
    start: Instant,
    seen: Instant,
    /// The rotation held still since `since`.
    at: Q,
    since: Instant,
    done: bool,
}
static SETTLE: Mutex<Option<Settle>> = Mutex::new(None);

impl Settle {
    /// One frame of `model` at `live`. True once per time the weapon is taken in hand, when it
    /// has been still long enough (longer than a pause in the slow motion of the weapon wheel).
    fn step(slot: &mut Option<Self>, model: u32, live: Q, now: Instant) -> bool {
        let gap = |t: Instant| now.saturating_duration_since(t);
        let s = match slot {
            Some(s) if s.model == model && gap(s.seen) < Duration::from_millis(500) => s,
            _ => {
                *slot = Some(Self { model, start: now, seen: now, at: live, since: now, done: false });
                return false;
            }
        };
        s.seen = now;
        // Half the turn between the two has this cosine: 1.5 degrees apart.
        let still = live.iter().zip(s.at).map(|(a, b)| a * b).sum::<f32>().abs() > 0.999_914;
        if !still {
            s.at = live;
            s.since = now;
        }
        if s.done || gap(s.start) < Duration::from_millis(1500) || gap(s.since) < Duration::from_millis(700) {
            return false;
        }
        s.done = true;
        true
    }
}

// Cache the attachment in wrist space, never in a previous world frame.
type SocketKey = (usize, u32, u32, usize, i16);
struct Binding {
    key: SocketKey,
    seen: Instant,
    local: [V; 4],
    /// Distance from the animated wrist (`wrist.from`) to the prop when `local` was latched.
    /// If the draw animation brings the weapon closer to the palm on subsequent frames, we
    /// re-latch so weapons never freeze floating mid-draw away from the fingers.
    anim_dist: f32,
}
static BINDINGS: Mutex<[Option<Binding>; 2]> = Mutex::new([None, None]);

impl Binding {
    fn fresh(&self, key: SocketKey, now: Instant) -> bool {
        // Keep the socket latched across brief hitches, pauses, or 3x FG pacing so the
        // weapon does not randomly re-latch mid-animation with a different hand offset.
        self.key == key && now.saturating_duration_since(self.seen) < Duration::from_millis(2000)
    }

    fn place(
        slot: &mut Option<Self>,
        key: SocketKey,
        time: Instant,
        wrist: &Wrist,
        body: Matrix,
        rows: Matrix,
    ) -> Option<Matrix> {
        Self::place_with_anim_body(slot, key, time, wrist, body, body, rows)
    }

    fn place_with_anim_body(
        slot: &mut Option<Self>,
        key: SocketKey,
        time: Instant,
        wrist: &Wrist,
        anim_body: Matrix,
        body: Matrix,
        mut rows: Matrix,
    ) -> Option<Matrix> {
        let axes = basis(body)?;
        let origin = world(body[3]);
        let world_dir = |v: V| {
            add(
                add(scale(axes[0], v[0]), scale(axes[1], v[1])),
                scale(axes[2], v[2]),
            )
        };
        let anim_axes = basis(body)?;
        let anim_origin = world(body[3]);
        let anim_rel = sub(world(rows[3]), anim_origin);
        let anim_dist = length(sub(
            anim_axes.map(|a| dot(a, anim_rel)),
            wrist.from,
        ));
        let needs_latch = match slot.as_ref() {
            Some(b) if b.fresh(key, time) => {
                // Only re-latch if the initial latch happened mid-draw (> 12 cm from the
                // wrist) and the draw animation has brought the weapon noticeably closer.
                // Never re-latch during normal walking/idle sway.
                b.anim_dist > 0.12 && anim_dist.is_finite() && anim_dist + 0.006 < b.anim_dist
            }
            _ => true,
        };
        if needs_latch {
            let posed = wrist.transform(body, rows)?;
            let anim_world_dir = |v: V| {
                add(
                    add(scale(anim_axes[0], v[0]), scale(anim_axes[1], v[1])),
                    scale(anim_axes[2], v[2]),
                )
            };
            let relative = |v: V| qrot(conj(wrist.rotation), anim_axes.map(|a| dot(a, v)));
            let offset = relative(sub(
                sub(world(posed[3]), anim_origin),
                anim_world_dir(wrist.to),
            ));
            let local = [
                relative(xyz(posed[0])),
                relative(xyz(posed[1])),
                relative(xyz(posed[2])),
                offset,
            ];
            static LATCHES: AtomicUsize = AtomicUsize::new(0);
            let n = LATCHES.fetch_add(1, Relaxed);
            if n < 40 || n % 50 == 0 {
                vr::log_msg(&format!(
                "vr: IK weapon latched offset_mm=[fwd={:.1}, up={:.1}, right={:.1}] anim_dist_mm={:.1}",
                offset[0] * 1000.0,
                offset[1] * 1000.0,
                offset[2] * 1000.0,
                anim_dist * 1000.0
            ));
            }
            *slot = Some(Self {
                key,
                seen: time,
                local,
                anim_dist,
            });
        }
        let binding = slot.as_mut()?;
        binding.seen = time;
        let rotate = |v| world_dir(qrot(wrist.rotation, v));
        for i in 0..3 {
            rows[i][..3].copy_from_slice(&rotate(binding.local[i]));
        }
        let p = add(add(origin, world_dir(wrist.to)), rotate(binding.local[3]));
        let sector = sub(world(rows[3]), xyz(rows[3]));
        rows[3][..3].copy_from_slice(&sub(p, sector));
        rows.iter()
            .all(|row| row[..3].iter().all(|x| x.is_finite()))
            .then_some(rows)
    }
}

impl Motion {
    fn distance_from_animation(&self, rows: Matrix) -> Option<f32> {
        let axes = basis(self.body)?;
        let relative = sub(world(rows[3]), world(self.body[3]));
        Some(length(sub(
            axes.map(|a| dot(a, relative)),
            self.motion.from,
        )))
    }
}

impl Wrist {
    // Re-evaluate the same reach-limited pose as the skinning pass.
    // Rotate the stored animation delta too, so rebinding remains local.
    fn refreshed(&self, goal: Target) -> Option<Self> {
        let to = solve(self.chain, goal.wrist)?[2];
        let turn = qmul(goal.rotation, conj(self.rotation));
        Some(Self {
            to,
            rotation: goal.rotation,
            delta: qnorm(qmul(turn, self.delta)),
            ..self.clone()
        })
    }

    /// Stands in for a missing arm pose: the wrist where the controller has it.
    fn on_controller(goal: Target, bone: usize) -> Self {
        let mut bones = [0; 64];
        if bone < 4096 {
            bones[bone / 64] = 1 << (bone % 64);
        }
        Self {
            chain: [[0.0; 3]; 3],
            // Far from any prop, so nothing is measured or learned against it.
            from: [0.0, 0.0, -100.0],
            to: goal.wrist,
            goal: goal.wrist,
            rotation: goal.rotation,
            delta: [0.0, 0.0, 0.0, 1.0],
            bones,
            worn: [0; 64],
        }
    }

    /// The same hand where a newer camera has the controller.
    fn moved_to(&self, t: Target) -> Self {
        Self {
            to: add(t.wrist, sub(self.to, self.goal)),
            goal: t.wrist,
            rotation: t.rotation,
            delta: qnorm(qmul(qmul(t.rotation, conj(self.rotation)), self.delta)),
            ..self.clone()
        }
    }

    fn only_near(&self, bone: usize) -> bool {
        bone < 4096 && self.worn[bone / 64] & (1u64 << (bone % 64)) != 0
    }

    fn carries(&self, bone: usize) -> bool {
        bone < 4096 && self.bones[bone / 64] & (1u64 << (bone % 64)) != 0
    }
    fn transform(&self, body: Matrix, mut rows: Matrix) -> Option<Matrix> {
        let axes = basis(body)?;
        let to_model = |v: V| axes.map(|axis| dot(axis, v));
        let from_model = |v: V| {
            add(
                add(scale(axes[0], v[0]), scale(axes[1], v[1])),
                scale(axes[2], v[2]),
            )
        };
        let origin = world(body[3]);
        let p = to_model(sub(world(rows[3]), origin));
        let offset = sub(p, self.from);
        if !length(offset).is_finite() || length(offset) > 1.2 {
            return None;
        }
        let next = add(origin, from_model(add(self.to, qrot(self.delta, offset))));
        let sector = sub(world(rows[3]), xyz(rows[3]));
        rows[3][..3].copy_from_slice(&sub(next, sector));
        for row in &mut rows[..3] {
            let direction = from_model(qrot(self.delta, to_model(xyz(*row))));
            row[..3].copy_from_slice(&direction);
        }
        rows.iter()
            .all(|r| r[..3].iter().all(|x| x.is_finite()))
            .then_some(rows)
    }
}

/// The grip for a weapon whose own is not known yet, while its draw animation runs. The
/// weapons measured so far all settle within about 12 degrees of it.
const USUAL_GRIP: Q = [-0.5731, 0.1630, 0.0866, 0.7984];
/// Within this of the animated wrist the title's animation has the prop in the hand.
const IN_HAND: f32 = 0.18;
/// Bounding radius from which a weapon is a long one (pistols 0.13 m, rifles 0.44 m and up).
const LONG_WEAPON: f32 = 0.20;

/// Whether the record attaches a prop to our own player. The parent's address at `+ 0x10` is
/// from dariulone/VI-vr-port (GPL-3.0-or-later), crates/vi-vr-proxy/src/vrik_hooks.rs.
fn attached_to(record: usize, player: usize) -> bool {
    player >= 65536 && read::<usize>(record + 0x10) == Some(player)
}

/// The weapon last drawn from the right hand's own bones, and when.
static RIGHT_HELD: Mutex<Option<(u32, Instant)>> = Mutex::new(None);

/// Whether the right hand is free for `handle`: nothing else was in it just now.
fn right_hand_free(held: Option<(u32, Instant)>, handle: u32, now: Instant) -> bool {
    held.is_none_or(|(h, at)| h == handle || now.saturating_duration_since(at) > Duration::from_millis(300))
}

/// A long weapon already known in the right hand. Draw and carry animations pass these
/// through the left one.
fn known_long_weapon(entity: usize) -> bool {
    let (model, size, stable) = weapon_model(entity);
    stable && size >= LONG_WEAPON && (vr::weapon_grip(model).is_some() || vr::weapon_is_calibrated(model))
}

/// Logs how a weapon reaches the hand, on each change (first 200).
fn log_weapon_route(handle: u32, bone: usize, source: &'static str, dist: Option<f32>) {
    static LAST: Mutex<Option<(u32, usize)>> = Mutex::new(None);
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != Some((handle, bone)) {
        *last = Some((handle, bone));
        if COUNT.fetch_add(1, Relaxed) < 200 {
            let mm = dist.map(|d| (d * 1000.0).round());
            vr::log_msg(&format!("vr: weapon to right hand handle={handle:08x} bone={bone} source={source} anim_dist_mm={mm:?}"));
        }
    }
}

/// # Safety
/// Called on the title's attachment thread with its verified record lookup,
/// a live entity, and a successfully populated world transform.
pub unsafe fn attached(entity: usize, out: *mut Matrix, lookup: extern "system" fn(u32) -> usize) {
    if !vr::larp_arms()
        || entity < 65536
        || out.is_null()
        || !crate::firstperson::on()
        || vr::in_vehicle()
        || !vr::head_tracking_live()
        || crate::vehicle::is_cinematic_camera_active()
        || crate::mouselook::look_locked()
    {
        return;
    }
    let player = PLAYER.load(Acquire);
    if player == 0 || INSTANCE.load(Acquire) == 0 {
        return;
    }
    static DRAWS: AtomicUsize = AtomicUsize::new(0);
    if DRAWS.fetch_add(1, Relaxed) == 0 {
        vr::log_msg("vr: IK attachment callback received first draw");
    }
    let rows = unsafe { out.read_unaligned() };
    let Some(frame) = *ACTOR.lock().unwrap_or_else(|e| e.into_inner()) else {
        return;
    };
    if frame.player != player
        || frame.when.elapsed() >= Duration::from_millis(300)
        || length(sub(world(frame.body[3]), world(rows[3]))) > 3.0
    {
        return;
    }
    let Some(handle) = read::<u32>(entity + 0x9c) else {
        return;
    };
    let record = lookup(handle);
    if record < 65536 {
        skipped("no-record", -1, false);
        return;
    }
    let Some(parent) = read::<u32>(record + 0xa0) else {
        return;
    };
    let Some(owner) = read::<u32>(player + 0x9c) else {
        return;
    };
    let direct = owner == parent;
    let Some(pair) = read::<u32>(record + 0x148) else {
        return;
    };
    let raw = pair as i16;
    let own = (pair >> 16) as i16;
    let Ok(bone) = usize::try_from(raw) else {
        skipped("no-bone", raw, direct);
        return;
    };
    let mut wrists = WRISTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // LarpCity VR: with the arm's pose missing (the title skips it at times, for one when the
    // weapon is aimed far from the view), the weapon in hand follows the controller itself.
    let live = |w: &Motion| w.player == player && w.when.elapsed() < Duration::from_millis(300);
    let in_hand = || (*HOLD.lock().unwrap_or_else(|e| e.into_inner())).is_some_and(|c| c.handle == handle && c.bones == pair);
    if !wrists[1].as_ref().is_some_and(live) && own >= 0 && attached_to(record, player) && in_hand() {
        wrists[1] = frame.targets[1].map(|t| Motion {
            motion: Wrist::on_controller(t, bone),
            player,
            body: frame.body,
            when: frame.when,
        });
        static STOOD_IN: AtomicUsize = AtomicUsize::new(0);
        let n = STOOD_IN.fetch_add(1, Relaxed);
        if n < 20 || n % 1000 == 0 {
            vr::log_msg(&format!("vr: weapon follows the controller without the arm's pose ({n}) handle={handle:08x} bone={bone}"));
        }
    }
    // LarpCity VR: the title asks for the weapon's place after the new camera but before the
    // arm is posed for it. With the pose of the camera before, the weapon would bob in the still
    // hand by as much as the view moved since.
    if vr::weapon_sync() != 0 {
        for (side, w) in wrists.iter_mut().enumerate() {
            let (Some(w), Some(t)) = (w, frame.targets[side]) else { continue };
            if w.player == player && frame.when > w.when && w.when.elapsed() < Duration::from_millis(300) {
                static LATE: AtomicUsize = AtomicUsize::new(0);
                let n = LATE.fetch_add(1, Relaxed);
                if n < 5 || n % 3000 == 0 {
                    let mm = length(sub(t.wrist, w.motion.goal)) * 1000.0;
                    vr::log_msg(&format!("vr: weapon asked before the arm's pose ({n}) side={side} pose_ms={} camera_ms={} apart_mm={mm:.1}", w.when.elapsed().as_millis(), frame.when.elapsed().as_millis()));
                }
                w.motion = w.motion.moved_to(t);
            }
        }
    }
    for (side, wrist) in wrists.iter().enumerate() {
        let Some(w) = wrist else { continue };
        if w.player != player
            || frame.targets[side].is_none()
            || w.when.elapsed() >= Duration::from_millis(300)
            || !w.motion.carries(bone)
        {
            continue;
        }
        // LarpCity VR: a weapon on our own player goes to the hand however far the draw
        // animation still has it from the wrist, and a long one carried on the left hand goes
        // to the right controller while that hand holds nothing else.
        let ours = own >= 0 && attached_to(record, player);
        if ours && w.motion.only_near(bone) {
            // A weapon in its holster or on the back, with the hand passing by.
            continue;
        }
        let (mut side, mut w, mut moved) = (side, w, false);
        if side == 0 && ours && known_long_weapon(entity) {
            let held = *RIGHT_HELD.lock().unwrap_or_else(|e| e.into_inner());
            let right = wrists[1].as_ref().filter(|r| {
                r.player == player && frame.targets[1].is_some() && r.when.elapsed() < Duration::from_millis(300)
            });
            if let Some(right) = right.filter(|_| right_hand_free(held, handle, Instant::now())) {
                (side, w, moved) = (1, right, true);
            }
        }
        let anim_dist = if moved { None } else { w.distance_from_animation(rows) };
        let near = anim_dist.is_some_and(|d| d < IN_HAND);
        // First-person arms can use a separate parent handle. Require the
        // exact hand subtree AND a model socket close to the animated
        // wrist, or a verified one-hop attachment back to our actor.
        let key = (player, parent, handle, bone, own);
        let mut bindings = BINDINGS.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut bindings[side];
        let bound = slot.as_ref().is_some_and(|b| b.fresh(key, w.when));
        let mut source = "player";
        if moved {
            source = "left-hand";
        } else if ours {
            source = "own";
        } else if !direct {
            if parent == u32::MAX || parent == handle || owner == u32::MAX {
                skipped("invalid-parent", raw, false);
                return;
            }
            let link = lookup(parent);
            if link >= 65536 && link != record && read::<u32>(link + 0xa0) == Some(owner) {
                source = "child";
            } else if own >= 0 && bound {
                source = "bound";
            } else if own >= 0 && near {
                let mut slots = SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
                if !confirmed(&mut slots[side], (player, parent, handle, bone), w.when) {
                    skipped("confirming-socket", raw, false);
                    return;
                }
                source = "socket";
            } else {
                skipped("unmatched-parent", raw, false);
                return;
            }
        }
        // Use `frame.body` (locked to the render/camera frame) instead of racing live
        // `player + 0x40` against the simulation thread while moving, which could jump the
        // weapon one movement step ahead of the hand on occasional frames under AFW/FG.
        let body = frame.body;
        // Keep the weapon strictly glued to the skinned hand skeleton's wrist pose
        // (`&w.motion`) instead of jumping ahead to `frame.targets` before the hand mesh
        // has been re-skinned (which caused 10-30 mm weapon/hand separation during motion).
        let wrist = &w.motion;
        // LarpCity VR: the weapon model, and the weapon whose calibration applies. A part drawn
        // along with it (a magazine) must not take over the weapon's latch.
        let weapon = (side == 1 && own >= 0).then(|| {
            let (model, size, stable) = weapon_model(entity);
            let own_weapon = ours && gunplay::is_weapon(player, entity, handle);
            let used = vr::note_weapon_in_hand(model, size, stable, own_weapon);
            log_weapon_model(entity, handle, model, used, stable, bone, own, source);
            if model == used {
                log_weapon_route(handle, bone, source, anim_dist);
                if !moved {
                    *RIGHT_HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some((handle, Instant::now()));
                }
            }
            (model, used)
        });
        let part = weapon.is_some_and(|(model, used)| model != used);
        let new = if moved {
            // Placed whole below, by the palm and the grip.
            Some(rows)
        } else if own >= 0 && !part {
            let placed = Binding::place_with_anim_body(slot, key, w.when, wrist, w.body, body, rows);
            placed.or((side == 1 && ours).then_some(rows))
        } else {
            wrist.transform(body, rows)
        };
        drop(bindings);
        if let Some(mut new) = new {
            if side == 1 && own >= 0 {
                // Anchor right-hand weapons to a fixed canonical palm socket in wrist-local
                // coordinates (+X = ahead, +Y = up, +Z = right) so the grip sits in the exact
                // same millimeter spot in the hand regardless of what walk/aim/draw animation
                // was active when the weapon latched.
                let Some(axes) = basis(body) else { return };
                let world_dir = |v: V| {
                    add(
                        add(scale(axes[0], v[0]), scale(axes[1], v[1])),
                        scale(axes[2], v[2]),
                    )
                };
                let mut palm = add(
                    add(world(body[3]), world_dir(wrist.to)),
                    world_dir(qrot(wrist.rotation, [0.100, 0.062, -0.020])),
                );
                // The weapon keeps one rotation in the hand, whatever animation was running
                // when it was taken: the grip it was calibrated on, or the one learned.
                let used = weapon.map_or(0, |(_, used)| used);
                // Mid-draw the animation's rotation says nothing about the grip.
                let mid_draw = moved || (ours && !near);
                let live = (!mid_draw).then(|| wrist.transform(body, rows)).flatten();
                let live = live.and_then(|m| grip_of(&m, axes, wrist.rotation)).or(mid_draw.then_some(USUAL_GRIP));
                if let Some(live) = live.filter(|_| !part && used != 0) {
                    let settled = !mid_draw && Settle::step(&mut SETTLE.lock().unwrap_or_else(|e| e.into_inner()), used, live, w.when);
                    if settled {
                        log_weapon_points(entity, used);
                        let was = vr::weapon_grip(used);
                        let kept = vr::learn_weapon_grip(used, live);
                        let apart = was.map(|q| {
                            let d = q.iter().zip(live).map(|(a, b)| a * b).sum::<f32>().abs().min(1.0);
                            (2.0 * d.acos()).to_degrees()
                        });
                        vr::log_msg(&format!("vr: weapon grip still model={used:08x} kept={kept} apart_deg={apart:.1?} grip={live:.4?}"));
                    }
                    // Until a grip is known the weapon follows the draw animation.
                    let grip = vr::weapon_grip(used).unwrap_or(live);
                    for (i, unit_axis) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].into_iter().enumerate() {
                        let size = length(xyz(new[i]));
                        let v = world_dir(qrot(wrist.rotation, qrot(grip, unit_axis)));
                        new[i][..3].copy_from_slice(&scale(v, size));
                    }
                }
                // LarpCity VR: per-weapon grip calibration from F10 (`vr::weapon_calib`).
                let c = vr::weapon_calib(used);
                if !part && used != 0 {
                    let turn = qmul(calib_turn(c[3] as f32, c[4] as f32, c[5] as f32), vr::weapon_grip(used).unwrap_or(USUAL_GRIP));
                    let origin = [0.100 + c[0] as f32 * 0.001, 0.062 + c[1] as f32 * 0.001, -0.020 + c[2] as f32 * 0.001];
                    gunplay::note(player, entity, handle, used);
                    let (grip, support) = weapon_points(entity, used, weapon_model(entity).1);
                    let place = |p: V| add(origin, qrot(turn, p));
                    let hold = Hold { turn, origin, grip: place(grip), support: place(support), adjust: std::array::from_fn(|i| c[6 + i]) };
                    *HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Carried { hold, drawn: Instant::now(), entity, handle, record, bones: pair });
                }
                if c[..6] != [0; 6] {
                    let off = [c[0] as f32 * 0.001, c[1] as f32 * 0.001, c[2] as f32 * 0.001];
                    palm = add(palm, world_dir(qrot(wrist.rotation, off)));
                    let turn = calib_turn(c[3] as f32, c[4] as f32, c[5] as f32);
                    let to_body = |v: V| axes.map(|a| dot(a, v));
                    for i in 0..3 {
                        let local = qrot(conj(wrist.rotation), to_body(xyz(new[i])));
                        let turned = world_dir(qrot(wrist.rotation, qrot(turn, local)));
                        new[i][..3].copy_from_slice(&turned);
                    }
                }
                let sector = sub(world(new[3]), xyz(new[3]));
                new[3][..3].copy_from_slice(&sub(palm, sector));
            }
            unsafe {
                out.write_unaligned(new);
            }
            if side == 1 && own >= 0 && !part {
                // Use the same view-space axis as the original model marker.
                if let (Some(axes), Some(axis)) = (basis(frame.view), unit(xyz(new[0]))) {
                    let gun = gunplay::is_gun(handle);
                    vr::set_visual_attachment(Some(if gun { axes.map(|a| dot(a, axis)) } else { AHEAD }));
                }
            }
            if PROP_COUNT.fetch_add(1, Relaxed) % 600 == 0 {
                vr::log_msg(&format!(
                    "vr: skeletal IK prop follows hand={side} bone={bone} source={source} palette_ms={}",
                    w.when.elapsed().as_millis(),
                ));
            }
        } else {
            skipped("transform", raw, direct);
        }
        return;
    }
    // A holster, a bag or a weapon on the back goes with the bone it hangs on.
    if attached_to(record, player) || direct {
        let worn = WORN.lock().unwrap_or_else(|e| e.into_inner());
        let place = worn.as_ref().filter(|w| w.player == player && w.when.elapsed() < Duration::from_millis(300));
        let place = place.and_then(|w| w.moved.get(bone).copied().flatten());
        if let Some((from, to, delta)) = place {
            let hung = Wrist { from, to, delta, ..Wrist::on_controller(Target { wrist: to, rotation: delta }, bone) };
            if let Some(new) = hung.transform(frame.body, rows) {
                unsafe {
                    out.write_unaligned(new);
                }
            }
        }
    }
    // Seen elsewhere (holster, back) with the hand's pose known: it was put away.
    if wrists[1].as_ref().is_some_and(live) {
        let mut hold = HOLD.lock().unwrap_or_else(|e| e.into_inner());
        if hold.is_some_and(|c| c.handle == handle && c.bones != pair) {
            *hold = None;
        }
    }
    skipped("no-live-hand-bone", raw, direct);
}
