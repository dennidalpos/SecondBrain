//! The access list of the installed executable, carried over to the file that replaces it.

use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use std::io::Error;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;

const SE_FILE_OBJECT: u32 = 1;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL: u32 = 0x8000_0000;
const UNPROTECTED_DACL: u32 = 0x2000_0000;
const SE_DACL_PRESENT: u16 = 0x0004;
const SE_DACL_AUTO_INHERITED: u16 = 0x0400;
const SE_DACL_PROTECTED: u16 = 0x1000;
const INHERITED_ACE: u8 = 0x10;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetFileSecurityW(
        name: *const u16,
        information: u32,
        descriptor: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn SetNamedSecurityInfoW(
        name: *const u16,
        kind: u32,
        information: u32,
        owner: *mut c_void,
        group: *mut c_void,
        dacl: *const c_void,
        sacl: *const c_void,
    ) -> u32;
}

/// An access list as it is stored with a file.
#[derive(Debug, PartialEq)]
struct Access {
    revision: u8,
    /// The entries as stored, without the mark of an inherited one.
    entries: Vec<Entry>,
    /// The list does not take the entries of the folder.
    protected: bool,
    /// Inherited entries carry a mark. Older lists have none, so there an inherited entry looks
    /// like one of the file itself.
    marked: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    bytes: Vec<u8>,
    inherited: bool,
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

impl Access {
    /// Reads the list as it is stored. GetNamedSecurityInfoW would present entries inherited
    /// from another folder as entries of the file itself.
    fn of(path: &Path) -> Result<Self> {
        let name = wide(path);
        // Whole numbers of 32 bits, because the descriptor must be aligned for its fields.
        let mut buffer: Vec<u32> = Vec::new();
        loop {
            let length = u32::try_from(buffer.len() * 4)?;
            let mut needed = 0;
            // The name is NUL-terminated and the buffer has `length` writable bytes.
            let ok = unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    buffer.as_mut_ptr().cast(),
                    length,
                    &mut needed,
                )
            };
            if ok != 0 {
                break;
            }
            let error = Error::last_os_error();
            if needed <= length {
                return Err(error).context("reading the permissions");
            }
            buffer.resize(needed.div_ceil(4) as usize, 0);
        }
        let bytes: Vec<u8> = buffer.iter().flat_map(|n| n.to_le_bytes()).collect();
        Self::parse(&bytes).context("the file has no readable access list")
    }

    /// Reads a self-relative security descriptor; None when it is cut or has no list.
    fn parse(descriptor: &[u8]) -> Option<Self> {
        let control = u16_at(descriptor, 2)?;
        let offset = u32::from_le_bytes(descriptor.get(16..20)?.try_into().ok()?) as usize;
        if control & SE_DACL_PRESENT == 0 || offset == 0 {
            return None;
        }
        let list = descriptor.get(offset..)?;
        let list = list.get(..usize::from(u16_at(list, 2)?))?;
        let mut entries = Vec::new();
        let mut rest = list.get(8..)?;
        for _ in 0..u16_at(list, 4)? {
            let size = usize::from(u16_at(rest, 2)?);
            // An entry has at least its header, and a length in whole numbers of 32 bits.
            if size < 4 || size % 4 != 0 || size > rest.len() {
                return None;
            }
            let (entry, next) = rest.split_at(size);
            let mut bytes = entry.to_vec();
            let inherited = bytes[1] & INHERITED_ACE != 0;
            bytes[1] &= !INHERITED_ACE;
            entries.push(Entry { bytes, inherited });
            rest = next;
        }
        Some(Self {
            revision: *list.first()?,
            entries,
            protected: control & SE_DACL_PROTECTED != 0,
            marked: control & SE_DACL_AUTO_INHERITED != 0,
        })
    }

    fn has(&self, entry: &Entry) -> bool {
        self.entries.iter().any(|own| own.bytes == entry.bytes)
    }

    /// Gives `path` these entries, and those of its folder unless the list is protected.
    fn apply(&self, path: &Path) -> Result<()> {
        let size = 8 + self.entries.iter().map(|e| e.bytes.len()).sum::<usize>();
        let mut list = vec![self.revision, 0];
        list.extend(u16::try_from(size)?.to_le_bytes());
        list.extend(u16::try_from(self.entries.len())?.to_le_bytes());
        list.extend([0, 0]);
        list.extend(self.entries.iter().flat_map(|e| &e.bytes));
        let list: Vec<u32> = list
            .as_chunks()
            .0
            .iter()
            .map(|n| u32::from_le_bytes(*n))
            .collect();
        let name = wide(path);
        let inheritance = if self.protected {
            PROTECTED_DACL
        } else {
            UNPROTECTED_DACL
        };
        // The name is NUL-terminated; the list is complete, aligned and live for the call.
        let code = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | inheritance,
                null_mut(),
                null_mut(),
                list.as_ptr().cast(),
                null_mut(),
            )
        };
        ensure!(
            code == 0,
            "setting the permissions: {}",
            Error::from_raw_os_error(code as i32)
        );
        Ok(())
    }
}

