//! Text that arrives encrypted and decodes itself.
//!
//! The client's one piece of theatre, and the reason it has a look at all
//! rather than just a colour: a name does not appear, it *resolves*. Every
//! label the interface wants to draw attention to starts as a run of junk
//! glyphs and settles into its real characters from the left, over about a
//! fifth of a second.
//!
//! It is built from nothing. There is no animation system, no easing library
//! and no per-character state — [`reveal`] is a pure function of the text, how
//! far through the effect it is, and a number that changes every frame. That
//! is what makes it cheap enough to run on every visible label of every frame,
//! and testable without a screen.

use core::time::Duration;

/// The glyphs an unresolved character is drawn from.
///
/// Punctuation only, and deliberately: letters would read as a misspelling
/// rather than as noise. The section sign is absent because the game reads it
/// as a formatting escape and would eat the character after it.
const ALPHABET: &[u8] = b"#%&*+/<=>?@^~$!|";

/// A space stays a space.
///
/// Scrambling the gaps turns a phrase into one long block and loses the shape
/// of what is arriving, which is most of what makes the effect readable.
const KEPT: &[u8] = b" ";

/// How long a name takes to resolve.
pub const REVEAL_TIME: Duration = Duration::from_millis(220);

/// Mixes an index and a nonce into a well-spread number.
///
/// A whole random number generator would be overkill for choosing a
/// punctuation mark. This is one round of a multiply-xor mix, which spreads
/// adjacent inputs about as well as anything and costs three instructions.
const fn mix(index: usize, noise: u64) -> u64 {
    let mut value = (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ noise;
    value ^= value >> 29;
    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value ^ (value >> 32)
}

/// `text` part-way through resolving.
///
/// `progress` runs from zero, where nothing is legible, to one, where the text
/// is returned untouched. `noise` is whatever changes between frames — a frame
/// counter or a millisecond count — and only decides *which* junk glyph an
/// unresolved position shows, so passing a constant simply freezes the noise
/// rather than breaking anything.
///
/// Counted in characters rather than bytes, so a name outside ASCII resolves
/// by character like every other and never splits one down the middle.
pub fn reveal(text: &str, progress: f32, noise: u64) -> String {
    if progress >= 1.0 {
        return text.to_owned();
    }

    let total = text.chars().count();
    let settled = if progress <= 0.0 { 0 } else { (progress * total as f32).floor() as usize };

    text.chars()
        .enumerate()
        .map(|(index, character)| {
            if index < settled || KEPT.contains(&(character as u8)) {
                return character;
            }

            let pick = mix(index, noise) as usize % ALPHABET.len();
            ALPHABET[pick] as char
        })
        .collect()
}

/// How far a reveal that started `elapsed` ago has got.
pub fn progress(elapsed: Duration) -> f32 {
    let total = REVEAL_TIME.as_secs_f32();
    if total <= 0.0 {
        return 1.0;
    }

    (elapsed.as_secs_f32() / total).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_reveal_is_the_text_itself() {
        assert_eq!(reveal("Violence", 1.0, 7), "Violence");
        assert_eq!(reveal("Violence", 2.0, 7), "Violence");
    }

    #[test]
    fn an_unstarted_reveal_keeps_nothing_but_its_shape() {
        let scrambled = reveal("Violence", 0.0, 7);

        assert_eq!(scrambled.chars().count(), "Violence".chars().count());
        assert_ne!(scrambled, "Violence");
    }

    #[test]
    fn it_resolves_from_the_left() {
        let half = reveal("Violence", 0.5, 7);

        assert!(half.starts_with("Viol"), "{half}");
        assert!(!half.ends_with("ence"), "{half}");
    }

    #[test]
    fn spaces_survive_so_the_words_stay_apart() {
        let scrambled = reveal("Module List", 0.0, 3);

        assert_eq!(scrambled.chars().nth(6), Some(' '));
    }

    #[test]
    fn the_noise_is_what_changes_between_frames() {
        // Same text, same progress, different frame: the junk has to move, or
        // the effect reads as a typo rather than as something decoding.
        assert_ne!(reveal("Coordinates", 0.2, 1), reveal("Coordinates", 0.2, 2));
        assert_eq!(reveal("Coordinates", 0.2, 9), reveal("Coordinates", 0.2, 9));
    }

    #[test]
    fn the_length_never_changes_while_it_resolves() {
        // Layout is measured from the label, so a label that changes width
        // mid-effect would make the panel around it twitch.
        for step in 0..=10 {
            let scrambled = reveal("Watermark", step as f32 / 10.0, step);
            assert_eq!(scrambled.chars().count(), 9, "{scrambled}");
        }
    }

    #[test]
    fn progress_runs_from_nothing_to_one_and_stops() {
        assert_eq!(progress(Duration::ZERO).to_bits(), 0.0_f32.to_bits());
        assert_eq!(progress(REVEAL_TIME).to_bits(), 1.0_f32.to_bits());
        assert_eq!(progress(REVEAL_TIME * 4).to_bits(), 1.0_f32.to_bits());
        assert!(progress(REVEAL_TIME / 2) > 0.4);
    }

    #[test]
    fn an_empty_string_resolves_without_incident() {
        assert_eq!(reveal("", 0.0, 1), "");
    }
}
