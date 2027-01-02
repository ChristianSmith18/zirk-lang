//! Operations on caller-owned cookie jars and on a client's cookie store and
//! TLS identity, behind one `(operation, handle, text, data)` entry point.
//!
//! Cookie values, private keys, and documents are never written to
//! diagnostics. Error numbers are the discriminants of the Zirk enum the
//! calling declaration returns.

use crate::filesystem::UploadFolder;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use zeroize::Zeroizing;
use zirk_runtime_core::http_cookie::{
    CookieError, CookieFields, CookieJar, SameSite, serialize_set_cookie,
};
use zirk_runtime_core::http_values::Url;

use crate::http_api::HttpUrlOut;
use crate::http_runtime::SharedCookieJar;

const MAX_COOKIE_JARS: usize = 256;
const MAX_IDENTITY_ORIGINS: usize = 32;
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_DATA_BYTES: usize = 2 * 1024 * 1024;
/// The largest body that a request has in memory.
const MAX_STORED_BYTES: usize = 16 * 1024 * 1024;
/// Separates the fields of one cookie, which cannot contain control text.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

// `HTTPCookieError` discriminants.
const INVALID_NAME_OR_VALUE: i32 = 1;
const INVALID_DOMAIN: i32 = 2;
const PUBLIC_SUFFIX: i32 = 3;
const INSECURE_ORIGIN: i32 = 4;
const INVALID_PREFIX: i32 = 5;
const INVALID_PATH: i32 = 6;
const TOO_LARGE: i32 = 7;
const INVALID_DOCUMENT: i32 = 8;
const UNSUPPORTED_VERSION: i32 = 9;
const JAR_CLOSED: i32 = 10;
const JAR_LIMIT: i32 = 11;

// `HTTPIdentityError` discriminants.
const INVALID_CERTIFICATE: i32 = 0;
const INVALID_PRIVATE_KEY: i32 = 1;
const KEY_MISMATCH: i32 = 2;
const INVALID_ORIGIN: i32 = 3;
const IDENTITY_TOO_LARGE: i32 = 4;
const IDENTITY_CLIENT_CLOSED: i32 = 5;
const IDENTITY_PERMISSION_DENIED: i32 = 6;
const IDENTITY_CANCELLED: i32 = 7;
const IDENTITY_TRANSPORT: i32 = 8;

// `HTTPError` discriminants.
const HTTP_INVALID_URL: i32 = 0;
const HTTP_PERMISSION_DENIED: i32 = 1;
const HTTP_TRANSPORT: i32 = 2;
const HTTP_CANCELLED: i32 = 7;
const HTTP_BODY_TOO_LARGE: i32 = 4;
const HTTP_INVALID_TEXT: i32 = 5;

static JARS: OnceLock<Mutex<HashMap<u64, SharedCookieJar>>> = OnceLock::new();
static NEXT_JAR: AtomicU64 = AtomicU64::new(1);

fn jars() -> std::sync::MutexGuard<'static, HashMap<u64, SharedCookieJar>> {
    JARS.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn jar(handle: u64) -> Result<SharedCookieJar, i32> {
    jars().get(&handle).cloned().ok_or(JAR_CLOSED)
}

fn with_jar<T>(handle: u64, use_jar: impl FnOnce(&mut CookieJar) -> T) -> Result<T, i32> {
    let jar = jar(handle)?;
    let mut jar = jar
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(use_jar(&mut jar))
}

fn cookie_error(error: CookieError) -> i32 {
    match error {
        CookieError::InvalidSyntax => INVALID_NAME_OR_VALUE,
        CookieError::InvalidDomain => INVALID_DOMAIN,
        CookieError::PublicSuffix => PUBLIC_SUFFIX,
        CookieError::InvalidOrigin | CookieError::SecureOverlay => INSECURE_ORIGIN,
        CookieError::InvalidPrefix => INVALID_PREFIX,
        CookieError::TooLarge => TOO_LARGE,
        CookieError::InvalidDocument => INVALID_DOCUMENT,
        CookieError::UnsupportedVersion => UNSUPPORTED_VERSION,
    }
}