/// What was set on the installed file itself, read before it is replaced.
pub(super) struct OwnAccess(Access);

impl OwnAccess {
    /// `staged` is the file that will replace `installed`.
    pub(super) fn of(installed: &Path, staged: &Path) -> Result<Self> {
        let mut own = Access::of(installed)?;
        if own.protected {
            return Ok(Self(own));
        }
        // Inherited entries can come from another folder: an earlier version left those of its
        // private staging folder. Windows adds those of the present folder in `apply`.
        own.entries.retain(|entry| !entry.inherited);
        if !own.marked {
            let private = Access::of(staged)?;
            if own.entries.iter().all(|entry| private.has(entry)) {
                own.entries.clear();
            }
        }
        Ok(Self(own))
    }

    pub(super) fn apply(mut self, path: &Path) -> Result<()> {
        self.0.apply(path)?;
        if self.0.protected {
            return Ok(());
        }
        // Inherited entries without a mark were taken for own ones, and are now there twice.
        // The mark of the list does not tell: on some versions of Windows a replacement sets it
        // and keeps such entries. They go in a second step, so that the file is never more open
        // than it should be. Beside an entry that denies, a second one can matter: all stay.
        let mut folder = Access::of(path)?;
        folder.entries.retain(|entry| entry.inherited);
        if folder.entries.iter().any(|entry| entry.bytes[0] != 0) {
            return Ok(());
        }
        let before = self.0.entries.len();
        self.0.entries.retain(|entry| !folder.has(entry));
        if self.0.entries.len() < before {
            self.0.apply(path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_descriptor_is_refused() {
        let file = crate::temp::folder("acl", "parse").join("file");
        std::fs::write(&file, "").unwrap();
        let access = Access::of(&file).unwrap();
        assert!(!access.entries.is_empty());

        // A descriptor with one entry of eight bytes in its list.
        let mut whole = vec![1, 0, 0x04, 0x84];
        whole.extend([0; 12]);
        whole.extend(20u32.to_le_bytes());
        whole.extend([2, 0, 16, 0, 1, 0, 0, 0]);
        whole.extend([0, INHERITED_ACE, 8, 0, 1, 2, 3, 4]);
        let read = Access::parse(&whole).unwrap();
        assert!(read.marked && !read.protected);
        assert!(read.entries[0].inherited);
        assert_eq!(read.entries[0].bytes, [0, 0, 8, 0, 1, 2, 3, 4]);
        for length in 0..whole.len() {
            assert_eq!(Access::parse(&whole[..length]), None, "{length}");
        }
        for (at, value) in [
            (2, 0),
            (16, 0),
            (16, 255),
            (24, 2),
            (30, 0),
            (30, 6),
            (30, 12),
        ] {
            let mut broken = whole.clone();
            broken[at] = value;
            assert_eq!(Access::parse(&broken), None, "byte {at} = {value}");
        }
    }
}
