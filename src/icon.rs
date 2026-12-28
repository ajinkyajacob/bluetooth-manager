//! Programmatically drawn app / tray icon (32x32 RGBA, Bluetooth rune on a
//! blue rounded square). Avoids shipping binary `.ico`/`.png` assets.

/// Generate an RGBA icon buffer of `size` x `size` pixels.
pub fn bluetooth_icon_rgba(size: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let bg = (0x15u8, 0x65u8, 0xC0u8); // blue 700
    let bg_light = (0x42u8, 0xA5u8, 0xF5u8); // blue 400
    let fg = (0xF5u8, 0xFAu8, 0xFFu8);

    // Rune segments in a 32x32 virtual space.
    let segments: [((f32, f32), (f32, f32)); 5] = [
        ((21.0, 4.0), (21.0, 28.0)), // vertical spine
        ((21.0, 4.0), (8.0, 15.0)),  // top diagonal to left
        ((21.0, 28.0), (8.0, 17.0)), // bottom diagonal to left
        ((21.0, 4.0), (28.0, 11.0)), // top-right hook
        ((21.0, 28.0), (28.0, 21.0)), // bottom-right hook
    ];

    let mut inside_runes = vec![false; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            // Map pixel center to 32-space coordinates.
            let px = (x as f32 + 0.5) * 32.0 / size as f32;
            let py = (y as f32 + 0.5) * 32.0 / size as f32;
            let mut best = f32::MAX;
            for ((ax, ay), (bx, by)) in segments {
                let d = dist_to_segment(px, py, ax, ay, bx, by);
                if d < best {
                    best = d;
                }
            }
            if best <= 1.15 {
                inside_runes[(y * size + x) as usize] = true;
            }
        }
    }

    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) * 32.0 / size as f32;
            let py = (y as f32 + 0.5) * 32.0 / size as f32;
            let idx = ((y * size + x) * 4) as usize;

            // Rounded square mask with anti-aliased edge.
            let radius = 6.0f32;
            let cx = px.clamp(radius, 32.0 - radius);
            let cy = py.clamp(radius, 32.0 - radius);
            let outside = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let mask = (1.0 - (outside - (radius - 0.5))).clamp(0.0, 1.0);
            if mask <= 0.0 {
                continue;
            }
            // Subtle vertical gradient background.
            let t = (py / 32.0).clamp(0.0, 1.0);
            let mut color = (
                lerp(bg_light.0 as f32, bg.0 as f32, t),
                lerp(bg_light.1 as f32, bg.1 as f32, t),
                lerp(bg_light.2 as f32, bg.2 as f32, t),
            );
            if inside_runes[(y * size + x) as usize] {
                color = (fg.0 as f32, fg.1 as f32, fg.2 as f32);
            }
            buf[idx] = color.0.round().clamp(0.0, 255.0) as u8;
            buf[idx + 1] = color.1.round().clamp(0.0, 255.0) as u8;
            buf[idx + 2] = color.2.round().clamp(0.0, 255.0) as u8;
            buf[idx + 3] = (mask * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    buf
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let apx = px - ax;
    let apy = py - ay;
    let len2 = abx * abx + aby * aby;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        ((apx * abx + apy * aby) / len2).clamp(0.0, 1.0)
    };
    let qx = ax + abx * t;
    let qy = ay + aby * t;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_rgba_and_non_empty() {
        let rgba = bluetooth_icon_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Center pixel should be opaque (blue background or white rune).
        let center = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(rgba[center + 3], 255);
        // Corner pixels are transparent (rounded square).
        assert_eq!(rgba[3], 0);
        // Some pixels are visible.
        assert!(rgba.chunks(4).any(|p| p[3] > 0));
    }

    #[test]
    fn icon_works_at_tray_resolution() {
        let rgba = bluetooth_icon_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
    }
}
