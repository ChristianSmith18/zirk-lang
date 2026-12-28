//! Storage that only the current user can read or write, for approval keys,
//! records and history. The runtime and the launcher compile this one file.
//!
//! On Windows every directory and file is created with a protected access list
//! for the current user, SYSTEM and Administrators, and is used only while its
//! owner and access list keep it that way. A reparse point is refused. Nothing
//! is repaired: what somebody else could have read or written is an error.
//!
//! On other platforms these functions are the plain filesystem operations; the
//! callers check owner and mode themselves.

#![allow(dead_code)] // Each crate uses its own part of the module.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Refuses an existing file or directory that is not private to the user.
pub(crate) fn verify(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    windows::open_verified(path)?;
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}

/// Creates `path` and its missing parents. An existing directory is left as it
/// is; [`verify`] decides whether it may be used.
pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return windows::create_dir_all(path);
    #[cfg(not(windows))]
    std::fs::create_dir_all(path)
}

/// Creates a file that must not exist yet. `options` carries what the caller
/// asks of other platforms.
pub(crate) fn create_new(options: &OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        let _ = options;
        windows::create_new(path)
    }
    #[cfg(not(windows))]
    options.open(path)
}

/// Opens a file for appending, creating it if needed.
pub(crate) fn append(options: &OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        let _ = options;
        windows::append(path)
    }
    #[cfg(not(windows))]
    options.open(path)
}

