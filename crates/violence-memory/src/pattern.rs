//! Masked byte-pattern matching, in the notation IDA and every signature dump
//! already use: `48 89 5C 24 ? 57 48 83 EC ?`.
//!
//! Patterns are how the client survives a game update. An RVA is only true for
//! one build; a pattern describes the code itself, so it usually keeps
//! resolving after Mojang shuffles the binary around.
//!
//! Resolving a hundred symbols means matching a hundred patterns against tens
//! of megabytes of `.text`. Doing that one pattern at a time is the obvious
//! approach and the slow one, so [`PatternSet`] matches them all in a single
//! pass — see its documentation for how.

use core::fmt;
use std::collections::HashMap;

/// A byte sequence with wildcard positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// Wildcard positions hold zero and are never compared.
    bytes: Vec<u8>,
    mask: Vec<bool>,
    /// Index of the first byte that must match; wildcards before it are still
    /// part of the pattern's length but cost nothing to check.
    anchor: usize,
}

impl Pattern {
    /// Parses `48 8B ? ?`. Wildcards may be written `?` or `??`, and byte
    /// values may be upper or lower case.
    pub fn parse(text: &str) -> Result<Self, PatternError> {
        let mut bytes = Vec::new();
        let mut mask = Vec::new();

        for token in text.split_whitespace() {
            if token.chars().all(|character| character == '?') {
                bytes.push(0);
                mask.push(false);
            } else {
                let value = u8::from_str_radix(token, 16)
                    .map_err(|_| PatternError::InvalidToken(token.to_owned()))?;
                bytes.push(value);
                mask.push(true);
            }
        }

        if bytes.is_empty() {
            return Err(PatternError::Empty);
        }

        let anchor = mask.iter().position(|required| *required).ok_or(PatternError::AllWildcards)?;

        Ok(Self { bytes, mask, anchor })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Renders back to the notation [`Pattern::parse`] accepts.
    pub fn to_signature(&self) -> String {
        use core::fmt::Write as _;

        let mut signature = String::with_capacity(self.len() * 3);

        for (index, (byte, required)) in self.bytes.iter().zip(&self.mask).enumerate() {
            if index > 0 {
                signature.push(' ');
            }
            if *required {
                // Writing into the buffer avoids a temporary String per byte.
                let _ = write!(signature, "{byte:02X}");
            } else {
                signature.push('?');
            }
        }

        signature
    }

    /// Whether the pattern matches `haystack` starting at `start`.
    pub fn matches_at(&self, haystack: &[u8], start: usize) -> bool {
        let Some(window) = haystack.get(start..start + self.len()) else {
            return false;
        };

        self.bytes
            .iter()
            .zip(&self.mask)
            .zip(window)
            .all(|((expected, required), actual)| !required || expected == actual)
    }

    /// The offset of the first match, if any.
    pub fn find_first(&self, haystack: &[u8]) -> Option<usize> {
        self.find_all(haystack, 1).first().copied()
    }

    /// The offsets of up to `limit` matches, in ascending order.
    ///
    /// A limit is mandatory because a loose pattern against a large image can
    /// otherwise produce millions of hits and exhaust memory.
    pub fn find_all(&self, haystack: &[u8], limit: usize) -> Vec<usize> {
        let mut hits = Vec::new();
        if limit == 0 || haystack.len() < self.len() {
            return hits;
        }

        let anchor_byte = self.bytes[self.anchor];
        let last_start = haystack.len() - self.len();

        for position in self.anchor..=last_start + self.anchor {
            if haystack[position] != anchor_byte {
                continue;
            }

            let start = position - self.anchor;
            if self.matches_at(haystack, start) {
                hits.push(start);
                if hits.len() == limit {
                    break;
                }
            }
        }

        hits
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_signature())
    }
}

/// Why a signature string could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternError {
    /// The string contained no tokens.
    Empty,
    /// Every position was a wildcard, so the pattern would match anywhere.
    AllWildcards,
    /// A token was neither a wildcard nor a hexadecimal byte.
    InvalidToken(String),
}

impl fmt::Display for PatternError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("signature is empty"),
            Self::AllWildcards => formatter.write_str("signature is entirely wildcards"),
            Self::InvalidToken(token) => write!(formatter, "{token:?} is not a hexadecimal byte"),
        }
    }
}

impl std::error::Error for PatternError {}

/// The result of scanning for one pattern.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matches {
    offsets: Vec<usize>,
    /// Set when the pattern hit its match limit, so a caller can tell "one
    /// match" from "one match and we stopped looking".
    truncated: bool,
}

impl Matches {
    pub fn offsets(&self) -> &[usize] {
        &self.offsets
    }

