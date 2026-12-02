//! The font the interface is set in, and what a laid-out string measures.
//!
//! The client ships its own typeface rather than asking for one by name, and
//! that is the difference between an interface that looks designed and one
//! that looks like a debug overlay. A name is a request the machine is free to
//! answer with anything it has — on a machine without the family, DirectWrite
//! substitutes silently and the layout the menu was drawn against is not the
//! layout on screen. Bytes compiled into the DLL cannot be substituted, cannot
//! be missing, and need nothing installed.
//!
//! Registration goes through DirectWrite's in-memory font file loader, which
//! is the modern route and needs no COM class of the client's own: a loader, a
//! font set built from the embedded files, and a collection built from the
//! set. The collection is then handed to every text format, so the family
//! names below only ever resolve to these two faces.

use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory5, IDWriteFontCollection, IDWriteInMemoryFontFileLoader,
    IDWriteTextLayout, DWRITE_TEXT_METRICS,
};

/// Space Grotesk Medium: the ordinary reading weight.
const MEDIUM: &[u8] = include_bytes!("../assets/space-grotesk-medium.ttf");

/// Space Grotesk Bold, for names and anything that has to land first.
const BOLD: &[u8] = include_bytes!("../assets/space-grotesk-bold.ttf");

/// The family the medium face reports.
///
/// Not the same string as the bold one's, and that is the font's doing rather
/// than a mistake here: the medium file names itself a family in its own
/// right. Under DirectWrite's weight-stretch-style model that makes two
/// families, so the client asks for the one it wants by name instead of
/// asking one family for two weights.
pub const FAMILY_REGULAR: &str = "Space Grotesk Medium";

/// The family the bold face reports.
pub const FAMILY_BOLD: &str = "Space Grotesk";

/// The typeface, registered with DirectWrite and kept alive.
///
/// The loader is held for the same reason the collection is: it stays
/// registered with the factory for as long as anything can ask the collection
/// for a face, and dropping it early would leave the collection pointing at a
/// loader that is gone.
pub struct Library {
    _loader: IDWriteInMemoryFontFileLoader,
    collection: IDWriteFontCollection,
}

impl core::fmt::Debug for Library {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_struct("Library").finish_non_exhaustive()
    }
}

impl Library {
    /// Registers the embedded faces with `factory`.
    ///
    /// # Errors
    /// If the factory is too old for the in-memory loader, or a face is
    /// rejected. Either way the caller falls back to whatever the system will
    /// give it, which is worse-looking rather than broken.
    pub fn install(factory: &IDWriteFactory) -> windows::core::Result<Self> {
        let factory5: IDWriteFactory5 = factory.cast()?;

        // SAFETY: a live factory; the loader is created and immediately
        // registered with the same factory it was made by.
        let loader = unsafe { factory5.CreateInMemoryFontFileLoader() }?;
        // SAFETY: as above.
        unsafe { factory.RegisterFontFileLoader(&loader) }?;

        // SAFETY: as above.
        let builder = unsafe { factory5.CreateFontSetBuilder() }?;

        for face in [MEDIUM, BOLD] {
            // SAFETY: the data is a `'static` slice in this module's own
            // image, so it outlives every reference the loader keeps to it —
            // which is why no owner object is needed.
            let file = unsafe {
                loader.CreateInMemoryFontFileReference(
                    factory,
                    face.as_ptr().cast(),
                    face.len() as u32,
                    None::<&windows::core::IUnknown>,
                )
            }?;
            // SAFETY: the file was made by this loader for this factory.
            unsafe { builder.AddFontFile(&file) }?;
        }

        // SAFETY: the set is built from files this factory knows about.
        let set = unsafe { builder.CreateFontSet() }?;
        // SAFETY: as above.
        let collection = unsafe { factory5.CreateFontCollectionFromFontSet(&set) }?;

        // Kept as the base interface: it is the only one a text format will
        // take, and nothing here needs what the newer one adds.
        Ok(Self { _loader: loader, collection: collection.cast()? })
    }

    /// The collection every text format is made against.
    pub const fn collection(&self) -> &IDWriteFontCollection {
        &self.collection
    }
}

/// A family name as DirectWrite wants it: null-terminated UTF-16.
pub fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Borrows a null-terminated buffer as a pointer DirectWrite will accept.
pub fn as_pcwstr(buffer: &[u16]) -> PCWSTR {
    PCWSTR(buffer.as_ptr())
}

/// How large a laid-out string is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub width: f32,
    pub height: f32,
}

impl Metrics {
    /// Measures a layout, or `None` if the layout will not say.
    pub fn of(layout: &IDWriteTextLayout) -> Option<Self> {
        let mut metrics = DWRITE_TEXT_METRICS::default();

        // SAFETY: a live layout writing into a live local of the type it
        // expects.
        unsafe { layout.GetMetrics(&raw mut metrics) }.ok()?;

        Some(Self {
            // Including trailing whitespace, because a string that ends in a
            // space occupies that space on screen — a caller placing something
            // after it needs the width it will actually take.
            width: metrics.widthIncludingTrailingWhitespace,
            height: metrics.height,
        })
    }
}
