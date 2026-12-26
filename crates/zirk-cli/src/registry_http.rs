//! Bounded HTTPS transport for hosted `.zpkg` registries.
//!
//! This layer moves bytes and strict versioned metadata only. Signature,
//! digest, lock, and package-schema verification remains in `packages` and
//! runs before a downloaded artifact is decoded.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use std::{collections::BTreeMap, fs, path::PathBuf};

use crate::project::ProjectError;
use serde::Deserialize;
use ureq::tls::{RootCerts, TlsConfig};
use zeroize::Zeroize;

use crate::registry::{MAX_REGISTRY_ARTIFACT_BYTES, MAX_REGISTRY_METADATA_BYTES};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REDIRECTS: usize = 3;
const MAX_RETRIES: usize = 3;

/// Credential source receives only a canonical registry identity. Implementors
/// should fetch secrets from an OS keychain or an explicitly configured CI
/// provider and return them only for that origin.
pub trait CredentialProvider: Send + Sync {
    fn bearer_token(&self, registry_identity: &str) -> Result<Option<SecretToken>, ProjectError>;
}

pub(crate) struct AnonymousCredentialProvider;

impl CredentialProvider for AnonymousCredentialProvider {
    fn bearer_token(&self, _registry_identity: &str) -> Result<Option<SecretToken>, ProjectError> {
        Ok(None)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialConfig {
    schema_version: u16,
    providers: BTreeMap<String, ProviderConfig>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ProviderConfig {
    Environment { variable: String },
    Command { program: PathBuf },
}

enum ConfiguredProvider {
    Environment(String),
    Command {
        registry_name: String,
        program: PathBuf,
    },
}

impl CredentialProvider for ConfiguredProvider {
    fn bearer_token(&self, registry_identity: &str) -> Result<Option<SecretToken>, ProjectError> {
        match self {
            Self::Environment(variable) => match std::env::var(variable) {
                Ok(value) => SecretToken::new(value).map(Some),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(std::env::VarError::NotUnicode(_)) => Err(ProjectError(
                    "configured registry credential is not valid text".into(),
                )),
            },
            Self::Command {
                registry_name,
                program,
            } => {
                let output = Command::new(program)
                    .args(["get", registry_name.as_str(), registry_identity])
                    .env_clear()
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .map_err(|_| {
                        ProjectError("configured registry credential provider failed".into())
                    })?;
                if !output.status.success() {
                    let mut stdout = output.stdout;
                    stdout.zeroize();
                    return Err(ProjectError(
                        "configured registry credential provider failed".into(),
                    ));
                }
                let mut stdout = output.stdout;
                while stdout.last().is_some_and(u8::is_ascii_whitespace) {
                    stdout.pop();
                }
                let mut value = match String::from_utf8(std::mem::take(&mut stdout)) {
                    Ok(value) => value,
                    Err(error) => {
                        let mut invalid = error.into_bytes();
                        invalid.zeroize();
                        stdout.zeroize();
                        return Err(ProjectError(
                            "configured registry credential provider returned invalid text".into(),
                        ));
                    }
                };
                stdout.zeroize();
                let token = SecretToken::new(std::mem::take(&mut value));
                value.zeroize();
                token.map(Some)
            }
        }
    }
}

pub(crate) fn configured_credential_provider(
    registry_name: &str,
) -> Result<Arc<dyn CredentialProvider>, ProjectError> {
    let Some(config_root) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    else {
        return Ok(Arc::new(AnonymousCredentialProvider));
    };
    let path = config_root.join("zirk/registry-credentials.json");
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Arc::new(AnonymousCredentialProvider));
        }
        Err(_) => {
            return Err(ProjectError(
                "could not read registry credential-provider configuration".into(),
            ));
        }
    };
    let config: CredentialConfig = serde_json::from_str(&text).map_err(|_| {
        ProjectError("registry credential-provider configuration is malformed".into())
    })?;
    if config.schema_version != 1 {
        return Err(ProjectError(format!(
            "unsupported registry credential-provider schema version {}",
            config.schema_version
        )));
    }
    let Some(provider) = config.providers.get(registry_name) else {
        return Ok(Arc::new(AnonymousCredentialProvider));
    };
    let provider = match provider {
        ProviderConfig::Environment { variable }
            if !variable.is_empty()
                && variable.bytes().all(|byte| {
                    byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
                }) =>
        {
            ConfiguredProvider::Environment(variable.clone())
        }
        ProviderConfig::Command { program } if program.is_absolute() => {
            ConfiguredProvider::Command {
                registry_name: registry_name.to_owned(),
                program: program.clone(),
            }
        }
        _ => {
            return Err(ProjectError(
                "registry credential provider configuration is invalid".into(),
            ));
        }
    };
    Ok(Arc::new(provider))
}