    pub fn count(&self) -> usize {
        self.offsets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    pub fn was_truncated(&self) -> bool {
        self.truncated
    }

    /// The offset of the only match.
    ///
    /// Returns `None` when there was no match *or* more than one, which is the
    /// question a symbol resolver actually wants answered: an ambiguous
    /// signature is as unusable as an absent one.
    pub fn unique(&self) -> Option<usize> {
        if self.truncated || self.offsets.len() != 1 {
            return None;
        }
        self.offsets.first().copied()
    }

    pub fn first(&self) -> Option<usize> {
        self.offsets.first().copied()
    }
}

/// A batch of patterns matched against one haystack in a single pass.
///
/// # Why a set rather than a loop
///
/// Each pattern is filed under the first two consecutive bytes it requires —
/// two bytes rather than one because half the functions in an MSVC binary
/// start `48`, and a one-byte index would put them all in the same bucket. The
/// scan then walks the haystack once, and at each position only considers the
/// handful of patterns whose key matches the bytes actually there.
///
/// Patterns without two adjacent fixed bytes fall back to a one-byte key.
#[derive(Debug)]
pub struct PatternSet {
    patterns: Vec<Pattern>,
    /// Keyed by two-byte value; each entry holds `(pattern index, anchor)`.
    wide: HashMap<u16, Vec<Candidate>>,
    /// Keyed by single byte, for patterns with no adjacent fixed pair.
    narrow: Vec<Vec<Candidate>>,
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    pattern: usize,
    /// Distance from the start of the pattern to the indexed byte.
    anchor: usize,
}

impl Default for PatternSet {
    fn default() -> Self {
        Self::new()
    }
}

impl PatternSet {
    pub fn new() -> Self {
        Self { patterns: Vec::new(), wide: HashMap::new(), narrow: vec![Vec::new(); 256] }
    }