/// Fields in order: name, value, domain, path, expiry seconds, secure,
/// HTTP-only, same-site. An empty domain, path, or expiry is absent.
fn cookie_fields(text: &str) -> Result<CookieFields<'_>, i32> {
    let fields: Vec<&str> = text.split(FIELD).collect();
    let [
        name,
        value,
        domain,
        path,
        expires,
        secure,
        http_only,
        same_site,
    ] = fields[..]
    else {
        return Err(INVALID_NAME_OR_VALUE);
    };
    Ok(CookieFields {
        name,
        value,
        domain: (!domain.is_empty()).then_some(domain),
        path: (!path.is_empty()).then_some(path),
        expires: if expires.is_empty() {
            None
        } else {
            Some(expires.parse().map_err(|_| INVALID_NAME_OR_VALUE)?)
        },
        secure: secure == "1",
        http_only: http_only == "1",
        same_site: Some(match same_site {
            "Strict" => SameSite::Strict,
            "None" => SameSite::None,
            _ => SameSite::Lax,
        }),
    })
}

fn cookie_operation(op: i32, handle: u64, text: &str) -> Result<String, i32> {
    let now = SystemTime::now();
    match op {
        1 => {
            let mut jars = jars();
            if jars.len() >= MAX_COOKIE_JARS {
                return Err(JAR_LIMIT);
            }
            let handle = NEXT_JAR.fetch_add(1, Ordering::Relaxed);
            jars.insert(handle, SharedCookieJar::default());
            Ok(handle.to_string())
        }
        2 => {
            jars().remove(&handle);
            Ok(String::new())
        }
        3 => {
            let (origin, fields) = text.split_once(RECORD).ok_or(INVALID_DOMAIN)?;
            let origin = Url::parse(origin).map_err(|_| INVALID_DOMAIN)?;
            let fields = cookie_fields(fields)?;
            with_jar(handle, |jar| jar.insert(&origin, &fields, now))?
                .map(|()| String::new())
                .map_err(cookie_error)
        }
        4 => {
            let fields: Vec<&str> = text.split(FIELD).collect();
            let [domain, name, path] = fields[..] else {
                return Err(INVALID_NAME_OR_VALUE);
            };
            with_jar(handle, |jar| jar.remove(domain, name, path))
                .map(|removed| if removed { "1" } else { "0" }.to_owned())
        }
        5 => with_jar(handle, CookieJar::clear).map(|()| String::new()),
        6 => with_jar(handle, |jar| {
            jar.metadata(now)
                .into_iter()
                .map(|cookie| {
                    [
                        cookie.name,
                        cookie.domain,
                        u8::from(cookie.host_only).to_string(),
                        cookie.path,
                        u8::from(cookie.secure).to_string(),
                        u8::from(cookie.http_only).to_string(),
                        format!("{:?}", cookie.same_site),
                        cookie
                            .expires
                            .map(|expires| expires.to_string())
                            .unwrap_or_default(),
                    ]
                    .join("\u{1f}")
                })
                .collect::<Vec<_>>()
                .join("\u{1e}")
        }),
        7 => with_jar(handle, |jar| jar.export(text == "session", now).to_string()),
        8 => with_jar(handle, |jar| jar.import(text, now))?
            .map(|restored| restored.to_string())
            .map_err(cookie_error),
        9 => serialize_set_cookie(&cookie_fields(text)?)
            .map(|field| field.to_string())
            .map_err(|error| match error {
                CookieError::InvalidSyntax => INVALID_PATH,
                other => cookie_error(other),
            }),
        _ => Err(JAR_CLOSED),
    }
}

/// Reads `count, (length, bytes)*` followed by `length, key`.
fn decode_identity(data: &[u8]) -> Option<(Vec<Vec<u8>>, &[u8])> {
    fn number(data: &[u8], offset: &mut usize) -> Option<usize> {
        let bytes = data.get(*offset..*offset + 4)?;
        *offset += 4;
        usize::try_from(u32::from_le_bytes(bytes.try_into().ok()?)).ok()
    }
    fn block<'a>(data: &'a [u8], offset: &mut usize) -> Option<&'a [u8]> {
        let length = number(data, offset)?;
        let bytes = data.get(*offset..offset.checked_add(length)?)?;
        *offset += length;
        Some(bytes)
    }
    let mut offset = 0;
    let count = number(data, &mut offset)?;
    if count > 64 {
        return None;
    }
    let chain = (0..count)
        .map(|_| block(data, &mut offset).map(<[u8]>::to_vec))
        .collect::<Option<Vec<_>>>()?;
    let key = block(data, &mut offset)?;
    (offset == data.len()).then_some((chain, key))
}

