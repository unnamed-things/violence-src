//! The colour type shared by settings, the config file and every renderer.
//!
//! Laid out as four `f32` in RGBA order so it can be passed to the game's own
//! `mce::Color`-taking functions without a conversion step.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

/// A linear RGBA colour with components nominally in `0.0 ..= 1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Colour {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl Colour {
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::opaque(0.0, 0.0, 0.0);
    pub const WHITE: Self = Self::opaque(1.0, 1.0, 1.0);

    pub const fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self { red, green, blue, alpha }
    }

    pub const fn opaque(red: f32, green: f32, blue: f32) -> Self {
        Self::new(red, green, blue, 1.0)
    }

    /// Builds a colour from 8-bit components.
    ///
    /// `const` so a theme can be written as hexadecimal literals and still be
    /// a constant, which is the only form in which a palette is worth reading.
    pub const fn from_bytes(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        // `as` rather than `f32::from`, which is not usable in a constant
        // function yet. Widening a `u8` is exact either way.
        Self::new(
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            alpha as f32 / 255.0,
        )
    }

    /// Builds an opaque colour from a `0xRRGGBB` literal.
    pub const fn from_rgb(packed: u32) -> Self {
        Self::from_bytes(
            ((packed >> 16) & 0xFF) as u8,
            ((packed >> 8) & 0xFF) as u8,
            (packed & 0xFF) as u8,
            0xFF,
        )
    }

    /// Builds a colour from a `0xRRGGBBAA` literal.
    pub const fn from_rgba(packed: u32) -> Self {
        Self::from_bytes(
            ((packed >> 24) & 0xFF) as u8,
            ((packed >> 16) & 0xFF) as u8,
            ((packed >> 8) & 0xFF) as u8,
            (packed & 0xFF) as u8,
        )
    }

    /// Builds a colour from hue in degrees and saturation/value in `0.0 ..= 1.0`.
    pub fn from_hsv(hue: f32, saturation: f32, value: f32, alpha: f32) -> Self {
        let hue = hue.rem_euclid(360.0) / 60.0;
        let sector = hue.floor();
        let fraction = hue - sector;

        let p = value * (1.0 - saturation);
        let q = value * (1.0 - saturation * fraction);
        let t = value * (1.0 - saturation * (1.0 - fraction));

        let (red, green, blue) = match sector as u32 % 6 {
            0 => (value, t, p),
            1 => (q, value, p),
            2 => (p, value, t),
            3 => (p, q, value),
            4 => (t, p, value),
            _ => (value, p, q),
        };

        Self::new(red, green, blue, alpha)
    }

    /// Hue in degrees, saturation and value in `0.0 ..= 1.0`.
    pub fn to_hsv(self) -> (f32, f32, f32) {
        let max = self.red.max(self.green).max(self.blue);
        let min = self.red.min(self.green).min(self.blue);
        let chroma = max - min;

        // Ordered comparisons rather than `max == channel`, which would be an
        // exact float equality test.
        let hue = if chroma <= f32::EPSILON {
            0.0
        } else if self.red >= self.green && self.red >= self.blue {
            60.0 * (((self.green - self.blue) / chroma) % 6.0)
        } else if self.green >= self.blue {
            60.0 * ((self.blue - self.red) / chroma + 2.0)
        } else {
            60.0 * ((self.red - self.green) / chroma + 4.0)
        };

        let saturation = if max <= f32::EPSILON { 0.0 } else { chroma / max };
        (hue.rem_euclid(360.0), saturation, max)
    }

    /// Packs into `0xRRGGBBAA`.
    pub fn to_packed(self) -> u32 {
        let component = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
        (component(self.red) << 24)
            | (component(self.green) << 16)
            | (component(self.blue) << 8)
            | component(self.alpha)
    }

    #[must_use]
    pub const fn with_alpha(self, alpha: f32) -> Self {
        Self { alpha, ..self }
    }

    /// Multiplies the alpha channel, which is how modules fade elements out.
    #[must_use]
    pub fn faded(self, factor: f32) -> Self {
        self.with_alpha(self.alpha * factor)
    }

    #[must_use]
    pub fn lerp(self, target: Self, t: f32) -> Self {
        let blend = |from: f32, to: f32| from + (to - from) * t;
        Self::new(
            blend(self.red, target.red),
            blend(self.green, target.green),
            blend(self.blue, target.blue),
            blend(self.alpha, target.alpha),
        )
    }

    pub fn is_visible(self) -> bool {
        self.alpha > f32::EPSILON
    }
}

impl Default for Colour {
    fn default() -> Self {
        Self::WHITE
    }
}

impl fmt::Display for Colour {
    /// Renders as `#RRGGBBAA`, the form [`FromStr`] accepts.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "#{:08X}", self.to_packed())
    }
}

/// Why a colour string could not be understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseColourError;

impl fmt::Display for ParseColourError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("expected a colour of the form #RRGGBB or #RRGGBBAA")
    }
}

impl std::error::Error for ParseColourError {}

impl FromStr for Colour {
    type Err = ParseColourError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.trim().trim_start_matches('#');
        let packed = u32::from_str_radix(digits, 16).map_err(|_| ParseColourError)?;

        match digits.len() {
            6 => Ok(Self::from_rgb(packed)),
            8 => Ok(Self::from_rgba(packed)),
            _ => Err(ParseColourError),
        }
    }
}

impl Serialize for Colour {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Colour {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-3
    }

    #[test]
    fn packs_and_parses_round_trip() {
        let colour = Colour::from_bytes(0x12, 0x34, 0x56, 0x78);
        assert_eq!(colour.to_string(), "#12345678");
        assert_eq!("#12345678".parse::<Colour>().unwrap(), colour);
    }

    #[test]
    fn six_digit_strings_are_opaque() {
        assert_eq!("#FF0000".parse::<Colour>().unwrap(), Colour::opaque(1.0, 0.0, 0.0));
    }

    #[test]
    fn rejects_malformed_strings() {
        assert!("#FFF".parse::<Colour>().is_err());
        assert!("not-a-colour".parse::<Colour>().is_err());
    }

    #[test]
    fn hsv_round_trips() {
        let original = Colour::opaque(0.2, 0.7, 0.4);
        let (hue, saturation, value) = original.to_hsv();
        let recovered = Colour::from_hsv(hue, saturation, value, 1.0);

        assert!(approx(recovered.red, original.red), "{recovered}");
        assert!(approx(recovered.green, original.green), "{recovered}");
        assert!(approx(recovered.blue, original.blue), "{recovered}");
    }

    #[test]
    fn greyscale_has_no_saturation() {
        let (_, saturation, value) = Colour::opaque(0.5, 0.5, 0.5).to_hsv();
        assert!(approx(saturation, 0.0));
        assert!(approx(value, 0.5));
    }
}
