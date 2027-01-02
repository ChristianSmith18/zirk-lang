//! Project-scoped persistence for validated compile-time decorator events.
//!
//! The cache stores detached compiler intrinsic events, and of each `program`
//! block its lowered code and its result. It never stores interpreter heap
//! handles, diagnostics, or runtime values.
//!
//! What is read here acts in the name of the package that wrote it. The
//! identity of the project therefore has to contain something that only this
//! user knows. It is the key of what authenticates each file, and is never
//! written: a folder that came from somewhere else is then never read.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sha2_of_processor::{Digest as _, Sha256 as FastSha256};
use zirk_diagnostics::{SourceMap, Span};
use zirk_interpreter::{
    CompileTimeInput, CompileTimeIntrinsicEvent, CompileTimeRecordIdentity, Value,
};
use zirk_ir::{FloatWidth, IntWidth, Module};

const CACHE_SCHEMA_VERSION: u32 = 3;
const CACHE_API_VERSION: &str = "zirk-decorator-compile-time-api-2";
const AGGREGATE_VALUE_SCHEMA: &[u8] = b"zirk-decorator-aggregate\0v1";
const MAX_CACHE_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// The length of what starts a file of kept work.
const TAG_LENGTH: usize = 64;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn aggregate_schema_id() -> &'static str {
    "zirk-decorator-aggregate-v1"
}

/// Immutable, detached value schema used for repeatable wrapper arguments.
/// Map and record ordering is canonicalized during encoding; nominal compiler
/// layout IDs and source locations are deliberately absent.
// Map values enter through the bounded compile-time snapshot path in task 3.2.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
enum CanonicalAggregateValue {
    String(String),
    Char(String),
    Boolean(bool),
    Integer {
        width: String,
        value: String,
    },
    Float {
        width: String,
        value: String,
    },
    Decimal(String),
    Duration(i64),
    Null,
    List(Vec<Self>),
    Map(Vec<(Self, Self)>),
    Tuple(Vec<Self>),
    TypedRecord {
        name: String,
        fields: Vec<(String, Self)>,
    },
}

