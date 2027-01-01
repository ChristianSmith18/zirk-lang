//! A `multipart/form-data` body that the program receives by parts, so that its
//! size does not decide the memory of the server.
//!
//! Nothing is read from the peer until the program asks, and what it has not
//! taken yet is at most one frame: a slow program slows the peer down.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Body;
use tokio::time::Instant;
use zirk_runtime_core::http_multipart::MultipartError;
use zirk_runtime_core::http_multipart_reader::{MultipartEvent, MultipartReader};

/// What a body may take. Times count only while the program waits for the peer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UploadBounds {
    pub body_bytes: u64,
    pub parts: usize,
    /// How long the peer may send nothing.
    pub idle: Duration,
    /// The least average speed, once `idle` has passed.
    pub bytes_per_second: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadError {
    TooLarge,
    TooManyParts,
    /// The form does not follow its format.
    Invalid,
    /// The peer sent nothing for too long, or too slowly.
    Timeout,
    /// The connection ended before the body.
    Disconnected,
}

impl From<MultipartError> for UploadError {
    fn from(error: MultipartError) -> Self {
        match error {
            MultipartError::BodyTooLarge => Self::TooLarge,
            MultipartError::TooManyParts => Self::TooManyParts,
            _ => Self::Invalid,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UploadEvent {
    Part {
        name: String,
        /// Untrusted; never a path.
        filename: Option<String>,
        content_type: Option<String>,
    },
    Data(Bytes),
}

pub(crate) struct Upload<B> {
    body: B,
    bounds: UploadBounds,
    /// `None` once the whole body was read.
    reader: Option<MultipartReader>,
    ready: VecDeque<UploadEvent>,
    received: u64,
    waited: Duration,
    /// What ended the body, which every later call repeats.
    failure: Option<UploadError>,
}

impl<B: Body<Data = Bytes> + Unpin> Upload<B> {
    /// Refuses a body that says from the start that it is too large.
    pub(crate) fn new(body: B, boundary: &str, bounds: UploadBounds) -> Result<Self, UploadError> {
        if body.size_hint().lower() > bounds.body_bytes {
            return Err(UploadError::TooLarge);
        }
        Ok(Self {
            body,
            bounds,
            reader: Some(MultipartReader::new(boundary, bounds.parts)?),
            ready: VecDeque::new(),
            received: 0,
            waited: Duration::ZERO,
            failure: None,
        })
    }

    /// The next part, or the next bytes of the current one; `None` at the end
    /// of a complete body.
    pub(crate) async fn next(&mut self) -> Result<Option<UploadEvent>, UploadError> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(Some(event));
            }
            if let Some(failure) = self.failure {
                return Err(failure);
            }
            if self.reader.is_none() {
                return Ok(None);
            }
            if let Err(failure) = self.receive().await {
                // What arrived before it is still given first.
                self.failure = Some(failure);
            }
        }
    }

