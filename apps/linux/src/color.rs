//! ARGB color decoding and hex formatting for color paste cards.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgbColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl ArgbColor {
    pub fn from_argb_i32(argb: i32) -> Self {
        let value = argb as u32;
        Self {
            a: ((value >> 24) & 0xFF) as u8,
            r: ((value >> 16) & 0xFF) as u8,
            g: ((value >> 8) & 0xFF) as u8,
            b: (value & 0xFF) as u8,
        }
    }

    pub fn to_hex_string(self) -> String {
        if self.a == 0xFF {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.a, self.r, self.g, self.b)
        }
    }

    /// Formats a CSS `rgba(...)` value suitable for GTK CSS providers.
    pub fn to_css_rgba(self) -> String {
        let alpha = f64::from(self.a) / 255.0;
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, alpha)
    }
}

pub fn format_argb_hex(argb: i32) -> String {
    ArgbColor::from_argb_i32(argb).to_hex_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_opaque_color_as_rrggbb() {
        let opaque_blue = 0xFF1A_2B3Cu32 as i32;
        assert_eq!(format_argb_hex(opaque_blue), "#1A2B3C");
        let c = ArgbColor::from_argb_i32(opaque_blue);
        assert_eq!(c.to_css_rgba(), "rgba(26, 43, 60, 1.000)");
    }

    #[test]
    fn formats_translucent_color_as_aarrggbb() {
        let semi_red = 0x80FF_0010u32 as i32;
        assert_eq!(format_argb_hex(semi_red), "#80FF0010");
    }
}
