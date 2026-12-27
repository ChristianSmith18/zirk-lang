//! Operations that exist in a blocking and a suspending form.
//!
//! Both forms run [`perform`] on owned Rust values, so their authority, bounds
//! and results cannot differ. Only [`emit`] creates managed objects, always on
//! the calling thread.

use std::sync::{Arc, Mutex, PoisonError};

use zirk_runtime_core::permission_grant::FilesystemScopeExtent;

use super::paths::{self, Style};
use super::single::{self, Cancelled};
use super::*;

/// Added to an operation id to request its suspending form.
pub(super) const ASYNC_OFFSET: i32 = 1_000;

pub(super) enum Argument {
    Text(String),
    Bytes(Vec<u8>),
    Word(u64),
}

pub(super) enum Value {
    Unit,
    Scalar(u64),
    Text(String),
    MaybeText(Option<String>),
    /// A line, or the end of the file.
    Line(Option<String>),
    List(Vec<String>),
    Bytes(Vec<u8>),
    Metadata(cap_std::fs::Metadata),
}

/// Argument kinds of each operation: `s` String, `b` bytes, `w` scalar.
fn signature(operation: i32) -> Option<&'static str> {
    Some(match operation {
        PATH_JOIN | PATH_WITH_NAME | PATH_WITH_STEM | PATH_WITH_EXTENSION => "ssw",
        PATH_COMPONENTS | PATH_PARENT | PATH_NAME | PATH_NORMALIZE | PATH_STEM | PATH_EXTENSION => {
            "sw"
        }
        PATH_ABSOLUTE | PATH_CANONICALIZE | PATH_DISPLAY | PATH_TO_TEXT | PATH_NATIVE_BYTES => "s",
        PATH_FROM_NATIVE_BYTES => "b",
        PATH_SAME_FILE => "ss",
        FILE_READ_LINE | FILE_METADATA_HANDLE => "w",
        FILE_EXISTS | FILE_METADATA_PATH | FILE_REMOVE => "s",
        FILE_WRITE_BYTES_ATOMIC => "sb",
        FILE_WRITE_TEXT_ATOMIC => "ss",
        FILE_COPY | FILE_MOVE | DIRECTORY_MOVE => "ssw",
        DIRECTORY_CREATE | DIRECTORY_CREATE_ALL | DIRECTORY_IS_EMPTY | DIRECTORY_REMOVE => "s",
        DIRECTORY_SIZE => "swww",
        DIRECTORY_COPY => "sswww",
        DIRECTORY_REMOVE_ALL | DIRECTORY_WATCH => "sww",
        LINK_IS_LINK | LINK_READ_TARGET => "s",
        LINK_CREATE => "ssw",
        FILE_SET_READONLY => "sw",
        TEMP_CREATE_FILE | TEMP_CREATE_DIRECTORY => "s",
        TEMP_CLEANUP => "w",
        _ => return None,
    })
}

pub(super) fn handles(operation: i32) -> bool {
    // A blocking line read keeps its own path over the shared handle table.
    operation != FILE_READ_LINE && signature(operation).is_some()
}

/// Copies managed arguments into owned values.
///
/// # Safety
/// Every `s` and `b` word must be a live managed String or byte Array.
pub(super) unsafe fn arguments(operation: i32, args: &[i64]) -> Result<Vec<Argument>, FsError> {
    let signature = signature(operation).ok_or(FsError::Unsupported)?;
    if signature.len() != args.len() {
        return Err(FsError::InvalidOptions);
    }
    signature
        .bytes()
        .enumerate()
        .map(|(index, kind)| {
            Ok(match kind {
                b's' => Argument::Text(unsafe { argument_string(args, index)? }),
                b'b' => Argument::Bytes(unsafe { argument_bytes(args, index)? }),
                _ => Argument::Word(argument_u64(args, index)?),
            })
        })
        .collect()
}

struct Arguments(Vec<Argument>);

impl Arguments {
    fn text(&self, index: usize) -> Result<&str, FsError> {
        match self.0.get(index) {
            Some(Argument::Text(value)) => Ok(value),
            _ => Err(FsError::InvalidOptions),
        }
    }

    fn bytes(&self, index: usize) -> Result<&[u8], FsError> {
        match self.0.get(index) {
            Some(Argument::Bytes(value)) => Ok(value),
            _ => Err(FsError::InvalidOptions),
        }
    }