/// In-memory bearer token that redacts its value from debug output and clears
/// the owned bytes when dropped.
pub struct SecretToken(String);

impl SecretToken {
    pub fn new(mut value: String) -> Result<Self, ProjectError> {
        if value.is_empty()
            || value.len() > 8192
            || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        {
            value.zeroize();
            return Err(ProjectError(
                "registry credential provider returned an invalid bearer token".into(),
            ));
        }
        Ok(Self(value))
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretToken([REDACTED])")
    }
}

impl Drop for SecretToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A successful or protocol-error HTTP response. Bodies are read only up to
/// the caller-selected protocol limit.
#[derive(Debug)]
pub(crate) struct RegistryHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub(crate) struct RegistryHttpClient {
    identity: String,
    base: url::Url,
    agent: ureq::Agent,
    credentials: Arc<dyn CredentialProvider>,
}

impl RegistryHttpClient {
    pub(crate) fn new(
        endpoint: &str,
        registry_name: &str,
        credentials: Arc<dyn CredentialProvider>,
    ) -> Result<Self, ProjectError> {
        let root_certs =
            configured_root_certs(registry_name)?.unwrap_or(RootCerts::PlatformVerifier);
        Self::with_root_certs(endpoint, credentials, root_certs)
    }

    pub(crate) fn with_root_certs(
        endpoint: &str,
        credentials: Arc<dyn CredentialProvider>,
        root_certs: RootCerts,
    ) -> Result<Self, ProjectError> {
        let mut base = parse_https_base(endpoint)?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let identity = crate::registry::normalize_registry_identity(endpoint)?;
        let tls = TlsConfig::builder().root_certs(root_certs).build();
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .tls_config(tls)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(TOTAL_TIMEOUT))
            .max_response_header_size(64 * 1024)
            .build()
            .new_agent();
        Ok(Self {
            identity,
            base,
            agent,
            credentials,
        })
    }

    /// Performs a request against a relative, client-constructed route.
    /// Redirects are handled manually so no credential is automatically
    /// forwarded and the target is checked before another request is sent.
    pub(crate) fn request(
        &self,
        method: &str,
        relative_route: &str,
        body: Option<&[u8]>,
        body_limit: usize,
        retryable: bool,
    ) -> Result<RegistryHttpResponse, ProjectError> {
        let cancellation = Arc::new(AtomicBool::new(false));
        let signal_id =
            signal_hook::flag::register(signal_hook::consts::SIGINT, cancellation.clone())
                .map_err(|_| {
                    ProjectError("could not register HTTPS request cancellation".into())
                })?;

        let result = self.request_with_cancellation(
            method,
            relative_route,
            body,
            body_limit,
            retryable,
            cancellation.clone(),
        );
        signal_hook::low_level::unregister(signal_id);
        if cancellation.load(Ordering::Relaxed) {
            return Err(ProjectError("HTTPS registry request cancelled".into()));
        }
        result
    }

    pub(crate) fn request_with_cancellation(
        &self,
        method: &str,
        relative_route: &str,
        body: Option<&[u8]>,
        body_limit: usize,
        retryable: bool,
        cancellation: Arc<AtomicBool>,
    ) -> Result<RegistryHttpResponse, ProjectError> {
        let (stop_tx, watcher) = {
            let (stop_tx, stop_rx) = std::sync::mpsc::channel();
            let agent = self.agent.clone();
            let cancellation = cancellation.clone();
            let watcher = std::thread::Builder::new()
                .name("zirk-registry-cancel".into())
                .spawn(move || {
                    loop {
                        if cancellation.load(Ordering::Relaxed) {
                            agent.shutdown();
                            break;
                        }
                        match stop_rx.recv_timeout(Duration::from_millis(20)) {
                            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                })
                .map_err(|_| {
                    ProjectError("could not start HTTPS request cancellation monitor".into())
                })?;
            (stop_tx, watcher)
        };

        let result = self.request_inner(
            method,
            relative_route,
            body,
            body_limit,
            retryable,
            &cancellation,
        );
        {
            let _ = stop_tx.send(());
            let _ = watcher.join();
        }
        if cancellation.load(Ordering::Relaxed) {
            return Err(ProjectError("HTTPS registry request cancelled".into()));
        }
        result
    }

    fn request_inner(
        &self,
        method: &str,
        relative_route: &str,
        body: Option<&[u8]>,
        body_limit: usize,
        retryable: bool,
        cancellation: &AtomicBool,
    ) -> Result<RegistryHttpResponse, ProjectError> {
        if !matches!(method, "GET" | "POST" | "PUT") {
            return Err(ProjectError("unsupported HTTPS registry method".into()));
        }
        if relative_route.starts_with('/') || relative_route.contains(['?', '#']) {
            return Err(ProjectError("invalid HTTPS registry route".into()));
        }
        let initial = self
            .base
            .join(relative_route)
            .map_err(|_| ProjectError("invalid HTTPS registry route".into()))?;
        validate_request_url(&self.base, &initial)?;

        let attempts = if retryable { MAX_RETRIES } else { 1 };
        let deadline = Instant::now() + TOTAL_TIMEOUT;
        for attempt in 0..attempts {
            if cancellation.load(Ordering::Relaxed) {
                return Err(ProjectError("HTTPS registry request cancelled".into()));
            }
            if Instant::now() >= deadline {
                return Err(ProjectError("HTTPS registry request timed out".into()));
            }
            match self.request_with_redirects(
                method,
                initial.clone(),
                body,
                body_limit,
                deadline,
                cancellation,
            ) {
                Ok(response) if is_retryable_status(response.status) && attempt + 1 < attempts => {
                    std::thread::sleep(Duration::from_millis(100 << attempt));
                }
                Ok(response) => return Ok(response),
                Err(error) if retryable && attempt + 1 < attempts => {
                    if cancellation.load(Ordering::Relaxed) {
                        return Err(ProjectError("HTTPS registry request cancelled".into()));
                    }
                    let _ = error;
                    std::thread::sleep(Duration::from_millis(100 << attempt));
                }
                Err(error) => return Err(error),
            }
        }
        Err(ProjectError(
            "HTTPS registry request exhausted its retry limit".into(),
        ))
    }

    fn request_with_redirects(
        &self,
        method: &str,
        mut url: url::Url,
        body: Option<&[u8]>,
        body_limit: usize,
        deadline: Instant,
        cancellation: &AtomicBool,
    ) -> Result<RegistryHttpResponse, ProjectError> {
        for redirect_count in 0..=MAX_REDIRECTS {
            if cancellation.load(Ordering::Relaxed) {
                return Err(ProjectError("HTTPS registry request cancelled".into()));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ProjectError("HTTPS registry request timed out".into()));
            }
            validate_request_url(&self.base, &url)?;
            let credential = self.credentials.bearer_token(&self.identity)?;
            let mut builder = http::Request::builder().method(method).uri(url.as_str());
            if let Some(token) = &credential {
                let mut authorization = format!("Bearer {}", token.expose());
                builder = builder.header("authorization", authorization.as_str());
                authorization.zeroize();
            }
            let request = match body {
                Some(body) => builder
                    .header("content-type", "application/octet-stream")
                    .body(body.to_vec()),
                None => builder.body(Vec::new()),
            }
            .map_err(|_| ProjectError("could not construct HTTPS registry request".into()))?;
            let request = self
                .agent
                .configure_request(request)
                .timeout_global(Some(remaining))
                .build();
            let response = self
                .agent
                .run(request)
                .map_err(|_| ProjectError("HTTPS registry transport failed".into()))?;
            drop(credential);
            let status = response.status().as_u16();
            if is_redirect(status) {
                if method != "GET" {
                    return Err(ProjectError(
                        "HTTPS registry refused a redirect for a state-changing request".into(),
                    ));
                }
                if redirect_count == MAX_REDIRECTS {
                    return Err(ProjectError(
                        "HTTPS registry exceeded the redirect limit".into(),
                    ));
                }
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        ProjectError("HTTPS registry redirect has no location".into())
                    })?;
                let next = url
                    .join(location)
                    .map_err(|_| ProjectError("HTTPS registry redirect is invalid".into()))?;
                validate_request_url(&self.base, &next)?;
                url = next;
                continue;
            }
            let limit = if (200..300).contains(&status) {
                body_limit.min(MAX_REGISTRY_ARTIFACT_BYTES as usize)
            } else {
                MAX_REGISTRY_METADATA_BYTES
            };
            let body = response
                .into_body()
                .with_config()
                .limit(limit as u64)
                .read_to_vec()
                .map_err(|error| match error {
                    ureq::Error::BodyExceedsLimit(_) => {
                        ProjectError("HTTPS registry response exceeds its size limit".into())
                    }
                    _ => ProjectError("HTTPS registry response body could not be read".into()),
                })?;
            if body.len() > limit {
                return Err(ProjectError(
                    "HTTPS registry response exceeds its size limit".into(),
                ));
            }
            return Ok(RegistryHttpResponse { status, body });
        }
        unreachable!("redirect loop returns a response or an error")
    }

    pub(crate) fn metadata(
        &self,
        route: &str,
        retryable: bool,
    ) -> Result<RegistryHttpResponse, ProjectError> {
        self.request("GET", route, None, MAX_REGISTRY_METADATA_BYTES, retryable)
    }
}

