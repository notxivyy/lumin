//! With private commit nearly exhausted the driver can defer a pipeline even
//! with many GiB of physical RAM available. A two-sided copy that sends its
//! own bytes can back its CPU side with a temporary file. The GPU continues
//! to read the submission's upload and its own card resource.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
};

const MIN_BYTES: u64 = 1 << 20;
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);

pub(super) fn requested(size: u64) -> bool {
    size >= MIN_BYTES && crate::asked_for!("VICTORY_CARD_CPU_FILE")
}

fn directory() -> io::Result<&'static Path> {
    static DIR: OnceLock<io::Result<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().canonicalize()?;
        victory_pipeline::ensure_outside_repo(&dir).map_err(io::Error::other)?;
        Ok(dir)
    }).as_deref().map_err(io::Error::other)
}

pub(crate) fn usage() -> (u64, u64) {
    (LIVE_BYTES.load(Ordering::Relaxed), FALLBACKS.load(Ordering::Relaxed))
}

pub(super) struct Mirror {
    address: usize,
    size: u64,
    // tempfile_in opens this with FILE_FLAG_DELETE_ON_CLOSE. Drop releases
    // the view before this last file handle is closed.
    _file: File,
}

impl Mirror {
    pub(super) fn allocate(size: u64) -> Option<Self> {
        match directory().and_then(|dir| Self::map(dir, size)) {
            Ok(mirror) => Some(mirror),
            Err(error) => {
                let n = FALLBACKS.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::warn!(n, size, %error, "file-backed CPU mirror unavailable, using ordinary allocation");
                }
                None
            }
        }
    }

    fn map(dir: &Path, size: u64) -> io::Result<Self> {
        let file = tempfile::tempfile_in(dir)?;
        file.set_len(size)?;
        // SAFETY: a fresh, writable file, held for the lifetime of the view.
        let section = unsafe {
            CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READWRITE, 0, 0, std::ptr::null())
        };
        if section.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call transfers ownership of this section handle.
        let section = unsafe { OwnedHandle::from_raw_handle(section) };
        // SAFETY: the complete file is mapped for writing. A successful view
        // retains the section even after the local section handle closes.
        let view = unsafe { MapViewOfFile(section.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 0) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        LIVE_BYTES.fetch_add(size, Ordering::Relaxed);
        Ok(Self { address: view.Value as usize, size, _file: file })
    }

    pub(super) fn data(&self) -> *mut u8 {
        self.address as *mut u8
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        // SAFETY: this owner drops only after the last user of the view is gone.
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.address as *mut _ }) };
        LIVE_BYTES.fetch_sub(self.size, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_mirrors_are_zeroed_independent_and_deleted_after_unmapping() {
        let dir = tempfile::tempdir_in(directory().unwrap()).unwrap();
        let size = MIN_BYTES as usize;
        let a = Mirror::map(dir.path(), MIN_BYTES).unwrap();
        let b = Mirror::map(dir.path(), MIN_BYTES).unwrap();
        assert_ne!(a.data(), b.data());
        // SAFETY: two private writable mappings of size bytes owned by this test.
        unsafe {
            let first = std::slice::from_raw_parts_mut(a.data(), size);
            let second = std::slice::from_raw_parts_mut(b.data(), size);
            assert!(first.iter().chain(second.iter()).all(|&byte| byte == 0));
            first.fill(0x66);
            second.fill(0xe1);
            assert!(first.iter().all(|&byte| byte == 0x66));
        }
        drop(a);
        // SAFETY: b still owns its view, independent of a.
        assert!(unsafe { std::slice::from_raw_parts(b.data(), size) }.iter().all(|&byte| byte == 0xe1));
        drop(b);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        // A zero-sized file cannot be mapped. That path also releases its temporary file.
        assert!(Mirror::map(dir.path(), 0).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
