//! The configurable limits of a served request: header count and size, body
//! size, multipart parts and handler time.
//!
//! Every limit on the size of a request can only be lowered from its default,
//! so the memory a connection can hold is never above what the fixed limits
//! allowed. Handler time can also be raised, up to an hour like the other server
//! timeouts, and so can the memory of all the bodies together.

use std::cell::Cell;
use std::time::Duration;

use zirk_runtime_core::http_multipart::{MAX_MULTIPART_PARTS, MultipartError, parse_multipart};
use zirk_runtime_core::http_values::{
    MAX_HTTP_BUFFERED_BODY_BYTES, MAX_HTTP_HEADER_BYTES, MAX_HTTP_HEADER_COUNT,
};

use crate::http_runtime::{
    DEFAULT_HTTP_SERVER_HANDLER_TIMEOUT, HttpResponseValues, HttpRuntimeError, simple_response,
};
use crate::http_upload::UploadRoutes;

const MAX_HANDLER_TIMEOUT_MS: u64 = 3_600_000;
const LEAST_UPLOADS: usize = 16;
const MOST_UPLOADS: usize = 256;
/// What each one may have of its body in memory.
const UPLOAD_BYTES: usize = 1024 * 1024;

/// What one serving call accepts from a request and gives its handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServerLimits {
    /// Bytes of all header names and values; pseudo-headers do not count.
    pub header_bytes: usize,
    pub header_count: usize,
    /// Bytes of a body, both as received and after its content codings.
    pub body_bytes: usize,
    /// Bytes of all the bodies that the server has at the same time.
    pub body_memory: usize,
    pub multipart_parts: usize,
    pub handler_timeout: Duration,
    /// Whether the handler answers the requests whose body is refused, which
    /// it receives without the body.
    pub forward_refusals: bool,
    /// The routes of a router that receives some bodies by parts.
    pub uploads: Option<&'static UploadRoutes>,
    /// How many of those bodies the server receives at the same time.
    pub uploads_at_once: usize,
    /// How long a connection that had a request waits for the next one, when it
    /// is not the time of the headers.
    pub idle: Option<Duration>,
}

impl Default for ServerLimits {
    fn default() -> Self {
        Self {
            header_bytes: MAX_HTTP_HEADER_BYTES,
            header_count: MAX_HTTP_HEADER_COUNT,
            body_bytes: MAX_HTTP_BUFFERED_BODY_BYTES,
            body_memory: crate::http_body_memory::DEFAULT_BYTES,
            multipart_parts: MAX_MULTIPART_PARTS,
            handler_timeout: DEFAULT_HTTP_SERVER_HANDLER_TIMEOUT,
            forward_refusals: false,
            uploads: None,
            uploads_at_once: LEAST_UPLOADS,
            idle: None,
        }
    }
}

/// In a container, the uploads may have half of its memory.
pub(crate) fn uploads_for(handlers: usize, memory: Option<usize>) -> usize {
    let fitting = memory.map_or(MOST_UPLOADS, |memory| memory / (2 * UPLOAD_BYTES));
    (handlers / 2)
        .min(fitting)
        .clamp(LEAST_UPLOADS, MOST_UPLOADS)
}

impl ServerLimits {
    /// Half of the handlers may receive uploads, so that slow ones always leave
    /// the other half for the rest of the requests.
    pub(crate) fn sharing(self, handlers: usize) -> Self {
        Self {
            uploads_at_once: uploads_for(handlers, crate::machine_memory::bytes()),
            ..self
        }
    }

    pub(crate) fn new(
        header_bytes: u64,
        header_count: u64,
        body_bytes: u64,
        multipart_parts: u64,
        handler_timeout_ms: u64,
    ) -> Option<Self> {
        let bounded = |value: u64, minimum: u64, maximum: usize| {
            (value >= minimum && value <= maximum as u64).then_some(value as usize)
        };
        if !(1..=MAX_HANDLER_TIMEOUT_MS).contains(&handler_timeout_ms) {
            return None;
        }
        Some(Self {
            header_bytes: bounded(header_bytes, 1, MAX_HTTP_HEADER_BYTES)?,
            header_count: bounded(header_count, 1, MAX_HTTP_HEADER_COUNT)?,
            body_bytes: bounded(body_bytes, 0, MAX_HTTP_BUFFERED_BODY_BYTES)?,
            multipart_parts: bounded(multipart_parts, 1, MAX_MULTIPART_PARTS)?,
            handler_timeout: Duration::from_millis(handler_timeout_ms),
            forward_refusals: false,
            ..Self::default()
        })
    }

