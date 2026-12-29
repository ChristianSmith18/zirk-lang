//! Everything that can hand code to the executor, where it runs beside the
//! rest of the program.
//!
//! `validate_strict_flow` uses it to decide what a thread or a `parallel`
//! region may read. A source it cannot rule out counts as present:
//!
//! * `spawn` and every branch of `concurrent { }`;
//! * a function given to any built-in namespace (`Concurrent`, `Timer`,
//!   `application`), other than `Thread.run` and `Parallel.each`;
//! * a handler assigned to `App.on_background_error`;
//! * the standard library leaves in [`NATIVE_SOURCES`].
//!
//! `tests/task_sources.rs` compares these tables with the instructions lowering
//! emits and with the leaves the standard library declares, so a new way of
//! starting user code fails there until it is listed.

/// Standard library leaves that keep a function and run it on the executor.
pub const NATIVE_SOURCES: &[&str] = &[
    "register_server_producer_native",
    "request_stream_native",
    "request_stream_result_native",
    "request_stream_named_result_native",
    "serve_once_native",
    "serve_http3_native",
    "serve_listener_native",
    "serve_tls_listener_native",
    "server_control_serve_http3_native",
    "serve_http3_websocket_once_native",
    "serve_websocket_once_native",
    "serve_tls_websocket_once_native",
    "serve_tls_once_native",
    "serve_tls_requests_native",
];

/// Who runs the function an instruction is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// The executor, beside other code.
    OnTheExecutor,
    /// Other threads while the caller waits: a `parallel` region or
    /// `Thread.run`.
    WhileTheCallerWaits,
    /// The caller itself.
    OnTheCaller,
    /// Nobody: the field of that name holds data.
    NotCode,
}

/// Every IR instruction that is given code to run.
pub const CALLBACK_INSTRUCTIONS: &[(&str, Runs)] = &[
    ("HttpClientRequestStream", Runs::OnTheExecutor),
    ("HttpRequestStream", Runs::OnTheExecutor),
    ("HttpRegisterServerResponseProducer", Runs::OnTheExecutor),
    ("HttpServerServeOnce", Runs::OnTheExecutor),
    ("HttpServerServeListener", Runs::OnTheExecutor),
    ("HttpServerServeHttp3", Runs::OnTheExecutor),
    ("HttpServerWebSocketServeOnce", Runs::OnTheExecutor),
    ("HttpServerWebSocketServeHttp3Once", Runs::OnTheExecutor),
    ("BranchStart", Runs::OnTheExecutor),
    ("BackgroundStart", Runs::OnTheExecutor),
    ("ServiceStart", Runs::OnTheExecutor),
    ("AppSetBackgroundError", Runs::OnTheExecutor),
    ("ThreadRun", Runs::WhileTheCallerWaits),
    ("ParallelForStart", Runs::WhileTheCallerWaits),
    ("CallCallable", Runs::OnTheCaller),
    ("MutexWithCall", Runs::OnTheCaller),
    ("OnceInit", Runs::OnTheCaller),
    ("HttpRequest", Runs::NotCode),
    ("HttpClientRequest", Runs::NotCode),
    ("HttpRequestSecret", Runs::NotCode),
    ("HttpPost", Runs::NotCode),
    ("HttpPostJson", Runs::NotCode),
    ("HttpPostBytes", Runs::NotCode),
    ("HttpResponseToStream", Runs::NotCode),
    ("HttpResponseText", Runs::NotCode),
    ("HttpFormParse", Runs::NotCode),
    ("HttpMultipartParse", Runs::NotCode),
];
