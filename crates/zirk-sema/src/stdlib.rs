//! Compiler-owned registry for the trusted Zirk standard library boundary.
//!
//! This is deliberately metadata, not language syntax: user packages cannot
//! register entries and no Zirk declaration exposes a Rust/native marker.

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StandardLibraryKey {
    pub package: String,
    pub module: String,
    pub name: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardLibraryEntry {
    pub key: StandardLibraryKey,
    pub compiler_binding: &'static str,
}

/// A public module offered by the compiler-provided standard package set. This
/// is resolver metadata only: source authors still see ordinary packages and
/// modules, never a host-language binding marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardModule {
    pub package: &'static str,
    pub module: &'static str,
}

/// The type and method names that reach the bundled collection pipeline
/// (`std/collections/pipeline.zrk`). Every adapter not listed as a member is
/// only reachable through an iterator, whose type or constructor names it.
const PIPELINE_TYPES: &[&str] = &["Iterable", "Iterator", "Generator", "gen", "iterator"];
const PIPELINE_MEMBERS: &[&str] = &[
    "flat_map",
    "take",
    "skip",
    "any",
    "all",
    "find",
    "position",
    "zip",
    "sort",
    "sort_unstable",
    "sort_by",
    "sort_with",
    "to_list",
    "to_array",
    "to_set",
    "to_map",
    "fill",
    "remove_at",
    "splice",
    "clear",
    "filter",
    "map",
    "map_values",
    "get_or_insert_with",
    "clone",
    "view",
    "windows_view",
];

/// Whether `source` may ask a type for its identity (`.type()`). As coarse as
/// [`uses_collection_pipeline`].
pub fn uses_reflect(source: &str) -> bool {
    source.split('.').skip(1).any(|after| {
        skip_trivia(after)
            .strip_prefix("type")
            .is_some_and(|rest| skip_trivia(rest).starts_with('('))
    })
}

/// Whether `source` may use the collection pipeline. A coarse textual test: a
/// false positive only costs the check of an unused file.
pub fn uses_collection_pipeline(source: &str) -> bool {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    if source
        .split(|character| !is_word(character))
        // The rule `@Unique` of `std.data` makes a set of its list.
        .any(|word| PIPELINE_TYPES.contains(&word) || word == "Unique")
    {
        return true;
    }
    source.split('.').skip(1).any(|after| {
        let after = skip_trivia(after);
        let end = after.find(|c| !is_word(c)).unwrap_or(after.len());
        PIPELINE_MEMBERS.contains(&&after[..end])
    })
}

/// `text` without the whitespace and comments it starts with.
fn skip_trivia(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let (rest, close) = match (text.strip_prefix("//"), text.strip_prefix("/*")) {
            (Some(rest), _) => (rest, "\n"),
            (_, Some(rest)) => (rest, "*/"),
            _ => return text,
        };
        text = rest.find(close).map_or("", |at| &rest[at + close.len()..]);
    }
}

#[cfg(test)]
mod collection_pipeline_tests {
    use super::uses_collection_pipeline;

    #[test]
    fn only_members_and_iterator_names_load_the_pipeline() {
        assert!(uses_collection_pipeline("inmut a = list.take(1);"));
        assert!(uses_collection_pipeline(
            "class C implements Iterator<Int32> {}"
        ));
        assert!(!uses_collection_pipeline(
            "inmut take = 1; fn all(): Void {}"
        ));
        assert!(uses_collection_pipeline(
            "import { Unique } from std.data::validate;"
        ));
        // A comment between the dot and the name still names the member.
        assert!(uses_collection_pipeline("list./* a */sort();"));
        assert!(uses_collection_pipeline("list. // a\n sort();"));
    }

    #[test]
    fn a_program_with_json_does_not_load_the_pipeline() {
        assert!(!uses_collection_pipeline(include_str!(
            "../../../stdlib/std/json/json.zrk"
        )));
    }
}

pub fn standard_module(path: &str) -> Option<StandardModule> {
    match path {
        "std.io" => Some(StandardModule {
            package: "std.io",
            module: "io",
        }),
        "std.io::stdin" => Some(StandardModule {
            package: "std.io",
            module: "stdin",
        }),
        "std.io::stdout" => Some(StandardModule {
            package: "std.io",
            module: "stdout",
        }),
        "std.io::stderr" => Some(StandardModule {
            package: "std.io",
            module: "stderr",
        }),
        "std.process" => Some(StandardModule {
            package: "std.process",
            module: "process",
        }),
        "std.reflect" => Some(StandardModule {
            package: "std.reflect",
            module: "reflect",
        }),
        "std.system" => Some(StandardModule {
            package: "std.system",
            module: "system",
        }),
        "std.environment" => Some(StandardModule {
            package: "std.environment",
            module: "environment",
        }),
        "std.environment::environment" => Some(StandardModule {
            package: "std.environment",
            module: "environment",
        }),
        "std.environment::file" => Some(StandardModule {
            package: "std.environment",
            module: "file",
        }),
        "std.http" => Some(StandardModule {
            package: "std.http",
            module: "http",
        }),
        "std.http::http" => Some(StandardModule {
            package: "std.http",
            module: "http",
        }),
        "std.terminal" | "std.terminal::terminal" => Some(StandardModule {
            package: "std.terminal",
            module: "terminal",
        }),
        "std.json" => Some(StandardModule {
            package: "std.json",
            module: "json",
        }),
        "std.json::stream" => Some(StandardModule {
            package: "std.json",
            module: "stream",
        }),
        "std.json::json" => Some(StandardModule {
            package: "std.json",
            module: "json",
        }),
        "std.data" | "std.data::validate" => Some(StandardModule {
            package: "std.data",
            module: "validate",
        }),
        "std.data::transform" => Some(StandardModule {
            package: "std.data",
            module: "transform",
        }),
        "std.decorators" => Some(StandardModule {
            package: "std.decorators",
            module: "decorators",
        }),
        "std.collections" => Some(StandardModule {
            package: "std.collections",
            module: "collections",
        }),
        "std.sync" => Some(StandardModule {
            package: "std.sync",
            module: "sync",
        }),
        "std.testing" => Some(StandardModule {
            package: "std.testing",
            module: "testing",
        }),
        "std.time" => Some(StandardModule {
            package: "std.time",
            module: "time",
        }),
        "std.net" => Some(StandardModule {
            package: "std.net",
            module: "net",
        }),
        "std.net::tcp" => Some(StandardModule {
            package: "std.net",
            module: "tcp",
        }),
        "std.net::dns" => Some(StandardModule {
            package: "std.net",
            module: "dns",
        }),
        "std.net::address" => Some(StandardModule {
            package: "std.net",
            module: "address",
        }),
        "std.net::tls" => Some(StandardModule {
            package: "std.net",
            module: "tls",
        }),
        "std.net::udp" => Some(StandardModule {
            package: "std.net",
            module: "udp",
        }),
        "std.net::local" => Some(StandardModule {
            package: "std.net",
            module: "local",
        }),
        "std.net::options" => Some(StandardModule {
            package: "std.net",
            module: "options",
        }),
        "std.net::cause" => Some(StandardModule {
            package: "std.net",
            module: "cause",
        }),
        "std.net::interfaces" => Some(StandardModule {
            package: "std.net",
            module: "interfaces",
        }),
        "std.path" => Some(StandardModule {
            package: "std.path",
            module: "path",
        }),
        "std.path::path" => Some(StandardModule {
            package: "std.path",
            module: "path",
        }),
        "std.fs" => Some(StandardModule {
            package: "std.fs",
            module: "fs",
        }),
        "std.fs::fs" => Some(StandardModule {
            package: "std.fs",
            module: "fs",
        }),
        _ => None,
    }
}