    async fn receive(&mut self) -> Result<(), UploadError> {
        let began = Instant::now();
        let frame = tokio::time::timeout(self.allowance(), self.body.frame()).await;
        self.waited += began.elapsed();
        let ready = &mut self.ready;
        let mut keep = |event: MultipartEvent<'_>| {
            ready.push_back(match event {
                MultipartEvent::Part {
                    name,
                    filename,
                    content_type,
                } => UploadEvent::Part {
                    name,
                    filename,
                    content_type,
                },
                MultipartEvent::Data(bytes) => UploadEvent::Data(Bytes::copy_from_slice(bytes)),
            });
            Ok::<_, UploadError>(())
        };
        match frame.map_err(|_| UploadError::Timeout)? {
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    return Ok(());
                };
                self.received = self.received.saturating_add(data.len() as u64);
                if self.received > self.bounds.body_bytes {
                    return Err(UploadError::TooLarge);
                }
                match &mut self.reader {
                    Some(reader) => reader.feed(&data, &mut keep),
                    None => Ok(()),
                }
            }
            Some(Err(_)) => Err(UploadError::Disconnected),
            None => match self.reader.take() {
                Some(reader) => reader.finish(&mut keep),
                None => Ok(()),
            },
        }
    }

    /// How long the peer may take to send more: until it has been silent for
    /// too long or its average is below the least one.
    fn allowance(&self) -> Duration {
        let Some(earned) = self.received.checked_div(self.bounds.bytes_per_second) else {
            return self.bounds.idle;
        };
        (self.bounds.idle + Duration::from_secs(earned))
            .saturating_sub(self.waited)
            .min(self.bounds.idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::body::Frame;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    type Piece = (Duration, Result<&'static [u8], ()>);

    /// Gives each piece after its time.
    struct Slow {
        pieces: VecDeque<Piece>,
        wait: Option<Pin<Box<tokio::time::Sleep>>>,
        asked: usize,
    }

    impl Body for Slow {
        type Data = Bytes;
        type Error = ();

        fn poll_frame(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, ()>>> {
            let Some((after, _)) = self.pieces.front() else {
                return Poll::Ready(None);
            };
            let after = *after;
            let wait = (self.wait).get_or_insert_with(|| Box::pin(tokio::time::sleep(after)));
            std::task::ready!(wait.as_mut().poll(context));
            self.wait = None;
            self.asked += 1;
            let piece = self.pieces.pop_front().map(|(_, piece)| piece);
            Poll::Ready(piece.map(|piece| piece.map(|data| Frame::data(Bytes::from_static(data)))))
        }
    }

    const BOUNDS: UploadBounds = UploadBounds {
        body_bytes: 1 << 40,
        parts: 8,
        idle: Duration::from_secs(30),
        bytes_per_second: 1024,
    };

    fn upload(bounds: UploadBounds, pieces: impl IntoIterator<Item = Piece>) -> Upload<Slow> {
        let body = Slow {
            pieces: pieces.into_iter().collect(),
            wait: None,
            asked: 0,
        };
        Upload::new(body, "XX", bounds).unwrap()
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(future)
    }

    const START: &[u8] =
        b"--XX\r\ncontent-disposition: form-data; name=\"a\"; filename=\"f\"\r\n\r\n";
    const END: &[u8] = b"\r\n--XX--\r\n";
    const KIB: &[u8] = &[b'x'; 1024];

    async fn sizes(upload: &mut Upload<Slow>) -> Result<(usize, usize), UploadError> {
        let (mut parts, mut bytes) = (0, 0);
        while let Some(event) = upload.next().await? {
            match event {
                UploadEvent::Part { .. } => parts += 1,
                UploadEvent::Data(data) => bytes += data.len(),
            }
        }
        Ok((parts, bytes))
    }

    fn after(seconds: u64, data: &'static [u8]) -> Piece {
        (Duration::from_secs(seconds), Ok(data))
    }

    #[test]
    fn gives_the_parts_while_they_arrive_and_asks_for_no_more_than_it_gives() {
        run(async {
            let mut upload = upload(BOUNDS, [after(0, START), after(0, KIB), after(0, END)]);
            let first = upload.next().await.unwrap();
            assert!(matches!(first, Some(UploadEvent::Part { .. })));
            assert_eq!(upload.body.asked, 1);
            assert_eq!(sizes(&mut upload).await, Ok((0, 1024)));
            assert_eq!(upload.next().await, Ok(None));
        });
    }

    #[test]
    fn a_slow_body_that_advances_is_received_whole() {
        run(async {
            // 1 KiB each second for ten minutes.
            let pieces = [after(0, START)]
                .into_iter()
                .chain((0..600).map(|_| after(1, KIB)))
                .chain([after(1, END)]);
            let mut upload = upload(BOUNDS, pieces);
            assert_eq!(sizes(&mut upload).await, Ok((1, 600 * 1024)));
        });
    }

    #[test]
    fn a_silent_body_and_one_below_the_least_speed_end() {
        run(async {
            let mut silent = upload(BOUNDS, [after(0, START), after(31, KIB)]);
            assert_eq!(sizes(&mut silent).await, Err(UploadError::Timeout));
            let drops = (0..600).map(|_| after(5, b"x" as &[u8]));
            let mut dripping = upload(BOUNDS, [after(0, START)].into_iter().chain(drops));
            let began = Instant::now();
            assert_eq!(sizes(&mut dripping).await, Err(UploadError::Timeout));
            assert!(began.elapsed() < Duration::from_secs(40));
        });
    }

    #[test]
    fn the_time_of_the_program_does_not_count() {
        run(async {
            let mut upload = upload(BOUNDS, [after(0, START), after(14, KIB), after(14, END)]);
            let mut bytes = 0;
            while let Some(event) = upload.next().await.unwrap() {
                if let UploadEvent::Data(data) = event {
                    bytes += data.len();
                }
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
            assert_eq!(bytes, 1024);
        });
    }

    #[test]
    fn a_body_over_its_limit_or_cut_or_wrong_is_an_error() {
        run(async {
            let small = UploadBounds {
                body_bytes: 1500,
                ..BOUNDS
            };
            let mut large = upload(small, [after(0, START), after(0, KIB), after(0, KIB)]);
            assert_eq!(sizes(&mut large).await, Err(UploadError::TooLarge));
            assert_eq!(large.next().await, Err(UploadError::TooLarge));
            let cut = [after(0, START), (Duration::ZERO, Err(()))];
            let mut cut = upload(BOUNDS, cut);
            assert_eq!(sizes(&mut cut).await, Err(UploadError::Disconnected));
            let mut unfinished = upload(BOUNDS, [after(0, START), after(0, KIB)]);
            assert_eq!(sizes(&mut unfinished).await, Err(UploadError::Invalid));
            let known = http_body_util::Full::new(Bytes::from_static(KIB));
            let tiny = UploadBounds {
                body_bytes: 1023,
                ..BOUNDS
            };
            assert_eq!(
                Upload::new(known, "XX", tiny).err(),
                Some(UploadError::TooLarge)
            );
        });
    }
}
