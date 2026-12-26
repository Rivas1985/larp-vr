//! Gamepad HUD convergence for AFW/OSR. Match the camera ray to the depth
//! buffer using the same six-bit pose tag that the stereo camera writes.
use super::{HeadDriveState, StereoConstants, elapsed_ms};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
static ENABLED: AtomicBool = AtomicBool::new(true);
static PAD_LT: AtomicBool = AtomicBool::new(false);
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    super::vr_log(&format!("aim: 3D Aim HUD = {on}"));
}
pub fn pad_lt(down: bool) {
    PAD_LT.store(down, Ordering::Relaxed)
}
fn pad_aim() -> bool {
    PAD_LT.load(Ordering::Relaxed)
        && super::ADS_HELD.load(Ordering::Relaxed)
        && !super::motion_controls()
        && super::tracked_hands() == 0
        && !super::in_vehicle()
        && !super::radial_wheel_open()
        && !super::in_cutscene()
}
type M = [[f32; 4]; 4];
type V = [f32; 3];
#[derive(Clone, Copy)]
struct Sample {
    ms: u64,
    epoch: u32,
    recenter: u32,
    eye: u32,
    vehicle: bool,
    third: bool,
    origin: V,
    direction: V,
}
static SLOTS: Mutex<[Option<Sample>; 64]> = Mutex::new([None; 64]);
fn xyz(v: [f32; 4]) -> V {
    [v[0], v[1], v[2]]
}
fn local(m: M, v: V) -> V {
    let dot = |a: [f32; 4]| a[0] * v[0] + a[1] * v[1] + a[2] * v[2];
    [dot(m[0]), dot(m[2]), dot(m[1])]
}
fn ray(game: M, center: V, render: M) -> (V, V) {
    (
        local(render, std::array::from_fn(|i| game[3][i] - center[i])),
        local(render, xyz(game[1])),
    )
}
pub fn camera(
    tag: u32,
    eye: u32,
    eligible: bool,
    third: bool,
    game: M,
    center: [f32; 4],
    render: M,
    hd: HeadDriveState,
) {
    let vehicle = super::vehicle_hud::active();
    let aiming = eligible && (vehicle || (pad_aim() && (!third || super::third_person_aiming())));
    let sample = aiming.then(|| {
        let (origin, direction) = ray(game, xyz(center), render);
        Sample {
            ms: elapsed_ms(),
            epoch: hd.local_epoch,
            recenter: hd.recenter_gen,
            eye,
            vehicle,
            third,
            origin,
            direction,
        }
    });
    SLOTS.lock().unwrap_or_else(|e| e.into_inner())[tag as usize] = sample;
}
fn valid(s: Sample, now: u64, eye: u32, epoch: u32, recenter: u32) -> bool {
    s.eye == eye
        && s.epoch == epoch
        && s.recenter == recenter
        && now.saturating_sub(s.ms) < 350
        && s.direction[2] > 0.25
        && s.direction.into_iter().chain(s.origin).all(f32::is_finite)
}
pub(super) fn project(c: &mut StereoConstants, vfov: f32, head: V) {
    if !enabled()
        || !matches!(super::stereo_mode(), 2 | super::AFW_FG_STEREO)
        || (c.flags & (super::F_HAS_UI | super::F_HIDE_UI_CENTER)) != super::F_HAS_UI
        || !vfov.is_finite()
        || vfov.to_degrees() < 30.0
        || head[2] >= -0.1
    {
        return;
    }
    if (c.flags & (super::F_HANDS | super::F_RETICLE | super::F_FLAT | super::F_AER))
        != super::F_AER
        || super::motion_controls()
    {
        return;
    }
    let bits = c.near_z.to_bits();
    let Some(s) = SLOTS.lock().unwrap_or_else(|e| e.into_inner())[((bits >> 1) & 63) as usize]
    else {
        return;
    };
    let ms = elapsed_ms();
    if !valid(
        s,
        ms,
        bits & 1,
        super::local_epoch(),
        super::head_drive_state().recenter_gen,
    ) {
        return;
    }
    if s.third != super::third_person_active()
        || !(if s.vehicle {
            super::vehicle_hud::active()
        } else {
            pad_aim() && (!s.third || super::third_person_aiming())
        })
    {
        return;
    }
    // No spare root DWORD. The hand payload is unused on this gamepad-only path.
    c.hand_r = s.origin.map(f32::to_bits);
    c.reticle_tx = s.direction[0] / s.direction[2];
    c.reticle_ty = s.direction[1] / s.direction[2];
    c.hand_l = [s.ms as u32, 0x4149_4d06 | s.eye];
}
