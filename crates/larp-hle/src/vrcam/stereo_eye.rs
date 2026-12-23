//! Place geometric eyes in the local view plane after the centre pose is resolved.
pub(super) fn apply(frame: &mut [[f32; 4]; 4], roll: f32, shift_m: f32) -> [f32; 3] {
    if roll.is_finite() && roll != 0. {
        let (s, c) = roll.sin_cos();
        // OpenXR +Z roll lifts the right eye. The title stores right, forward,
        // up and position as rows. Preserve row tags and the world sector.
        let (right, up) = (frame[0], frame[2]);
        for i in 0..3 {
            frame[0][i] = c * right[i] + s * up[i];
            frame[2][i] = c * up[i] - s * right[i];
        }
    }
    let delta = std::array::from_fn(|i| frame[0][i] * shift_m);
    for i in 0..3 {
        frame[3][i] += delta[i];
    }
    delta
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: [[f32; 4]; 4] = [
        [1., 0., 0., 11.],
        [0., 1., 0., 12.],
        [0., 0., 1., 13.],
        [0.2, 0.3, 1.4, 14.],
    ];
    fn dot(v: [f32; 3], axis: [f32; 4]) -> f32 {
        (0..3).map(|i| v[i] * axis[i]).sum()
    }
    #[test]
    fn geometric_eyes_remain_rectified_at_every_tilt() {
        for pitch in [-0.8_f32, 0., 0.7] {
            let (s, c) = pitch.sin_cos();
            let mut center = BASE;
            center[1] = [0., c, s, 12.];
            center[2] = [0., -s, c, 13.];
            for deg in [-90_f32, -45., -30., 0., 30., 45., 90.] {
                let roll = deg.to_radians();
                let mut left = center;
                let mut right = center;
                let dl = apply(&mut left, roll, -0.034);
                let dr = apply(&mut right, roll, 0.034);
                let sep = std::array::from_fn(|i| right[3][i] - left[3][i]);
                assert!((dot(sep, center[2]) - 0.068 * roll.sin()).abs() < 1e-6);
                assert!((dot(sep, left[0]) - 0.068).abs() < 1e-6);
                assert!(dot(sep, left[1]).abs() < 1e-6);
                assert!(dot(sep, left[2]).abs() < 1e-6);
                assert_eq!(left[..3], right[..3]);
                assert_eq!(left[1], center[1]);
                for i in 0..3 {
                    assert_eq!(dl[i], -dr[i]);
                    assert!(((left[3][i] + right[3][i]) * 0.5 - center[3][i]).abs() < 1e-6);
                }
                for i in 0..4 {
                    assert_eq!(left[i][3], center[i][3]);
                }
            }
        }
    }
    #[test]
    fn off_axis_landmarks_have_equal_vertical_coordinates() {
        let mut l = BASE;
        let mut r = BASE;
        let roll = 30_f32.to_radians();
        apply(&mut l, roll, -0.034);
        apply(&mut r, roll, 0.034);
        for z in [0.4_f32, 1., 3., 100.] {
            let point = [0.26, 0.3 + z, 1.49];
            let y = |eye: [[f32; 4]; 4]| {
                let ray = std::array::from_fn(|i| point[i] - eye[3][i]);
                dot(ray, eye[2]) / dot(ray, eye[1])
            };
            assert!((y(l) - y(r)).abs() < 1e-6);
            // Old path: roll the view, but leave the centres on the level axis.
            let (mut old_l, mut old_r) = (l, r);
            old_l[3] = [0.166, 0.3, 1.4, 14.];
            old_r[3] = [0.234, 0.3, 1.4, 14.];
            assert!(((y(old_l) - y(old_r)).abs() * z - 0.034).abs() < 1e-6);
        }
    }
    #[test]
    fn zero_or_invalid_roll_preserves_level_camera() {
        for angle in [0., f32::NAN, f32::INFINITY] {
            let mut camera = BASE;
            assert_eq!(apply(&mut camera, angle, 0.034), [0.034, 0., 0.]);
            assert_eq!(camera[..3], BASE[..3]);
        }
    }
}
