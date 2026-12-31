//! Remembers which programs need the system frameworks of macOS.
//!
//! Only the linker can tell: it ignores what unreachable code asks for. Asking
//! it means a link that fails, so the answer is kept for the runtime functions
//! the program calls. A wrong answer is harmless: without the frameworks the
//! link fails and is repeated with them, and with them it always works.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::reuse::{digest, read_private, records_directory, write_private};

/// Answers kept for one runtime. Few suffice: one answers for every program
/// that calls more, or fewer, functions.
const MAX_ANSWERS: usize = 64;

#[derive(Default, Serialize, Deserialize)]
struct Answers {
    needed: Vec<BTreeSet<String>>,
    not_needed: Vec<BTreeSet<String>>,
}

/// What is known about one program.
pub(crate) struct LinkNeeds {
    calls: BTreeSet<String>,
    file: PathBuf,
    answers: Answers,
}

impl LinkNeeds {
    /// `None` when the objects cannot be read or nothing can be kept.
    pub(crate) fn of(objects: &[PathBuf], runtime: &Path) -> Option<Self> {
        Self::within(&records_directory()?, objects, runtime)
    }

    fn within(records: &Path, objects: &[PathBuf], runtime: &Path) -> Option<Self> {
        let mut calls = BTreeSet::new();
        for object in objects {
            calls.extend(undefined_symbols(&std::fs::read(object).ok()?)?);
        }
        let metadata = std::fs::metadata(runtime).ok()?;
        let identity = format!("{runtime:?} {} {:?}", metadata.len(), metadata.modified());
        let file = records.join(format!("frameworks-{}.json", digest(identity.as_bytes())));
        let answers = read_private(&file)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Some(Self {
            calls,
            file,
            answers,
        })
    }

    /// Whether the program needs the frameworks, when it can be told.
    pub(crate) fn known(&self) -> Option<bool> {
        let Answers { needed, not_needed } = &self.answers;
        if not_needed.iter().any(|more| self.calls.is_subset(more)) {
            Some(false)
        } else if needed.iter().any(|fewer| fewer.is_subset(&self.calls)) {
            Some(true)
        } else {
            None
        }
    }

    pub(crate) fn remember(mut self, needs: bool) {
        let answers = if needs {
            &mut self.answers.needed
        } else {
            &mut self.answers.not_needed
        };
        if answers.len() >= MAX_ANSWERS {
            answers.remove(0);
        }
        answers.push(self.calls);
        if let Ok(bytes) = serde_json::to_vec(&self.answers) {
            let _ = write_private(&self.file, &bytes);
        }
    }
}

/// The symbols a 64-bit Mach-O object expects from elsewhere.
fn undefined_symbols(object: &[u8]) -> Option<Vec<String>> {
    const MAGIC: u32 = 0xfeed_facf;
    const SYMBOL_TABLE: u32 = 2;
    const HEADER: usize = 32;
    const SYMBOL: usize = 16;

    let word = |at: usize| {
        let bytes = object.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    if word(0)? != MAGIC {
        return None;
    }
    let mut at = HEADER;
    for _ in 0..word(16)? {
        let (command, size) = (word(at)?, word(at + 4)? as usize);
        if command != SYMBOL_TABLE {
            at = at.checked_add(size.max(8))?;
            continue;
        }
        let (symbols, count) = (word(at + 8)? as usize, word(at + 12)? as usize);
        let (strings, length) = (word(at + 16)? as usize, word(at + 20)? as usize);
        let table = object.get(symbols..symbols.checked_add(count.checked_mul(SYMBOL)?)?)?;
        let names = object.get(strings..strings.checked_add(length)?)?;
        let mut undefined = Vec::new();
        for symbol in table.chunks_exact(SYMBOL) {
            // External, not for a debugger, and defined in no section.
            if symbol[4] & 0xef != 0x01 {
                continue;
            }
            let name = u32::from_le_bytes(symbol[..4].try_into().ok()?) as usize;
            let name = names.get(name..)?.split(|byte| *byte == 0).next()?;
            undefined.push(String::from_utf8_lossy(name).into_owned());
        }
        return Some(undefined);
    }
    None
}