impl CanonicalAggregateValue {
    fn from_canonical(value: &zirk_sema::CanonicalConst) -> Option<Self> {
        use zirk_sema::ConstValue;
        Some(match &value.value {
            ConstValue::Boolean(value) => Self::Boolean(*value),
            ConstValue::Integer { width, value } => Self::Integer {
                width: int_width_name(*width).into(),
                value: value.to_string(),
            },
            ConstValue::BigUnsigned { width, value } => Self::Integer {
                width: int_width_name(*width).into(),
                value: value.to_string(),
            },
            ConstValue::Decimal { coefficient, scale } => {
                Self::Decimal(format!("{coefficient}e-{scale}"))
            }
            ConstValue::Float { width, bits } => Self::Float {
                width: float_width_name(*width).into(),
                value: format!("{bits:032x}"),
            },
            ConstValue::String(value) => Self::String(value.clone()),
            ConstValue::Char(value) => Self::Char(value.clone()),
            ConstValue::Null => Self::Null,
            ConstValue::Duration(value) => Self::Duration(*value),
            ConstValue::Tuple { elements, .. } => Self::Tuple(
                elements
                    .iter()
                    .map(Self::from_canonical)
                    .collect::<Option<Vec<_>>>()?,
            ),
            ConstValue::List { elements, .. } => Self::List(
                elements
                    .iter()
                    .map(Self::from_canonical)
                    .collect::<Option<Vec<_>>>()?,
            ),
            ConstValue::Map { entries, .. } => Self::Map(
                entries
                    .iter()
                    .map(|(key, value)| {
                        Some((Self::from_canonical(key)?, Self::from_canonical(value)?))
                    })
                    .collect::<Option<Vec<_>>>()?,
            ),
            ConstValue::Aggregate {
                type_identity,
                fields,
            } => {
                let mut fields = fields
                    .iter()
                    .map(|(name, value)| Some((name.clone(), Self::from_canonical(value)?)))
                    .collect::<Option<Vec<_>>>()?;
                fields.sort_by(|left, right| left.0.cmp(&right.0));
                if fields.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return None;
                }
                Self::TypedRecord {
                    name: type_identity.clone(),
                    fields,
                }
            }
            ConstValue::Enum { .. }
            | ConstValue::Date(_)
            | ConstValue::Time(_)
            | ConstValue::DateTime(_)
            | ConstValue::Instant(_)
            | ConstValue::TimeZone { .. }
            | ConstValue::ZonedDateTime { .. }
            | ConstValue::Period { .. } => return None,
        })
    }

    fn from_input(input: &CompileTimeInput) -> Option<Self> {
        Some(match input {
            CompileTimeInput::String(value) => Self::String(value.clone()),
            CompileTimeInput::Sequence(values) => Self::List(
                values
                    .iter()
                    .map(Self::from_input)
                    .collect::<Option<Vec<_>>>()?,
            ),
            CompileTimeInput::Record(values) => Self::Tuple(
                values
                    .iter()
                    .map(Self::from_input)
                    .collect::<Option<Vec<_>>>()?,
            ),
            // Only what a decorator attaches keeps the case of an enum.
            CompileTimeInput::Variant { .. } => return None,
            CompileTimeInput::TypedRecord {
                type_name, fields, ..
            } => {
                let mut fields = fields
                    .iter()
                    .map(|(name, value)| Some((name.clone(), Self::from_input(value)?)))
                    .collect::<Option<Vec<_>>>()?;
                fields.sort_by(|left, right| left.0.cmp(&right.0));
                if fields.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return None;
                }
                Self::TypedRecord {
                    name: type_name.clone(),
                    fields,
                }
            }
            CompileTimeInput::Value(Value::Boolean(value)) => Self::Boolean(*value),
            CompileTimeInput::Value(Value::Int(value)) => {
                let (width, value) =
                    if let Some((width, value)) = Value::Int(*value).as_signed_integer() {
                        (width.as_str(), value.to_string())
                    } else {
                        let (width, value) = Value::Int(*value).as_unsigned_integer()?;
                        (width.as_str(), value.to_string())
                    };
                Self::Integer {
                    width: width.into(),
                    value,
                }
            }
            CompileTimeInput::Value(Value::Float { width, text }) => Self::Float {
                width: width.as_str().into(),
                value: text.clone(),
            },
            CompileTimeInput::Value(Value::Decimal(value)) => Self::Decimal(value.clone()),
            CompileTimeInput::Value(Value::Nullable(None)) => Self::Null,
            CompileTimeInput::Value(Value::Nullable(Some(value))) => {
                return Self::from_input(&CompileTimeInput::Value((**value).clone()));
            }
            // Heap handles, capabilities, undefined, and non-value sentinels
            // cannot become portable decorator configuration.
            CompileTimeInput::Value(
                Value::Void | Value::Never | Value::Heap(_) | Value::Undefined,
            ) => return None,
        })
    }

    fn encode(&self, output: &mut Vec<u8>) {
        match self {
            Self::String(value) => {
                output.push(1);
                put_bytes(output, value.as_bytes());
            }
            Self::Char(value) => {
                output.push(11);
                put_bytes(output, value.as_bytes());
            }
            Self::Boolean(value) => {
                output.push(2);
                output.push(u8::from(*value));
            }
            Self::Integer { width, value } => {
                output.push(3);
                put_text(output, width);
                put_text(output, value);
            }
            Self::Float { width, value } => {
                output.push(4);
                put_text(output, width);
                put_text(output, value);
            }
            Self::Decimal(value) => {
                output.push(5);
                put_text(output, value);
            }
            Self::Duration(value) => {
                output.push(12);
                output.extend_from_slice(&value.to_be_bytes());
            }
            Self::Null => output.push(6),
            Self::List(values) => {
                output.push(7);
                put_len(output, values.len());
                for value in values {
                    value.encode(output);
                }
            }
            Self::Map(entries) => {
                let mut encoded = entries
                    .iter()
                    .map(|(key, value)| {
                        let mut key_bytes = Vec::new();
                        key.encode(&mut key_bytes);
                        let mut value_bytes = Vec::new();
                        value.encode(&mut value_bytes);
                        (key_bytes, value_bytes)
                    })
                    .collect::<Vec<_>>();
                encoded.sort();
                output.push(8);
                put_len(output, encoded.len());
                for (key, value) in encoded {
                    put_bytes(output, &key);
                    put_bytes(output, &value);
                }
            }
            Self::Tuple(values) => {
                output.push(9);
                put_len(output, values.len());
                for value in values {
                    value.encode(output);
                }
            }
            Self::TypedRecord { name, fields } => {
                output.push(10);
                put_text(output, name);
                put_len(output, fields.len());
                for (name, value) in fields {
                    put_text(output, name);
                    value.encode(output);
                }
            }
        }
    }

    fn canonical_bytes(&self) -> Vec<u8> {
        let mut output = AGGREGATE_VALUE_SCHEMA.to_vec();
        self.encode(&mut output);
        output
    }
}

pub(crate) fn canonical_aggregate_bytes(input: &CompileTimeInput) -> Option<Vec<u8>> {
    Some(CanonicalAggregateValue::from_input(input)?.canonical_bytes())
}

pub(crate) fn canonical_aggregate_digest(input: &CompileTimeInput) -> Option<String> {
    Some(digest(&canonical_aggregate_bytes(input)?))
}

pub(crate) fn canonical_constant_bytes(value: &zirk_sema::CanonicalConst) -> Option<Vec<u8>> {
    Some(CanonicalAggregateValue::from_canonical(value)?.canonical_bytes())
}