pub fn registry() -> Vec<StandardLibraryEntry> {
    let mut entries: Vec<StandardLibraryEntry> = [
        ("stdout", "print", "fn print(...args: Stringifiable): Void"),
        (
            "stdout",
            "println",
            "fn println(...args: Stringifiable): Void",
        ),
        ("stdout", "flush", "fn flush(): Result<Void, IoError>"),
        ("stderr", "print", "fn print(...args: Stringifiable): Void"),
        (
            "stderr",
            "println",
            "fn println(...args: Stringifiable): Void",
        ),
        ("stderr", "flush", "fn flush(): Result<Void, IoError>"),
        ("stdin", "read_line", "fn read_line(): String?"),
        (
            "stdin",
            "read_line_result",
            "fn read_line_result(): ReadResult<String>",
        ),
        ("stdin", "read_char", "fn read_char(): ReadResult<Char>"),
        (
            "stdin",
            "read_bytes",
            "fn read_bytes(max: UInt64): ReadResult<Array<Byte>>",
        ),
        (
            "stdin",
            "read_exact",
            "fn read_exact(count: UInt64): Result<Array<Byte>, IoError>",
        ),
        ("stdin", "read_line_async", "fn read_line_async(): String?"),
        (
            "stdin",
            "read_line_result_async",
            "fn read_line_result_async(): ReadResult<String>",
        ),
        (
            "stdin",
            "read_char_async",
            "fn read_char_async(): ReadResult<Char>",
        ),
        (
            "stdin",
            "read_bytes_async",
            "fn read_bytes_async(max: UInt64): ReadResult<Array<Byte>>",
        ),
        (
            "stdin",
            "read_exact_async",
            "fn read_exact_async(count: UInt64): Result<Array<Byte>, IoError>",
        ),
        (
            "stdout",
            "write_async",
            "fn write_async(text: String): Result<Void, IoError>",
        ),
        (
            "stdout",
            "print_async",
            "fn print_async(...args: Stringifiable): Void",
        ),
        (
            "stdout",
            "println_async",
            "fn println_async(...args: Stringifiable): Void",
        ),
        (
            "stdout",
            "flush_async",
            "fn flush_async(): Result<Void, IoError>",
        ),
        (
            "stderr",
            "write_async",
            "fn write_async(text: String): Result<Void, IoError>",
        ),
        (
            "stderr",
            "print_async",
            "fn print_async(...args: Stringifiable): Void",
        ),
        (
            "stderr",
            "println_async",
            "fn println_async(...args: Stringifiable): Void",
        ),
        (
            "stderr",
            "flush_async",
            "fn flush_async(): Result<Void, IoError>",
        ),
    ]
    .into_iter()
    .map(|(module, name, signature)| StandardLibraryEntry {
        key: StandardLibraryKey {
            package: "std.io".into(),
            module: module.into(),
            name: name.into(),
            signature: signature.into(),
        },
        compiler_binding: match (module, name) {
            ("stdout", "print") => "std.io.stdout.print",
            ("stdout", "println") => "std.io.stdout.println",
            ("stdout", "flush") => "std.io.stdout.flush",
            ("stderr", "print") => "std.io.stderr.print",
            ("stderr", "println") => "std.io.stderr.println",
            ("stderr", "flush") => "std.io.stderr.flush",
            ("stdin", "read_line") => "std.io.stdin.read_line",
            ("stdin", "read_line_result") => "std.io.stdin.read_line_result",
            ("stdin", "read_char") => "std.io.stdin.read_char",
            ("stdin", "read_bytes") => "std.io.stdin.read_bytes",
            ("stdin", "read_exact") => "std.io.stdin.read_exact",
            ("stdin", "read_line_async") => "std.io.stdin.read_line_async",
            ("stdin", "read_line_result_async") => "std.io.stdin.read_line_result_async",
            ("stdin", "read_char_async") => "std.io.stdin.read_char_async",
            ("stdin", "read_bytes_async") => "std.io.stdin.read_bytes_async",
            ("stdin", "read_exact_async") => "std.io.stdin.read_exact_async",
            ("stdout", "write_async") => "std.io.stdout.write_async",
            ("stdout", "print_async") => "std.io.stdout.print_async",
            ("stdout", "println_async") => "std.io.stdout.println_async",
            ("stdout", "flush_async") => "std.io.stdout.flush_async",
            ("stderr", "write_async") => "std.io.stderr.write_async",
            ("stderr", "print_async") => "std.io.stderr.print_async",
            ("stderr", "println_async") => "std.io.stderr.println_async",
            ("stderr", "flush_async") => "std.io.stderr.flush_async",
            _ => unreachable!("the registry table is closed"),
        },
    })
    .collect();
    entries.push(StandardLibraryEntry {
        key: StandardLibraryKey {
            package: "std.environment".into(),
            module: "environment".into(),
            name: "get".into(),
            signature: "static get<T from EnvironmentParsable<T> = String>(name: String): Result<T, EnvironmentError>".into(),
        },
        compiler_binding: "std.environment.Environment.get",
    });
    entries.push(StandardLibraryEntry {
        key: StandardLibraryKey {
            package: "std.environment".into(),
            module: "environment".into(),
            name: "list_names".into(),
            signature: "static list_names(): Result<List<String>, EnvironmentError>".into(),
        },
        compiler_binding: "std.environment.Environment.list_names",
    });
    entries
}

