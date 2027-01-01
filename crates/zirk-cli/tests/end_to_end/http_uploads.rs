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
        match upload.next_part() {
            Error(error) => { return Error(error); }
            Ok(part) => {
                if part == null { return Ok(HTTPResponse.from_text(201, shown)); }
                if before != null {
                    match before.read() {
                        HTTPStreamChunk.Error(error) => { if error != HTTPError.BodyConsumed { shown += " " + error.to_string(); } }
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
        Error(error) => stdout.println(error == HTTPRouteError.InvalidUploadLimit ? "no limit" : "another error");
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

/// Routes declared with decorators, with files on disk and a live one.
const DECLARED: &str = r#"
import { App, Controlled, Controller, From, Get, Guard, Guards, Injectable, Largest, Module, Refused } from "./framework";
import { File } from std.fs;
import { HTTPFormData, HTTPMultipartPart, HTTPRequest, HTTPStreamChunk } from std.http;
import { stdout } from std.io;
import { Path } from std.path;

@Injectable() share class Nobody implements Guard {
    construct() {}
    allows(request: HTTPRequest): Boolean throws Refused { return false; }
}
@Injectable() share class Last { mut path: String; construct() { this.path = ""; } }
fn length_of(part: HTTPMultipartPart): String {
    inmut stream = part.stream();
    mut size: UInt64 = 0;
    while true {
        match stream.read() {
            HTTPStreamChunk.Bytes(bytes) => { size += bytes.length; }
            HTTPStreamChunk.End => { return size.to_string(); }
            HTTPStreamChunk.Error(error) => { return error.to_string(); }
        }
    }
    return "";
}
fn in_memory(part: HTTPMultipartPart?): String {
    if part == null { return "-"; }
    return part.bytes().length.to_string() + (part.temporary_path() ?? "-");
}

@Controller("/a") share class Files implements Controlled {
    construct(private last: Last) {}
    @Largest("5000000") @Get("/disk") disk(
        @From("form_body", "", "required") data: HTTPFormData,
        @From("form_file_on_disk", "video", "required") video: HTTPMultipartPart,
        @From("form_file", "cover", "required") cover: HTTPMultipartPart?,
    ): String {
        inmut path = video.temporary_path() ?? "";
        this.last.path = path;
        inmut read = match File.read_bytes(Path.of(path), 9000000) { Ok(bytes) => bytes.length.to_string(); Error(error) => error.to_string(); };
        return (data.get("title") ?? "-") + " " + (video.size() ?? 0).to_string() + " " + read + " " + video.bytes().length.to_string()
            + " " + length_of(video) + " " + in_memory(cover);
    }
    @Get("/left") left(): String { return this.last.path; }
    @Largest("5000000") @Get("/live") live(
        @From("form_body", "", "required") data: HTTPFormData,
        @From("form_file_live", "video", "required") video: HTTPMultipartPart,
    ): String { return (data.get("title") ?? "-") + " " + (video.size() == null).to_string() + " " + length_of(video); }
    @Guards(Nobody) @Largest("5000000") @Get("/closed") closed(@From("form_file_on_disk", "video", "required") video: HTTPMultipartPart): String { return "open"; }
    @Get("/usual") usual(@From("form_file_on_disk", "video", "required") videos: List<HTTPMultipartPart>): String { return videos.length.to_string(); }
    @Largest("20") @Get("/short") short(@From("body", "", "required") text: String): String { return text; }
}
@Module([Files], [], [Last, Nobody], []) share class AppModule implements Controlled { construct() {} }
fn main(): Void {
    try { App.create(AppModule).listen("ADDRESS", REQUESTS); } catch Throwable(error) { stdout.println(error.message()); }
}
main();
"#;

#[test]
fn a_declared_route_keeps_files_on_disk_or_reads_one_while_it_arrives() {
    let file = |name: &str, size: usize| {
        format!(
            "--XX\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"f\"\r\n\r\n{}\r\n",
            "x".repeat(size)
        )
    };
    let title = "--XX\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhola\r\n";
    let (large, end) = (file("video", 4_000_000), "--XX--\r\n");
    let disk = format!("{title}{large}{}{end}", file("cover", 7));
    let live = format!("{title}{large}{end}");
    let late = format!("{large}{title}{end}");
    let over = format!("{}{end}", file("video", 5_000_001));
    let two = format!("{}{}{end}", file("video", 5), file("video", 6));
    let requests = [
        ("/a/disk", FORM, disk.as_str()),
        ("/a/left", "", ""),
        ("/a/disk", FORM, end),
        ("/a/disk", FORM, &over),
        ("/a/disk", FORM, "--XX\r\nno form"),
        ("/a/live", FORM, &live),
        ("/a/live", FORM, &late),
        ("/a/closed", FORM, &large),
        ("/a/usual", FORM, &two),
        ("/a/usual", FORM, &large),
        (
            "/a/short",
            "Content-Type: text/plain\r\n",
            "twenty is the most..",
        ),
        (
            "/a/short",
            "Content-Type: text/plain\r\n",
            "twenty is the most...",
        ),
    ];
    let (printed, answers) = serve("declared_uploads", DECLARED, &requests);
    let shown: Vec<_> = (answers.iter())
        .map(|(status, body)| format!("{status} {body}"))
        .collect();
    // Where the first file was, until its request ended.
    let left = format!("200 {}", answers[1].1);
    assert!(answers[1].1.contains("zirk-uploads"), "{left}");
    assert!(!std::path::Path::new(&answers[1].1).exists(), "{left}");
    let expected = [
        "200 hola 4000000 4000000 4000000 4000000 7-",
        &left,
        "400 Missing file: video",
        "413 request body too large",
        "400 Invalid form",
        // What comes after the file that it reads is not there.
        "200 hola true 4000000",
        "200 - true 4000000",
        "403 refused",
        "200 2",
        "400 Invalid form",
        "200 twenty is the most..",
        "413 request body too large",
    ];
    assert_eq!(shown, expected, "{printed}");
}
