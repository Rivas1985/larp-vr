// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
use super::math::Vec3;
pub fn decode_rage_sector_pos(raw_pos_bytes: [u8; 16]) -> Vec3 {
    let x_off = f32::from_le_bytes([
        raw_pos_bytes[0],
        raw_pos_bytes[1],
        raw_pos_bytes[2],
        raw_pos_bytes[3],
    ]);
    let y_off = f32::from_le_bytes([
        raw_pos_bytes[4],
        raw_pos_bytes[5],
        raw_pos_bytes[6],
        raw_pos_bytes[7],
    ]);
    let z_world = f32::from_le_bytes([
        raw_pos_bytes[8],
        raw_pos_bytes[9],
        raw_pos_bytes[10],
        raw_pos_bytes[11],
    ]);
    let sector_x = i16::from_le_bytes([raw_pos_bytes[12], raw_pos_bytes[13]]) as f32;
    let sector_y = i16::from_le_bytes([raw_pos_bytes[14], raw_pos_bytes[15]]) as f32;
    Vec3 {
        x: x_off + sector_x * 32.0,
        y: y_off + sector_y * 32.0,
        z: z_world,
    }
}
pub fn encode_rage_sector_pos(p: Vec3) -> [u8; 16] {
    let sx = (p.x / 32.0).floor().clamp(-32768.0, 32767.0) as i16;
    let sy = (p.y / 32.0).floor().clamp(-32768.0, 32767.0) as i16;
    let fx = p.x - (sx as f32) * 32.0;
    let fy = p.y - (sy as f32) * 32.0;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&fx.to_le_bytes());
    out[4..8].copy_from_slice(&fy.to_le_bytes());
    out[8..12].copy_from_slice(&p.z.to_le_bytes());
    out[12..14].copy_from_slice(&sx.to_le_bytes());
    out[14..16].copy_from_slice(&sy.to_le_bytes());
    out
}