/// Looks up only the compiler-owned standard surface. Callers must provide all
/// provenance fields; an external declaration sharing a short name never
/// reaches this registry.
pub fn compiler_binding(
    package: &str,
    module: &str,
    name: &str,
    signature: &str,
) -> Option<&'static str> {
    registry()
        .into_iter()
        .find(|entry| {
            entry.key.package == package
                && entry.key.module == module
                && entry.key.name == name
                && entry.key.signature == signature
        })
        .map(|entry| entry.compiler_binding)
}

/// Returns the closed compiler binding for a member already known to have
/// originated in `std.io`. Import resolution uses this to preserve that
/// provenance at a call site; signatures remain validated separately against
/// the parsed standard source surface.
pub fn compiler_binding_for_member(module: &str, name: &str) -> Option<&'static str> {
    // These are private implementation leaves, callable only while checking
    // the compiler-bundled source file. They are intentionally absent from
    // `registry()`, which describes the public package surface.
    if let ("stdout", "write_line_async") = (module, name) {
        return Some("std.io.stdout.write_line_async");
    }
    if let ("stderr", "write_line_async") = (module, name) {
        return Some("std.io.stderr.write_line_async");
    }
    if let ("stdout", "write_line") = (module, name) {
        return Some("std.io.stdout.write_line");
    }
    if let ("stdout", "write") = (module, name) {
        return Some("std.io.stdout.write");
    }
    if let ("stderr", "write_line") = (module, name) {
        return Some("std.io.stderr.write_line");
    }
    if let ("stderr", "write") = (module, name) {
        return Some("std.io.stderr.write");
    }
    registry()
        .into_iter()
        .find(|entry| entry.key.module == module && entry.key.name == name)
        .map(|entry| entry.compiler_binding)
}

/// Environment API and implementation bindings. Callers must first establish
/// that the class declaration came from the compiler-bundled `std.environment`
/// package; application declarations with the same spelling are not enough.
pub fn compiler_binding_for_environment_member(module: &str, name: &str) -> Option<&'static str> {
    if module != "environment" {
        return None;
    }
    match name {
        "get" => Some("std.environment.Environment.get"),
        "get_int32" => Some("std.environment.Environment.get_int32"),
        "get_float64" => Some("std.environment.Environment.get_float64"),
        "require" => Some("std.environment.Environment.require"),
        "contains" => Some("std.environment.Environment.contains"),
        "get_secret" => Some("std.environment.Environment.get_secret"),
        "list_names" => Some("std.environment.Environment.list_names"),
        // The string reader is a compiler-owned leaf that lowers through the
        // generic Environment.get runtime operation.
        "get_string_native" => Some("std.environment.Environment.get"),
        "get_secret_value" => Some("std.environment.Environment.get_secret_value"),
        "contains_authorized" => Some("std.environment.Environment.contains_authorized"),
        _ => None,
    }
}