fn put_len(output: &mut Vec<u8>, length: usize) {
    output.extend_from_slice(&(length as u64).to_be_bytes());
}
fn put_bytes(output: &mut Vec<u8>, bytes: &[u8]) {
    put_len(output, bytes.len());
    output.extend_from_slice(bytes);
}
fn put_text(output: &mut Vec<u8>, value: &str) {
    put_bytes(output, value.as_bytes());
}

fn int_width_name(width: zirk_sema::IntWidth) -> &'static str {
    use zirk_sema::IntWidth as S;
    match width {
        S::I8 => "Int8",
        S::I16 => "Int16",
        S::I32 => "Int32",
        S::I64 => "Int64",
        S::I128 => "Int128",
        S::U8 => "UInt8",
        S::U16 => "UInt16",
        S::U32 => "UInt32",
        S::U64 => "UInt64",
        S::U128 => "UInt128",
    }
}

fn float_width_name(width: zirk_sema::FloatWidth) -> &'static str {
    use zirk_sema::FloatWidth as S;
    match width {
        S::F16 => "Float16",
        S::F32 => "Float32",
        S::F64 => "Float64",
        S::F128 => "Float128",
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecoratorCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub executions: u64,
    pub invalidated_entries: u64,
}

/// A cache stays private to one project identity for one complete expansion.
/// Writes are staged until the coordinator confirms that the entire program
/// was validated successfully.
pub(crate) struct DecoratorExpansionCache {
    root: PathBuf,
    project_identity: String,
    pending: BTreeMap<String, (String, Vec<CachedEvent>)>,
    /// What is kept as it is: its bytes, by slot and key.
    pending_work: BTreeMap<String, (String, Vec<u8>)>,
    /// Lowered code that is being read while something else is done.
    early: BTreeMap<String, JoinHandle<Option<ReadCode>>>,
    stats: DecoratorCacheStats,
}

