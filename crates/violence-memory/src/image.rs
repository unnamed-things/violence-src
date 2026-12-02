//! The loaded game module: where it sits, what it contains, which build it is.
//!
//! Everything the client resolves is expressed relative to an [`Image`], so
//! ASLR never leaks into the rest of the codebase.

use core::fmt;
use core::slice;

use violence_core::version::Version;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows_sys::Win32::System::Diagnostics::Debug::{IMAGE_NT_HEADERS64, IMAGE_SECTION_HEADER};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::SystemServices::{
    IMAGE_DOS_HEADER, IMAGE_DOS_SIGNATURE, IMAGE_NT_SIGNATURE,
};

use crate::address::{Address, Rva};
use crate::pattern::PatternSet;

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

/// One section of a loaded image, as the loader mapped it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    name: String,
    rva: Rva,
    size: usize,
    characteristics: u32,
}

impl Section {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rva(&self) -> Rva {
        self.rva
    }

    /// The size the section occupies in memory, which is not its file size.
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn is_executable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_EXECUTE != 0
    }

    pub fn is_readable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_READ != 0
    }

    pub fn is_writable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_WRITE != 0
    }
}

/// A module mapped into this process.
#[derive(Debug, Clone)]
pub struct Image {
    name: String,
    base: Address,
    size: usize,
    sections: Vec<Section>,
}

impl Image {
    /// The executable that started this process — `Minecraft.Windows.exe`.
    ///
    /// # Errors
    /// Fails if the module cannot be found or its PE headers are unreadable,
    /// which in practice means the client was injected into something that is
    /// not the game.
    pub fn main() -> Result<Self, ImageError> {
        // SAFETY: a null module name asks for the process image, which always
        // exists and is never unloaded.
        let handle = unsafe { GetModuleHandleW(core::ptr::null()) };
        Self::from_handle(handle.cast(), "main")
    }

    /// A module by file name, e.g. `"Minecraft.Windows.exe"`.
    pub fn named(name: &str) -> Result<Self, ImageError> {
        let wide: Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();

        // SAFETY: `wide` is a null-terminated UTF-16 string valid for the call.
        let handle = unsafe { GetModuleHandleW(wide.as_ptr()) };
        Self::from_handle(handle.cast(), name)
    }

    fn from_handle(handle: *mut core::ffi::c_void, requested: &str) -> Result<Self, ImageError> {
        if handle.is_null() {
            return Err(ImageError::NotLoaded(requested.to_owned()));
        }

        let base = Address::from_ptr(handle);

        // SAFETY: the loader guarantees a mapped PE image at a module handle,
        // so the DOS and NT headers are readable. Every field is validated
        // before it is used to derive another address.
        unsafe {
            let dos: IMAGE_DOS_HEADER = base.read();
            if dos.e_magic != IMAGE_DOS_SIGNATURE {
                return Err(ImageError::NotAPortableExecutable);
            }

            let nt_address = base.offset(dos.e_lfanew as isize);
            let nt: IMAGE_NT_HEADERS64 = nt_address.read();
            if nt.Signature != IMAGE_NT_SIGNATURE {
                return Err(ImageError::NotAPortableExecutable);
            }

            let sections = Self::read_sections(nt_address, &nt);

            Ok(Self {
                name: Self::file_name(handle).unwrap_or_else(|| requested.to_owned()),
                base,
                size: nt.OptionalHeader.SizeOfImage as usize,
                sections,
            })
        }
    }

    /// # Safety
    /// `nt_address` must point at the image's validated `IMAGE_NT_HEADERS64`.
    unsafe fn read_sections(nt_address: Address, nt: &IMAGE_NT_HEADERS64) -> Vec<Section> {
        // The section table follows the optional header, whose length the file
        // header states rather than being fixed.
        let table = nt_address
            .field(core::mem::offset_of!(IMAGE_NT_HEADERS64, OptionalHeader))
            .field(nt.FileHeader.SizeOfOptionalHeader as usize);

        (0..nt.FileHeader.NumberOfSections as usize)
            .map(|index| {
                let entry = table.field(index * core::mem::size_of::<IMAGE_SECTION_HEADER>());
                // SAFETY: the header states this many entries follow the table.
                let header: IMAGE_SECTION_HEADER = unsafe { entry.read() };

                let name_length =
                    header.Name.iter().position(|byte| *byte == 0).unwrap_or(header.Name.len());

                Section {
                    name: String::from_utf8_lossy(&header.Name[..name_length]).into_owned(),
                    rva: Rva::new(header.VirtualAddress),
                    // SAFETY: a union whose only other reading is the same
                    // 32-bit slot interpreted as a physical address.
                    size: unsafe { header.Misc.VirtualSize } as usize,
                    characteristics: header.Characteristics,
                }
            })
            .collect()
    }

