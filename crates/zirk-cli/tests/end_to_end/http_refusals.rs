//! What a server tells the program about what it cannot use: a body over the
//! limit, and a certificate or a key that do not serve.

use super::framework_modules::serve;
use base64::Engine as _;

const REFUSING: &str = r#"
import { HTTPMethod, HTTPNext, HTTPRejection, HTTPRejectionSource, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer, HTTPServerLimits } from std.http;
import { stdout } from std.io;

fn limits(): HTTPServerLimits {
    return match HTTPServerLimits.create(max_body_bytes: 8) {
        Ok(value) => value;
        Error(_) => HTTPServerLimits.defaults();
    };
}
fn main(): Void {
    inmut router = HTTPRouter();
    HOOK
    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => {
        inmut answer = next.proceed(request);
        stdout.println(
            request.path() + " " + request.body_refused().to_string() + " " +
            request.body().length.to_string() + " " + answer.status_code().to_string(),
        );
        return answer;
    });
    // Passes on a request that it makes from the one it receives.
    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse =>
        match HTTPRequest.create(HTTPMethod.Post, request.target(), body: request.body()) {
            Ok(copy) => next.proceed(copy);
            Error(_) => HTTPResponse.from_text(500, "no copy");
        });
    _ = router.route(
        HTTPMethod.Post,
        "/notes/:id",
        (request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse =>
            HTTPResponse.from_text(200, "read " + request.body().length.to_string()),
    );
    match HTTPServer.bind("tcp://ADDRESS") {
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {
            _ = router.serve_and_close(listener, REQUESTS, limits());
        }
    }
}
main();
"#;

const HOOK: &str = r#"router.on_rejection((request: HTTPRequest, rejection: HTTPRejection): HTTPResponse => {
        inmut path = request.route()?.path() ?? "-";
        inmut body = rejection.source == HTTPRejectionSource.Body;
        return HTTPResponse.from_text(
            rejection.status,
            path + "|" + body.to_string() + "|" + rejection.name + "|" + rejection.message,
        );
    });"#;

const REQUESTS: [(&str, &str, &str); 5] = [
    ("/notes/1", "", "12345678"),
    ("/notes/2", "", "123456789"),
    ("/other", "", "123456789"),
    ("/notes/3", "", "1"),
    ("/notes/4", "content-encoding: zstd\r\n", "1"),
];

#[test]
fn a_body_over_the_limit_is_answered_by_the_router() {
    let application = REFUSING.replace("HOOK", HOOK);
    let (printed, answers) = serve("body_refused", &application, &REQUESTS);
    let answers: Vec<_> = (answers.iter())
        .map(|(status, body)| (*status, body.as_str()))
        .collect();
    assert_eq!(
        answers,
        [
            (200, "read 8"),
            (413, "/notes/:id|true||Request body too large"),
            (404, "not found"),
            (200, "read 1"),
            (415, "/notes/:id|true||Unsupported content encoding"),
        ]
    );
    assert_eq!(
        printed,
        "/notes/1 false 8 200\n/notes/2 true 0 413\n/other true 0 404\n/notes/3 false 1 200\n\
         /notes/4 true 0 415\n"
    );
}

#[test]
fn without_the_hook_no_code_of_the_program_sees_a_refused_body() {
    let application = REFUSING.replace("HOOK", "");
    let (printed, answers) = serve("body_refused_plainly", &application, &REQUESTS);
    assert_eq!(answers[1], (413, "request body too large".to_owned()));
    assert_eq!(answers[2], (413, "request body too large".to_owned()));
    assert_eq!(answers[4], (415, "unsupported content encoding".to_owned()));
    assert_eq!(printed, "/notes/1 false 8 200\n/notes/3 false 1 200\n");
}

/// A PEM file with these values, as a Zirk text.
fn pem(before: &str, blocks: &[(&str, &[u8])]) -> String {
    let mut text = before.to_owned();
    for (name, der) in blocks {
        text.push_str(&format!("-----BEGIN {name}-----\\n"));
        let encoded = base64::engine::general_purpose::STANDARD.encode(der);
        for line in encoded.as_bytes().chunks(64) {
            text.push_str(std::str::from_utf8(line).unwrap());
            text.push_str("\\n");
        }
        text.push_str(&format!("-----END {name}-----\\n"));
    }
    format!("[...\"{text}\".bytes()]")
}