/// Accepts `https://host[:port]`, with nothing after the authority.
fn identity_origin(text: &str) -> Option<String> {
    let url = Url::parse(text).ok()?;
    let exact = url.scheme() == "https"
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && !text.contains(['*', '?', '#', '@', '\\'])
        && text
            .split_once("://")
            .is_some_and(|(_, rest)| rest.trim_end_matches('/').find('/').is_none());
    exact.then(|| url.origin())
}

fn set_identity(handle: u64, origins: &str, data: &[u8]) -> Result<String, i32> {
    use crate::network_transport::ClientIdentityError;

    let origins: HashSet<String> = origins
        .split('\n')
        .map(|origin| identity_origin(origin).ok_or(INVALID_ORIGIN))
        .collect::<Result<_, _>>()?;
    if origins.len() > MAX_IDENTITY_ORIGINS {
        return Err(IDENTITY_TOO_LARGE);
    }
    let (chain, key) = decode_identity(data).ok_or(IDENTITY_TOO_LARGE)?;
    let resolver = crate::network_transport::client_identity_resolver(chain, key).map_err(
        |error| match error {
            ClientIdentityError::InvalidCertificate => INVALID_CERTIFICATE,
            ClientIdentityError::InvalidPrivateKey => INVALID_PRIVATE_KEY,
            ClientIdentityError::KeyMismatch => KEY_MISMATCH,
            ClientIdentityError::TooLarge => IDENTITY_TOO_LARGE,
        },
    )?;
    crate::http_api::with_client_pool(handle, |pool| pool.set_client_identity(origins, resolver))
        .map_err(|error| match error {
            1 => IDENTITY_PERMISSION_DENIED,
            7 => IDENTITY_CANCELLED,
            _ => IDENTITY_CLIENT_CLOSED,
        })?
        .map_err(|_| IDENTITY_TRANSPORT)?;
    Ok(String::new())
}

fn attach_jar(client: u64, jar_handle: &str) -> Result<String, i32> {
    let jar = jar_handle
        .parse()
        .ok()
        .and_then(|handle| jar(handle).ok())
        .ok_or(HTTP_TRANSPORT)?;
    crate::http_api::with_client_pool(client, |pool| pool.attach_cookie_jar(Arc::clone(&jar)))
        .map_err(|error| match error {
            1 => HTTP_PERMISSION_DENIED,
            7 => HTTP_CANCELLED,
            _ => HTTP_TRANSPORT,
        })?;
    Ok(String::new())
}

fn open_websocket(client: u64, text: &str) -> Result<String, i32> {
    let mut fields = text.split('\x1e');
    let (Some(url), Some(origin), Some(protocols), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(HTTP_INVALID_URL);
    };
    let protocols: Vec<String> = if protocols.is_empty() {
        Vec::new()
    } else {
        protocols.split('\n').map(str::to_owned).collect()
    };
    crate::http_api::connect_client_websocket(client, url, origin, &protocols)
        .map(|handle| handle.to_string())
}

/// The `HTTPError` of a body that the program receives by parts.
pub(crate) fn upload_error(failure: crate::http_upload::ReadFailure) -> i32 {
    use crate::http_upload::{ReadFailure, UploadError};
    match failure {
        ReadFailure::Upload(UploadError::Disconnected) => HTTP_TRANSPORT,
        ReadFailure::Upload(UploadError::Invalid) => 3,
        ReadFailure::Upload(UploadError::TooLarge) => HTTP_BODY_TOO_LARGE,
        ReadFailure::Upload(UploadError::Timeout) => 6,
        ReadFailure::Cancelled => HTTP_CANCELLED,
        ReadFailure::Closed => 8,
        ReadFailure::Upload(UploadError::TooManyParts) => 13,
        ReadFailure::Upload(UploadError::Storage) => 20,
        ReadFailure::Upload(UploadError::Overloaded) => 21,
        ReadFailure::Busy => 15,
    }
}

