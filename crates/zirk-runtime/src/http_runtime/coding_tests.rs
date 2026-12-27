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

fn encode(bytes: Vec<u8>, coding: ContentCoding) -> Vec<u8> {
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
        for codings in ["zstd, gzip", "gzip, zstd", "gzip, , br"] {
            let body = encode(b"body".to_vec(), ContentCoding::Gzip);
            let (result, request) = request(codings, body);
            assert_eq!(result, Err(HttpRuntimeError::Protocol), "{codings}");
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