#[test]
fn a_server_identity_can_be_pem_and_says_what_is_wrong() {
    let certificate = include_bytes!("../../../zirk-runtime/testdata/tls-loopback-cert.der");
    let root = include_bytes!("../../../zirk-runtime/testdata/tls-loopback-root.der");
    let key = include_bytes!("../../../zirk-runtime/testdata/tls-loopback-key.der");
    let other_key = include_bytes!("../../../zirk-runtime/testdata/mtls-client-key.der");
    let application = r#"
import { HTTPServer } from std.http;
import { TLSCertificate, TLSListener } from std.net::tls;
import { stdout } from std.io;

fn attempt(name: String, chain: Array<Byte>, key: Array<Byte>): Void {
    match HTTPServer.bind_tls("tcp://ADDRESS", [chain], key) {
        Ok(listener) => { stdout.println(name + " bound"); _ = listener.close(); }
        Error(error) => stdout.println(name + " " + error.to_string());
    }
}
fn main(): Void {
    inmut chain: Array<Byte> = CHAIN;
    inmut key: Array<Byte> = RIGHT_KEY;
    attempt("pem", chain, key);
    attempt("another key", chain, OTHER_KEY);
    attempt("swapped", key, chain);
    attempt("password", chain, PROTECTED);
    match TLSListener.bind("tcp://ADDRESS", [chain], OTHER_KEY, false) {
        Ok(_) => stdout.println("tls bound");
        Error(error) => stdout.println("tls " + error.to_string());
    }
    match HTTPServer.bind("tcp://ADDRESS") {
        Error(error) => stdout.println("bind " + error.to_string());
        Ok(listener) => {
            match HTTPServer.bind("tcp://ADDRESS") {
                Ok(_) => stdout.println("bound twice");
                Error(error) => stdout.println("taken " + error.to_string());
            }
            attempt("taken", chain, key);
            _ = listener.close();
        }
    }
    match TLSCertificate.read(chain) {
        Error(error) => stdout.println("dates " + error.to_string());
        Ok(read) => stdout.println(read.valid_from().unix_seconds.to_string() + " " + read.valid_until().unix_seconds.to_string());
    }
    match TLSCertificate.read(key) {
        Ok(_) => stdout.println("a key has dates");
        Error(error) => stdout.println("dates " + error.to_string());
    }
}
main();
"#
    .replace(
        "CHAIN",
        &pem(
            "Certificate: ñ\\n",
            &[("CERTIFICATE", certificate), ("CERTIFICATE", root)],
        ),
    )
    .replace("RIGHT_KEY", &pem("", &[("PRIVATE KEY", key)]))
    .replace("OTHER_KEY", &pem("", &[("PRIVATE KEY", other_key)]))
    .replace("PROTECTED", &pem("", &[("ENCRYPTED PRIVATE KEY", key)]));
    let (printed, _) = serve("pem_identity", &application, &[]);
    assert_eq!(
        printed,
        "pem bound\nanother key KeyMismatch\nswapped InvalidServerIdentity\n\
         password InvalidServerIdentity\ntls KeyMismatch\n\
         taken AddressInUse\ntaken AddressInUse\n1792063580 2656063580\n\
         dates InvalidServerIdentity\n"
    );
}

/// The engine creates the request that arrives through a port, and not its
/// constructor: what a route asks of it cannot count on one.
#[test]
fn a_step_before_the_routes_runs_for_what_arrives_through_a_port() {
    let application = r#"
import { HTTPMethod, HTTPModuleStep, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouteStage, HTTPRouter, HTTPServer } from std.http;
import { stdout } from std.io;

class Guard { construct() {} }
fn main(): Void {
    inmut router = HTTPRouter();
    _ = router.add_route_step(
        HTTPModuleStep.create(Guard, (request: HTTPRequest, next: HTTPNext): HTTPResponse => {
            stdout.println("before " + request.path());
            return next.proceed(request);
        }),
        HTTPRouteStage.Before,
    );
    _ = router.route(
        HTTPMethod.Post,
        "/notes/:id",
        (request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse =>
            HTTPResponse.from_text(200, "read " + request.body().length.to_string()),
    );
    match HTTPServer.bind("tcp://ADDRESS") {
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => { _ = router.serve_and_close(listener, REQUESTS); }
    }
}
main();
"#;
    let requests = [("/notes/1", "", "123"), ("/other", "", "")];
    let (printed, answers) = serve("step_before_routes", application, &requests);
    assert_eq!(answers[0], (200, "read 3".to_owned()));
    assert_eq!(answers[1].0, 404);
    assert_eq!(printed, "before /notes/1\n");
}