/// The next part of a body: its name, its file name and its type. Each of the
/// last two begins with `1` when it is there. Empty after the last part.
fn next_upload_part(handle: u64) -> Result<String, i32> {
    let optional = |value: Option<String>| value.map_or(String::new(), |value| format!("1{value}"));
    let part = crate::http_upload::next_part(handle & !crate::http_api::UPLOAD_HANDLE)
        .map_err(upload_error)?;
    Ok(part.map_or(String::new(), |part| {
        // The headers of a part have no control text.
        [
            part.name,
            optional(part.filename),
            optional(part.content_type),
        ]
        .join("\u{1f}")
    }))
}

/// The folder that the program chose for a file, or none for a temporary one.
fn chosen_folder(path: &str) -> Result<Option<UploadFolder>, i32> {
    if path.is_empty() {
        return Ok(None);
    }
    let prepared = prepared_folders().get(&folder_key(path)).cloned();
    match prepared.unwrap_or_else(|| open_folder(path)) {
        Ok(folder) if !folder.is_current() => open_folder(path).map(Some),
        found => found.map(Some),
    }
}

/// What the program may do with the folders of its routes, asked before it
/// serves: a request does not wait for the answer of a person. Each answer is
/// for the one that asked, the application or a package.
type Folders = std::collections::HashMap<(String, String), Result<UploadFolder, i32>>;

static PREPARED: std::sync::OnceLock<std::sync::Mutex<Folders>> = std::sync::OnceLock::new();

fn prepared_folders() -> std::sync::MutexGuard<'static, Folders> {
    (PREPARED.get_or_init(Default::default).lock())
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Who declared each route with a folder, by a name that nobody can guess: a
/// package cannot ask in the name of another one.
type Owners = std::collections::HashMap<String, crate::permissions::Requester>;

static OWNERS: std::sync::OnceLock<std::sync::Mutex<Owners>> = std::sync::OnceLock::new();