    fn word(&self, index: usize) -> Result<u64, FsError> {
        match self.0.get(index) {
            Some(Argument::Word(value)) => Ok(*value),
            _ => Err(FsError::InvalidOptions),
        }
    }

    fn flag(&self, index: usize) -> Result<bool, FsError> {
        Ok(self.word(index)? != 0)
    }

    fn depth(&self, index: usize) -> Result<u32, FsError> {
        u32::try_from(self.word(index)?).map_err(|_| FsError::Limit)
    }

    fn style(&self, index: usize) -> Result<Style, FsError> {
        Style::from_code(self.word(index)?)
    }
}

pub(super) fn perform(
    operation: i32,
    arguments: Vec<Argument>,
    cancelled: Cancelled<'_>,
) -> Result<Value, FsError> {
    let args = Arguments(arguments);
    let flag = |value: bool| Value::Scalar(u64::from(value));
    Ok(match operation {
        PATH_JOIN => Value::Text(paths::join(args.text(0)?, args.text(1)?, args.style(2)?)),
        PATH_COMPONENTS => Value::List(paths::components(args.text(0)?, args.style(1)?)),
        PATH_PARENT => Value::MaybeText(paths::parent(args.text(0)?, args.style(1)?)),
        PATH_NAME => Value::MaybeText(paths::name(args.text(0)?, args.style(1)?)),
        PATH_STEM => Value::MaybeText(paths::stem(args.text(0)?, args.style(1)?)),
        PATH_EXTENSION => Value::MaybeText(paths::extension(args.text(0)?, args.style(1)?)),
        PATH_NORMALIZE => Value::Text(paths::normalize(args.text(0)?, args.style(1)?)),
        PATH_WITH_NAME => Value::Text(paths::with_name(
            args.text(0)?,
            args.text(1)?,
            args.style(2)?,
        )?),
        PATH_WITH_STEM => Value::Text(paths::with_stem(
            args.text(0)?,
            args.text(1)?,
            args.style(2)?,
        )?),
        PATH_WITH_EXTENSION => Value::Text(paths::with_extension(
            args.text(0)?,
            args.text(1)?,
            args.style(2)?,
        )?),
        PATH_DISPLAY => Value::Text(paths::display(args.text(0)?)),
        PATH_TO_TEXT => Value::MaybeText(paths::to_text(args.text(0)?)),
        PATH_NATIVE_BYTES => Value::Bytes(paths::native_bytes(args.text(0)?)),
        PATH_FROM_NATIVE_BYTES => Value::Text(paths::from_native_bytes(args.bytes(0)?)?),
        PATH_ABSOLUTE => {
            let absolute = lexical_absolute(&paths::host_path(args.text(0)?)?)?;
            let resource = path_scope(&absolute)?;
            authorize("filesystem.read", &resource)?;
            Value::Text(resource)
        }
        PATH_CANONICALIZE => {
            let resolved = resolve_authorized(args.text(0)?, "filesystem.metadata", false)?;
            Value::Text(path_scope(&resolved.canonical)?)
        }
        PATH_SAME_FILE => flag(single::same_file(args.text(0)?, args.text(1)?)?),
        FILE_READ_LINE => Value::Line(read_line_of_handle(args.word(0)?)?),
        FILE_METADATA_HANDLE => {
            let open = snapshot_open_file(args.word(0)?)?;
            authorize("filesystem.metadata", &open.path)?;
            Value::Metadata(open.file.metadata().map_err(map_io)?)
        }
        FILE_EXISTS => flag(file_exists(args.text(0)?)?),
        FILE_METADATA_PATH => {
            let resolved = resolve_authorized(args.text(0)?, "filesystem.metadata", false)?;
            Value::Metadata(metadata_in_resolved(&resolved)?)
        }
        FILE_WRITE_BYTES_ATOMIC => {
            atomic_write(args.text(0)?, args.bytes(1)?)?;
            Value::Unit
        }
        FILE_WRITE_TEXT_ATOMIC => {
            atomic_write(args.text(0)?, &encode_text(args.text(1)?, 0)?)?;
            Value::Unit
        }
        FILE_COPY => Value::Scalar(single::copy_file(
            args.text(0)?,
            args.text(1)?,
            args.flag(2)?,
            cancelled,
        )?),
        FILE_MOVE => {
            single::move_file(args.text(0)?, args.text(1)?, args.flag(2)?, cancelled)?;
            Value::Unit
        }
        FILE_REMOVE => {
            single::remove_file(args.text(0)?, cancelled)?;
            Value::Unit
        }
        DIRECTORY_CREATE => {
            create_directory(args.text(0)?)?;
            Value::Unit
        }
        DIRECTORY_CREATE_ALL => {
            create_directories(args.text(0)?)?;
            Value::Unit
        }
        DIRECTORY_IS_EMPTY => {
            let (_root, directory) = open_authorized_directory(
                args.text(0)?,
                "filesystem.read",
                "directory.is_empty",
                FilesystemScopeExtent::Directory,
            )?;
            let mut entries = directory.entries().map_err(map_io)?;
            flag(match entries.next() {
                None => true,
                Some(Ok(_)) => false,
                Some(Err(error)) => return Err(map_io(error)),
            })
        }
        DIRECTORY_SIZE => Value::Scalar(directory_size(
            args.text(0)?,
            args.depth(1)?,
            args.word(2)?,
            args.word(3)?,
        )?),
        DIRECTORY_COPY => {
            copy_directory(
                args.text(0)?,
                args.text(1)?,
                args.flag(2)?,
                args.depth(3)?,
                args.word(4)?,
            )?;
            Value::Unit
        }
        DIRECTORY_MOVE => {
            move_directory_entry(args.text(0)?, args.text(1)?, args.flag(2)?)?;
            Value::Unit
        }
        DIRECTORY_REMOVE => {
            remove_one(args.text(0)?)?;
            Value::Unit
        }
        DIRECTORY_REMOVE_ALL => {
            remove_all(args.text(0)?, args.depth(1)?, args.word(2)?)?;
            Value::Unit
        }
        DIRECTORY_WATCH => Value::Scalar(directory_watch(
            args.text(0)?,
            args.flag(1)?,
            args.depth(2)?,
        )?),
        LINK_IS_LINK => flag(link_is_link(args.text(0)?)?),
        LINK_READ_TARGET => Value::Text(link_read_target(args.text(0)?)?),
        LINK_CREATE => {
            link_create(args.text(0)?, args.text(1)?, args.word(2)?)?;
            Value::Unit
        }
        FILE_SET_READONLY => {
            set_readonly(args.text(0)?, args.flag(1)?)?;
            Value::Unit
        }
        TEMP_CREATE_FILE | TEMP_CREATE_DIRECTORY => Value::Scalar(temporary_create(
            args.text(0)?,
            operation == TEMP_CREATE_DIRECTORY,
        )?),
        TEMP_CLEANUP => {
            temporary_cleanup(args.word(0)?)?;
            Value::Unit
        }
        _ => return Err(FsError::Unsupported),
    })
}

