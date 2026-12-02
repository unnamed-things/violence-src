//! Finding a field offset by looking at a live object.
//!
//! Some offsets cannot be read out of a disassembly, because nothing in the
//! binary touches them in a way a reader can recognise. They can still be
//! found: take an object the client already has, walk it, and look for a
//! pointer to something whose identity is provable — a class's primary vtable
//! is unique to that class, so an object beginning with it *is* one.
//!
//! The result is logged in the exact form a profile wants, so the answer gets
//! written down once instead of being rediscovered on every launch. Discovery
//! is the fallback; a profile entry always wins.

use violence_core::{info, warn};
use violence_memory::{find_fields_pointing_at, Address};

const TARGET: &str = "discovery";

/// Enough matches to notice an ambiguity, few enough to stay readable.
const LIMIT: usize = 4;

/// A search for one field, run at most once.
///
/// Holds on to whatever it concluded, including "nothing", so a failed search
/// costs one pass rather than one per tick.
#[derive(Debug, Default)]
pub(crate) struct FieldFinder {
    offset: Option<usize>,
    attempted: bool,
}

impl FieldFinder {
    /// The offset already known, from a profile or from a previous search.
    pub(crate) const fn offset(&self) -> Option<usize> {
        self.offset
    }

    /// Accepts an offset the profile already states, skipping the search.
    pub(crate) fn accept(&mut self, offset: usize) {
        self.offset = Some(offset);
        self.attempted = true;
    }

    /// Searches the first `span` bytes of `object` for a pointer to an
    /// instance of `vtable`'s class.
    ///
    /// The span is the caller's to choose, and choosing it too generously is
    /// not harmless: past the end of the object the search is reading whatever
    /// happens to be next, and a stray match there is indistinguishable from a
    /// real one. Pass roughly the size of the object.
    ///
    /// `what` names the field for the log line. Returns the offset if one was
    /// settled on, and does nothing at all on later calls.
    pub(crate) fn search(
        &mut self,
        what: &str,
        object: Address,
        span: usize,
        vtable: Address,
    ) -> Option<usize> {
        if self.attempted {
            return self.offset;
        }
        self.attempted = true;

        let found = find_fields_pointing_at(object, span, vtable, LIMIT);

        match found.as_slice() {
            [] => {
                warn!(TARGET, "{what}: nothing in the first {span:#x} bytes points at one");
            }
            [only] => {
                info!(
                    TARGET,
                    "{what} is at {:#x} (found by search; add it to the profile)",
                    only.offset
                );
                self.offset = Some(only.offset);
            }
            several => {
                // More than one reference is not an answer. Say so, and list
                // them, rather than picking the first and being quietly wrong.
                warn!(TARGET, "{what}: {} candidates, not guessing between them", several.len());
                for candidate in several {
                    warn!(TARGET, "  {:#x} -> {}", candidate.offset, candidate.target);
                }
            }
        }

        self.offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accepted_offset_is_kept_and_stops_searching() {
        let mut finder = FieldFinder::default();
        finder.accept(0x1234);

        assert_eq!(finder.offset(), Some(0x1234));
        // A search now must not disturb the stated answer, even with rubbish.
        assert_eq!(finder.search("field", Address::new(8), 0x40, Address::new(8)), Some(0x1234));
    }

    #[test]
    fn a_fruitless_search_is_only_run_once() {
        let mut finder = FieldFinder::default();

        assert_eq!(finder.search("field", Address::NULL, 0x40, Address::NULL), None);
        assert!(finder.attempted, "a second pass would repeat the cost every tick");
        assert_eq!(finder.offset(), None);
    }

    #[test]
    fn a_single_match_is_adopted() {
        let vtable = [0_usize; 2];
        let vtable_address = Address::from_ptr(vtable.as_ptr());

        let instance = [vtable_address.get(), 0];
        let owner = [0_usize, Address::from_ptr(instance.as_ptr()).get(), 0, 0];

        let mut finder = FieldFinder::default();
        // Exactly the fixture's size: searching past it would be searching
        // the rest of the stack, where a stray match means nothing.
        let span = core::mem::size_of_val(&owner);
        let found =
            finder.search("field", Address::from_ptr(owner.as_ptr()), span, vtable_address);

        assert_eq!(found, Some(0x8));
    }
}