fn route_owners() -> std::sync::MutexGuard<'static, Owners> {
    (OWNERS.get_or_init(Default::default).lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The name of the one that is declaring a route.
fn own_route() -> Result<String, i32> {
    let name = crate::http_upload_disk::random_name().map_err(|_| HTTP_TRANSPORT)?;
    let owner = crate::permissions::capture_active_requester();
    route_owners().insert(name.clone(), owner);
    Ok(name)
}

/// Asks for the folder of a route before the server starts. A framework starts
/// it, but what the route stores is for whoever declared it: so is the answer.
fn prepare_folder(text: &str) -> Result<String, i32> {
    let (owner, path) = text.split_once('\u{1f}').ok_or(HTTP_INVALID_TEXT)?;
    let owner = route_owners().get(owner).copied();
    crate::permissions::with_active_requester(owner.ok_or(HTTP_INVALID_TEXT)?, || {
        let folder = open_folder(path);
        prepared_folders().insert(folder_key(path), folder);
    });
    Ok(String::new())
}

fn folder_key(path: &str) -> (String, String) {
    (crate::permissions::active_requester(), path.to_owned())
}

fn open_folder(path: &str) -> Result<UploadFolder, i32> {
    match crate::filesystem::upload_directory(path) {
        Ok(folder) => Ok(folder),
        Err(crate::filesystem::FsError::PermissionDenied) => Err(1),
        Err(_) => Err(upload_error(crate::http_upload::ReadFailure::Upload(
            crate::http_upload::UploadError::Storage,
        ))),
    }
}

/// A file on disk: its handle, its size and its path.
fn described(number: u64, file: &crate::http_upload_disk::StoredFile) -> String {
    let handle = number | crate::http_api::UPLOAD_HANDLE | crate::http_api::STORED_HANDLE;
    format!("{handle}\u{1f}{}\u{1f}{}", file.size(), file.path())
}

/// The error for a text that cannot be read, in the enum `op` reports.
fn unreadable_text(op: i32) -> i32 {
    match op {
        20 | 22..=34 => HTTP_INVALID_TEXT,
        21 => INVALID_ORIGIN,
        8 => INVALID_DOCUMENT,
        _ => INVALID_NAME_OR_VALUE,
    }
}

/// Rejects an oversized text with the error of the enum `op` reports.
fn check_text_length(op: i32, text: &str) -> Result<(), i32> {
    if text.len() <= MAX_TEXT_BYTES {
        return Ok(());
    }
    Err(match op {
        20 | 22..=30 => HTTP_BODY_TOO_LARGE,
        21 => IDENTITY_TOO_LARGE,
        _ => TOO_LARGE,
    })
}

/// The operations of an `HTTPClient`: 20 attaches a jar, 22 opens a WebSocket,
/// 23 reads a `Retry-After` value and 24 chooses how to resolve names,
/// reporting `HTTPError`; 21 sets a client identity and reports
/// `HTTPIdentityError`.
fn client_operation(op: i32, handle: u64, text: &str, data: *mut c_void) -> Result<String, i32> {
    match op {
        20 => attach_jar(handle, text),
        21 => {
            let data = unsafe { crate::array::copy_byte_array(data, MAX_DATA_BYTES) }
                .map(Zeroizing::new)
                .ok_or(IDENTITY_TOO_LARGE)?;
            set_identity(handle, text, &data)
        }
        22 => open_websocket(handle, text),
        24 => {
            let root = unsafe { crate::array::copy_byte_array(data, MAX_DATA_BYTES) }
                .ok_or(HTTP_BODY_TOO_LARGE)?;
            // Registered by the typed DNS operations, which every resolver
            // goes through before it exists: naming them here would link
            // them into every program with an `HTTPClient`.
            let resolver =
                crate::network_transport::read_resolver(text, root).ok_or(HTTP_INVALID_URL)?;
            crate::http_api::set_client_resolver(handle, resolver)
                .map(|()| String::new())
                .map_err(|error| match error {
                    1 => HTTP_PERMISSION_DENIED,
                    _ => HTTP_TRANSPORT,
                })
        }
        // Empty when the field is absent or unreadable.
        23 => Ok(zirk_runtime_core::http_values::retry_after_delay(
            text,
            std::time::SystemTime::now(),
        )
        .map(|delay| delay.as_millis().to_string())
        .unwrap_or_default()),
        _ => Err(HTTP_TRANSPORT),
    }
}

/// The operations of an `HTTPServer`: 25 to 33 receive a request body by parts
/// and keep its files on disk, and 34 bounds the wait for the next request.
fn server_operation(op: i32, handle: u64, text: &str, data: *mut c_void) -> Result<String, i32> {
    match op {
        25 => crate::http_upload::UploadRoutes::of(text)
            .map(|routes| {
                crate::http_limits::set_uploads(routes);
                String::new()
            })
            .ok_or(HTTP_INVALID_URL),
        // Empty when the request has its body, or none.
        26 => Ok(crate::http_upload::of_current_task()
            .map(|number| (number | crate::http_api::UPLOAD_HANDLE).to_string())
            .unwrap_or_default()),
        27 => next_upload_part(handle),
        28 => chosen_folder(text).and_then(|folder| {
            crate::http_upload::store_part(handle & !crate::http_api::UPLOAD_HANDLE, folder)
                .map(|(number, file)| described(number, &file))
                .map_err(upload_error)
        }),
        // The part of a request that no client sent.
        29 => {
            let data = unsafe { crate::array::copy_byte_array(data, MAX_STORED_BYTES) }
                .ok_or(HTTP_BODY_TOO_LARGE)?;
            crate::http_upload::store_bytes(data, chosen_folder(text)?)
                .map(|(number, file)| described(number, &file))
                .map_err(upload_error)
        }
        // Where the next read of a stored file starts.
        30 => {
            crate::http_upload::read_from(text.parse().unwrap_or(u64::MAX));
            Ok(String::new())
        }
        32 => prepare_folder(text),
        33 => own_route(),
        34 => {
            crate::http_limits::set_idle(text.parse().map_err(|_| HTTP_INVALID_TEXT)?);
            Ok(String::new())
        }
        31 => {
            let handles = crate::http_api::UPLOAD_HANDLE | crate::http_api::STORED_HANDLE;
            crate::http_upload::keep_stored(handle & !handles);
            Ok(String::new())
        }
        _ => Err(HTTP_TRANSPORT),
    }
}

/// Reads the text, runs `body` and writes its outcome.
///
/// # Safety
/// `text` must be a live Zirk `String` and `out` writable `HttpUrlOut` storage.
unsafe fn run(
    op: i32,
    text: *const c_void,
    out: *mut HttpUrlOut,
    body: impl FnOnce(&str) -> Result<String, i32>,
) {
    if out.is_null() {
        return;
    }
    let outcome = (|| {
        let text = unsafe { crate::string::borrow(text) }.ok_or_else(|| unreadable_text(op))?;
        // Copied before any allocation or suspension can move the handle.
        let text = Zeroizing::new(unsafe { text.as_str() }.to_owned());
        check_text_length(op, &text)?;
        body(&text)
    })();
    let outcome = match outcome {
        Ok(value) => {
            let value = Zeroizing::new(value);
            HttpUrlOut::ok(crate::string::alloc_owned(&value))
        }
        Err(error) => HttpUrlOut::error(error),
    };
    unsafe { out.write(outcome) };
}

/// Runs any of the operations below, for packages made before each group had
/// its own entry: a program links only the code of the ones it uses.
///
/// # Safety
/// `text` must be a live Zirk `String`, `data` a live `Array<Byte>`, and `out`
/// writable `HttpUrlOut` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_http_value_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe {
        run(op, text, out, |text| match op {
            20..=24 => client_operation(op, handle, text, data),
            25..=34 => server_operation(op, handle, text, data),
            _ => cookie_operation(op, handle, text),
        })
    };
}

