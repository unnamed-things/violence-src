//! The two notes the interface can make.
//!
//! A notice that only appears is a notice you have to be looking at. The
//! client draws in the corner of a screen whose middle is where the attention
//! is, so a module going on or off gets a sound as well — and, like everything
//! else here, exactly two of them: one that rises for on, one that falls for
//! off. Anything more elaborate becomes a thing you turn off.
//!
//! # Why the waveform is built here
//!
//! Playing a file would mean shipping one, finding it at runtime, and being
//! wrong about the path inside a sandboxed game. A few hundred lines of
//! arithmetic produce a cleaner sound than a compressed sample of one, so the
//! notes are synthesised into a WAV in memory and handed to the system mixer.
//!
//! # Why nothing is played where it is asked for
//!
//! A module asks for a note from whichever game thread switched it — the one
//! carrying a keypress, or a click — and that thread is holding the client
//! while it asks. `PlaySound` is not free: the first call loads `winmm` and
//! opens an audio device, and every call after it signals winmm's own player
//! thread. Doing that with the client held means the render thread cannot take
//! it, and the frame it was about to draw the interface into goes out empty.
//! That is a menu that flickers, and it flickers exactly when things are being
//! switched, because that is when notes are asked for.
//!
//! So asking is a single atomic store, and the client's own thread plays what
//! was asked for the next time it comes round. Nothing is queued: a note that
//! has not been played by the time another is asked for is a note that would
//! have been cut off by that one anyway, since `PlaySound` allows one sound at
//! a time.
//!
//! # Why nothing is ever freed
//!
//! `PlaySound` with `SND_ASYNC` returns before the sound has finished and
//! keeps reading the buffer it was given, so freeing that buffer is a
//! use-after-free in the audio service rather than in this process — the worst
//! kind to diagnose. Every rendered note is therefore leaked deliberately and
//! kept in a small cache, which also means a note is only ever built once.
//! The cache is bounded by the number of volume steps, so "leaked" here means
//! a fixed few kilobytes rather than a growing pile.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

/// Which of the two notes to sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// Something switched on.
    Rise,
    /// Something switched off.
    Fall,
}

impl Note {
    /// The note's fundamental, in hertz.
    ///
    /// A perfect fifth apart, which is the interval that reads as "the same
    /// sound, higher" rather than as two unrelated beeps.
    const fn root(self) -> f32 {
        match self {
            Self::Rise => 784.0,
            Self::Fall => 523.0,
        }
    }

    /// How far the pitch slides over the note's length, as a ratio.
    ///
    /// The slide is what carries the meaning: up for on, down for off, so the
    /// two are told apart without having to notice which is higher.
    const fn glide(self) -> f32 {
        match self {
            Self::Rise => 1.26,
            Self::Fall => 0.79,
        }
    }
}

/// Samples per second. The rate every Windows mixer takes without resampling.
const RATE: u32 = 44_100;

/// How long a note lasts. Short enough to be punctuation rather than an event.
const SECONDS: f32 = 0.085;

/// How finely the volume setting is honoured.
///
/// Sixteen steps, because every distinct level becomes a buffer that is never
/// freed and nobody can hear the difference between two adjacent ones anyway.
const LEVELS: u8 = 16;

