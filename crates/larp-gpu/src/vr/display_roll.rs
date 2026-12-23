//! Match the projection layer orientation to the rotation already in the image.
use super::{XrQuaternionf, q_conj, q_from_z_roll, q_mul, q_norm, quat_to_ypr, wrap_pi};

/// Replace local roll about the view axis. Use the same origin as the head
/// drive, including a tilted reference in sessions without level recenter.
pub(super) fn with_roll(
    source: XrQuaternionf,
    reference: XrQuaternionf,
    roll: f32,
) -> XrQuaternionf {
    if !roll.is_finite() {
        return source;
    }
    let relative = q_mul(q_conj(reference), source);
    let delta = wrap_pi(roll - quat_to_ypr(relative).2);
    if !delta.is_finite() || delta == 0.0 {
        return source;
    }
    q_norm(q_mul(source, q_from_z_roll(delta)))
}

/// Convert right/up components sampled before camera roll to rendered eye axes.
pub(super) fn eye_axes(
    [x, y, z]: [f32; 3],
    reference: XrQuaternionf,
    source: XrQuaternionf,
) -> [f32; 3] {
    let (sin, cos) = quat_to_ypr(q_mul(q_conj(reference), source)).2.sin_cos();
    [x * cos + y * sin, y * cos - x * sin, z]
}

/// Run after choosing the two final poses (including generated midpoints).
/// The compositor must still timewarp yaw, pitch and any roll since CS_Warp.
pub(super) fn submit(
    poses: [XrQuaternionf; 2],
    reference: XrQuaternionf,
    displayed: Option<f32>,
) -> [XrQuaternionf; 2] {
    match displayed {
        Some(roll) => poses.map(|q| with_roll(q, reference, roll)),
        None => poses,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{q_nlerp, q_rotate};
    use super::*;

    fn pose(yaw: f32, pitch: f32, roll: f32) -> XrQuaternionf {
        let (y, w) = (yaw * 0.5).sin_cos();
        let pan = XrQuaternionf { x: 0., y, z: 0., w };
        let (x, w) = (pitch * 0.5).sin_cos();
        let tilt = XrQuaternionf { x, y: 0., z: 0., w };
        q_mul(q_mul(pan, tilt), q_from_z_roll(roll))
    }

    fn same_rotation(a: XrQuaternionf, b: XrQuaternionf) {
        for ray in [[0., 0., -1.], [1., 0., 0.], [0., 1., 0.]] {
            let av = q_rotate(a, ray);
            let bv = q_rotate(b, ray);
            for k in 0..3 {
                assert!((av[k] - bv[k]).abs() < 3e-5, "{av:?} vs {bv:?}");
            }
        }
    }

    #[test]
    fn roll_is_not_applied_twice_by_the_compositor() {
        for sign in [-1., 1.] {
            let old = pose(0., 0., sign * 8_f32.to_radians());
            let baked = sign * 10_f32.to_radians();
            let latest = pose(0., 0., sign * 10.5_f32.to_radians());
            // The runtime samples the displayed image at inverse(submitted) * latest.
            let combined =
                |submitted| q_mul(q_from_z_roll(baked), q_mul(q_conj(submitted), latest));
            let bad = q_rotate(q_mul(combined(old), q_conj(latest)), [1., 0., 0.]);
            assert!((bad[1] - sign * 2_f32.to_radians().sin()).abs() < 1e-5);
            let out = submit([old; 2], XrQuaternionf::IDENTITY, Some(baked));
            for q in out {
                same_rotation(combined(q), latest);
            }
        }
    }

    #[test]
    fn recenter_and_different_eye_ages_keep_each_source_direction() {
        for reference in [pose(1.3, 0., 0.), pose(-0.2, 0.3, 0.4)] {
            let a = q_mul(reference, pose(0.8, -0.5, 0.125));
            let b = q_mul(reference, pose(0.74, -0.58, 0.075));
            for roll in [-0.17, 0., 0.3] {
                let out = submit([a, b], reference, Some(roll));
                same_rotation(out[0], q_mul(reference, pose(0.8, -0.5, roll)));
                same_rotation(out[1], q_mul(reference, pose(0.74, -0.58, roll)));
            }
            same_rotation(with_roll(reference, reference, 0.), reference);
        }
    }

    #[test]
    fn generated_pair_uses_cached_angle_after_interpolation() {
        let q = q_nlerp(pose(-0.6, 0.1, 0.2), pose(-0.5, 0.3, 0.5), 0.5);
        let (yaw, pitch, _) = quat_to_ypr(q);
        let cached = 0.402;
        for out in submit([q; 2], XrQuaternionf::IDENTITY, Some(cached)) {
            same_rotation(out, pose(yaw, pitch, cached));
        }
    }

    #[test]
    fn unchanged_roll_wrap_and_unwarped_frames() {
        let q = pose(0.3, 0.4, 0.2);
        let other = pose(-0.3, 0.1, 3.13);
        for displayed in [None, Some(f32::NAN), Some(f32::INFINITY)] {
            let out = submit([q, other], XrQuaternionf::IDENTITY, displayed);
            same_rotation(out[0], q);
            same_rotation(out[1], other);
        }
        same_rotation(with_roll(q, XrQuaternionf::IDENTITY, 0.2), q);
        same_rotation(
            with_roll(other, XrQuaternionf::IDENTITY, -3.13),
            pose(-0.3, 0.1, -3.13),
        );
    }

    #[test]
    fn geometric_pairs_keep_rendered_roll_and_project_the_marker_in_eye_axes() {
        let reference = pose(-0.2, 0.4, 0.15);
        let q = q_mul(reference, pose(0.9, -0.3, 30_f32.to_radians()));
        let r = q_mul(reference, pose(0.95, -0.28, 27_f32.to_radians()));
        let out = submit([q, r], reference, None);
        same_rotation(out[0], q);
        same_rotation(out[1], r);
        let [x, y, z] = eye_axes([1., 0., 0.2], reference, q);
        assert!((x - 0.8660254).abs() < 1e-5 && (y + 0.5).abs() < 1e-5 && z == 0.2);
    }
}
