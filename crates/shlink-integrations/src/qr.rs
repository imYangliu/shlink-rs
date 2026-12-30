use std::fmt::Write as _;
use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};
use qrcode::{Color, EcLevel, QrCode};
use serde::{Deserialize, Serialize};

use crate::error::{IntegrationError, IntegrationResult};

pub const QR_MIN_SIZE: u32 = 50;
pub const QR_MAX_SIZE: u32 = 1000;
pub const QR_DEFAULT_SIZE: u32 = 300;
pub const QR_MAX_MARGIN: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QrCodeFormat {
    #[default]
    Png,
    Svg,
    Webp,
}

impl QrCodeFormat {
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Svg => "image/svg+xml",
            Self::Webp => "image/webp",
        }
    }

    #[must_use]
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "svg" => Some(Self::Svg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum QrErrorCorrection {
    #[default]
    L,
    M,
    Q,
    H,
}

impl QrErrorCorrection {
    #[must_use]
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "L" => Some(Self::L),
            "M" => Some(Self::M),
            "Q" => Some(Self::Q),
            "H" => Some(Self::H),
            _ => None,
        }
    }

    #[must_use]
    const fn to_ec_level(self) -> EcLevel {
        match self {
            Self::L => EcLevel::L,
            Self::M => EcLevel::M,
            Self::Q => EcLevel::Q,
            Self::H => EcLevel::H,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCodeOptions {
    pub size: u32,
    pub margin: u32,
    pub format: QrCodeFormat,
    pub error_correction: QrErrorCorrection,
    pub round_block_size: bool,
    pub color: String,
    pub bg_color: String,
}

impl Default for QrCodeOptions {
    fn default() -> Self {
        Self {
            size: QR_DEFAULT_SIZE,
            margin: 0,
            format: QrCodeFormat::Png,
            error_correction: QrErrorCorrection::L,
            round_block_size: true,
            color: "#000000".to_string(),
            bg_color: "#ffffff".to_string(),
        }
    }
}

impl QrCodeOptions {
    #[must_use]
    pub fn clamped_size(&self) -> u32 {
        self.size.clamp(QR_MIN_SIZE, QR_MAX_SIZE)
    }

    #[must_use]
    pub fn clamped_margin(&self) -> u32 {
        self.margin.min(QR_MAX_MARGIN)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedQrCode {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
}

/// Render `data` (typically a `shortUrl` string) as PNG, SVG, or WEBP QR code bytes.
pub fn render_qr_code(data: &str, options: &QrCodeOptions) -> IntegrationResult<RenderedQrCode> {
    let fg = parse_hex_color(&options.color)?;
    let bg = parse_hex_color(&options.bg_color)?;
    let size = options.clamped_size();
    let margin = options.clamped_margin();

    let code = QrCode::with_error_correction_level(
        data.as_bytes(),
        options.error_correction.to_ec_level(),
    )
    .map_err(|e| IntegrationError::Qr(format!("failed to encode QR code: {e}")))?;

    let bytes = match options.format {
        QrCodeFormat::Svg => render_svg(&code, size, margin, fg, bg, options.round_block_size),
        QrCodeFormat::Png => {
            render_raster(&code, size, margin, fg, bg, options.round_block_size, ImageFormat::Png)?
        }
        QrCodeFormat::Webp => {
            render_raster(&code, size, margin, fg, bg, options.round_block_size, ImageFormat::WebP)?
        }
    };

    Ok(RenderedQrCode { bytes, content_type: options.format.content_type() })
}

/// Parse `#rrggbb` (or `rrggbb`) hex color string into `[r, g, b]`.
pub fn parse_hex_color(raw: &str) -> IntegrationResult<[u8; 3]> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(IntegrationError::Qr(format!("invalid hex color '{raw}'; expected #rrggbb")));
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .map_err(|e| IntegrationError::Qr(format!("invalid color '{raw}': {e}")))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .map_err(|e| IntegrationError::Qr(format!("invalid color '{raw}': {e}")))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .map_err(|e| IntegrationError::Qr(format!("invalid color '{raw}': {e}")))?;
    Ok([r, g, b])
}

fn format_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn render_svg(
    code: &QrCode,
    size: u32,
    margin: u32,
    fg: [u8; 3],
    bg: [u8; 3],
    round_block_size: bool,
) -> Vec<u8> {
    let modules = u32::try_from(code.width()).unwrap_or(1).max(1);
    let total_size = size + margin * 2;
    let colors = code.to_colors();

    let (block_size_f, offset_f) = if round_block_size && size >= modules {
        let block = size / modules;
        let qr_span = block * modules;
        let extra = f64::from(size - qr_span) / 2.0;
        (f64::from(block), f64::from(margin) + extra)
    } else {
        (f64::from(size) / f64::from(modules), f64::from(margin))
    };

    let mut path_data = String::new();
    for y in 0..modules {
        for x in 0..modules {
            let idx = (y * modules + x) as usize;
            if colors.get(idx) == Some(&Color::Dark) {
                let px = offset_f + f64::from(x) * block_size_f;
                let py = offset_f + f64::from(y) * block_size_f;
                let _ = write!(
                    path_data,
                    "M{px:.2},{py:.2}h{block_size_f:.2}v{block_size_f:.2}h-{block_size_f:.2}z"
                );
            }
        }
    }

    let bg_hex = format_hex(bg);
    let fg_hex = format_hex(fg);
    let svg = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="{total_size}" height="{total_size}" viewBox="0 0 {total_size} {total_size}">
<rect width="100%" height="100%" fill="{bg_hex}"/>
<path d="{path_data}" fill="{fg_hex}"/>
</svg>"#
    );
    svg.into_bytes()
}

fn render_raster(
    code: &QrCode,
    size: u32,
    margin: u32,
    fg: [u8; 3],
    bg: [u8; 3],
    round_block_size: bool,
    format: ImageFormat,
) -> IntegrationResult<Vec<u8>> {
    let modules = u32::try_from(code.width()).unwrap_or(1).max(1);
    let total_size = size + margin * 2;
    let bg_rgba = Rgba([bg[0], bg[1], bg[2], 255]);
    let fg_rgba = Rgba([fg[0], fg[1], fg[2], 255]);

    let mut img = RgbaImage::from_pixel(total_size, total_size, bg_rgba);
    let colors = code.to_colors();

    if round_block_size && size >= modules {
        let block = size / modules;
        let qr_span = block * modules;
        let offset = margin + (size - qr_span) / 2;

        for my in 0..modules {
            for mx in 0..modules {
                let idx = (my * modules + mx) as usize;
                if colors.get(idx) == Some(&Color::Dark) {
                    let x0 = offset + mx * block;
                    let y0 = offset + my * block;
                    for py in y0..y0 + block {
                        for px in x0..x0 + block {
                            img.put_pixel(px, py, fg_rgba);
                        }
                    }
                }
            }
        }
    } else {
        for py in 0..size {
            let my = (py * modules) / size;
            for px in 0..size {
                let mx = (px * modules) / size;
                let idx = (my * modules + mx) as usize;
                if colors.get(idx) == Some(&Color::Dark) {
                    img.put_pixel(margin + px, margin + py, fg_rgba);
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, format)
        .map_err(|e| IntegrationError::Qr(format!("failed encoding QR image: {e}")))?;

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_png_svg_and_webp_with_options() {
        let png = render_qr_code(
            "https://shlink.io/abc123",
            &QrCodeOptions {
                size: 200,
                margin: 10,
                format: QrCodeFormat::Png,
                error_correction: QrErrorCorrection::M,
                round_block_size: true,
                color: "#112233".to_string(),
                bg_color: "#fafafa".to_string(),
            },
        )
        .unwrap();
        assert_eq!(png.content_type, "image/png");
        assert!(png.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let svg = render_qr_code(
            "https://shlink.io/abc123",
            &QrCodeOptions {
                size: 250,
                margin: 5,
                format: QrCodeFormat::Svg,
                error_correction: QrErrorCorrection::H,
                round_block_size: false,
                color: "#ff0000".to_string(),
                bg_color: "#00ff00".to_string(),
            },
        )
        .unwrap();
        assert_eq!(svg.content_type, "image/svg+xml");
        let svg_str = String::from_utf8(svg.bytes).unwrap();
        assert!(svg_str.contains("width=\"260\""));
        assert!(svg_str.contains("fill=\"#ff0000\""));
        assert!(svg_str.contains("fill=\"#00ff00\""));

        let webp = render_qr_code(
            "https://shlink.io/abc123",
            &QrCodeOptions {
                size: 120,
                margin: 0,
                format: QrCodeFormat::Webp,
                error_correction: QrErrorCorrection::Q,
                round_block_size: true,
                ..QrCodeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(webp.content_type, "image/webp");
        assert!(webp.bytes.starts_with(b"RIFF"));
        assert_eq!(&webp.bytes[8..12], b"WEBP");
    }

    #[test]
    fn rejects_invalid_hex_colors() {
        let res = render_qr_code(
            "https://shlink.io",
            &QrCodeOptions { color: "not-a-color".to_string(), ..QrCodeOptions::default() },
        );
        assert!(matches!(res, Err(IntegrationError::Qr(_))));
    }

    #[test]
    fn clamps_size_and_margin_bounds() {
        let too_small = QrCodeOptions { size: 10, margin: 100, ..QrCodeOptions::default() };
        assert_eq!(too_small.clamped_size(), QR_MIN_SIZE);
        assert_eq!(too_small.clamped_margin(), QR_MAX_MARGIN);

        let too_big = QrCodeOptions { size: 5000, margin: 5, ..QrCodeOptions::default() };
        assert_eq!(too_big.clamped_size(), QR_MAX_SIZE);
        assert_eq!(too_big.clamped_margin(), 5);
    }
}