/// Private network implementation leaves. These names are bindable only
/// while checking their compiler-bundled `std.net` source module, by full
/// package provenance rather than by short name alone.
pub fn compiler_binding_for_network_member(module: &str, name: &str) -> Option<&'static str> {
    // Each name is its own runtime entry point, so that a program links only
    // the ones it calls.
    match name {
        "operation_native" => return Some("std.net.operation"),
        "dns_native" => return Some("std.net.dns_operation"),
        "tls_native" => return Some("std.net.tls_operation"),
        "tls_configuration_native" => return Some("std.net.tls_configuration_operation"),
        _ => {}
    }
    if module == "interfaces" {
        return match name {
            "snapshot_native" => Some("std.net.interfaces.snapshot"),
            _ => None,
        };
    }
    if module == "dns" {
        return match name {
            "resolve_native" => Some("std.net.dns.resolve"),
            _ => None,
        };
    }
    if module == "udp" {
        return match name {
            "connect_native" => Some("std.net.udp.connect"),
            "bind_native" => Some("std.net.udp.bind"),
            "send_native" => Some("std.net.udp.send"),
            "send_to_native" => Some("std.net.udp.send_to"),
            "send_broadcast_native" => Some("std.net.udp.send_broadcast"),
            "send_multicast_native" => Some("std.net.udp.send_multicast"),
            "join_multicast_native" => Some("std.net.udp.join_multicast"),
            "leave_multicast_native" => Some("std.net.udp.leave_multicast"),
            "receive_native" => Some("std.net.udp.receive"),
            "local_address_native" => Some("std.net.udp.local_address"),
            "close_native" => Some("std.net.udp.close"),
            "is_closed_native" => Some("std.net.udp.is_closed"),
            _ => None,
        };
    }
    if module == "local" {
        return match name {
            "connect_native" => Some("std.net.local.connect"),
            "bind_native" => Some("std.net.local.bind"),
            "accept_native" => Some("std.net.local.accept"),
            "read_native" => Some("std.net.local.read"),
            "write_native" => Some("std.net.local.write"),
            "write_all_native" => Some("std.net.local.write_all"),
            "shutdown_native" => Some("std.net.local.shutdown"),
            "close_stream_native" => Some("std.net.local.close_stream"),
            "is_stream_closed_native" => Some("std.net.local.is_stream_closed"),
            "close_listener_native" => Some("std.net.local.close_listener"),
            "is_listener_closed_native" => Some("std.net.local.is_listener_closed"),
            _ => None,
        };
    }
    if module == "address" {
        return match name {
            "parse_native" => Some("std.net.address.parse"),
            "origin_parse_native" => Some("std.net.address.origin_parse"),
            _ => None,
        };
    }
    if module == "tls" {
        return match name {
            "connect_native" => Some("std.net.tls.connect"),
            "connect_with_trust_roots_native" => Some("std.net.tls.connect_with_trust_roots"),
            "connect_with_options_native" => Some("std.net.tls.connect_with_alpn"),
            "connect_with_client_identity_native" => {
                Some("std.net.tls.connect_with_client_identity")
            }
            "bind_native" => Some("std.net.tls.listen"),
            "bind_with_client_auth_native" => Some("std.net.tls.listen_with_client_auth"),
            "bind_http_native" => Some("std.net.tls.listen_http"),
            "accept_native" => Some("std.net.tls.accept"),
            "accept_until_shutdown_native" => Some("std.net.tls.accept_until_shutdown"),
            "close_listener_native" => Some("std.net.tls.close_listener"),
            "is_listener_closed_native" => Some("std.net.tls.is_listener_closed"),
            "read_native" => Some("std.net.tls.read"),
            "write_all_native" => Some("std.net.tls.write_all"),
            "shutdown_native" => Some("std.net.tls.shutdown"),
            "close_native" => Some("std.net.tls.close"),
            "is_closed_native" => Some("std.net.tls.is_closed"),
            "peer_address_native" => Some("std.net.tls.peer_address"),
            "negotiated_alpn_native" => Some("std.net.tls.negotiated_alpn"),
            "peer_certificate_sha256_native" => Some("std.net.tls.peer_certificate_sha256"),
            _ => None,
        };
    }
    if module != "tcp" {
        return None;
    }
    match name {
        "connect_native" => Some("std.net.tcp.connect"),
        "upgrade_tls_native" => Some("std.net.tcp.upgrade_tls"),
        "read_native" => Some("std.net.tcp.read"),
        "write_native" => Some("std.net.tcp.write"),
        "write_all_native" => Some("std.net.tcp.write_all"),
        "peer_address_native" => Some("std.net.tcp.peer_address"),
        "shutdown_native" => Some("std.net.tcp.shutdown"),
        "close_native" => Some("std.net.tcp.close"),
        "is_closed_native" => Some("std.net.tcp.is_closed"),
        "bind_native" => Some("std.net.tcp.listen"),
        "accept_native" => Some("std.net.tcp.accept"),
        "accept_until_shutdown_native" => Some("std.net.tcp.accept_until_shutdown"),
        "close_listener_native" => Some("std.net.tcp.close_listener"),
        "is_listener_closed_native" => Some("std.net.tcp.listener_is_closed"),
        _ => None,
    }
}

/// Private HTTP implementation leaves, bindable only from the compiler's
/// bundled `std.http` source module.
pub fn compiler_binding_for_http_member(name: &str) -> Option<&'static str> {
    match name {
        "get_native" => Some("std.http.get"),
        "get_cached_native" => Some("std.http.get_cached"),
        "request_native" => Some("std.http.request"),
        "request_cached_native" => Some("std.http.request_cached"),
        "request_secret_native" => Some("std.http.request_secret"),
        "head_native" => Some("std.http.head"),
        "query_native" => Some("std.http.query"),
        "query_with_content_type_native" => Some("std.http.query_with_content_type"),
        "post_native" => Some("std.http.post"),
        "post_json_native" => Some("std.http.post_json"),
        "post_bytes_native" => Some("std.http.post_bytes"),
        "request_stream_native" => Some("std.http.request_stream"),
        "request_stream_result_native" => Some("std.http.request_stream_result"),
        "request_stream_named_result_native" => Some("std.http.request_stream_named_result"),
        "register_server_producer_native" => Some("std.http.server_response_stream_register"),
        "stream_buffered_native" => Some("std.http.response_to_stream"),
        "get_stream_native" => Some("std.http.get_stream"),
        "read_chunk_native" => Some("std.http.response_read_chunk"),
        "read_all_native" => Some("std.http.response_read_all"),
        "read_sse_native" => Some("std.http.response_read_sse_event"),
        "sse_heartbeat_count_native" => Some("std.http.response_sse_heartbeat_count"),
        "close_native" => Some("std.http.response_stream_close"),
        "parse_native" => Some("std.http.url_normalize"),
        "resolve_native" => Some("std.http.url_resolve"),
        // As in `std.net`, each name is its own runtime entry point.
        "cookie_operation_native" => Some("std.http.cookie_operation"),
        "attach_operation_native" | "identity_operation_native" | "client_operation_native" => {
            Some("std.http.client_operation")
        }
        "server_operation_native" => Some("std.http.server_operation"),
        "text_native" => Some("std.http.response_text"),
        "header_values_native" => Some("std.http.response_header_values"),
        "request_header_values_native" => Some("std.http.request_header_values"),
        "decode_body_text_native" => Some("std.http.response_text"),
        "route_match_native" => Some("std.http.route_match"),
        "decode_fields_intrinsic" => Some("std.http.form_parse"),
        "multipart_parse_intrinsic" => Some("std.http.multipart_parse"),
        "server_control_create_native" => Some("std.http.server.control_create"),
        "server_control_request_shutdown_native" => {
            Some("std.http.server.control_request_shutdown")
        }
        "server_apply_limits_native" => Some("std.http.server.apply_limits"),
        "server_control_serve_http3_native" => Some("std.http.server.serve_http3"),
        "serve_once_native" => Some("std.http.server.serve_once"),
        "serve_http3_native" => Some("std.http.server.serve_http3"),
        "serve_listener_native" => Some("std.http.server.serve_listener"),
        "serve_tls_listener_native" => Some("std.http.server.serve_tls_listener"),
        "serve_http3_websocket_once_native" => Some("std.http.server.websocket_serve_http3_once"),
        "serve_websocket_once_native" => Some("std.http.server.websocket_serve_once"),
        "serve_tls_websocket_once_native" => Some("std.http.server.websocket_serve_tls_once"),
        "serve_tls_once_native" => Some("std.http.server.serve_tls_once"),
        "serve_tls_requests_native" => Some("std.http.server.serve_tls_requests"),
        "websocket_connect_native" => Some("std.http.websocket.connect"),
        "websocket_connect_http3_native" => Some("std.http.websocket.connect_http3"),
        "websocket_connect_http3_with_trust_roots_native" => {
            Some("std.http.websocket.connect_http3_with_trust_roots")
        }
        "websocket_connect_with_trust_roots_native" => {
            Some("std.http.websocket.connect_with_trust_roots")
        }
        "websocket_send_native" => Some("std.http.websocket.send"),
        "websocket_receive_native" => Some("std.http.websocket.receive"),
        "websocket_close_native" => Some("std.http.websocket.close"),
        "websocket_close_with_native" => Some("std.http.websocket.close_with"),
        "decode_text_native" => Some("std.http.response_text"),
        "utf8_bytes_native" => Some("std.text.byte_array"),
        _ => None,
    }
}

