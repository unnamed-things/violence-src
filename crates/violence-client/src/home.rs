//! Choosing somewhere the client can actually write.
//!
//! Minecraft is a packaged app and runs inside an app container, which means
//! the obvious answer — `%APPDATA%` — is readable-in-name-only: the path
//! resolves, the directory may even exist, and every write to it is refused.
//! So is the folder the DLL was injected from. A client that assumes otherwise
//! loses its log and its config silently.
//!
//! What *is* writable is the package's own storage:
//!
//! ```text
//! %LOCALAPPDATA%\Packages\<family>\LocalState   persistent
//! %LOCALAPPDATA%\Packages\<family>\AC\Temp      cleared periodically
//! ```
//!
//! Both are preferred over anything outside the container, `LocalState` first
//! because a configuration that survives a temp sweep is worth more than one
//! that does not. The package is found from the process's own temp directory
//! rather than by name, so this keeps working if the package is ever renamed.
//!
//! Every candidate is settled by trying to write to it, because on Windows
//! that is the only reliable way to know whether a sandboxed process may.

use std::path::{Path, PathBuf};

use violence_core::config::{default_data_directory, is_writable};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

/// The folder name the client keeps its data under.
const FOLDER: &str = "Violence";

/// The folder the client's own DLL was loaded from.
pub(crate) fn module_directory(module: HMODULE) -> Option<PathBuf> {
    let mut buffer = [0_u16; 1024];

    // SAFETY: `module` is this DLL's handle and the buffer is writable for the
    // length passed.
    let written =
        unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
    if written == 0 {
        return None;
    }

    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..written as usize]));
    path.parent().map(PathBuf::from)
}

/// The package directory this process is sandboxed into, if it is.
///
/// Derived from `temp`, which an app container reports as
/// `...\Packages\<family>\AC\Temp`. Anything that does not match that shape is
/// an ordinary process with an ordinary temp directory.
fn package_root(temp: &Path) -> Option<PathBuf> {
    if temp.file_name()? != "Temp" {
        return None;
    }

    let container = temp.parent()?;
    if container.file_name()? != "AC" {
        return None;
    }

    let family = container.parent()?;
    (family.parent()?.file_name()? == "Packages").then(|| family.to_path_buf())
}

/// Every place worth trying, in order of preference.
///
/// Takes its inputs rather than reading the environment so that the ordering
/// can be tested without mutating process-wide state.
fn candidates(
    explicit: Option<PathBuf>,
    module_directory: Option<PathBuf>,
    temp: &Path,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    // An explicit choice always wins.
    if let Some(explicit) = explicit {
        candidates.push(explicit);
    }

    // Inside the sandbox, where writes are actually permitted.
    if let Some(package) = package_root(temp) {
        candidates.push(package.join("LocalState").join(FOLDER));
        candidates.push(temp.join(FOLDER));
    }

    // Beside the DLL, which makes an install on an unsandboxed host portable.
    if let Some(directory) = module_directory {
        candidates.push(directory.join(FOLDER));
    }

    // The conventional location, for hosts that are not sandboxed at all.
    candidates.push(default_data_directory());

    // A plain temp directory. Last resort: fine for a log, poor for a config.
    candidates.push(temp.join(FOLDER));

    candidates.dedup();
    candidates
}

/// Picks the best writable location.
///
/// Returns the chosen path and every candidate that was rejected, so the
/// caller can say what it tried.
pub(crate) fn choose(module: HMODULE) -> (PathBuf, Vec<PathBuf>) {
    let temp = std::env::temp_dir();
    let explicit = std::env::var_os("VIOLENCE_HOME").map(PathBuf::from);
    let mut rejected = Vec::new();

    for candidate in candidates(explicit, module_directory(module), &temp) {
        if is_writable(&candidate) {
            return (candidate, rejected);
        }
        rejected.push(candidate);
    }

    // Nothing worked. Hand back the conventional path anyway; the caller will
    // fail to open its log and say so, which beats refusing to start.
    (default_data_directory(), rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTAINER_TEMP: &str =
        r"C:\Users\u\AppData\Local\Packages\microsoft.minecraftuwp_8wekyb3d8bbwe\AC\Temp";

    #[test]
    fn a_container_temp_reveals_its_package() {
        let package = package_root(Path::new(CONTAINER_TEMP)).expect("recognised as a package");

        assert!(package.ends_with("microsoft.minecraftuwp_8wekyb3d8bbwe"));
        assert!(package.join("LocalState").ends_with("LocalState"));
    }

    #[test]
    fn an_ordinary_temp_directory_is_not_a_package() {
        assert!(package_root(Path::new(r"C:\Users\u\AppData\Local\Temp")).is_none());
        assert!(package_root(Path::new(r"C:\Temp")).is_none());
        assert!(package_root(Path::new(r"C:\")).is_none());
    }

    #[test]
    fn inside_a_container_persistent_storage_is_preferred_over_temp() {
        let temp = Path::new(CONTAINER_TEMP);
        let order = candidates(None, None, temp);

        let local_state = order
            .iter()
            .position(|path| path.starts_with(package_root(temp).unwrap().join("LocalState")))
            .expect("LocalState is a candidate");
        let container_temp =
            order.iter().position(|path| path.starts_with(temp)).expect("temp is a candidate");

        assert!(local_state < container_temp, "{order:?}");
    }

    #[test]
    fn container_storage_outranks_everything_outside_it() {
        let temp = Path::new(CONTAINER_TEMP);
        let order =
            candidates(None, Some(PathBuf::from(r"C:\Violence\target\release")), temp);

        let package = package_root(temp).unwrap();
        let inside = order.iter().position(|path| path.starts_with(&package)).unwrap();
        let beside_dll =
            order.iter().position(|path| path.starts_with(r"C:\Violence")).unwrap();

        assert!(inside < beside_dll, "{order:?}");
    }

    #[test]
    fn an_ordinary_host_prefers_the_dll_folder_then_appdata() {
        let temp = Path::new(r"C:\Users\u\AppData\Local\Temp");
        let dll = PathBuf::from(r"D:\clients");
        let order = candidates(None, Some(dll.clone()), temp);

        assert_eq!(order.first(), Some(&dll.join(FOLDER)));
        assert_eq!(order.get(1), Some(&default_data_directory()));
        assert_eq!(order.last(), Some(&temp.join(FOLDER)));
    }

    #[test]
    fn an_explicit_choice_comes_first() {
        let explicit = PathBuf::from(r"E:\violence");
        let order = candidates(Some(explicit.clone()), None, Path::new(CONTAINER_TEMP));

        assert_eq!(order.first(), Some(&explicit));
    }
}