/// An optional per-registry PEM file replaces the platform root set. TLS
/// certificate-chain and hostname validation remain enabled by the TLS stack.
fn configured_root_certs(registry_name: &str) -> Result<Option<RootCerts>, ProjectError> {
    if registry_name.is_empty()
        || !registry_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ProjectError(
            "invalid registry name for TLS configuration".into(),
        ));
    }
    let Some(config_root) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    else {
        return Ok(None);
    };
    let path = config_root
        .join("zirk/registry-tls-roots")
        .join(format!("{registry_name}.pem"));
    let pem = match fs::read(path) {
        Ok(pem) => pem,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(ProjectError(
                "could not read registry TLS root configuration".into(),
            ));
        }
    };
    if pem.is_empty() || pem.len() > MAX_REGISTRY_METADATA_BYTES {
        return Err(ProjectError(
            "registry TLS root file is empty or exceeds 1 MiB".into(),
        ));
    }
    Ok(Some(parse_root_certs(&pem)?))
}

fn parse_root_certs(pem: &[u8]) -> Result<RootCerts, ProjectError> {
    if pem.is_empty() || pem.len() > MAX_REGISTRY_METADATA_BYTES {
        return Err(ProjectError(
            "registry TLS root file is empty or exceeds 1 MiB".into(),
        ));
    }
    let certificate = ureq::tls::Certificate::from_pem(pem)
        .map_err(|_| ProjectError("registry TLS root PEM is invalid".into()))?;
    Ok(RootCerts::new_with_certs(&[certificate]))
}