/// Compiler-owned JSON conversion leaves, bindable only from `std.json`.
pub fn compiler_binding_for_json_member(name: &str) -> Option<&'static str> {
    match name {
        "stringify_dynamic_native" => Some("std.json.stringify_dynamic"),
        "stringify_pretty_dynamic_native" => Some("std.json.stringify_pretty_dynamic"),
        "canonicalize_dynamic_native" => Some("std.json.canonicalize_dynamic"),
        "stringify_dynamic_with_limits_native" => Some("std.json.stringify_dynamic_with_limits"),
        "parse_dynamic_native" => Some("std.json.parse_dynamic"),
        "null_dynamic_native" => Some("std.json.null_dynamic"),
        "parse5_dynamic_native" => Some("std.json.parse5_dynamic"),
        "parse_dynamic_with_limits_native" => Some("std.json.parse_dynamic_with_limits"),
        "pointer_dynamic_native" => Some("std.json.pointer_dynamic"),
        "pointer_error_kind_dynamic_native" => Some("std.json.pointer_error_kind_dynamic"),
        "jsonpath_dynamic_native" => Some("std.json.jsonpath_dynamic"),
        "schema_validate_dynamic_native" => Some("std.json.schema_validate_dynamic"),
        "schema_validate_with_resolver_dynamic_native" => {
            Some("std.json.schema_validate_with_resolver_dynamic")
        }
        "utf8_bytes_native" => Some("std.text.byte_array"),
        "__codec_read" => Some("std.json.tape.read"),
        "__codec_read_rows" => Some("std.json.tape.read_rows"),
        "__codec_read_with_limits" => Some("std.json.tape.read_with_limits"),
        "__codec_value" => Some("std.json.tape.value"),
        "__codec_index" => Some("std.json.tape.index"),
        "__codec_matches" => Some("std.json.tape.matches"),
        "__codec_explain" => Some("std.json.tape.explain"),
        "__codec_field" => Some("std.json.tape.field"),
        "__codec_child" => Some("std.json.tape.child"),
        "__codec_next" => Some("std.json.tape.next"),
        "__codec_length" => Some("std.json.tape.length"),
        "__codec_kind" => Some("std.json.tape.kind"),
        "__codec_text" => Some("std.json.tape.text"),
        "__codec_key" => Some("std.json.tape.key"),
        "__codec_fits_int8" => Some("std.json.tape.fits_int8"),
        "__codec_fits_int16" => Some("std.json.tape.fits_int16"),
        "__codec_fits_int32" => Some("std.json.tape.fits_int32"),
        "__codec_fits_int64" => Some("std.json.tape.fits_int64"),
        "__codec_fits_uint8" => Some("std.json.tape.fits_uint8"),
        "__codec_fits_uint16" => Some("std.json.tape.fits_uint16"),
        "__codec_fits_uint32" => Some("std.json.tape.fits_uint32"),
        "__codec_fits_uint64" => Some("std.json.tape.fits_uint64"),
        "__codec_int8" => Some("std.json.tape.int8"),
        "__codec_int16" => Some("std.json.tape.int16"),
        "__codec_int32" => Some("std.json.tape.int32"),
        "__codec_int64" => Some("std.json.tape.int64"),
        "__codec_uint8" => Some("std.json.tape.uint8"),
        "__codec_uint16" => Some("std.json.tape.uint16"),
        "__codec_uint32" => Some("std.json.tape.uint32"),
        "__codec_uint64" => Some("std.json.tape.uint64"),
        "__codec_write_new" => Some("std.json.tape.write_new"),
        "__codec_write_open" => Some("std.json.tape.write_open"),
        "__codec_write_close" => Some("std.json.tape.write_close"),
        "__codec_write_key" => Some("std.json.tape.write_key"),
        "__codec_write_null" => Some("std.json.tape.write_null"),
        "__codec_write_boolean" => Some("std.json.tape.write_boolean"),
        "__codec_write_signed" => Some("std.json.tape.write_signed"),
        "__codec_write_unsigned" => Some("std.json.tape.write_unsigned"),
        "__codec_write_float" => Some("std.json.tape.write_float"),
        "__codec_write_text" => Some("std.json.tape.write_text"),
        "__codec_write_value" => Some("std.json.tape.write_value"),
        "__codec_write_finish" => Some("std.json.tape.write_finish"),
        "stream_reader_create_native" => Some("std.json.stream_reader_create"),
        "stream_reader_push_native" => Some("std.json.stream_reader_push"),
        "stream_reader_push_bytes_native" => Some("std.json.stream_reader_push_bytes"),
        "stream_reader_finish_native" => Some("std.json.stream_reader_finish"),
        "stream_reader_cancel_native" => Some("std.json.stream_reader_cancel"),
        "stream_writer_create_native" => Some("std.json.stream_writer_create"),
        "stream_writer_next_status_native" => Some("std.json.stream_writer_next_status"),
        "stream_writer_take_native" => Some("std.json.stream_writer_take"),
        "stream_writer_cancel_native" => Some("std.json.stream_writer_cancel"),
        _ => None,
    }
}

