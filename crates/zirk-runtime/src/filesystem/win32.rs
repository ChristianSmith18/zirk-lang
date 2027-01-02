//! Windows host calls behind locks, watchers, temporary resources and
//! no-replace moves.
//!
//! Names are always opened relative to an already-open parent handle, as one
//! component and without following a reparse point, so the object acted on is
//! the one inside the authorized directory.

use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use cap_std::fs::Dir;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    FileRenameInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION,
    ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED,
    ERROR_NOTIFY_ENUM_DIR, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    RtlNtStatusToDosError, UNICODE_STRING, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
    GetLengthSid, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
    OBJECT_INHERIT_ACE, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FULL_DIR_INFO, FILE_ID_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES,
    FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo, FileBasicInfo, FileDispositionInfo,
    FileDispositionInfoEx, FileFullDirectoryInfo, FileFullDirectoryRestartInfo, FileIdInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, ReOpenFile,
    ReadDirectoryChangesW, SYNCHRONIZE, SetFileInformationByHandle, UnlockFileEx,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, IO_STATUS_BLOCK, OVERLAPPED,
};
use windows_sys::Win32::System::Kernel::OBJ_CASE_INSENSITIVE;
use windows_sys::Win32::System::SystemServices::{
    FILE_PERSISTENT_ACLS, SECURITY_DESCRIPTOR_REVISION,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent, SetEvent,
    WaitForMultipleObjects,
};

use super::{FsError, MAX_DIRECTORY_DEPTH, MAX_DIRECTORY_ENTRIES, map_io, notify_records};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// The single byte every `std.fs` lock covers. Windows range locks are
/// mandatory, so the range lies far past any file content: reads and writes
/// stay unaffected and the lock behaves as an advisory one.
const LOCK_OFFSET_HIGH: u32 = 0x7FFF_FFFF;
/// Bit of a reparse tag that marks a link naming another object.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// Largest buffer a watch on a network share accepts.
const WATCH_BUFFER_WORDS: usize = 16 * 1024;

fn raw(handle: &impl AsRawHandle) -> HANDLE {
    handle.as_raw_handle() as HANDLE
}

/// The error of the last Win32 call. A filesystem that does not implement the
/// call is the one case reported as `Unsupported`.
fn error_from(error: io::Error) -> FsError {
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED) => {
            FsError::Unsupported
        }
        _ => map_io(error),
    }
}

fn last_error() -> FsError {
    error_from(io::Error::last_os_error())
}

fn status_error(status: i32) -> FsError {
    // SAFETY: a pure conversion of a status value.
    let code = unsafe { RtlNtStatusToDosError(status) };
    error_from(io::Error::from_raw_os_error(code as i32))
}

/// Takes ownership of a handle a successful call returned.
fn owned(handle: HANDLE) -> Result<OwnedHandle, FsError> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    // SAFETY: the handle is valid and no one else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.cast()) })
}

/// A second file object for the file behind `handle`, so no path is resolved
/// again. It does not serve for a directory: see [`reopen_directory`].
fn reopen(handle: &impl AsRawHandle, access: u32, flags: u32) -> Result<OwnedHandle, FsError> {
    // SAFETY: the source handle is live for the call.
    owned(unsafe { ReOpenFile(raw(handle), access, SHARE_ALL, flags) })
}