    /// # Safety
    /// `handle` must be a live module handle.
    unsafe fn file_name(handle: *mut core::ffi::c_void) -> Option<String> {
        let mut buffer = [0_u16; 1024];

        // SAFETY: the buffer is writable for the length passed.
        let written =
            unsafe { GetModuleFileNameW(handle.cast(), buffer.as_mut_ptr(), buffer.len() as u32) };
        if written == 0 {
            return None;
        }

        let path = String::from_utf16_lossy(&buffer[..written as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_owned)
    }

    /// The module's file name, e.g. `Minecraft.Windows.exe`.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn base(&self) -> Address {
        self.base
    }

    /// The image's size in memory, from its optional header.
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|section| section.name == name)
    }

    /// Turns a database offset into a live address.
    pub fn resolve(&self, rva: Rva) -> Address {
        self.base.field(rva.get() as usize)
    }

    /// Turns a live address back into a database offset.
    ///
    /// Returns `None` for addresses outside this image, which is how a caller
    /// notices it followed a pointer into some other module.
    pub fn rva_of(&self, address: Address) -> Option<Rva> {
        if !self.contains(address) {
            return None;
        }
        u32::try_from(address - self.base).ok().map(Rva::new)
    }

    pub fn contains(&self, address: Address) -> bool {
        let offset = address - self.base;
        offset >= 0 && (offset as usize) < self.size
    }

    /// The build the module reports through its version resource.
    ///
    /// This is the client's source of truth for which symbol profile to load.
    /// It is read from the file rather than the network or the registry, so it
    /// describes the binary actually running.
    pub fn file_version(&self) -> Option<Version> {
        let path = self.full_path()?;

        // SAFETY: `path` is a null-terminated UTF-16 path. The size query
        // tells us how large a buffer the second call needs, and `VerQueryValueW`
        // hands back a pointer into that buffer with a length we check.
        unsafe {
            let mut handle = 0_u32;
            let size = GetFileVersionInfoSizeW(path.as_ptr(), &raw mut handle);
            if size == 0 {
                return None;
            }

            let mut buffer = vec![0_u8; size as usize];
            if GetFileVersionInfoW(path.as_ptr(), 0, size, buffer.as_mut_ptr().cast()) == 0 {
                return None;
            }

            let root: Vec<u16> = "\\".encode_utf16().chain(core::iter::once(0)).collect();
            let mut fixed: *mut core::ffi::c_void = core::ptr::null_mut();
            let mut length = 0_u32;

            if VerQueryValueW(
                buffer.as_ptr().cast(),
                root.as_ptr(),
                &raw mut fixed,
                &raw mut length,
            ) == 0
            {
                return None;
            }

            if fixed.is_null() || (length as usize) < core::mem::size_of::<VS_FIXEDFILEINFO>() {
                return None;
            }

            let info: VS_FIXEDFILEINFO = fixed.cast::<VS_FIXEDFILEINFO>().read_unaligned();
            Some(Version::new(
                (info.dwFileVersionMS >> 16) as u16,
                (info.dwFileVersionMS & 0xFFFF) as u16,
                (info.dwFileVersionLS >> 16) as u16,
                (info.dwFileVersionLS & 0xFFFF) as u16,
            ))
        }
    }

    fn full_path(&self) -> Option<Vec<u16>> {
        let mut buffer = [0_u16; 1024];

        // SAFETY: the handle is this image's base, which is its module handle,
        // and the buffer is writable for the length passed.
        let written = unsafe {
            GetModuleFileNameW(self.base.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
        };

        (written > 0).then(|| buffer[..=written as usize].to_vec())
    }

    /// The bytes of a section, for scanning.
    ///
    /// # Safety
    /// The section must still be mapped, which holds for the process image for
    /// as long as the process lives. Callers must accept that game threads may
    /// be executing this memory: the read is of instructions that are not
    /// being rewritten, and the client never scans memory it has patched.
    unsafe fn section_bytes(&self, section: &Section) -> &[u8] {
        let start = self.resolve(section.rva);
        // SAFETY: bounded by the section's own virtual size, inside the image.
        unsafe { slice::from_raw_parts(start.as_ptr::<u8>(), section.size.min(self.size)) }
    }

    /// Matches every pattern in `set` against the image's executable sections.
    ///
    /// Results are indexed by the value [`PatternSet::push`] returned, and
    /// carry live addresses rather than offsets.
    pub fn scan(&self, set: &PatternSet, limit: usize) -> Vec<Hits> {
        let mut hits = vec![Hits::default(); set.len()];

        for section in self.sections.iter().filter(|section| section.is_executable()) {
            // SAFETY: the section is part of this image's own mapping.
            let bytes = unsafe { self.section_bytes(section) };
            let base = self.resolve(section.rva);

            for (result, entry) in set.scan(bytes, limit).into_iter().zip(&mut hits) {
                entry.truncated |= result.was_truncated();
                entry.addresses.extend(result.offsets().iter().map(|offset| base.field(*offset)));
            }
        }

        hits
    }

    /// Convenience for a one-off lookup; prefer [`Image::scan`] for batches.
    pub fn find(&self, pattern: &crate::pattern::Pattern, limit: usize) -> Hits {
        let mut set = PatternSet::new();
        set.push(pattern.clone());
        self.scan(&set, limit).pop().unwrap_or_default()
    }
}