/// The operations of a `CookieJar`, 1 to 9, which report `HTTPCookieError`.
///
/// # Safety
/// As [`zirk_http_value_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_http_cookie_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    _data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe { run(op, text, out, |text| cookie_operation(op, handle, text)) };
}

/// The operations of an `HTTPClient`.
///
/// # Safety
/// As [`zirk_http_value_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_http_client_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe {
        run(op, text, out, |text| {
            client_operation(op, handle, text, data)
        })
    };
}

/// The operations of an `HTTPServer`.
///
/// # Safety
/// As [`zirk_http_value_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_http_server_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe {
        run(op, text, out, |text| {
            server_operation(op, handle, text, data)
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_asked_for_in_the_name_of_who_declared_the_route() {
        let path = "/folder-of-a-route-of-acme";
        let asked_by = |requester: &str| {
            prepared_folders().contains_key(&(requester.to_owned(), path.to_owned()))
        };
        let application = crate::permissions::active_requester();
        crate::permissions::set_active_requester(c"acme.routes");
        let owner = own_route().unwrap();
        // Another package starts the server.
        crate::permissions::set_active_requester(c"acme.framework");
        assert_eq!(
            prepare_folder(&format!("{owner}\u{1f}{path}")),
            Ok(String::new())
        );
        for unknown in ["", "0", "acme.routes"] {
            let asked = prepare_folder(&format!("{unknown}\u{1f}{path}"));
            assert_eq!(asked, Err(HTTP_INVALID_TEXT));
        }
        assert_eq!(crate::permissions::active_requester(), "acme.framework");
        assert!(asked_by("acme.routes"));
        assert!(!asked_by("acme.framework") && !asked_by(&application));
    }

    #[test]
    fn text_errors_belong_to_the_enum_of_the_operation() {
        let oversized = "a".repeat(MAX_TEXT_BYTES + 1);
        // HTTPError.BodyTooLarge, HTTPIdentityError.TooLarge, HTTPCookieError.TooLarge.
        assert_eq!(check_text_length(20, &oversized), Err(4));
        assert_eq!(check_text_length(21, &oversized), Err(4));
        assert_eq!(check_text_length(22, &oversized), Err(4));
        assert_eq!(check_text_length(8, &oversized), Err(7));
        assert_eq!(check_text_length(20, "a"), Ok(()));
        // HTTPError.InvalidText and HTTPIdentityError.InvalidOrigin.
        assert_eq!(unreadable_text(20), 5);
        assert_eq!(unreadable_text(21), 3);
        assert_eq!(unreadable_text(22), 5);
    }
}