pub(crate) fn is_https_endpoint(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|url| url.scheme() == "https")
}

pub(crate) fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

pub(crate) fn protocol_error(status: u16, body: &[u8]) -> ProjectError {
    if body.len() <= MAX_REGISTRY_METADATA_BYTES
        && let Ok(error) = serde_json::from_slice::<crate::registry::RegistryErrorV1>(body)
        && error.validate().is_ok()
    {
        return ProjectError(format!(
            "HTTPS registry request failed with {} ({status})",
            match error.error.code {
                crate::registry::RegistryErrorCodeV1::NotFound => "not_found",
                crate::registry::RegistryErrorCodeV1::VersionConflict => "version_conflict",
                crate::registry::RegistryErrorCodeV1::Yanked => "yanked",
                crate::registry::RegistryErrorCodeV1::Unauthorized => "unauthorized",
                crate::registry::RegistryErrorCodeV1::Forbidden => "forbidden",
                crate::registry::RegistryErrorCodeV1::InvalidRequest => "invalid_request",
                crate::registry::RegistryErrorCodeV1::UnsupportedSchema => "unsupported_schema",
                crate::registry::RegistryErrorCodeV1::TooLarge => "too_large",
                crate::registry::RegistryErrorCodeV1::RateLimited => "rate_limited",
                crate::registry::RegistryErrorCodeV1::TemporarilyUnavailable => {
                    "temporarily_unavailable"
                }
                crate::registry::RegistryErrorCodeV1::UploadExpired => "upload_expired",
            }
        ));
    }
    ProjectError(format!("HTTPS registry request failed ({status})"))
}

