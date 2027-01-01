//! Routes that receive a form by parts, while it arrives.

use super::framework_modules::serve;

const RECEIVING: &str = r#"
import { HTTPError, HTTPHeaders, HTTPMethod, HTTPNext, HTTPRejection, HTTPRequest, HTTPResponse, HTTPRouteError, HTTPRouteParameters, HTTPRouter, HTTPServer, HTTPServerLimits, HTTPStreamChunk, HTTPUpload, HTTPUploadPart } from std.http;
import { stdout } from std.io;

fn limits(): HTTPServerLimits {
    return match HTTPServerLimits.create(max_body_bytes: 1000) {
        Ok(value) => value;
        Error(_) => HTTPServerLimits.defaults();
    };
}
fn size_of(part: HTTPUploadPart): Result<UInt64, HTTPError> {
    mut size: UInt64 = 0;
    while true {
        match part.read(4096) {
            HTTPStreamChunk.Bytes(bytes) => { size += bytes.length; }
            HTTPStreamChunk.End => { return Ok(size); }
            HTTPStreamChunk.Error(error) => { return Error(error); }
        }
    }
    return Ok(size);
}
fn receive(request: HTTPRequest, parameters: HTTPRouteParameters, upload: HTTPUpload): Result<HTTPResponse, HTTPError> {
    mut shown = request.body().length.to_string();
    mut before: HTTPUploadPart? = null;
    while true {
        inmut part = match upload.next_part() {
            Ok(value) => value;
            Error(error) => { return Error(error); }
        };
        if part == null { break; }
        if before != null {
            match before.read() {
                HTTPStreamChunk.Error(HTTPError.BodyConsumed) => {}
                _ => { shown += " a part was read after the next one"; }
            }
        }
        before = part;
        shown += " " + part.name() + "," + (part.filename() ?? "-") + "," + (part.content_type() ?? "-");
        // The bytes of this one are never read.
        if part.name() == "skipped" { continue; }
        match size_of(part) {
            Ok(size) => { shown += "," + size.to_string(); }
            Error(error) => { return Error(error); }
        }
    }
    return Ok(HTTPResponse.from_text(201, shown));
}
fn main(): Void {
    inmut router = HTTPRouter();
    router.on_rejection((request: HTTPRequest, rejection: HTTPRejection): HTTPResponse =>
        HTTPResponse.from_text(rejection.status, (request.route()?.path() ?? "-") + "|" + rejection.message));
    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => {
        if request.path() == "/files/denied" { return HTTPResponse.from_text(401, "no"); }
        return next.proceed(request);
    });
    match router.route_upload(HTTPMethod.Post, "/none", 0, receive) {
        Error(HTTPRouteError.InvalidUploadLimit) => stdout.println("no limit");
        _ => stdout.println("accepted");
    }
    _ = router.route_upload(HTTPMethod.Post, "/files/:id", 5000000, receive);
    _ = router.route_upload(HTTPMethod.Post, "/small", 200, receive);
    _ = router.route(HTTPMethod.Post, "/files/whole", (request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse =>
        HTTPResponse.from_text(200, "whole " + request.body().length.to_string()));

    mut headers = HTTPHeaders.create();
    _ = headers.add("content-type", "multipart/form-data; boundary=XX");
    inmut body = [..."--XX\r\ncontent-disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--XX--\r\n".bytes()];
    match HTTPRequest.create(HTTPMethod.Post, "/files/1", headers, body) {
        Error(error) => stdout.println(error.to_string());
        Ok(request) => {
            inmut answer = router.dispatch(request);
            stdout.println(match answer.text() { Ok(text) => text; Error(error) => error.to_string(); });
        }
    }
    match HTTPServer.bind("tcp://ADDRESS") {
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => { _ = router.serve_and_close(listener, REQUESTS, limits()); }
    }
}
main();
"#;

const FORM: &str = "Content-Type: multipart/form-data; boundary=XX\r\n";

fn form(size: usize) -> String {
    format!(
        "--XX\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhola\r\n\
         --XX\r\nContent-Disposition: form-data; name=\"skipped\"\r\n\r\nnobody reads this\r\n\
         --XX\r\nContent-Disposition: form-data; name=\"video\"; filename=\"a b.mp4\"\r\n\
         Content-Type: video/mp4\r\n\r\n{}\r\n--XX--\r\n",
        "x".repeat(size)
    )
}

#[test]
fn a_route_receives_a_form_by_parts() {
    let (large, small) = (form(4_000_000), form(10));
    let coded = format!("{FORM}Content-Encoding: gzip\r\n");
    let requests = [
        ("/files/1", FORM, large.as_str()),
        ("/files/denied", FORM, &large),
        ("/small", FORM, &small),
        ("/files/2", FORM, "--XX\r\nno form"),
        ("/files/3", "", "{}"),
        ("/files/4", &coded, &small),
        ("/files/whole", "", "12345"),
        ("/files/whole", FORM, &large),
        ("/files/5", FORM, &small),
    ];
    let (printed, answers) = serve("uploads", RECEIVING, &requests);
    let shown = |size: usize| format!("0 title,-,-,4 skipped,-,- video,a b.mp4,video/mp4,{size}");
    let expected = [
        (201, shown(4_000_000)),
        (401, "no".into()),
        (413, "/small|Request body too large".into()),
        (400, "/files/:id|Invalid form".into()),
        (400, "/files/:id|Invalid form".into()),
        (415, "/files/:id|Unsupported content encoding".into()),
        (200, "whole 5".into()),
        (413, "/files/whole|Request body too large".into()),
        (201, shown(10)),
    ];
    assert_eq!(answers, expected);
    // A request that no client sent has its body whole.
    assert_eq!(printed, "no limit\n65 a,-,-,5\n");
}
