//! Separates a `multipart/form-data` body while it arrives.
//!
//! It accepts the same bodies as [`crate::http_multipart::parse_multipart`] and
//! gives the same parts, but holds only the headers of one part or the few bytes
//! that may start a delimiter, so its memory does not depend on the body.

use crate::http_multipart::{
    MAX_MULTIPART_PART_HEADER_BYTES, MAX_MULTIPART_PARTS, MultipartError, parse_part_headers,
    valid_boundary, valid_final_crlf,
};

#[derive(Debug, PartialEq, Eq)]
pub enum MultipartEvent<'a> {
    /// A part starts; the one before it, if any, is complete.
    Part {
        name: String,
        /// Original untrusted filename metadata. Never use this directly as a path.
        filename: Option<String>,
        content_type: Option<String>,
    },
    /// The next bytes of the current part.
    Data(&'a [u8]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing decided yet: the body may start with the delimiter or with text.
    Start,
    /// Text before the first delimiter, which is ignored.
    Preamble,
    Headers,
    Data,
    /// The first delimiter was the closing one, so there are no parts.
    Empty,
}

/// What follows the delimiter at some place of the held bytes.
enum Found {
    Next(usize),
    /// A closing delimiter if the body ends here; otherwise content.
    MaybeFinal,
    Content,
    Undecided,
}

pub struct MultipartReader {
    /// A line break, two hyphens and the boundary.
    needle: Vec<u8>,
    state: State,
    held: Vec<u8>,
    /// Held header bytes already searched for their end.
    searched: usize,
    parts: usize,
    max_parts: usize,
}

impl MultipartReader {
    pub fn new(boundary: &str, max_parts: usize) -> Result<Self, MultipartError> {
        if !valid_boundary(boundary.as_bytes()) {
            return Err(MultipartError::InvalidBoundary);
        }
        Ok(Self {
            needle: [b"\r\n--", boundary.as_bytes()].concat(),
            state: State::Start,
            held: Vec::new(),
            searched: 0,
            parts: 0,
            max_parts: max_parts.min(MAX_MULTIPART_PARTS),
        })
    }

