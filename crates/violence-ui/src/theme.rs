//! The client's look, in one place.
//!
//! Every colour and every measurement the interface uses is named here and
//! nowhere else. A module asks for a *role* — dim text, an accent edge, a
//! row's height — and never for a colour, which is what keeps the whole
//! client looking like one thing rather than several.
//!
//! The palette is deliberately narrow: one ground in three depths, three text
//! weights, and a violet that runs to pink where anything is live. Nothing
//! else earns a place. Whatever has to stand out does it by being brighter
//! than its neighbours or by carrying the accent, never by introducing a
//! colour of its own.

use violence_core::colour::Colour;

/// What a piece of text is *for*, which is what decides how it looks.
///
/// Named by role rather than by weight so that changing what "secondary"
/// looks like is one edit here rather than a search through the modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    /// Present but not being read: hints, leaders, units.
    Faint,
    /// The ordinary reading weight.
    #[default]
    Normal,
    /// What the eye should land on first.
    Strong,
    /// On, selected, live.
    Accent,
    /// The one thing the cursor is on.
    Hot,
    /// Cannot run here.
    Denied,
}

/// The colours the interface is built from.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Behind everything, and what the world is dimmed towards.
    pub void: Colour,
    /// A panel's own ground.
    pub panel: Colour,
    /// A row lifted out of the panel because it is selected.
    pub raised: Colour,
    /// One-unit separators and inert state blocks.
    pub hairline: Colour,
    pub faint: Colour,
    pub normal: Colour,
    pub strong: Colour,
    pub accent: Colour,
    pub hot: Colour,
    pub denied: Colour,
}

impl Palette {
    /// The colour a [`Tone`] resolves to.
    pub const fn tone(&self, tone: Tone) -> Colour {
        match tone {
            Tone::Faint => self.faint,
            Tone::Normal => self.normal,
            Tone::Strong => self.strong,
            Tone::Accent => self.accent,
            Tone::Hot => self.hot,
            Tone::Denied => self.denied,
        }
    }

    /// The two ends of the accent shading, violet into pink.
    ///
    /// The only gradient the client has, and it is the same one everywhere
    /// something is live: a switch that is on, the bar beside the selected
    /// row, the filled part of a slider. One shading used consistently reads
    /// as a material; two would read as decoration.
    pub const fn live(&self) -> (Colour, Colour) {
        (self.accent, self.hot)
    }
}

/// The distances the interface is laid out on, in interface units.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    /// The thinnest visible line, and the unit everything else is a multiple of.
    pub hairline: f32,
    /// The lit edge that marks a panel's binding side.
    pub edge: f32,
    /// Breathing room inside a panel.
    pub padding: f32,
    /// One line of a list, including its own spacing.
    pub row: f32,
    /// How far a mat extends past the panel it surrounds.
    pub mat: f32,
    /// How much of the world is left showing behind an open menu.
    pub scrim: f32,
}

/// A complete look: what things are made of and how far apart they sit.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub palette: Palette,
    pub metrics: Metrics,
}

impl Theme {
    pub const fn colour(&self, tone: Tone) -> Colour {
        self.palette.tone(tone)
    }
}

impl Default for Theme {
    fn default() -> Self {
        VIOLENCE
    }
}

/// The client's own look.
///
/// A near-black ground with a violet cast rather than a neutral grey one, so
/// that the accent belongs to the surface it sits on instead of being painted
/// over it. Depth is carried by how much light a layer lets through — void,
/// panel, raised — and never by a drawn border, because a border around every
/// row is what makes an interface look like a spreadsheet.
pub const VIOLENCE: Theme = Theme {
    palette: Palette {
        void: Colour::from_rgb(0x08_060B),
        panel: Colour::from_rgba(0x12_0E1AF0),
        raised: Colour::from_rgba(0x1C_1528F2),
        hairline: Colour::from_rgba(0xFF_FFFF14),
        faint: Colour::from_rgb(0x6B_5F80),
        normal: Colour::from_rgb(0xB2_A6C6),
        strong: Colour::from_rgb(0xF6_F1FC),
        accent: Colour::from_rgb(0xB0_6BF5),
        hot: Colour::from_rgb(0xF0_6BB8),
        denied: Colour::from_rgb(0x4E_4560),
    },
    metrics: Metrics { hairline: 1.0, edge: 2.0, padding: 14.0, row: 30.0, mat: 3.0, scrim: 0.55 },
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tone_resolves_to_something_visible() {
        for tone in [
            Tone::Faint,
            Tone::Normal,
            Tone::Strong,
            Tone::Accent,
            Tone::Hot,
            Tone::Denied,
        ] {
            assert!(VIOLENCE.colour(tone).is_visible(), "{tone:?} is invisible");
        }
    }

    #[test]
    fn the_reading_weights_climb() {
        // The three text tones have to be distinguishable in that order, or
        // the hierarchy the whole layout leans on is not there.
        let faint = VIOLENCE.colour(Tone::Faint);
        let normal = VIOLENCE.colour(Tone::Normal);
        let strong = VIOLENCE.colour(Tone::Strong);

        let luminance = |colour: violence_core::colour::Colour| {
            colour.red + colour.green + colour.blue
        };

        assert!(luminance(faint) < luminance(normal));
        assert!(luminance(normal) < luminance(strong));
    }

    #[test]
    fn panels_sit_above_the_void_and_rows_above_panels() {
        let depth = |colour: violence_core::colour::Colour| colour.red + colour.green + colour.blue;

        assert!(depth(VIOLENCE.palette.void) < depth(VIOLENCE.palette.panel));
        assert!(depth(VIOLENCE.palette.panel) < depth(VIOLENCE.palette.raised));
        assert!(depth(VIOLENCE.palette.raised) < depth(VIOLENCE.palette.hairline));
    }

    #[test]
    fn the_live_shading_runs_from_violet_to_pink() {
        let (from, to) = VIOLENCE.palette.live();

        // Violet at one end, pink at the other: the shading only reads as a
        // shading if the two ends actually differ in hue.
        assert!(from.blue > from.green);
        assert!(to.red > from.red);
        assert!(to.blue < from.blue);
    }
}