/// Notes already rendered, keyed by what makes them different.
///
/// A `Mutex` rather than anything cleverer: this is touched when a module is
/// switched, which is a few times a minute at the very most.
static VOICES: Mutex<Vec<(Note, u8, &'static [u8])>> = Mutex::new(Vec::new());

/// The note waiting to be played, if there is one.
///
/// Zero means nothing is waiting, which is why the level is stored one-based:
/// a level of zero is silence and was never going to be played anyway.
static PENDING: AtomicU32 = AtomicU32::new(NOTHING);

const NOTHING: u32 = 0;

/// Asks for `note` at `volume`, where one is as loud as it gets.
///
/// Returns immediately and touches no audio interface whatsoever — see the
/// module documentation for why that matters. The sound is made by the next
/// [`pump`], which the client calls from a thread that is allowed to wait.
pub fn play(note: Note, volume: f32) {
    let level = level_of(volume);
    if level == 0 {
        return;
    }

    let voice = u32::from(level) | (note as u32) << 8;
    // The newest note replaces whatever had not been played yet. Anything
    // waiting would have been cut off by this one the moment it started.
    PENDING.store(voice, Ordering::Release);
}

/// Plays whatever was last asked for.
///
/// Called from the client's own thread, which is allowed to spend a
/// millisecond in the mixer. Cheap when nothing is waiting, which is nearly
/// always.
pub fn pump() {
    let voice = PENDING.swap(NOTHING, Ordering::Acquire);
    if voice == NOTHING {
        return;
    }

    let note = if voice >> 8 == Note::Rise as u32 { Note::Rise } else { Note::Fall };
    let level = (voice & 0xFF) as u8;

    let Some(wave) = voice_of(note, level) else {
        return;
    };

    // The cast is to a pointer type the signature declares and nothing ever
    // dereferences as such: with `SND_MEMORY` the argument is a WAV image, not
    // a string, so its alignment is winmm's business and winmm asks for none.
    #[allow(clippy::cast_ptr_alignment)]
    // SAFETY: with `SND_MEMORY` the first argument is a pointer to a WAV image
    // rather than a filename, which is why a byte slice is cast to the string
    // pointer the signature declares. The buffer is `'static` and never freed,
    // which is what `SND_ASYNC` requires of it. `SND_NODEFAULT` stops Windows
    // playing its own error ding if the data is ever rejected.
    unsafe {
        PlaySoundW(
            wave.as_ptr().cast::<u16>(),
            core::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

/// Stops whatever is currently sounding.
///
/// Called before the client unloads. Not for tidiness: the mixer is reading a
/// buffer that lives in this module's own memory, and although the buffer
/// itself outlives the library, there is no reason to leave a sound playing
/// for a client that is gone.
pub fn silence() {
    PENDING.store(NOTHING, Ordering::Release);

    // SAFETY: a null sound with no flags is the documented way to stop
    // playback, and touches nothing of ours.
    unsafe { PlaySoundW(core::ptr::null(), core::ptr::null_mut(), 0) };
}

/// The volume setting as one of the levels a buffer is kept for.
fn level_of(volume: f32) -> u8 {
    if !volume.is_finite() || volume <= 0.0 {
        return 0;
    }
    (volume.min(1.0) * f32::from(LEVELS)).round() as u8
}

/// The rendered note for this pitch and level, built on first use.
fn voice_of(note: Note, level: u8) -> Option<&'static [u8]> {
    let mut voices = VOICES.lock().ok()?;

    if let Some((_, _, wave)) = voices.iter().find(|(n, l, _)| *n == note && *l == level) {
        return Some(wave);
    }

    // Leaked on purpose; see the module's own documentation.
    let wave: &'static [u8] = Box::leak(render(note, f32::from(level) / f32::from(LEVELS)));
    voices.push((note, level, wave));
    Some(wave)
}

/// A complete WAV image of one note.
fn render(note: Note, amplitude: f32) -> Box<[u8]> {
    let samples = (RATE as f32 * SECONDS) as usize;
    let mut pcm = Vec::with_capacity(samples * 2);

    let root = note.root();
    let glide = note.glide();
    let mut phase = 0.0_f32;

    for index in 0..samples {
        let progress = index as f32 / samples as f32;

        // The pitch slides across the note rather than stepping, which is what
        // makes two notes sound like one instrument.
        let pitch = root * (1.0 + (glide - 1.0) * progress);
        phase += core::f32::consts::TAU * pitch / RATE as f32;

        // A soft attack so the note does not click on, and an exponential tail
        // so it does not click off either. A square-edged envelope on an
        // eighty-millisecond tone is heard as two clicks with a tone between
        // them.
        let attack = (progress / 0.06).min(1.0);
        let decay = (-4.5 * progress).exp();

        // A quiet octave above thickens the tone without changing its pitch.
        let voice = phase.sin() + 0.28 * (phase * 2.0).sin();
        let value = voice * attack * decay * amplitude * 0.62;

        let sample = (value.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }

    wrap(&pcm)
}

/// Puts a RIFF header in front of raw sixteen-bit mono samples.
fn wrap(pcm: &[u8]) -> Box<[u8]> {
    const CHANNELS: u16 = 1;
    const BITS: u16 = 16;
    let block = u32::from(CHANNELS * BITS / 8);

    let mut wave = Vec::with_capacity(44 + pcm.len());
    wave.extend_from_slice(b"RIFF");
    wave.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wave.extend_from_slice(b"WAVEfmt ");
    wave.extend_from_slice(&16_u32.to_le_bytes()); // the format chunk's length
    wave.extend_from_slice(&1_u16.to_le_bytes()); // uncompressed PCM
    wave.extend_from_slice(&CHANNELS.to_le_bytes());
    wave.extend_from_slice(&RATE.to_le_bytes());
    wave.extend_from_slice(&(RATE * block).to_le_bytes()); // bytes per second
    wave.extend_from_slice(&(block as u16).to_le_bytes()); // bytes per frame
    wave.extend_from_slice(&BITS.to_le_bytes());
    wave.extend_from_slice(b"data");
    wave.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wave.extend_from_slice(pcm);

    wave.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The samples a rendered note carries, as signed values.
    fn samples(wave: &[u8]) -> Vec<i16> {
        wave[44..]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    #[test]
    fn a_note_is_a_wav_a_mixer_would_accept() {
        let wave = render(Note::Rise, 1.0);

        assert_eq!(&wave[0..4], b"RIFF");
        assert_eq!(&wave[8..12], b"WAVE");
        assert_eq!(&wave[36..40], b"data");

        // Every length in the header has to describe the buffer it is in, or
        // the mixer reads past the end of it.
        let riff = u32::from_le_bytes(wave[4..8].try_into().unwrap()) as usize;
        let data = u32::from_le_bytes(wave[40..44].try_into().unwrap()) as usize;
        assert_eq!(riff, wave.len() - 8);
        assert_eq!(data, wave.len() - 44);
    }

    #[test]
    fn a_note_starts_and_ends_at_silence() {
        // Both ends matter: a waveform that begins or ends away from zero is
        // heard as a click, which is the whole reason for the envelope.
        let wave = render(Note::Rise, 1.0);
        let samples = samples(&wave);

        assert_eq!(samples[0], 0);
        assert!(samples.last().unwrap().abs() < i16::MAX / 20, "{:?}", samples.last());
    }

    #[test]
    fn the_two_notes_are_different_sounds() {
        let rise = samples(&render(Note::Rise, 1.0));
        let fall = samples(&render(Note::Fall, 1.0));

        assert_ne!(rise, fall);
        assert!(Note::Rise.glide() > 1.0, "on should rise");
        assert!(Note::Fall.glide() < 1.0, "off should fall");
    }

    #[test]
    fn volume_scales_the_waveform_and_zero_is_silence() {
        let loud = samples(&render(Note::Rise, 1.0));
        let quiet = samples(&render(Note::Rise, 0.25));

        let peak = |wave: &[i16]| wave.iter().map(|sample| sample.abs()).max().unwrap_or(0);
        assert!(peak(&quiet) < peak(&loud));

        assert_eq!(level_of(0.0), 0);
        assert_eq!(level_of(-1.0), 0);
        assert_eq!(level_of(f32::NAN), 0);
        assert_eq!(level_of(1.0), LEVELS);
        assert_eq!(level_of(4.0), LEVELS, "louder than loud is still loud");
    }

    #[test]
    fn a_note_is_rendered_once_and_kept() {
        let first = voice_of(Note::Fall, 3).expect("a note renders");
        let again = voice_of(Note::Fall, 3).expect("a note renders");

        assert!(core::ptr::eq(first, again), "the second ask should be the cached one");
    }

    #[test]
    fn asking_for_a_note_leaves_it_waiting_rather_than_playing_it() {
        silence();
        play(Note::Rise, 1.0);

        let waiting = PENDING.load(Ordering::Acquire);
        assert_ne!(waiting, NOTHING);
        assert_eq!(waiting >> 8, Note::Rise as u32);
        assert_eq!((waiting & 0xFF) as u8, LEVELS);

        silence();
    }

    #[test]
    fn a_silent_volume_asks_for_nothing_at_all() {
        silence();
        play(Note::Rise, 0.0);

        assert_eq!(PENDING.load(Ordering::Acquire), NOTHING);
    }

    #[test]
    fn only_the_newest_note_is_left_waiting() {
        // `PlaySound` allows one sound at a time, so a note that has not been
        // played by the time the next is asked for would have been cut off by
        // it regardless. Keeping a queue would only delay the same outcome.
        silence();
        play(Note::Rise, 1.0);
        play(Note::Fall, 0.5);

        let waiting = PENDING.load(Ordering::Acquire);
        assert_eq!(waiting >> 8, Note::Fall as u32);

        silence();
    }

    #[test]
    fn silence_drops_whatever_was_waiting() {
        play(Note::Rise, 1.0);
        silence();

        assert_eq!(PENDING.load(Ordering::Acquire), NOTHING);
    }
}
