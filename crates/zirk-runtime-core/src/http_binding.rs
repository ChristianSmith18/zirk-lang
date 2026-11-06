//! Bounded request extraction and scalar conversion for generated HTTP routes.
//!
//! The binding pass is all-or-error: callers invoke their generated handler
//! only after `bind_request` has produced every declared argument.

use crate::http_form::{FormError, parse_form};

pub const MAX_BINDING_QUERY_BYTES: usize = 16 * 1024;
pub const MAX_BINDING_QUERY_FIELDS: usize = 128;
pub const MAX_BINDING_COOKIE_BYTES: usize = 8 * 1024;
pub const MAX_BINDING_VALUE_BYTES: usize = 8 * 1024;
pub const MAX_BINDING_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingSource {
    Path,
    Query,
    Header,
    Cookie,
    JsonBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarType {
    String,
    Boolean,
    Signed { bits: u8 },
    Unsigned { bits: u8 },
    Float32,
    Float64,
    Json,
    Aggregate,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScalarValue {
    String(String),
    Boolean(bool),
    Signed(i128),
    Unsigned(u128),
    Float(f64),
    Json(serde_json::Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validator {
    Required,
    NonEmpty,
    Min(i128),
    Max(i128),
    MinLength(usize),
    MaxLength(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingSpec {
    pub parameter: String,
    pub source: BindingSource,
    pub key: Option<String>,
    pub scalar_type: ScalarType,
    pub required: bool,
    pub default: Option<String>,
    pub validators: Vec<Validator>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestInput<'a> {
    pub path: &'a [(&'a str, &'a str)],
    pub query: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingErrorKind {
    Missing,
    Duplicate,
    TooLarge,
    Malformed,
    Unsupported,
    UnsupportedMediaType,
    InvalidValue,
}

impl BindingErrorKind {
    /// Maps safe binding errors to stable client response status codes.
    pub const fn status_code(self) -> u16 {
        match self {
            Self::TooLarge => 413,
            Self::Unsupported | Self::UnsupportedMediaType => 415,
            Self::Missing | Self::Duplicate | Self::Malformed | Self::InvalidValue => 400,
        }
    }
}

/// Publicly safe binding failure. It contains only the parameter label and a
/// stable category; raw client values are never included in diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingError {
    pub parameter: String,
    pub kind: BindingErrorKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoundArgument {
    pub parameter: String,
    pub value: Option<ScalarValue>,
}

/// Extracts, converts, and validates every argument before returning any of
/// them to the caller. Unsupported aggregate and dependency conversions fail
/// closed until the generated typed adapters supply their specialized path.
pub fn bind_request(
    specs: &[BindingSpec],
    input: &RequestInput<'_>,
) -> Result<Vec<BoundArgument>, BindingError> {
    let query = parse_query(input.query)?;
    let cookies = parse_cookies(input.headers)?;
    let mut output = Vec::with_capacity(specs.len());
    for spec in specs {
        let key = spec.key.as_deref().unwrap_or(spec.parameter.as_str());
        let raw = match spec.source {
            BindingSource::Path => {
                unique_value(input.path.iter().copied().filter(|(name, _)| *name == key))
                    .map_err(|error| with_parameter(error, spec))?
            }
            BindingSource::Query => unique_value(
                query
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .filter(|(name, _)| *name == key),
            )
            .map_err(|error| with_parameter(error, spec))?,
            BindingSource::Header => unique_value(
                input
                    .headers
                    .iter()
                    .copied()
                    .filter(|(name, _)| name.eq_ignore_ascii_case(key)),
            )
            .map_err(|error| with_parameter(error, spec))?,
            BindingSource::Cookie => unique_value(
                cookies
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .filter(|(name, _)| *name == key),
            )
            .map_err(|error| with_parameter(error, spec))?,
            BindingSource::JsonBody => {
                if input.body.len() > MAX_BINDING_BODY_BYTES {
                    return Err(error(spec, BindingErrorKind::TooLarge));
                }
                if input.body.is_empty() {
                    None
                } else {
                    let content_types = input
                        .headers
                        .iter()
                        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                        .map(|(_, value)| *value)
                        .collect::<Vec<_>>();
                    if content_types.len() != 1
                        || !is_json_media_type(content_types.first().copied().unwrap_or_default())
                    {
                        return Err(error(spec, BindingErrorKind::UnsupportedMediaType));
                    }
                    let text = std::str::from_utf8(input.body)
                        .map_err(|_| error(spec, BindingErrorKind::Malformed))?;
                    let json: serde_json::Value = serde_json::from_str(text)
                        .map_err(|_| error(spec, BindingErrorKind::Malformed))?;
                    let value = convert_json(spec, json)?;
                    validate(spec, &value)?;
                    output.push(BoundArgument {
                        parameter: spec.parameter.clone(),
                        value: Some(value),
                    });
                    continue;
                }
            }
        };
        let Some(raw) = raw else {
            if let Some(default) = spec.default.as_deref() {
                let value = convert_text(spec, default)?;
                validate(spec, &value)?;
                output.push(BoundArgument {
                    parameter: spec.parameter.clone(),
                    value: Some(value),
                });
            } else if spec.required || spec.validators.contains(&Validator::Required) {
                return Err(error(spec, BindingErrorKind::Missing));
            } else {
                output.push(BoundArgument {
                    parameter: spec.parameter.clone(),
                    value: None,
                });
            }
            continue;
        };
        if raw.len() > MAX_BINDING_VALUE_BYTES {
            return Err(error(spec, BindingErrorKind::TooLarge));
        }
        let value = convert_text(spec, raw)?;
        validate(spec, &value)?;
        output.push(BoundArgument {
            parameter: spec.parameter.clone(),
            value: Some(value),
        });
    }
    Ok(output)
}

/// Calls the handler only after the full binding plan succeeds.
pub fn bind_then<T>(
    specs: &[BindingSpec],
    input: &RequestInput<'_>,
    handler: impl FnOnce(Vec<BoundArgument>) -> T,
) -> Result<T, BindingError> {
    bind_request(specs, input).map(handler)
}

fn parse_query(query: &str) -> Result<Vec<(String, String)>, BindingError> {
    if query.len() > MAX_BINDING_QUERY_BYTES {
        return Err(BindingError {
            parameter: String::new(),
            kind: BindingErrorKind::TooLarge,
        });
    }
    let fields = parse_form(query.as_bytes()).map_err(|error| BindingError {
        parameter: String::new(),
        kind: match error {
            FormError::BodyTooLarge => BindingErrorKind::TooLarge,
            _ => BindingErrorKind::Malformed,
        },
    })?;
    if fields.len() > MAX_BINDING_QUERY_FIELDS {
        return Err(BindingError {
            parameter: String::new(),
            kind: BindingErrorKind::TooLarge,
        });
    }
    Ok(fields)
}

fn parse_cookies(headers: &[(&str, &str)]) -> Result<Vec<(String, String)>, BindingError> {
    let mut cookies = Vec::new();
    let mut bytes = 0usize;
    for (_, header) in headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("cookie"))
    {
        bytes = bytes.saturating_add(header.len());
        if bytes > MAX_BINDING_COOKIE_BYTES {
            return Err(BindingError {
                parameter: String::new(),
                kind: BindingErrorKind::TooLarge,
            });
        }
        for pair in header
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
        {
            let Some((name, value)) = pair.split_once('=') else {
                return Err(BindingError {
                    parameter: String::new(),
                    kind: BindingErrorKind::Malformed,
                });
            };
            if name.is_empty() || name.bytes().any(|b| b <= 0x20 || b == b'=' || b == b';') {
                return Err(BindingError {
                    parameter: String::new(),
                    kind: BindingErrorKind::Malformed,
                });
            }
            cookies.push((name.to_owned(), value.trim().to_owned()));
            if cookies.len() > MAX_BINDING_QUERY_FIELDS {
                return Err(BindingError {
                    parameter: String::new(),
                    kind: BindingErrorKind::TooLarge,
                });
            }
        }
    }
    Ok(cookies)
}

fn unique_value<'a>(
    values: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<Option<&'a str>, BindingError> {
    let mut found = None;
    for (_, value) in values {
        if found.is_some() {
            return Err(BindingError {
                parameter: String::new(),
                kind: BindingErrorKind::Duplicate,
            });
        }
        found = Some(value);
    }
    Ok(found)
}

fn convert_text(spec: &BindingSpec, text: &str) -> Result<ScalarValue, BindingError> {
    let invalid = || error(spec, BindingErrorKind::InvalidValue);
    match spec.scalar_type {
        ScalarType::String => Ok(ScalarValue::String(text.to_owned())),
        ScalarType::Boolean => match text {
            "true" => Ok(ScalarValue::Boolean(true)),
            "false" => Ok(ScalarValue::Boolean(false)),
            _ => Err(invalid()),
        },
        ScalarType::Signed { bits } if (1..=128).contains(&bits) => {
            let value = text.parse::<i128>().map_err(|_| invalid())?;
            let (min, max) = signed_bounds(bits);
            if (min..=max).contains(&value) {
                Ok(ScalarValue::Signed(value))
            } else {
                Err(invalid())
            }
        }
        ScalarType::Unsigned { bits } if (1..=128).contains(&bits) => {
            let value = text.parse::<u128>().map_err(|_| invalid())?;
            if value <= unsigned_max(bits) {
                Ok(ScalarValue::Unsigned(value))
            } else {
                Err(invalid())
            }
        }
        ScalarType::Float32 => parse_float(text, true)
            .map(ScalarValue::Float)
            .ok_or_else(invalid),
        ScalarType::Float64 => parse_float(text, false)
            .map(ScalarValue::Float)
            .ok_or_else(invalid),
        ScalarType::Json => serde_json::from_str(text)
            .map(ScalarValue::Json)
            .map_err(|_| invalid()),
        _ => Err(error(spec, BindingErrorKind::Unsupported)),
    }
}

fn convert_json(spec: &BindingSpec, json: serde_json::Value) -> Result<ScalarValue, BindingError> {
    if spec.scalar_type != ScalarType::Json {
        return Err(error(spec, BindingErrorKind::Unsupported));
    }
    Ok(ScalarValue::Json(json))
}

fn is_json_media_type(content_type: &str) -> bool {
    let Ok(media_type) = content_type.parse::<mime::Mime>() else {
        return false;
    };
    media_type.type_() == mime::APPLICATION
        && (media_type.subtype() == mime::JSON
            || media_type
                .suffix()
                .is_some_and(|suffix| suffix == mime::JSON))
}

fn validate(spec: &BindingSpec, value: &ScalarValue) -> Result<(), BindingError> {
    for validator in &spec.validators {
        let valid = match (*validator, value) {
            (Validator::Required, _) => true,
            (Validator::NonEmpty, ScalarValue::String(value)) => !value.is_empty(),
            (Validator::Min(min), ScalarValue::Signed(value)) => *value >= min,
            (Validator::Max(max), ScalarValue::Signed(value)) => *value <= max,
            (Validator::Min(min), ScalarValue::Unsigned(value)) => *value >= min.max(0) as u128,
            (Validator::Max(max), ScalarValue::Unsigned(value)) => {
                max >= 0 && *value <= max as u128
            }
            (Validator::MinLength(min), ScalarValue::String(value)) => value.chars().count() >= min,
            (Validator::MaxLength(max), ScalarValue::String(value)) => value.chars().count() <= max,
            (Validator::Min(min), ScalarValue::Float(value)) => {
                value.is_finite() && *value >= min as f64
            }
            (Validator::Max(max), ScalarValue::Float(value)) => {
                value.is_finite() && *value <= max as f64
            }
            _ => false,
        };
        if !valid {
            return Err(error(spec, BindingErrorKind::InvalidValue));
        }
    }
    Ok(())
}

fn parse_float(text: &str, single: bool) -> Option<f64> {
    let value = text.parse::<f64>().ok()?;
    if !value.is_finite() || (single && !(value as f32).is_finite()) {
        None
    } else {
        Some(value)
    }
}

fn signed_bounds(bits: u8) -> (i128, i128) {
    if bits == 128 {
        (i128::MIN, i128::MAX)
    } else {
        let magnitude = 1i128 << (bits - 1);
        (-magnitude, magnitude - 1)
    }
}

fn unsigned_max(bits: u8) -> u128 {
    if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    }
}

fn error(spec: &BindingSpec, kind: BindingErrorKind) -> BindingError {
    BindingError {
        parameter: spec.parameter.clone(),
        kind,
    }
}

fn with_parameter(mut error: BindingError, spec: &BindingSpec) -> BindingError {
    error.parameter.clone_from(&spec.parameter);
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn spec(parameter: &str, source: BindingSource, ty: ScalarType, required: bool) -> BindingSpec {
        BindingSpec {
            parameter: parameter.into(),
            source,
            key: None,
            scalar_type: ty,
            required,
            default: None,
            validators: vec![],
        }
    }

    fn input<'a>(
        query: &'a str,
        path: &'a [(&'a str, &'a str)],
        headers: &'a [(&'a str, &'a str)],
        body: &'a [u8],
    ) -> RequestInput<'a> {
        RequestInput {
            path,
            query,
            headers,
            body,
        }
    }

    #[test]
    fn converts_path_query_header_and_cookie_scalars_and_defaults_in_order() {
        let path = [("id", "42")];
        let headers = [("x-active", "true"), ("cookie", "session=abc")];
        let mut specs = vec![spec(
            "id",
            BindingSource::Path,
            ScalarType::Signed { bits: 32 },
            true,
        )];
        let mut page = spec(
            "page",
            BindingSource::Query,
            ScalarType::Unsigned { bits: 16 },
            false,
        );
        page.default = Some("1".into());
        specs.push(page);
        let mut active = spec("active", BindingSource::Header, ScalarType::Boolean, true);
        active.key = Some("x-active".into());
        specs.push(active);
        let mut session = spec("session", BindingSource::Cookie, ScalarType::String, true);
        session.key = Some("session".into());
        specs.push(session);
        let bound = bind_request(&specs, &input("", &path, &headers, b"")).unwrap();
        assert_eq!(bound[0].value, Some(ScalarValue::Signed(42)));
        assert_eq!(bound[1].value, Some(ScalarValue::Unsigned(1)));
        assert_eq!(bound[2].value, Some(ScalarValue::Boolean(true)));
        assert_eq!(bound[3].value, Some(ScalarValue::String("abc".into())));
    }

    #[test]
    fn missing_duplicate_malformed_and_out_of_range_values_are_client_errors() {
        let required = spec(
            "id",
            BindingSource::Query,
            ScalarType::Signed { bits: 8 },
            true,
        );
        assert_eq!(
            bind_request(std::slice::from_ref(&required), &input("", &[], &[], b""))
                .unwrap_err()
                .kind,
            BindingErrorKind::Missing
        );
        assert_eq!(
            bind_request(
                std::slice::from_ref(&required),
                &input("id=1&id=2", &[], &[], b""),
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::Duplicate
        );
        assert_eq!(
            bind_request(
                std::slice::from_ref(&required),
                &input("id=nope", &[], &[], b""),
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::InvalidValue
        );
        assert_eq!(
            bind_request(&[required], &input("id=128", &[], &[], b""))
                .unwrap_err()
                .kind,
            BindingErrorKind::InvalidValue
        );
        assert_eq!(
            bind_request(
                &[spec("ok", BindingSource::Query, ScalarType::String, true)],
                &input("ok=%", &[], &[], b"")
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::Malformed
        );
    }

    #[test]
    fn body_json_is_bounded_and_validated_before_handler_callback() {
        let body_spec = spec("payload", BindingSource::JsonBody, ScalarType::Json, true);
        let headers = [("content-type", "application/json")];
        let invoked = AtomicBool::new(false);
        let result = bind_then(
            std::slice::from_ref(&body_spec),
            &input("", &[], &headers, b"{"),
            |_| {
                invoked.store(true, Ordering::SeqCst);
            },
        );
        assert_eq!(result.unwrap_err().kind, BindingErrorKind::Malformed);
        assert!(!invoked.load(Ordering::SeqCst));
        let too_large = vec![b' '; MAX_BINDING_BODY_BYTES + 1];
        assert_eq!(
            bind_request(&[body_spec], &input("", &[], &headers, &too_large))
                .unwrap_err()
                .kind,
            BindingErrorKind::TooLarge
        );
    }

    #[test]
    fn validates_values_without_echoing_untrusted_text_and_fails_closed_on_unsupported_types() {
        let mut name = spec("name", BindingSource::Query, ScalarType::String, true);
        name.validators = vec![Validator::NonEmpty, Validator::MaxLength(4)];
        assert_eq!(
            bind_request(&[name], &input("name=long-secret", &[], &[], b"")).unwrap_err(),
            BindingError {
                parameter: "name".into(),
                kind: BindingErrorKind::InvalidValue
            }
        );
        let unsupported = spec("items", BindingSource::Query, ScalarType::Aggregate, true);
        assert_eq!(
            bind_request(&[unsupported], &input("items=%5B%5D", &[], &[], b""))
                .unwrap_err()
                .kind,
            BindingErrorKind::Unsupported
        );
    }

    #[test]
    fn json_body_requires_a_json_media_type_and_errors_map_to_bounded_statuses() {
        let body = spec("payload", BindingSource::JsonBody, ScalarType::Json, true);
        assert_eq!(
            bind_request(std::slice::from_ref(&body), &input("", &[], &[], b"{}"))
                .unwrap_err()
                .kind,
            BindingErrorKind::UnsupportedMediaType
        );
        let headers = [("content-type", "application/problem+json; charset=utf-8")];
        assert_eq!(
            bind_request(&[body], &input("", &[], &headers, b"{}"))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(BindingErrorKind::Missing.status_code(), 400);
        assert_eq!(BindingErrorKind::TooLarge.status_code(), 413);
        assert_eq!(BindingErrorKind::UnsupportedMediaType.status_code(), 415);
    }

    #[test]
    fn rejects_duplicate_headers_cookies_and_exceeded_query_or_scalar_bounds() {
        let header = spec("token", BindingSource::Header, ScalarType::String, true);
        assert_eq!(
            bind_request(
                &[header],
                &input("", &[], &[("x-token", "a"), ("x-token", "b")], b"")
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::Missing
        );
        let mut token = spec("token", BindingSource::Header, ScalarType::String, true);
        token.key = Some("x-token".into());
        assert_eq!(
            bind_request(
                &[token],
                &input("", &[], &[("x-token", "a"), ("X-Token", "b")], b"")
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::Duplicate
        );
        let mut session = spec("session", BindingSource::Cookie, ScalarType::String, true);
        session.key = Some("sid".into());
        assert_eq!(
            bind_request(
                &[session],
                &input("", &[], &[("cookie", "sid=a; sid=b")], b"")
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::Duplicate
        );
        let query_spec = spec("q", BindingSource::Query, ScalarType::String, false);
        assert_eq!(
            bind_request(
                &[query_spec],
                &input(&"x".repeat(MAX_BINDING_QUERY_BYTES + 1), &[], &[], b"")
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::TooLarge
        );
        let value_spec = spec("q", BindingSource::Query, ScalarType::String, true);
        assert_eq!(
            bind_request(
                &[value_spec],
                &input(
                    &format!("q={}", "x".repeat(MAX_BINDING_VALUE_BYTES + 1)),
                    &[],
                    &[],
                    b""
                )
            )
            .unwrap_err()
            .kind,
            BindingErrorKind::TooLarge
        );
    }
}