impl DecoratorExpansionCache {
    pub(crate) fn new(root: impl Into<PathBuf>, project_identity: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            project_identity: project_identity.into(),
            pending: BTreeMap::new(),
            pending_work: BTreeMap::new(),
            early: BTreeMap::new(),
            stats: DecoratorCacheStats::default(),
        }
    }

    pub(crate) fn read(
        &mut self,
        slot: &str,
        key: &str,
        sources: &SourceMap,
    ) -> Option<Vec<CompileTimeIntrinsicEvent>> {
        let path = self.entry_path(slot);
        if fs::metadata(&path)
            .map(|metadata| metadata.len() > MAX_CACHE_ENTRY_BYTES)
            .unwrap_or(false)
        {
            self.stats.misses += 1;
            self.stats.invalidated_entries += 1;
            return None;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.stats.misses += 1;
                return None;
            }
            Err(_) => {
                self.stats.misses += 1;
                self.stats.invalidated_entries += 1;
                return None;
            }
        };
        let Ok(document) = serde_json::from_slice::<CacheDocument>(&bytes) else {
            self.stats.misses += 1;
            self.stats.invalidated_entries += 1;
            return None;
        };
        let Ok(encoded_events) = serde_json::to_vec(&document.events) else {
            self.stats.misses += 1;
            self.stats.invalidated_entries += 1;
            return None;
        };
        if document.schema != CACHE_SCHEMA_VERSION
            || document.api != CACHE_API_VERSION
            || document.slot != slot
            || document.key != key
            || !self.is_ours(&document.checksum, slot, key, &encoded_events)
        {
            self.stats.misses += 1;
            self.stats.invalidated_entries += 1;
            return None;
        }
        let Some(events) = document
            .events
            .iter()
            .map(|event| event.decode(sources))
            .collect::<Option<Vec<_>>>()
        else {
            self.stats.misses += 1;
            self.stats.invalidated_entries += 1;
            return None;
        };
        self.stats.hits += 1;
        Some(events)
    }

    pub(crate) fn record(
        &mut self,
        slot: String,
        key: String,
        events: &[CompileTimeIntrinsicEvent],
        sources: &SourceMap,
    ) {
        self.stats.executions += 1;
        let Some(events) = events
            .iter()
            .map(|event| CachedEvent::encode(event, sources))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        self.pending.insert(slot, (key, events));
    }

    /// What `keep` left for this slot, if it was for the same key.
    pub(crate) fn kept<T: serde::de::DeserializeOwned>(&self, slot: &str, key: &str) -> Option<T> {
        let bytes = read_work(&self.work_path(slot))?;
        serde_json::from_slice(self.content_of(&bytes, slot, key)?).ok()
    }

    /// Starts to read the lowered code of a slot, which takes a while. Whether
    /// it is the one that is wanted is known only later, in `kept_code`.
    pub(crate) fn read_code_early(&mut self, slot: &str) {
        let path = self.work_path(slot);
        let reading = std::thread::Builder::new().spawn(move || {
            let bytes = read_work(&path)?;
            let module = serde_json::from_slice(bytes.get(TAG_LENGTH..)?).ok()?;
            Some((bytes, module))
        });
        if let Ok(reading) = reading {
            self.early.insert(slot.to_owned(), reading);
        }
    }

    pub(crate) fn kept_code(&mut self, slot: &str, key: &str) -> Option<Module> {
        let Some(reading) = self.early.remove(slot) else {
            return self.kept(slot, key);
        };
        let (bytes, module) = reading.join().ok()??;
        self.content_of(&bytes, slot, key).map(|_| module)
    }

    /// What `bytes` has, if it was kept here with that key.
    fn content_of<'a>(&self, bytes: &'a [u8], slot: &str, key: &str) -> Option<&'a [u8]> {
        let (tag, content) = bytes.split_at_checked(TAG_LENGTH)?;
        self.is_ours(std::str::from_utf8(tag).ok()?, slot, key, content)
            .then_some(content)
    }

    /// Keeps a value until something else is kept in the same slot.
    pub(crate) fn keep(&mut self, slot: &str, key: &str, value: &impl Serialize) {
        if let Ok(bytes) = serde_json::to_vec(value) {
            (self.pending_work).insert(slot.to_owned(), (key.to_owned(), bytes));
        }
    }

    /// The result of a block, which has no handles of the interpreter.
    pub(crate) fn kept_values(&self, slot: &str, key: &str) -> Option<Vec<CompileTimeInput>> {
        let values = self.kept::<Vec<CachedInput>>(slot, key)?;
        values.iter().map(CachedInput::decode).collect()
    }

    pub(crate) fn keep_values(&mut self, slot: &str, key: &str, values: &[CompileTimeInput]) {
        let values = values.iter().map(CachedInput::encode);
        if let Some(values) = values.collect::<Option<Vec<_>>>() {
            self.keep(slot, key, &values);
        }
    }

    /// What only who knows the identity of the project can write for a content.
    fn tag(&self, slot: &str, key: &str, content: &[u8]) -> String {
        let tag = self.authenticated(slot, key, content).finalize();
        (tag.into_bytes().iter().map(|byte| format!("{byte:02x}"))).collect()
    }

    fn is_ours(&self, tag: &str, slot: &str, key: &str, content: &[u8]) -> bool {
        let bytes = (0..tag.len()).step_by(2).map(|at| {
            let pair = tag.get(at..at + 2)?;
            u8::from_str_radix(pair, 16).ok()
        });
        bytes.collect::<Option<Vec<_>>>().is_some_and(|tag| {
            let of_content = self.authenticated(slot, key, content);
            of_content.verify_slice(&tag).is_ok()
        })
    }

    fn authenticated(&self, slot: &str, key: &str, content: &[u8]) -> Hmac<Sha256> {
        let mut tag = Hmac::<Sha256>::new_from_slice(self.project_identity.as_bytes())
            .expect("a key of any length is accepted");
        // The content can be of some megabytes.
        let content = FastSha256::digest(content);
        for part in [slot.as_bytes(), key.as_bytes(), content.as_slice()] {
            tag.update(&(part.len() as u64).to_le_bytes());
            tag.update(part);
        }
        tag
    }

    fn work_path(&self, slot: &str) -> PathBuf {
        self.root
            .join(format!("{}.work", slot_from_parts(&[slot.to_owned()])))
    }

    pub(crate) fn note_execution(&mut self) {
        self.stats.executions += 1;
    }

    pub(crate) fn stats(&self) -> DecoratorCacheStats {
        self.stats
    }

    pub(crate) fn project_identity(&self) -> &str {
        &self.project_identity
    }

    /// Persist staged entries only after ordinary semantic rechecking has
    /// succeeded. A cancelled or failed expansion simply drops this object.
    pub(crate) fn commit(self) {
        for (slot, (key, events)) in &self.pending {
            let Ok(encoded_events) = serde_json::to_vec(&events) else {
                continue;
            };
            let document = CacheDocument {
                schema: CACHE_SCHEMA_VERSION,
                api: CACHE_API_VERSION.into(),
                slot: slot.clone(),
                key: key.clone(),
                checksum: self.tag(slot, key, &encoded_events),
                events: events.clone(),
            };
            let Ok(bytes) = serde_json::to_vec(&document) else {
                continue;
            };
            let _ = atomic_write(&self.root, &self.entry_path(slot), &bytes);
        }
        for (slot, (key, content)) in &self.pending_work {
            let bytes = [self.tag(slot, key, content).as_bytes(), content].concat();
            let _ = atomic_write(&self.root, &self.work_path(slot), &bytes);
        }
    }

    fn entry_path(&self, slot: &str) -> PathBuf {
        self.root.join(format!("{slot}.json"))
    }
}

/// The bytes of a file, and the code in them.
type ReadCode = (Vec<u8>, Module);