fn information<T: Default>(
    handle: &impl AsRawHandle,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> Result<T, FsError> {
    let mut value = T::default();
    // SAFETY: `value` is writable for exactly the size passed, and `class`
    // is the one that fills a `T`.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            raw(handle),
            class,
            (&raw mut value).cast(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(last_error())
    } else {
        Ok(value)
    }
}

fn set_information<T>(
    handle: &impl AsRawHandle,
    class: FILE_INFO_BY_HANDLE_CLASS,
    value: &T,
) -> io::Result<()> {
    // SAFETY: `value` is readable for exactly the size passed, and `class`
    // is the one that reads a `T`.
    let ok = unsafe {
        SetFileInformationByHandle(
            raw(handle),
            class,
            (value as *const T).cast(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[repr(C)]
#[derive(Default)]
struct AttributeTag {
    attributes: u32,
    tag: u32,
}
const _: () = assert!(size_of::<AttributeTag>() == size_of::<FILE_ATTRIBUTE_TAG_INFO>());

#[repr(C)]
#[derive(Default)]
struct FileId {
    volume: u64,
    id: [u8; 16],
}
const _: () = assert!(size_of::<FileId>() == size_of::<FILE_ID_INFO>());

/// The identity of one open object: volume and file index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    volume: u64,
    file: [u8; 16],
}

pub(super) fn identity(handle: &impl AsRawHandle) -> Result<Identity, FsError> {
    if let Ok(info) = information::<FileId>(handle, FileIdInfo) {
        return Ok(Identity {
            volume: info.volume,
            file: info.id,
        });
    }
    // Filesystems without 128-bit ids still report the 64-bit index.
    // SAFETY: an all-zero value is a valid output buffer.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is live and `info` is writable.
    if unsafe { GetFileInformationByHandle(raw(handle), &mut info) } == 0 {
        return Err(last_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    let mut file = [0; 16];
    file[..8].copy_from_slice(&index.to_le_bytes());
    Ok(Identity {
        volume: u64::from(info.dwVolumeSerialNumber),
        file,
    })
}

/// Whether the handle is a symbolic link, junction or other name surrogate.
pub(super) fn is_link(handle: &impl AsRawHandle) -> Result<bool, FsError> {
    let info: AttributeTag = information(handle, FileAttributeTagInfo)?;
    Ok(info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && info.tag & NAME_SURROGATE != 0)
}

/// `NtCreateFile` for one component below `parent`. No Win32 name rewriting
/// applies, and a reparse point is opened itself.
fn open_at(
    parent: &impl AsRawHandle,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    security: Option<&SECURITY_DESCRIPTOR>,
) -> Result<std::fs::File, FsError> {
    let wide = name.encode_wide().collect::<Vec<_>>();
    let special = |unit: u16| matches!(unit, 0 | 0x2F | 0x3A | 0x5C);
    if wide.is_empty() || wide.iter().any(|unit| special(*unit)) || name == "." || name == ".." {
        return Err(FsError::InvalidPath);
    }
    Ok(create_at(
        parent,
        wide,
        access,
        disposition,
        options | FILE_SYNCHRONOUS_IO_NONALERT,
        security,
    )?
    .into())
}

/// A second file object for the directory behind `handle`, so no path is
/// resolved again: an empty name below it is the directory itself. The object
/// is for overlapped calls when `overlapped` is set.
fn reopen_directory(
    handle: &impl AsRawHandle,
    access: u32,
    overlapped: bool,
) -> Result<OwnedHandle, FsError> {
    let waiting = if overlapped {
        0
    } else {
        FILE_SYNCHRONOUS_IO_NONALERT
    };
    create_at(
        handle,
        Vec::new(),
        access,
        FILE_OPEN,
        FILE_DIRECTORY_FILE | FILE_OPEN_FOR_BACKUP_INTENT | waiting,
        None,
    )
}

/// `NtCreateFile` with a name whose units were checked by the caller.
fn create_at(
    parent: &impl AsRawHandle,
    mut wide: Vec<u16>,
    access: u32,
    disposition: u32,
    options: u32,
    security: Option<&SECURITY_DESCRIPTOR>,
) -> Result<OwnedHandle, FsError> {
    let bytes = u16::try_from(wide.len() * 2).map_err(|_| FsError::InvalidPath)?;
    let object_name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: raw(parent),
        ObjectName: &object_name,
        Attributes: OBJ_CASE_INSENSITIVE as u32,
        SecurityDescriptor: security.map_or(null(), |descriptor| {
            (descriptor as *const SECURITY_DESCRIPTOR).cast()
        }),
        SecurityQualityOfService: null(),
    };
    let mut handle: HANDLE = null_mut();
    // SAFETY: an all-zero status block is a valid output buffer.
    let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer refers to a local that outlives this synchronous
    // call, and `security` outlives it through its borrow.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            SHARE_ALL,
            disposition,
            options | FILE_OPEN_REPARSE_POINT,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(status_error(status));
    }
    owned(handle)
}

/// Opens the entry `name` itself, a file or a directory.
pub(super) fn open_entry(
    parent: &impl AsRawHandle,
    name: &OsStr,
    access: u32,
) -> Result<std::fs::File, FsError> {
    open_at(
        parent,
        name,
        access | FILE_READ_ATTRIBUTES,
        FILE_OPEN,
        FILE_OPEN_FOR_BACKUP_INTENT,
        None,
    )
}

/// Renames in one system call that fails when the destination exists, so
/// neither path changes on failure.
pub(super) fn rename_no_replace(
    source_parent: &Dir,
    source_name: &OsStr,
    destination_parent: &Dir,
    destination_name: &OsStr,
) -> Result<(), FsError> {
    #[repr(C)]
    struct Header {
        replace: u32,
        root: HANDLE,
        length: u32,
    }
    const NAME_OFFSET: usize = offset_of!(Header, length) + size_of::<u32>();

    let name = destination_name.encode_wide().collect::<Vec<_>>();
    // A separator or `:` would name another directory or a data stream.
    let special = |unit: &u16| matches!(*unit, 0 | 0x2F | 0x3A | 0x5C);
    if name.is_empty() || name.len() > 255 || name.iter().any(special) {
        return Err(FsError::InvalidPath);
    }
    let source = open_entry(source_parent, source_name, DELETE)?;
    let length = NAME_OFFSET + name.len() * 2;
    // `FILE_RENAME_INFORMATION` needs pointer alignment.
    let mut buffer = vec![0u64; length.max(size_of::<Header>() + 2).div_ceil(8)];
    let base = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: the buffer is aligned and holds the header followed by the
    // whole name.
    unsafe {
        base.cast::<Header>().write(Header {
            replace: 0,
            root: raw(destination_parent),
            length: (name.len() * 2) as u32,
        });
        std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(NAME_OFFSET).cast(), name.len());
    }
    // SAFETY: an all-zero status block is a valid output buffer.
    let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: both handles are live and the buffer covers the length passed.
    let status = unsafe {
        NtSetInformationFile(
            raw(&source),
            &mut status_block,
            base.cast(),
            (buffer.len() * 8) as u32,
            FileRenameInformation,
        )
    };
    if status < 0 {
        Err(status_error(status))
    } else {
        Ok(())
    }
}

/// Marks the open entry for deletion, read-only ones included. The handle
/// needs `DELETE` and `FILE_WRITE_ATTRIBUTES`.
fn delete(entry: &std::fs::File) -> Result<(), FsError> {
    let posix = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    let Err(error) = set_information(entry, FileDispositionInfoEx, &posix) else {
        return Ok(());
    };
    if !matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED)
    ) {
        return Err(map_io(error));
    }
    // Older filesystems: clear the read-only attribute, then delete.
    let mut basic = information::<Basic>(entry, FileBasicInfo)?;
    let original = basic.0.FileAttributes;
    if original & FILE_ATTRIBUTE_READONLY != 0 {
        basic.0.FileAttributes = (original & !FILE_ATTRIBUTE_READONLY) | FILE_ATTRIBUTE_NORMAL;
        set_information(entry, FileBasicInfo, &basic.0).map_err(error_from)?;
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    set_information(entry, FileDispositionInfo, &disposition).map_err(|error| {
        basic.0.FileAttributes = original;
        let _ = set_information(entry, FileBasicInfo, &basic.0);
        error_from(error)
    })
}

struct Basic(FILE_BASIC_INFO);

impl Default for Basic {
    fn default() -> Self {
        // SAFETY: the structure is plain integers, so zero is valid.
        Self(unsafe { std::mem::zeroed() })
    }
}

/// A protected DACL that grants the current user full access and nothing to
/// anyone else, inherited by everything created below.
pub(super) struct OwnerOnly {
    descriptor: Box<SECURITY_DESCRIPTOR>,
    /// Referenced by `descriptor`, so both live as long as this value.
    _acl: Vec<u32>,
    _user: Vec<u64>,
}

impl OwnerOnly {
    pub(super) fn for_current_user() -> Result<Self, FsError> {
        let mut token: HANDLE = null_mut();
        // SAFETY: the pseudo handle is always valid and `token` is writable.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(last_error());
        }
        let token = owned(token)?;
        let mut size = 0;
        // SAFETY: a null buffer of size zero only asks for the size.
        unsafe { GetTokenInformation(raw(&token), TokenUser, null_mut(), 0, &mut size) };
        let mut user = vec![0u64; (size as usize).div_ceil(8).max(1)];
        // SAFETY: the buffer is aligned and at least `size` bytes long.
        if unsafe {
            GetTokenInformation(
                raw(&token),
                TokenUser,
                user.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        } == 0
        {
            return Err(last_error());
        }
        // SAFETY: a successful call wrote a `TOKEN_USER` whose SID points
        // into `user`, which this value keeps alive.
        let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        // SAFETY: `sid` is the valid SID read above.
        let sid_length = unsafe { GetLengthSid(sid) } as usize;
        let acl_bytes = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + sid_length;
        let mut acl = vec![0u32; acl_bytes.div_ceil(4)];
        let acl_pointer = acl.as_mut_ptr().cast::<ACL>();
        // SAFETY: an all-zero descriptor is overwritten by the initializer.
        let mut descriptor: Box<SECURITY_DESCRIPTOR> = Box::new(unsafe { std::mem::zeroed() });
        let pointer = (&raw mut *descriptor).cast();
        // SAFETY: the ACL buffer is aligned and large enough for one ACE with
        // this SID; the descriptor, ACL and SID outlive `self`.
        let ok = unsafe {
            InitializeAcl(acl_pointer, (acl.len() * 4) as u32, ACL_REVISION) != 0
                && AddAccessAllowedAceEx(
                    acl_pointer,
                    ACL_REVISION,
                    OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                    FILE_ALL_ACCESS,
                    sid,
                ) != 0
                && InitializeSecurityDescriptor(pointer, SECURITY_DESCRIPTOR_REVISION) != 0
                && SetSecurityDescriptorOwner(pointer, sid, 0) != 0
                && SetSecurityDescriptorDacl(pointer, 1, acl_pointer, 0) != 0
                && SetSecurityDescriptorControl(pointer, SE_DACL_PROTECTED, SE_DACL_PROTECTED) != 0
        };
        if !ok {
            return Err(last_error());
        }
        Ok(Self {
            descriptor,
            _acl: acl,
            _user: user,
        })
    }
}

/// `Unsupported` unless the volume stores access control lists: without them
/// a temporary cannot be limited to the current user.
pub(super) fn require_access_control(directory: &Dir) -> Result<(), FsError> {
    let mut flags = 0;
    // SAFETY: only the flags output is requested; every other buffer is null
    // with size zero.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            raw(directory),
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
        return Err(last_error());
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(FsError::Unsupported);
    }
    Ok(())
}

/// Creates `name` below `parent`, failing when it exists. The returned handle
/// only reads attributes, so it never blocks another opener; it keeps the
/// file index from being reused while the resource lives.
pub(super) fn create_private(
    parent: &Dir,
    name: &OsStr,
    directory: bool,
    security: &OwnerOnly,
) -> Result<std::fs::File, FsError> {
    open_at(
        parent,
        name,
        FILE_READ_ATTRIBUTES,
        FILE_CREATE,
        if directory {
            FILE_DIRECTORY_FILE | FILE_OPEN_FOR_BACKUP_INTENT
        } else {
            FILE_NON_DIRECTORY_FILE
        },
        Some(&security.descriptor),
    )
}

/// The same for a file that whoever creates it reads and writes.
pub(super) fn create_private_to_write(
    parent: &Dir,
    name: &OsStr,
    security: &OwnerOnly,
) -> Result<std::fs::File, FsError> {
    open_at(
        parent,
        name,
        GENERIC_READ | GENERIC_WRITE,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE,
        Some(&security.descriptor),
    )
}

fn is_plain_directory(handle: &std::fs::File) -> Result<bool, FsError> {
    let info: AttributeTag = information(handle, FileAttributeTagInfo)?;
    Ok(info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
        && info.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

/// The names in an open directory, read from the handle itself. It needs
/// `FILE_LIST_DIRECTORY` access.
fn names_in(directory: &OwnedHandle, limit: u64) -> Result<Vec<OsString>, FsError> {
    const NAME_OFFSET: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let mut buffer = vec![0u64; 8 * 1024];
    let size = buffer.len() * 8;
    let mut class = FileFullDirectoryRestartInfo;
    let mut names = Vec::new();
    loop {
        // SAFETY: the buffer is aligned and writable for the size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                raw(directory),
                class,
                buffer.as_mut_ptr().cast(),
                size as u32,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(names);
            }
            return Err(error_from(error));
        }
        class = FileFullDirectoryInfo;
        let mut offset = 0;
        loop {
            // SAFETY: the system wrote a chain of records inside the buffer,
            // each with its name directly after the fixed part.
            let (next, name) = unsafe {
                let base = buffer.as_ptr().cast::<u8>().add(offset);
                let record = base.cast::<FILE_FULL_DIR_INFO>();
                let length = (&raw const (*record).FileNameLength).read_unaligned() as usize;
                if offset + NAME_OFFSET + length > size {
                    return Err(FsError::Io);
                }
                let name = std::slice::from_raw_parts(base.add(NAME_OFFSET).cast(), length / 2);
                (
                    (&raw const (*record).NextEntryOffset).read_unaligned() as usize,
                    OsString::from_wide(name),
                )
            };
            if name != "." && name != ".." {
                if names.len() as u64 >= limit {
                    return Err(FsError::Limit);
                }
                names.push(name);
            }
            if next == 0 {
                break;
            }
            offset += next;
        }
    }
}

fn remove_contents(
    directory: &std::fs::File,
    depth: u32,
    visited: &mut u64,
    authorize: &dyn Fn() -> Result<(), FsError>,
) -> Result<(), FsError> {
    if depth > MAX_DIRECTORY_DEPTH {
        return Err(FsError::Limit);
    }
    let listing = reopen_directory(directory, FILE_LIST_DIRECTORY, false)?;
    let names = names_in(&listing, MAX_DIRECTORY_ENTRIES - *visited)?;
    *visited += names.len() as u64;
    for name in names {
        authorize()?;
        // Opened below `directory`, never by path.
        let child = open_entry(directory, &name, DELETE | FILE_WRITE_ATTRIBUTES)?;
        // A link is removed itself and never entered.
        if is_plain_directory(&child)? {
            remove_contents(&child, depth + 1, visited, authorize)?;
        }
        authorize()?;
        delete(&child)?;
    }
    Ok(())
}

/// Deletes the temporary `name` if it is still the object that was created.
/// The identity is checked on the same handle that deletes.
pub(super) fn remove_owned(
    parent: &Dir,
    name: &OsStr,
    expected: Identity,
    directory: bool,
    authorize: &dyn Fn() -> Result<(), FsError>,
) -> Result<(), FsError> {
    let entry = open_entry(parent, name, DELETE | FILE_WRITE_ATTRIBUTES)?;
    if identity(&entry)? != expected {
        return Err(FsError::InvalidPath);
    }
    if directory {
        remove_contents(&entry, 0, &mut 0, authorize)?;
    }
    authorize()?;
    delete(&entry)
}

fn lock_region() -> OVERLAPPED {
    // SAFETY: an all-zero `OVERLAPPED` is a valid request at offset zero.
    let mut region: OVERLAPPED = unsafe { std::mem::zeroed() };
    region.Anonymous.Anonymous.OffsetHigh = LOCK_OFFSET_HIGH;
    region
}

/// A file object of its own for one lock: closing it releases the lock, and
/// waiting on it never serializes I/O on the file it came from.
pub(super) fn lock_file(
    file: &cap_std::fs::File,
    exclusive: bool,
) -> Result<cap_std::fs::File, FsError> {
    let access = if exclusive {
        GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    let handle = reopen(file, access, 0)?;
    Ok(cap_std::fs::File::from_std(handle.into()))
}

/// One non-blocking attempt; `false` means another handle holds the lock.
pub(super) fn try_lock(file: &cap_std::fs::File, exclusive: bool) -> Result<bool, FsError> {
    let mut region = lock_region();
    let mut flags = LOCKFILE_FAIL_IMMEDIATELY;
    if exclusive {
        flags |= LOCKFILE_EXCLUSIVE_LOCK;
    }
    // SAFETY: the handle is synchronous and live, so `region` is used only
    // during this call.
    if unsafe { LockFileEx(raw(file), flags, 0, 1, 0, &mut region) } != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        return Ok(false);
    }
    Err(error_from(error))
}

pub(super) fn unlock(file: &cap_std::fs::File) -> Result<(), FsError> {
    let mut region = lock_region();
    // SAFETY: as in `try_lock`.
    if unsafe { UnlockFileEx(raw(file), 0, 1, 0, &mut region) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// What a directory watch reports.
pub(super) enum Notice {
    /// A change named relative to the watched directory.
    Change(char, std::path::PathBuf),
    /// Changes were lost; the consumer must rescan.
    Overflow,
    /// The watched directory no longer exists at its approved path.
    Gone,
    Failed(FsError),
}

fn event() -> Result<OwnedHandle, FsError> {
    // SAFETY: an unnamed manual-reset event with default security.
    owned(unsafe { CreateEventW(null(), 1, 0, null()) })
}

/// One overlapped `ReadDirectoryChangesW` loop on its own thread. Dropping it
/// cancels the pending read and waits until the kernel is done with the buffer.
pub(super) struct DirectoryWatch {
    stop: Arc<OwnedHandle>,
    worker: Option<JoinHandle<()>>,
}

impl DirectoryWatch {
    /// Returns once the first read is pending, so later changes are recorded.
    pub(super) fn start(
        directory: &Dir,
        recursive: bool,
        in_place: impl Fn(&OwnedHandle) -> bool + Send + 'static,
        mut notify: impl FnMut(Notice) + Send + 'static,
    ) -> Result<Self, FsError> {
        let handle = reopen_directory(directory, FILE_LIST_DIRECTORY, true)?;
        let stop = Arc::new(event()?);
        let completed = event()?;
        let stopped = Arc::clone(&stop);
        let (ready, started) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("zirk-fs-watch".to_owned())
            .spawn(move || {
                let events = [&*stopped, &completed];
                watch(&handle, events, recursive, ready, &in_place, &mut notify);
            })
            .map_err(map_io)?;
        let watch = Self {
            stop,
            worker: Some(worker),
        };
        started.recv().map_err(|_| FsError::Io)??;
        Ok(watch)
    }
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        // SAFETY: the event lives as long as `self.stop`.
        unsafe { SetEvent(raw(&*self.stop)) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn watch(
    directory: &OwnedHandle,
    [stop, completed]: [&OwnedHandle; 2],
    recursive: bool,
    ready: mpsc::SyncSender<Result<(), FsError>>,
    in_place: &dyn Fn(&OwnedHandle) -> bool,
    notify: &mut dyn FnMut(Notice),
) {
    const FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_CREATION
        | FILE_NOTIFY_CHANGE_SECURITY;
    // The system requires `DWORD` alignment.
    let mut buffer = vec![0u32; WATCH_BUFFER_WORDS];
    let mut ready = Some(ready);
    loop {
        // SAFETY: an all-zero `OVERLAPPED` is a valid request.
        let mut request: OVERLAPPED = unsafe { std::mem::zeroed() };
        request.hEvent = raw(completed);
        // SAFETY: `buffer` and `request` are not moved, freed or read until
        // `GetOverlappedResult` reports this request finished below.
        let issued = unsafe {
            ResetEvent(raw(completed));
            ReadDirectoryChangesW(
                raw(directory),
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 4) as u32,
                i32::from(recursive),
                FILTER,
                null_mut(),
                &mut request,
                None,
            )
        };
        if issued == 0 {
            let error = last_error();
            match ready.take() {
                Some(ready) => drop(ready.send(Err(error))),
                None => notify(Notice::Failed(error)),
            }
            return;
        }
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        let handles = [raw(stop), raw(completed)];
        // SAFETY: both events are live for the whole wait.
        let signalled = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
        let mut length = 0;
        if signalled != WAIT_OBJECT_0 + 1 {
            // SAFETY: waiting for the cancelled request to finish keeps
            // `buffer` and `request` alive until the kernel releases them.
            unsafe {
                CancelIoEx(raw(directory), &request);
                GetOverlappedResult(raw(directory), &request, &mut length, 1);
            }
            return;
        }
        // SAFETY: the completion event is signalled, so the request is done.
        if unsafe { GetOverlappedResult(raw(directory), &request, &mut length, 1) } == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_NOTIFY_ENUM_DIR) => {
                    notify(Notice::Overflow);
                    continue;
                }
                Some(ERROR_ACCESS_DENIED) => notify(Notice::Gone),
                _ => notify(Notice::Failed(error_from(error))),
            }
            return;
        }
        if !in_place(directory) {
            notify(Notice::Gone);
            return;
        }
        // SAFETY: the kernel wrote `length` bytes into `buffer` and no request
        // is pending.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<u8>(),
                (length as usize).min(buffer.len() * 4),
            )
        };
        // Zero bytes mean the system's own buffer overflowed.
        match (length, notify_records::parse(bytes)) {
            (0, _) | (_, None) => notify(Notice::Overflow),
            (_, Some(records)) => {
                for record in records {
                    let name = OsString::from_wide(&record.name);
                    notify(Notice::Change(record.marker, name.into()));
                }
            }
        }
    }
}
