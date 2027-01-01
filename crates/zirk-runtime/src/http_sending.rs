//! The body of a request that the client sends while the program produces it.
//!
//! It has no limit of size: only the piece on its way is in memory. What is
//! limited is the time without progress. The wait for the answer starts when
//! the body ends, so a long upload does not spend it.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::body::Bytes;
use zirk_runtime_core::http_values::Headers;

use crate::http_runtime::HttpRuntimeError;
use crate::network_future::{NetworkFutureError, block_on_current};

const HTTP_UPLOAD_QUEUE_CAPACITY: usize = 1;
pub(crate) const HTTP_UPLOAD_CHUNK_LIMIT: usize = 64 * 1024;

/// The size that the program gives to a body it produces, in `content-length`.
/// Without it, HTTP/1.1 sends the body in chunks.
pub(crate) fn declared_size(headers: &Headers) -> Result<Option<u64>, HttpRuntimeError> {
    if headers.get("transfer-encoding").is_some() {
        return Err(HttpRuntimeError::InvalidRequest);
    }
    let Some(mut values) = headers.get_all("content-length") else {
        return Ok(None);
    };
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let size = value
        .to_str()
        .ok()
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse().ok())
        .ok_or(HttpRuntimeError::InvalidRequest)?;
    if values.next().is_some() {
        return Err(HttpRuntimeError::InvalidRequest);
    }
    Ok(Some(size))
}

/// Upload bytes cross from the Zirk owner task to a protocol driver through a
/// bounded channel. This keeps both the language callback and managed values
/// on their owner stack while the reactor only sees copied native bytes.
pub(crate) struct HttpUploadBody {
    receiver: tokio::sync::mpsc::Receiver<Bytes>,
    sent: UploadSent,
    /// What a declared size still expects.
    left: Option<u64>,
}

/// The producer gave up before the end of its body, which a peer must not
/// take for a complete one.
#[derive(Debug)]
pub(crate) struct UnfinishedUpload;

impl std::fmt::Display for UnfinishedUpload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the request body ended before it was complete")
    }
}

impl std::error::Error for UnfinishedUpload {}

/// Whether the writer of a body ended, and if the body is whole.
#[derive(Clone, Default)]
pub(crate) struct UploadSent(Arc<SentState>);

#[derive(Default)]
struct SentState {
    complete: AtomicBool,
    ended: AtomicBool,
    changed: tokio::sync::Notify,
}

impl UploadSent {
    fn end(&self, complete: bool) {
        if complete {
            self.0.complete.store(true, Ordering::Release);
        }
        self.0.ended.store(true, Ordering::Release);
        self.0.changed.notify_waiters();
    }

    fn is_complete(&self) -> bool {
        self.0.complete.load(Ordering::Acquire)
    }

    async fn ended(&self) {
        loop {
            let mut changed = pin!(self.0.changed.notified());
            changed.as_mut().enable();
            if self.0.ended.load(Ordering::Acquire) {
                return;
            }
            changed.await;
        }
    }

    /// Waits for an answer, `limit` at most once the body ended.
    pub(crate) async fn response_within<F: Future>(
        &self,
        limit: Duration,
        answer: F,
    ) -> Result<F::Output, HttpRuntimeError> {
        let mut answer = pin!(answer);
        tokio::select! {
            biased;
            output = &mut answer => return Ok(output),
            () = self.ended() => {}
        }
        tokio::time::timeout(limit, answer)
            .await
            .map_err(|_| HttpRuntimeError::Timeout)
    }
}

/// As [`UploadSent::response_within`], for a request that may have its body whole.
pub(crate) async fn response_within<F: Future>(
    sent: Option<&UploadSent>,
    limit: Duration,
    answer: F,
) -> Result<F::Output, HttpRuntimeError> {
    match sent {
        Some(sent) => sent.response_within(limit, answer).await,
        None => tokio::time::timeout(limit, answer)
            .await
            .map_err(|_| HttpRuntimeError::Timeout),
    }
}

pub(crate) struct HttpUploadWriter {
    owner: crate::task::TaskId,
    sender: Option<tokio::sync::mpsc::Sender<Bytes>>,
    sent: UploadSent,
    left: Option<u64>,
    /// How long the peer can take nothing.
    idle: Duration,
}

impl HttpUploadBody {
    /// `size` is the one of [`declared_size`].
    pub(crate) fn channel(
        owner: crate::task::TaskId,
        size: Option<u64>,
        idle: Duration,
    ) -> (HttpUploadWriter, Self) {
        let (sender, receiver) = tokio::sync::mpsc::channel(HTTP_UPLOAD_QUEUE_CAPACITY);
        let sent = UploadSent::default();
        (
            HttpUploadWriter {
                owner,
                sender: Some(sender),
                sent: sent.clone(),
                left: size,
                idle,
            },
            Self {
                receiver,
                sent,
                left: size,
            },
        )
    }

    #[cfg(feature = "http3")]
    pub(crate) fn sent(&self) -> UploadSent {
        self.sent.clone()
    }

    #[cfg(feature = "http3")]
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Bytes>, UnfinishedUpload> {
        let chunk = self.receiver.recv().await;
        if chunk.is_none() && !self.sent.is_complete() {
            return Err(UnfinishedUpload);
        }
        Ok(chunk)
    }
}

impl HttpUploadWriter {
    pub(crate) fn sent(&self) -> UploadSent {
        self.sent.clone()
    }

