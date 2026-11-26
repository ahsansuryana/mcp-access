//! Tray icons: the app logo (`assets/tray-logo-32.rgba`, made by `scripts/make-icons.py`) with a
//! coloured status dot in the bottom-right corner, plus a small blue badge in the top-right
//! corner while approval requests are waiting. The dot and badge are drawn in code.

use crate::tray_model::IconKind;

/// Icon edge length in pixels.
pub const SIZE: u32 = 32;

const SIZE_F: f32 = SIZE as f32;

/// The logo on a transparent background, straight-alpha RGBA, `SIZE` x `SIZE`.
static LOGO: &[u8; (SIZE * SIZE * 4) as usize] = include_bytes!("../../assets/tray-logo-32.rgba");

/// Centre of the status dot (pixels), and the radii of its white ring and coloured disc.
const DOT_CENTER: f32 = SIZE_F - 8.0;
const DOT_RING: f32 = 7.5;
const DOT_DISC: f32 = 5.5;

fn color(kind: IconKind) -> [u8; 3] {
    match kind {
        IconKind::Connected => [34, 197, 94],
        IconKind::Stopped => [128, 128, 128],
        IconKind::Starting => [245, 158, 11],
        IconKind::Error => [220, 53, 69],
    }
}

/// Coverage (0..=1) of a disc of `radius` centred at `(cx, cy)` over the pixel centre `(x, y)`,
/// with a one-pixel soft edge.
fn coverage(x: f32, y: f32, cx: f32, cy: f32, radius: f32) -> f32 {
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    (radius + 0.5 - d).clamp(0.0, 1.0)
}

/// Blend `rgb` with `alpha` over the pixel at `index` (straight alpha, RGBA bytes).
fn paint(buf: &mut [u8], index: usize, rgb: [u8; 3], alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let Some(px) = buf.get_mut(index..index + 4) else {
        return;
    };
    let old_a = f32::from(px[3]) / 255.0;
    let out_a = alpha + old_a * (1.0 - alpha);
    for (i, channel) in rgb.iter().enumerate() {
        let old = f32::from(px[i]);
        let blended = if out_a > 0.0 {
            (f32::from(*channel) * alpha + old * old_a * (1.0 - alpha)) / out_a
        } else {
            0.0
        };
        px[i] = blended.round().clamp(0.0, 255.0) as u8;
    }
    px[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// RGBA pixels (`SIZE` x `SIZE`) for a status colour, with the pending badge when asked.
pub fn render(kind: IconKind, badge: bool) -> Vec<u8> {
    let mut buf = LOGO.to_vec();
    let rgb = color(kind);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let index = ((y * SIZE + x) * 4) as usize;
            paint(
                &mut buf,
                index,
                [255, 255, 255],
                coverage(px, py, DOT_CENTER, DOT_CENTER, DOT_RING),
            );
            paint(
                &mut buf,
                index,
                rgb,
                coverage(px, py, DOT_CENTER, DOT_CENTER, DOT_DISC),
            );
            if badge {
                let (bx, by) = (SIZE_F - 8.5, 8.5);
                paint(
                    &mut buf,
                    index,
                    [255, 255, 255],
                    coverage(px, py, bx, by, 8.0),
                );
                paint(
                    &mut buf,
                    index,
                    [37, 99, 235],
                    coverage(px, py, bx, by, 6.0),
                );
            }
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(buf: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SIZE + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn buffer_has_the_right_size() {
        assert_eq!(
            render(IconKind::Stopped, false).len(),
            (SIZE * SIZE * 4) as usize
        );
    }

    #[test]
    fn logo_is_drawn_and_corners_stay_transparent() {
        let buf = render(IconKind::Stopped, false);
        let opaque = buf.chunks_exact(4).filter(|px| px[3] > 200).count();
        assert!(
            opaque > 300,
            "only {opaque} opaque pixels; is the logo embedded?"
        );
        assert_eq!(pixel(&buf, 0, 0)[3], 0);
        assert_eq!(pixel(&buf, SIZE - 1, 0)[3], 0);
    }

    #[test]
    fn status_dot_has_the_status_colour() {
        let dot = DOT_CENTER as u32;
        for (kind, rgb) in [
            (IconKind::Connected, [34, 197, 94]),
            (IconKind::Stopped, [128, 128, 128]),
            (IconKind::Starting, [245, 158, 11]),
            (IconKind::Error, [220, 53, 69]),
        ] {
            let buf = render(kind, false);
            assert_eq!(
                pixel(&buf, dot, dot),
                [rgb[0], rgb[1], rgb[2], 255],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn badge_only_appears_when_requested() {
        let dot = DOT_CENTER as u32;
        let plain = render(IconKind::Connected, false);
        let badged = render(IconKind::Connected, true);
        assert_ne!(plain, badged);
        // Badge centre is blue; without the badge it is not.
        assert_eq!(pixel(&badged, 23, 8), [37, 99, 235, 255]);
        assert_ne!(pixel(&plain, 23, 8), [37, 99, 235, 255]);
        // The status dot is untouched by the badge.
        assert_eq!(pixel(&badged, dot, dot), pixel(&plain, dot, dot));
    }
}
