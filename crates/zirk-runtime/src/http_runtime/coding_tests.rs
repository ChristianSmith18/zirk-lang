//! Stacked content codings share one budget, in both directions.

use super::*;
use crate::executor::Executor;
use crate::network_future::block_on_current;
use zirk_runtime_core::http_values::{HttpMethod, HttpRequestValues, Url};

fn run(body: impl FnOnce() + Send + 'static) {
    let outcome = Executor::new().run_with_root(move || {
        body();
        0
    });
    assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
}

/// What another program may send: a server of Zirk does not encode with Brotli.
pub(super) async fn brotli(bytes: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    async_compression::tokio::bufread::BrotliEncoder::new(bytes)
        .read_to_end(&mut encoded)
        .await
        .unwrap();
    encoded
}

fn encode(bytes: Vec<u8>, coding: ContentCoding) -> Vec<u8> {
    if coding == ContentCoding::Brotli {
        return block_on_current(async move { brotli(&bytes).await }).unwrap();
    }
    block_on_current(encode_response_body(Arc::new(bytes), coding))
        .unwrap()
        .unwrap()
}

fn request(codings: &str, body: Vec<u8>) -> (Result<(), HttpRuntimeError>, HttpRequestValues) {
    let mut request = HttpRequestValues::new(
        HttpMethod::Post,
        Url::parse("http://example.test/").unwrap(),
    );
    request
        .headers
        .insert("content-encoding", codings.as_bytes())
        .unwrap();
    request.body = body;
    block_on_current(async move {
        let result = decode_request_content(&mut request, MAX_HTTP_BUFFERED_BODY_BYTES).await;
        (result, request)
    })
    .unwrap()
}

#[test]
fn stacked_request_codings_decode_in_reverse_order() {
    run(|| {
        let stacked = encode(
            encode(b"request body".to_vec(), ContentCoding::Gzip),
            ContentCoding::Brotli,
        );
        let (result, decoded) = request("gzip, br", stacked);
        assert_eq!(result, Ok(()));
        assert_eq!(decoded.body, b"request body");
        assert!(decoded.headers.get("content-encoding").is_none());
    });
}

#[test]
fn an_unknown_coding_anywhere_in_a_stack_rejects_the_body() {
    run(|| {
        for (codings, error) in [
            ("zstd, gzip", HttpRuntimeError::UnsupportedCoding),
            ("gzip, zstd", HttpRuntimeError::UnsupportedCoding),
            ("gzip, , br", HttpRuntimeError::Protocol),
        ] {
            let body = encode(b"body".to_vec(), ContentCoding::Gzip);
            let (result, request) = request(codings, body);
            assert_eq!(result, Err(error), "{codings}");
            assert!(request.body.is_empty(), "no bytes are exposed");
        }
    });
}

#[test]
fn a_truncated_inner_layer_is_a_protocol_error() {
    run(|| {
        let mut inner = encode(vec![b'x'; 4096], ContentCoding::Gzip);
        inner.truncate(inner.len() - 6);
        let (result, _) = request("gzip, br", encode(inner, ContentCoding::Brotli));
        assert_eq!(result, Err(HttpRuntimeError::Protocol));
    });
}

#[test]
fn layers_within_the_expansion_limit_cannot_exceed_it_together() {
    run(|| {
        // A short block repeated many times compresses well twice.
        let plain: Vec<u8> = (0..=63u8).cycle().take(4 * 1024 * 1024).collect();
        let inner = encode(plain.clone(), ContentCoding::Gzip);
        let outer = encode(inner.clone(), ContentCoding::Gzip);
        assert!(plain.len() / inner.len() < HTTP_MAX_DECOMPRESSION_RATIO);
        assert!(inner.len() / outer.len() < HTTP_MAX_DECOMPRESSION_RATIO);
        assert!(plain.len() / outer.len() > HTTP_MAX_DECOMPRESSION_RATIO);
        let (result, _) = request("gzip, gzip", outer);
        assert_eq!(result, Err(HttpRuntimeError::BodyTooLarge));
        // One of the same layers alone is accepted.
        let (result, decoded) = request("gzip", inner);
        assert_eq!(result, Ok(()));
        assert_eq!(decoded.body.len(), plain.len());
    });
}

/// A gzip stream of `blocks` empty stored blocks: input that a decoder reads
/// without ever producing output.
pub(super) fn empty_blocks(blocks: usize) -> Vec<u8> {
    let mut stream = vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0xff];
    for _ in 0..blocks {
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0xff, 0xff]);
    }
    // The final block, then the checksum and length of nothing.
    stream.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    stream.extend_from_slice(&[0; 8]);
    stream
}

pub(super) fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        use tokio::io::AsyncReadExt;
        let mut encoded = Vec::new();
        async_compression::tokio::bufread::GzipEncoder::new(bytes)
            .read_to_end(&mut encoded)
            .await
            .unwrap();
        encoded
    })
}

