//! The records a test program sends its runner.
//!
//! A record is its payload length, then a kind, a case number and four texts
//! with their lengths. Numbers are little-endian `u32` except the kind, one
//! byte.

/// The case is about to run.
pub const STARTED: u8 = 1;
/// The case is over, with whatever failures it reported before.
pub const ENDED: u8 = 2;
/// An assertion failed: message, location, actual, expected.
pub const ASSERTION_FAILED: u8 = 3;
/// The case threw something else: message, code.
pub const THREW: u8 = 4;
/// The case returned `Error`: the error.
pub const RETURNED_ERROR: u8 = 5;
/// The runtime refused an operation: capability, resource.
pub const DENIED: u8 = 6;
/// Text the program wrote to standard output.
pub const OUTPUT: u8 = 7;
/// Text the program wrote to standard error.
pub const ERROR_OUTPUT: u8 = 8;
/// An `after_each` or a fixture release failed: message, code.
pub const CLEANUP_FAILED: u8 = 9;
/// The `before_all` of the suite of this case is about to run.
pub const SETUP_BEGIN: u8 = 10;
/// It ended without failing.
pub const SETUP_END: u8 = 11;
/// The suite could not be set up: message, code.
pub const SETUP_FAILED: u8 = 12;
/// The `after_all` of the suite of this case is about to run.
pub const TEARDOWN_BEGIN: u8 = 13;
/// It ended, whether or not it failed.
pub const TEARDOWN_END: u8 = 14;
/// It failed: message, code.
pub const TEARDOWN_FAILED: u8 = 15;
/// Part of the value a snapshot assertion compares.
pub const SNAPSHOT_PART: u8 = 16;
/// The value is complete: empty, location.
pub const SNAPSHOT: u8 = 17;
/// What a benchmark measured: iterations per sample, then the nanoseconds of
/// each sample separated by commas.
pub const SAMPLES: u8 = 18;

/// The descriptor of the pipe records are written to.
pub const CHANNEL_VARIABLE: &str = "ZIRK_TEST_CHANNEL";
/// The comma-separated numbers of the cases to run.
pub const CASES_VARIABLE: &str = "ZIRK_TEST_CASES";
/// How many samples each benchmark takes.
pub const SAMPLES_VARIABLE: &str = "ZIRK_BENCH_SAMPLES";

/// Longest text one field carries.
pub const FIELD_LIMIT: usize = 64 * 1024;
const TRUNCATED: &str = " [truncated]";
const FIELDS: usize = 4;
const RECORD_LIMIT: usize = 5 + FIELDS * (4 + FIELD_LIMIT + TRUNCATED.len());

#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub kind: u8,
    pub case: u32,
    pub fields: [String; FIELDS],
}

/// The bytes of one record. A text longer than [`FIELD_LIMIT`] is cut and
/// marked.
pub fn encode(kind: u8, case: u32, fields: [&str; FIELDS]) -> Vec<u8> {
    let mut record = vec![0; 4];
    record.push(kind);
    record.extend_from_slice(&case.to_le_bytes());
    for text in fields {
        let mut end = text.len().min(FIELD_LIMIT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let marker = if end < text.len() { TRUNCATED } else { "" };
        record.extend_from_slice(&((end + marker.len()) as u32).to_le_bytes());
        record.extend_from_slice(&text.as_bytes()[..end]);
        record.extend_from_slice(marker.as_bytes());
    }
    let length = (record.len() - 4) as u32;
    record[..4].copy_from_slice(&length.to_le_bytes());
    record
}

/// The channel carried bytes that are not a record.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

/// Splits a byte stream into records.
#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    /// The next whole record, `None` while one is still incomplete.
    pub fn next_record(&mut self) -> Result<Option<Record>, Malformed> {
        let Some(length) = read_length(&self.pending) else {
            return Ok(None);
        };
        if !(5..=RECORD_LIMIT).contains(&length) {
            return Err(Malformed);
        }
        let Some(payload) = self.pending.get(4..4 + length) else {
            return Ok(None);
        };
        let record = parse(payload).ok_or(Malformed)?;
        self.pending.drain(..4 + length);
        Ok(Some(record))
    }

    /// Whether the stream stopped in the middle of a record.
    pub fn is_truncated(&self) -> bool {
        !self.pending.is_empty()
    }
}

fn read_length(bytes: &[u8]) -> Option<usize> {
    let header = bytes.first_chunk::<4>()?;
    Some(u32::from_le_bytes(*header) as usize)
}

fn parse(payload: &[u8]) -> Option<Record> {
    let (&kind, rest) = payload.split_first()?;
    let (case, mut rest) = rest.split_first_chunk::<4>()?;
    let mut fields: [String; FIELDS] = Default::default();
    for field in &mut fields {
        let (length, tail) = rest.split_first_chunk::<4>()?;
        let (text, tail) = tail.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        *field = String::from_utf8(text.to_vec()).ok()?;
        rest = tail;
    }
    (rest.is_empty() && (STARTED..=SAMPLES).contains(&kind)).then(|| Record {
        kind,
        case: u32::from_le_bytes(*case),
        fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_arrives_whole_however_the_bytes_are_split() {
        let bytes = encode(ASSERTION_FAILED, 7, ["message", "a.zrk:1:1", "1", "2"]);
        let mut decoder = Decoder::default();
        for byte in &bytes[..bytes.len() - 1] {
            decoder.push(std::slice::from_ref(byte));
            assert_eq!(decoder.next_record(), Ok(None));
        }
        assert!(decoder.is_truncated());
        decoder.push(&bytes[bytes.len() - 1..]);
        let record = decoder.next_record().unwrap().unwrap();
        assert_eq!((record.kind, record.case), (ASSERTION_FAILED, 7));
        assert_eq!(record.fields, ["message", "a.zrk:1:1", "1", "2"]);
        assert!(!decoder.is_truncated());
    }

    #[test]
    fn oversized_text_is_cut_and_bad_records_are_refused() {
        let long = "é".repeat(FIELD_LIMIT);
        let mut decoder = Decoder::default();
        decoder.push(&encode(OUTPUT, 0, [&long, "", "", ""]));
        let record = decoder.next_record().unwrap().unwrap();
        assert!(record.fields[0].len() <= FIELD_LIMIT + TRUNCATED.len());
        assert!(record.fields[0].ends_with(TRUNCATED));

        for bytes in [
            u32::MAX.to_le_bytes().to_vec(),
            0u32.to_le_bytes().to_vec(),
            [5u32.to_le_bytes().as_slice(), &[ENDED, 0, 0, 0, 0]].concat(),
            encode(99, 0, ["", "", "", ""]),
        ] {
            let mut decoder = Decoder::default();
            decoder.push(&bytes);
            assert_eq!(decoder.next_record(), Err(Malformed), "{bytes:?}");
        }
    }
}