    /// What the handler is told of a body that it can answer for, when this
    /// serving call forwards them.
    pub(crate) fn forwarded(&self, error: HttpRuntimeError) -> Option<&'static str> {
        match error {
            _ if !self.forward_refusals => None,
            HttpRuntimeError::BodyTooLarge => Some("Request body too large"),
            HttpRuntimeError::TooManyParts => Some("Too many multipart parts"),
            // The router knows this text, which has another status.
            HttpRuntimeError::UnsupportedCoding => Some("Unsupported content encoding"),
            HttpRuntimeError::TooManyUploads => Some("Too many uploads at the same time"),
            _ => None,
        }
    }

    pub(crate) fn headers_exceed(&self, headers: &http::HeaderMap) -> bool {
        headers.len() > self.header_count
            || headers
                .iter()
                .map(|(name, value)| name.as_str().len() + value.len())
                .sum::<usize>()
                > self.header_bytes
    }

    /// Whether a `multipart/form-data` body has more parts than allowed. The
    /// default is left to the parser the handler calls, which has that bound.
    pub(crate) fn parts_exceed(&self, content_type: Option<&[u8]>, body: &[u8]) -> bool {
        if self.multipart_parts >= MAX_MULTIPART_PARTS {
            return false;
        }
        let Some(boundary) = content_type
            .and_then(|value| std::str::from_utf8(value).ok())
            .and_then(|value| value.parse::<mime::Mime>().ok())
            .filter(|media| media.essence_str() == "multipart/form-data")
            .and_then(|media| {
                media
                    .get_param(mime::BOUNDARY)
                    .map(|boundary| boundary.as_str().to_owned())
            })
        else {
            return false;
        };
        match parse_multipart(body, &boundary) {
            Ok(parts) => parts.len() > self.multipart_parts,
            Err(error) => error == MultipartError::TooManyParts,
        }
    }
}

/// The answer to a request the server does not hand to its handler.
pub(crate) fn rejection(error: HttpRuntimeError) -> HttpResponseValues {
    match error {
        HttpRuntimeError::HeadersTooLarge => simple_response(431, b"request headers too large"),
        HttpRuntimeError::BodyTooLarge => simple_response(413, b"request body too large"),
        HttpRuntimeError::TooManyParts => simple_response(413, b"too many multipart parts"),
        HttpRuntimeError::UnsupportedCoding => {
            simple_response(415, b"unsupported content encoding")
        }
        HttpRuntimeError::TooManyUploads => simple_response(503, b"too many uploads"),
        HttpRuntimeError::Overloaded => {
            let mut answer = simple_response(503, b"too many request bodies");
            let _ = answer.headers.insert("retry-after", b"5");
            answer
        }
        HttpRuntimeError::Timeout => simple_response(408, b"request body timed out"),
        _ => simple_response(400, b"invalid request"),
    }
}

/// The answer for a handler that did not finish within its time.
pub(crate) fn handler_expired() -> HttpResponseValues {
    simple_response(503, b"request handler timed out")
}

thread_local! {
    static UPLOADS: Cell<Option<&'static UploadRoutes>> = const { Cell::new(None) };
    static IDLE: Cell<Option<Duration>> = const { Cell::new(None) };
    static PENDING: Cell<Option<ServerLimits>> = const { Cell::new(None) };
}

/// The limits of the serving call that is starting. The standard library sets
/// them immediately before the call, with no suspension in between.
pub(crate) fn take() -> ServerLimits {
    let idle = IDLE.take();
    ServerLimits {
        idle,
        ..PENDING.take().unwrap_or_default()
    }
}

/// Gives the serving call that is starting the time of an idle connection.
pub(crate) fn set_idle(milliseconds: u64) {
    IDLE.set(Some(Duration::from_millis(milliseconds)));
}

/// Gives the serving call that is starting the routes that receive their body
/// by parts.
pub(crate) fn set_uploads(routes: &'static UploadRoutes) {
    UPLOADS.set(Some(routes));
}

/// Returns 0 when a value is outside its range, which the standard library
/// has already rejected.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn zirk_http_server_apply_limits(
    header_bytes: u64,
    header_count: u64,
    body_bytes: u64,
    multipart_parts: u64,
    handler_timeout_ms: u64,
    forward_refusals: u64,
    body_memory: u64,
) -> i32 {
    // Taken here, so that they never reach another serving call.
    let uploads = UPLOADS.take();
    let limits = ServerLimits::new(
        header_bytes,
        header_count,
        body_bytes,
        multipart_parts,
        handler_timeout_ms,
    )
    .map(|limits| ServerLimits {
        forward_refusals: forward_refusals != 0,
        uploads,
        body_memory: usize::try_from(body_memory).unwrap_or(usize::MAX),
        ..limits
    });
    PENDING.set(limits);
    i32::from(limits.is_some())
}