/// Waits until no other process changes the approval records in `directory`.
/// The returned file holds the lock until it is dropped.
pub(crate) fn lock(directory: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = append(&options, &directory.join("approvals.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Writes a whole file, replacing what was at `path`.
pub(crate) fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::io::Write;
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        windows::create_new(path)?.write_all(contents)
    }
    #[cfg(not(windows))]
    std::fs::write(path, contents)
}

/// Reads a file, on Windows only if it and its directory are private.
pub(crate) fn read(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    {
        use std::io::Read;
        let mut file = windows::open_verified(path)?;
        if let Some(parent) = path.parent() {
            windows::open_verified(parent)?;
        }
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        Ok(contents)
    }
    #[cfg(not(windows))]
    std::fs::read(path)
}

/// [`read`] for text.
pub(crate) fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
        TokenOwner, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA,
        OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const ACCESS_ALLOWED: u8 = 0;
    const ACCESS_DENIED: u8 = 1;
    const ACCESS_DENIED_OBJECT: u8 = 6;
    const ACCESS_ALLOWED_CALLBACK: u8 = 9;
    const ACCESS_DENIED_CALLBACK: u8 = 10;
    const ACCESS_DENIED_CALLBACK_OBJECT: u8 = 12;

    /// Rights that reveal the contents or let someone change them or the
    /// protection of an object: read, write, append, extended attributes,
    /// delete, delete child, attributes, and changing the list or the owner.
    const PRIVATE_RIGHTS: u32 = 0x1
        | 0x2
        | 0x4
        | 0x8
        | 0x10
        | 0x40
        | 0x100
        | 0x1_0000
        | 0x4_0000
        | 0x8_0000
        | GENERIC_ALL
        | GENERIC_READ
        | GENERIC_WRITE;

    /// SYSTEM, Administrators, and the placeholders that stand for whoever
    /// owns the object.
    const TRUSTED: [&str; 4] = ["S-1-5-18", "S-1-5-32-544", "S-1-3-0", "S-1-3-4"];

    struct Account {
        user: String,
        /// The owner Windows gives what this process creates. It differs from
        /// the user in an elevated process, where it is Administrators.
        default_owner: String,
    }

    /// Memory the system allocated with `LocalAlloc`.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer came from a call documented to need `LocalFree`.
            unsafe { LocalFree(self.0) };
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn refused(path: &Path, why: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "`{}` {why}; approval storage must be private to the current user. Remove it and approve again",
                path.display()
            ),
        )
    }

    fn sid_string(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = null_mut();
        // SAFETY: `sid` points to a valid SID and `text` receives an owned string.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = Local(text.cast());
        let mut length = 0;
        // SAFETY: the string is NUL-terminated and alive while `owned` is.
        unsafe {
            while *text.add(length) != 0 {
                length += 1;
            }
            let string = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            drop(owned);
            Ok(string)
        }
    }

    fn token_information(class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let mut token = null_mut();
        // SAFETY: the pseudo handle of this process is always valid.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // A SID has at most 68 bytes, so this holds either structure.
        let mut buffer = vec![0u64; 32];
        let mut length = 0;
        // SAFETY: the buffer is aligned and its size is the one passed.
        let read = unsafe {
            GetTokenInformation(
                token,
                class,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut length,
            )
        };
        let error = io::Error::last_os_error();
        // SAFETY: the token was opened above.
        unsafe { CloseHandle(token) };
        if read == 0 {
            return Err(error);
        }
        Ok(buffer)
    }

    fn account() -> io::Result<Account> {
        let user = token_information(TokenUser)?;
        let owner = token_information(TokenOwner)?;
        // SAFETY: each buffer holds the structure its class returns, and the
        // SID it points to lies inside the buffer.
        unsafe {
            Ok(Account {
                user: sid_string((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid)?,
                default_owner: sid_string((*owner.as_ptr().cast::<TOKEN_OWNER>()).Owner)?,
            })
        }
    }

    /// A protected list: the current user, SYSTEM and Administrators, and
    /// nothing inherited from the parent.
    fn private_descriptor() -> io::Result<Local> {
        let user = account()?.user;
        let text = format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the text is NUL-terminated and the descriptor is owned here.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Local(descriptor))
    }

    fn attributes(descriptor: &Local) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        }
    }

    fn open(path: &Path, access: u32, disposition: u32, create: bool) -> io::Result<File> {
        let descriptor = create.then(private_descriptor).transpose()?;
        let security = descriptor.as_ref().map(attributes);
        let name = wide(path);
        // SAFETY: the name is NUL-terminated and the attributes outlive the call.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                security.as_ref().map_or(null(), std::ptr::from_ref),
                disposition,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle was just opened and nothing else owns it.
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    /// Checks the object behind an open handle, so what is checked is what is
    /// then used.
    fn check(file: &File, path: &Path) -> io::Result<()> {
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(refused(path, "is a link or another reparse point"));
        }
        let mut owner: PSID = null_mut();
        let mut list: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the handle is open with `READ_CONTROL`; the outputs point
        // into `descriptor`, which is freed after their last use.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut list,
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _descriptor = Local(descriptor);
        let account = account()?;
        let owned = |sid: &str| sid == account.user || sid == account.default_owner;
        if owner.is_null() || !owned(&sid_string(owner)?) {
            return Err(refused(path, "belongs to another account"));
        }
        // No list at all lets everyone do everything.
        if list.is_null() {
            return Err(refused(path, "has no access list"));
        }
        // SAFETY: `list` is a valid ACL inside `descriptor`.
        for index in 0..u32::from(unsafe { (*list).AceCount }) {
            let mut entry: *mut c_void = null_mut();
            // SAFETY: the index is below the entry count.
            if unsafe { GetAce(list, index, &mut entry) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every entry begins with a header.
            match unsafe { (*entry.cast::<ACE_HEADER>()).AceType } {
                ACCESS_DENIED
                | ACCESS_DENIED_OBJECT
                | ACCESS_DENIED_CALLBACK
                | ACCESS_DENIED_CALLBACK_OBJECT => {}
                ACCESS_ALLOWED | ACCESS_ALLOWED_CALLBACK => {
                    let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
                    // SAFETY: both types have this layout, with the SID
                    // starting at `SidStart`.
                    let (mask, sid) = unsafe {
                        (
                            (*allowed).Mask,
                            sid_string(std::ptr::addr_of_mut!((*allowed).SidStart).cast())?,
                        )
                    };
                    if mask & PRIVATE_RIGHTS != 0 && !owned(&sid) && !TRUSTED.contains(&&*sid) {
                        return Err(refused(path, "can be read or written by another account"));
                    }
                }
                _ => return Err(refused(path, "has an access entry that cannot be checked")),
            }
        }
        Ok(())
    }

    pub(super) fn open_verified(path: &Path) -> io::Result<File> {
        let file = open(path, GENERIC_READ, OPEN_EXISTING, false)?;
        check(&file, path)?;
        Ok(file)
    }

    pub(super) fn create_new(path: &Path) -> io::Result<File> {
        open(path, GENERIC_READ | GENERIC_WRITE, CREATE_NEW, true)
    }

    pub(super) fn append(path: &Path) -> io::Result<File> {
        // Write access without `FILE_WRITE_DATA` makes every write append.
        let access = GENERIC_READ | (FILE_GENERIC_WRITE & !FILE_WRITE_DATA);
        let file = open(path, access, OPEN_ALWAYS, true)?;
        check(&file, path)?;
        Ok(file)
    }

    pub(super) fn create_dir_all(path: &Path) -> io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            create_dir_all(parent)?;
        }
        let descriptor = private_descriptor()?;
        let security = attributes(&descriptor);
        let name = wide(path);
        // SAFETY: the name is NUL-terminated and the attributes outlive the call.
        if unsafe { CreateDirectoryW(name.as_ptr(), &security) } == 0 {
            let error = io::Error::last_os_error();
            // Another process may have created it in the meantime.
            if !path.is_dir() {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("zirk-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        create_dir_all(&path).unwrap();
        path
    }

    fn grant(path: &Path, account: &str) {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .args(["/grant", account])
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
    }

    #[test]
    fn what_is_created_is_private_and_readable_by_its_owner() {
        let root = directory("created");
        verify(&root).unwrap();
        let path = root.join("key");
        create_new(&OpenOptions::new(), &path)
            .unwrap()
            .write_all(b"secret")
            .unwrap();
        assert_eq!(read(&path).unwrap(), b"secret");
        append(&OpenOptions::new(), &path)
            .unwrap()
            .write_all(b" more")
            .unwrap();
        assert_eq!(read(&path).unwrap(), b"secret more");
        write(&path, b"new").unwrap();
        assert_eq!(read(&path).unwrap(), b"new");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_another_account_can_read_is_refused() {
        let root = directory("shared");
        let path = root.join("key");
        write(&path, b"secret").unwrap();
        // Everyone, by SID so the system language does not matter.
        grant(&path, "*S-1-1-0:(R)");
        assert_eq!(
            read(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        grant(&root, "*S-1-1-0:(W)");
        assert_eq!(
            verify(&root).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_junction_is_refused() {
        let root = directory("junction");
        let target = root.join("target");
        create_dir_all(&target).unwrap();
        let link = root.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        assert_eq!(
            verify(&link).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_dir(link).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