/// Private filesystem implementation leaves, bindable only from declarations
/// whose source identity is the compiler-bundled `std.fs` package. Callers
/// must establish that identity before consulting this closed name map; a
/// project package that declares a class named `File` cannot acquire a host
/// filesystem operation by matching one of these method names.
pub fn compiler_binding_for_filesystem_member(
    package: &str,
    module: &str,
    name: &str,
) -> Option<&'static str> {
    if package != "std.fs" || module != "fs" {
        return None;
    }
    match name {
        "read_bytes_native" => Some("std.fs.File.read_bytes"),
        "read_text_native" => Some("std.fs.File.read_text"),
        "write_bytes_native" => Some("std.fs.File.write_bytes"),
        "write_text_native" => Some("std.fs.File.write_text"),
        "open_native" => Some("std.fs.File.open"),
        "close_native" => Some("std.fs.File.close"),
        "is_closed_native" => Some("std.fs.File.is_closed"),
        "read_bytes_handle_native" => Some("std.fs.File.read_bytes_handle"),
        "read_exact_native" => Some("std.fs.File.read_exact"),
        "read_line_native" => Some("std.fs.File.read_line"),
        "append_bytes_native" => Some("std.fs.File.append_bytes"),
        "append_text_native" => Some("std.fs.File.append_text"),
        "append_handle_native" => Some("std.fs.File.append_handle"),
        "write_handle_native" => Some("std.fs.File.write_handle"),
        "metadata_native" => Some("std.fs.File.metadata"),
        "metadata_for_native" => Some("std.fs.File.metadata_for"),
        "exists_native" => Some("std.fs.File.exists"),
        "write_bytes_atomic_native" => Some("std.fs.File.write_bytes_atomic"),
        "write_text_atomic_native" => Some("std.fs.File.write_text_atomic"),
        "read_bytes_async_native" => Some("std.fs.File.read_bytes_async"),
        "read_text_async_native" => Some("std.fs.File.read_text_async"),
        "write_bytes_async_native" => Some("std.fs.File.write_bytes_async"),
        "write_text_async_native" => Some("std.fs.File.write_text_async"),
        "open_async_native" => Some("std.fs.File.open_async"),
        "read_bytes_handle_async_native" => Some("std.fs.File.read_async"),
        "write_handle_async_native" => Some("std.fs.File.write_async"),
        "read_exact_async_native" => Some("std.fs.File.read_exact_async"),
        "append_bytes_async_native" => Some("std.fs.File.append_bytes_async"),
        "append_text_async_native" => Some("std.fs.File.append_text_async"),
        "append_handle_async_native" => Some("std.fs.File.append_async"),
        "set_readonly_native" => Some("std.fs.File.set_readonly"),
        "lock_native" => Some("std.fs.File.lock"),
        "unlock_native" => Some("std.fs.File.unlock"),
        "lock_async_native" => Some("std.fs.File.lock_async"),
        "create_native" => Some("std.fs.Directory.create"),
        "create_all_native" => Some("std.fs.Directory.create_all"),
        "entries_open_native" => Some("std.fs.Directory.entries"),
        "entries_open_async_native" => Some("std.fs.Directory.entries_async"),
        "entries_next_native" => Some("std.fs.DirectoryEntries.next_entry"),
        "entries_next_async_native" => Some("std.fs.DirectoryEntries.next_entry_async"),
        "entries_close_native" => Some("std.fs.DirectoryEntries.close"),
        "walk_open_native" => Some("std.fs.Directory.walk"),
        "walk_open_async_native" => Some("std.fs.Directory.walk_async"),
        "walk_next_native" => Some("std.fs.DirectoryWalker.next_entry"),
        "walk_next_async_native" => Some("std.fs.DirectoryWalker.next_entry_async"),
        "walk_close_native" => Some("std.fs.DirectoryWalker.close"),
        "is_empty_native" => Some("std.fs.Directory.is_empty"),
        "size_native" => Some("std.fs.Directory.size"),
        "copy_native" => Some("std.fs.Directory.copy"),
        "move_native" => Some("std.fs.Directory.move"),
        "remove_native" => Some("std.fs.Directory.remove"),
        "remove_all_native" => Some("std.fs.Directory.remove_all"),
        "watch_native" => Some("std.fs.Directory.watch"),
        "next_native" => Some("std.fs.FileWatcher.next"),
        "next_async_native" => Some("std.fs.FileWatcher.next_async"),
        "watcher_close_native" => Some("std.fs.FileWatcher.close"),
        "is_link_native" => Some("std.fs.Link.is_link"),
        "read_target_native" => Some("std.fs.Link.read_target"),
        "create_link_native" => Some("std.fs.Link.create"),
        "create_file_native" => Some("std.fs.Temporary.file"),
        "create_directory_native" => Some("std.fs.Temporary.directory"),
        "path_native" => Some("std.fs.TemporaryPath.path"),
        "cleanup_native" => Some("std.fs.TemporaryPath.close"),
        "release_native" => Some("std.fs.TemporaryPath.release"),
        "copy_file_native" => Some("std.fs.File.copy"),
        "move_file_native" => Some("std.fs.File.move"),
        "remove_file_native" => Some("std.fs.File.remove"),
        "copy_file_async_native" => Some("std.fs.File.copy_async"),
        "move_file_async_native" => Some("std.fs.File.move_async"),
        "remove_file_async_native" => Some("std.fs.File.remove_async"),
        "exists_async_native" => Some("std.fs.File.exists_async"),
        "metadata_for_async_native" => Some("std.fs.File.metadata_for_async"),
        "set_readonly_async_native" => Some("std.fs.File.set_readonly_async"),
        "write_bytes_atomic_async_native" => Some("std.fs.File.write_bytes_atomic_async"),
        "write_text_atomic_async_native" => Some("std.fs.File.write_text_atomic_async"),
        "metadata_async_native" => Some("std.fs.File.metadata_async"),
        "read_line_async_native" => Some("std.fs.File.read_line_async"),
        "create_async_native" => Some("std.fs.Directory.create_async"),
        "create_all_async_native" => Some("std.fs.Directory.create_all_async"),
        "is_empty_async_native" => Some("std.fs.Directory.is_empty_async"),
        "size_async_native" => Some("std.fs.Directory.size_async"),
        "copy_async_native" => Some("std.fs.Directory.copy_async"),
        "move_async_native" => Some("std.fs.Directory.move_async"),
        "remove_async_native" => Some("std.fs.Directory.remove_async"),
        "remove_all_async_native" => Some("std.fs.Directory.remove_all_async"),
        "watch_async_native" => Some("std.fs.Directory.watch_async"),
        "is_link_async_native" => Some("std.fs.Link.is_link_async"),
        "read_target_async_native" => Some("std.fs.Link.read_target_async"),
        "create_link_async_native" => Some("std.fs.Link.create_async"),
        "create_file_async_native" => Some("std.fs.Temporary.file_async"),
        "create_directory_async_native" => Some("std.fs.Temporary.directory_async"),
        "cleanup_async_native" => Some("std.fs.TemporaryPath.close_async"),
        _ => None,
    }
}