    pub fn len(&self) -> usize {
        self.patterns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Adds a pattern and returns the index its results will appear under.
    pub fn push(&mut self, pattern: Pattern) -> usize {
        let index = self.patterns.len();

        if let Some((key, anchor)) = Self::wide_key(&pattern) {
            self.wide.entry(key).or_default().push(Candidate { pattern: index, anchor });
        } else {
            let anchor = pattern.anchor;
            self.narrow[pattern.bytes[anchor] as usize].push(Candidate { pattern: index, anchor });
        }

        self.patterns.push(pattern);
        index
    }

    /// The first position with two adjacent required bytes, and their key.
    fn wide_key(pattern: &Pattern) -> Option<(u16, usize)> {
        let anchor = pattern.mask.windows(2).position(|pair| pair[0] && pair[1])?;
        let key = u16::from_le_bytes([pattern.bytes[anchor], pattern.bytes[anchor + 1]]);
        Some((key, anchor))
    }

    /// Matches every pattern against `haystack` in one pass.
    ///
    /// Results are indexed by the value [`PatternSet::push`] returned. Each
    /// pattern stops collecting after `limit` hits.
    pub fn scan(&self, haystack: &[u8], limit: usize) -> Vec<Matches> {
        let mut results = vec![Matches::default(); self.patterns.len()];
        if haystack.is_empty() || limit == 0 {
            return results;
        }

        for position in 0..haystack.len() {
            let byte = haystack[position];

            let bucket = &self.narrow[byte as usize];
            if !bucket.is_empty() {
                Self::test(bucket, &self.patterns, haystack, position, limit, &mut results);
            }

            // The final byte cannot start a two-byte key; a pattern filed in
            // the wide index is longer than one byte anyway, so nothing that
            // would have matched there is lost.
            if let Some(next) = haystack.get(position + 1) {
                let key = u16::from_le_bytes([byte, *next]);
                if let Some(bucket) = self.wide.get(&key) {
                    Self::test(bucket, &self.patterns, haystack, position, limit, &mut results);
                }
            }
        }

        results
    }

    fn test(
        bucket: &[Candidate],
        patterns: &[Pattern],
        haystack: &[u8],
        position: usize,
        limit: usize,
        results: &mut [Matches],
    ) {
        for candidate in bucket {
            let entry = &mut results[candidate.pattern];
            if entry.truncated {
                continue;
            }

            let Some(start) = position.checked_sub(candidate.anchor) else {
                continue;
            };

            if patterns[candidate.pattern].matches_at(haystack, start) {
                entry.offsets.push(start);
                entry.truncated = entry.offsets.len() >= limit;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAYSTACK: &[u8] = &[
        0x00, 0x48, 0x89, 0x5C, 0x24, 0x08, 0x90, //  1: 48 89 5C 24 ?
        0x48, 0x89, 0x5C, 0x24, 0x10, 0xCC, //        7: same, different displacement
        0x48, 0x8B, 0xC4, 0xCC, //                   13: 48 8B C4
    ];

    #[test]
    fn parses_wildcards_in_both_notations() {
        let pattern = Pattern::parse("48 ? 5C ?? 08").unwrap();
        assert_eq!(pattern.len(), 5);
        assert_eq!(pattern.to_signature(), "48 ? 5C ? 08");
    }

    #[test]
    fn rejects_unusable_signatures() {
        assert_eq!(Pattern::parse(""), Err(PatternError::Empty));
        assert_eq!(Pattern::parse("? ? ?"), Err(PatternError::AllWildcards));
        assert!(matches!(Pattern::parse("48 ZZ"), Err(PatternError::InvalidToken(_))));
    }

    #[test]
    fn finds_every_match_in_order() {
        let pattern = Pattern::parse("48 89 5C 24 ?").unwrap();
        assert_eq!(pattern.find_all(HAYSTACK, 8), vec![1, 7]);
        assert_eq!(pattern.find_first(HAYSTACK), Some(1));
    }

    #[test]
    fn honours_the_match_limit() {
        let pattern = Pattern::parse("48 89 5C 24 ?").unwrap();
        assert_eq!(pattern.find_all(HAYSTACK, 1), vec![1]);
        assert!(pattern.find_all(HAYSTACK, 0).is_empty());
    }

    #[test]
    fn a_leading_wildcard_still_anchors_correctly() {
        let pattern = Pattern::parse("? 89 5C 24").unwrap();
        assert_eq!(pattern.find_all(HAYSTACK, 8), vec![1, 7]);
    }

    #[test]
    fn patterns_never_match_past_the_end() {
        let pattern = Pattern::parse("48 8B C4 CC ?? ??").unwrap();
        assert!(pattern.find_first(HAYSTACK).is_none(), "would run off the end");
    }

    #[test]
    fn set_scan_agrees_with_scanning_one_at_a_time() {
        let signatures = ["48 89 5C 24 ?", "48 8B C4", "? 89 5C 24 10", "CC"];

        let mut set = PatternSet::new();
        let indices: Vec<usize> = signatures
            .iter()
            .map(|signature| set.push(Pattern::parse(signature).unwrap()))
            .collect();

        let batch = set.scan(HAYSTACK, 16);

        for (signature, index) in signatures.iter().zip(indices) {
            let expected = Pattern::parse(signature).unwrap().find_all(HAYSTACK, 16);
            assert_eq!(batch[index].offsets(), expected, "{signature}");
        }
    }

    #[test]
    fn unique_distinguishes_ambiguous_from_absent() {
        let mut set = PatternSet::new();
        let ambiguous = set.push(Pattern::parse("48 89 5C 24 ?").unwrap());
        let singular = set.push(Pattern::parse("48 8B C4").unwrap());
        let absent = set.push(Pattern::parse("DE AD BE EF").unwrap());

        let results = set.scan(HAYSTACK, 16);

        assert_eq!(results[ambiguous].count(), 2);
        assert_eq!(results[ambiguous].unique(), None);
        assert_eq!(results[singular].unique(), Some(13));
        assert_eq!(results[absent].unique(), None);
        assert!(results[absent].is_empty());
    }

    #[test]
    fn truncation_is_reported_so_it_cannot_look_unique() {
        let mut set = PatternSet::new();
        let index = set.push(Pattern::parse("48 89 5C 24 ?").unwrap());

        let results = set.scan(HAYSTACK, 1);
        assert_eq!(results[index].count(), 1);
        assert!(results[index].was_truncated());
        assert_eq!(results[index].unique(), None, "a truncated hit is not a unique hit");
    }

    #[test]
    fn scanning_an_empty_set_or_haystack_is_harmless() {
        assert!(PatternSet::new().scan(HAYSTACK, 4).is_empty());

        let mut set = PatternSet::new();
        set.push(Pattern::parse("48").unwrap());
        assert!(set.scan(&[], 4)[0].is_empty());
    }

    #[test]
    fn a_match_ending_at_the_last_byte_is_still_found() {
        let mut set = PatternSet::new();
        let single = set.push(Pattern::parse("CC").unwrap());
        let wide = set.push(Pattern::parse("8B C4").unwrap());

        let results = set.scan(&[0x48, 0x8B, 0xC4, 0xCC], 4);
        assert_eq!(results[single].offsets(), [3], "a hit on the final byte");
        assert_eq!(results[wide].offsets(), [1]);
    }
}