fn parse_https_base(endpoint: &str) -> Result<url::Url, ProjectError> {
    let url = url::Url::parse(endpoint)
        .map_err(|_| ProjectError("invalid HTTPS registry endpoint".into()))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ProjectError(
            "hosted registry endpoint must be HTTPS and contain no credentials, query, or fragment"
                .into(),
        ));
    }
    Ok(url)
}

fn validate_request_url(base: &url::Url, next: &url::Url) -> Result<(), ProjectError> {
    let same_origin = next.scheme() == "https"
        && next.host_str() == base.host_str()
        && next.port_or_known_default() == base.port_or_known_default();
    let base_path = base.path().trim_end_matches('/');
    let path_is_scoped = next.path() == base_path
        || next
            .path()
            .strip_prefix(base_path)
            .is_some_and(|suffix| suffix.starts_with('/'));
    if !same_origin
        || !path_is_scoped
        || !next.username().is_empty()
        || next.password().is_some()
        || next.query().is_some()
        || next.fragment().is_some()
    {
        return Err(ProjectError(
            "HTTPS registry redirect escaped its configured origin or base path".into(),
        ));
    }
    Ok(())
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn hosted_endpoint_and_redirect_validation_fail_closed() {
        assert!(parse_https_base("http://packages.example.test/zirk").is_err());
        assert!(parse_https_base("https://user:pass@packages.example.test/zirk").is_err());
        assert!(parse_https_base("https://packages.example.test/zirk?token=x").is_err());

        let base = parse_https_base("https://packages.example.test/zirk/").unwrap();
        for allowed in [
            "https://packages.example.test/zirk/v1/packages/acme.models/versions",
            "https://packages.example.test/zirk/v1/packages/acme.models/1.0.0",
        ] {
            validate_request_url(&base, &url::Url::parse(allowed).unwrap()).unwrap();
        }
        for denied in [
            "http://packages.example.test/zirk/v1/packages/acme.models/versions",
            "https://other.example.test/zirk/v1/packages/acme.models/versions",
            "https://packages.example.test/zirk-escape/v1/packages/acme.models/versions",
            "https://packages.example.test/zirk/v1/packages/acme.models/versions?token=x",
        ] {
            assert!(
                validate_request_url(&base, &url::Url::parse(denied).unwrap()).is_err(),
                "redirect target should be denied: {denied}"
            );
        }
    }

    #[test]
    fn local_https_fixture_follows_only_same_origin_get_redirects() {
        use std::io::{BufRead, BufReader, Read, Write};

        struct Credentials;
        impl CredentialProvider for Credentials {
            fn bearer_token(
                &self,
                _registry_identity: &str,
            ) -> Result<Option<SecretToken>, ProjectError> {
                SecretToken::new("SENTINEL_REDIRECT_TOKEN_51AD".into()).map(Some)
            }
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cert = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
        let key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
        let server = std::thread::spawn(move || {
            use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
            let config = Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from(cert.to_vec())],
                        PrivateKeyDer::try_from(key.to_vec()).unwrap(),
                    )
                    .unwrap(),
            );
            for (expected_path, status, extra) in [
                (
                    "/zirk/v1/start",
                    "302 Found",
                    "Location: /zirk/v1/final\r\n",
                ),
                ("/zirk/v1/final", "200 OK", ""),
                (
                    "/zirk/v1/publish",
                    "307 Temporary Redirect",
                    "Location: /zirk/v1/publish-elsewhere\r\n",
                ),
            ] {
                let (socket, _) = listener.accept().unwrap();
                let tls = tokio_rustls::rustls::StreamOwned::new(
                    tokio_rustls::rustls::ServerConnection::new(config.clone()).unwrap(),
                    socket,
                );
                let mut reader = BufReader::new(tls);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.contains(expected_path), "{line:?}");
                let mut length = 0;
                let mut saw_token = false;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header == "\r\n" {
                        break;
                    }
                    if header.to_ascii_lowercase().starts_with("content-length:") {
                        length = header.split_once(':').unwrap().1.trim().parse().unwrap();
                    }
                    if header.to_ascii_lowercase().starts_with("authorization:") {
                        assert!(header.contains("SENTINEL_REDIRECT_TOKEN_51AD"));
                        saw_token = true;
                    }
                }
                assert!(saw_token);
                if length != 0 {
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                }
                let mut stream = reader.into_inner();
                let body = if status == "200 OK" { "ok" } else { "" };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                stream.flush().unwrap();
            }
        });
        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let root = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = RegistryHttpClient::with_root_certs(
            &endpoint,
            Arc::new(Credentials),
            RootCerts::new_with_certs(&[root]),
        )
        .unwrap();
        let response = client.metadata("v1/start", false).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        let error = client
            .request(
                "POST",
                "v1/publish",
                None,
                MAX_REGISTRY_METADATA_BYTES,
                false,
            )
            .unwrap_err();
        assert_eq!(
            error.0,
            "HTTPS registry refused a redirect for a state-changing request"
        );
        server.join().unwrap();
    }

    #[test]
    fn credential_tokens_are_redacted_and_validate_header_safety() {
        let token = SecretToken::new("SENTINEL_PRIVATE_BEARER_83A1".into()).unwrap();
        assert!(!format!("{token:?}").contains("SENTINEL_PRIVATE_BEARER_83A1"));
        assert!(SecretToken::new("token with spaces".into()).is_err());
        assert!(SecretToken::new("".into()).is_err());
    }

    #[test]
    fn per_registry_pem_roots_are_bounded_and_require_a_certificate() {
        let der = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let encoded = base64::engine::general_purpose::STANDARD.encode(der);
        let pem = format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n");
        assert!(parse_root_certs(pem.as_bytes()).is_ok());
        assert!(parse_root_certs(b"not a certificate").is_err());
        assert!(parse_root_certs(&vec![b'x'; MAX_REGISTRY_METADATA_BYTES + 1]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn command_credential_provider_reads_secret_from_stdout_without_debugging_it() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "zirk-registry-credential-helper-{}-{nonce}",
            std::process::id()
        ));
        let argv_path = path.with_extension("argv");
        fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '%s' 'SENTINEL_HELPER_TOKEN_42D9'\n",
                argv_path.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions).unwrap();
        let provider = ConfiguredProvider::Command {
            registry_name: "private".into(),
            program: path.clone(),
        };
        let token = provider
            .bearer_token("https://packages.example.test/zirk")
            .unwrap()
            .unwrap();
        assert!(!format!("{token:?}").contains("SENTINEL_HELPER_TOKEN_42D9"));
        let arguments = fs::read_to_string(&argv_path).unwrap();
        assert!(!arguments.contains("SENTINEL_HELPER_TOKEN_42D9"));
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(argv_path);
    }

    #[test]
    fn bounded_https_requests_send_credentials_only_to_pinned_origin_and_redact_failures() {
        use std::io::{BufRead, BufReader, Write};

        struct TestCredentials(String);
        impl CredentialProvider for TestCredentials {
            fn bearer_token(
                &self,
                registry_identity: &str,
            ) -> Result<Option<SecretToken>, ProjectError> {
                assert_eq!(registry_identity, self.0);
                SecretToken::new("SENTINEL_HTTPS_BEARER_9C42".into()).map(Some)
            }
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
        let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
        let server = std::thread::spawn(move || {
            use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
            let server_config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from(certificate.to_vec())],
                        PrivateKeyDer::try_from(private_key.to_vec()).unwrap(),
                    )
                    .unwrap(),
            );
            for expected_path in ["/zirk/v1/ping", "/zirk/v1/fail"] {
                let (socket, _) = listener.accept().unwrap();
                let tls = tokio_rustls::rustls::StreamOwned::new(
                    tokio_rustls::rustls::ServerConnection::new(server_config.clone()).unwrap(),
                    socket,
                );
                let mut reader = BufReader::new(tls);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                assert_eq!(request_line, format!("GET {expected_path} HTTP/1.1\r\n"));
                let mut saw_secret_header = false;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header == "\r\n" {
                        break;
                    }
                    if header.to_ascii_lowercase().starts_with("authorization:") {
                        assert!(header.contains("SENTINEL_HTTPS_BEARER_9C42"));
                        saw_secret_header = true;
                    }
                }
                assert!(saw_secret_header);
                let mut stream = reader.into_inner();
                let (status, body) = if expected_path.ends_with("ping") {
                    ("200 OK", "ok")
                } else {
                    (
                        "503 Service Unavailable",
                        "SENTINEL_HTTPS_BEARER_9C42 server-private-detail",
                    )
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                stream.flush().unwrap();
            }
        });

        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let certificate = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = RegistryHttpClient::with_root_certs(
            &endpoint,
            Arc::new(TestCredentials(endpoint.clone())),
            RootCerts::new_with_certs(&[certificate]),
        )
        .unwrap();
        let response = client.metadata("v1/ping", false).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        let failure = client.metadata("v1/fail", false).unwrap();
        let diagnostic = protocol_error(failure.status, &failure.body).to_string();
        assert!(!diagnostic.contains("SENTINEL_HTTPS_BEARER_9C42"));
        server.join().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn caller_cancellation_interrupts_an_in_flight_tls_body_read() {
        use std::io::{BufRead, BufReader, Write};

        // SIGINT reaches the whole process, so it would also cancel requests
        // made by tests running in parallel. Exercise it in a child process.
        const CHILD_ENV: &str = "ZIRK_TEST_REGISTRY_CANCELLATION_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "registry_http::tests::caller_cancellation_interrupts_an_in_flight_tls_body_read",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (headers_sent_tx, headers_sent_rx) = std::sync::mpsc::channel();
        let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
        let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
        let server = std::thread::spawn(move || {
            use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
            let server_config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from(certificate.to_vec())],
                        PrivateKeyDer::try_from(private_key.to_vec()).unwrap(),
                    )
                    .unwrap(),
            );
            let (socket, _) = listener.accept().unwrap();
            let tls = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(server_config).unwrap(),
                socket,
            );
            let mut reader = BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\npartial"
            )
            .unwrap();
            stream.flush().unwrap();
            headers_sent_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            let _ = stream.write_all(&vec![b'x'; 1017]);
        });

        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let certificate = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = RegistryHttpClient::with_root_certs(
            &endpoint,
            Arc::new(AnonymousCredentialProvider),
            RootCerts::new_with_certs(&[certificate]),
        )
        .unwrap();
        let canceller = std::thread::spawn(move || {
            headers_sent_rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(75));
            // SAFETY: SIGINT is registered by the request before it starts
            // the HTTPS exchange; the handler only sets its atomic flag.
            assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGINT) }, 0);
        });
        let started = Instant::now();
        let error = client.metadata("v1/slow", false).unwrap_err();
        assert_eq!(error.0, "HTTPS registry request cancelled");
        assert!(started.elapsed() < Duration::from_millis(400));
        canceller.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn oversized_https_metadata_response_fails_before_returning_any_body() {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
            let cert = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
            let key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
            let config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from(cert.to_vec())],
                        PrivateKeyDer::try_from(key.to_vec()).unwrap(),
                    )
                    .unwrap(),
            );
            let (socket, _) = listener.accept().unwrap();
            let tls = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                socket,
            );
            let mut reader = BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            let body = vec![b'x'; MAX_REGISTRY_METADATA_BYTES + 1];
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
        });
        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let root = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = RegistryHttpClient::with_root_certs(
            &endpoint,
            Arc::new(AnonymousCredentialProvider),
            RootCerts::new_with_certs(&[root]),
        )
        .unwrap();
        let error = client.metadata("v1/oversized", false).unwrap_err();
        assert_eq!(error.0, "HTTPS registry response exceeds its size limit");
        server.join().unwrap();
    }
}
