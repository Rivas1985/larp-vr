//! Match the title's three-tick reticle, independent of the RGB channel order.
//! Coordinates in a 192x192 *UI* crop, before the scene is composited.
pub const N: usize = 192;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Clear,
    Reticle,
    Other,
}
#[derive(Clone, Copy)]
struct Bar {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
pub fn detect(rgba: &[u8]) -> Mark {
    if rgba.len() != 4 * N * N {
        return Mark::Other;
    }
    let mut mask = [0u8; N * N];
    let mut count = 0;
    for (m, px) in mask.iter_mut().zip(rgba.chunks_exact(4)) {
        if px[3] >= 32 {
            *m = 1;
            count += 1;
        }
    }
    if count == 0 {
        return Mark::Clear;
    }
    if !(30..=1300).contains(&count) {
        return Mark::Other;
    }
    // Only three isolated, filled bars. Reject wheels, text, dots and extra arms.
    let mut bars = [Bar {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }; 3];
    let mut n = 0;
    let mut todo = [0usize; 512];
    for i in 0..mask.len() {
        if mask[i] == 0 {
            continue;
        }
        if n == 3 {
            return Mark::Other;
        }
        let (mut x0, mut x1, mut y0, mut y1) = (N, 0, N, 0);
        let mut area = 0;
        let mut light = 0;
        todo[0] = i;
        mask[i] = 0;
        let mut len = 1;
        while len > 0 {
            len -= 1;
            let j = todo[len];
            let (x, y) = (j % N, j / N);
            if x == 0 || x == N - 1 || y == 0 || y == N - 1 {
                return Mark::Other;
            }
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
            area += 1;
            if area > 480 {
                return Mark::Other;
            }
            if rgba[4 * j..4 * j + 3].iter().any(|&v| v > 60) {
                light += 1;
            }
            for k in [j - 1, j + 1, j - N, j + N] {
                if mask[k] != 0 {
                    if len == todo.len() {
                        return Mark::Other;
                    }
                    todo[len] = k;
                    len += 1;
                    mask[k] = 0;
                }
            }
        }
        let (w, h) = (x1 + 1 - x0, y1 + 1 - y0);
        if light * 6 < area || area * 3 < w * h * 2 {
            return Mark::Other;
        }
        // Twice the pixel-centre coordinates relative to the UI centre.
        bars[n] = Bar {
            x: (x0 + x1 + 1) as i32 - N as i32,
            y: (y0 + y1 + 1) as i32 - N as i32,
            w: w as i32,
            h: h as i32,
        };
        n += 1;
    }
    if n != 3 {
        return Mark::Other;
    }
    bars.sort_unstable_by_key(|r| r.x);
    let [l, b, r] = bars;
    let horizontal = |v: Bar| (6..=30).contains(&v.w) && (2..=10).contains(&v.h) && v.w >= 2 * v.h;
    let radius = (r.x - l.x) / 2;
    if horizontal(l)
        && horizontal(r)
        && horizontal(Bar {
            w: b.h,
            h: b.w,
            ..b
        })
        && (l.w - r.w).abs() <= 3
        && (l.w - b.h).abs() <= 3
        && (l.h - r.h).abs() <= 2
        && (l.h - b.w).abs() <= 2
        && b.x.abs() <= 28
        && l.y.abs() <= 28
        && (l.y - r.y).abs() <= 3
        && (l.x + r.x - 2 * b.x).abs() <= 6
        && radius >= l.w
        && (b.y - l.y - radius).abs() <= 5
    {
        Mark::Reticle
    } else {
        Mark::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_three_bar_reticle_activates_vehicle_aim() {
        let mut tile = vec![0; N * N * 4];
        assert_eq!(detect(&tile), Mark::Clear);
        let bar = |tile: &mut [u8], x, y, w, h| {
            for j in y..y + h {
                for i in x..x + w {
                    let k: usize = (j * N + i) * 4;
                    tile[k..k + 4].copy_from_slice(&[255, 128, 0, 255]);
                }
            }
        };
        bar(&mut tile, 79, 94, 13, 4);
        bar(&mut tile, 100, 94, 13, 4);
        assert_eq!(detect(&tile), Mark::Other);
        bar(&mut tile, 94, 100, 4, 13);
        assert_eq!(detect(&tile), Mark::Reticle);
        bar(&mut tile, 94, 79, 4, 13);
        assert_eq!(detect(&tile), Mark::Other);
        assert_eq!(detect(&tile[4..]), Mark::Other);
    }
}
