//! Tray icons drawn in code (no asset files): a coloured disc, plus a small blue badge in the
//! corner while approval requests are waiting.

use crate::tray_model::IconKind;

/// Icon edge length in pixels.
pub const SIZE: u32 = 32;

const SIZE_F: f32 = SIZE as f32;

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
    let mut buf = vec![0u8; (SIZE * SIZE * 4) as usize];
    let center = SIZE_F / 2.0;
    let rgb = color(kind);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let index = ((y * SIZE + x) * 4) as usize;
            paint(&mut buf, index, rgb, coverage(px, py, center, center, 14.0));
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
    fn centre_has_the_status_colour_and_corner_is_transparent() {
        for (kind, rgb) in [
            (IconKind::Connected, [34, 197, 94]),
            (IconKind::Stopped, [128, 128, 128]),
            (IconKind::Starting, [245, 158, 11]),
            (IconKind::Error, [220, 53, 69]),
        ] {
            let buf = render(kind, false);
            assert_eq!(
                pixel(&buf, 16, 16),
                [rgb[0], rgb[1], rgb[2], 255],
                "{kind:?}"
            );
            assert_eq!(pixel(&buf, 0, 0)[3], 0, "{kind:?}");
        }
    }

    #[test]
    fn badge_only_appears_when_requested() {
        let plain = render(IconKind::Connected, false);
        let badged = render(IconKind::Connected, true);
        assert_ne!(plain, badged);
        // Badge centre is blue; without the badge it is outside the disc.
        assert_eq!(pixel(&badged, 23, 8), [37, 99, 235, 255]);
        assert_eq!(pixel(&plain, 28, 3)[3], 0);
        // The disc centre is untouched by the badge.
        assert_eq!(pixel(&badged, 16, 16), pixel(&plain, 16, 16));
    }
}
