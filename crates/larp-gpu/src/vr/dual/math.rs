// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
#[derive(Clone, Copy)]
pub struct Fovf {
    pub angle_left: f32,
    pub angle_right: f32,
    pub angle_up: f32,
    pub angle_down: f32,
}
#[derive(Clone, Copy)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
pub struct EngineProjectionParams {
    pub vfov_deg: f32,
    pub aspect: f32,
    pub shift_x: f32,
    pub shift_y: f32,
}
pub fn fov_to_engine_params(fov: &Fovf) -> EngineProjectionParams {
    let l = fov.angle_left.tan();
    let r = fov.angle_right.tan();
    let u = fov.angle_up.tan();
    let d = fov.angle_down.tan();
    let h = (r - l).max(1e-5);
    let v = (u - d).max(1e-5);
    EngineProjectionParams {
        vfov_deg: 2.0 * (0.5 * v).atan().to_degrees(),
        aspect: h / v,
        shift_x: (r + l) / h,
        shift_y: (u + d) / v,
    }
}
pub fn asymmetric_proj_preserving_depth_and_jitter(
    orig_proj: &[[f32; 4]; 4],
    fov: &Fovf,
    jitter_ndc: [f32; 2],
) -> [[f32; 4]; 4] {
    let l = fov.angle_left.tan();
    let r = fov.angle_right.tan();
    let u = fov.angle_up.tan();
    let d = fov.angle_down.tan();
    let w = (r - l).max(1e-5);
    let h = (u - d).max(1e-5);
    let sx = 2.0 / w;
    let sy = 2.0 / h;
    let m20 = (r + l) / w;
    let m21 = (u + d) / h;
    let mut p = *orig_proj;
    p[0][0] = sx;
    p[0][1] = 0.0;
    p[0][2] = 0.0;
    p[0][3] = 0.0;
    p[1][0] = 0.0;
    p[1][1] = sy;
    p[1][2] = 0.0;
    p[1][3] = 0.0;
    p[2][0] = m20 + jitter_ndc[0];
    p[2][1] = m21 + jitter_ndc[1];
    p
}
