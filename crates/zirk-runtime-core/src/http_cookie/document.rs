//! Caller-supplied cookies, metadata listing, and the persisted jar document.
//!
//! Every cookie that enters a jar through this module is written as a
//! `Set-Cookie` field and stored by the same code as a received one, so the
//! domain, public-suffix, prefix, security, and size rules cannot diverge.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::{
    CookieError, CookieJar, MAX_COOKIE_ATTRIBUTE_VALUE_BYTES, MAX_COOKIES, SameSite,
    valid_cookie_value,
};
use crate::http_values::Url;

const DOCUMENT_FORMAT: &str = "zirk-cookie-jar";
const DOCUMENT_VERSION: u32 = 1;
/// A full jar holds 1 MiB of entries; this leaves room for JSON framing.
const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
/// 9999-12-31T23:59:59Z, the last instant an HTTP date can express.
const MAX_HTTP_DATE_SECONDS: i64 = 253_402_300_799;

/// The attributes of one cookie as a caller states them.
#[derive(Clone, Default)]
pub struct CookieFields<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub domain: Option<&'a str>,
    pub path: Option<&'a str>,
    /// Unix seconds.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<SameSite>,
}

/// Everything about a stored cookie except its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieMetadata {
    pub name: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    pub expires: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    version: u32,
    cookies: Vec<DocumentCookie>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentCookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    expires: Option<i64>,
}

impl Drop for DocumentCookie {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

/// Renders a validated `Set-Cookie` field. No field can introduce another
/// attribute or header line.
pub fn serialize_set_cookie(fields: &CookieFields<'_>) -> Result<Zeroizing<String>, CookieError> {
    if fields.name.is_empty()
        || http::header::HeaderName::from_bytes(fields.name.as_bytes()).is_err()
        || !valid_cookie_value(fields.value)
    {
        return Err(CookieError::InvalidSyntax);
    }
    let mut text = Zeroizing::new(format!("{}={}", fields.name, fields.value));
    if let Some(domain) = fields.domain {
        if domain.is_empty() || !valid_attribute(domain) {
            return Err(CookieError::InvalidDomain);
        }
        text.push_str("; Domain=");
        text.push_str(domain);
    }
    if let Some(path) = fields.path {
        if !path.starts_with('/') || !valid_attribute(path) {
            return Err(CookieError::InvalidSyntax);
        }
        text.push_str("; Path=");
        text.push_str(path);
    }
    if let Some(expires) = fields.expires {
        let seconds = expires.clamp(0, MAX_HTTP_DATE_SECONDS) as u64;
        text.push_str("; Expires=");
        text.push_str(&httpdate::fmt_http_date(
            UNIX_EPOCH + Duration::from_secs(seconds),
        ));
    }
    if fields.secure {
        text.push_str("; Secure");
    }
    if fields.http_only {
        text.push_str("; HttpOnly");
    }
    text.push_str(match fields.same_site {
        Some(SameSite::Strict) => "; SameSite=Strict",
        Some(SameSite::None) => "; SameSite=None",
        Some(SameSite::Lax) | None => "; SameSite=Lax",
    });
    Ok(text)
}

fn valid_attribute(value: &str) -> bool {
    value.len() <= MAX_COOKIE_ATTRIBUTE_VALUE_BYTES
        && value.trim() == value
        && !value.chars().any(|c| c == ';' || c.is_control())
}

fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().min(MAX_HTTP_DATE_SECONDS as u64) as i64)
        .unwrap_or(0)
}

impl CookieJar {
    /// Stores a caller-supplied cookie as if `origin` had set it.
    pub fn insert(
        &mut self,
        origin: &Url,
        fields: &CookieFields<'_>,
        now: SystemTime,
    ) -> Result<(), CookieError> {
        let text = serialize_set_cookie(fields)?;
        self.store_set_cookie(origin, text.as_bytes(), now)
    }