    /// Takes the next bytes of the body. After an error the reader is useless.
    pub fn feed<E: From<MultipartError>>(
        &mut self,
        bytes: &[u8],
        mut event: impl FnMut(MultipartEvent<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut held = std::mem::take(&mut self.held);
        held.extend_from_slice(bytes);
        let mut used = 0;
        while let Some(step) = self.step(&held[used..], false, &mut event)? {
            used += step;
        }
        held.drain(..used);
        self.held = held;
        Ok(())
    }

    /// The body ended.
    pub fn finish<E: From<MultipartError>>(
        mut self,
        mut event: impl FnMut(MultipartEvent<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let held = std::mem::take(&mut self.held);
        let mut used = 0;
        while let Some(step) = self.step(&held[used..], true, &mut event)? {
            used += step;
        }
        let rest = &held[used..];
        // What is left of a complete body is its closing delimiter.
        let complete = match self.state {
            State::Empty => valid_final_crlf(rest),
            State::Data => rest
                .strip_prefix(self.needle.as_slice())
                .and_then(|rest| rest.strip_prefix(b"--"))
                .is_some_and(valid_final_crlf),
            State::Start | State::Preamble | State::Headers => false,
        };
        if complete {
            Ok(())
        } else {
            Err(MultipartError::InvalidSyntax.into())
        }
    }

    /// Advances over the start of `held` and says how many bytes it used;
    /// `None` when it needs more.
    fn step<E: From<MultipartError>>(
        &mut self,
        held: &[u8],
        ended: bool,
        event: &mut impl FnMut(MultipartEvent<'_>) -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        match self.state {
            State::Start => {
                let marker = &self.needle[2..];
                let shared = held.len().min(marker.len());
                if held[..shared] != marker[..shared] {
                    self.state = State::Preamble;
                    return Ok(Some(0));
                }
                let Some(after) = held.get(marker.len()..marker.len() + 2) else {
                    return Ok(None);
                };
                self.state = match after {
                    b"\r\n" => State::Headers,
                    b"--" => State::Empty,
                    _ => return Err(MultipartError::InvalidSyntax.into()),
                };
                Ok(Some(marker.len() + 2))
            }
            State::Empty => {
                if b"\r\n".starts_with(held) {
                    Ok(None)
                } else {
                    Err(MultipartError::InvalidSyntax.into())
                }
            }
            State::Headers => self.headers(held, event),
            State::Preamble | State::Data => self.content(held, ended, event),
        }
    }

    fn headers<E: From<MultipartError>>(
        &mut self,
        held: &[u8],
        event: &mut impl FnMut(MultipartEvent<'_>) -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        if self.parts == self.max_parts {
            return Err(MultipartError::TooManyParts.into());
        }
        let from = self.searched.saturating_sub(3);
        let Some(end) = memchr::memmem::find(&held[from..], b"\r\n\r\n").map(|at| from + at) else {
            self.searched = held.len();
            // Up to three bytes of the end may already be here.
            return if held.len() > MAX_MULTIPART_PART_HEADER_BYTES + 3 {
                Err(MultipartError::InvalidHeaders.into())
            } else {
                Ok(None)
            };
        };
        if end > MAX_MULTIPART_PART_HEADER_BYTES {
            return Err(MultipartError::InvalidHeaders.into());
        }
        let (name, filename, content_type) = parse_part_headers(&held[..end])?;
        self.searched = 0;
        self.parts += 1;
        self.state = State::Data;
        event(MultipartEvent::Part {
            name,
            filename,
            content_type,
        })?;
        Ok(Some(end + 4))
    }

    /// Passes on the bytes that surely belong to the content, up to the next
    /// delimiter.
    fn content<E: From<MultipartError>>(
        &mut self,
        held: &[u8],
        ended: bool,
        event: &mut impl FnMut(MultipartEvent<'_>) -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        let mut candidate = 0;
        let (content, next) = loop {
            let Some(at) = memchr::memmem::find(&held[candidate..], &self.needle) else {
                // The last bytes may be the start of a delimiter.
                let sure = if ended {
                    held.len()
                } else {
                    (held.len() + 1).saturating_sub(self.needle.len())
                };
                break (sure.max(candidate), None);
            };
            let index = candidate + at;
            match Self::after(&held[index + self.needle.len()..], ended) {
                Found::Next(after) => {
                    break (index, Some(index + self.needle.len() + after));
                }
                Found::MaybeFinal | Found::Undecided => break (index, None),
                Found::Content => candidate = index + 1,
            }
        };
        if content > 0 && self.state == State::Data {
            event(MultipartEvent::Data(&held[..content]))?;
        }
        match next {
            Some(after) => {
                self.state = State::Headers;
                Ok(Some(after))
            }
            None if content > 0 => Ok(Some(content)),
            None => Ok(None),
        }
    }

    fn after(rest: &[u8], ended: bool) -> Found {
        match rest {
            [b'\r', b'\n', ..] => Found::Next(2),
            [b'-', b'-', rest @ ..] if b"\r\n".starts_with(rest) => Found::MaybeFinal,
            [] | [b'\r'] | [b'-'] if !ended => Found::Undecided,
            _ => Found::Content,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_multipart::parse_multipart;

    type Parts = Vec<(String, Option<String>, Option<String>, Vec<u8>)>;

    fn read(body: &[u8], boundary: &str, mut size: impl FnMut() -> usize) -> Option<Parts> {
        let mut parts = Parts::new();
        let mut take = |event: MultipartEvent<'_>| {
            match event {
                MultipartEvent::Part {
                    name,
                    filename,
                    content_type,
                } => parts.push((name, filename, content_type, Vec::new())),
                MultipartEvent::Data(bytes) => {
                    parts.last_mut().unwrap().3.extend_from_slice(bytes);
                }
            }
            Ok::<(), MultipartError>(())
        };
        let mut reader = MultipartReader::new(boundary, MAX_MULTIPART_PARTS).ok()?;
        let mut rest = body;
        while !rest.is_empty() {
            let (piece, after) = rest.split_at(size().clamp(1, rest.len()));
            reader.feed(piece, &mut take).ok()?;
            rest = after;
        }
        reader.finish(&mut take).ok()?;
        Some(parts)
    }

    fn whole(body: &[u8], boundary: &str) -> Option<Parts> {
        let parts = parse_multipart(body, boundary).ok()?;
        Some(
            (parts.into_iter())
                .map(|part| {
                    let body = part.body.into_owned();
                    (part.name, part.filename, part.content_type, body)
                })
                .collect(),
        )
    }

    fn random(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 8) as usize
    }

    #[test]
    fn gives_the_same_as_reading_the_whole_body() {
        let pieces: [&[u8]; 14] = [
            b"--B",
            b"\r\n--B",
            b"\r\n--B\r\n",
            b"\r\n--B--",
            b"\r\n--B--\r\n",
            b"--",
            b"\r\n",
            b"\r",
            b"\n",
            b"Content-Disposition: form-data; name=\"a\"\r\n\r\n",
            b"Content-Disposition: form-data; name=\"f\"; filename=\"x\"\r\nContent-Type: image/png\r\n\r\n",
            b"text",
            b"-B",
            b"\0\xff",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        let mut accepted = 0;
        for round in 0..200_000 {
            let mut body = Vec::new();
            if round % 2 == 0 {
                body.extend_from_slice(b"--B\r\n");
                body.extend_from_slice(pieces[9]);
            }
            for _ in 0..random(&mut seed) % 9 {
                body.extend_from_slice(pieces[random(&mut seed) % pieces.len()]);
            }
            if round % 3 == 0 {
                body.extend_from_slice(b"\r\n--B--\r\n");
            }
            let expected = whole(&body, "B");
            accepted += usize::from(expected.is_some());
            let largest = 1 + random(&mut seed) % 12;
            let given = read(&body, "B", || 1 + random(&mut seed) % largest);
            assert_eq!(given, expected, "{:?}", String::from_utf8_lossy(&body));
        }
        assert!(accepted > 10_000, "only {accepted} bodies were valid");
    }

    #[test]
    fn holds_little_of_a_large_part() {
        let mut reader = MultipartReader::new("B", 1).unwrap();
        let mut total = 0;
        let mut take = |event: MultipartEvent<'_>| {
            if let MultipartEvent::Data(bytes) = event {
                total += bytes.len();
            }
            Ok::<(), MultipartError>(())
        };
        reader
            .feed(
                b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n",
                &mut take,
            )
            .unwrap();
        for _ in 0..1_000 {
            reader.feed(&[b'\r'; 4096], &mut take).unwrap();
            assert!(reader.held.len() < 8);
        }
        reader.feed(b"\r\n--B--", &mut take).unwrap();
        reader.finish(&mut take).unwrap();
        assert_eq!(total, 4_096_000);
    }

    #[test]
    fn bounds_the_parts_and_their_headers() {
        let part = b"\r\n--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n";
        let ignore = |_: MultipartEvent<'_>| Ok::<(), MultipartError>(());
        let mut reader = MultipartReader::new("B", 2).unwrap();
        reader.feed(part, ignore).unwrap();
        reader.feed(part, ignore).unwrap();
        assert_eq!(reader.feed(part, ignore), Err(MultipartError::TooManyParts));

        let mut reader = MultipartReader::new("B", 2).unwrap();
        reader.feed(b"--B\r\n", ignore).unwrap();
        let fed =
            (0..MAX_MULTIPART_PART_HEADER_BYTES + 10).find_map(|_| reader.feed(b"a", ignore).err());
        assert_eq!(fed, Some(MultipartError::InvalidHeaders));
        assert!(MultipartReader::new("", 1).is_err());
    }
}
