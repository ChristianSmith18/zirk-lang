//! Reading an open file a line at a time.
//!
//! A block is read ahead of the line that was asked for. The bytes that no
//! line has taken yet still belong to the file: any other operation on the
//! handle gives them back first, so it starts where the last line ended.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering};

use cap_fs_ext::MetadataExt as _;

use super::{FsError, MAX_LINE_BYTES, decode_text, map_io};

const BLOCK: usize = 64 * 1024;

/// How many times this program has changed the files of each slot. Files share
/// slots, and then a write to one only makes a reader of the other read again.
static CHANGES: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];

#[derive(Clone, Copy)]
struct Source {
    /// Where [`CHANGES`] counts this file, whatever path or handle names it.
    slot: usize,
    regular: bool,
}

impl Source {
    fn of(file: &cap_std::fs::File) -> Result<Self, FsError> {
        let metadata = file.metadata().map_err(map_io)?;
        Ok(Self {
            slot: (metadata.ino() ^ metadata.dev()) as usize % CHANGES.len(),
            regular: metadata.is_file(),
        })
    }

    fn changes(self) -> u64 {
        CHANGES[self.slot].load(Ordering::Acquire)
    }
}

/// Held while a file changes. Blocks read before the change are not used
/// after it, whichever handle or path the change goes through.
pub(super) struct Writing(Source);

impl Writing {
    pub(super) fn to(file: &cap_std::fs::File) -> Result<Self, FsError> {
        Source::of(file).map(Self)
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        CHANGES[self.0.slot].fetch_add(1, Ordering::AcqRel);
    }
}

/// Forgets every block of `file` that was read so far.
pub(super) fn read_again(file: &cap_std::fs::File) -> Result<(), FsError> {
    Writing::to(file).map(drop)
}

/// What was read from a file and not taken yet: `block[at..]`.
#[derive(Default)]
pub(super) struct ReadAhead {
    block: Vec<u8>,
    at: usize,
    /// The changes to the file before the block was read.
    changes: u64,
    source: Option<Source>,
}

impl ReadAhead {
    fn source(&mut self, file: &cap_std::fs::File) -> Result<Source, FsError> {
        match self.source {
            Some(source) => Ok(source),
            None => Ok(*self.source.insert(Source::of(file)?)),
        }
    }

    /// Prepares a write at the position of `file`.
    pub(super) fn writing(&mut self, file: &mut cap_std::fs::File) -> Result<Writing, FsError> {
        self.give_back(file)?;
        self.source(file).map(Writing)
    }

    /// Moves the position of `file` back to the first byte not taken.
    pub(super) fn give_back(&mut self, file: &mut cap_std::fs::File) -> Result<(), FsError> {
        let left = self.block.len() - self.at;
        if left != 0 {
            file.seek(SeekFrom::Current(-(left as i64)))
                .map_err(map_io)?;
        }
        self.block.clear();
        self.at = 0;
        Ok(())
    }

    /// Reads the next block once the last one is used up. `false` at the end
    /// of the file.
    fn fill(&mut self, file: &mut cap_std::fs::File) -> Result<bool, FsError> {
        if self.at < self.block.len() {
            return Ok(true);
        }
        self.at = 0;
        self.block.clear();
        let source = self.source(file)?;
        self.changes = source.changes();
        // A pipe or a device cannot take bytes back.
        self.block.resize(if source.regular { BLOCK } else { 1 }, 0);
        let read = file.read(&mut self.block);
        self.block.truncate(*read.as_ref().unwrap_or(&0));
        Ok(read.map_err(map_io)? != 0)
    }

    /// Reads one line, without its terminator; `None` at the end of the file.
    pub(super) fn read_line(
        &mut self,
        file: &mut cap_std::fs::File,
    ) -> Result<Option<String>, FsError> {
        if self.source(file)?.changes() != self.changes {
            self.give_back(file)?;
        }
        // The start of a line that does not end in the block it began in.
        let mut start = Vec::new();
        loop {
            if !self.fill(file)? {
                return if start.is_empty() {
                    Ok(None)
                } else {
                    line_text(&start).map(Some)
                };
            }
            let block = &self.block[self.at..];
            // One byte more than a line may have is enough to refuse it.
            let room = (MAX_LINE_BYTES + 1 - start.len()).min(block.len());
            let end = memchr::memchr(b'\n', &block[..room]);
            let piece = &block[..end.unwrap_or(room)];
            self.at += piece.len() + usize::from(end.is_some());
            if start.len() + piece.len() > MAX_LINE_BYTES {
                return Err(FsError::Limit);
            }
            if end.is_some() && start.is_empty() {
                return line_text(piece).map(Some);
            }
            start.extend_from_slice(piece);
            if end.is_some() {
                return line_text(&start).map(Some);
            }
        }
    }
}

fn line_text(line: &[u8]) -> Result<String, FsError> {
    decode_text(line.strip_suffix(b"\r").unwrap_or(line), 0)
}

#[cfg(test)]
#[path = "lines_tests.rs"]
mod tests;
