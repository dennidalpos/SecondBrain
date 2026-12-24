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
const SE_DACL_PROTECTED: u16 = 0x1000;
const INHERITED_ACE: u8 = 0x10;

#[repr(C)]
struct Acl {
    revision: u8,
    reserved: u8,
    size: u16,
    entries: u16,
    reserved_2: u16,
}

#[repr(C)]
struct AceHeader {
    kind: u8,
    flags: u8,
    size: u16,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetFileSecurityW(
        name: *const u16,
        information: u32,
        descriptor: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: *mut c_void,
        present: *mut i32,
        dacl: *mut *mut Acl,
        defaulted: *mut i32,
    ) -> i32;
    fn SetNamedSecurityInfoW(
        name: *const u16,
        kind: u32,
        information: u32,
        owner: *mut c_void,
        group: *mut c_void,
        dacl: *mut Acl,
        sacl: *mut Acl,
    ) -> u32;
    fn GetSecurityDescriptorControl(
        descriptor: *mut c_void,
        control: *mut u16,
        revision: *mut u32,
    ) -> i32;
    fn GetAce(acl: *mut Acl, index: u32, ace: *mut *mut AceHeader) -> i32;
    fn DeleteAce(acl: *mut Acl, index: u32) -> i32;
}

/// What was set on a file itself: its own entries, and whether it takes those of its folder.
pub(super) struct OwnAccess {
    /// The security descriptor, aligned for its fields; `acl` points into it.
    _descriptor: Vec<u64>,
    acl: *mut Acl,
    protected: bool,
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// The outcome of a function that returns zero on failure.
fn succeeded(result: i32) -> std::io::Result<()> {
    if result == 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

impl OwnAccess {
    /// Reads the list as it is stored. GetNamedSecurityInfoW would present entries inherited
    /// from another folder as entries of the file itself.
    pub(super) fn of(path: &Path) -> Result<Self> {
        let name = wide(path);
        let mut descriptor: Vec<u64> = Vec::new();
        loop {
            let length = u32::try_from(descriptor.len() * 8)?;
            let mut needed = 0;
            // The name is NUL-terminated and the buffer has `length` writable bytes.
            let read = succeeded(unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    descriptor.as_mut_ptr().cast(),
                    length,
                    &mut needed,
                )
            });
            match read {
                Ok(()) => break,
                Err(_) if needed > length => descriptor.resize(needed.div_ceil(8) as usize, 0),
                Err(error) => return Err(error).context("reading the permissions"),
            }
        }
        let start: *mut c_void = descriptor.as_mut_ptr().cast();
        let (mut control, mut revision) = (0, 0);
        let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
        // The buffer holds a valid descriptor and all outputs are writable.
        succeeded(unsafe { GetSecurityDescriptorControl(start, &mut control, &mut revision) })
            .and_then(|()| {
                succeeded(unsafe {
                    GetSecurityDescriptorDacl(start, &mut present, &mut acl, &mut defaulted)
                })
            })
            .context("reading the permissions")?;
        ensure!(
            present != 0 && !acl.is_null(),
            "the file has no access list"
        );
        let mut own = Self {
            _descriptor: descriptor,
            acl,
            protected: control & SE_DACL_PROTECTED != 0,
        };
        if !own.protected {
            own.drop_inherited()
                .context("reading the entries of the access list")?;
        }
        Ok(own)
    }

    /// Removes the inherited entries: they can come from another folder, such as the private
    /// one a build is staged in. Windows adds those of the present folder in `apply`.
    fn drop_inherited(&mut self) -> std::io::Result<()> {
        // The list is live and only read here.
        for index in (0..u32::from(unsafe { (*self.acl).entries })).rev() {
            let mut ace: *mut AceHeader = null_mut();
            // The index is below the number of entries, also after later ones were removed.
            succeeded(unsafe { GetAce(self.acl, index, &mut ace) })?;
            // GetAce succeeded, so the pointer names an entry of the list.
            let inherited = unsafe { (*ace).flags } & INHERITED_ACE != 0;
            if inherited {
                succeeded(unsafe { DeleteAce(self.acl, index) })?;
            }
        }
        Ok(())
    }

    /// Gives `path` these entries, and those of its folder unless the list is protected.
    pub(super) fn apply(&self, path: &Path) -> Result<()> {
        let name = wide(path);
        let inheritance = if self.protected {
            PROTECTED_DACL
        } else {
            UNPROTECTED_DACL
        };
        // The name is NUL-terminated and the list lives as long as `self`.
        let code = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | inheritance,
                null_mut(),
                null_mut(),
                self.acl,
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