pub(super) fn emit(value: Value) -> FilesystemOut {
    match value {
        Value::Unit | Value::MaybeText(None) => FilesystemOut::value(),
        Value::Scalar(scalar) => FilesystemOut {
            scalar,
            ..FilesystemOut::value()
        },
        Value::Text(text) | Value::MaybeText(Some(text)) | Value::Line(Some(text)) => {
            output_string(&text)
        }
        Value::Line(None) => FilesystemOut {
            kind: 2,
            ..FilesystemOut::value()
        },
        Value::List(values) => FilesystemOut {
            payload: alloc_string_list(&values),
            ..FilesystemOut::value()
        },
        Value::Bytes(bytes) => output_bytes(&bytes),
        Value::Metadata(metadata) => output_metadata(&metadata),
    }
}

/// Runs a job on the blocking pool. A job that never started reports
/// `Cancelled` and has no effect; one that ran reports what it really did,
/// even if the caller was cancelled meanwhile.
pub(super) fn run_suspending(
    job: impl FnOnce(Cancelled<'_>) -> Result<Value, FsError> + Send + 'static,
) -> Result<Value, FsError> {
    let requester = crate::permissions::capture_active_requester();
    let outcome = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&outcome);
    let run = crate::managed_blocking::run_owned_job_cancellable(move |cancellation| {
        let result = crate::permissions::with_active_requester(requester, || {
            job(&|| cancellation.is_cancelled())
        });
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
    });
    match run {
        Ok(()) | Err(crate::managed_blocking::OwnedJobError::Cancelled) => outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or(Err(FsError::Cancelled)),
        Err(crate::managed_blocking::OwnedJobError::NotInTask) => Err(FsError::Unsupported),
        Err(_) => Err(FsError::Io),
    }
}