    /// Lists unexpired cookies in creation order, without values.
    pub fn metadata(&mut self, now: SystemTime) -> Vec<CookieMetadata> {
        self.prune_expired(now);
        let mut ordered: Vec<_> = self.cookies.iter().collect();
        ordered.sort_by_key(|cookie| cookie.creation);
        ordered
            .into_iter()
            .map(|cookie| CookieMetadata {
                name: cookie.name.clone(),
                domain: cookie.domain.clone(),
                host_only: cookie.host_only,
                path: cookie.path.clone(),
                secure: cookie.secure,
                http_only: cookie.http_only,
                same_site: cookie.same_site,
                expires: cookie.expires.map(unix_seconds),
            })
            .collect()
    }

    /// Removes the cookie with exactly this domain, name, and path.
    pub fn remove(&mut self, domain: &str, name: &str, path: &str) -> bool {
        let before = self.cookies.len();
        let domain = domain.to_ascii_lowercase();
        for host_only in [true, false] {
            self.remove_key(name, &domain, host_only, path);
        }
        self.cookies.len() != before
    }

    /// Renders the versioned document. It contains cookie values; session
    /// cookies are written only when requested.
    pub fn export(&mut self, include_session: bool, now: SystemTime) -> Zeroizing<String> {
        self.prune_expired(now);
        let mut ordered: Vec<_> = self.cookies.iter().collect();
        ordered.sort_by_key(|cookie| cookie.creation);
        let document = Document {
            format: DOCUMENT_FORMAT.to_owned(),
            version: DOCUMENT_VERSION,
            cookies: ordered
                .into_iter()
                .filter(|cookie| include_session || cookie.expires.is_some())
                .map(|cookie| DocumentCookie {
                    name: cookie.name.clone(),
                    value: cookie.value.clone(),
                    domain: cookie.domain.clone(),
                    host_only: cookie.host_only,
                    path: cookie.path.clone(),
                    secure: cookie.secure,
                    http_only: cookie.http_only,
                    same_site: cookie.same_site,
                    expires: cookie.expires.map(unix_seconds),
                })
                .collect(),
        };
        Zeroizing::new(serde_json::to_string(&document).unwrap_or_default())
    }

    /// Adds the document's unexpired cookies. Any invalid entry rejects the
    /// whole document and leaves the jar unchanged.
    pub fn import(&mut self, document: &str, now: SystemTime) -> Result<usize, CookieError> {
        if document.len() > MAX_DOCUMENT_BYTES {
            return Err(CookieError::TooLarge);
        }
        #[derive(Deserialize)]
        struct Header {
            format: String,
            version: u32,
        }
        let header: Header =
            serde_json::from_str(document).map_err(|_| CookieError::InvalidDocument)?;
        if header.format != DOCUMENT_FORMAT {
            return Err(CookieError::InvalidDocument);
        }
        if header.version != DOCUMENT_VERSION {
            return Err(CookieError::UnsupportedVersion);
        }
        let parsed: Document =
            serde_json::from_str(document).map_err(|_| CookieError::InvalidDocument)?;
        if parsed.cookies.len() > MAX_COOKIES {
            return Err(CookieError::TooLarge);
        }
        self.prune_expired(now);
        let mut staged = self.clone();
        let mut restored = 0;
        let mut scopes = HashSet::new();
        for cookie in &parsed.cookies {
            if cookie
                .expires
                .is_some_and(|expires| expires <= unix_seconds(now))
            {
                continue;
            }
            // A jar holds one cookie per scope, so a repeated one is not a
            // document this jar wrote.
            if !scopes.insert((&cookie.name, &cookie.domain, cookie.host_only, &cookie.path)) {
                return Err(CookieError::InvalidDocument);
            }
            // The document is not a secure origin with respect to the cookies
            // this jar already holds.
            if !cookie.secure && self.overlays_secure(&cookie.name, &cookie.domain, &cookie.path) {
                return Err(CookieError::SecureOverlay);
            }
            staged.restore(cookie, now)?;
            restored += 1;
        }
        *self = staged;
        Ok(restored)
    }

