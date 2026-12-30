//! Everything that can hand code to the executor, where it runs beside the
//! rest of the program.
//!
//! `validate_strict_flow` uses it to decide what a thread or a `parallel`
//! region may read. A source it cannot rule out counts as present:
//!
//! * `spawn` and every branch of `concurrent { }`;
//! * the calls the checker records as starting a task (`Concurrent`, `Timer`,
//!   `application.spawn_service`, `App.on_background_error`);
//! * the standard library leaves whose binding is in [`NATIVE_SOURCES`].
//!
//! Calls are recognized by what the checker resolved, not by how they are
//! spelled. `tests/task_sources.rs` compares these tables with the
//! instructions lowering emits, with the leaves the standard library declares
//! and with what the checker records.

/// Bindings of standard library leaves that keep a function and run it on the
/// executor.
pub const NATIVE_SOURCES: &[&str] = &[
    "std.http.server_response_stream_register",
    "std.http.request_stream",
    "std.http.request_stream_result",
    "std.http.request_stream_named_result",
    "std.http.server.serve_once",
    "std.http.server.serve_http3",
    "std.http.server.serve_listener",
    "std.http.server.serve_tls_listener",
    "std.http.server.websocket_serve_http3_once",
    "std.http.server.websocket_serve_once",
    "std.http.server.websocket_serve_tls_once",
    "std.http.server.serve_tls_once",
    "std.http.server.serve_tls_requests",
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