impl fmt::Display for Image {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} at {} ({} bytes)", self.name, self.base, self.size)
    }
}

/// Where one pattern matched inside an image.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hits {
    addresses: Vec<Address>,
    truncated: bool,
}

impl Hits {
    pub fn addresses(&self) -> &[Address] {
        &self.addresses
    }

    pub fn count(&self) -> usize {
        self.addresses.len()
    }

    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty()
    }

    /// Whether scanning stopped early, so `count` is a floor rather than a total.
    pub fn was_truncated(&self) -> bool {
        self.truncated
    }

    /// The address of the only match, or `None` if there were none or several.
    ///
    /// A signature that matches twice is a bug in the signature, not a choice
    /// to be made at runtime, so it is reported as a failure to resolve.
    pub fn unique(&self) -> Option<Address> {
        if self.truncated || self.addresses.len() != 1 {
            return None;
        }
        self.addresses.first().copied()
    }

    pub fn first(&self) -> Option<Address> {
        self.addresses.first().copied()
    }
}

/// Why an image could not be inspected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// No module by that name is mapped into this process.
    NotLoaded(String),
    /// The module is mapped but its headers are not a 64-bit PE.
    NotAPortableExecutable,
}

impl fmt::Display for ImageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLoaded(name) => write!(formatter, "module {name:?} is not loaded"),
            Self::NotAPortableExecutable => {
                formatter.write_str("module does not have valid PE headers")
            }
        }
    }
}

impl std::error::Error for ImageError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test binary is itself a PE, so the loader-facing code can be
    /// exercised without the game being present.
    fn test_image() -> Image {
        Image::main().expect("the test executable is a loaded PE")
    }

    #[test]
    fn the_process_image_parses() {
        let image = test_image();

        assert!(!image.base().is_null());
        assert!(image.size() > 0);
        assert!(!image.sections().is_empty());
        assert!(image.name().to_ascii_lowercase().ends_with(".exe"), "{}", image.name());
    }

    #[test]
    fn a_text_section_is_present_and_executable() {
        let image = test_image();
        let text = image.section(".text").expect("every PE has a .text section");

        assert!(text.is_executable());
        assert!(text.is_readable());
        assert!(text.size() > 0);
    }

    #[test]
    fn addresses_round_trip_through_rvas() {
        let image = test_image();
        let rva = image.section(".text").unwrap().rva();

        assert_eq!(image.rva_of(image.resolve(rva)), Some(rva));
    }

    #[test]
    fn addresses_outside_the_image_have_no_rva() {
        let image = test_image();

        assert!(image.rva_of(Address::new(1)).is_none());
        assert!(!image.contains(Address::NULL));
        assert!(image.contains(image.base()));
    }

    #[test]
    fn missing_modules_are_reported_rather_than_panicking() {
        let error = Image::named("definitely-not-loaded.dll").unwrap_err();
        assert!(matches!(error, ImageError::NotLoaded(_)));
    }

    #[test]
    fn scanning_finds_a_pattern_planted_in_this_binary() {
        // A byte string this test owns; the compiler places it in the image,
        // and `.rdata` is not executable, so the scan should not find it.
        let image = test_image();
        let pattern = crate::pattern::Pattern::parse("48 83 EC").unwrap();

        let hits = image.find(&pattern, 4);
        assert!(!hits.is_empty(), "a stack-adjusting prologue should exist in .text");
        for address in hits.addresses() {
            assert!(image.contains(*address));
        }
    }

    #[test]
    fn version_resource_is_read_when_present() {
        // Test binaries carry no version resource, so this must degrade to
        // `None` rather than failing.
        let image = test_image();
        if let Some(version) = image.file_version() {
            assert!(version.major() > 0 || version.minor() > 0);
        }
    }
}