    fn restore(&mut self, cookie: &DocumentCookie, now: SystemTime) -> Result<(), CookieError> {
        // The domain becomes the authority of the synthetic origin, so it must
        // be exactly one host and nothing else.
        let mut origin = Url::parse(&format!("https://{}/", cookie.domain))
            .map_err(|_| CookieError::InvalidDomain)?;
        if origin.host() != cookie.domain || origin.path() != "/" || origin.port() != 443 {
            return Err(CookieError::InvalidDomain);
        }
        // A `Path` attribute cannot hold `;`, but the default path of a page
        // can: store that cookie the way the page did.
        let from_page = cookie.path.starts_with('/') && cookie.path.contains(';');
        if from_page {
            origin = Url::parse(&format!("https://{}{}/", cookie.domain, cookie.path))
                .map_err(|_| CookieError::InvalidSyntax)?;
            if origin.path().strip_suffix('/') != Some(cookie.path.as_str()) {
                return Err(CookieError::InvalidSyntax);
            }
        }
        self.insert(
            &origin,
            &CookieFields {
                name: &cookie.name,
                value: &cookie.value,
                domain: (!cookie.host_only).then_some(cookie.domain.as_str()),
                path: (!from_page).then_some(cookie.path.as_str()),
                expires: cookie.expires,
                secure: cookie.secure,
                http_only: cookie.http_only,
                same_site: Some(cookie.same_site),
            },
            now,
        )?;
        // A public suffix is never widened into a domain cookie; refuse the
        // entry instead of silently narrowing it.
        let kept_shape = self.cookies.iter().any(|stored| {
            stored.name == cookie.name
                && stored.domain == cookie.domain
                && stored.path == cookie.path
                && stored.host_only == cookie.host_only
        });
        if !kept_shape {
            return Err(CookieError::InvalidDomain);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(2_000_000_000)
    }

    fn header(jar: &mut CookieJar, target: &str) -> Option<String> {
        let target = url(target);
        jar.cookie_header(&target, Some(&target), false, true, now())
            .map(|header| header.as_str().to_owned())
    }

    fn fields<'a>(name: &'a str, value: &'a str) -> CookieFields<'a> {
        CookieFields {
            name,
            value,
            ..CookieFields::default()
        }
    }

    #[test]
    fn supplied_cookies_follow_the_received_cookie_rules() {
        let mut jar = CookieJar::new();
        let site = url("https://api.example.co.uk/");
        jar.insert(&site, &fields("a", "1"), now()).unwrap();
        for (bad, error) in [
            (fields("a b", "1"), CookieError::InvalidSyntax),
            (
                fields("a", "1; Domain=evil.test"),
                CookieError::InvalidSyntax,
            ),
            (fields("a", "1\r\nX: y"), CookieError::InvalidSyntax),
            (
                CookieFields {
                    domain: Some("co.uk"),
                    ..fields("a", "1")
                },
                CookieError::PublicSuffix,
            ),
            (
                CookieFields {
                    domain: Some("other.test"),
                    ..fields("a", "1")
                },
                CookieError::InvalidDomain,
            ),
            (
                CookieFields {
                    path: Some("/x; Domain=other.test"),
                    ..fields("a", "1")
                },
                CookieError::InvalidSyntax,
            ),
        ] {
            assert_eq!(jar.insert(&site, &bad, now()), Err(error));
        }
        assert_eq!(
            header(&mut jar, "https://api.example.co.uk/x").as_deref(),
            Some("a=1")
        );
        assert_eq!(header(&mut jar, "https://www.example.co.uk/"), None);
        assert_eq!(header(&mut jar, "https://api.other.test/"), None);
        assert!(jar.remove("API.example.co.uk", "a", "/"));
        assert!(!jar.remove("api.example.co.uk", "a", "/"));
    }

    #[test]
    fn documents_round_trip_persistent_cookies_only() {
        let mut jar = CookieJar::new();
        let site = url("https://example.com/app/page");
        jar.insert(&site, &fields("session", "s"), now()).unwrap();
        jar.insert(
            &site,
            &CookieFields {
                domain: Some("example.com"),
                expires: Some(2_000_000_600),
                secure: true,
                http_only: true,
                same_site: Some(SameSite::Strict),
                ..fields("kept", "v")
            },
            now(),
        )
        .unwrap();
        jar.insert(
            &url("http://[::1]:8080/"),
            &CookieFields {
                expires: Some(2_000_000_600),
                ..fields("v6", "1")
            },
            now(),
        )
        .unwrap();
        let persistent = jar.export(false, now());
        assert!(!persistent.contains("\"session\""));
        assert!(jar.export(true, now()).contains("\"session\""));

        let mut restored = CookieJar::new();
        assert_eq!(restored.import(&persistent, now()), Ok(2));
        assert_eq!(restored.metadata(now()), {
            let mut all = jar.metadata(now());
            all.retain(|cookie| cookie.expires.is_some());
            all
        });
        assert_eq!(
            header(&mut restored, "https://sub.example.com/app/x").as_deref(),
            Some("kept=v")
        );
        let later = UNIX_EPOCH + Duration::from_secs(2_000_000_601);
        assert_eq!(CookieJar::new().import(&persistent, later), Ok(0));
        assert!(!format!("{restored:?}").contains("v6"));
    }

    #[test]
    fn every_received_path_survives_a_round_trip() {
        let mut jar = CookieJar::new();
        let site = url("https://example.com/");
        for path in ["/a\tb", "/a\u{85}b"] {
            assert_eq!(
                jar.store_set_cookie(&site, format!("c=1; Path={path}").as_bytes(), now()),
                Err(CookieError::InvalidSyntax)
            );
        }
        let deep = url(&format!("https://example.com/{}/page", "d".repeat(1100)));
        assert_eq!(
            jar.store_set_cookie(&deep, b"long=1", now()),
            Err(CookieError::TooLarge)
        );
        let edge = url(&format!("https://example.com/{}/page", "d".repeat(1023)));
        jar.store_set_cookie(&edge, b"edge=1; Max-Age=60", now())
            .unwrap();
        let exported = jar.export(true, now());
        assert_eq!(CookieJar::new().import(&exported, now()), Ok(1));
    }

    #[test]
    fn imported_cookies_leave_secure_cookies_alone() {
        let secure = CookieFields {
            secure: true,
            ..fields("a", "good")
        };
        let mut donor = CookieJar::new();
        donor
            .insert(&url("https://example.com/"), &fields("a", "evil"), now())
            .unwrap();
        let plain = donor.export(true, now());

        let mut jar = CookieJar::new();
        jar.insert(&url("https://example.com/"), &secure, now())
            .unwrap();
        let before = jar.export(true, now());
        assert_eq!(jar.import(&plain, now()), Err(CookieError::SecureOverlay));
        assert_eq!(jar.export(true, now()).as_str(), before.as_str());

        // One scope twice in a document is rejected in either order.
        let strong = before.as_str();
        let entry = |document: &str| {
            let start = document.find('[').unwrap() + 1;
            document[start..document.rfind(']').unwrap()].to_owned()
        };
        for pair in [[strong, plain.as_str()], [plain.as_str(), strong]] {
            let document = format!(
                "{{\"format\":\"zirk-cookie-jar\",\"version\":1,\"cookies\":[{},{}]}}",
                entry(pair[0]),
                entry(pair[1])
            );
            assert_eq!(
                CookieJar::new().import(&document, now()),
                Err(CookieError::InvalidDocument)
            );
        }

        // A secure origin may write both scopes, so its export restores.
        let mut both = CookieJar::new();
        both.insert(&url("https://example.com/"), &secure, now())
            .unwrap();
        let narrower = CookieFields {
            path: Some("/x"),
            ..fields("a", "2")
        };
        both.insert(&url("https://example.com/"), &narrower, now())
            .unwrap();
        let exported = both.export(true, now());
        assert_eq!(CookieJar::new().import(&exported, now()), Ok(2));
    }

    #[test]
    fn imported_prefixed_cookies_obey_their_prefix() {
        let document = |name: &str, host_only: bool, path: &str, secure: bool| {
            format!(
                "{{\"format\":\"zirk-cookie-jar\",\"version\":1,\"cookies\":[\
                 {{\"name\":\"{name}\",\"value\":\"1\",\"domain\":\"example.com\",\
                 \"host_only\":{host_only},\"path\":\"{path}\",\"secure\":{secure},\
                 \"http_only\":false,\"same_site\":\"Lax\",\"expires\":null}}]}}"
            )
        };
        for (bad, error) in [
            (
                document("__Secure-a", true, "/", false),
                CookieError::InvalidPrefix,
            ),
            (
                document("__Host-a", true, "/", false),
                CookieError::InvalidPrefix,
            ),
            (
                document("__Host-a", false, "/", true),
                CookieError::InvalidPrefix,
            ),
            (
                document("__Host-a", true, "/x", true),
                CookieError::InvalidPrefix,
            ),
        ] {
            assert_eq!(CookieJar::new().import(&bad, now()), Err(error), "{bad}");
        }
        for good in [
            document("__Secure-a", false, "/x", true),
            document("__Host-a", true, "/", true),
        ] {
            assert_eq!(CookieJar::new().import(&good, now()), Ok(1), "{good}");
        }
    }

    #[test]
    fn invalid_documents_leave_the_jar_unchanged() {
        let mut jar = CookieJar::new();
        jar.insert(&url("https://example.com/"), &fields("a", "1"), now())
            .unwrap();
        let before = jar.export(true, now());
        let entry = |domain: &str, host_only: bool, value: &str, secure: bool| {
            format!(
                "{{\"name\":\"b\",\"value\":\"{value}\",\"domain\":\"{domain}\",\
                 \"host_only\":{host_only},\"path\":\"/\",\"secure\":{secure},\
                 \"http_only\":false,\"same_site\":\"Lax\",\"expires\":null}}"
            )
        };
        let document = |version: u32, entries: &[String]| {
            format!(
                "{{\"format\":\"zirk-cookie-jar\",\"version\":{version},\"cookies\":[{}]}}",
                entries.join(",")
            )
        };
        let good = entry("ok.test", true, "1", false);
        for (bad, error) in [
            ("not json".to_owned(), CookieError::InvalidDocument),
            (document(2, &[]), CookieError::UnsupportedVersion),
            (
                document(1, &[good.clone(), entry("co.uk", false, "1", false)]),
                CookieError::InvalidDomain,
            ),
            (
                document(1, &[good.clone(), entry("a.test/x", true, "1", false)]),
                CookieError::InvalidDomain,
            ),
            (
                document(1, &[good.clone(), entry("user@a.test", true, "1", false)]),
                CookieError::InvalidDomain,
            ),
            (
                document(1, &[good.clone(), entry("a.test", true, "x;y", false)]),
                CookieError::InvalidSyntax,
            ),
            (
                document(
                    1,
                    &[good.replace("\"name\":\"b\"", "\"name\":\"__Host-b\"")],
                ),
                CookieError::InvalidPrefix,
            ),
            (
                document(1, &[good.replace("\"name\":\"b\"", "\"name\":\"b c\"")]),
                CookieError::InvalidSyntax,
            ),
            (
                document(1, &[entry("a.test", true, "x y", false)]),
                CookieError::InvalidSyntax,
            ),
            (
                document(1, &[entry("a.test", true, &"v".repeat(4096), false)]),
                CookieError::TooLarge,
            ),
            (
                document(1, &[good.replace("\"path\":\"/\"", "\"path\":\"x\"")]),
                CookieError::InvalidSyntax,
            ),
            (
                document(1, &[good.replace("\"path\":\"/\"", "\"path\":\"/a;b?c\"")]),
                CookieError::InvalidSyntax,
            ),
            (
                document(
                    1,
                    &[good.replace(
                        "\"path\":\"/\"",
                        &format!("\"path\":\"/{}\"", "p".repeat(1024)),
                    )],
                ),
                CookieError::InvalidSyntax,
            ),
            (
                document(1, &[entry(".a.test", false, "1", false)]),
                CookieError::InvalidDomain,
            ),
            (
                document(1, &[good.replace("\"path\"", "\"extra\":1,\"path\"")]),
                CookieError::InvalidDocument,
            ),
        ] {
            assert_eq!(jar.import(&bad, now()), Err(error), "{bad}");
            assert_eq!(jar.export(true, now()).as_str(), before.as_str());
        }
    }
}
