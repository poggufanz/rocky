//! 32x32 RGBA system tray icon: embedded Rocky mark + anti-aliased bottom-right
//! status indicator dot with a transparent cutout ring.

use std::sync::{Arc, OnceLock};

use gpui_tray::Icon;
use image::imageops::{self, FilterType};
use image::{ImageFormat, RgbaImage};
use rocky_proto::pipe::Status;

/// Canvas width and height in pixels. 32x32 downsamples cleanly for 100% (16px),
/// 125% (20px), 150% (24px), and 200% (32px) Windows tray DPI scales.
pub const TRAY_ICON_SIZE: u32 = 32;

const ROCKY_MARK_PNG: &[u8] = include_bytes!("../assets/rocky-mark.png");

/// Size and top-left offset of the cropped Rocky mark inside the 32x32 canvas,
/// framed slightly up-left so the `r` mark stays prominent beside the badge.
const LOGO_SIZE: u32 = 29;
const LOGO_OFFSET_X: u32 = 1;
const LOGO_OFFSET_Y: u32 = 1;

/// Bottom-right status indicator geometry on the 32x32 canvas.
const DOT_CENTER_X: f32 = 24.5;
const DOT_CENTER_Y: f32 = 24.5;
const DOT_RADIUS: f32 = 6.0;
const CUTOUT_HALO: f32 = 2.0;
const CUTOUT_RADIUS: f32 = DOT_RADIUS + CUTOUT_HALO;

/// Status badge RGB color per aggregate status.
/// `Idle` and `Ended` return `None` to show the clean Rocky mark without a badge.
pub(crate) fn status_badge_color(status: Status) -> Option<[u8; 3]> {
    match status {
        Status::Working => Some([0x2F, 0x8A, 0xF5]), // vivid blue (#2F8AF5)
        Status::Failed => Some([0xEF, 0x44, 0x44]),  // vivid crimson red (#EF4444)
        Status::NeedsYou => Some([0xFA, 0xCC, 0x15]), // luminous yellow (#FACC15)
        Status::Done => Some([0x22, 0xC5, 0x5E]),    // vivid emerald green (#22C55E)
        Status::Idle | Status::Ended => None,
    }
}

struct CachedTrayIcon {
    rgba: Arc<[u8]>,
    icon: Icon,
}

struct TrayIconCache {
    working: CachedTrayIcon,
    needs_you: CachedTrayIcon,
    failed: CachedTrayIcon,
    done: CachedTrayIcon,
    idle: CachedTrayIcon,
}

impl TrayIconCache {
    fn build() -> Self {
        let base = render_base_logo();
        let make = |status: Status| {
            let rgba: Arc<[u8]> = composite_badge(&base, status_badge_color(status)).into();
            let icon = Icon::from_rgba(Arc::clone(&rgba), TRAY_ICON_SIZE, TRAY_ICON_SIZE)
                .build()
                .expect("32x32 RGBA is a valid tray icon");
            CachedTrayIcon { rgba, icon }
        };
        Self {
            working: make(Status::Working),
            needs_you: make(Status::NeedsYou),
            failed: make(Status::Failed),
            done: make(Status::Done),
            idle: make(Status::Idle),
        }
    }

    fn get(&self, status: Status) -> &CachedTrayIcon {
        match status {
            Status::Working => &self.working,
            Status::NeedsYou => &self.needs_you,
            Status::Failed => &self.failed,
            Status::Done => &self.done,
            Status::Idle | Status::Ended => &self.idle,
        }
    }
}

fn cache() -> &'static TrayIconCache {
    static CACHE: OnceLock<TrayIconCache> = OnceLock::new();
    CACHE.get_or_init(TrayIconCache::build)
}

/// Cached 32x32 tray icon for the given aggregate status.
pub fn tray_icon(status: Status) -> Icon {
    cache().get(status).icon.clone()
}

/// Cached 32x32 straight-alpha RGBA8 bytes for the given aggregate status.
pub fn tray_icon_rgba(status: Status) -> &'static [u8] {
    &cache().get(status).rgba
}