/// Private terminal implementation leaves of the bundled `std.terminal`.
pub fn compiler_binding_for_terminal_member(package: &str, name: &str) -> Option<&'static str> {
    if package != "std.terminal" {
        return None;
    }
    match name {
        "is_terminal_native" => Some("std.terminal.is_terminal"),
        "color_level_native" => Some("std.terminal.color_level"),
        "size_native" => Some("std.terminal.size"),
        "render_native" => Some("std.terminal.render"),
        "control_native" => Some("std.terminal.control"),
        "enter_native" => Some("std.terminal.raw_enter"),
        "leave_native" => Some("std.terminal.raw_leave"),
        "read_key_native" => Some("std.terminal.read_key"),
        "read_key_async_native" => Some("std.terminal.read_key_async"),
        "new_native" => Some("std.terminal.progress_new"),
        "update_native" => Some("std.terminal.progress_update"),
        "println_native" => Some("std.terminal.progress_println"),
        _ => None,
    }
}

/// Private path operations available only to declarations in the bundled
/// `std.path` package. Lexical operations have no permission effect; the
/// checker adds one only to the host-query leaves.
pub fn compiler_binding_for_path_member(
    package: &str,
    module: &str,
    name: &str,
) -> Option<&'static str> {
    if package != "std.path" || module != "path" {
        return None;
    }
    match name {
        "join_native" => Some("std.path.Path.join"),
        "components_native" => Some("std.path.Path.components"),
        "parent_native" => Some("std.path.Path.parent"),
        "name_native" => Some("std.path.Path.name"),
        "normalize_native" => Some("std.path.Path.normalize"),
        "absolute_native" => Some("std.path.Path.absolute"),
        "canonicalize_native" => Some("std.path.Path.canonicalize"),
        "display_native" => Some("std.path.Path.display"),
        "to_text_native" => Some("std.path.Path.to_text"),
        "native_bytes_native" => Some("std.path.Path.native_bytes"),
        "from_native_bytes_native" => Some("std.path.Path.from_native_bytes"),
        "stem_native" => Some("std.path.Path.stem"),
        "extension_native" => Some("std.path.Path.extension"),
        "with_name_native" => Some("std.path.Path.with_name"),
        "with_stem_native" => Some("std.path.Path.with_stem"),
        "with_extension_native" => Some("std.path.Path.with_extension"),
        "same_file_native" => Some("std.path.Path.same_file"),
        "absolute_async_native" => Some("std.path.Path.absolute_async"),
        "canonicalize_async_native" => Some("std.path.Path.canonicalize_async"),
        "same_file_async_native" => Some("std.path.Path.same_file_async"),
        _ => None,
    }
}

/// The runtime function behind a private leaf of the bundled `std.process`.
pub fn process_leaf(name: &str) -> Option<&'static str> {
    Some(match name {
        "command_native" => "zirk_rt_process_command",
        "argument_native" => "zirk_rt_process_argument",
        "variable_native" => "zirk_rt_process_variable",
        "directory_native" => "zirk_rt_process_directory",
        "options_native" => "zirk_rt_process_options",
        "start_native" => "zirk_rt_process_start",
        "poll_native" => "zirk_rt_process_poll",
        "exit_code_native" => "zirk_rt_process_exit_code",
        "signal_native" => "zirk_rt_process_signal",
        "output_length_native" => "zirk_rt_process_output_length",
        "output_byte_native" => "zirk_rt_process_output_byte",
        "output_is_text_native" => "zirk_rt_process_output_is_text",
        "output_text_native" => "zirk_rt_process_output_text",
        "send_native" => "zirk_rt_process_send",
        "release_native" => "zirk_rt_process_release",
        _ => return None,
    })
}

