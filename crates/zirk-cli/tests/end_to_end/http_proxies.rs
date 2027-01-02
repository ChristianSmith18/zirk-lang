//! The address of a client that arrives through the load balancer of a cloud.

use super::run_stack_program;

const PROGRAM: &str = r#"
import { HTTPHeaders, HTTPMethod, HTTPRequest } from std.http;
import { stdout } from std.io;

fn shown(forwarded: List<String>, proxies: UInt64): String {
    mut headers = HTTPHeaders.create();
    for value in forwarded { _ = headers.add("x-forwarded-for", value); }
    match HTTPRequest.create(HTTPMethod.Get, "/", headers, client_address: "10.0.0.1") {
        Error(error) => { return error.to_string(); }
        Ok(request) => {
            request.trust_proxies(proxies);
            return request.client_address() ?? "-";
        }
    }
}
fn main(): Void {
    stdout.println(shown([], 1));
    stdout.println(shown(["203.0.113.7"], 1));
    stdout.println(shown(["1.1.1.1, 203.0.113.7"], 1));
    stdout.println(shown(["1.1.1.1", "203.0.113.7, 10.0.0.9"], 2));
    stdout.println(shown(["203.0.113.7"], 2));
    stdout.println(shown(["203.0.113.7"], 0));
    stdout.println(shown(["203.0.113.7:4711"], 1));
    stdout.println(shown(["2001:db8::7"], 1));
    stdout.println(shown(["[2001:db8::7]:4711"], 1));
    stdout.println(shown(["203.0.113.7, unknown"], 1));
    stdout.println(shown(["<b>1.1.1.1</b>"], 1));
}
main();
"#;

#[test]
fn the_address_of_a_client_is_counted_from_the_last_proxy() {
    let output = run_stack_program("trusted_proxies", PROGRAM);
    let (own, client, other) = ("10.0.0.1", "203.0.113.7", "2001:db8::7");
    let expected = [
        own, client, client, client, own, own, client, other, other, own, own,
    ];
    assert_eq!(
        output.stdout.lines().collect::<Vec<_>>(),
        expected,
        "{}",
        output.stderr
    );
}