/// Decodes the embedded Rocky mark, frames its opaque content cleanly in a
/// square, downsamples with premultiplied-alpha Lanczos3, and blits it onto a
/// 32x32 transparent RGBA canvas slightly offset up-left.
fn render_base_logo() -> Vec<u8> {
    let decoded = image::load_from_memory_with_format(ROCKY_MARK_PNG, ImageFormat::Png)
        .expect("embedded assets/rocky-mark.png must decode")
        .to_rgba8();
    let framed = crop_content_square(&decoded);
    let scaled = resize_premultiplied(&framed, LOGO_SIZE);

    let mut canvas = vec![0u8; (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize];
    for y in 0..LOGO_SIZE {
        for x in 0..LOGO_SIZE {
            let dst_x = x + LOGO_OFFSET_X;
            let dst_y = y + LOGO_OFFSET_Y;
            let dst_i = ((dst_y * TRAY_ICON_SIZE + dst_x) * 4) as usize;
            let px = scaled.get_pixel(x, y).0;
            canvas[dst_i..dst_i + 4].copy_from_slice(&px);
        }
    }
    canvas
}

/// Extracts the tight square centered on the image's non-transparent content so
/// the mark fills the target icon size crisply without excessive blank padding.
fn crop_content_square(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let (mut min_x, mut min_y) = (w, h);
    let (mut max_x, mut max_y) = (0u32, 0u32);
    for (x, y, px) in img.enumerate_pixels() {
        if px.0[3] > 0 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x > max_x || min_y > max_y {
        return img.clone();
    }
    let content_w = max_x - min_x + 1;
    let content_h = max_y - min_y + 1;
    let side = content_w.max(content_h);
    let mut square = RgbaImage::new(side, side);
    let pad_x = (side - content_w) / 2;
    let pad_y = (side - content_h) / 2;
    for y in 0..content_h {
        for x in 0..content_w {
            let px = *img.get_pixel(min_x + x, min_y + y);
            square.put_pixel(pad_x + x, pad_y + y, px);
        }
    }
    square
}

/// Lanczos3 resize in premultiplied alpha so transparent pixels never bleed dark
/// fringes into anti-aliased edges.
fn resize_premultiplied(img: &RgbaImage, size: u32) -> RgbaImage {
    let mut pre = img.clone();
    for p in pre.pixels_mut() {
        let a = u32::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
    let mut out = imageops::resize(&pre, size, size, FilterType::Lanczos3);
    for p in out.pixels_mut() {
        let a = u32::from(p[3]);
        for c in &mut p.0[..3] {
            // Lanczos can ring a channel above its alpha; clamp before dividing.
            let v = u32::from(*c).min(a);
            *c = if a == 0 {
                0
            } else {
                ((v * 255 + a / 2) / a) as u8
            };
        }
    }
    out
}

/// Composites an anti-aliased bottom-right status dot over the base logo with a
/// transparent punch-out halo ring so the badge separates cleanly on both dark
/// and light taskbars.
fn composite_badge(base: &[u8], badge_rgb: Option<[u8; 3]>) -> Vec<u8> {
    let mut out = base.to_vec();
    let Some([dr, dg, db]) = badge_rgb else {
        return out;
    };

    let dot_r = f32::from(dr);
    let dot_g = f32::from(dg);
    let dot_b = f32::from(db);

    for y in 0..TRAY_ICON_SIZE {
        let py = y as f32 + 0.5;
        for x in 0..TRAY_ICON_SIZE {
            let px = x as f32 + 0.5;
            let dist = (px - DOT_CENTER_X).hypot(py - DOT_CENTER_Y);
            if dist >= CUTOUT_RADIUS + 0.5 {
                continue;
            }

            let idx = ((y * TRAY_ICON_SIZE + x) * 4) as usize;
            let cutout_cov = (CUTOUT_RADIUS + 0.5 - dist).clamp(0.0, 1.0);
            let dot_a = (DOT_RADIUS + 0.5 - dist).clamp(0.0, 1.0);

            let bg_a = (f32::from(out[idx + 3]) / 255.0) * (1.0 - cutout_cov);
            let out_a = dot_a + bg_a * (1.0 - dot_a);

            if out_a <= 1e-6 {
                out[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            let bg_weight = bg_a * (1.0 - dot_a);
            let r = (dot_r * dot_a + f32::from(out[idx]) * bg_weight) / out_a;
            let g = (dot_g * dot_a + f32::from(out[idx + 1]) * bg_weight) / out_a;
            let b = (dot_b * dot_a + f32::from(out[idx + 2]) * bg_weight) / out_a;

            out[idx] = r.round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_STATUSES: [Status; 6] = [
        Status::Working,
        Status::NeedsYou,
        Status::Failed,
        Status::Done,
        Status::Idle,
        Status::Ended,
    ];

    fn pixel_at(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * TRAY_ICON_SIZE + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn every_status_builds_valid_32x32_rgba_icon() {
        let expected_len = (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize;
        for status in ALL_STATUSES {
            let rgba = tray_icon_rgba(status);
            assert_eq!(rgba.len(), expected_len, "status {status:?}");
            // Calling tray_icon must succeed and return the memoized icon.
            assert_eq!(tray_icon(status), tray_icon(status));
        }
    }

    #[test]
    fn main_logo_region_has_terracotta_rocky_pixels() {
        for status in ALL_STATUSES {
            let rgba = tray_icon_rgba(status);
            // Sample upper-left / stem region of the Rocky `r` mark.
            let mut terracotta_count = 0usize;
            for y in 2..26 {
                for x in 2..14 {
                    let [r, g, b, a] = pixel_at(rgba, x, y);
                    // Rocky terracotta is warm burnt orange (~#BE542B): R >> G > B.
                    if a >= 240 && r >= 165 && (60..=115).contains(&g) && b <= 65 {
                        terracotta_count += 1;
                    }
                }
            }
            assert!(
                terracotta_count >= 120,
                "expected prominent terracotta Rocky logo pixels for {status:?}, got {terracotta_count}"
            );
        }
    }

    #[test]
    fn active_statuses_render_expected_bottom_right_badge_and_cutout_ring() {
        let cases = [
            (Status::Working, [0x2F, 0x8A, 0xF5]),
            (Status::Failed, [0xEF, 0x44, 0x44]),
            (Status::NeedsYou, [0xFA, 0xCC, 0x15]),
            (Status::Done, [0x22, 0xC5, 0x5E]),
        ];

        for (status, expected_rgb) in cases {
            let rgba = tray_icon_rgba(status);

            // Center of the bottom-right dot must be solid expected color.
            let center = pixel_at(rgba, 24, 24);
            assert_eq!(
                center,
                [expected_rgb[0], expected_rgb[1], expected_rgb[2], 0xFF],
                "dot center color mismatch for {status:?}"
            );

            // Every pixel strictly inside the cutout halo band must be fully transparent.
            let mut cutout_pixels = 0usize;
            for y in 0..TRAY_ICON_SIZE {
                let py = y as f32 + 0.5;
                for x in 0..TRAY_ICON_SIZE {
                    let px = x as f32 + 0.5;
                    let dist = (px - DOT_CENTER_X).hypot(py - DOT_CENTER_Y);
                    if (DOT_RADIUS + 0.6..=CUTOUT_RADIUS - 0.6).contains(&dist) {
                        let px_val = pixel_at(rgba, x, y);
                        assert_eq!(
                            px_val[3], 0,
                            "cutout halo pixel ({x},{y}) at dist {dist:.2} should be transparent for {status:?}, got {px_val:?}"
                        );
                        cutout_pixels += 1;
                    }
                }
            }
            assert!(
                cutout_pixels >= 20,
                "expected clear transparent cutout ring pixels, got {cutout_pixels}"
            );
        }
    }

    #[test]
    fn idle_and_ended_show_clean_logo_without_badge() {
        let idle = tray_icon_rgba(Status::Idle);
        let ended = tray_icon_rgba(Status::Ended);
        assert_eq!(idle, ended);
        // Bottom-right badge center is empty transparent space on Idle.
        assert_eq!(pixel_at(idle, 24, 24)[3], 0);
    }

    #[test]
    fn distinct_aggregate_states_produce_distinct_rgba_buffers() {
        let states = [
            Status::Working,
            Status::NeedsYou,
            Status::Failed,
            Status::Done,
            Status::Idle,
        ];
        for (i, &a) in states.iter().enumerate() {
            for &b in &states[i + 1..] {
                assert_ne!(
                    tray_icon_rgba(a),
                    tray_icon_rgba(b),
                    "{a:?} and {b:?} must produce distinct tray icons"
                );
            }
        }
    }
}