    /// Copies one chunk and parks the owner task until the protocol driver has
    /// taken the previous chunk. The queue therefore retains at most 64 KiB.
    pub(crate) fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), HttpRuntimeError> {
        block_on_current(self.write_chunk_async(bytes)).map_err(not_waited)?
    }

    async fn write_chunk_async(&mut self, bytes: &[u8]) -> Result<(), HttpRuntimeError> {
        if crate::executor::current_task() != self.owner {
            return Err(HttpRuntimeError::InvalidRequest);
        }
        let Some(sender) = &self.sender else {
            return Err(HttpRuntimeError::InvalidRequest);
        };
        if bytes.len() > HTTP_UPLOAD_CHUNK_LIMIT {
            return Err(HttpRuntimeError::BodyTooLarge);
        }
        let left = match self.left {
            Some(left) => Some(
                left.checked_sub(bytes.len() as u64)
                    .ok_or(HttpRuntimeError::Protocol)?,
            ),
            None => None,
        };
        tokio::time::timeout(self.idle, sender.send(Bytes::copy_from_slice(bytes)))
            .await
            .map_err(|_| HttpRuntimeError::Timeout)?
            .map_err(|_| HttpRuntimeError::Cancelled)?;
        self.left = left;
        Ok(())
    }

    /// The body is whole, and has the size that it declared.
    pub(crate) fn finish(&mut self) -> Result<(), HttpRuntimeError> {
        if crate::executor::current_task() != self.owner || self.sender.is_none() {
            return Err(HttpRuntimeError::InvalidRequest);
        }
        if self.left.is_some_and(|left| left != 0) {
            return Err(HttpRuntimeError::Protocol);
        }
        self.sent.end(true);
        self.sender = None;
        Ok(())
    }
}

impl Drop for HttpUploadWriter {
    fn drop(&mut self) {
        self.sent.end(false);
    }
}

fn not_waited(error: NetworkFutureError) -> HttpRuntimeError {
    match error {
        NetworkFutureError::Cancelled => HttpRuntimeError::Cancelled,
        NetworkFutureError::CapacityExceeded => HttpRuntimeError::Transport,
    }
}

/// Sends what `producer` gives and then waits for the answer of `exchange`.
///
/// The producer runs between two waits and never inside one, because it can
/// wait too: for a file that another client sends, for example.
pub(crate) fn send_body<R>(
    exchange: impl Future<Output = Result<R, HttpRuntimeError>>,
    mut upload: HttpUploadWriter,
    mut producer: impl FnMut() -> Result<Option<Vec<u8>>, HttpRuntimeError>,
) -> Result<R, HttpRuntimeError> {
    let mut exchange = pin!(exchange);
    let mut answer = None;
    loop {
        if crate::executor::current_task_cancel_requested() {
            return Err(HttpRuntimeError::Cancelled);
        }
        let Some(chunk) = producer()?.filter(|chunk| !chunk.is_empty()) else {
            break;
        };
        if crate::executor::current_task_cancel_requested() {
            return Err(HttpRuntimeError::Cancelled);
        }
        let written = block_on_current(async {
            let mut write = pin!(upload.write_chunk_async(&chunk));
            if answer.is_none() {
                tokio::select! {
                    biased;
                    written = &mut write => return written,
                    output = &mut exchange => answer = Some(output?),
                }
            }
            write.await
        })
        .map_err(not_waited)?;
        match written {
            Ok(()) => {}
            // The peer takes no more, usually because it already answered.
            Err(HttpRuntimeError::Cancelled) => {
                drop(upload);
                return match answer {
                    Some(answer) => Ok(answer),
                    None => block_on_current(exchange).map_err(not_waited)?,
                };
            }
            Err(error) => return Err(error),
        }
    }
    if crate::executor::current_task_cancel_requested() {
        return Err(HttpRuntimeError::Cancelled);
    }
    upload.finish()?;
    match answer {
        Some(answer) => Ok(answer),
        None => block_on_current(exchange).map_err(not_waited)?,
    }
}

impl hyper::body::Body for HttpUploadBody {
    type Data = Bytes;
    type Error = UnfinishedUpload;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        match self.receiver.poll_recv(context) {
            Poll::Ready(Some(bytes)) => {
                self.left = self
                    .left
                    .map(|left| left.saturating_sub(bytes.len() as u64));
                Poll::Ready(Some(Ok(hyper::body::Frame::data(bytes))))
            }
            Poll::Ready(None) if self.sent.is_complete() => Poll::Ready(None),
            Poll::Ready(None) => Poll::Ready(Some(Err(UnfinishedUpload))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.receiver.is_closed() && self.receiver.is_empty() && self.sent.is_complete()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.left.map_or_else(
            hyper::body::SizeHint::default,
            hyper::body::SizeHint::with_exact,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_declares_one_size_or_none() {
        let declared = |fields: &[(&str, &str)]| {
            let mut headers = Headers::new();
            for (name, value) in fields {
                headers.append(name, value.as_bytes()).unwrap();
            }
            declared_size(&headers).ok()
        };
        assert_eq!(declared(&[]), Some(None));
        let large = [("content-length", "3000000000")];
        assert_eq!(declared(&large), Some(Some(3_000_000_000)));
        for wrong in ["", "-1", "+1", "1, 1", "99999999999999999999"] {
            assert_eq!(declared(&[("content-length", wrong)]), None, "{wrong}");
        }
        assert_eq!(declared(&[("transfer-encoding", "chunked")]), None);
    }

    #[test]
    fn a_body_ends_only_with_the_size_it_declared() {
        let outcome = crate::executor::Executor::new().run_with_root(|| {
            let owner = crate::executor::current_task();
            let second = Duration::from_secs(1);
            let (mut writer, _body) = HttpUploadBody::channel(owner, Some(4), second);
            writer.write_chunk(b"abc").unwrap();
            assert!(writer.finish().is_err());
            assert!(writer.write_chunk(b"de").is_err());
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }
}