/// The runtime function behind a private leaf of the bundled `std.system`.
pub fn system_leaf(name: &str) -> Option<&'static str> {
    Some(match name {
        "host_os_native" => "std.system/host_os",
        "host_arch_native" => "std.system/host_arch",
        "host_abi_native" => "std.system/host_abi",
        "target_os_native" => "zirk_rt_system_target_os",
        "target_arch_native" => "zirk_rt_system_target_arch",
        "target_abi_native" => "zirk_rt_system_target_abi",
        "process_id_native" => "zirk_rt_system_process_id",
        "available_parallelism_native" => "zirk_rt_system_available_parallelism",
        "executable_native" => "zirk_rt_system_executable",
        "argument_count_native" => "zirk_rt_system_argument_count",
        "argument_native" => "zirk_rt_system_argument",
        "current_directory_status_native" => "zirk_rt_system_current_directory_status",
        "current_directory_native" => "zirk_rt_system_current_directory",
        "exit_native" => "zirk_rt_system_exit",
        "shutdown_signal_native" => "zirk_rt_system_shutdown_signal",
        _ => return None,
    })
}

/// Private reusable-client implementation leaves. These names are bindable
/// only from the compiler-bundled `std.http` source module.
pub fn compiler_binding_for_http_client_member(name: &str) -> Option<&'static str> {
    match name {
        "create_native" => Some("std.http.client_create"),
        "create_with_options_native" => Some("std.http.client_create_with_options"),
        "create_with_trust_roots_native" => Some("std.http.client_create_with_trust_roots"),
        "create_with_proxy_native" => Some("std.http.client_create_with_proxy"),
        "create_with_proxy_and_trust_roots_native" => {
            Some("std.http.client_create_with_proxy_and_trust_roots")
        }
        "request_native" => Some("std.http.client_request"),
        "request_stream_native" => Some("std.http.client_request_stream"),
        "enable_cookies_native" => Some("std.http.client_enable_cookies"),
        "clear_cookies_native" => Some("std.http.client_clear_cookies"),
        "close_native" => Some("std.http.client_close"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entries_are_keyed_by_full_provenance_and_signature() {
        let entries = registry();
        assert!(entries.iter().any(|entry| {
            entry.key.package == "std.io"
                && entry.key.module == "stdout"
                && entry.key.name == "println"
        }));
        assert_eq!(standard_module("std.io::stdin").unwrap().module, "stdin");
        assert_eq!(standard_module("std.http").unwrap().module, "http");
        assert_eq!(standard_module("std.path::path").unwrap().module, "path");
        assert_eq!(standard_module("std.fs").unwrap().package, "std.fs");
        assert!(standard_module("std.unknown").is_none());
    }

    #[test]
    fn external_same_name_never_acquires_a_standard_binding() {
        assert!(
            compiler_binding(
                "std.io",
                "stdout",
                "println",
                "fn println(...args: Stringifiable): Void"
            )
            .is_some()
        );
        assert!(
            compiler_binding(
                "acme.io",
                "stdout",
                "println",
                "fn println(...args: String): Void"
            )
            .is_none()
        );
        assert!(
            compiler_binding(
                "std.io",
                "stdout",
                "println",
                "fn println(text: String): Void"
            )
            .is_none()
        );
        assert_eq!(
            compiler_binding_for_filesystem_member("std.fs", "fs", "read_bytes_native"),
            Some("std.fs.File.read_bytes")
        );
        assert_eq!(
            compiler_binding_for_filesystem_member("acme.fs", "fs", "read_bytes_native"),
            None
        );
        assert!(
            compiler_binding_for_filesystem_member("std.fs", "fs", "delete_everything").is_none()
        );
        assert_eq!(
            compiler_binding_for_path_member("acme.path", "path", "canonicalize_native"),
            None
        );
        assert_eq!(
            compiler_binding_for_path_member("std.path", "path", "canonicalize_native"),
            Some("std.path.Path.canonicalize")
        );
    }

    #[test]
    fn advanced_filesystem_leaves_bind_only_from_the_official_fs_module() {
        let leaves = [
            ("create_native", "std.fs.Directory.create"),
            ("entries_open_native", "std.fs.Directory.entries"),
            ("walk_open_native", "std.fs.Directory.walk"),
            ("entries_next_native", "std.fs.DirectoryEntries.next_entry"),
            ("walk_next_native", "std.fs.DirectoryWalker.next_entry"),
            ("watch_native", "std.fs.Directory.watch"),
            ("is_link_native", "std.fs.Link.is_link"),
            ("read_target_native", "std.fs.Link.read_target"),
            ("create_link_native", "std.fs.Link.create"),
            ("set_readonly_native", "std.fs.File.set_readonly"),
            ("lock_native", "std.fs.File.lock"),
            ("unlock_native", "std.fs.File.unlock"),
            ("create_file_native", "std.fs.Temporary.file"),
            ("cleanup_native", "std.fs.TemporaryPath.close"),
            ("watcher_close_native", "std.fs.FileWatcher.close"),
        ];
        for (name, binding) in leaves {
            assert_eq!(
                compiler_binding_for_filesystem_member("std.fs", "fs", name),
                Some(binding),
                "incorrect binding for {name}"
            );
            assert_eq!(
                compiler_binding_for_filesystem_member("acme.fs", "fs", name),
                None,
                "external module acquired the binding for {name}"
            );
        }
    }
}
