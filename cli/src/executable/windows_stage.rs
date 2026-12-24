//! Create a private staging directory on the installation volume.

use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit_handle: i32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateDirectoryW(path: *const u16, attributes: *const SecurityAttributes) -> i32;
    fn GetVolumeInformationByHandleW(
        file: *mut c_void,
        volume_name: *mut u16,
        volume_capacity: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        filesystem_name: *mut u16,
        filesystem_capacity: u32,
    ) -> i32;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

pub(super) struct Directory {
    pub path: PathBuf,
    handle: Option<File>,
}

impl Drop for Directory {
    fn drop(&mut self) {
        drop(self.handle.take());
        let _ = std::fs::remove_dir(&self.path);
    }
}

pub(super) fn create(path: PathBuf) -> Result<Directory> {
    // Protect the directory from parent ACL inheritance. Its files inherit
    // access for the owner and SYSTEM only.
    create_with(path, "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)")
}

/// Creates a directory with the access list `specification`, in the notation of Windows (SDDL).
pub(super) fn create_with(path: PathBuf, specification: &str) -> Result<Directory> {
    let parent = path.parent().context("missing staging parent")?;
    let volume = open_directory(parent, 7)?;
    let mut flags = 0;
    // The parent handle is live and flags points to writable storage. All optional outputs are null.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            volume.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error()).context("checking staging volume permissions");
    }
    ensure!(
        flags & FILE_PERSISTENT_ACLS != 0,
        "automatic updates require a volume that enforces Windows ACLs"
    );

    let specification: Vec<u16> = specification.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // The specification is NUL-terminated. The API returns a LocalFree allocation on success.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            specification.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error()).context("building the private staging ACL");
    }
    let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor,
        inherit_handle: 0,
    };
    // The NUL-terminated path and attributes are valid until CreateDirectoryW returns.
    let created = unsafe { CreateDirectoryW(path_wide.as_ptr(), &attributes) };
    let error = std::io::Error::last_os_error();
    // The descriptor allocation is no longer needed after CreateDirectoryW.
    unsafe { LocalFree(descriptor) };
    if created == 0 {
        return Err(error).context("creating a private staging directory");
    }
    let mut dir = Directory { path, handle: None };
    // Keep the staging directory unavailable for rename or deletion while in use.
    dir.handle = Some(open_directory(&dir.path, 3)?);
    Ok(dir)
}

fn open_directory(path: &Path, share: u32) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)
        .with_context(|| format!("opening directory {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_staging_directory_is_private_held_and_removed() {
        let parent = crate::temp::folder("stage", "private");
        let path = parent.join("stage.dir");
        let directory = create(path.clone()).unwrap();
        let payload = path.join("payload.exe");
        fs::write(&payload, "payload").unwrap();
        assert_eq!(fs::read(&payload).unwrap(), b"payload");

        let output = std::process::Command::new("icacls")
            .arg(&path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let acl = String::from_utf8_lossy(&output.stdout).into_owned();
        assert_eq!(acl.matches("(OI)(CI)(F)").count(), 2, "{acl}");
        assert!(!acl.contains("(I)"), "nothing inherited: {acl}");

        assert!(fs::rename(&path, parent.join("moved.dir")).is_err());
        let error = create(path.clone()).err().unwrap();
        assert!(
            format!("{error:#}").contains("creating a private staging directory"),
            "{error:#}"
        );
        assert!(payload.exists(), "an existing directory is left alone");

        fs::remove_file(&payload).unwrap();
        drop(directory);
        assert!(!path.exists());
        fs::remove_dir_all(&parent).unwrap();
        let error = create(path).err().unwrap();
        assert!(
            format!("{error:#}").contains("opening directory"),
            "{error:#}"
        );
    }
}
