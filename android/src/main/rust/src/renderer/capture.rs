//! Screenshots written from the read-back frame; the built-in cursor arrow


/// Write a read-back frame (GL rows bottom-up) as `hardware_bridge::SCREENSHOT_PATH` (top-down,
/// after a width/height header) and tell the shell it is there.
pub(super) fn write_screenshot(w: u32, h: u32, gl_rows: &[u8]) {
    let stride = w as usize * 4;
    let mut out = Vec::with_capacity(8 + gl_rows.len());
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    for row in gl_rows.chunks_exact(stride).rev() {
        out.extend_from_slice(row);
    }
    let path = crate::hardware_bridge::SCREENSHOT_PATH;
    let tmp = format!("{path}.tmp");
    if std::fs::write(&tmp, &out).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        log::info!("screenshot {w}x{h} written");
        crate::hardware_bridge::send_gesture("screenshot_ready");
    } else {
        log::warn!("screenshot could not be written");
    }
}

/// A classic arrow cursor (white, dark outline, soft shadow), `px`×`px` RGBA, tip at (1, 1)
pub(super) fn arrow_rgba(px: i32) -> Vec<u8> {
    // the outline in a 24-unit box
    const P: [(f64, f64); 7] = [(1.0, 1.0), (1.0, 18.5), (5.2, 14.6), (8.3, 21.4), (11.0, 20.2), (8.0, 13.6), (13.6, 13.6)];
    let u = px as f64 / 24.0;
    let pts: Vec<(f64, f64)> = P.iter().map(|(x, y)| (x * u, y * u)).collect();
    let inside = |x: f64, y: f64, pts: &[(f64, f64)]| {
        let mut c = false;
        let n = pts.len();
        for i in 0..n {
            let (xi, yi) = pts[i];
            let (xj, yj) = pts[(i + n - 1) % n];
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                c = !c;
            }
        }
        c
    };
    let edge_dist = |x: f64, y: f64, pts: &[(f64, f64)]| {
        let n = pts.len();
        let mut d = f64::MAX;
        for i in 0..n {
            let (ax, ay) = pts[i];
            let (bx, by) = pts[(i + 1) % n];
            let (vx, vy) = (bx - ax, by - ay);
            let t = (((x - ax) * vx + (y - ay) * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
            let (dx, dy) = (x - ax - t * vx, y - ay - t * vy);
            d = d.min((dx * dx + dy * dy).sqrt());
        }
        d
    };
    let outline = 1.25 * u;
    let mut out = vec![0u8; (px * px * 4) as usize];
    const SS: i32 = 4;
    for py in 0..px {
        for pxx in 0..px {
            let (mut fill, mut line, mut shadow) = (0.0, 0.0, 0.0);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = pxx as f64 + (sx as f64 + 0.5) / SS as f64;
                    let y = py as f64 + (sy as f64 + 0.5) / SS as f64;
                    let ins = inside(x, y, &pts);
                    let d = edge_dist(x, y, &pts);
                    if ins && d > outline {
                        fill += 1.0;
                    } else if ins || d <= outline * 0.5 {
                        line += 1.0;
                    } else if inside(x - 1.2 * u, y - 1.6 * u, &pts) {
                        shadow += 1.0;
                    }
                }
            }
            let n = (SS * SS) as f64;
            let (f, l, sh) = (fill / n, line / n, shadow / n * 0.28);
            let a = (f + l + sh).min(1.0);
            // premultiplied: white fill, near-black outline, black shadow
            let v = (f * 255.0 + l * 30.0).min(255.0) as u8;
            let i = ((py * px + pxx) * 4) as usize;
            out[i] = v;
            out[i + 1] = v;
            out[i + 2] = v;
            out[i + 3] = (a * 255.0) as u8;
        }
    }
    out
}