/// Two gzip layers, sent as `gzip, gzip`: the first one decoded yields more
/// than the expansion limit, and the second yields nothing from it.
pub(super) fn empty_over_the_limit() -> Vec<u8> {
    let inner = empty_blocks(HTTP_EXPANDED_RESPONSE_LIMIT / 5 + 1024);
    let outer = gzip_bytes(&inner);
    assert!(outer.len() < 128 * 1024, "{}", outer.len());
    outer
}

fn bounded<T>(future: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), future)
            .await
            .expect("the decoder ends within its time limit")
    })
}

/// Drains a decoder stack and returns how much it produced.
async fn drain(
    codings: Vec<ContentCoding>,
    body: Vec<u8>,
    budget: Duration,
) -> Result<usize, HttpRuntimeError> {
    let (input, compressed) = HttpBodyReader::new(HttpStreamingBody::Buffered {
        bytes: Bytes::from(body),
        offset: 0,
    });
    let mut decoder = decoder_stack(codings, input, compressed, budget);
    let mut bytes = vec![0; 64 * 1024];
    let mut spent = Duration::ZERO;
    let mut total = 0;
    loop {
        let count = read_with_cpu_budget(&mut decoder, &mut bytes, &mut spent, budget)
            .await
            .map_err(|error| map_body_reader_error(&error))?;
        if count == 0 {
            return Ok(total);
        }
        total += count;
    }
}

#[test]
fn an_inner_layer_is_held_to_the_expansion_limit() {
    let body = empty_over_the_limit();
    let result = bounded(drain(
        vec![ContentCoding::Gzip, ContentCoding::Gzip],
        body,
        Duration::from_secs(15),
    ));
    assert_eq!(result, Err(HttpRuntimeError::BodyTooLarge));
}

#[test]
fn input_that_yields_nothing_is_held_to_the_time_budget() {
    // One poll of the codec would read all of it, and an optimized one takes
    // well over the budget to do so.
    let body = empty_blocks(4_000_000);
    let length = body.len();
    let (result, read) = bounded(async move {
        let (input, compressed) = HttpBodyReader::new(HttpStreamingBody::Buffered {
            bytes: Bytes::from(body),
            offset: 0,
        });
        let budget = Duration::from_millis(1);
        let mut decoder = decoder_stack(
            vec![ContentCoding::Gzip],
            input,
            Arc::clone(&compressed),
            budget,
        );
        let mut bytes = [0; 1024];
        let mut spent = Duration::ZERO;
        let result = read_with_cpu_budget(&mut decoder, &mut bytes, &mut spent, budget)
            .await
            .map_err(|error| map_body_reader_error(&error));
        (result, compressed.load(Ordering::Relaxed))
    });
    assert_eq!(result, Err(HttpRuntimeError::Timeout));
    // The budget stopped the codec partway, not once it was done.
    assert!(read < length / 2, "{read} of {length}");
}

#[test]
fn a_decoder_that_yields_nothing_lets_other_work_run() {
    let body = empty_blocks(200_000);
    let turns = bounded(async {
        let turns = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&turns);
        let other = tokio::spawn(async move {
            loop {
                counted.fetch_add(1, Ordering::Relaxed);
                tokio::task::yield_now().await;
            }
        });
        let result = drain(vec![ContentCoding::Gzip], body, Duration::from_secs(15)).await;
        other.abort();
        assert_eq!(result, Ok(0));
        turns.load(Ordering::Relaxed)
    });
    assert!(turns > 2, "{turns}");
}

#[test]
fn legitimate_stacked_bodies_are_unchanged_by_the_layer_limits() {
    // Varied enough to stay well inside the expansion ratio.
    let mut state = 0x2545_f491_u32;
    let plain: Vec<u8> = (0..3 * 1024 * 1024)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 0x0f) as u8
        })
        .collect();
    let body = gzip_bytes(&gzip_bytes(&plain));
    let result = bounded(drain(
        vec![ContentCoding::Gzip, ContentCoding::Gzip],
        body,
        Duration::from_secs(15),
    ));
    assert_eq!(result, Ok(plain.len()));
}

#[test]
fn a_response_with_an_inner_layer_over_the_limit_is_too_large() {
    let body = empty_over_the_limit();
    crate::http_serve::within(Duration::from_secs(20), move || {
        run(move || {
            let mut headers = Headers::new();
            headers.insert("content-encoding", b"gzip, gzip").unwrap();
            let (_headers, decoded, worker) = block_on_current(async {
                decode_response_body(
                    headers,
                    HttpStreamingBody::Buffered {
                        bytes: Bytes::from(body),
                        offset: 0,
                    },
                    &AcceptEncoding::parse(&Headers::new()).unwrap(),
                )
            })
            .unwrap()
            .unwrap();
            let HttpStreamingBody::Chunks(mut chunks) = decoded else {
                panic!("compressed response must stream decoded chunks");
            };
            let result = block_on_current(async move {
                while let Some(chunk) = chunks.recv().await {
                    chunk?;
                }
                Ok::<(), HttpRuntimeError>(())
            })
            .unwrap();
            drop(worker);
            assert_eq!(result, Err(HttpRuntimeError::BodyTooLarge));
        });
    });
}
