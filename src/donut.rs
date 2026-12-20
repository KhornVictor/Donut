use std::fmt::Write as _;

/// Classic luminance ramp from dimmest (`.`) to brightest (`@`).
pub const LUMINANCE_CHARS: &[u8; 12] = b".,-~:;=!*#$@";

/// Reference torus scale used by Andy Sloane's classic `donut.c`.
const BASE_SCALE_X: f32 = 30.0;
const BASE_SCALE_Y: f32 = 15.0;
const VIEWER_DISTANCE: f32 = 5.0;
const TORUS_MAJOR_RADIUS: f32 = 2.0;
const THETA_STEP: f32 = 0.07;
const PHI_STEP: f32 = 0.02;

/// Holds reusable frame and depth buffers for rendering the 3D ASCII torus.
pub struct DonutRenderer {
    width: usize,
    height: usize,
    chars: Vec<u8>,
    z_buffer: Vec<f32>,
}

impl DonutRenderer {
    /// Creates a new renderer sized for `width` columns and `height` rows.
    pub fn new(width: usize, height: usize) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let len = width * height;
        Self {
            width,
            height,
            chars: vec![b' '; len],
            z_buffer: vec![0.0; len],
        }
    }

    /// Resizes internal buffers if the terminal dimensions changed.
    /// Returns `true` if a resize occurred.
    pub fn resize(&mut self, width: usize, height: usize) -> bool {
        let width = width.max(1);
        let height = height.max(1);
        if self.width == width && self.height == height {
            return false;
        }
        self.width = width;
        self.height = height;
        let len = width * height;
        self.chars.resize(len, b' ');
        self.z_buffer.resize(len, 0.0);
        true
    }

    /// Computes a single frame of the rotating torus at angles `(angle_a, angle_b)`.
    pub fn render(&mut self, angle_a: f32, angle_b: f32) {
        self.chars.fill(b' ');
        self.z_buffer.fill(0.0);

        let sin_a = angle_a.sin();
        let cos_a = angle_a.cos();
        let cos_b = angle_b.cos();
        let sin_b = angle_b.sin();

        // Keep classic 36x18 proportions on standard+ terminals, and shrink
        // proportionally only if the terminal is smaller than the donut.
        let fit_scale = (self.width as f32 / 44.0)
            .min(self.height as f32 / 22.0)
            .clamp(0.2, 1.0);
        let scale_x = BASE_SCALE_X * fit_scale;
        let scale_y = BASE_SCALE_Y * fit_scale;
        let center_x = self.width as f32 * 0.5;
        let center_y = self.height as f32 * 0.5;

        let mut theta = 0.0_f32;
        while theta < std::f32::consts::TAU {
            let cos_theta = theta.cos();
            let sin_theta = theta.sin();
            let circle_x = cos_theta + TORUS_MAJOR_RADIUS;

            let mut phi = 0.0_f32;
            while phi < std::f32::consts::TAU {
                let sin_phi = phi.sin();
                let cos_phi = phi.cos();

                let inv_z = 1.0 / (sin_phi * circle_x * sin_a + sin_theta * cos_a + VIEWER_DISTANCE);
                let t = sin_phi * circle_x * cos_a - sin_theta * sin_a;

                let x = (center_x + scale_x * inv_z * (cos_phi * circle_x * cos_b - t * sin_b))
                    .floor() as isize;
                let y = (center_y + scale_y * inv_z * (cos_phi * circle_x * sin_b + t * cos_b))
                    .floor() as isize;

                if x >= 0 && (x as usize) < self.width && y >= 0 && (y as usize) < self.height {
                    let idx = (y as usize) * self.width + (x as usize);
                    if inv_z > self.z_buffer[idx] {
                        self.z_buffer[idx] = inv_z;

                        let lum = 8.0
                            * ((sin_theta * sin_a - sin_phi * cos_theta * cos_a) * cos_b
                                - sin_phi * cos_theta * sin_a
                                - sin_theta * cos_a
                                - cos_phi * cos_theta * sin_b);
                        let lum_idx = (lum as isize).clamp(0, (LUMINANCE_CHARS.len() - 1) as isize)
                            as usize;
                        self.chars[idx] = LUMINANCE_CHARS[lum_idx];
                    }
                }

                phi += PHI_STEP;
            }

            theta += THETA_STEP;
        }
    }

    /// Writes the rendered frame into `out` using ANSI cursor home and line-clear
    /// sequences for flicker-free terminal updates without scrolling the last row.
    pub fn write_ansi_frame(&self, out: &mut String) {
        out.clear();
        // Synchronized update prevents partial-frame tearing in supporting terminals.
        out.push_str("\x1b[?2026h\x1b[H");
        for row in 0..self.height {
            let start = row * self.width;
            let end = start + self.width;
            let row_slice = &self.chars[start..end];
            let trimmed_len = row_slice
                .iter()
                .rposition(|&b| b != b' ')
                .map_or(0, |pos| pos + 1);
            if trimmed_len > 0 {
                // SAFETY: `self.chars` only ever contains ASCII bytes from `b' '` and `LUMINANCE_CHARS`.
                let line = unsafe { std::str::from_utf8_unchecked(&row_slice[..trimmed_len]) };
                out.push_str(line);
            }
            // Erase any leftover characters from the previous frame on this row.
            out.push_str("\x1b[K");
            if row + 1 < self.height {
                let _ = write!(out, "\r\n");
            }
        }
        out.push_str("\x1b[?2026l");
    }

    /// Formats the rendered frame as plain text lines (trimmed on the right).
    pub fn to_plain_text(&self) -> String {
        let mut out = String::with_capacity(self.width * self.height);
        for row in 0..self.height {
            let start = row * self.width;
            let end = start + self.width;
            let row_slice = &self.chars[start..end];
            let trimmed_len = row_slice
                .iter()
                .rposition(|&b| b != b' ')
                .map_or(0, |pos| pos + 1);
            let line = std::str::from_utf8(&row_slice[..trimmed_len]).unwrap_or("");
            out.push_str(line);
            if row + 1 < self.height {
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_expected_luminance_characters_and_center_hole() {
        let mut renderer = DonutRenderer::new(80, 22);
        // Face-on orientation (`A = 0, B = 0`) leaves the center hole empty.
        renderer.render(0.0, 0.0);

        let text = renderer.to_plain_text();
        assert!(text.contains('@'));
        assert!(text.contains('$'));
        assert!(text.contains('.'));

        // Center cell (40, 11) must be inside the empty hole when face-on.
        let center_idx = 11 * 80 + 40;
        assert_eq!(renderer.chars[center_idx], b' ');
    }

    #[test]
    fn shrinks_gracefully_for_small_terminals() {
        let mut renderer = DonutRenderer::new(30, 14);
        renderer.render(0.8, 0.4);
        let text = renderer.to_plain_text();
        assert!(!text.trim().is_empty());
        assert_eq!(text.split('\n').count(), 14);
    }

    #[test]
    fn resize_updates_dimensions() {
        let mut renderer = DonutRenderer::new(80, 22);
        assert!(!renderer.resize(80, 22));
        assert!(renderer.resize(100, 30));
        assert_eq!(renderer.width, 100);
        assert_eq!(renderer.height, 30);
    }

    #[test]
    fn ansi_frame_uses_home_clear_and_no_trailing_newline() {
        let mut renderer = DonutRenderer::new(40, 12);
        renderer.render(1.2, 0.6);
        let mut ansi = String::new();
        renderer.write_ansi_frame(&mut ansi);

        assert!(ansi.starts_with("\x1b[?2026h\x1b[H"));
        assert!(ansi.ends_with("\x1b[K\x1b[?2026l"));
        // 12 rows -> 11 CRLF line breaks so the bottom row never scrolls.
        assert_eq!(ansi.matches("\r\n").count(), 11);
    }

    #[test]
    fn rendered_characters_stay_within_luminance_ramp() {
        let mut renderer = DonutRenderer::new(80, 22);
        for step in 0..20 {
            let a = step as f32 * 0.31;
            let b = step as f32 * 0.155;
            renderer.render(a, b);
            for &ch in &renderer.chars {
                assert!(ch == b' ' || LUMINANCE_CHARS.contains(&ch));
            }
        }
    }
}
