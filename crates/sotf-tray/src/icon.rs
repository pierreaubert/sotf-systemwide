#![cfg_attr(
    not(any(target_os = "linux", target_os = "windows", test)),
    allow(dead_code)
)]

//! Procedural 32x32 tray icon generator for Linux (`ksni` ARGB32) and Windows (`tray-icon` RGBA32).
//!
//! Avoids external image decoding dependencies while rendering a crisp circular
//! audio-bar emblem tinted by live daemon status.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatusTone {
    Active,
    Warning,
    Offline,
}

pub const ICON_SIZE: u32 = 32;

/// Generate a 32x32 RGBA pixel buffer (4 bytes per pixel).
pub fn render_rgba(tone: TrayStatusTone) -> Vec<u8> {
    let mut buf = vec![0_u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
    let (accent_r, accent_g, accent_b) = match tone {
        TrayStatusTone::Active => (52_u8, 211_u8, 153_u8),  // emerald
        TrayStatusTone::Warning => (251_u8, 191_u8, 36_u8), // amber
        TrayStatusTone::Offline => (148_u8, 163_u8, 184_u8), // slate
    };
    let (bg_r, bg_g, bg_b) = (24_u8, 28_u8, 36_u8);

    let cx = 15.5_f32;
    let cy = 15.5_f32;
    let outer_r = 14.5_f32;
    let ring_r = 12.6_f32;

    // 5 vertical equalizer bars inside the circular badge.
    let bars: [(u32, u32, u32, u32); 5] = [
        (7, 9, 13, 21),
        (11, 13, 9, 23),
        (15, 17, 6, 25),
        (19, 21, 10, 22),
        (23, 25, 14, 20),
    ];

    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * ICON_SIZE + x) * 4) as usize;

            if dist > outer_r {
                continue;
            }

            let in_bar = bars
                .iter()
                .any(|&(x0, x1, y0, y1)| x >= x0 && x <= x1 && y >= y0 && y <= y1);

            let (r, g, b, a) = if in_bar {
                (accent_r, accent_g, accent_b, 255)
            } else if dist >= ring_r {
                (accent_r, accent_g, accent_b, 220)
            } else {
                (bg_r, bg_g, bg_b, 245)
            };

            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    }
    buf
}

/// Convert RGBA32 to big-endian ARGB32 network byte order required by `org.kde.StatusNotifierItem`.
#[cfg(any(target_os = "linux", test))]
pub fn render_argb32(tone: TrayStatusTone) -> Vec<u8> {
    let rgba = render_rgba(tone);
    let mut argb = Vec::with_capacity(rgba.len());
    let (chunks, _) = rgba.as_chunks::<4>();
    for px in chunks {
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    argb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_expected_icon_dimensions() {
        let rgba = render_rgba(TrayStatusTone::Active);
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        let argb = render_argb32(TrayStatusTone::Warning);
        assert_eq!(argb.len(), rgba.len());
        let offline = render_rgba(TrayStatusTone::Offline);
        assert_eq!(offline.len(), rgba.len());
        // Corner pixel outside the circular badge must remain transparent.
        assert_eq!(rgba[3], 0);
        assert_eq!(argb[0], 0);
    }
}
