//! Decoding of the buffer `ReadDirectoryChangesW` fills.
//!
//! It is plain byte parsing, so it is compiled and tested on every host.

/// Bytes before the name in each record: next offset, action, name length.
const HEADER: usize = 12;

/// One change: the watcher marker and the UTF-16 name relative to the root.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub(super) marker: char,
    pub(super) name: Vec<u16>,
}

/// The records of one completed read, in the order the system reported them,
/// so the two halves of a rename stay adjacent. `None` means the buffer cannot
/// be trusted and the consumer must rescan.
pub(super) fn parse(buffer: &[u8]) -> Option<Vec<Record>> {
    let word = |offset: usize| {
        let bytes = buffer.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
    };
    let mut records = Vec::new();
    let mut offset = 0usize;
    loop {
        let next = word(offset)?;
        // `FILE_ACTION_*`: added, removed, modified, renamed from and to.
        let marker = match word(offset + 4)? {
            1 => Some('c'),
            2 => Some('d'),
            3 => Some('m'),
            4 | 5 => Some('r'),
            _ => None,
        };
        let length = word(offset + 8)?;
        if !length.is_multiple_of(2) {
            return None;
        }
        let start = offset + HEADER;
        let bytes = buffer.get(start..start.checked_add(length)?)?;
        if let Some(marker) = marker {
            let name = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            records.push(Record { marker, name });
        }
        if next == 0 {
            return Some(records);
        }
        // A record never overlaps the one before it.
        if next < HEADER + length {
            return None;
        }
        offset = offset.checked_add(next)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(action: u32, name: &str, last: bool) -> Vec<u8> {
        let name = name
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let length = (HEADER + name.len()).next_multiple_of(4);
        let mut bytes = Vec::new();
        bytes.extend((if last { 0 } else { length as u32 }).to_le_bytes());
        bytes.extend(action.to_le_bytes());
        bytes.extend((name.len() as u32).to_le_bytes());
        bytes.extend(name);
        bytes.resize(length, 0);
        bytes
    }

    fn decoded(buffer: &[u8]) -> Option<Vec<(char, String)>> {
        parse(buffer).map(|records| {
            records
                .into_iter()
                .map(|record| (record.marker, String::from_utf16(&record.name).unwrap()))
                .collect()
        })
    }

    #[test]
    fn a_rename_pair_stays_adjacent_and_in_order() {
        let mut buffer = record(1, "a", false);
        buffer.extend(record(4, "old.txt", false));
        buffer.extend(record(5, r"dir\new.txt", false));
        buffer.extend(record(99, "ignored", false));
        buffer.extend(record(2, "gone", true));
        assert_eq!(
            decoded(&buffer).unwrap(),
            [
                ('c', "a".to_owned()),
                ('r', "old.txt".to_owned()),
                ('r', r"dir\new.txt".to_owned()),
                ('d', "gone".to_owned()),
            ]
        );
    }

    #[test]
    fn truncated_or_inconsistent_buffers_are_rejected() {
        let good = record(3, "name", true);
        assert!(parse(&good).is_some());
        for length in 0..HEADER + 8 {
            assert!(parse(&good[..length]).is_none(), "{length}");
        }
        let mut odd = good.clone();
        odd[8] = 3;
        assert!(parse(&odd).is_none());
        let mut overlapping = good.clone();
        overlapping[0] = 4;
        assert!(parse(&overlapping).is_none());
        let mut past_end = good;
        past_end[0] = 200;
        assert!(parse(&past_end).is_none());
    }
}