fn read_work(path: &Path) -> Option<Vec<u8>> {
    let is_small = fs::metadata(path).ok()?.len() <= MAX_CACHE_ENTRY_BYTES;
    is_small.then(|| fs::read(path).ok())?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheDocument {
    schema: u32,
    api: String,
    slot: String,
    key: String,
    /// Made with the identity of the project, which is never written.
    checksum: String,
    events: Vec<CachedEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEvent {
    operation: String,
    arguments: Vec<CachedInput>,
    argument_fingerprints: Vec<Option<String>>,
    span: CachedSpan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSpan {
    file: String,
    start: u32,
    end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
enum CachedInput {
    String(String),
    Sequence(Vec<CachedInput>),
    Record(Vec<CachedInput>),
    Variant {
        index: u32,
        fields: Vec<CachedInput>,
    },
    TypedRecord {
        identity_kind: String,
        identity: u32,
        type_name: String,
        field_types: Vec<(String, String)>,
        fields: Vec<(String, CachedInput)>,
    },
    Void,
    Never,
    Int {
        width: String,
        value: String,
    },
    Float {
        width: String,
        text: String,
    },
    Decimal(String),
    Boolean(bool),
    Nullable(Option<Box<CachedInput>>),
    Undefined,
}

impl CachedEvent {
    fn encode(event: &CompileTimeIntrinsicEvent, sources: &SourceMap) -> Option<Self> {
        Some(Self {
            operation: event.operation.clone(),
            arguments: event
                .arguments
                .iter()
                .map(CachedInput::encode)
                .collect::<Option<Vec<_>>>()?,
            argument_fingerprints: event
                .arguments
                .iter()
                .map(canonical_aggregate_digest)
                .collect(),
            span: CachedSpan::encode(event.span, sources),
        })
    }

    fn decode(&self, sources: &SourceMap) -> Option<CompileTimeIntrinsicEvent> {
        let arguments = self
            .arguments
            .iter()
            .map(|value| value.decode())
            .collect::<Option<Vec<_>>>()?;
        if arguments.len() != self.argument_fingerprints.len()
            || arguments
                .iter()
                .map(canonical_aggregate_digest)
                .ne(self.argument_fingerprints.iter().cloned())
        {
            return None;
        }
        Some(CompileTimeIntrinsicEvent {
            operation: self.operation.clone(),
            arguments,
            span: self.span.decode(sources)?,
        })
    }
}

impl CachedSpan {
    fn encode(span: Span, sources: &SourceMap) -> Self {
        Self {
            file: sources.file(span.file).name().to_owned(),
            start: span.start,
            end: span.end,
        }
    }

    fn decode(&self, sources: &SourceMap) -> Option<Span> {
        Some(Span::in_file(
            sources.find(&self.file)?,
            self.start,
            self.end,
        ))
    }
}

impl CachedInput {
    fn encode(input: &CompileTimeInput) -> Option<Self> {
        Some(match input {
            CompileTimeInput::String(value) => Self::String(value.clone()),
            CompileTimeInput::Sequence(values) => Self::Sequence(
                values
                    .iter()
                    .map(Self::encode)
                    .collect::<Option<Vec<_>>>()?,
            ),
            CompileTimeInput::Record(values) => Self::Record(
                values
                    .iter()
                    .map(Self::encode)
                    .collect::<Option<Vec<_>>>()?,
            ),
            CompileTimeInput::Variant { index, fields } => Self::Variant {
                index: *index,
                fields: fields.iter().map(Self::encode).collect::<Option<_>>()?,
            },
            CompileTimeInput::TypedRecord {
                identity,
                type_name,
                field_types,
                fields,
            } => {
                let (identity_kind, identity) = match identity {
                    CompileTimeRecordIdentity::Object(identity) => ("object", *identity),
                    CompileTimeRecordIdentity::Value(identity) => ("value", *identity),
                };
                Self::TypedRecord {
                    identity_kind: identity_kind.into(),
                    identity,
                    type_name: type_name.clone(),
                    field_types: field_types.clone(),
                    fields: fields
                        .iter()
                        .map(|(name, value)| Some((name.clone(), Self::encode(value)?)))
                        .collect::<Option<Vec<_>>>()?,
                }
            }
            CompileTimeInput::Value(value) => return Self::encode_value(value),
        })
    }

    fn encode_value(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Void => Self::Void,
            Value::Never => Self::Never,
            Value::Int(value) => {
                let width = if let Some((width, signed)) = Value::Int(*value).as_signed_integer() {
                    (width.as_str(), signed.to_string())
                } else {
                    let (width, unsigned) = Value::Int(*value).as_unsigned_integer()?;
                    (width.as_str(), unsigned.to_string())
                };
                Self::Int {
                    width: width.0.into(),
                    value: width.1,
                }
            }
            Value::Float { width, text } => Self::Float {
                width: width.as_str().into(),
                text: text.clone(),
            },
            Value::Decimal(value) => Self::Decimal(value.clone()),
            Value::Boolean(value) => Self::Boolean(*value),
            Value::Nullable(value) => Self::Nullable(match value.as_deref() {
                Some(value) => Some(Box::new(Self::encode_value(value)?)),
                None => None,
            }),
            Value::Heap(_) => return None,
            Value::Undefined => Self::Undefined,
        })
    }

    fn decode(&self) -> Option<CompileTimeInput> {
        Some(match self {
            Self::String(value) => CompileTimeInput::String(value.clone()),
            Self::Sequence(values) => CompileTimeInput::Sequence(
                values
                    .iter()
                    .map(Self::decode)
                    .collect::<Option<Vec<_>>>()?,
            ),
            Self::Record(values) => CompileTimeInput::Record(
                values
                    .iter()
                    .map(Self::decode)
                    .collect::<Option<Vec<_>>>()?,
            ),
            Self::Variant { index, fields } => CompileTimeInput::Variant {
                index: *index,
                fields: fields.iter().map(Self::decode).collect::<Option<_>>()?,
            },
            Self::TypedRecord {
                identity_kind,
                identity,
                type_name,
                field_types,
                fields,
            } => CompileTimeInput::TypedRecord {
                identity: match identity_kind.as_str() {
                    "object" => CompileTimeRecordIdentity::Object(*identity),
                    "value" => CompileTimeRecordIdentity::Value(*identity),
                    _ => return None,
                },
                type_name: type_name.clone(),
                field_types: field_types.clone(),
                fields: fields
                    .iter()
                    .map(|(name, value)| Some((name.clone(), value.decode()?)))
                    .collect::<Option<Vec<_>>>()?,
            },
            Self::Void => CompileTimeInput::Value(Value::Void),
            Self::Never => CompileTimeInput::Value(Value::Never),
            Self::Int { width, value } => {
                let width = parse_int_width(width)?;
                let value = value.parse::<i128>().ok()?;
                CompileTimeInput::Value(Value::integer(value, width).ok()?)
            }
            Self::Float { width, text } => CompileTimeInput::Value(Value::Float {
                width: parse_float_width(width)?,
                text: text.clone(),
            }),
            Self::Decimal(value) => CompileTimeInput::Value(Value::Decimal(value.clone())),
            Self::Boolean(value) => CompileTimeInput::Value(Value::Boolean(*value)),
            Self::Nullable(value) => {
                CompileTimeInput::Value(Value::Nullable(match value.as_deref() {
                    Some(value) => match value.decode()? {
                        CompileTimeInput::Value(value) => Some(Box::new(value)),
                        _ => return None,
                    },
                    None => None,
                }))
            }
            Self::Undefined => CompileTimeInput::Value(Value::Undefined),
        })
    }
}

fn parse_int_width(value: &str) -> Option<IntWidth> {
    Some(match value {
        "Int8" => IntWidth::I8,
        "Int16" => IntWidth::I16,
        "Int32" => IntWidth::I32,
        "Int64" => IntWidth::I64,
        "Int128" => IntWidth::I128,
        "UInt8" => IntWidth::U8,
        "UInt16" => IntWidth::U16,
        "UInt32" => IntWidth::U32,
        "UInt64" => IntWidth::U64,
        "UInt128" => IntWidth::U128,
        _ => return None,
    })
}

fn parse_float_width(value: &str) -> Option<FloatWidth> {
    Some(match value {
        "Float16" => FloatWidth::F16,
        "Float32" => FloatWidth::F32,
        "Float64" => FloatWidth::F64,
        "Float128" => FloatWidth::F128,
        _ => return None,
    })
}

fn digest(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn key_from_parts(parts: &[String]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let bytes = hash.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A key of values that are hashed as they are written.
#[derive(Default)]
pub(crate) struct KeyOf(FastSha256);

impl KeyOf {
    /// Adds a value. Returns `None` when it cannot be written.
    pub(crate) fn add(&mut self, value: &impl Serialize) -> Option<()> {
        // At once: a value is written in pieces of a few bytes.
        self.0.update(serde_json::to_vec(value).ok()?);
        // No JSON has this byte, so two values are never the same as one.
        self.0.update([0]);
        Some(())
    }

    pub(crate) fn add_values(&mut self, values: &[CompileTimeInput]) -> Option<()> {
        let values = values.iter().map(CachedInput::encode);
        self.add(&values.collect::<Option<Vec<_>>>()?)
    }

    pub(crate) fn finish(self) -> String {
        (self.0.finalize().iter().map(|byte| format!("{byte:02x}"))).collect()
    }
}

pub(crate) fn slot_from_parts(parts: &[String]) -> String {
    key_from_parts(parts)
}

fn atomic_write(root: &Path, destination: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = root.join(format!(
        ".decorator-cache-{}-{sequence}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(bytes)?;
    // It does not wait for the disk: what a loss of power cuts is not accepted
    // later, and is made again.
    drop(file);
    match fs::rename(&temporary, destination) {
        Ok(()) => Ok(()),
        Err(_error) if destination.exists() => {
            // Windows does not replace an existing destination with rename.
            // A brief miss is safe: readers still see only complete files.
            if let Err(error) = fs::remove_file(destination) {
                let _ = fs::remove_file(&temporary);
                return Err(error);
            }
            match fs::rename(&temporary, destination) {
                Ok(()) => Ok(()),
                Err(error) => {
                    let _ = fs::remove_file(&temporary);
                    Err(error)
                }
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use zirk_diagnostics::{SourceFile, SourceMap};

    use super::*;

    #[test]
    fn aggregate_encoding_is_versioned_and_independent_of_map_and_field_order() {
        let map_a = CanonicalAggregateValue::Map(vec![
            (
                CanonicalAggregateValue::String("z".into()),
                CanonicalAggregateValue::Boolean(false),
            ),
            (
                CanonicalAggregateValue::String("a".into()),
                CanonicalAggregateValue::Boolean(true),
            ),
        ]);
        let map_b = CanonicalAggregateValue::Map(vec![
            (
                CanonicalAggregateValue::String("a".into()),
                CanonicalAggregateValue::Boolean(true),
            ),
            (
                CanonicalAggregateValue::String("z".into()),
                CanonicalAggregateValue::Boolean(false),
            ),
        ]);
        assert_eq!(map_a.canonical_bytes(), map_b.canonical_bytes());

        let record_a = CompileTimeInput::TypedRecord {
            identity: CompileTimeRecordIdentity::Value(5),
            type_name: "Options".into(),
            field_types: vec![
                ("timeout".into(), "Int32".into()),
                ("enabled".into(), "Boolean".into()),
            ],
            fields: vec![
                (
                    "timeout".into(),
                    CompileTimeInput::Value(Value::integer(5, IntWidth::I32).unwrap()),
                ),
                (
                    "enabled".into(),
                    CompileTimeInput::Value(Value::Boolean(true)),
                ),
            ],
        };
        let record_b = CompileTimeInput::TypedRecord {
            identity: CompileTimeRecordIdentity::Value(1),
            type_name: "Options".into(),
            field_types: vec![
                ("enabled".into(), "Boolean".into()),
                ("timeout".into(), "Int32".into()),
            ],
            fields: vec![
                (
                    "enabled".into(),
                    CompileTimeInput::Value(Value::Boolean(true)),
                ),
                (
                    "timeout".into(),
                    CompileTimeInput::Value(Value::integer(5, IntWidth::I32).unwrap()),
                ),
            ],
        };
        let bytes_a = canonical_aggregate_bytes(&record_a).unwrap();
        let bytes_b = canonical_aggregate_bytes(&record_b).unwrap();
        assert_eq!(bytes_a, bytes_b);
        assert!(bytes_a.starts_with(AGGREGATE_VALUE_SCHEMA));
        assert_eq!(digest(&bytes_a), digest(&bytes_b));
    }

    #[test]
    fn canonical_map_constants_hash_independently_of_source_insertion_order() {
        use zirk_sema::{CanonicalConst, ConstValue};
        let string = |value: &str| CanonicalConst {
            type_identity: "String".into(),
            value: ConstValue::String(value.into()),
        };
        let integer = |value| CanonicalConst {
            type_identity: "Int32".into(),
            value: ConstValue::Integer {
                width: zirk_sema::IntWidth::I32,
                value,
            },
        };
        let map = |entries| CanonicalConst {
            type_identity: "Map<String, Int32>".into(),
            value: ConstValue::Map {
                key_type: "String".into(),
                value_type: "Int32".into(),
                entries,
            },
        };
        let a = map(vec![(string("z"), integer(9)), (string("a"), integer(1))]);
        let b = map(vec![(string("a"), integer(1)), (string("z"), integer(9))]);
        let bytes_a = canonical_constant_bytes(&a).unwrap();
        let bytes_b = canonical_constant_bytes(&b).unwrap();
        assert_eq!(bytes_a, bytes_b);
        assert_eq!(digest(&bytes_a), digest(&bytes_b));
    }

    #[test]
    fn aggregate_encoding_excludes_checkout_paths_and_rejects_runtime_handles() {
        let input = CompileTimeInput::TypedRecord {
            identity: CompileTimeRecordIdentity::Object(987),
            type_name: "Options".into(),
            field_types: vec![("name".into(), "String".into())],
            fields: vec![("name".into(), CompileTimeInput::String("demo".into()))],
        };
        let other_layout = CompileTimeInput::TypedRecord {
            identity: CompileTimeRecordIdentity::Object(2),
            type_name: "Options".into(),
            field_types: vec![("name".into(), "String".into())],
            fields: vec![("name".into(), CompileTimeInput::String("demo".into()))],
        };
        assert_eq!(
            canonical_aggregate_bytes(&input),
            canonical_aggregate_bytes(&other_layout)
        );
        assert_eq!(
            canonical_aggregate_digest(&input),
            canonical_aggregate_digest(&other_layout)
        );
        assert!(canonical_aggregate_bytes(&CompileTimeInput::Value(Value::Undefined)).is_none());
    }

    fn temp_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("zirk-decorator-cache-{label}-{nanos}"))
    }

    #[test]
    fn event_round_trips_with_source_names_instead_of_file_ids() {
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new("src/main.zrk", "x"));
        let event = CompileTimeIntrinsicEvent {
            operation: "builder.add_member".into(),
            arguments: vec![CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Value(9),
                type_name: "FieldDescriptor".into(),
                field_types: vec![("name".into(), "String".into())],
                fields: vec![("name".into(), CompileTimeInput::String("id".into()))],
            }],
            span: Span::in_file(file, 0, 1),
        };
        let encoded = CachedEvent::encode(&event, &sources).unwrap();

        let mut reordered = SourceMap::new();
        reordered.add(SourceFile::new("other.zrk", ""));
        let moved_file = reordered.add(SourceFile::new("src/main.zrk", "x"));
        let decoded = encoded.decode(&reordered).unwrap();
        assert_eq!(decoded.operation, event.operation);
        assert_eq!(decoded.arguments, event.arguments);
        assert_eq!(decoded.span, Span::in_file(moved_file, 0, 1));
    }

    #[test]
    fn corrupt_and_wrong_project_entries_are_misses() {
        let root = temp_path("invalid");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("slot.json"), b"{}").unwrap();
        let sources = SourceMap::new();
        let mut cache = DecoratorExpansionCache::new(&root, "/project-a");
        assert!(cache.read("slot", "key", &sources).is_none());
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().invalidated_entries, 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn kept_work_is_only_read_by_its_project_and_for_its_key() {
        let root = temp_path("work");
        let mut cache = DecoratorExpansionCache::new(&root, "the key of a");
        cache.keep("code", "one", &vec![1, 2]);
        let values = [CompileTimeInput::String("text".into())];
        cache.keep_values("result", "one", &values);
        cache.commit();

        let cache = DecoratorExpansionCache::new(&root, "the key of a");
        assert_eq!(cache.kept::<Vec<i32>>("code", "one"), Some(vec![1, 2]));
        assert_eq!(cache.kept_values("result", "one"), Some(values.to_vec()));
        assert_eq!(cache.kept::<Vec<i32>>("code", "two"), None);
        let other = DecoratorExpansionCache::new(&root, "the key of b");
        assert_eq!(other.kept::<Vec<i32>>("code", "one"), None);

        // Neither the key of the project nor a changed content is accepted.
        let path = cache.work_path("code");
        let mut written = fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&written).contains("the key of a"));
        *written.last_mut().unwrap() = b'}';
        fs::write(&path, &written).unwrap();
        assert_eq!(cache.kept::<Vec<i32>>("code", "one"), None);
        // One slot is not another.
        fs::copy(cache.work_path("result"), &path).unwrap();
        assert_eq!(cache.kept::<Vec<String>>("code", "one"), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_commit_is_readable_and_keeps_project_identity() {
        let root = temp_path("roundtrip");
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new("main.zrk", "x"));
        let event = CompileTimeIntrinsicEvent {
            operation: "target.note".into(),
            arguments: vec![CompileTimeInput::String("hello".into())],
            span: Span::in_file(file, 0, 1),
        };
        let mut cache = DecoratorExpansionCache::new(&root, "/project-a");
        cache.record(
            "slot".into(),
            "key".into(),
            std::slice::from_ref(&event),
            &sources,
        );
        cache.commit();

        let mut reopened = DecoratorExpansionCache::new(&root, "/project-a");
        assert_eq!(reopened.read("slot", "key", &sources), Some(vec![event]));
        let mut other_project = DecoratorExpansionCache::new(&root, "/project-b");
        assert!(other_project.read("slot", "key", &sources).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_atomic_writers_never_publish_partial_json() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::thread;

        let root = temp_path("atomic");
        let destination = root.join("shared.json");
        atomic_write(&root, &destination, br#"{"payload":"initial"}"#).unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let malformed = Arc::new(AtomicBool::new(false));
        let reader_destination = destination.clone();
        let reader_running = running.clone();
        let reader_malformed = malformed.clone();
        let reader = thread::spawn(move || {
            while reader_running.load(Ordering::Relaxed) {
                match fs::read(&reader_destination) {
                    Ok(bytes) => {
                        if serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
                            reader_malformed.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        reader_malformed.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        });
        let writers = (0..4)
            .map(|writer| {
                let root = root.clone();
                let destination = destination.clone();
                thread::spawn(move || {
                    for iteration in 0..100 {
                        let value = format!(
                            "{{\"payload\":\"writer-{writer}-iteration-{iteration}-{}\"}}",
                            "x".repeat(256)
                        );
                        let _ = atomic_write(&root, &destination, value.as_bytes());
                    }
                })
            })
            .collect::<Vec<_>>();
        for writer in writers {
            writer.join().unwrap();
        }
        running.store(false, Ordering::Relaxed);
        reader.join().unwrap();
        assert!(!malformed.load(Ordering::Relaxed));
        let _ = fs::remove_dir_all(root);
    }
}
