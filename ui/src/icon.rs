// SPDX-License-Identifier: GPL-3.0-or-later

//! The program's icon: a gamepad with a blade across it and vibration marks at its sides, on a
//! red sun. Drawn here from simple shapes, so no picture file is needed; used by the window and,
//! through build.rs, by the program file. Coordinates run from -1 to 1, y pointing down.

type P = (f32, f32);

fn len(p: P) -> f32 {
    (p.0 * p.0 + p.1 * p.1).sqrt()
}

/// Distance to a box with rounded corners.
fn rbox(p: P, c: P, half: P, r: f32) -> f32 {
    let (x, y) = ((p.0 - c.0).abs() - half.0 + r, (p.1 - c.1).abs() - half.1 + r);
    len((x.max(0.0), y.max(0.0))) + x.max(y).min(0.0) - r
}

/// Distance to a thick line that gets thicker or thinner from `a` to `b`.
fn line(p: P, a: P, b: P, ra: f32, rb: f32) -> f32 {
    let (d, q) = ((b.0 - a.0, b.1 - a.1), (p.0 - a.0, p.1 - a.1));
    let t = ((q.0 * d.0 + q.1 * d.1) / (d.0 * d.0 + d.1 * d.1)).clamp(0.0, 1.0);
    len((q.0 - d.0 * t, q.1 - d.1 * t)) - (ra + (rb - ra) * t)
}

/// Smooth union, so the grips flow into the body.
fn blend(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h - k * h * (1.0 - h)
}

fn gamepad(p: P) -> f32 {
    let q = (p.0.abs(), p.1);
    let body = rbox(q, (0.0, -0.02), (0.54, 0.25), 0.20);
    let grip = line(q, (0.46, 0.0), (0.585, 0.42), 0.225, 0.14);
    blend(body, grip, 0.10)
}

/// Along the blade: 0 at the pommel, 1 at the tip, and the distance to its slightly curved axis.
fn along(p: P) -> (f32, f32) {
    let (a, b): (P, P) = ((-0.66, 0.70), (0.70, -0.66));
    let (d, q) = ((b.0 - a.0, b.1 - a.1), (p.0 - a.0, p.1 - a.1));
    let n = len(d);
    let t = (q.0 * d.0 + q.1 * d.1) / (n * n);
    let side = (q.0 * -d.1 + q.1 * d.0) / n;
    (t, -(side + 0.08 * (1.0 - (2.0 * t - 1.0) * (2.0 * t - 1.0)).max(0.0) - 0.035))
}

const SUN: [u32; 3] = [190, 38, 38];
const PALE: [u32; 3] = [250, 246, 238];
const STEEL: [u32; 3] = [226, 232, 240];
const DARK: [u32; 3] = [34, 32, 38];
const GOLD: [u32; 3] = [232, 184, 84];

/// Colour at a point; `None` = outside. `fine` draws what only larger sizes can show.
fn colour(p: P, fine: bool) -> Option<[u32; 3]> {
    if len(p) > 0.985 {
        return None;
    }
    let (t, s) = along(p);
    // The blade first: it lies on top. A red gap around it keeps it apart from the gamepad.
    let (wide, gap) = if fine { (0.052, 0.045) } else { (0.085, 0.085) };
    let tip = ((1.0 - t) / 0.14).clamp(0.0, 1.0).sqrt();
    let on = |w: f32, from: f32, to: f32| t > from && t < to && s.abs() < w;
    if fine {
        if on(0.125, 0.268, 0.302) {
            return Some(GOLD);
        }
        if on(0.056, 0.0, 0.268) {
            // Wrapped handle.
            return Some(if ((t * 26.0 + s * 9.0).fract() < 0.22) ^ ((t * 26.0 - s * 9.0 + 9.0).fract() < 0.22) { GOLD } else { DARK });
        }
    } else if on(wide, 0.0, 0.27) {
        return Some(DARK);
    }
    if on(wide * tip, 0.27, 1.0) {
        return Some(if s > 0.012 && fine { PALE } else { STEEL });
    }
    let near = t > -0.03 && t < 1.04 && s.abs() < wide * tip.max(0.5) + gap;
    if near || (fine && on(0.125 + gap, 0.23, 0.34)) {
        return Some(SUN);
    }
    let g = gamepad(p);
    if g < 0.0 {
        if fine {
            let (d, f) = ((p.0 + 0.39, p.1 + 0.03), (p.0 - 0.40, p.1 + 0.03));
            let cross = (d.0.abs() < 0.038 && d.1.abs() < 0.11) || (d.1.abs() < 0.038 && d.0.abs() < 0.11);
            let face = [(0.0, -0.085), (0.0, 0.085), (-0.085, 0.0), (0.085, 0.0)].iter().any(|c| len((f.0 - c.0, f.1 - c.1)) < 0.034);
            let stick = [-0.20f32, 0.20].iter().any(|x| len((p.0 - x, p.1 - 0.12)) < 0.075);
            if cross || face || stick {
                return Some(DARK);
            }
        }
        return Some(PALE);
    }
    // Vibration marks at both sides.
    let q = (p.0.abs(), p.1 - 0.10);
    let (r, a) = (len(q), q.1.atan2(q.0).abs());
    if fine && ((r - 0.905).abs() < 0.024 && a < 0.30 || (r - 0.825).abs() < 0.024 && a < 0.20) && g > 0.03 {
        return Some(PALE);
    }
    Some(SUN)
}

/// `n` x `n` pixels, RGBA, top row first.
pub fn rgba(n: u32) -> Vec<u8> {
    // Averages 6 x 6 points per pixel, or the small sizes look ragged.
    const S: u32 = 6;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (mut sum, mut hit) = ([0u32; 3], 0u32);
            for k in 0..S * S {
                let at = |v: u32, i: u32| (v as f32 + (i as f32 + 0.5) / S as f32) / n as f32 * 2.0 - 1.0;
                if let Some(c) = colour((at(x, k % S), at(y, k / S)), n >= 32) {
                    hit += 1;
                    (0..3).for_each(|i| sum[i] += c[i]);
                }
            }
            out.extend(sum.map(|v| if hit == 0 { 0 } else { (v / hit) as u8 }));
            out.push((hit * 255 / (S * S)) as u8);
        }
    }
    out
}
