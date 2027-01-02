//! Data structures of the intermediate representation.
//!
//! The form is decision D2 of the Phase 1 design: **typed three-address code
//! over basic blocks**, with local variables as slots and no SSA of our own.
//!
//! A tree would have been enough for this subset, but bringing loops in
//! Phase 2 would force redoing the representation, and `ZIRK_COMPILER_SPEC.md`
//! section 4 requires preserving enough information for escape analysis,
//! devirtualization and vectorization — all flow analyses, which are awkward
//! over a tree.
//!
//! Promoting slots to registers is delegated to the backend. Our own SSA does
//! not pay off until we have our own optimizations.

use std::collections::HashMap;

use zirk_diagnostics::Span;
use zirk_runtime_core::permission_grant::APPLICATION_REQUESTER;
pub use zirk_sema::SyncKind;

/// Every integer width the IR represents (roadmap Phase 3b) — its own type,
/// not `zirk_sema::IntWidth`, for the same reason `IrType` itself stays
/// independent of `zirk_sema::Type`: this is the boundary a `.zpkg`
/// distributes, and it must not move every time the frontend's own
/// representation changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum IntWidth {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
}

/// An operation of a generated JSON codec: on an indexed document it decodes,
/// or on the writer it encodes with. A `Dynamic` holds either. A node is
/// a `UInt64`: zero is the root, and also means "no such node" in a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum JsonTapeOp {
    /// `(String)`: indexes a document, or gives absence when it is not valid.
    Read,
    /// `(String, limits)`: the same, under the five limits of the program.
    ReadWithLimits,
    /// `(String, String, limited, limits)`: the rows of an array of objects with
    /// the shape of a flat class. It has none when the document is not one. The
    /// operations on a document's nodes take their cells instead.
    ReadRows,
    /// `(Dynamic)`: indexes a value, or gives absence when it is not JSON.
    Index,
    /// `(document, node, String)`: whether the node has the given shape.
    Matches,
    /// `(document, node, String)`: what of the node does not have that shape,
    /// as three lines for each difference.
    Explain,
    /// `(document, node, String)`: the member with the given key.
    Field,
    /// `(document, node)`: the first item of an array.
    Child,
    /// `(document, node)`: the item after this one.
    Next,
    /// `(document, node)`: how many items an array has.
    Length,
    /// `(document, node)`: the number of the node's JSON type.
    Kind,
    /// `(document, node)`: the text of a string or number.
    Text,
    /// `(document, node)`: the key of a member of an object.
    Key,
    /// `(document, node)`: the ordinary value of the node. It holds the id of
    /// `List<Dynamic>`.
    Value(u32),
    /// `(document, node)`: whether a number is an integer of this width.
    Fits(IntWidth),
    /// `(document, node)`: that integer.
    Integer(IntWidth),
    /// `()`: a writer for a new document. The operations below take it first,
    /// and tell whether the document is still good.
    WriteNew,
    /// `(writer, Boolean)`: begins an object, or else an array.
    WriteOpen,
    /// `(writer, Boolean)`: ends it.
    WriteClose,
    /// `(writer, String)`: the key of the next value.
    WriteKey,
    /// `(writer)`: a null.
    WriteNull,
    WriteBoolean,
    WriteSigned,
    WriteUnsigned,
    WriteFloat,
    WriteText,
    /// `(writer, Dynamic)`: a value of any other type.
    WriteValue,
    /// `(writer)`: the document, or absence when it is not good.
    WriteFinish,
}

impl JsonTapeOp {
    pub const fn result(self) -> IrType {
        match self {
            Self::Read | Self::ReadWithLimits | Self::Index => IrType::Nullable(Nullable::Dynamic),
            Self::WriteNew | Self::Value(_) | Self::ReadRows => IrType::Dynamic,
            Self::WriteFinish => IrType::Nullable(Nullable::String),
            Self::Matches | Self::Fits(_) => IrType::Boolean,
            Self::Field | Self::Child | Self::Next | Self::Length => IrType::Int(IntWidth::U64),
            Self::Kind => IrType::Int(IntWidth::I32),
            Self::Text | Self::Key | Self::Explain => IrType::String,
            Self::Integer(width) => IrType::Int(width),
            Self::WriteOpen
            | Self::WriteClose
            | Self::WriteKey
            | Self::WriteNull
            | Self::WriteBoolean
            | Self::WriteSigned
            | Self::WriteUnsigned
            | Self::WriteFloat
            | Self::WriteText
            | Self::WriteValue => IrType::Boolean,
        }
    }

    pub const fn parameters(self) -> &'static [IrType] {
        const NODE: IrType = IrType::Int(IntWidth::U64);
        match self {
            Self::Read => &[IrType::String],
            Self::ReadWithLimits => &[IrType::String, NODE, NODE, NODE, NODE, NODE],
            Self::ReadRows => &[
                IrType::String,
                IrType::String,
                NODE,
                NODE,
                NODE,
                NODE,
                NODE,
                NODE,
            ],
            Self::Index => &[IrType::Dynamic],
            Self::Matches | Self::Explain | Self::Field => &[IrType::Dynamic, NODE, IrType::String],
            Self::WriteNew => &[],
            Self::WriteNull | Self::WriteFinish => &[IrType::Dynamic],
            Self::WriteOpen | Self::WriteClose | Self::WriteBoolean => {
                &[IrType::Dynamic, IrType::Boolean]
            }
            Self::WriteKey | Self::WriteText => &[IrType::Dynamic, IrType::String],
            Self::WriteSigned => &[IrType::Dynamic, IrType::Int(IntWidth::I64)],
            Self::WriteUnsigned => &[IrType::Dynamic, IrType::Int(IntWidth::U64)],
            Self::WriteFloat => &[IrType::Dynamic, IrType::Float(FloatWidth::F64)],
            Self::WriteValue => &[IrType::Dynamic, IrType::Dynamic],
            _ => &[IrType::Dynamic, NODE],
        }
    }
}

impl IntWidth {
    pub const fn bits(self) -> u32 {
        use IntWidth::*;
        match self {
            I8 | U8 => 8,
            I16 | U16 => 16,
            I32 | U32 => 32,
            I64 | U64 => 64,
            I128 | U128 => 128,
        }
    }

    pub const fn signed(self) -> bool {
        matches!(
            self,
            IntWidth::I8 | IntWidth::I16 | IntWidth::I32 | IntWidth::I64 | IntWidth::I128
        )
    }

    pub const fn as_str(self) -> &'static str {
        use IntWidth::*;
        match self {
            I8 => "Int8",
            I16 => "Int16",
            I32 => "Int32",
            I64 => "Int64",
            I128 => "Int128",
            U8 => "UInt8",
            U16 => "UInt16",
            U32 => "UInt32",
            U64 => "UInt64",
            U128 => "UInt128",
        }
    }
}

/// Every float width the IR represents (roadmap Phase 3b) — its own type,
/// independent of `zirk_sema::FloatWidth`, for the same reason [`IntWidth`]
/// above is independent of `zirk_sema::IntWidth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FloatWidth {
    F16,
    F32,
    F64,
    F128,
}

impl FloatWidth {
    pub const fn bits(self) -> u32 {
        use FloatWidth::*;
        match self {
            F16 => 16,
            F32 => 32,
            F64 => 64,
            F128 => 128,
        }
    }

    pub const fn as_str(self) -> &'static str {
        use FloatWidth::*;
        match self {
            F16 => "Float16",
            F32 => "Float32",
            F64 => "Float64",
            F128 => "Float128",
        }
    }
}

/// A type of the IR.
///
/// Deliberately independent of `zirk_sema::Type`: the IR is the boundary that
/// gets distributed inside a `.zpkg`, and it must not move every time the
/// frontend's type representation changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum IrType {
    /// A borrowed pointer to a mutex payload, available only as the first
    /// parameter of a dedicated synchronous MutexWithCall callback. It is a
    /// non-storable capability, not a runtime value or GC reference.
    BorrowedView {
        region: u32,
        mutex_type: u32,
    },
    Void,
    /// The bottom type (roadmap Phase 4a) — no instruction ever produces a
    /// real value of it; only `InstKind::FatalError` declares it, and the
    /// block it is in always ends in `Terminator::Unreachable` right after,
    /// never a normal `Store`/`Jump`. It exists in the IR's own type table
    /// purely so a diverging branch of `if`/ternary can be recognized and
    /// skipped at lowering, mirroring how the checker's `Type::unify`
    /// already lets it disappear at a branch join instead of poisoning the
    /// join's type.
    Never,
    /// `Int8`…`UInt128` (roadmap Phase 3b) — width plus signedness as data,
    /// not one variant per width: LLVM already models any integer width
    /// natively, so nothing downstream needs a different *shape* per width,
    /// only the right one substituted in.
    Int(IntWidth),
    /// The IEEE 754 binary floating family (surface name `Float16`…
    /// `Float128`). Same reasoning as `Int` above, minus the
    /// signedness: LLVM's `FloatType` is parameterized by width alone. The
    /// Rust identifier keeps the name `Float` from before the exact type.
    Float(FloatWidth),
    /// The exact base-ten decimal type (surface name `Float`). A `{ i128, i8 }`
    /// aggregate at the ABI, passed by pointer; every operation is a
    /// `zirk_rt_decimal_*` runtime call. No `NaN`, no infinity.
    Decimal,
    Boolean,
    /// Opaque handle to a string. Its layout belongs to the runtime
    /// (`docs/decisions/ADR-005-representacion-string.md`).
    String,
    /// A compiled regular expression, represented as an opaque runtime handle.
    Regex,
    /// Exactly one Unicode grapheme (roadmap Phase 3b) — the same opaque
    /// runtime handle as `String` (ADR-014), but a distinct static type: no
    /// mutation methods, and no identity (`is` is rejected, unlike `String`).
    Char,
    /// A closure, identified by its layout in the module.
    ///
    /// A named function reference and a capture-less lambda share one
    /// canonical, capture-less layout per signature — `{function pointer}`,
    /// nothing else (roadmap Phase 4d, design D12) — so any two
    /// same-shaped values of that kind carry the same id. A *capturing*
    /// lambda literal keeps a layout of its own instead: its captures are
    /// part of its representation (decision D10), and a closure escaping
    /// its creating frame (roadmap Phase 4d) is already sound at this
    /// representation level regardless — nothing here holds a pointer back
    /// into the frame that built it, only the captured values themselves.
    ///
    /// This is the legacy inline-closure representation; the active
    /// lowering path uses [`IrType::Callable`] instead.
    Closure(u32),
    /// A boxed callable value: a two-word `{ function pointer, capture block
    /// pointer }` pair (roadmap Phase 4d, `phase-4d-callables`).
    ///
    /// Like [`IrType::Closure`], it is identified by the same layout id in
    /// `module.closures`, but its runtime representation is always a heap-
    /// allocated capture block plus the function pointer that knows how to
    /// use it.
    Callable(u32),
    /// A one-word structured-concurrency handle. Its result type belongs to
    /// the source-level `Job<T>` and is recovered by `JobWait`; the portable
    /// IR only carries the opaque scheduler id.
    Job,
    /// A one-word typed-channel endpoint. Its element type is kept in the
    /// module's intern table; the handle itself is a managed reference.
    Channel(u32),
    /// A GC-managed atomic object whose payload kind is fixed by the source
    /// type. The object address is a managed reference; its scalar payload is
    /// inline and is never traced by the collector.
    Atomic(crate::AtomicKind),
    /// A GC-managed mutex handle. Its protected payload type is interned in
    /// `Module::mutex_types`; the handle itself is a traced reference.
    Mutex(u32),
    /// A reference to an object, identified by its layout in the module.
    ///
    /// It is a reference and not a value: an object has identity, and identity
    /// is the address. Two bindings holding the same object hold the same
    /// address, which is what `is` compares.
    Object(u32),
    /// A value reached through a contract rather than through its own class.
    ///
    /// Represented as the object's address, exactly like a class reference:
    /// which class is behind it is what a contract exists not to say, and the
    /// object already carries its own descriptor to answer that at the call.
    Contract(u32),
    /// A reference to an open `Object` whose concrete class is not statically known.
    ObjectAny,
    /// A boxed, runtime-tagged value whose concrete Zirk type is not statically known.
    Dynamic,
    /// An inline tuple value, identified by its layout in the module. Tuples
    /// have value semantics and are never reference objects.
    Value(u32),
    /// An algebraic enum — one with at least one variant carrying associated
    /// data — identified by its layout in the module.
    ///
    /// A value: discriminant plus payload, inline wherever it is used, no
    /// allocation (roadmap task 11.3). A *traditional*
    /// enum, none of whose variants carry data, stays `Int32` exactly as
    /// before — this variant exists only once a payload does.
    Enum(u32),
    /// `T?`: a value that may be absent.
    ///
    /// Represented uniformly as a present flag next to the value, rather than
    /// as a null pointer for `String` and something else for the scalars. A
    /// per-type trick would be smaller for `String` and would need a separate
    /// rule for every type added later; one shape needs none.
    Nullable(Nullable),
    /// `Pointer<T>` (roadmap Phase 4e, design D1/D8), identified by the id of
    /// its pointee type in the module's own `pointer_types` table — kept as
    /// an id rather than `Box<IrType>` so `IrType` stays `Copy`, the same
    /// reason `Closure`/`Object`/`Value`/`Enum` are ids into a module table
    /// instead of holding their shape inline.
    Pointer(u32),
    /// `Weak<T>` (roadmap Phase 4e, `fase-4e-weak`, design D1), identified by
    /// the id of its referent type in the module's own `weak_types` table —
    /// kept as an id for the same reason `Pointer` is.
    ///
    /// A `Weak<T>` value is itself a managed reference: a pointer to a
    /// collector-tracked WeakCell allocation (design D1/D2), unlike
    /// `Pointer<T>`'s own raw, unmanaged pointer.
    Weak(u32),
    /// The `*mut Journal` handle an `unsafe { ... }` block's own undo log is
    /// referred to by (roadmap Phase 4e, `fase-4e-unsafe-journal`, design
    /// D1/D4) — an ordinary `zirk-runtime`-internal allocation, never a
    /// collector-tracked one (same category as `Weak<T>`'s WeakCell context
    /// or `fase-4e-clone`'s memoization table): carries no type parameter,
    /// unlike `Pointer`/`Weak`, since a journal is opaque to the type it
    /// guards — it only ever stores and restores raw bytes.
    JournalHandle,
    /// `NativeSlice<T>` (roadmap Phase 4e, `fase-4e-native-slice`, design
    /// D1/D2), identified by the id of its element type in the module's own
    /// `native_slice_types` table — kept as an id for the same reason
    /// `Pointer`/`Weak` are.
    ///
    /// Runtime representation is a plain `(pointer, length)` two-word pair
    /// (design D2) — not a collector-tracked allocation, not itself an
    /// "object" with identity: a bounded view over memory the program
    /// already owns. `IrType::is_managed_reference`'s own default `_ =>
    /// false` arm already covers this correctly, the same way it does for
    /// `Pointer`.
    NativeSlice(u32),
    /// `NativeSliceMut<T>` (roadmap Phase 4e, `fase-4e-native-slice`,
    /// design D1/D2) — the read/write counterpart of
    /// [`IrType::NativeSlice`], identified into the module's own
    /// `native_slice_mut_types` table. Same `(pointer, length)`
    /// representation; the distinction is purely in what the checker
    /// permits at each use, not in runtime shape.
    NativeSliceMut(u32),
    /// `Dependent<T>` (roadmap Phase 4e, `phase-4e-memory`, design D1):
    /// a reference whose lifetime is tied to the allocation that contains
    /// the value it refers to. Surface-only: represented as an opaque
    /// pointer until the two-word form is wired through codegen.
    Dependent(u32),
    /// `Pin<T>` (roadmap Phase 4e, `phase-4e-memory`, design D1): keeps an
    /// object's address stable for native interop. Surface-only: represented
    /// as an opaque pointer.
    Pin(u32),
    /// `Array<T>`, identified by the id of its element type in the module's
    /// `array_types` table.
    Array(u32),
    /// `List<T>`, identified by the id of its element type in the module's
    /// `list_types` table.
    List(u32),
    /// `Range<T>` (roadmap Phase 7): a finite arithmetic sequence —
    /// `start`, `end`, `step` and the `..=` flag — held as an opaque
    /// runtime object, the same category `String` and `Regex` already are.
    /// The element type is a checking concern only: at this level every
    /// part is an `i64` (a `Duration` is nanoseconds, an `Int32` sign-
    /// extended), so the handle carries no parameter.
    Range,
    /// `Map<K, V>` (roadmap Phase 7): a hash map, held as an opaque
    /// runtime handle. The element types live in `module.map_types`.
    Map(u32),
    /// `Set<T>` (roadmap Phase 7): a hash set, held as an opaque runtime
    /// handle. The element type lives in `module.set_types`.
    Set(u32),
    /// A canonical source union represented through a module-local compact
    /// tag/payload layout. The ID addresses its enum-shaped alternative map;
    /// canonical identity and physical layout live in `Module::union_types`
    /// and the bridge's `union_layout` descriptor respectively.
    Union(u32),
}

/// The types that have a nullable form.
///
/// Kept apart from [`IrType`] so a nullable type stays `Copy`: wrapping an
/// `IrType` would need a box, and `T??` does not exist, so one level is all
/// there is to express.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Nullable {
    Int(IntWidth),
    Float(FloatWidth),
    Boolean,
    String,
    Char,
    /// A reference that may be absent, by layout id.
    ///
    /// It carries the flag like every other nullable rather than reusing the
    /// null address: `T??` does not exist, but a rule that only works for
    /// pointers is one more rule, and one shape needs none.
    Object(u32),
    Contract(u32),
    ObjectAny,
    Dynamic,
    Value(u32),
    Enum(u32),
    Array(u32),
    List(u32),
    Map(u32),
    Set(u32),
    Atomic(crate::AtomicKind),
    /// A union whose complete tagged value may also be absent.
    Union(u32),
    /// An exact decimal value that may also be absent.
    Decimal,
}

impl Nullable {
    pub const fn inner(self) -> IrType {
        match self {
            Nullable::Int(width) => IrType::Int(width),
            Nullable::Float(width) => IrType::Float(width),
            Nullable::Boolean => IrType::Boolean,
            Nullable::String => IrType::String,
            Nullable::Char => IrType::Char,
            Nullable::Object(id) => IrType::Object(id),
            Nullable::Contract(id) => IrType::Contract(id),
            Nullable::ObjectAny => IrType::ObjectAny,
            Nullable::Dynamic => IrType::Dynamic,
            Nullable::Value(id) => IrType::Value(id),
            Nullable::Enum(id) => IrType::Enum(id),
            Nullable::Array(id) => IrType::Array(id),
            Nullable::List(id) => IrType::List(id),
            Nullable::Map(id) => IrType::Map(id),
            Nullable::Set(id) => IrType::Set(id),
            Nullable::Atomic(kind) => IrType::Atomic(kind),
            Nullable::Union(id) => IrType::Union(id),
            Nullable::Decimal => IrType::Decimal,
        }
    }

    /// The nullable form of a type, if it has one.
    pub const fn of(ty: IrType) -> Option<Self> {
        Some(match ty {
            IrType::Int(width) => Nullable::Int(width),
            IrType::Float(width) => Nullable::Float(width),
            IrType::Boolean => Nullable::Boolean,
            IrType::String => Nullable::String,
            IrType::Char => Nullable::Char,
            IrType::Object(id) => Nullable::Object(id),
            IrType::Contract(id) => Nullable::Contract(id),
            IrType::ObjectAny => Nullable::ObjectAny,
            IrType::Dynamic => Nullable::Dynamic,
            IrType::Value(id) => Nullable::Value(id),
            IrType::Enum(id) => Nullable::Enum(id),
            IrType::Array(id) => Nullable::Array(id),
            IrType::List(id) => Nullable::List(id),
            IrType::Map(id) => Nullable::Map(id),
            IrType::Set(id) => Nullable::Set(id),
            IrType::Atomic(kind) => Nullable::Atomic(kind),
            IrType::Union(id) => Nullable::Union(id),
            IrType::Decimal => Nullable::Decimal,
            _ => return None,
        })
    }
}

impl IrType {
    /// Stable per-build type identity used by collector-aware Dynamic boxes.
    /// IDs with a payload come from the IR module's layout tables.
    pub fn dynamic_tag(self) -> Option<u32> {
        Some(match self {
            IrType::Int(width) => 0x100 + width as u32,
            IrType::Float(width) => 0x200 + width as u32,
            IrType::Decimal => 0x300,
            IrType::Boolean => 0x301,
            IrType::String => 0x302,
            IrType::Char => 0x303,
            IrType::Regex => 0x304,
            IrType::Object(id) => 0x1_0000 + id,
            IrType::Contract(id) => 0x2_0000 + id,
            IrType::ObjectAny => 0x3_0000,
            IrType::Value(id) => 0x4_0000 + id,
            IrType::Enum(id) => 0x5_0000 + id,
            IrType::Callable(id) => 0x6_0000 + id,
            IrType::Closure(id) => 0x7_0000 + id,
            IrType::Array(id) => 0x8_0000 + id,
            IrType::List(id) => 0x9_0000 + id,
            IrType::Map(id) => 0xa_0000 + id,
            IrType::Set(id) => 0xb_0000 + id,
            IrType::Union(id) => 0x10_0000 + id,
            IrType::Channel(id) => 0xc_0000 + id,
            IrType::Atomic(kind) => 0xd_0000 + kind as u32,
            IrType::Mutex(id) => 0xe_0000 + id,
            // A scalar's tag fits below the nullable mark. Any other payload
            // keeps its whole tag, so its category is not lost; a nullable
            // `Object` keeps the tag of the plain `null`.
            IrType::Nullable(inner) => match inner.inner().dynamic_tag()? {
                0x3_0000 => 0xf_0000,
                tag if tag < 0x1_0000 => 0xf_0000 | tag,
                tag => 0x100_0000 | tag,
            },
            IrType::Dynamic => return None,
            IrType::Void
            | IrType::Never
            | IrType::BorrowedView { .. }
            | IrType::Job
            | IrType::Pointer(_)
            | IrType::Weak(_)
            | IrType::JournalHandle
            | IrType::NativeSlice(_)
            | IrType::NativeSliceMut(_)
            | IrType::Dependent(_)
            | IrType::Pin(_)
            | IrType::Range => return None,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            IrType::Void => "Void",
            IrType::BorrowedView { .. } => "BorrowedView",
            IrType::Never => "Never",
            IrType::Int(width) => width.as_str(),
            IrType::Float(width) => width.as_str(),
            IrType::Decimal => "Float",
            IrType::Boolean => "Boolean",
            IrType::String => "String",
            IrType::Regex => "Regex",
            IrType::Range => "Range",
            IrType::Char => "Char",
            IrType::Closure(_) => "closure",
            IrType::Callable(_) => "Callable",
            IrType::Job => "Job",
            IrType::Channel(_) => "Channel",
            IrType::Atomic(_) => "Atomic",
            IrType::Mutex(_) => "Mutex",
            IrType::Object(_) => "object",
            IrType::Contract(_) => "contract",
            IrType::ObjectAny => "Object",
            IrType::Dynamic => "Dynamic",
            IrType::Value(_) => "value",
            IrType::Enum(_) => "enum",
            IrType::Nullable(n) => match n {
                // A width's own name plus `?` is not `const`-friendly (no
                // `const` string concatenation), so nullable integers share
                // one spelling regardless of which width — a diagnostic
                // that needs the exact width reads `inner()` instead.
                Nullable::Int(_) => "Int?",
                Nullable::Float(_) => "Float?",
                Nullable::Boolean => "Boolean?",
                Nullable::String => "String?",
                Nullable::Char => "Char?",
                Nullable::Object(_) => "object?",
                Nullable::Contract(_) => "contract?",
                Nullable::ObjectAny => "Object?",
                Nullable::Dynamic => "Dynamic?",
                Nullable::Value(_) => "value?",
                Nullable::Enum(_) => "enum?",
                Nullable::Array(_) => "Array?",
                Nullable::List(_) => "List?",
                Nullable::Map(_) => "Map?",
                Nullable::Set(_) => "Set?",
                Nullable::Atomic(_) => "Atomic?",
                Nullable::Union(_) => "union?",
                Nullable::Decimal => "Float?",
            },
            IrType::Pointer(_) => "Pointer",
            IrType::Weak(_) => "Weak",
            IrType::JournalHandle => "JournalHandle",
            IrType::NativeSlice(_) => "NativeSlice",
            IrType::NativeSliceMut(_) => "NativeSliceMut",
            IrType::Dependent(_) => "Dependent",
            IrType::Pin(_) => "Pin",
            IrType::Array(_) => "Array",
            IrType::List(_) => "List",
            IrType::Map(_) => "Map",
            IrType::Set(_) => "Set",
            IrType::Union(_) => "union",
        }
    }

    /// The type inside a nullable one, or the type itself.
    pub const fn unwrapped(self) -> Self {
        match self {
            IrType::Nullable(base) => base.inner(),
            other => other,
        }
    }

    /// Whether values of this type need storage the runtime must provide.
    ///
    /// This is the abstraction point required by
    /// `docs/decisions/ADR-003-memoria.md`: the IR states **that** something
    /// needs storage, never **how** it is obtained or released. No instruction
    /// names malloc, reference counting or garbage collection.
    pub const fn needs_allocation(self) -> bool {
        // `Char` shares `String`'s opaque runtime representation (ADR-014).
        matches!(self, IrType::String | IrType::Char | IrType::Regex)
    }

    /// Whether a value of this type carries (directly, or nested inside a
    /// `Value`/`Enum`/`Closure`) at least one collector-managed heap
    /// reference (`fase-4e-colector-mark-sweep`, design D2/D4).
    ///
    /// `String`/`Char` are now collector-managed opaque handles as well, so
    /// they are included here. A slot/instruction result of this kind is what
    /// both the shadow-stack root descriptor (D2) and the D4 synthetic-slot
    /// spill key off of. A `Value`/`Enum`/`Closure` layout can never nest
    /// itself (that would be an infinitely sized type, already rejected
    /// upstream), so this recursion always terminates.
    pub fn is_managed_reference(self, module: &Module) -> bool {
        match self {
            // A `Weak<T>` value is a pointer to a collector-tracked WeakCell
            // (`fase-4e-weak`, design D1/D2) — an ordinary managed reference
            // as far as root enumeration and the GC field-offset table are
            // concerned; the collector's own mark pass is what stops short
            // of tracing *through* it as a strong edge (design D2), not
            // anything decided here.
            IrType::Object(_)
            | IrType::Contract(_)
            | IrType::ObjectAny
            | IrType::Dynamic
            | IrType::Weak(_)
            | IrType::Dependent(_)
            | IrType::Pin(_)
            | IrType::String
            | IrType::Char
            | IrType::Array(_)
            | IrType::List(_)
            | IrType::Channel(_)
            | IrType::Atomic(_)
            | IrType::Mutex(_)
            | IrType::Range
            | IrType::Map(_)
            | IrType::Set(_) => true,
            IrType::Nullable(n) => n.inner().is_managed_reference(module),
            IrType::Value(id) => module.values[id as usize]
                .fields
                .iter()
                .any(|f| f.ty.is_managed_reference(module)),
            IrType::Enum(id) => module.enums[id as usize]
                .fields
                .iter()
                .any(|f| f.ty.is_managed_reference(module)),
            IrType::Union(id) => module.enums[id as usize]
                .fields
                .iter()
                .any(|f| f.ty.is_managed_reference(module)),
            // A boxed `Callable` carries a pointer to a GC-allocated capture
            // block (even when that block is empty, the pointer is null and
            // `mark_object` simply returns).  Keeping the callable value rooted
            // keeps the capture block — and therefore its captured managed
            // references — alive across collections.
            IrType::Closure(id) => module.closures[id as usize]
                .captures
                .iter()
                .any(|c| c.is_managed_reference(module)),
            IrType::Callable(_) => true,
            IrType::Job => false,
            _ => false,
        }
    }
}

/// Identifier of a basic block within a function.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct BlockId(pub u32);

/// How a [`InstKind::MutexWithCall`] acquires its cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LockMode {
    /// `Mutex.with`.
    Exclusive,
    /// `RwLock.read`.
    Read,
    /// `RwLock.write`.
    Write,
    /// The read closure of `Once.get_or_init`, after publication.
    OnceRead,
}

/// An operation of a `Semaphore` or `Barrier` gate, numbered as the runtime
/// reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum GateOp {
    Acquire = 0,
    TryAcquire = 1,
    Release = 2,
    Close = 3,
    Wait = 4,
}

/// Function-local mutex identity tracked by verifier dataflow.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MutexId(pub u32);

/// Identifier of a local slot within a function.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SlotId(pub u32);

/// Identifier of a value produced by an instruction.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct ValueId(pub u32);

/// Identifier of a string literal in the module table.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct StringId(pub u32);

/// One statically known property required by a runtime contract check.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ObjectConformanceRequirement {
    pub key: String,
    /// Exact runtime Dynamic tag, or zero when only key presence is required.
    pub tag: u32,
}

/// A type whose default text is a function of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RenderNode {
    Class(u32),
    Enum(u32),
}

/// The default-text functions of a module while it is being lowered.
#[derive(Debug, Clone, Default)]
pub struct RenderFunctions {
    pub(crate) requested: std::collections::BTreeSet<RenderNode>,
    pub(crate) pending: Vec<RenderNode>,
}

/// The content-equality functions of a module while it is being lowered.
#[derive(Debug, Clone, Default)]
pub struct EqualityFunctions {
    /// Symbols asked for so far, built or waiting.
    pub(crate) requested: std::collections::BTreeSet<String>,
    /// Those whose bodies are still to be built. A body asks for the types it
    /// contains, so building them from a list keeps the native stack flat
    /// however long that chain of types is.
    pub(crate) pending: Vec<PendingEquality>,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingEquality {
    pub(crate) name: String,
    pub(crate) ty: zirk_sema::Type,
    pub(crate) ir: IrType,
    pub(crate) substitution: std::collections::HashMap<u32, zirk_sema::Type>,
    pub(crate) span: Span,
}

/// A compiled module: everything that came from one source file.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Module {
    /// Only lowering reads or fills this.
    #[serde(skip)]
    pub equality_functions: EqualityFunctions,
    /// The classes whose default text is a function of its own, asked for so
    /// far and waiting to be built. Only lowering reads or fills this.
    #[serde(skip)]
    pub render_functions: RenderFunctions,
    /// The functions raising a native failure that lowering has asked for, by
    /// class and message. Only lowering reads or fills this.
    #[serde(skip)]
    pub native_raisers: std::collections::BTreeMap<(u32, String), String>,
    /// The generators whose bodies are still one piece. Only lowering reads or
    /// fills this.
    #[serde(skip)]
    pub generators: crate::lower::Generators,
    /// The number of each place whose body became a function of its own. Only
    /// lowering reads or fills this.
    #[serde(skip)]
    pub lifted_places: std::collections::HashMap<(u32, u32), usize>,
    pub functions: Vec<Function>,
    /// The requester each source file's code runs as: the application or a
    /// package name. Standard-library files are absent and inherit their
    /// caller. Empty when the program has no package code, where every
    /// operation is the application's.
    #[serde(default)]
    pub source_packages: std::collections::BTreeMap<zirk_diagnostics::FileId, String>,
    /// The requester the whole module runs as, set by whoever loads a
    /// precompiled package. It is never read from the serialized form, so the
    /// package cannot choose it.
    #[serde(skip)]
    pub requester: Option<String>,
    /// The resources that the manifests of the program name, as the JSON that
    /// the runtime reads when it starts. Set by whoever compiles the program;
    /// never read from the serialized form.
    #[serde(skip)]
    pub declared_permissions: Option<String>,
    /// Whether some module of the program creates a `Weak<T>`, which lets it
    /// see how long a reference is held. Set by whoever compiles the program;
    /// never read from the serialized form.
    #[serde(skip)]
    pub observes_liveness: bool,
    /// The symbols other objects of the program call here. With them, what
    /// nothing reaches is left out of the object; without them, all of it
    /// stays. Set by whoever compiles the program; never read from the
    /// serialized form.
    #[serde(skip)]
    pub called_from_outside: Option<std::collections::BTreeSet<String>>,
    /// The package that declares each class, contract and enum. Two modules can
    /// each have a class with the same name.
    #[serde(default, skip_serializing_if = "Origins::is_empty")]
    pub origins: Origins,
    /// The numbers of the types in the whole program. Set by whoever puts the
    /// modules of a program together; never read from the serialized form.
    #[serde(skip)]
    pub program_types: ProgramTypes,
    /// Application-only project globals. Each payload is backed by a
    /// GC-managed mutex cell so replacement and snapshot reads remain
    /// synchronized across executor workers.
    pub project_globals: Vec<ProjectGlobalLayout>,
    /// String literals, deduplicated. The backend materializes them as
    /// constants and the runtime turns them into `String` values.
    pub strings: Vec<String>,
    /// Closure layouts, indexed by the id [`IrType::Closure`] carries.
    pub closures: Vec<ClosureLayout>,
    /// Object layouts, indexed by the id [`IrType::Object`] carries.
    pub objects: Vec<ObjectLayout>,
    /// Contract operation metadata, indexed by `IrType::Contract` id.
    pub contracts: Vec<ContractLayout>,
    /// Tuple layouts, indexed by the id [`IrType::Value`] carries. These
    /// inline layouts have no object header or dispatch table.
    pub values: Vec<ValueLayout>,
    /// Algebraic enum layouts, indexed by the id [`IrType::Enum`] carries —
    /// `checked.enums`' own id space, indexed the same way `objects` is
    /// indexed by `checked.classes` (roadmap task 11.3). A traditional enum,
    /// none of whose variants carry data, has no entry here: it stays
    /// `Int32` and is never addressed through this table.
    pub enums: Vec<EnumLayout>,
    /// Canonical union alternatives and portable type fingerprints, indexed
    /// by the future `IrType::Union` id (portable union task 9.1).
    pub union_types: Vec<crate::UnionTypeLayout>,
    /// Interned `Pointer<T>` pointee types, indexed by the id
    /// [`IrType::Pointer`] carries (roadmap Phase 4e, design D1).
    pub pointer_types: Vec<IrType>,
    /// Interned `Channel<T>` element types, indexed by [`IrType::Channel`].
    pub channel_types: Vec<IrType>,
    /// Interned protected payload types indexed by [`IrType::Mutex`].
    pub mutex_types: Vec<IrType>,
    /// Interned `Weak<T>` referent types, indexed by the id
    /// [`IrType::Weak`] carries (roadmap Phase 4e, `fase-4e-weak`, design
    /// D1).
    pub weak_types: Vec<IrType>,
    /// Interned `NativeSlice<T>` element types, indexed by the id
    /// [`IrType::NativeSlice`] carries (roadmap Phase 4e,
    /// `fase-4e-native-slice`, design D1).
    pub native_slice_types: Vec<IrType>,
    /// Interned `NativeSliceMut<T>` element types, indexed by the id
    /// [`IrType::NativeSliceMut`] carries (roadmap Phase 4e,
    /// `fase-4e-native-slice`, design D1).
    pub native_slice_mut_types: Vec<IrType>,
    /// Interned `Dependent<T>` element types, indexed by the id
    /// [`IrType::Dependent`] carries (roadmap Phase 4e, `phase-4e-memory`).
    pub dependent_types: Vec<IrType>,
    /// Interned `Pin<T>` referent types, indexed by the id [`IrType::Pin`]
    /// carries (roadmap Phase 4e, `phase-4e-memory`).
    pub pin_types: Vec<IrType>,
    /// Interned `Array<T>` element types, indexed by the id [`IrType::Array`]
    /// carries.
    pub array_types: Vec<IrType>,
    /// Interned `List<T>` element types, indexed by the id [`IrType::List`]
    /// carries.
    pub list_types: Vec<IrType>,
    /// Interned `Map<K, V>` element types, indexed by the id
    /// [`IrType::Map`] carries. Stored as a `(key, value)` pair.
    pub map_types: Vec<(IrType, IrType)>,
    /// Interned `Set<T>` element types, indexed by the id [`IrType::Set`]
    /// carries.
    pub set_types: Vec<IrType>,
    /// `extern "C" fn` declarations (roadmap Phase 4e, design D7,
    /// `ADR-015`) — lowered to an LLVM `declare`, never a `define`: there is
    /// no Zirk-authored body.
    pub externs: Vec<ExternFn>,
    /// Set when lowering gave up on a program that asks for more
    /// instantiations of generic classes than it allows. Verification rejects
    /// such a module.
    #[serde(skip)]
    pub too_many_instances: bool,
    /// Set when the classes of a package and the program that uses it are
    /// compiled apart. A first value that is not a literal is then given by a
    /// function of the class, which only the package can write.
    #[serde(skip)]
    pub linked_apart: bool,
}

/// The package of each declaration, in the order of the lists of the module.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Origins {
    pub objects: Vec<String>,
    pub contracts: Vec<String>,
    pub enums: Vec<String>,
}

impl Origins {
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.contracts.is_empty() && self.enums.is_empty()
    }
}

/// What a type is called at run time.
///
/// A type is its position in a list of its module, and each package is a module
/// with lists of its own. A value carries that number to other modules, so the
/// program needs one for each type: the numbers of the main module stay, and a
/// package says here which ones it uses in place of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ProgramTypes {
    /// By the tag of a type in this module, its tag in the program. What is not
    /// here keeps its own.
    pub tags: std::collections::BTreeMap<u32, u32>,
    /// In a package, the name its tables of collections go by.
    pub name: Option<String>,
    /// In the main module, the tables of collections of the packages.
    pub packages: Vec<PackageCollections>,
}

/// How many collection types a package has.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PackageCollections {
    pub name: String,
    pub lists: usize,
    pub arrays: usize,
}

/// A nullable type with its own tag keeps it under this mark.
const NULLABLE_TAG: u32 = 0x100_0000;

impl Module {
    /// Gives the functions of C libraries the names that they are linked with.
    pub fn name_library_functions(&mut self, names: &HashMap<String, String>) {
        if names.is_empty() {
            return;
        }
        for external in &mut self.externs {
            if let Some(name) = names.get(&external.name) {
                external.name.clone_from(name);
            }
        }
        for function in &mut self.functions {
            for block in &mut function.blocks {
                for instruction in &mut block.instructions {
                    if let InstKind::Call { callee, .. } = &mut instruction.kind
                        && let Some(name) = names.get(callee)
                    {
                        callee.clone_from(name);
                    }
                }
            }
        }
    }

    /// The tag that a type has in the program, by the one it has here.
    pub fn program_tag(&self, tag: u32) -> u32 {
        let (mark, plain) = (tag & NULLABLE_TAG, tag & !NULLABLE_TAG);
        mark | self.program_types.tags.get(&plain).unwrap_or(&plain)
    }

    fn program_id(&self, ty: IrType, id: u32) -> u32 {
        let tag = ty.dynamic_tag().expect("a type of a list has a tag");
        self.program_tag(tag) - (tag - id)
    }

    /// The number of a class in the program.
    pub fn program_class(&self, id: u32) -> u32 {
        self.program_id(IrType::Object(id), id)
    }

    /// The number of a contract in the program.
    pub fn program_contract(&self, id: u32) -> u32 {
        self.program_id(IrType::Contract(id), id)
    }

    /// The number of a list type in the program.
    pub fn program_list(&self, id: u32) -> u32 {
        self.program_id(IrType::List(id), id)
    }

    /// The number of an array type in the program.
    pub fn program_array(&self, id: u32) -> u32 {
        self.program_id(IrType::Array(id), id)
    }
}

/// One `extern "C" fn` declaration (roadmap Phase 4e, design D7).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExternFn {
    pub name: String,
    pub params: Vec<IrType>,
    pub return_type: IrType,
}

/// One typed application global carried from `.zkinit` into native lowering.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectGlobalLayout {
    pub name: String,
    pub payload: IrType,
    pub readonly: bool,
    pub snapshot_cloneable: bool,
    /// The generated function whose return value initializes this slot.
    pub default_function: Option<String>,
    /// Specialized `GlobalChange<T>` layout when this project declares at
    /// least one `Global.watch` call for the cell.
    pub watch_change: Option<IrType>,
}

/// The event object a watched global replacement populates while the cell is
/// locked. `current` is prepared by lowering; the backend fills `previous`
/// from the locked cell and the runtime stamps `revision` before enqueueing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectGlobalWatchEvent {
    pub object_slot: SlotId,
    pub previous_field: u32,
    pub current_field: u32,
    pub revision_field: u32,
}

/// What one object holds in memory.
///
/// ```text
///    object  =  [ type descriptor | size and kind | field₁ | field₂ | … ]
/// ```
///
/// The header is two words (ADR-003): the dispatch descriptor, and the size of
/// the allocation in 32 bits followed by four bytes that depend on the kind of
/// object. Nothing here fixes the header's word count as a
/// literal — codegen (`OBJECT_HEADER_FIELDS`, `crates/zirk-codegen-llvm`) is
/// the single place that does, so growing it is a codegen-only change; this
/// layout only ever describes fields *after* the header, whatever it is.
///
/// Inherited fields come before a class's own, in the order the hierarchy
/// declares them, so a subclass's prefix matches its superclass's and reaching
/// an inherited field is the same offset whoever is looking.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectLayout {
    /// The name of the class, which the descriptor is emitted under.
    pub name: String,
    pub fields: Vec<ObjectField>,
    /// The contracts this layout satisfies, and the table for each.
    ///
    /// One table per contract, because a class satisfies several and each
    /// would want its own indices. The descriptor keeps the list so a call
    /// through a contract can find its table (D3).
    pub contracts: Vec<ContractTable>,
    /// The method table, one symbol per index.
    ///
    /// A subclass's table starts with its base's entries, in the same order,
    /// with an override replacing the entry it overrides. That is what keeps a
    /// method's index from moving as the hierarchy grows, and what makes an
    /// indirect call one load and one jump. Decision D3.
    pub methods: Vec<String>,
    /// This class's own id, plus every base's, transitively — what a
    /// checked cast (`InstKind::CheckedCast`) searches to confirm a runtime
    /// type is the target or one of its ancestors (roadmap task 11.6).
    /// `checked.classes`' own id space, the same one `IrType::Object`
    /// carries.
    pub ancestors: Vec<u32>,
    /// Where this class keeps what each abstract class it adopts declares,
    /// one entry per abstract class among its ancestors. An abstract class
    /// has an entry for itself.
    pub abstracts: Vec<AbstractTable>,
}

/// The members of one abstract class, as one class supplies them.
///
/// A class may adopt several abstract classes, extend another class and
/// declare its members in any order, so an index into the abstract class
/// means nothing in the object: a call or a field access through it looks the
/// member up here.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AbstractTable {
    pub class: u32,
    /// One symbol per method of the abstract class.
    pub methods: Vec<String>,
    /// The position in the object of each field of the abstract class.
    pub fields: Vec<u32>,
}

impl ObjectLayout {
    /// Whether the class with this id, whose layout this is, is abstract.
    pub fn is_abstract(&self, id: u32) -> bool {
        self.abstract_table(id).is_some()
    }

    /// How this class supplies the members of an abstract class.
    pub fn abstract_table(&self, class: u32) -> Option<&AbstractTable> {
        self.abstracts.iter().find(|table| table.class == class)
    }

    /// Whether instances hold a secret payload, declared here or inherited.
    pub fn is_secret(&self) -> bool {
        self.fields.iter().any(ObjectField::is_concealed)
    }

    /// The position of a field in the object, header excluded.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    pub fn field(&self, name: &str) -> Option<&ObjectField> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// The dispatch table of one contract, as one class satisfies it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ContractTable {
    /// Which contract this table answers for.
    pub contract: u32,
    /// One symbol per contract method, in the contract's own order.
    pub methods: Vec<String>,
    /// Monomorphized entries for generic contract methods. The vector order
    /// matches `CallContract.specialization` for this contract.
    pub specializations: Vec<String>,
}

/// Runtime-visible operation names for structural contract views.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContractLayout {
    pub name: String,
    /// Non-static operation names in contract index order.
    pub methods: Vec<String>,
}

/// One field inside an object layout.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectField {
    pub name: String,
    pub ty: IrType,
    /// Not `public` in the source, `@InputOnly` or `@Ignore`: left out of the
    /// JSON of the object.
    #[serde(default)]
    pub unlisted: bool,
    /// The name that `@Name` gives the field in that JSON.
    #[serde(default)]
    pub json_name: Option<String>,
}

impl ObjectField {
    /// A secret payload: hidden from dynamic access, serialization, traces,
    /// and debuggers.
    pub fn is_concealed(&self) -> bool {
        self.name == zirk_runtime_core::display::SECRET_PAYLOAD_FIELD
    }
}

/// What one tuple holds: its inline elements in declaration order.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ValueLayout {
    pub name: String,
    pub fields: Vec<ObjectField>,
}

impl ValueLayout {
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }
}

/// What one algebraic enum holds: a discriminant plus a flattened payload —
/// every variant's associated fields, concatenated in variant-declaration
/// order, each with its own dedicated slot (roadmap task 11.3).
///
/// Not a byte-level union: a variant's fields never share storage with
/// another's. Simpler and correct — reading a field always reads what was
/// written there, never another variant's differently-typed data
/// reinterpreted — at the cost of a layout sized for every variant's fields
/// at once rather than only the largest one. The set of variants in this
/// phase is small, so the trade is not tight.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EnumLayout {
    pub name: String,
    pub fields: Vec<ObjectField>,
    /// Per variant, by discriminant index: the indices into `fields` it
    /// owns, in its own declared order. A traditional variant (no data) or
    /// one with none owns an empty slice.
    pub variants: Vec<Vec<u32>>,
    /// Physical union metadata when this enum-shaped layout is a compiler
    /// bridge for `IrType::Union`. Source enums leave this unset.
    pub union_layout: Option<crate::UnionLayoutDescriptor>,
}

/// What one closure value holds and what its lifted function expects.
///
/// The captures live inside the value, so the lifted function takes them as
/// its leading parameters: nothing is allocated and nothing is dereferenced.
/// Decision D10.
///
/// Carries no target function of its own (roadmap Phase 4d, design D12):
/// many differently-targeted values (a lambda's own lifted body, or an
/// altogether different named function) can share one id's shape here when
/// they have the same captures — the target a given value calls is
/// [`InstKind::MakeClosure`]'s own `target` field instead, one per value
/// built, not one per shape.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClosureLayout {
    pub captures: Vec<IrType>,
    pub params: Vec<IrType>,
    pub returns: IrType,
    /// Index of a trailing variadic parameter. Its runtime ABI slot in
    /// `params` is a `List<T>` containing the spread elements.
    pub variadic: Option<usize>,
}

impl Module {
    /// Whether code of this module can tell how long a reference is kept: it
    /// creates a `Weak<T>`, or takes a pointer to a field, which is an address
    /// inside an object that does not keep the object alive by itself.
    pub fn observes_reference_lifetime(&self) -> bool {
        self.functions
            .iter()
            .flat_map(|function| &function.blocks)
            .flat_map(|block| &block.instructions)
            .any(|instruction| {
                matches!(
                    instruction.kind,
                    InstKind::WeakFrom(_) | InstKind::PointerFromField { .. }
                )
            })
    }

    /// Derives the target-independent tag, payload, alignment, and reference
    /// map contract for one canonical source union.
    pub fn union_layout_descriptor(
        &self,
        union_id: u32,
    ) -> Result<crate::UnionLayoutDescriptor, crate::UnionMetadataError> {
        crate::UnionLayoutDescriptor::derive(self, union_id)
    }

    /// Returns source-located diagnostics for any union whose largest
    /// alternative exceeds the initial inline payload limit. The union
    /// descriptor is canonical; source spans are selected from the first
    /// operation or slot that materializes that same representation.
    pub fn oversized_union_payloads(&self) -> Vec<(u32, u64, Span)> {
        self.union_types
            .iter()
            .enumerate()
            .filter_map(|(union_id, layout)| {
                let size_bytes = match self.union_layout_descriptor(union_id as u32) {
                    Err(crate::UnionMetadataError::InlinePayloadTooLarge(size)) => size,
                    _ => return None,
                };
                let union_id = union_id as u32;
                let span = self
                    .functions
                    .iter()
                    .flat_map(|function| {
                        function.blocks.iter().flat_map(move |block| {
                            block.instructions.iter().filter_map(move |instruction| {
                                let refers_to_union = match &instruction.kind {
                                    InstKind::UnionInject { union_id: id, .. }
                                    | InstKind::UnionProject { union_id: id, .. } => {
                                        *id == union_id
                                    }
                                    _ => false,
                                };
                                refers_to_union.then_some(instruction.span)
                            })
                        })
                    })
                    .next()
                    .or_else(|| {
                        let representation = layout.representation_layout?;
                        self.functions.iter().find_map(|function| {
                            function
                                .slots
                                .iter()
                                .find(|slot| slot.ty == IrType::Union(representation))
                                .map(|slot| slot.span)
                        })
                    })
                    .or_else(|| self.functions.first().map(|function| function.span))?;
                Some((union_id, size_bytes, span))
            })
            .collect()
    }

    /// Portable ABI metadata for unions exposed by this compiled package.
    /// Module-local enum layout IDs are deliberately omitted from the
    /// package envelope; only canonical alias/fingerprint pairs cross links.
    pub fn union_package_metadata(
        &self,
    ) -> Result<crate::UnionPackageMetadata, crate::UnionMetadataError> {
        crate::UnionPackageMetadata::current(self.union_types.clone())
    }

    pub fn union_type_for_representation(
        &self,
        representation_layout: u32,
    ) -> Option<(u32, &crate::UnionTypeLayout)> {
        self.union_types
            .iter()
            .enumerate()
            .find(|(_, layout)| layout.representation_layout == Some(representation_layout))
            .map(|(id, layout)| (id as u32, layout))
    }

    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// The layout id of a class, by name — what `objects[id]` should be
    /// indexed by instead of a hardcoded position, since the compiler-known
    /// classes (roadmap Phase 4b: `Error`/`Throwable`/`RuntimeError`/
    /// `StackTrace`) are registered ahead of anything a program declares.
    pub fn object_id(&self, name: &str) -> Option<u32> {
        self.objects
            .iter()
            .position(|o| o.name == name)
            .map(|i| i as u32)
    }

    /// Records a literal, reusing it if it already exists.
    pub fn intern_string(&mut self, value: &str) -> StringId {
        if let Some(index) = self.strings.iter().position(|s| s == value) {
            return StringId(index as u32);
        }
        self.strings.push(value.to_string());
        StringId(self.strings.len() as u32 - 1)
    }

    /// Adds a canonical union layout to this module, reusing an existing
    /// entry when its logical alternatives and module-local references match.
    pub fn intern_union_type(
        &mut self,
        layout: crate::UnionTypeLayout,
    ) -> Result<u32, crate::UnionMetadataError> {
        layout.validate()?;
        if let Some(representation) = layout.representation_layout
            && self.union_types.iter().any(|existing| {
                existing.representation_layout == Some(representation)
                    && existing.canonical_alternatives != layout.canonical_alternatives
            })
        {
            return Err(crate::UnionMetadataError::CanonicalIdentityCollision);
        }
        if let Some((index, existing)) = self
            .union_types
            .iter_mut()
            .enumerate()
            .find(|(_, existing)| existing.canonical_alternatives == layout.canonical_alternatives)
        {
            if existing.alternatives != layout.alternatives
                || existing.representation_layout != layout.representation_layout
            {
                return Err(crate::UnionMetadataError::CanonicalIdentityCollision);
            }
            let mut aliases = existing.source_aliases.clone();
            aliases.extend(layout.source_aliases);
            aliases.sort();
            aliases.dedup();
            if aliases.len() > 256 {
                return Err(crate::UnionMetadataError::TooManySourceAliases);
            }
            existing.source_aliases = aliases;
            return u32::try_from(index)
                .map_err(|_| crate::UnionMetadataError::TooManyAlternatives);
        }
        let index = u32::try_from(self.union_types.len())
            .map_err(|_| crate::UnionMetadataError::TooManyAlternatives)?;
        self.union_types.push(layout);
        Ok(index)
    }

    /// Interns a `Pointer<T>` pointee type, returning the id
    /// [`IrType::Pointer`] carries.
    pub fn intern_pointer_type(&mut self, pointee: IrType) -> u32 {
        if let Some(index) = self.pointer_types.iter().position(|&t| t == pointee) {
            return index as u32;
        }
        self.pointer_types.push(pointee);
        (self.pointer_types.len() - 1) as u32
    }

    /// Interns a `Channel<T>` element type, returning the id its endpoint
    /// [`IrType::Channel`] carries.
    pub fn intern_channel_type(&mut self, element: IrType) -> u32 {
        if let Some(index) = self.channel_types.iter().position(|&t| t == element) {
            return index as u32;
        }
        self.channel_types.push(element);
        (self.channel_types.len() - 1) as u32
    }

    /// Interns a `Weak<T>` referent type, returning the id
    /// [`IrType::Weak`] carries.
    pub fn intern_weak_type(&mut self, referent: IrType) -> u32 {
        if let Some(index) = self.weak_types.iter().position(|&t| t == referent) {
            return index as u32;
        }
        self.weak_types.push(referent);
        (self.weak_types.len() - 1) as u32
    }

    /// Interns a `NativeSlice<T>` element type, returning the id
    /// [`IrType::NativeSlice`] carries.
    pub fn intern_native_slice_type(&mut self, element: IrType) -> u32 {
        if let Some(index) = self.native_slice_types.iter().position(|&t| t == element) {
            return index as u32;
        }
        self.native_slice_types.push(element);
        (self.native_slice_types.len() - 1) as u32
    }

    /// Interns a `NativeSliceMut<T>` element type, returning the id
    /// [`IrType::NativeSliceMut`] carries.
    pub fn intern_native_slice_mut_type(&mut self, element: IrType) -> u32 {
        if let Some(index) = self
            .native_slice_mut_types
            .iter()
            .position(|&t| t == element)
        {
            return index as u32;
        }
        self.native_slice_mut_types.push(element);
        (self.native_slice_mut_types.len() - 1) as u32
    }

    /// Interns a `Dependent<T>` element type, returning the id
    /// [`IrType::Dependent`] carries.
    pub fn intern_dependent_type(&mut self, element: IrType) -> u32 {
        if let Some(index) = self.dependent_types.iter().position(|&t| t == element) {
            return index as u32;
        }
        self.dependent_types.push(element);
        (self.dependent_types.len() - 1) as u32
    }

    /// Interns a `Pin<T>` referent type, returning the id [`IrType::Pin`]
    /// carries.
    pub fn intern_pin_type(&mut self, referent: IrType) -> u32 {
        if let Some(index) = self.pin_types.iter().position(|&t| t == referent) {
            return index as u32;
        }
        self.pin_types.push(referent);
        (self.pin_types.len() - 1) as u32
    }
}

/// A function in IR form.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Function {
    pub name: String,
    pub params: Vec<SlotId>,
    pub return_type: IrType,
    /// Local storage: parameters and variables. Reading and writing them goes
    /// through `Load` and `Store`.
    pub slots: Vec<Slot>,
    pub blocks: Vec<Block>,
    /// The block execution starts at.
    pub entry: BlockId,
    pub span: Span,
    /// The static shadow-stack root descriptor (`fase-4e-colector-mark-sweep`,
    /// design D2): every slot — named or D4's synthetic ones — whose type is
    /// [`IrType::is_managed_reference`]. Codegen turns this into the actual
    /// root addresses pushed at function entry and popped before every
    /// `Terminator::Return`.
    pub gc_roots: Vec<SlotId>,
}

impl Module {
    /// The requester written at `span`, if it has one. Compiler-made code
    /// carries an empty span; it takes no authority of the application from
    /// that, but a package's own file still names the package.
    pub fn requester_at(&self, span: Span) -> Option<&str> {
        if let Some(requester) = &self.requester {
            return Some(requester);
        }
        self.source_packages
            .get(&span.file)
            .map(String::as_str)
            .filter(|&package| span.start != span.end || package != APPLICATION_REQUESTER)
    }
}

impl Function {
    pub fn block(&self, id: BlockId) -> Option<&Block> {
        // A block is usually in the place that its number says.
        let there = self.blocks.get(id.0 as usize).filter(|b| b.id == id);
        there.or_else(|| self.blocks.iter().find(|b| b.id == id))
    }

    pub fn slot(&self, id: SlotId) -> Option<&Slot> {
        self.slots.get(id.0 as usize)
    }
}

/// Local storage for a variable or parameter.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Slot {
    pub name: String,
    pub ty: IrType,
    pub span: Span,
}

/// The name of the slot that only keeps a managed value alive: it is written
/// once, where the value is produced, and never read.
pub const ROOT_SLOT: &str = "<gc_root>";

/// A basic block: a straight-line sequence ending in exactly one terminator.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub id: BlockId,
    pub instructions: Vec<Instruction>,
    /// `None` only while the block is under construction. Well-formed IR has a
    /// terminator on every block, and the verifier enforces it.
    pub terminator: Option<Terminator>,
}

impl Block {
    pub fn new(id: BlockId) -> Self {
        Self {
            id,
            instructions: Vec::new(),
            terminator: None,
        }
    }
}

/// An instruction that may produce a value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Instruction {
    /// Value produced. `None` for instructions executed for their effect.
    pub result: Option<ValueId>,
    pub kind: InstKind,
    pub ty: IrType,
    /// Source location that produced it.
    ///
    /// Required by `ZIRK_COMPILER_SPEC.md` section 11: without it the faithful
    /// mapping back to `.zrk` that the debugger needs is impossible.
    pub span: Span,
}

impl Instruction {
    /// Whether the instruction requires storage from the runtime.
    ///
    /// See [`IrType::needs_allocation`] for why this is expressed abstractly.
    pub fn allocates(&self) -> bool {
        matches!(
            self.kind,
            InstKind::Alloc(_)
                | InstKind::Concat { .. }
                | InstKind::ConcatParts(_)
                | InstKind::Repeat { .. }
        ) || (matches!(self.kind, InstKind::ConstString(_) | InstKind::ToString(_))
            && self.ty.needs_allocation())
    }
}

/// The runtime function a [`InstKind::NetworkOperation`] calls. Each is apart
/// so that a program links only the code it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NetworkEntry {
    /// All of `std.net`. Only packages made before the entries below have it.
    General,
    Addresses,
    Dns,
    Tls,
    TlsConfiguration,
    HttpCookies,
    HttpClient,
    HttpServer,
}

/// What an instruction does.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum InstKind {
    /// Creates the GC mutex cell for one project global from its manifest
    /// default. Initialization is emitted before imported module bodies.
    ProjectGlobalInit {
        global: u32,
        /// Rooted staging slot for the initializer value. Global allocation
        /// may collect, so the value must remain visible to the shadow stack.
        value_slot: SlotId,
    },
    /// Reads a project global into an independent snapshot. The backend writes
    /// the payload to `out` while holding the cell lock.
    ProjectGlobalGet {
        global: u32,
        out: SlotId,
    },
    /// Replaces a project global payload under its cell lock.
    ProjectGlobalSet {
        global: u32,
        value: Operand,
        event: Option<ProjectGlobalWatchEvent>,
    },
    /// Atomically captures a project-global value and registers a bounded
    /// change channel while the global cell is locked. Writes snapshot,
    /// token, and revision to caller-owned rooted slots; produces runtime
    /// status as I32.
    ProjectGlobalWatchSubscribe {
        global: u32,
        channel: Operand,
        snapshot_out: SlotId,
        token_out: SlotId,
        revision_out: SlotId,
    },
    /// Receives the next queued `GlobalChange<T>` object pointer without
    /// blocking. Writes it to `out` and returns the runtime watch status.
    ProjectGlobalWatchNext {
        token: Operand,
        out: SlotId,
    },
    /// Closes a project-global subscription token and releases its channel
    /// root. Repeated close calls are harmless.
    ProjectGlobalWatchClose {
        token: Operand,
    },
    /// Abstract lock ownership marker. Source lowering remains gated until a
    /// runtime ABI and cleanup-edge implementation consume this operation.
    MutexAcquire {
        id: MutexId,
        mutex: SlotId,
    },
    /// Abstract lock release marker paired with `MutexAcquire`.
    MutexRelease {
        id: MutexId,
        mutex: SlotId,
    },
    /// Opens a lexical borrow region over the protected payload of `mutex`.
    /// The result must have type
    /// `BorrowedView { region, mutex_type }` and may only be consumed by the matching end.
    BorrowViewStart {
        region: u32,
        mutex: Operand,
    },
    /// Closes the region represented by `view`.
    BorrowViewEnd {
        view: Operand,
    },
    /// Loads the typed payload through a live mutex borrow capability.
    BorrowViewLoad {
        view: Operand,
    },
    /// Stores a value of the exact mutex payload type through a live borrow.
    BorrowViewStore {
        view: Operand,
        value: Operand,
    },
    /// Reads an inline field from a typed borrowed payload. Paths may cross
    /// Value layouts but never Enum layouts (which require a variant guard).
    BorrowViewFieldLoad {
        view: Operand,
        path: Vec<u32>,
    },
    /// Writes an inline field through a typed borrowed payload capability.
    BorrowViewFieldStore {
        view: Operand,
        path: Vec<u32>,
        value: Operand,
    },
    /// Calls a synchronous mutex callback through the runtime's scoped ABI.
    /// The callback layout has exactly one parameter: a BorrowedView tied to
    /// this handle's payload type. A non-Void callback result is written to
    /// `result_slot` by the generated adapter after the callback returns.
    MutexWithCall {
        mutex: Operand,
        callback: Operand,
        layout: u32,
        result_slot: Option<SlotId>,
        mode: LockMode,
    },
    /// Publishes the value of a `Once<T>` cell unless it already has one,
    /// waiting while another task initializes it. `callback` takes no
    /// parameters and returns the payload; nothing is published when it leaves
    /// a pending exception. Produces the runtime status.
    OnceInit {
        once: Operand,
        callback: Operand,
        layout: u32,
    },
    /// One operation on a `Semaphore` or `Barrier` gate. Produces the runtime
    /// status, which also carries the outcome of the operation.
    SyncGate {
        gate: Operand,
        op: GateOp,
    },
    /// Allocates a GC-managed mutex containing an inline payload. The backend
    /// roots every managed reference in its staging value across allocation.
    MutexNew {
        /// `None` for a `Once<T>`, whose payload starts zeroed.
        payload: Option<Operand>,
        mutex_type: u32,
        kind: SyncKind,
        object_slot: SlotId,
    },
    /// Polls the runtime safepoint on an ordinary control-flow back-edge.
    /// This has no operands or result; backend emission maps it to the
    /// existing `zirk_rt_safepoint_poll` runtime ABI call.
    SafepointPoll,
    ConstInt(i128),
    ConstBool(bool),
    /// Allocates a source-language Atomic<T> as a GC-managed object. The
    /// runtime writes it directly to `object`, which must be a rooted slot
    /// of `Atomic(kind)`. Produces the runtime status (0 on success).
    AtomicNew {
        kind: crate::AtomicKind,
        value: Operand,
        object: SlotId,
    },
    /// Managed Atomic scalar load. `order=None` means SeqCst; otherwise the
    /// order operand is the AtomicOrder enum discriminant. Writes `out` and
    /// returns an i32 runtime status.
    AtomicLoad {
        object: Operand,
        order: Option<Operand>,
        out: SlotId,
    },
    /// Managed Atomic scalar store. `order=None` means SeqCst; returns i32
    /// runtime status.
    AtomicStore {
        object: Operand,
        value: Operand,
        order: Option<Operand>,
    },
    /// Managed Atomic exchange. Writes the previous scalar value to `out`
    /// and returns i32 runtime status.
    AtomicExchange {
        object: Operand,
        value: Operand,
        order: Option<Operand>,
        out: SlotId,
    },
    /// Managed Atomic integer fetch-add. Writes the previous value to `out`.
    AtomicFetchAdd {
        object: Operand,
        value: Operand,
        order: Option<Operand>,
        out: SlotId,
    },
    /// Managed Atomic integer fetch-sub. Writes the previous value to `out`.
    AtomicFetchSub {
        object: Operand,
        value: Operand,
        order: Option<Operand>,
        out: SlotId,
    },
    /// Managed compare-exchange. On success writes the observed value and
    /// exchanged flag to output slots; lowerer builds Result<T,T> only after
    /// checking the returned status.
    AtomicCompareExchange {
        object: Operand,
        current: Operand,
        new_value: Operand,
        success_order: Operand,
        failure_order: Operand,
        observed: SlotId,
        exchanged: SlotId,
    },
    /// Materializes a string literal. This is the only allocating operation of
    /// the subset, and it is expressed without naming a memory strategy.
    ConstString(StringId),
    /// Materializes a character literal (roadmap Phase 3b) — a separate
    /// instruction from `ConstString`, even though both build from the same
    /// module string table through the same runtime constructor (ADR-014),
    /// so the verifier can keep telling a `Char` value apart from a `String`
    /// one by the instruction that produced it, not only by `inst.ty`.
    ConstChar(StringId),
    /// `fatalError(message)` (roadmap Phase 4a, `ZIRK_LANGUAGE_SPEC.md`
    /// section 9): reports `message` and terminates the process — the same
    /// controlled-abort pattern every checked arithmetic/cast operation has
    /// used since Phase 1, generalized to an arbitrary program-supplied
    /// message instead of a fixed compiler-chosen cause. Declares
    /// `IrType::Never`; the block it is in always ends in
    /// `Terminator::Unreachable` immediately after, since control never
    /// returns to whatever instruction would otherwise follow.
    FatalError(Operand),
    /// Records `Operand` as the pending exception (roadmap Phase 4b) —
    /// `throw`'s own lowering, right before the current function's own
    /// early `Terminator::Return` (unlike `FatalError`, this returns
    /// normally rather than aborting the process; see
    /// `zirk-runtime/src/exceptions.rs`'s own doc comment for the whole
    /// propagation mechanism, design decision D1 of
    /// `fase-4b-excepciones`).
    Throw(Operand),
    /// Attaches `suppressed` to `exception` before it is thrown (roadmap
    /// Phase 4b). Emitted only when a `throw` occurs inside an active `catch`.
    SetSuppressed {
        exception: Operand,
        suppressed: Operand,
    },
    /// Returns the `String` stack trace of `exception`, building it lazily
    /// and caching the result in the runtime (roadmap Phase 4b).
    StackTrace(Operand),
    /// Returns the `Throwable?` suppressed by `exception`, or absent if
    /// none was set (roadmap Phase 4b).
    Suppressed(Operand),
    /// Whether an exception is pending (roadmap Phase 4b), `IrType::Boolean`
    /// — emitted right after a call to a function/method that can throw.
    HasPendingException,
    /// Whether the active cancellation token is set (roadmap Phase 4c,
    /// `phase-4c-resources`) — consulted before a resource `close()` action.
    /// Produces `IrType::Boolean`.
    IsCancelled,
    /// Whether the running stack is too deep for another activation.
    StackExhausted,
    /// Temporarily suppresses cancellation delivery while generated cleanup
    /// code runs. Enter/exit are paired by cancellation lowering.
    CancelShieldEnter,
    CancelShieldExit,
    /// Takes the pending exception, clearing the slot (roadmap Phase 4b) —
    /// a matching `catch`'s own lowering, right after `IsInstance` confirms
    /// it. Typed as whichever class the matching `catch` declared: the
    /// pointer is type-erased at the runtime boundary, but `IsInstance`
    /// already proved it fits.
    TakePendingException,
    /// Byte offset of the `index`-th grapheme in `string`, or `-1` if `index`
    /// is past the end (roadmap Phase 4e, `String[index]` read-only grapheme
    /// access). Used together with `GraphemeLenAt` and `GraphemeSlice`.
    StringGraphemeOffset {
        string: Operand,
        index: Operand,
    },
    /// Byte length of the grapheme at `offset` within `string`, or `-1` past
    /// the end (roadmap Phase 3b, task 6.3: `for ... in` over `String`
    /// produces `Char`). `offset` is threaded as an ordinary `Int64`
    /// loop-private value — the same shape a range loop already threads its
    /// own counter with — so this needs no instruction that mutates
    /// anything; it only ever answers a question.
    GraphemeLenAt {
        string: Operand,
        offset: Operand,
    },
    /// Builds a `Char` from the grapheme at byte range `[offset, offset +
    /// len)` — the `len` a prior `GraphemeLenAt` at the same `offset`
    /// already confirmed is exactly one grapheme.
    GraphemeSlice {
        string: Operand,
        offset: Operand,
        len: Operand,
    },

    /// Reads a slot.
    Load(SlotId),
    /// Writes a slot.
    Store(SlotId, Operand),

    /// Obtains storage for an object of the given layout.
    ///
    /// Expressed as "give me an object of this type", not as "reserve these
    /// bytes here": the strategy behind it belongs to the runtime, and naming
    /// one here is exactly what ADR-003 forbids the IR to do.
    Alloc(u32),
    /// Builds an inline tuple value from its elements in declaration order.
    BuildValue {
        class: u32,
        fields: Vec<Operand>,
    },
    /// Builds an algebraic enum value: the discriminant of `variant`, plus
    /// its own associated fields in declared order — everywhere else in the
    /// flattened payload is left undefined and never read (roadmap task 11.3).
    BuildEnum {
        enum_id: u32,
        variant: u32,
        fields: Vec<Operand>,
    },
    /// Injects an exactly typed payload into a canonical source union.
    UnionInject {
        union_id: u32,
        alternative: u32,
        payload: Operand,
    },
    /// Reads the active source-union tag as UInt32.
    UnionTag(Operand),
    /// Validates the active tag and projects the selected alternative.
    UnionProject {
        value: Operand,
        union_id: u32,
        alternative: u32,
    },
    /// Reads the discriminant of an algebraic enum value (roadmap task
    /// 11.3) — a traditional enum's own `Int32` value already is one, so
    /// only `IrType::Enum` needs this.
    Discriminant(Operand),
    /// `value as Target`: confirms at runtime that `value`'s actual class is
    /// `target_class` or one of its ancestors, terminating the process if
    /// not (roadmap task 11.6) — see [`ObjectLayout::ancestors`]. Produces
    /// the same pointer unchanged; only its declared type differs from
    /// `value`'s.
    CheckedCast {
        object: Operand,
        target_class: u32,
    },
    /// A value nothing may read (roadmap Phase 4b) — the placeholder
    /// `throw`'s own early `Terminator::Return` needs when the enclosing
    /// function's return type has no cheap zero value
    /// ([`Lowering::default_value`] covers Int/Float/Boolean/String/
    /// Nullable; this covers everything else). Sound only because the
    /// caller checks `zirk_rt_has_pending_exception()` before ever looking
    /// at what a `throws` call returned — LLVM's own `undef`, the same
    /// escape hatch codegen already reaches for elsewhere when a value is
    /// built field-by-field and momentarily incomplete.
    Undefined,
    /// A use of a value that the optimizer cannot see into, so that the work
    /// computing it stays: what a benchmark measures.
    Keep(Operand),
    /// `catch Type(name)`'s own runtime test (roadmap Phase 4b): whether
    /// `object`'s actual class is `target_class` or one of its ancestors —
    /// [`InstKind::CheckedCast`]'s own question, but answered rather than
    /// asserted, since a `catch` that does not match must keep running (try
    /// the next `catch`, or re-propagate) rather than terminate the process.
    IsInstance {
        object: Operand,
        target_class: u32,
    },
    /// The position in `classes` of the class `object` was built as
    /// (`std.reflect`), as an `Int32`. A value that is no class instance is
    /// `-1` when `open`. Any other value outside `classes` stops the program:
    /// its identity is not known here.
    ClassIndex {
        object: Operand,
        classes: Vec<u32>,
        open: bool,
    },
    /// Reinterprets an object or contract reference as a different, wider
    /// static type the checker already proved it fits — a subclass accepted
    /// where its base is expected, or a class accepted where a contract it
    /// implements is. No runtime work: an object's address does not change
    /// shape, only which methods a static type promises change with it.
    Retype(Operand),
    /// `value as <a different integer width>` (roadmap Phase 3b, task 4.3):
    /// truncates or sign/zero-extends to the destination's own width,
    /// exactly like Rust's own `as` between integers — unchecked, the
    /// explicit half of the widening/narrowing rule (`Type::accepts`
    /// covers the implicit, always-safe half). Codegen reads the *source*
    /// operand's own signedness from its recorded type to choose sign- vs
    /// zero-extension when widening; truncation needs no such choice.
    IntCast(Operand),
    /// Reads the `i64` word a `Map`/`Set` stores back as the key/element's
    /// own type (`universal-to-string-and-multiline-strings`): the inverse
    /// of the sign-extension/`ptr_to_int` codegen applies at
    /// `MapSet`/`SetAdd` — truncation to narrower integers, `int_to_ptr`
    /// for reference types, exactly the conversion `MapGet` performs
    /// inline for values. The instruction's own `ty` is the destination.
    WordCast(Operand),
    /// A fractional or scientific literal (roadmap Phase 3b). The text is
    /// carried verbatim rather than parsed to `f64` here, for the same
    /// reason `zirk_ast::FloatLit` keeps it as text: `Float128` may exceed
    /// what an `f64` represents exactly, and codegen parses this same text
    /// once, at its own destination width, through LLVM's own literal
    /// parser — never through a Rust float in between.
    ConstFloat(FloatWidth, String),
    /// `value as <a different Float width>` (roadmap Phase 3b, task 4.3/5):
    /// truncates (`fptrunc`) or extends (`fpext`) to the destination width,
    /// unchecked — narrowing may lose precision or overflow to an infinity,
    /// the explicit half of the widening/narrowing rule the same way
    /// [`InstKind::IntCast`] is for integers.
    FloatCast(Operand),
    /// An integer operand implicitly widened to a `Float` width before a
    /// mixed-type arithmetic operator (`ZIRK_LANGUAGE_SPEC.md` section 3:
    /// "mixed integer and Float arithmetic produces Float"), or an explicit
    /// `as` from an integer to a `Float` — `sitofp`/`uitofp`, chosen by the
    /// source operand's own recorded signedness. Always exact: a `Float`
    /// width wide enough to hold every value of the specific integer width
    /// involved is not guaranteed by this instruction alone, so — like every
    /// other conversion in this family — precision loss is possible and
    /// accepted, not prevented.
    IntToFloat(Operand),
    /// `value as <an integer width>` from a `Float` operand — `fptosi`/
    /// `fptoui`, chosen by the *destination*'s signedness. Unchecked: a
    /// `Float` value outside the destination's representable range is
    /// undefined at the LLVM level exactly like Rust's own lossy `as`
    /// between float and integer, and is accepted on the same footing as
    /// every other explicit conversion in this family (roadmap Phase 3b).
    FloatToInt(Operand),
    /// An exact base-ten `Float` literal (surface name `Float`). The digits,
    /// point and exponent are carried verbatim; the runtime parses them into
    /// a `{ i128, i8 }` at codegen through `zirk_rt_decimal_from_literal`.
    ConstDecimal(String),
    /// An integer operand converted to an exact `Float` — always exact
    /// (every integer is a terminating decimal). Emitted for `Int -> Float`
    /// assignment/argument and for the integer operand of mixed
    /// `Int`/`Float` arithmetic. Lowers to `zirk_rt_decimal_from_i128`.
    IntToDecimal(Operand),
    /// `IntN(value)` / `value as <an integer width>` from an exact Decimal —
    /// truncates toward zero and rejects an out-of-range result.
    /// Lowers to `zirk_rt_decimal_to_i128_checked` then an integer cast.
    DecimalToInt(Operand),
    /// `Float(x)` / `x as Float*` from an exact `Decimal` — may
    /// lose precision. Lowers to `zirk_rt_decimal_to_f64` then a float cast.
    DecimalToFloat(Operand),
    /// `Decimal(x)` / `x as Decimal` from a `Float` — checked: a
    /// non-finite input is a controlled runtime error. Lowers to
    /// `zirk_rt_decimal_from_f64`.
    FloatToDecimal(Operand),
    /// `String + String`.
    Concat {
        left: Operand,
        right: Operand,
    },
    /// Three or more `String`s concatenated at once, in order: interpolation
    /// and chains of `+`.
    ConcatParts(Vec<Operand>),
    /// `String * Integer`, in either operand order.
    Repeat {
        string: Operand,
        count: Operand,
    },
    /// Calls method `index` of `contract` through the object's table for it.
    ///
    /// Which table that is cannot be known statically — the whole point of a
    /// contract — so the descriptor is searched at the call.
    CallContract {
        object: Operand,
        contract: u32,
        index: u32,
        /// Index into the contract table's monomorphized entries, when this
        /// call inferred all method-local type arguments.
        specialization: Option<u32>,
        args: Vec<Operand>,
    },
    /// Calls method `index` through the object's own table.
    ///
    /// Emitted only where the target is not statically known — that is, where
    /// some subclass redefines the method. Anything else is an ordinary call.
    CallVirtual {
        object: Operand,
        index: u32,
        args: Vec<Operand>,
    },
    /// Reads field `index` of an object, header excluded.
    LoadField {
        object: Operand,
        index: u32,
    },
    /// Writes field `index` of an object.
    StoreField {
        object: Operand,
        index: u32,
        value: Operand,
    },
    /// Allocates an open, reference-identity object with no declared fields.
    ObjectNew,
    /// Seals an object's complete current key set. Returns zero on success.
    ObjectSeal {
        object: Operand,
    },
    /// Tests whether a boxed Dynamic payload is an object reference. A failed
    /// check is represented as an absent nullable Object.
    DynamicObjectUnbox {
        value: Operand,
    },
    /// Validates required object properties and seals the shared key set.
    /// Returns zero on success and a nonzero status on structural mismatch.
    ObjectConform {
        object: Operand,
        contract: u32,
        requirements: Vec<ObjectConformanceRequirement>,
    },
    /// Copies a statically typed scalar or managed reference into a tagged
    /// Dynamic runtime box.
    DynamicPack {
        value: Operand,
    },
    /// Checks the runtime tag of a boxed Dynamic value against a concrete IR type.
    DynamicIsType {
        value: Operand,
        tag: u32,
    },
    /// Extracts a Dynamic payload after a successful exact-tag check.
    DynamicUnbox {
        value: Operand,
        tag: u32,
    },
    /// Inserts or replaces one tagged property on an open object.
    ObjectSet {
        object: Operand,
        key: Operand,
        value: Operand,
    },
    /// Reads one own property from an open object. Missing properties are
    /// represented as a nullable Dynamic and must be checked by lowering.
    ObjectGet {
        object: Operand,
        key: Operand,
    },
    /// Applies an object's own properties to a destination in source order.
    ObjectMerge {
        destination: Operand,
        source: Operand,
    },
    /// Creates a shallow object copy while omitting the selected own keys.
    ObjectRest {
        object: Operand,
        excluded_keys: Vec<Operand>,
    },
    /// Serializes a tagged Dynamic JSON tree. Unsupported values, cycles, and
    /// resource-limit violations return an absent nullable String.
    JsonStringifyDynamic {
        value: Operand,
    },
    /// Serializes a tagged Dynamic JSON tree with deterministic indentation.
    /// Unsupported values, cycles, and default-limit violations return an
    /// absent nullable String.
    JsonStringifyDynamicPretty {
        value: Operand,
    },
    /// Canonicalizes a Dynamic JSON tree using RFC 8785 JCS. Unsupported
    /// values, out-of-domain numbers, and resource-limit violations return
    /// an absent nullable String.
    JsonCanonicalizeDynamic {
        value: Operand,
    },
    /// Serializes Dynamic JSON values under caller-selected bounded limits.
    JsonStringifyDynamicWithLimits {
        value: Operand,
        max_document_bytes: Operand,
        max_nesting_depth: Operand,
        max_string_bytes: Operand,
        max_container_items: Operand,
        max_number_bytes: Operand,
    },
    /// Creates the tagged Dynamic value for JSON `null` without parsing text.
    JsonNullDynamic,
    /// Parses JSON text into tagged Dynamic values, using the interned
    /// `List<Dynamic>` layout for array nodes. Invalid input returns absence.
    JsonParseDynamic {
        document: Operand,
        list_dynamic_id: u32,
    },
    /// Parses JSON5 into the ordinary tagged Dynamic model.
    Json5ParseDynamic {
        document: Operand,
        list_dynamic_id: u32,
    },
    /// Parses strict JSON with caller-selected limits already validated
    /// against runtime-core's hard ceilings.
    JsonParseDynamicWithLimits {
        document: Operand,
        list_dynamic_id: u32,
        max_document_bytes: Operand,
        max_nesting_depth: Operand,
        max_string_bytes: Operand,
        max_container_items: Operand,
        max_number_bytes: Operand,
    },
    /// Creates an opaque reader handle whose source chunks are parsed through
    /// a bounded channel rather than concatenated into a full document.
    JsonStreamReaderCreate {
        max_document_bytes: Operand,
        max_nesting_depth: Operand,
        max_string_bytes: Operand,
        max_container_items: Operand,
        max_number_bytes: Operand,
    },
    /// Pushes one text chunk into an incremental JSON reader. False indicates
    /// a stale handle or a reader that has already failed/finished.
    JsonStreamReaderPush {
        handle: Operand,
        chunk: Operand,
    },
    /// Pushes raw bytes (which may split a UTF-8 scalar across chunks) into an
    /// incremental JSON reader.
    JsonStreamReaderPushBytes {
        handle: Operand,
        chunk: Operand,
    },
    /// Finishes a reader handle and materializes its validated Dynamic value.
    JsonStreamReaderFinish {
        handle: Operand,
        list_dynamic_id: u32,
    },
    /// Cancels and releases an incremental reader handle.
    JsonStreamReaderCancel {
        handle: Operand,
    },
    /// Starts bounded, pull-based JSON serialization from a Dynamic value.
    JsonStreamWriterCreate {
        value: Operand,
        max_chunk_bytes: Operand,
        max_document_bytes: Operand,
        max_nesting_depth: Operand,
        max_string_bytes: Operand,
        max_container_items: Operand,
        max_number_bytes: Operand,
        list_dynamic_id: u32,
    },
    /// Pulls the next writer chunk: 0 data, 1 end, 2 serialization error.
    JsonStreamWriterNextStatus {
        handle: Operand,
        max_chunk_bytes: Operand,
    },
    /// Takes the chunk produced by the immediately preceding status call.
    JsonStreamWriterTake {
        handle: Operand,
    },
    /// Cancels and releases an incremental JSON writer.
    JsonStreamWriterCancel {
        handle: Operand,
    },
    /// Selects an RFC 6901 pointer from an ordinary Dynamic JSON value.
    /// Invalid pointers or values return absence.
    JsonPointerDynamic {
        value: Operand,
        pointer: Operand,
        list_dynamic_id: u32,
    },
    /// Classifies an already-failed JSON Pointer lookup: 1 syntax, 2 array
    /// index, 3 missing path, 4 wrong container, 5 unrepresentable value.
    JsonPointerErrorKind {
        value: Operand,
        pointer: Operand,
    },
    /// Selects an RFC 9535 JSONPath result into a managed `List<Dynamic>`.
    /// Invalid inputs return absence; `JsonPathErrorKind` classifies it.
    JsonPathDynamic {
        value: Operand,
        query: Operand,
        list_dynamic_id: u32,
    },
    /// Classifies an RFC 9535 query failure: 1 syntax, 2 function, 3 limits,
    /// and 4 a Dynamic value that cannot be represented as JSON.
    JsonPathErrorKind {
        value: Operand,
        query: Operand,
    },
    /// Makes or uses the indexed document that generated JSON codecs decode
    /// from, or the writer they encode with. See [`JsonTapeOp`] for the operands of each operation.
    JsonTape {
        op: JsonTapeOp,
        operands: Vec<Operand>,
    },
    /// Validates a Dynamic JSON value against a bounded Draft 2020-12 schema
    /// and returns validation issues in a nullable `List<Dynamic>`.
    JsonSchemaValidateDynamic {
        value: Operand,
        schema: Operand,
        /// Optional Dynamic object mapping canonical resource URIs to schema
        /// documents. `None` rejects all external references.
        resolver: Option<Operand>,
        list_dynamic_id: u32,
    },

    Unary {
        op: UnaryOp,
        operand: Operand,
    },
    Binary {
        op: BinaryOp,
        left: Operand,
        right: Operand,
    },
    /// Overflow detection for integer `+`, `-`, and `*` (roadmap Phase 4b):
    /// uses LLVM's `llvm.*.with.overflow` intrinsics and returns the
    /// `overflowed` flag as a `Boolean`. The matching arithmetic result is
    /// computed separately by `InstKind::Binary` on the non-failing path.
    CheckedArithmetic {
        op: BinaryOp,
        left: Operand,
        right: Operand,
        signed: bool,
    },

    Call {
        callee: String,
        args: Vec<Operand>,
    },
    /// Converts a value into a `String`.
    ///
    /// `ZIRK_STDLIB_SPEC.md` section 3 states that every printable value goes
    /// through `to_string(): String`. Making the conversion explicit in the IR
    /// is what keeps `Println` receiving a `String` always, and it is the shape
    /// that becomes a real trait call once traits exist in Phase 3.
    ToString(Operand),
    /// `Float128.format(spec)` formats the binary128 bits directly.
    Float128Format {
        value: Operand,
        spec: Operand,
    },
    /// `stdout.println`, an intrinsic while there is no stdlib (design D4).
    ///
    /// Its operand is **always** a `String`: the lowering inserts a `ToString`
    /// when it is not, and the verifier enforces it.
    Println(Operand),
    /// `stdout.print`, using the same already-converted `String` contract as
    /// `Println` but without appending a platform line break.
    Print(Operand),
    /// `stderr.println`, with the same rendering contract as `stdout`.
    PrintlnStderr(Operand),
    /// `stderr.print`, with the same rendering contract as `stdout`.
    PrintStderr(Operand),
    /// `stdout.flush()`: `0` on success, mapped by codegen/interpreter to
    /// `Result<Void, IoError>` — `Ok` on `0`, `Error(IoError.Io)` otherwise
    /// (`add-stdin-stdout-standard-library`, design D3). `enum_id` is the
    /// concrete `Result<Void, IoError>` instantiation the call site resolved
    /// (the same `IrType::Enum` id `BuildEnum` would use for a literal
    /// `Error(IoError.Io)` at this call site).
    FlushStdout {
        enum_id: u32,
    },
    /// `stderr.flush()`, otherwise identical to [`InstKind::FlushStdout`].
    FlushStderr {
        enum_id: u32,
    },

    /// `stdin.read_line_result()`: performs one real line read (native
    /// process stdin, or the interpreter's injected bounded fixture) and
    /// returns the already-tagged `ReadResult<String>` value directly.
    ///
    /// This does not go through [`InstKind::BuildEnum`] at the IR level: the
    /// discriminant and payload are only known once the host read actually
    /// happens, so codegen and the interpreter build the tagged value
    /// themselves from the host's outcome, reusing the same enum layout
    /// `BuildEnum` reads (`add-stdin-stdout-standard-library`, design D2).
    /// `enum_id` is `ReadResult<String>`'s concrete instantiation. The nested
    /// `error: IoError` field's own enum id is not carried separately: it is
    /// read off `enum_id`'s own `Error` variant field type, the same way any
    /// other consumer of `EnumLayout` would.
    StdinReadLineResult {
        enum_id: u32,
    },
    /// `stdin.read_char()`, otherwise identical in shape to
    /// [`InstKind::StdinReadLineResult`] but for `ReadResult<Char>`.
    StdinReadChar {
        enum_id: u32,
    },
    /// `stdin.read_bytes(max)`: bounded byte read, `ReadResult<Array<Byte>>`.
    /// `max` is the requested cap (`UInt64`).
    StdinReadBytes {
        max: Operand,
        enum_id: u32,
    },
    /// `stdin.read_exact(count)`: exact byte read, `Result<Array<Byte>,
    /// IoError>`. `count` is the requested length (`UInt64`).
    StdinReadExact {
        count: Operand,
        enum_id: u32,
    },
    /// `std.environment.Environment.get(name)`: checks the authenticated
    /// exact-name grant before performing the host lookup and returns a
    /// `Result<String, EnvironmentError>`.
    EnvironmentGet {
        name: Operand,
        enum_id: u32,
        secret: bool,
    },
    /// `std.environment.Environment.contains(name)`: checks the exact-name
    /// grant and host presence without constructing the host value in Zirk.
    EnvironmentContains {
        name: Operand,
        enum_id: u32,
    },
    /// `std.environment.Environment.list_names()`: returns a names-only list
    /// filtered by the authenticated effective environment grant.
    EnvironmentListNames {
        enum_id: u32,
    },
    /// Compiler-owned, closed `std.fs`/`std.path` host operation. The
    /// semantic checker records the exact bundled binding and its capability
    /// effects before lowering; `binding` is therefore an operation key, not
    /// a user-controlled symbol name.
    FilesystemCall {
        binding: String,
        args: Vec<Operand>,
    },
    /// Compiler-owned suspending `std.io` operation or `std.terminal`
    /// operation, keyed by its closed binding like [`Self::FilesystemCall`].
    StreamCall {
        binding: String,
        args: Vec<Operand>,
    },
    /// `TCPStream.connect_native(endpoint)`: checks the signed exact `tcp`
    /// origin grant before opening a socket and returns an opaque runtime
    /// handle through `Result<UInt64, TCPError>`.
    NetworkTcpConnect {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Resolves an exact granted origin into a bounded, validated list of IP
    /// address strings through the task-aware network reactor.
    NetworkDnsResolve {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Returns a bounded interface snapshot after checking its independent
    /// `network.inspect.interfaces` authority.
    NetworkInterfacesSnapshot {
        enum_id: u32,
    },
    /// Parses and canonicalizes an IP literal without performing DNS.
    NetworkIpAddressParse {
        value: Operand,
        enum_id: u32,
    },
    /// Canonicalizes a TCP host/port authority without performing DNS.
    NetworkTcpOriginNormalize {
        host: Operand,
        port: Operand,
        enum_id: u32,
    },
    /// Opens an authenticated TLS client stream under an exact HTTPS grant.
    NetworkTlsConnect {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Opens a TLS stream using explicitly supplied trusted root certificates.
    NetworkTlsConnectWithRoots {
        endpoint: Operand,
        roots_der: Operand,
        allow_tls12: Operand,
        enum_id: u32,
    },
    /// Opens an authenticated TLS client stream with application protocols.
    NetworkTlsConnectWithAlpn {
        endpoint: Operand,
        roots_der: Operand,
        allow_tls12: Operand,
        protocols: Operand,
        enum_id: u32,
    },
    /// Opens TLS using an explicit client identity for mutual authentication.
    NetworkTlsConnectWithClientIdentity {
        endpoint: Operand,
        roots_der: Operand,
        certificate_chain_der: Operand,
        private_key_der: Operand,
        allow_tls12: Operand,
        protocols: Operand,
        enum_id: u32,
    },
    /// Upgrades an already-authorized TCP resource after validating the exact
    /// HTTPS origin and peer address; the TCP handle transfers to TLS.
    NetworkTlsUpgradeTcp {
        tcp_handle: Operand,
        endpoint: Operand,
        roots_der: Operand,
        allow_tls12: Operand,
        protocols: Operand,
        enum_id: u32,
        stream_class_id: u32,
    },
    /// Binds a task-owned TLS server listener with an explicit DER identity.
    NetworkTlsListen {
        endpoint: Operand,
        certificate_chain_der: Operand,
        private_key_der: Operand,
        allow_tls12: Operand,
        http_alpn: bool,
        enum_id: u32,
    },
    /// Binds a TLS listener that requires certificates from explicit client roots.
    NetworkTlsListenWithClientAuth {
        endpoint: Operand,
        certificate_chain_der: Operand,
        private_key_der: Operand,
        client_roots_der: Operand,
        allow_tls12: Operand,
        enum_id: u32,
    },
    /// Accepts and authenticates a peer, wrapping the task-owned server stream
    /// in the public TLSStream class.
    NetworkTlsAccept {
        handle: Operand,
        shutdown_control: Option<Operand>,
        enum_id: u32,
        stream_class_id: u32,
    },
    /// Closes a TLS listener through its managed Resource adapter.
    NetworkTlsCloseListener {
        handle: Operand,
        enum_id: u32,
    },
    /// Reports whether the current task owns a live TLS listener handle.
    NetworkTlsListenerIsClosed {
        handle: Operand,
    },
    /// Reads a bounded TLS plaintext chunk while preserving EOF and failures.
    NetworkTlsRead {
        handle: Operand,
        max_bytes: Operand,
        enum_id: u32,
    },
    /// Writes all plaintext bytes with transport backpressure.
    NetworkTlsWriteAll {
        handle: Operand,
        bytes: Operand,
        enum_id: u32,
    },
    NetworkTlsShutdown {
        handle: Operand,
        enum_id: u32,
    },
    NetworkTlsClose {
        handle: Operand,
        enum_id: u32,
    },
    NetworkTlsIsClosed {
        handle: Operand,
    },
    /// Returns the numeric remote peer address for an owner-task TLS stream.
    NetworkTlsPeerAddress {
        handle: Operand,
        enum_id: u32,
    },
    /// Returns the ALPN protocol negotiated by an owner-task TLS stream.
    NetworkTlsNegotiatedAlpn {
        handle: Operand,
        enum_id: u32,
    },
    /// Returns the SHA-256 fingerprint of the validated TLS peer certificate.
    NetworkTlsPeerCertificateSha256 {
        handle: Operand,
        enum_id: u32,
    },
    /// Bounded task-aware TCP read. `TCPReadResult<Array<Byte>>` uses
    /// `Value`, `End`, and `Error` as its three runtime tags.
    NetworkTcpRead {
        handle: Operand,
        max_bytes: Operand,
        enum_id: u32,
    },
    /// One partial write over an owner-task TCP stream.
    NetworkTcpWrite {
        handle: Operand,
        bytes: Operand,
        enum_id: u32,
    },
    /// Writes all bytes with backpressure and returns `Result<Void, TCPError>`.
    NetworkTcpWriteAll {
        handle: Operand,
        bytes: Operand,
        enum_id: u32,
    },
    /// Half-close the write side of the TCP stream.
    NetworkTcpShutdown {
        handle: Operand,
        enum_id: u32,
    },
    /// Idempotently closes and releases a TCP stream handle.
    NetworkTcpClose {
        handle: Operand,
        enum_id: u32,
    },
    /// Reports whether the owner-task handle has already been closed.
    NetworkTcpIsClosed {
        handle: Operand,
    },
    /// Returns the numeric remote peer address for an owner-task TCP stream.
    NetworkTcpPeerAddress {
        handle: Operand,
        enum_id: u32,
    },
    /// Binds an owner-task listener under a separate exact listen grant.
    NetworkTcpListen {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Accepts a connection and wraps its opaque handle in a managed
    /// `TCPStream` owned by the current Zirk task.
    NetworkTcpAccept {
        handle: Operand,
        shutdown_control: Option<Operand>,
        enum_id: u32,
        stream_class_id: u32,
    },
    /// Closes an owner-task listener through its managed Resource adapter.
    NetworkTcpCloseListener {
        handle: Operand,
        enum_id: u32,
    },
    /// Reports whether the current task owns the listener handle.
    NetworkTcpListenerIsClosed {
        handle: Operand,
    },
    /// Opens a connected, owner-task UDP socket for an exact approved peer.
    NetworkUdpConnect {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Binds a UDP socket under a separate exact local listen grant.
    NetworkUdpBind {
        endpoint: Operand,
        enum_id: u32,
    },
    /// Sends one bounded UDP datagram and returns its byte count.
    NetworkUdpSend {
        handle: Operand,
        bytes: Operand,
        enum_id: u32,
    },
    /// Sends a datagram to an explicitly approved numeric peer.
    NetworkUdpSendTo {
        handle: Operand,
        bytes: Operand,
        endpoint: Operand,
        enum_id: u32,
    },
    NetworkUdpSendBroadcast {
        handle: Operand,
        bytes: Operand,
        endpoint: Operand,
        enum_id: u32,
    },
    NetworkUdpSendMulticast {
        handle: Operand,
        bytes: Operand,
        endpoint: Operand,
        enum_id: u32,
    },
    NetworkUdpJoinMulticast {
        handle: Operand,
        group: Operand,
        enum_id: u32,
    },
    NetworkUdpLeaveMulticast {
        handle: Operand,
        group: Operand,
        enum_id: u32,
    },
    /// Receives one bounded UDP datagram; a truncation is an error.
    NetworkUdpReceive {
        handle: Operand,
        max_bytes: Operand,
        enum_id: u32,
        datagram_class_id: u32,
    },
    /// Closes and releases an owner-task UDP socket.
    NetworkUdpClose {
        handle: Operand,
        enum_id: u32,
    },
    /// Returns the numeric local address for a UDP socket.
    NetworkUdpLocalAddress {
        handle: Operand,
        enum_id: u32,
    },
    /// Reports whether the current task owns a live UDP socket.
    NetworkUdpIsClosed {
        handle: Operand,
    },
    /// Opens a local byte stream under its exact endpoint connect grant.
    NetworkLocalConnect {
        endpoint: Operand,
        enum_id: u32,
        stream_class_id: u32,
    },
    /// Binds a local endpoint and optionally removes a confirmed stale socket.
    NetworkLocalBind {
        endpoint: Operand,
        remove_stale: Operand,
        enum_id: u32,
        listener_class_id: u32,
    },
    /// Accepts a local stream and wraps its owner-task handle.
    NetworkLocalAccept {
        handle: Operand,
        enum_id: u32,
        stream_class_id: u32,
    },
    /// Reads a bounded chunk from a local stream.
    NetworkLocalRead {
        handle: Operand,
        max_bytes: Operand,
        enum_id: u32,
    },
    /// Writes a chunk or all bytes to a local stream.
    NetworkLocalWrite {
        handle: Operand,
        bytes: Operand,
        enum_id: u32,
        write_all: bool,
    },
    /// Half-closes a local stream's write side.
    NetworkLocalShutdown {
        handle: Operand,
        enum_id: u32,
    },
    /// Closes/releases a local stream or listener resource.
    NetworkLocalClose {
        handle: Operand,
        enum_id: u32,
        listener: bool,
    },
    /// Reports whether the current task owns the local stream/listener handle.
    NetworkLocalIsClosed {
        handle: Operand,
        listener: bool,
    },
    /// Performs one permission-checked HTTP GET and builds the public
    /// `Result<HTTPResponse, HTTPError>` value from its bounded response.
    HttpGet {
        url: Operand,
        cached: bool,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends an explicit method with bounded body bytes and validated headers.
    HttpRequest {
        method: Operand,
        url: Operand,
        body: Operand,
        headers: Operand,
        validate_json: Operand,
        cached: bool,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Creates an opaque owner-task HTTP client handle.
    HttpClientCreate {
        max_origins: Operand,
        enum_id: u32,
    },
    /// Creates a client with independently configured connection and response timeouts.
    HttpClientCreateWithOptions {
        max_origins: Operand,
        connect_timeout_ms: Operand,
        response_headers_timeout_ms: Operand,
        response_idle_timeout_ms: Operand,
        protocol_code: Operand,
        enum_id: u32,
    },
    /// Creates a reusable HTTP client with an explicit DER trust store.
    HttpClientCreateWithTrustRoots {
        roots: Operand,
        max_origins: Operand,
        connect_timeout_ms: Operand,
        response_headers_timeout_ms: Operand,
        response_idle_timeout_ms: Operand,
        protocol_code: Operand,
        enum_id: u32,
    },
    /// Creates a reusable HTTP client with an explicitly permission-scoped proxy.
    HttpClientCreateWithProxy {
        proxy_url: Operand,
        proxy_credentials: Operand,
        max_origins: Operand,
        connect_timeout_ms: Operand,
        response_headers_timeout_ms: Operand,
        response_idle_timeout_ms: Operand,
        protocol_code: Operand,
        enum_id: u32,
    },
    /// Creates a reusable HTTP client with an explicit proxy and DER roots.
    HttpClientCreateWithProxyAndTrustRoots {
        proxy_url: Operand,
        proxy_credentials: Operand,
        roots: Operand,
        max_origins: Operand,
        connect_timeout_ms: Operand,
        response_headers_timeout_ms: Operand,
        response_idle_timeout_ms: Operand,
        protocol_code: Operand,
        enum_id: u32,
    },
    /// Sends a request through a reusable HTTP client handle.
    HttpClientRequest {
        handle: Operand,
        method: Operand,
        url: Operand,
        body: Operand,
        headers: Operand,
        validate_json: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends a producer-backed request through a reusable HTTP client.
    HttpClientRequestStream {
        handle: Operand,
        method: Operand,
        url: Operand,
        headers: Operand,
        callback: Operand,
        callback_layout: u32,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Enables cookies or closes a reusable HTTP client.
    HttpClientAction {
        handle: Operand,
        close: bool,
        clear_cookies: bool,
        enum_id: u32,
    },
    /// Opens a permission-checked HTTP/1.1 WebSocket client.
    HttpWebSocketConnect {
        url: Operand,
        origin: Operand,
        subprotocols: Operand,
        http3: bool,
        enum_id: u32,
    },
    /// Opens a WebSocket with an explicit bounded DER trust store.
    HttpWebSocketConnectWithTrustRoots {
        url: Operand,
        origin: Operand,
        subprotocols: Operand,
        roots_der: Operand,
        allow_tls12: Operand,
        http3: bool,
        enum_id: u32,
    },
    /// Sends one tagged, bounded WebSocket message record.
    HttpWebSocketSend {
        handle: Operand,
        record: Operand,
        enum_id: u32,
    },
    /// Receives one tagged WebSocket message record or clean end-of-stream.
    HttpWebSocketReceive {
        handle: Operand,
        enum_id: u32,
    },
    /// Closes a task-owned WebSocket client.
    HttpWebSocketClose {
        handle: Operand,
        enum_id: u32,
    },
    /// Sends a status-bearing WebSocket close frame and completes its handshake.
    HttpWebSocketCloseWith {
        handle: Operand,
        code: Operand,
        reason: Operand,
        enum_id: u32,
    },
    /// Sends a request with a SecretString revealed only into one validated
    /// HTTPS request header at the native transport boundary.
    HttpRequestSecret {
        method: Operand,
        url: Operand,
        body: Operand,
        headers: Operand,
        header_name: Operand,
        secret_value: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Performs one permission-checked HTTP HEAD and builds the public
    /// `Result<HTTPResponse, HTTPError>` value from its bounded response.
    HttpHead {
        url: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends the bounded standard QUERY form with a JSON query document.
    HttpQuery {
        url: Operand,
        query: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends a QUERY body using its caller-selected validated media type.
    HttpQueryWithContentType {
        url: Operand,
        query: Operand,
        content_type: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends a bounded UTF-8 text POST request.
    HttpPost {
        url: Operand,
        body: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends a bounded JSON POST request after runtime JSON validation.
    HttpPostJson {
        url: Operand,
        body: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Sends a bounded opaque byte POST request.
    HttpPostBytes {
        url: Operand,
        body: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Opens a GET whose bounded response body is exposed through a task-owned stream.
    HttpGetStream {
        url: Operand,
        headers: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Transfers a buffered response body into the common one-shot stream reader.
    HttpResponseToStream {
        status: Operand,
        body: Operand,
        headers: Operand,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Streams bounded chunks from a rooted Zirk callback into an HTTP request.
    HttpRequestStream {
        method: Operand,
        url: Operand,
        headers: Operand,
        callback: Operand,
        callback_layout: u32,
        result_callback: bool,
        enum_id: u32,
        response_class_id: u32,
    },
    /// Registers a bounded source callback for a server response body. The
    /// runtime retains the callable captures through an explicit GC root.
    HttpRegisterServerResponseProducer {
        callback: Operand,
        callback_layout: u32,
    },
    /// Reads one bounded chunk from a task-owned response stream.
    HttpResponseReadChunk {
        handle: Operand,
        max_bytes: Operand,
        enum_id: u32,
    },
    /// Consumes all remaining bytes from a task-owned response stream.
    HttpResponseReadAll {
        handle: Operand,
        enum_id: u32,
    },
    /// Reads the next complete SSE event from a task-owned HTTP stream.
    HttpResponseReadSseEvent {
        handle: Operand,
        enum_id: u32,
    },
    /// Returns the cumulative heartbeat comments observed by an SSE stream.
    HttpResponseSseHeartbeatCount {
        handle: Operand,
    },
    /// Explicitly closes a task-owned response stream.
    HttpResponseStreamClose {
        handle: Operand,
    },
    /// Parses a credential-free HTTP URL and returns its normalized String.
    HttpUrlNormalize {
        value: Operand,
        enum_id: u32,
    },
    /// Runs one cookie-jar or HTTP-client operation, returning a `Result`
    /// whose success value is a `String`. Only packages made before these had
    /// their own [`NetworkEntry`] have it.
    HttpValueOperation {
        op: Operand,
        handle: Operand,
        text: Operand,
        data: Operand,
        enum_id: u32,
    },
    /// Runs one `std.net` or `std.http` operation, returning a `Result` whose success value
    /// is a `String`.
    NetworkOperation {
        entry: NetworkEntry,
        op: Operand,
        handle: Operand,
        text: Operand,
        data: Operand,
        enum_id: u32,
    },
    /// Resolves a relative HTTP reference against an immutable absolute URL.
    HttpUrlResolve {
        base: Operand,
        reference: Operand,
        enum_id: u32,
    },
    /// Strictly decodes a bounded managed response byte array as UTF-8.
    HttpResponseText {
        body: Operand,
        enum_id: u32,
    },
    /// Reads all values for one case-insensitive response header name.
    HttpResponseHeaderValues {
        headers: Operand,
        name: Operand,
        enum_id: u32,
    },
    /// Matches one route pattern and returns a List<String> encoded as an
    /// empty list for no match or ["", name, value, ...] for a match.
    HttpRouteMatch {
        pattern: Operand,
        path: Operand,
    },
    /// Strictly parses a bounded URL-encoded form and returns a flat
    /// List<String> of alternating field names and values.
    HttpFormParse {
        body: Operand,
        content_type: Operand,
        enum_id: u32,
    },
    /// Parses a bounded multipart body and returns the bundled managed data
    /// object through compiler-constructed list fields.
    HttpMultipartParse {
        body: Operand,
        content_type: Operand,
        enum_id: u32,
        data_class_id: u32,
    },
    /// Allocates an executor-scoped, shareable HTTP server shutdown signal.
    HttpServerControlCreate,
    /// Requests idempotent shutdown through a previously created control.
    HttpServerControlRequestShutdown {
        handle: Operand,
    },
    /// Sets the request limits of the serving call that follows it on the
    /// same task.
    HttpServerApplyLimits {
        header_bytes: Operand,
        header_count: Operand,
        body_bytes: Operand,
        multipart_parts: Operand,
        handler_timeout_ms: Operand,
        /// 1 when the handler answers the requests whose body is refused.
        forward_refusals: Operand,
        /// What all the bodies of the server may hold at the same time.
        body_memory: Operand,
    },
    /// Parses one request from an accepted TCP stream, invokes a generated
    /// Zirk handler on the owning task stack, and serializes its response.
    HttpServerServeOnce {
        stream_handle: Operand,
        secure: bool,
        max_requests: Operand,
        require_http2: bool,
        callback: Operand,
        callback_layout: u32,
        request_class_id: u32,
        response_class_id: u32,
        enum_id: u32,
    },
    /// Serves the connections of a TCP or TLS listener concurrently within the
    /// given bounds, invoking its callback on one task per connection.
    HttpServerServeListener {
        listener_handle: Operand,
        secure: bool,
        control_handle: Operand,
        max_accepted: Operand,
        max_connections: Operand,
        max_handlers: Operand,
        header_timeout_ms: Operand,
        drain_timeout_ms: Operand,
        callback: Operand,
        callback_layout: u32,
        request_class_id: u32,
        response_class_id: u32,
        enum_id: u32,
    },
    /// Binds and serves HTTP/3 on a permission-checked QUIC endpoint, invoking
    /// its callback on the owning Zirk task.
    HttpServerServeHttp3 {
        endpoint: Operand,
        certificate_chain_der: Operand,
        private_key_der: Operand,
        max_requests: Operand,
        max_connections: Operand,
        control_handle: Operand,
        drain_timeout_ms: Operand,
        max_handshakes: Operand,
        max_handler_tasks: Operand,
        max_streams_per_connection: Operand,
        max_queued_response_bytes: Operand,
        callback: Operand,
        callback_layout: u32,
        request_class_id: u32,
        response_class_id: u32,
        enum_id: u32,
    },
    /// Accepts one RFC 6455 WebSocket upgrade and dispatches a typed session
    /// callback on the accepted stream's owner task.
    HttpServerWebSocketServeOnce {
        stream_handle: Operand,
        secure: bool,
        path: Operand,
        allowed_origins: Operand,
        allow_missing_origin: Operand,
        protocols: Operand,
        max_messages: Operand,
        callback: Operand,
        callback_layout: u32,
        websocket_class_id: u32,
        enum_id: u32,
    },
    /// Binds one permission-checked QUIC endpoint and dispatches an RFC 9220
    /// WebSocket session to a typed callback on the owning task.
    HttpServerWebSocketServeHttp3Once {
        endpoint: Operand,
        certificate_chain_der: Operand,
        private_key_der: Operand,
        path: Operand,
        allowed_origins: Operand,
        allow_missing_origin: Operand,
        protocols: Operand,
        max_messages: Operand,
        idle_timeout_ms: Operand,
        callback: Operand,
        callback_layout: u32,
        websocket_class_id: u32,
        enum_id: u32,
    },

    /// The absent value of a nullable type.
    NullValue(Nullable),
    /// Widens a value into its nullable form.
    ///
    /// `T` is accepted where `T?` is expected, and this is that widening made
    /// explicit: the IR never has an implicit representation change.
    Wrap {
        base: Nullable,
        value: Operand,
    },
    /// Whether a nullable value is absent.
    IsNull(Operand),
    /// The value inside a nullable one.
    ///
    /// Only emitted on a path where an [`InstKind::IsNull`] already proved it
    /// present, which is what `??` establishes before using it.
    Unwrap(Operand),

    /// Builds a closure value from its captures.
    ///
    /// `target` names the module function this particular value's pointer
    /// field embeds — carried on the instruction itself, independent of
    /// `id`, so many differently-targeted values (a lambda's own lifted
    /// body, or a *different* named function entirely) can share one
    /// `id`'s `ClosureLayout` shape when they have the same captures
    /// (roadmap Phase 4d, design D12): `id` alone decides the struct's
    /// *layout* (how many captures, of what types), never which function a
    /// given value calls — `InstKind::CallClosure` never reads `target` at
    /// all, only the pointer the value carries at runtime.
    MakeClosure {
        id: u32,
        captures: Vec<Operand>,
        target: String,
    },
    /// Calls a closure value.
    ///
    /// The captures travel inside the operand, so the call passes them ahead of
    /// the arguments the caller wrote.
    CallClosure {
        id: u32,
        callee: Operand,
        args: Vec<Operand>,
    },

    /// Builds a boxed callable value from a function reference and its
    /// captured values (roadmap Phase 4d, boxed callables task 1).
    ///
    /// This is the two-word representation `{ function pointer, capture block
    /// pointer }`. The capture block is allocated by `zirk_rt_alloc_callable`
    /// and the captured values are copied into it during codegen.
    MakeCallable {
        target: String,
        captures: Vec<Operand>,
    },
    /// Calls a boxed callable value.
    ///
    /// The callable operand carries the two-word value; the call loads the
    /// function pointer and the capture block pointer, reads the captured
    /// values back from the block, then calls the function pointer with the
    /// captures followed by the written arguments.
    CallCallable {
        callable: Operand,
        args: Vec<Operand>,
    },
    /// Executes a checked zero-argument callable on the bounded managed OS
    /// worker pool and cooperatively joins it. The callable, optional result,
    /// and Throwable slots live in the suspended caller frame; the runtime
    /// worker remains registered as a collector mutator until it publishes
    /// its terminal status and leaves the heap world.
    ThreadRun {
        callable_slot: SlotId,
        result_slot: Option<SlotId>,
        exception_slot: SlotId,
    },

    /// Opens a structured-concurrency scope (`concurrent-blocks-and-timers`,
    /// `concurrent { }` / `spawn` / `Timer`). Produces the runtime scope id as
    /// a one-word `IrType::Int(I64)`; `ScopeExit` and `BranchStart` thread it
    /// back. A function body that opens no scope emits none of these.
    ScopeEnter,
    /// Opens a structured scope that retains every child's terminal outcome.
    ScopeEnterCollectAll,
    /// Runs the join-or-cancel-and-clean protocol for the scope named by
    /// `scope` and does not return until it completes — a suspension point,
    /// installed on every exit edge of a `concurrent` block the same way
    /// `finally` cleanup is.
    ScopeExit {
        scope: Operand,
    },
    /// Joins every child without propagating child failures.
    ScopeExitCollectAll {
        scope: Operand,
    },
    /// Requests cancellation of every still-active child in a scope.
    ScopeCancel {
        scope: Operand,
    },
    /// Drops the handle of the branch just started, which the program never
    /// receives: the runtime frees its record when it ends.
    JobDiscard {
        job: Operand,
    },
    /// Offers the runtime the pending exception, which cancellation takes
    /// precedence over and is about to discard.
    OfferPendingException,
    /// Waits for the earliest terminal branch in a collect-all scope and
    /// transfers its managed payload and Throwable into caller-provided GC
    /// root slots. `ordinal_slot` receives the registration ordinal; the
    /// UInt32 result is the runtime outcome status (including drained and
    /// caller-cancelled states).
    ScopeOutcomeWaitTake {
        scope: Operand,
        ordinal_slot: SlotId,
        value_slot: SlotId,
        throwable_slot: SlotId,
    },
    /// Starts a branch of `scope` from the boxed capture block of `body` (an
    /// `IrType::Callable`). `target` names the lifted branch-body function,
    /// kept explicit so codegen's per-site `extern "C" fn(ptr) -> i64` thunk
    /// calls it by name rather than reverse-engineering an SSA producer for a
    /// cross-function function pointer. `kind` selects the runtime entry
    /// point: `Spawn` is awaited by the scope, while `TimerAfter` /
    /// `TimerEvery` are ambient — cancelled on scope exit — and read `delay`
    /// (an `Int64` nanosecond `Duration`). Produces the branch's one-word
    /// `IrType::Job` handle.
    BranchStart {
        target: String,
        body: Operand,
        scope: Operand,
        kind: BranchKind,
        delay: Option<Operand>,
        /// U32 status output: 0 success, 1 task capacity, 2 timer capacity.
        status_slot: SlotId,
    },
    /// Starts detached work owned by the executor's bounded application
    /// background supervisor. Unlike `BranchStart`, it has no lexical scope
    /// or joinable `Job` result; the callable capture block remains rooted by
    /// the background task until terminal cleanup. `status_slot` receives the
    /// runtime admission status.
    BackgroundStart {
        target: String,
        body: Operand,
        status_slot: SlotId,
    },
    /// Registers a required long-lived service with a rooted callable capture.
    /// The runtime writes its admission status to `status_slot`.
    ServiceStart {
        target: String,
        body: Operand,
        status_slot: SlotId,
    },
    /// Publishes readiness for a running service and writes the checked status.
    ServiceReady {
        context: Operand,
        status_slot: SlotId,
    },
    /// `parallel { for x in coll { ... } }` (`parallel-cpu-regions` task 6.1,
    /// interim work-splitting lowering — no `InstKind::ParallelRegion`/
    /// pipeline-combinator lowering exists yet; tasks 5.2/5.3's own gap: no
    /// `map`/`filter`/`reduce` to lower to). Submits one chunk per index in
    /// `0..count` to the worker pool, each running `target`'s lifted
    /// function with the captures baked into `body`'s boxed capture block —
    /// the loop's collection is one of them, so the lifted function indexes
    /// it itself (`InstKind::ArrayListLoad`) before running the loop body —
    /// plus that chunk's own index. Blocks the calling branch until every
    /// chunk has joined. `budget_kind`/`budget_a`/`budget_b` are the same
    /// one-`i64`-sign encoding `zirk_rt_parallel_for` documents (`0` = all
    /// cores, `1` = a signed count, `2` = a range). Produces `IrType::Void`
    /// — the source loop runs for effect only.
    ParallelForStart {
        target: String,
        body: Operand,
        count: Operand,
        budget_kind: u8,
        budget_a: Operand,
        budget_b: Operand,
    },
    /// Suspends until the branch named by `job` completes, then yields its
    /// statically known `result` (`IrType::Job` is an erased one-word handle,
    /// so the result type is repeated here) or re-raises its unhandled failure.
    JobWait {
        job: Operand,
        result: IrType,
    },
    /// Suspends the owner of `scope` until the branch named by `job` ends,
    /// leaving its result in place. Yields `true` when the owner has to close
    /// the scope instead of reading it: a branch of the scope failed, or the
    /// owner was cancelled.
    BranchJoin {
        scope: Operand,
        job: Operand,
    },
    /// Closes `scope` when its owner leaves it by an exception or by being
    /// cancelled: cancels its branches and waits for their cleanup. What a
    /// branch failed with is attached to `thrown` as suppressed.
    ScopeAbandon {
        scope: Operand,
        thrown: Option<Operand>,
    },
    /// Cooperatively waits for the first terminal state among 2..=8 jobs.
    /// Produces the winning index as `UInt64`; `u64::MAX` means that the
    /// caller was cancelled before any job completed.
    JobWaitAny {
        jobs: Vec<Operand>,
    },
    /// Like `JobWaitAny`, with room for a private deadline task: at most eight
    /// source jobs plus one compiler-generated timer job. The regular ABI
    /// retains its original 2..=8 operand bound.
    JobWaitAnyWithTimer {
        jobs: Vec<Operand>,
    },
    /// Cooperatively waits for one job to reach a terminal state and transfers
    /// its managed value/exception into caller-provided, GC-rooted pointer
    /// slots. The returned UInt32 is the runtime outcome status.
    JobOutcomeWaitTake {
        job: Operand,
        value_slot: SlotId,
        throwable_slot: SlotId,
    },
    /// Consumes one already-terminal job outcome without suspending. Used to
    /// drain handles after collect-all cancellation cleanup.
    JobOutcomeTake {
        job: Operand,
        value_slot: SlotId,
        throwable_slot: SlotId,
    },
    /// Loads the exact statically-known payload `T` from a descriptor-backed
    /// task result box held in an opaque GC-rooted pointer slot.
    JobResultLoad {
        box_pointer: Operand,
        result: IrType,
    },
    /// Whether the branch named by `job` has reached a terminal state
    /// (`job.done`). Produces `IrType::Boolean`.
    JobDone {
        job: Operand,
    },
    /// Requests cooperative cancellation of the branch named by `job`
    /// (`job.cancel()`). Idempotent; produces `IrType::Void`.
    JobCancel {
        job: Operand,
    },
    /// Cancels a losing `Concurrent.first()` branch and asks the runtime to
    /// report exceptions raised by its cancellation cleanup as branch failure.
    JobCancelWithCleanupFailure {
        job: Operand,
    },
    /// `Timer.sleep(d)` — suspends the current branch until a monotonic
    /// deadline `nanos` (an `Int64` nanosecond `Duration`) from now. A
    /// cancellation safe point; returns U32 status (0 success, 2 timer
    /// capacity, 3 invalid duration) for language-level typed error lowering.
    TimerSleep {
        nanos: Operand,
    },
    /// Updates the active executor's cooperative background-shutdown grace.
    /// Returns U32 status (0 success, 1 negative duration).
    AppSetShutdownGrace {
        nanos: Operand,
    },
    /// Installs the app-scoped managed handler for detached Throwable values.
    AppSetBackgroundError {
        callable: Operand,
        layout: u32,
    },

    /// Creates a typed channel. `capacity` is `usize::MAX` for growable
    /// channels; `limit` remains its defensive growth bound. The concrete
    /// element layout is recovered from `element` by codegen.
    ChannelNew {
        capacity: Operand,
        limit: Operand,
        element: IrType,
    },
    /// Sends an element through an indirect source slot. The runtime may
    /// cooperatively suspend when a bounded channel is full.
    ChannelSend {
        channel: Operand,
        value: Operand,
    },
    /// Receives into an indirect destination slot. The result is a runtime
    /// status word; codegen owns the slot and reconstructs the value.
    ChannelRecv {
        channel: Operand,
        element: IrType,
    },
    /// Non-suspending send; returns the runtime status word.
    ChannelTrySend {
        channel: Operand,
        value: Operand,
    },
    /// Non-suspending receive; returns the runtime status word.
    ChannelTryRecv {
        channel: Operand,
        element: IrType,
    },
    /// Idempotently closes a channel.
    ChannelClose {
        channel: Operand,
    },
    /// Channel queue length.
    ChannelLength(Operand),
    /// Whether a channel has been closed.
    ChannelIsClosed(Operand),
    /// Channel declared capacity (`-1` for growable channels).
    ChannelCapacity(Operand),
    /// Drains queued values into a newly allocated `List<T>`.
    ChannelDrain {
        channel: Operand,
        element_id: u32,
    },

    /// `Pointer.from(place)` where `place` is a local/parameter slot
    /// (roadmap Phase 4e, design D8) — codegen reuses the `alloca` already
    /// computed for that slot; no new storage.
    PointerFromSlot(SlotId),
    /// `Pointer.from(place)` where `place` is a field of an object or value
    /// (design D8) — codegen reuses the field's own already-computed GEP.
    PointerFromField {
        object: Operand,
        index: u32,
    },
    /// `.read()` — a plain LLVM `load` through the pointer, typed by `T`.
    PointerRead(Operand),
    /// `.write(value)` — a plain LLVM `store` through the pointer.
    PointerWrite {
        pointer: Operand,
        value: Operand,
    },
    /// `.offset(n)` — `getelementptr` in units of `T` (design D8).
    PointerOffset {
        pointer: Operand,
        amount: Operand,
    },
    /// `.offset_bytes(n)` — `getelementptr` over an `i8`-typed view of the
    /// same pointer (design D8).
    PointerOffsetBytes {
        pointer: Operand,
        amount: Operand,
    },
    /// `.cast<U>()` — an LLVM pointer bitcast.
    PointerCast(Operand),
    /// `.is_null` — the one pointer operation that does not require `unsafe`.
    PointerIsNull(Operand),

    /// `Weak.from(value)` (roadmap Phase 4e, `fase-4e-weak`, design D1):
    /// allocates a fresh WeakCell and stores `value`'s own address (already
    /// a managed reference — no address-of needed, unlike `Pointer.from`)
    /// into its single field. Produces a `Weak<T>` value: a pointer to the
    /// WeakCell, itself an ordinary collector-tracked allocation.
    WeakFrom(Operand),
    /// `.upgrade()` (design D4): reads the WeakCell's target field and
    /// produces the nullable result — present when the referent is still
    /// reachable, absent (`null`) otherwise. This is a managed-reference-
    /// typed instruction result when present, so it goes through the same
    /// unconditional synthetic-slot spill every such result already does
    /// (`fase-4e-colector-mark-sweep` design D4) — nothing new needed here.
    WeakUpgrade(Operand),
    /// `.is_alive` (design D4): the same null-check `.upgrade()` does,
    /// without producing a new strong reference.
    WeakIsAlive(Operand),

    /// `x.clone()` on a `Clone`-derived class receiver (roadmap Phase 4e,
    /// `fase-4e-clone`, design D2): a deep-clone-graph traversal, producing
    /// new identity for every reachable object while preserving internal
    /// sharing and cycles through a per-call memoization map (source
    /// address → already-cloned copy address).
    ///
    /// Lowered to one call into the runtime's own generic, descriptor-driven
    /// traversal (`zirk_rt_clone`, `crates/zirk-codegen-llvm/src/emit.rs`) —
    /// deliberately *not* five separate IR-level ops (`CloneBegin`/
    /// `CloneLookup`/`CloneRecord`/`CloneAlloc`/`CloneEnd`) threading a
    /// context through per-field recursion, despite that being this
    /// change's own design doc's literal D2 wording. Deviation, documented
    /// here rather than only in `tasks.md` (matching `fase-4e-weak`'s own
    /// `Base::Weak(u32)` vs `Box<Type>` precedent for correcting design
    /// prose against a checked reality): the field-offset table a
    /// compile-time, per-declared-field-type recursion would need to bake
    /// in (this same crate's/codegen's `gc_reference_paths`) is keyed to
    /// the *static* field type, but a `class` receiver may at runtime be a
    /// more-derived subclass with a larger, different layout (ordinary
    /// class polymorphism, already handled correctly by the collector's own
    /// `mark_object`, which reads size/fields from the object's own runtime
    /// header rather than from the static type at the allocation site).
    /// Baking clone's own field walk into IR/codegen at the *declared*
    /// type would silently miss a subclass's own extra fields or use the
    /// wrong size — the design doc's own "Alternative considered" already
    /// prefers "a single generic runtime entry point parameterized by the
    /// per-class field-layout table" over a distinct compile-time-generated
    /// function per class; this applies that same reasoning one layer
    /// further, to the *whole* recursive walk, not merely which function
    /// dispatches it, and is what makes the operation correct for a
    /// polymorphic receiver rather than merely simpler. Runtime-side
    /// correctness (memoization scoping, cycle safety, collector-safety of
    /// a clone in progress) is unchanged from design's own D2/D3 — only
    /// where the recursion executes (in `zirk-runtime`'s own Rust, driven
    /// by the same field-offset table the collector's mark pass already
    /// reads from each object's header, instead of unrolled across several
    /// IR instructions) moved.
    Clone(Operand),

    /// Begins a new per-`unsafe`-block undo log (roadmap Phase 4e,
    /// `fase-4e-unsafe-journal`, design D1): `journal_begin` on entry to an
    /// `unsafe { ... }` block. The result is an ordinary local SSA pointer
    /// value, spilled to a slot like any other cross-block pointer, never a
    /// GC root — a `zirk-runtime`-internal allocation outside the
    /// collector's own object model (design D4).
    JournalBegin,
    /// Snapshots slot `slot`'s current bytes into `journal`'s undo log,
    /// immediately before the `Store` it guards executes (design D1/D3) —
    /// the slot's own static type (already known at this call site from
    /// [`Slot::ty`]) is what sizes the snapshot; no runtime size discovery.
    /// Never emitted for a slot declared inside the same `unsafe` block
    /// (design D1's own exemption): nothing outside the block could observe
    /// rolling back a write to storage the block itself allocated.
    JournalRecordSlot {
        journal: Operand,
        slot: SlotId,
    },
    /// Snapshots object field `index`'s current bytes into `journal`'s undo
    /// log, immediately before the `StoreField` it guards executes (design
    /// D1/D3) — sized from the field's own static type. Unlike
    /// [`InstKind::JournalRecordSlot`], every `StoreField` inside an active,
    /// not-yet-committed `unsafe` block is journaled unconditionally: a
    /// field belongs to heap state, not to this function's own lexical
    /// scoping, so there is no "declared inside the block" exemption to
    /// apply to it (accepted minor over-journaling, same trade-off design's
    /// own risk list already accepts for duplicate records).
    JournalRecordField {
        journal: Operand,
        object: Operand,
        index: u32,
    },
    /// Durably commits the journal held in `journal`: discards the undo log
    /// without restoring and frees it (design D1) — the success path, taken
    /// both at an `unsafe {}` block's own normal fall-through exit and at
    /// `commit {}`'s own entry, against the *enclosing* `unsafe` block's
    /// journal (design D2). The slot is left holding no journal.
    ///
    /// Whether a journal is still open is a fact of the path that runs, not of
    /// the instruction: on a closed one this, rollback and the record
    /// instructions do nothing.
    JournalCommit {
        journal: SlotId,
    },
    /// Rolls the journal held in `journal` back: restores every recorded
    /// snapshot in reverse order, then discards and frees the log (design
    /// D1/D2) — the failure path, taken instead of
    /// [`InstKind::JournalCommit`] at an `unsafe {}` block's own exit check
    /// point when an exception is pending. The slot is left holding no journal.
    JournalRollback {
        journal: SlotId,
    },

    /// Runs `pointer.as_slice(length)`/`.as_slice_mut(length)`'s runtime
    /// validation (roadmap Phase 4e, `fase-4e-native-slice`, design D3):
    /// non-null, alignment against the element type, extent
    /// representability, and — when `known_length` is `Some` — that
    /// `length` does not exceed it. Produces `Boolean`: `true` when every
    /// check passes.
    ///
    /// `known_length` is this pass's own scope decision on design D3's
    /// "where the underlying allocation's own size is knowable": tracked
    /// only for the syntactically direct case `Pointer.from(place).as_slice(n)`
    /// (`place`'s own single-element storage, `Self::known_pointer_extent`),
    /// not general provenance/dataflow tracking — `None` (opaque
    /// provenance) for everything else, trusting the caller's `length`
    /// beyond what is otherwise checkable, exactly the accepted risk
    /// design's own "Risks/Trade-offs" section documents.
    ///
    /// `element` is the view's own element `IrType`, not a precomputed
    /// byte size/alignment: those are backend layout facts (`ADR-003`
    /// keeps the IR from naming how a type is laid out), so codegen derives
    /// them from `element`'s own LLVM type at the point it lowers this
    /// instruction, the same way `InstKind::WeakFrom`'s codegen already
    /// derives a WeakCell's size from its own LLVM struct type rather than
    /// a value carried on the instruction.
    NativeSliceValidate {
        pointer: Operand,
        length: Operand,
        element: IrType,
        known_length: Option<u64>,
    },
    /// Packs an already-validated `(pointer, length)` pair into a
    /// `NativeSlice<T>`/`NativeSliceMut<T>` value (design D2) — no
    /// allocation, no header: a plain two-word struct value. Only ever
    /// emitted on the branch `NativeSliceValidate` proved `true` for.
    NativeSliceValue {
        pointer: Operand,
        length: Operand,
    },
    /// `view.length` (roadmap Phase 4e, `fase-4e-native-slice`): reads the
    /// length word out of the `(pointer, length)` representation.
    NativeSliceLength(Operand),
    /// `array.length`: the element count of an `Array<T>`.
    ArrayLength(Operand),
    /// `list.length`: the element count of a `List<T>`.
    ListLength(Operand),
    /// `deque.length`: the number of elements in a double-ended sequence.
    DequeLength(Operand),
    /// `deque.is_empty`: whether a double-ended sequence contains no items.
    DequeIsEmpty(Operand),
    /// Structural version used to invalidate active deque iterators.
    DequeVersion(Operand),
    /// Structural version used to invalidate active list iterators.
    ListVersion(Operand),
    /// Structural version used to invalidate active set iterators.
    SetVersion(Operand),
    /// `view[i]` read (design D5): a bounds-checked load at `pointer + i *
    /// sizeof(T)`. Only ever emitted on the branch a bounds check
    /// (`Self::lower_native_slice_bounds_check`) already proved `i` safe
    /// for — this instruction itself performs no check of its own.
    NativeSliceLoad {
        receiver: Operand,
        index: Operand,
    },
    /// `view[i] = value` (design D5): a bounds-checked store, the write
    /// counterpart of [`InstKind::NativeSliceLoad`] — only ever emitted
    /// against a `NativeSliceMut<T>` receiver (the checker's own dispatch
    /// table rejects a write through a read-only `NativeSlice<T>` before
    /// lowering ever sees one).
    NativeSliceStore {
        receiver: Operand,
        index: Operand,
        value: Operand,
    },

    /// `Array<T>(capacity)`: allocates a collector-managed array of `capacity`
    /// elements of `element_id`. Result type is `IrType::Array(element_id)`.
    ArrayNew {
        element_id: u32,
        capacity: Operand,
    },
    /// `List<T>()` allocates an empty list. Result type is
    /// `IrType::List(element_id)`.
    ListNew {
        element_id: u32,
    },
    /// `Deque<T>()` allocates an empty double-ended sequence.
    /// The opaque handle reuses the sequence type id while its runtime body
    /// remains distinct from `List<T>`.
    DequeNew {
        element_id: u32,
    },
    /// End insertion returns runtime status 0 on success and 2 on allocation
    /// failure; lowering turns nonzero failure into catchable AllocationError.
    DequePushFront {
        receiver: Operand,
        value: Operand,
    },
    DequePushBack {
        receiver: Operand,
        value: Operand,
    },
    /// Typed end operations are emitted only in the success branch after an
    /// emptiness check, so they return an initialized element value.
    DequeFront(Operand),
    DequeBack(Operand),
    DequePopFront(Operand),
    DequePopBack(Operand),
    DequeClear(Operand),
    /// Stable, minimum-first priority queue operations over the typed sequence
    /// layout. `order` is the runtime's fixed natural-order ABI code.
    PriorityQueueNew {
        element_id: u32,
        order: i32,
    },
    PriorityQueueEnqueue {
        receiver: Operand,
        value: Operand,
    },
    PriorityQueuePeek(Operand),
    PriorityQueueDequeue(Operand),
    PriorityQueueLength(Operand),
    PriorityQueueIsEmpty(Operand),
    PriorityQueueVersion(Operand),
    /// `Map<K, V>()` allocates an empty map. Result type is
    /// `IrType::Map(map_id)`.
    MapNew {
        map_id: u32,
    },
    /// `Set<T>()` allocates an empty set. Result type is
    /// `IrType::Set(set_id)`.
    SetNew {
        set_id: u32,
    },
    /// `array[i]` / `list[i]` read: returns the element at `index`. The
    /// instruction's own `ty` is the element type.
    ArrayListLoad {
        receiver: Operand,
        index: Operand,
    },
    /// `array[i] = value` / `list[i] = value`: writes `value` into the
    /// element slot. `ty` is `Void`.
    ArrayListStore {
        receiver: Operand,
        index: Operand,
        value: Operand,
    },
    /// Whether `receiver[index]` names no element of an `Array` or `List`, a
    /// negative index counting from the end. The branch on it raises
    /// `IndexOutOfBoundsError` ahead of the access.
    IndexOutside {
        receiver: Operand,
        index: Operand,
    },
    /// How many of the `lanes` elements of an `Array` from `receiver[index]`
    /// on, going down when `down`, pass `element op value` before the first
    /// that does not. A `NaN` on either side does not pass. All of them are
    /// known to be inside the array. Only [`crate::version_loops`] writes it.
    ScanBlock {
        receiver: Operand,
        index: Operand,
        value: Operand,
        op: BinaryOp,
        down: bool,
        lanes: u32,
    },
    /// Whether a recursive function should take its copy that scans in blocks,
    /// from a sample of the array it gets. Only [`crate::version_loops`]
    /// writes it.
    ScanSelect {
        receiver: Operand,
        length: Operand,
    },
    /// [`InstKind::ArrayListLoad`] of an array, at an index already known to
    /// be inside it and not negative. Only [`crate::version_loops`] writes it.
    ArrayLoadInBounds {
        receiver: Operand,
        index: Operand,
    },
    /// The store that goes with [`InstKind::ArrayLoadInBounds`].
    ArrayStoreInBounds {
        receiver: Operand,
        index: Operand,
        value: Operand,
    },
    /// Asks the processor for the element a loop writes some turns later. It
    /// reads and writes nothing, so the index may be any at all.
    /// Only [`crate::version_loops`] writes it.
    ArrayPrefetch {
        receiver: Operand,
        index: Operand,
    },
    /// `list.add(value)`: appends `value` to the list. `ty` is `Void`.
    ListAdd {
        receiver: Operand,
        value: Operand,
    },
    /// `list.insert(index, value)`: inserts `value` at `index`. `ty` is `Void`.
    ListInsert {
        receiver: Operand,
        index: Operand,
        value: Operand,
    },
    /// `list.remove(index)`: removes the element at `index`. `ty` is `Void`.
    ListRemove {
        receiver: Operand,
        index: Operand,
    },
    /// `list.remove(value)`: removes the first matching element. `ty` is `Boolean`.
    ListRemoveValue {
        receiver: Operand,
        value: Operand,
    },
    /// `array.clone()`: returns a new `Array<T>` with the same elements.
    ArrayClone {
        receiver: Operand,
    },
    /// `list.clone()`: returns a new `List<T>` with the same elements.
    ListClone {
        receiver: Operand,
    },

    /// `map.length()` — returns `UInt64`.
    MapLength(Operand),
    /// Structural generation of a map, used to invalidate live iterators.
    MapVersion(Operand),
    /// `map.keys()` — typed insertion-ordered snapshot.
    MapKeys(Operand),
    /// `map.to_string()` support — typed naturally sorted key snapshot.
    MapSortedKeys(Operand),
    /// `map.values()` — typed insertion-ordered snapshot.
    MapValues(Operand),
    /// `map.entries()` — typed insertion-ordered tuple snapshot.
    MapEntries(Operand),
    /// `map.is_empty()` — returns `Boolean`.
    MapIsEmpty(Operand),
    /// Internal status for `map.set(key, value)`: `0` success, `2` allocation failure.
    MapSet {
        receiver: Operand,
        key: Operand,
        value: Operand,
    },
    /// `map.contains_key(key)` — returns `Boolean`.
    MapContainsKey {
        receiver: Operand,
        key: Operand,
    },
    /// Internal map value load; callers guard key presence and preserve the
    /// stored value type verbatim (which may itself be nullable).
    MapGet {
        receiver: Operand,
        key: Operand,
    },
    /// The value of `key`, or null when the map has no such key, found with one
    /// search. Its type is the map's value type made nullable; a value that is
    /// itself nullable is returned as stored.
    MapFind {
        receiver: Operand,
        key: Operand,
    },
    /// `map.remove(key)` — returns `Boolean`.
    MapRemove {
        receiver: Operand,
        key: Operand,
    },
    /// `map.clear()` — removes every association.
    MapClear(Operand),
    /// `set.length()` — returns `UInt64`.
    SetLength(Operand),
    /// `for value in set` — takes a typed insertion-ordered snapshot.
    SetValues(Operand),
    /// `set.to_string()` support — typed naturally sorted element snapshot.
    SetSortedElements(Operand),
    /// `set.is_empty()` — returns `Boolean`.
    SetIsEmpty(Operand),
    /// Internal status for `set.add(value)`: `0` duplicate, `1` inserted, `2` allocation failure.
    SetAdd {
        receiver: Operand,
        value: Operand,
    },
    /// `set.contains(value)` — returns `Boolean`.
    SetContains {
        receiver: Operand,
        value: Operand,
    },
    /// `set.remove(value)` — returns `Boolean`.
    SetRemove {
        receiver: Operand,
        value: Operand,
    },
    /// `set.clear()` — removes every element.
    SetClear(Operand),
    /// Ordered set algebra and relation queries over matching element types.
    SetOperation {
        left: Operand,
        right: Operand,
        operation: SetOperation,
    },

    /// `array[start:end:step]`: returns a new `Array<T>` with the selected
    /// elements, following the same bound/negative/step rules as `String` slicing.
    ArraySlice {
        receiver: Operand,
        start: Operand,
        end: Operand,
        step: Operand,
    },

    /// Writes `source`'s elements over the slice `receiver[start:end:step]`
    /// of an `Array` or `List`, as if `source` were copied first. Yields
    /// `false`, changing nothing, when the lengths differ.
    SliceAssign {
        receiver: Operand,
        source: Operand,
        start: Operand,
        end: Operand,
        step: Operand,
    },

    /// `transfer(source)` (roadmap Phase 4c): transfers ownership of a
    /// `TransferableResource`, returning the resource pointer in a fresh owned
    /// slot and invalidating the source binding statically.
    ResourceTransfer {
        source: Operand,
    },

    /// `Dependent.from(base, ptr)` (roadmap Phase 4e, `phase-4e-memory`,
    /// design D1): records both the field pointer and the base object that
    /// owns it, producing a `Dependent<T>` value. Surface-only stub.
    DependentFrom {
        base: Operand,
        field_ptr: Operand,
    },
    /// `Pin<T>(object)` / automatic pin on interior pointer exposure
    /// (roadmap Phase 4e, `phase-4e-memory`, design D1): adds `object` to the
    /// per-thread pin list and produces a `Pin<T>` value that is the same
    /// object pointer.
    PinObject {
        object: Operand,
    },
    /// Releases a pin previously created by [`InstKind::PinObject`]. Produces
    /// no value (`Void`). Surface-only stub.
    UnpinObject {
        object: Operand,
    },
}

/// An input to an instruction.
///
/// Only values produced by earlier instructions: constants have their own
/// instruction so every operand carries a type and a location uniformly.
impl InstKind {
    /// Every variable this instruction names, whether it reads or writes it.
    /// There is no catch-all arm: a new instruction has to say.
    pub fn slots(&self) -> Vec<SlotId> {
        match self {
            InstKind::ProjectGlobalInit { value_slot, .. } => vec![*value_slot],
            InstKind::ProjectGlobalGet { out, .. } => vec![*out],
            InstKind::ProjectGlobalSet { event, .. } => {
                event.iter().map(|event| event.object_slot).collect()
            }
            InstKind::ProjectGlobalWatchSubscribe {
                snapshot_out,
                token_out,
                revision_out,
                ..
            } => vec![*snapshot_out, *token_out, *revision_out],
            InstKind::ProjectGlobalWatchNext { out, .. } => vec![*out],
            InstKind::MutexAcquire { mutex, .. } => vec![*mutex],
            InstKind::MutexRelease { mutex, .. } => vec![*mutex],
            InstKind::MutexWithCall { result_slot, .. } => result_slot.iter().copied().collect(),
            InstKind::MutexNew { object_slot, .. } => vec![*object_slot],
            InstKind::OnceInit { .. } | InstKind::SyncGate { .. } => Vec::new(),
            InstKind::AtomicNew { object, .. } => vec![*object],
            InstKind::AtomicLoad { out, .. } => vec![*out],
            InstKind::AtomicExchange { out, .. } => vec![*out],
            InstKind::AtomicFetchAdd { out, .. } => vec![*out],
            InstKind::AtomicFetchSub { out, .. } => vec![*out],
            InstKind::AtomicCompareExchange {
                observed,
                exchanged,
                ..
            } => vec![*observed, *exchanged],
            InstKind::Load(s0) => vec![*s0],
            InstKind::Store(s0, _) => vec![*s0],
            InstKind::ThreadRun {
                callable_slot,
                exception_slot,
                result_slot,
                ..
            } => [
                vec![*callable_slot, *exception_slot],
                result_slot.iter().copied().collect(),
            ]
            .concat(),
            InstKind::ScopeOutcomeWaitTake {
                ordinal_slot,
                value_slot,
                throwable_slot,
                ..
            } => vec![*ordinal_slot, *value_slot, *throwable_slot],
            InstKind::BranchStart { status_slot, .. } => vec![*status_slot],
            InstKind::BackgroundStart { status_slot, .. } => vec![*status_slot],
            InstKind::ServiceStart { status_slot, .. } => vec![*status_slot],
            InstKind::ServiceReady { status_slot, .. } => vec![*status_slot],
            InstKind::JobOutcomeWaitTake {
                value_slot,
                throwable_slot,
                ..
            } => vec![*value_slot, *throwable_slot],
            InstKind::JobOutcomeTake {
                value_slot,
                throwable_slot,
                ..
            } => vec![*value_slot, *throwable_slot],
            InstKind::PointerFromSlot(s0) => vec![*s0],
            InstKind::JournalRecordSlot { slot, .. } => vec![*slot],
            InstKind::JournalCommit { journal, .. } => vec![*journal],
            InstKind::JournalRollback { journal, .. } => vec![*journal],
            InstKind::ProjectGlobalWatchClose { .. }
            | InstKind::BorrowViewStart { .. }
            | InstKind::BorrowViewEnd { .. }
            | InstKind::BorrowViewLoad { .. }
            | InstKind::BorrowViewStore { .. }
            | InstKind::BorrowViewFieldLoad { .. }
            | InstKind::BorrowViewFieldStore { .. }
            | InstKind::SafepointPoll
            | InstKind::ConstInt { .. }
            | InstKind::ConstBool { .. }
            | InstKind::AtomicStore { .. }
            | InstKind::ConstString { .. }
            | InstKind::ConstChar { .. }
            | InstKind::FatalError { .. }
            | InstKind::Throw { .. }
            | InstKind::SetSuppressed { .. }
            | InstKind::StackTrace { .. }
            | InstKind::Suppressed { .. }
            | InstKind::HasPendingException
            | InstKind::IsCancelled
            | InstKind::StackExhausted
            | InstKind::CancelShieldEnter
            | InstKind::CancelShieldExit
            | InstKind::TakePendingException
            | InstKind::StringGraphemeOffset { .. }
            | InstKind::GraphemeLenAt { .. }
            | InstKind::GraphemeSlice { .. }
            | InstKind::Alloc { .. }
            | InstKind::BuildValue { .. }
            | InstKind::BuildEnum { .. }
            | InstKind::UnionInject { .. }
            | InstKind::UnionTag { .. }
            | InstKind::UnionProject { .. }
            | InstKind::Discriminant { .. }
            | InstKind::CheckedCast { .. }
            | InstKind::Undefined
            | InstKind::Keep { .. }
            | InstKind::IsInstance { .. }
            | InstKind::ClassIndex { .. }
            | InstKind::Retype { .. }
            | InstKind::IntCast { .. }
            | InstKind::WordCast { .. }
            | InstKind::ConstFloat { .. }
            | InstKind::FloatCast { .. }
            | InstKind::IntToFloat { .. }
            | InstKind::FloatToInt { .. }
            | InstKind::ConstDecimal { .. }
            | InstKind::IntToDecimal { .. }
            | InstKind::DecimalToInt { .. }
            | InstKind::DecimalToFloat { .. }
            | InstKind::FloatToDecimal { .. }
            | InstKind::Concat { .. }
            | InstKind::ConcatParts { .. }
            | InstKind::Repeat { .. }
            | InstKind::CallContract { .. }
            | InstKind::CallVirtual { .. }
            | InstKind::LoadField { .. }
            | InstKind::StoreField { .. }
            | InstKind::ObjectNew
            | InstKind::ObjectSeal { .. }
            | InstKind::DynamicObjectUnbox { .. }
            | InstKind::ObjectConform { .. }
            | InstKind::DynamicPack { .. }
            | InstKind::DynamicIsType { .. }
            | InstKind::DynamicUnbox { .. }
            | InstKind::ObjectSet { .. }
            | InstKind::ObjectGet { .. }
            | InstKind::ObjectMerge { .. }
            | InstKind::ObjectRest { .. }
            | InstKind::JsonStringifyDynamic { .. }
            | InstKind::JsonStringifyDynamicPretty { .. }
            | InstKind::JsonCanonicalizeDynamic { .. }
            | InstKind::JsonStringifyDynamicWithLimits { .. }
            | InstKind::JsonNullDynamic
            | InstKind::JsonParseDynamic { .. }
            | InstKind::Json5ParseDynamic { .. }
            | InstKind::JsonParseDynamicWithLimits { .. }
            | InstKind::JsonStreamReaderCreate { .. }
            | InstKind::JsonStreamReaderPush { .. }
            | InstKind::JsonStreamReaderPushBytes { .. }
            | InstKind::JsonStreamReaderFinish { .. }
            | InstKind::JsonStreamReaderCancel { .. }
            | InstKind::JsonStreamWriterCreate { .. }
            | InstKind::JsonStreamWriterNextStatus { .. }
            | InstKind::JsonStreamWriterTake { .. }
            | InstKind::JsonStreamWriterCancel { .. }
            | InstKind::JsonPointerDynamic { .. }
            | InstKind::JsonPointerErrorKind { .. }
            | InstKind::JsonPathDynamic { .. }
            | InstKind::JsonPathErrorKind { .. }
            | InstKind::JsonTape { .. }
            | InstKind::JsonSchemaValidateDynamic { .. }
            | InstKind::Unary { .. }
            | InstKind::Binary { .. }
            | InstKind::CheckedArithmetic { .. }
            | InstKind::Call { .. }
            | InstKind::ToString { .. }
            | InstKind::Float128Format { .. }
            | InstKind::Println { .. }
            | InstKind::Print { .. }
            | InstKind::PrintlnStderr { .. }
            | InstKind::PrintStderr { .. }
            | InstKind::FlushStdout { .. }
            | InstKind::FlushStderr { .. }
            | InstKind::StdinReadLineResult { .. }
            | InstKind::StdinReadChar { .. }
            | InstKind::StdinReadBytes { .. }
            | InstKind::StdinReadExact { .. }
            | InstKind::EnvironmentGet { .. }
            | InstKind::EnvironmentContains { .. }
            | InstKind::EnvironmentListNames { .. }
            | InstKind::FilesystemCall { .. }
            | InstKind::StreamCall { .. }
            | InstKind::NetworkTcpConnect { .. }
            | InstKind::NetworkDnsResolve { .. }
            | InstKind::NetworkInterfacesSnapshot { .. }
            | InstKind::NetworkIpAddressParse { .. }
            | InstKind::NetworkTcpOriginNormalize { .. }
            | InstKind::NetworkTlsConnect { .. }
            | InstKind::NetworkTlsConnectWithRoots { .. }
            | InstKind::NetworkTlsConnectWithAlpn { .. }
            | InstKind::NetworkTlsConnectWithClientIdentity { .. }
            | InstKind::NetworkTlsUpgradeTcp { .. }
            | InstKind::NetworkTlsListen { .. }
            | InstKind::NetworkTlsListenWithClientAuth { .. }
            | InstKind::NetworkTlsAccept { .. }
            | InstKind::NetworkTlsCloseListener { .. }
            | InstKind::NetworkTlsListenerIsClosed { .. }
            | InstKind::NetworkTlsRead { .. }
            | InstKind::NetworkTlsWriteAll { .. }
            | InstKind::NetworkTlsShutdown { .. }
            | InstKind::NetworkTlsClose { .. }
            | InstKind::NetworkTlsIsClosed { .. }
            | InstKind::NetworkTlsPeerAddress { .. }
            | InstKind::NetworkTlsNegotiatedAlpn { .. }
            | InstKind::NetworkTlsPeerCertificateSha256 { .. }
            | InstKind::NetworkTcpRead { .. }
            | InstKind::NetworkTcpWrite { .. }
            | InstKind::NetworkTcpWriteAll { .. }
            | InstKind::NetworkTcpShutdown { .. }
            | InstKind::NetworkTcpClose { .. }
            | InstKind::NetworkTcpIsClosed { .. }
            | InstKind::NetworkTcpPeerAddress { .. }
            | InstKind::NetworkTcpListen { .. }
            | InstKind::NetworkTcpAccept { .. }
            | InstKind::NetworkTcpCloseListener { .. }
            | InstKind::NetworkTcpListenerIsClosed { .. }
            | InstKind::NetworkUdpConnect { .. }
            | InstKind::NetworkUdpBind { .. }
            | InstKind::NetworkUdpSend { .. }
            | InstKind::NetworkUdpSendTo { .. }
            | InstKind::NetworkUdpSendBroadcast { .. }
            | InstKind::NetworkUdpSendMulticast { .. }
            | InstKind::NetworkUdpJoinMulticast { .. }
            | InstKind::NetworkUdpLeaveMulticast { .. }
            | InstKind::NetworkUdpReceive { .. }
            | InstKind::NetworkUdpClose { .. }
            | InstKind::NetworkUdpLocalAddress { .. }
            | InstKind::NetworkUdpIsClosed { .. }
            | InstKind::NetworkLocalConnect { .. }
            | InstKind::NetworkLocalBind { .. }
            | InstKind::NetworkLocalAccept { .. }
            | InstKind::NetworkLocalRead { .. }
            | InstKind::NetworkLocalWrite { .. }
            | InstKind::NetworkLocalShutdown { .. }
            | InstKind::NetworkLocalClose { .. }
            | InstKind::NetworkLocalIsClosed { .. }
            | InstKind::HttpGet { .. }
            | InstKind::HttpRequest { .. }
            | InstKind::HttpClientCreate { .. }
            | InstKind::HttpClientCreateWithOptions { .. }
            | InstKind::HttpClientCreateWithTrustRoots { .. }
            | InstKind::HttpClientCreateWithProxy { .. }
            | InstKind::HttpClientCreateWithProxyAndTrustRoots { .. }
            | InstKind::HttpClientRequest { .. }
            | InstKind::HttpClientRequestStream { .. }
            | InstKind::HttpClientAction { .. }
            | InstKind::HttpWebSocketConnect { .. }
            | InstKind::HttpWebSocketConnectWithTrustRoots { .. }
            | InstKind::HttpWebSocketSend { .. }
            | InstKind::HttpWebSocketReceive { .. }
            | InstKind::HttpWebSocketClose { .. }
            | InstKind::HttpWebSocketCloseWith { .. }
            | InstKind::HttpRequestSecret { .. }
            | InstKind::HttpHead { .. }
            | InstKind::HttpQuery { .. }
            | InstKind::HttpQueryWithContentType { .. }
            | InstKind::HttpPost { .. }
            | InstKind::HttpPostJson { .. }
            | InstKind::HttpPostBytes { .. }
            | InstKind::HttpGetStream { .. }
            | InstKind::HttpResponseToStream { .. }
            | InstKind::HttpRequestStream { .. }
            | InstKind::HttpRegisterServerResponseProducer { .. }
            | InstKind::HttpResponseReadChunk { .. }
            | InstKind::HttpResponseReadAll { .. }
            | InstKind::HttpResponseReadSseEvent { .. }
            | InstKind::HttpResponseSseHeartbeatCount { .. }
            | InstKind::HttpResponseStreamClose { .. }
            | InstKind::HttpUrlNormalize { .. }
            | InstKind::HttpValueOperation { .. }
            | InstKind::NetworkOperation { .. }
            | InstKind::HttpUrlResolve { .. }
            | InstKind::HttpResponseText { .. }
            | InstKind::HttpResponseHeaderValues { .. }
            | InstKind::HttpRouteMatch { .. }
            | InstKind::HttpFormParse { .. }
            | InstKind::HttpMultipartParse { .. }
            | InstKind::HttpServerControlCreate
            | InstKind::HttpServerControlRequestShutdown { .. }
            | InstKind::HttpServerApplyLimits { .. }
            | InstKind::HttpServerServeOnce { .. }
            | InstKind::HttpServerServeListener { .. }
            | InstKind::HttpServerServeHttp3 { .. }
            | InstKind::HttpServerWebSocketServeOnce { .. }
            | InstKind::HttpServerWebSocketServeHttp3Once { .. }
            | InstKind::NullValue { .. }
            | InstKind::Wrap { .. }
            | InstKind::IsNull { .. }
            | InstKind::Unwrap { .. }
            | InstKind::MakeClosure { .. }
            | InstKind::CallClosure { .. }
            | InstKind::MakeCallable { .. }
            | InstKind::CallCallable { .. }
            | InstKind::ScopeEnter
            | InstKind::ScopeEnterCollectAll
            | InstKind::ScopeExit { .. }
            | InstKind::ScopeExitCollectAll { .. }
            | InstKind::ScopeCancel { .. }
            | InstKind::JobDiscard { .. }
            | InstKind::OfferPendingException
            | InstKind::ParallelForStart { .. }
            | InstKind::JobWait { .. }
            | InstKind::BranchJoin { .. }
            | InstKind::ScopeAbandon { .. }
            | InstKind::JobWaitAny { .. }
            | InstKind::JobWaitAnyWithTimer { .. }
            | InstKind::JobResultLoad { .. }
            | InstKind::JobDone { .. }
            | InstKind::JobCancel { .. }
            | InstKind::JobCancelWithCleanupFailure { .. }
            | InstKind::TimerSleep { .. }
            | InstKind::AppSetShutdownGrace { .. }
            | InstKind::AppSetBackgroundError { .. }
            | InstKind::ChannelNew { .. }
            | InstKind::ChannelSend { .. }
            | InstKind::ChannelRecv { .. }
            | InstKind::ChannelTrySend { .. }
            | InstKind::ChannelTryRecv { .. }
            | InstKind::ChannelClose { .. }
            | InstKind::ChannelLength { .. }
            | InstKind::ChannelIsClosed { .. }
            | InstKind::ChannelCapacity { .. }
            | InstKind::ChannelDrain { .. }
            | InstKind::PointerFromField { .. }
            | InstKind::PointerRead { .. }
            | InstKind::PointerWrite { .. }
            | InstKind::PointerOffset { .. }
            | InstKind::PointerOffsetBytes { .. }
            | InstKind::PointerCast { .. }
            | InstKind::PointerIsNull { .. }
            | InstKind::WeakFrom { .. }
            | InstKind::WeakUpgrade { .. }
            | InstKind::WeakIsAlive { .. }
            | InstKind::Clone { .. }
            | InstKind::JournalBegin
            | InstKind::JournalRecordField { .. }
            | InstKind::NativeSliceValidate { .. }
            | InstKind::NativeSliceValue { .. }
            | InstKind::NativeSliceLength { .. }
            | InstKind::ArrayLength { .. }
            | InstKind::ListLength { .. }
            | InstKind::DequeLength { .. }
            | InstKind::DequeIsEmpty { .. }
            | InstKind::DequeVersion { .. }
            | InstKind::ListVersion { .. }
            | InstKind::SetVersion { .. }
            | InstKind::NativeSliceLoad { .. }
            | InstKind::NativeSliceStore { .. }
            | InstKind::ArrayNew { .. }
            | InstKind::ListNew { .. }
            | InstKind::DequeNew { .. }
            | InstKind::DequePushFront { .. }
            | InstKind::DequePushBack { .. }
            | InstKind::DequeFront { .. }
            | InstKind::DequeBack { .. }
            | InstKind::DequePopFront { .. }
            | InstKind::DequePopBack { .. }
            | InstKind::DequeClear { .. }
            | InstKind::PriorityQueueNew { .. }
            | InstKind::PriorityQueueEnqueue { .. }
            | InstKind::PriorityQueuePeek { .. }
            | InstKind::PriorityQueueDequeue { .. }
            | InstKind::PriorityQueueLength { .. }
            | InstKind::PriorityQueueIsEmpty { .. }
            | InstKind::PriorityQueueVersion { .. }
            | InstKind::MapNew { .. }
            | InstKind::SetNew { .. }
            | InstKind::ArrayListLoad { .. }
            | InstKind::IndexOutside { .. }
            | InstKind::ArrayListStore { .. }
            | InstKind::ArrayLoadInBounds { .. }
            | InstKind::ScanBlock { .. }
            | InstKind::ScanSelect { .. }
            | InstKind::ArrayStoreInBounds { .. }
            | InstKind::ArrayPrefetch { .. }
            | InstKind::ListAdd { .. }
            | InstKind::ListInsert { .. }
            | InstKind::ListRemove { .. }
            | InstKind::ListRemoveValue { .. }
            | InstKind::ArrayClone { .. }
            | InstKind::ListClone { .. }
            | InstKind::MapLength { .. }
            | InstKind::MapVersion { .. }
            | InstKind::MapKeys { .. }
            | InstKind::MapSortedKeys { .. }
            | InstKind::MapValues { .. }
            | InstKind::MapEntries { .. }
            | InstKind::MapIsEmpty { .. }
            | InstKind::MapSet { .. }
            | InstKind::MapContainsKey { .. }
            | InstKind::MapGet { .. }
            | InstKind::MapFind { .. }
            | InstKind::MapRemove { .. }
            | InstKind::MapClear { .. }
            | InstKind::SetLength { .. }
            | InstKind::SetValues { .. }
            | InstKind::SetSortedElements { .. }
            | InstKind::SetIsEmpty { .. }
            | InstKind::SetAdd { .. }
            | InstKind::SetContains { .. }
            | InstKind::SetRemove { .. }
            | InstKind::SetClear { .. }
            | InstKind::SetOperation { .. }
            | InstKind::ArraySlice { .. }
            | InstKind::SliceAssign { .. }
            | InstKind::ResourceTransfer { .. }
            | InstKind::DependentFrom { .. }
            | InstKind::PinObject { .. }
            | InstKind::UnpinObject { .. } => Vec::new(),
        }
    }

    /// The operands an instruction reads, borrowed for rewriting.
    pub fn operands_mut(&mut self) -> Vec<&mut Operand> {
        match self {
            InstKind::BorrowViewStart { mutex, .. } => vec![mutex],
            InstKind::BorrowViewEnd { view } | InstKind::BorrowViewLoad { view } => vec![view],
            InstKind::BorrowViewFieldLoad { view, .. } => vec![view],
            InstKind::BorrowViewFieldStore { view, value, .. } => vec![view, value],
            InstKind::BorrowViewStore { view, value } => vec![view, value],
            InstKind::MutexWithCall {
                mutex, callback, ..
            } => vec![mutex, callback],
            InstKind::MutexNew { payload, .. } => payload.iter_mut().collect(),
            InstKind::OnceInit { once, callback, .. } => vec![once, callback],
            InstKind::SyncGate { gate, .. } => vec![gate],
            InstKind::ProjectGlobalSet { value, .. } => vec![value],
            InstKind::ProjectGlobalWatchSubscribe { channel, .. } => vec![channel],
            InstKind::ProjectGlobalWatchNext { token, .. }
            | InstKind::ProjectGlobalWatchClose { token } => vec![token],
            InstKind::ProjectGlobalInit { .. } | InstKind::ProjectGlobalGet { .. } => Vec::new(),
            InstKind::ConstInt(_)
            | InstKind::ConstBool(_)
            | InstKind::ConstString(_)
            | InstKind::ConstChar(_)
            | InstKind::MutexAcquire { .. }
            | InstKind::MutexRelease { .. }
            | InstKind::SafepointPoll => Vec::new(),
            InstKind::FatalError(message) => vec![message],
            InstKind::Throw(exception) => vec![exception],
            InstKind::Keep(value) => vec![value],
            InstKind::SetSuppressed {
                exception,
                suppressed,
            } => vec![exception, suppressed],
            InstKind::StackTrace(exception) | InstKind::Suppressed(exception) => vec![exception],
            InstKind::HasPendingException
            | InstKind::IsCancelled
            | InstKind::StackExhausted
            | InstKind::CancelShieldEnter
            | InstKind::CancelShieldExit
            | InstKind::TakePendingException
            | InstKind::OfferPendingException => Vec::new(),
            InstKind::Load(_) => Vec::new(),
            InstKind::Store(_, operand) => vec![operand],
            InstKind::AtomicNew { value, .. } => vec![value],
            InstKind::AtomicLoad { object, order, .. } => {
                let mut operands = vec![object];
                operands.extend(order.iter_mut());
                operands
            }
            InstKind::AtomicStore {
                object,
                value,
                order,
            }
            | InstKind::AtomicExchange {
                object,
                value,
                order,
                ..
            }
            | InstKind::AtomicFetchAdd {
                object,
                value,
                order,
                ..
            }
            | InstKind::AtomicFetchSub {
                object,
                value,
                order,
                ..
            } => {
                let mut operands = vec![object, value];
                operands.extend(order.iter_mut());
                operands
            }
            InstKind::AtomicCompareExchange {
                object,
                current,
                new_value,
                success_order,
                failure_order,
                ..
            } => vec![object, current, new_value, success_order, failure_order],
            InstKind::Alloc(_) | InstKind::ObjectNew => Vec::new(),
            InstKind::ObjectSeal { object } => vec![object],
            InstKind::DynamicObjectUnbox { value } => vec![value],
            InstKind::ObjectConform { object, .. } => vec![object],
            InstKind::BuildValue { fields, .. } => fields.iter_mut().collect(),
            InstKind::BuildEnum { fields, .. } => fields.iter_mut().collect(),
            InstKind::UnionInject { payload, .. } => vec![payload],
            InstKind::UnionTag(value) | InstKind::UnionProject { value, .. } => vec![value],
            InstKind::Discriminant(operand) => vec![operand],
            InstKind::CheckedCast { object, .. } => vec![object],
            InstKind::IsInstance { object, .. } => vec![object],
            InstKind::ClassIndex { object, .. } => vec![object],
            InstKind::Undefined | InstKind::JsonNullDynamic => vec![],
            InstKind::Retype(operand) => vec![operand],
            InstKind::IntCast(operand) => vec![operand],
            InstKind::ConstFloat(_, _) | InstKind::ConstDecimal(_) => Vec::new(),
            InstKind::FloatCast(operand)
            | InstKind::IntToFloat(operand)
            | InstKind::FloatToInt(operand)
            | InstKind::IntToDecimal(operand)
            | InstKind::DecimalToInt(operand)
            | InstKind::DecimalToFloat(operand)
            | InstKind::FloatToDecimal(operand) => vec![operand],
            InstKind::StringGraphemeOffset { string, index } => vec![string, index],
            InstKind::GraphemeLenAt { string, offset } => vec![string, offset],
            InstKind::GraphemeSlice {
                string,
                offset,
                len,
            } => vec![string, offset, len],
            InstKind::Concat { left, right } => vec![left, right],
            InstKind::ConcatParts(parts) => parts.iter_mut().collect(),
            InstKind::Repeat { string, count } => vec![string, count],
            InstKind::CallContract { object, args, .. } => {
                let mut operands = vec![object];
                operands.extend(args.iter_mut());
                operands
            }
            InstKind::CallVirtual { object, args, .. } => {
                let mut operands = vec![object];
                operands.extend(args.iter_mut());
                operands
            }
            InstKind::LoadField { object, .. } => vec![object],
            InstKind::StoreField { object, value, .. } => vec![object, value],
            InstKind::DynamicPack { value } => vec![value],
            InstKind::DynamicIsType { value, .. } | InstKind::DynamicUnbox { value, .. } => {
                vec![value]
            }
            InstKind::ObjectSet { object, key, value } => vec![object, key, value],
            InstKind::ObjectGet { object, key } => vec![object, key],
            InstKind::ObjectMerge {
                destination,
                source,
            } => vec![destination, source],
            InstKind::ObjectRest {
                object,
                excluded_keys,
            } => std::iter::once(object)
                .chain(excluded_keys.iter_mut())
                .collect(),
            InstKind::JsonStringifyDynamic { value } => vec![value],
            InstKind::JsonStringifyDynamicPretty { value } => vec![value],
            InstKind::JsonCanonicalizeDynamic { value } => vec![value],
            InstKind::JsonStringifyDynamicWithLimits {
                value,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            } => vec![
                value,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            ],
            InstKind::JsonParseDynamic { document, .. } => vec![document],
            InstKind::Json5ParseDynamic { document, .. } => vec![document],
            InstKind::JsonParseDynamicWithLimits {
                document,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
                ..
            } => vec![
                document,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            ],
            InstKind::JsonStreamReaderCreate {
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            } => vec![
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            ],
            InstKind::JsonStreamReaderPush { handle, chunk } => vec![handle, chunk],
            InstKind::JsonStreamReaderPushBytes { handle, chunk } => vec![handle, chunk],
            InstKind::JsonStreamReaderFinish { handle, .. }
            | InstKind::JsonStreamReaderCancel { handle } => vec![handle],
            InstKind::JsonStreamWriterCreate {
                value,
                max_chunk_bytes,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
                ..
            } => vec![
                value,
                max_chunk_bytes,
                max_document_bytes,
                max_nesting_depth,
                max_string_bytes,
                max_container_items,
                max_number_bytes,
            ],
            InstKind::JsonStreamWriterNextStatus {
                handle,
                max_chunk_bytes,
            } => vec![handle, max_chunk_bytes],
            InstKind::JsonStreamWriterTake { handle }
            | InstKind::JsonStreamWriterCancel { handle } => {
                vec![handle]
            }
            InstKind::JsonPointerDynamic { value, pointer, .. } => vec![value, pointer],
            InstKind::JsonPointerErrorKind { value, pointer } => vec![value, pointer],
            InstKind::JsonPathDynamic { value, query, .. } => vec![value, query],
            InstKind::JsonPathErrorKind { value, query } => vec![value, query],
            InstKind::JsonTape { operands, .. } => operands.iter_mut().collect(),
            InstKind::JsonSchemaValidateDynamic {
                value,
                schema,
                resolver,
                ..
            } => {
                let mut operands = vec![value, schema];
                operands.extend(resolver.iter_mut());
                operands
            }
            InstKind::Unary { operand, .. } => vec![operand],
            InstKind::Binary { left, right, .. } => vec![left, right],
            InstKind::CheckedArithmetic { left, right, .. } => vec![left, right],
            InstKind::Call { args, .. } => args.iter_mut().collect(),
            InstKind::ToString(operand) => vec![operand],
            InstKind::Float128Format { value, spec } => vec![value, spec],
            InstKind::Println(operand)
            | InstKind::Print(operand)
            | InstKind::PrintlnStderr(operand)
            | InstKind::PrintStderr(operand) => vec![operand],
            InstKind::FlushStdout { .. }
            | InstKind::FlushStderr { .. }
            | InstKind::EnvironmentListNames { .. }
            | InstKind::NetworkInterfacesSnapshot { .. } => Vec::new(),
            InstKind::StdinReadLineResult { .. } | InstKind::StdinReadChar { .. } => Vec::new(),
            InstKind::StdinReadBytes { max, .. } => vec![max],
            InstKind::StdinReadExact { count, .. } => vec![count],
            InstKind::EnvironmentGet { name, .. } | InstKind::EnvironmentContains { name, .. } => {
                vec![name]
            }
            InstKind::FilesystemCall { args, .. } | InstKind::StreamCall { args, .. } => {
                args.iter_mut().collect()
            }
            InstKind::NetworkTcpConnect { endpoint, .. }
            | InstKind::NetworkDnsResolve { endpoint, .. }
            | InstKind::NetworkTlsConnect { endpoint, .. }
            | InstKind::NetworkTcpListen { endpoint, .. } => vec![endpoint],
            InstKind::NetworkTlsConnectWithRoots {
                endpoint,
                roots_der,
                allow_tls12,
                ..
            } => vec![endpoint, roots_der, allow_tls12],
            InstKind::NetworkTlsConnectWithAlpn {
                endpoint,
                roots_der,
                allow_tls12,
                protocols,
                ..
            } => vec![endpoint, roots_der, allow_tls12, protocols],
            InstKind::NetworkTlsUpgradeTcp {
                tcp_handle,
                endpoint,
                roots_der,
                allow_tls12,
                protocols,
                ..
            } => vec![tcp_handle, endpoint, roots_der, allow_tls12, protocols],
            InstKind::NetworkTlsConnectWithClientIdentity {
                endpoint,
                roots_der,
                certificate_chain_der,
                private_key_der,
                allow_tls12,
                protocols,
                ..
            } => vec![
                endpoint,
                roots_der,
                certificate_chain_der,
                private_key_der,
                allow_tls12,
                protocols,
            ],
            InstKind::NetworkUdpConnect { endpoint, .. }
            | InstKind::NetworkUdpBind { endpoint, .. } => vec![endpoint],
            InstKind::NetworkLocalConnect { endpoint, .. } => vec![endpoint],
            InstKind::NetworkLocalBind {
                endpoint,
                remove_stale,
                ..
            } => {
                vec![endpoint, remove_stale]
            }
            InstKind::NetworkLocalAccept { handle, .. }
            | InstKind::NetworkLocalClose { handle, .. }
            | InstKind::NetworkLocalShutdown { handle, .. }
            | InstKind::NetworkLocalIsClosed { handle, .. } => vec![handle],
            InstKind::NetworkLocalRead {
                handle, max_bytes, ..
            } => vec![handle, max_bytes],
            InstKind::NetworkLocalWrite { handle, bytes, .. } => vec![handle, bytes],
            InstKind::NetworkUdpSend { handle, bytes, .. } => vec![handle, bytes],
            InstKind::NetworkUdpSendTo {
                handle,
                bytes,
                endpoint,
                ..
            } => {
                vec![handle, bytes, endpoint]
            }
            InstKind::NetworkUdpSendBroadcast {
                handle,
                bytes,
                endpoint,
                ..
            }
            | InstKind::NetworkUdpSendMulticast {
                handle,
                bytes,
                endpoint,
                ..
            } => {
                vec![handle, bytes, endpoint]
            }
            InstKind::NetworkUdpJoinMulticast { handle, group, .. }
            | InstKind::NetworkUdpLeaveMulticast { handle, group, .. } => vec![handle, group],
            InstKind::NetworkUdpReceive {
                handle, max_bytes, ..
            } => vec![handle, max_bytes],
            InstKind::NetworkUdpClose { handle, .. }
            | InstKind::NetworkUdpLocalAddress { handle, .. }
            | InstKind::NetworkUdpIsClosed { handle } => {
                vec![handle]
            }
            InstKind::NetworkTlsListen {
                endpoint,
                certificate_chain_der,
                private_key_der,
                allow_tls12,
                ..
            } => vec![
                endpoint,
                certificate_chain_der,
                private_key_der,
                allow_tls12,
            ],
            InstKind::NetworkTlsListenWithClientAuth {
                endpoint,
                certificate_chain_der,
                private_key_der,
                client_roots_der,
                allow_tls12,
                ..
            } => vec![
                endpoint,
                certificate_chain_der,
                private_key_der,
                client_roots_der,
                allow_tls12,
            ],
            InstKind::NetworkIpAddressParse { value, .. } => vec![value],
            InstKind::NetworkTcpOriginNormalize { host, port, .. } => vec![host, port],
            InstKind::NetworkTcpRead {
                handle, max_bytes, ..
            }
            | InstKind::NetworkTlsRead {
                handle, max_bytes, ..
            } => vec![handle, max_bytes],
            InstKind::NetworkTcpWrite { handle, bytes, .. }
            | InstKind::NetworkTcpWriteAll { handle, bytes, .. }
            | InstKind::NetworkTlsWriteAll { handle, bytes, .. } => vec![handle, bytes],
            InstKind::NetworkTcpShutdown { handle, .. }
            | InstKind::NetworkTcpClose { handle, .. }
            | InstKind::NetworkTlsShutdown { handle, .. }
            | InstKind::NetworkTlsClose { handle, .. }
            | InstKind::NetworkTlsIsClosed { handle }
            | InstKind::NetworkTlsListenerIsClosed { handle }
            | InstKind::NetworkTlsPeerAddress { handle, .. }
            | InstKind::NetworkTlsNegotiatedAlpn { handle, .. }
            | InstKind::NetworkTlsPeerCertificateSha256 { handle, .. }
            | InstKind::NetworkTcpIsClosed { handle }
            | InstKind::NetworkTcpPeerAddress { handle, .. } => vec![handle],
            InstKind::NetworkTcpAccept {
                handle,
                shutdown_control,
                ..
            }
            | InstKind::NetworkTlsAccept {
                handle,
                shutdown_control,
                ..
            } => std::iter::once(handle)
                .chain(shutdown_control.iter_mut())
                .collect(),
            InstKind::NetworkTcpCloseListener { handle, .. }
            | InstKind::NetworkTcpListenerIsClosed { handle }
            | InstKind::NetworkTlsCloseListener { handle, .. } => vec![handle],
            InstKind::HttpGet { url, .. } => vec![url],
            InstKind::HttpRequest {
                method,
                url,
                body,
                headers,
                validate_json,
                ..
            } => vec![method, url, body, headers, validate_json],
            InstKind::HttpClientCreate { max_origins, .. } => vec![max_origins],
            InstKind::HttpClientCreateWithOptions {
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
                ..
            } => vec![
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
            ],
            InstKind::HttpClientCreateWithTrustRoots {
                roots,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
                ..
            } => vec![
                roots,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
            ],
            InstKind::HttpClientCreateWithProxy {
                proxy_url,
                proxy_credentials,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
                ..
            } => vec![
                proxy_url,
                proxy_credentials,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
            ],
            InstKind::HttpClientCreateWithProxyAndTrustRoots {
                proxy_url,
                proxy_credentials,
                roots,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
                ..
            } => vec![
                proxy_url,
                proxy_credentials,
                roots,
                max_origins,
                connect_timeout_ms,
                response_headers_timeout_ms,
                response_idle_timeout_ms,
                protocol_code,
            ],
            InstKind::HttpClientRequest {
                handle,
                method,
                url,
                body,
                headers,
                validate_json,
                ..
            } => {
                vec![handle, method, url, body, headers, validate_json]
            }
            InstKind::HttpClientRequestStream {
                handle,
                method,
                url,
                headers,
                callback,
                ..
            } => {
                vec![handle, method, url, headers, callback]
            }
            InstKind::HttpClientAction { handle, .. } => vec![handle],
            InstKind::HttpWebSocketConnect {
                url,
                origin,
                subprotocols,
                ..
            } => {
                vec![url, origin, subprotocols]
            }
            InstKind::HttpWebSocketConnectWithTrustRoots {
                url,
                origin,
                subprotocols,
                roots_der,
                allow_tls12,
                ..
            } => vec![url, origin, subprotocols, roots_der, allow_tls12],
            InstKind::HttpWebSocketSend { handle, record, .. } => vec![handle, record],
            InstKind::HttpWebSocketReceive { handle, .. }
            | InstKind::HttpWebSocketClose { handle, .. } => vec![handle],
            InstKind::HttpWebSocketCloseWith {
                handle,
                code,
                reason,
                ..
            } => vec![handle, code, reason],
            InstKind::HttpRequestSecret {
                method,
                url,
                body,
                headers,
                header_name,
                secret_value,
                ..
            } => vec![method, url, body, headers, header_name, secret_value],
            InstKind::HttpHead { url, .. } => vec![url],
            InstKind::HttpQuery { url, query, .. } => vec![url, query],
            InstKind::HttpQueryWithContentType {
                url,
                query,
                content_type,
                ..
            } => vec![url, query, content_type],
            InstKind::HttpPost { url, body, .. } => vec![url, body],
            InstKind::HttpPostJson { url, body, .. } => vec![url, body],
            InstKind::HttpPostBytes { url, body, .. } => vec![url, body],
            InstKind::HttpGetStream { url, headers, .. } => vec![url, headers],
            InstKind::HttpResponseToStream {
                status,
                body,
                headers,
                ..
            } => vec![status, body, headers],
            InstKind::HttpRequestStream {
                method,
                url,
                headers,
                callback,
                ..
            } => vec![method, url, headers, callback],
            InstKind::HttpRegisterServerResponseProducer { callback, .. } => vec![callback],
            InstKind::HttpResponseReadChunk {
                handle, max_bytes, ..
            } => vec![handle, max_bytes],
            InstKind::HttpResponseReadAll { handle, .. } => vec![handle],
            InstKind::HttpResponseReadSseEvent { handle, .. } => vec![handle],
            InstKind::HttpResponseSseHeartbeatCount { handle } => vec![handle],
            InstKind::HttpResponseStreamClose { handle } => vec![handle],
            InstKind::HttpUrlNormalize { value, .. } => vec![value],
            InstKind::HttpUrlResolve {
                base, reference, ..
            } => vec![base, reference],
            InstKind::HttpValueOperation {
                op,
                handle,
                text,
                data,
                ..
            }
            | InstKind::NetworkOperation {
                op,
                handle,
                text,
                data,
                ..
            } => vec![op, handle, text, data],
            InstKind::HttpServerApplyLimits {
                header_bytes,
                header_count,
                body_bytes,
                multipart_parts,
                handler_timeout_ms,
                forward_refusals,
                body_memory,
            } => vec![
                header_bytes,
                header_count,
                body_bytes,
                multipart_parts,
                handler_timeout_ms,
                forward_refusals,
                body_memory,
            ],
            InstKind::HttpResponseText { body, .. } => vec![body],
            InstKind::HttpResponseHeaderValues { headers, name, .. } => vec![headers, name],
            InstKind::HttpRouteMatch { pattern, path } => vec![pattern, path],
            InstKind::HttpFormParse {
                body, content_type, ..
            } => vec![body, content_type],
            InstKind::HttpMultipartParse {
                body, content_type, ..
            } => vec![body, content_type],
            InstKind::HttpServerControlCreate => vec![],
            InstKind::HttpServerControlRequestShutdown { handle } => vec![handle],
            InstKind::HttpServerServeOnce {
                stream_handle,
                max_requests,
                callback,
                ..
            } => vec![stream_handle, max_requests, callback],
            InstKind::HttpServerServeListener {
                listener_handle,
                control_handle,
                max_accepted,
                max_connections,
                max_handlers,
                header_timeout_ms,
                drain_timeout_ms,
                callback,
                ..
            } => vec![
                listener_handle,
                control_handle,
                max_accepted,
                max_connections,
                max_handlers,
                header_timeout_ms,
                drain_timeout_ms,
                callback,
            ],
            InstKind::HttpServerServeHttp3 {
                endpoint,
                certificate_chain_der,
                private_key_der,
                max_requests,
                max_connections,
                callback,
                ..
            } => vec![
                endpoint,
                certificate_chain_der,
                private_key_der,
                max_requests,
                max_connections,
                callback,
            ],
            InstKind::HttpServerWebSocketServeOnce {
                stream_handle,
                path,
                allowed_origins,
                allow_missing_origin,
                protocols,
                max_messages,
                callback,
                ..
            } => vec![
                stream_handle,
                path,
                allowed_origins,
                allow_missing_origin,
                protocols,
                max_messages,
                callback,
            ],
            InstKind::HttpServerWebSocketServeHttp3Once {
                endpoint,
                certificate_chain_der,
                private_key_der,
                path,
                allowed_origins,
                allow_missing_origin,
                protocols,
                max_messages,
                idle_timeout_ms,
                callback,
                ..
            } => vec![
                endpoint,
                certificate_chain_der,
                private_key_der,
                path,
                allowed_origins,
                allow_missing_origin,
                protocols,
                max_messages,
                idle_timeout_ms,
                callback,
            ],
            InstKind::NullValue(_) => Vec::new(),
            InstKind::Wrap { value, .. } => vec![value],
            InstKind::IsNull(operand) | InstKind::Unwrap(operand) => vec![operand],
            InstKind::MakeClosure { captures, .. } => captures.iter_mut().collect(),
            InstKind::CallClosure { callee, args, .. } => {
                let mut operands = vec![callee];
                operands.extend(args.iter_mut());
                operands
            }
            InstKind::PointerFromSlot(_) => Vec::new(),
            InstKind::PointerFromField { object, .. } => vec![object],
            InstKind::WordCast(operand) => vec![operand],
            InstKind::PointerRead(operand)
            | InstKind::PointerCast(operand)
            | InstKind::PointerIsNull(operand) => vec![operand],
            InstKind::PointerWrite { pointer, value } => vec![pointer, value],
            InstKind::PointerOffset { pointer, amount }
            | InstKind::PointerOffsetBytes { pointer, amount } => {
                vec![pointer, amount]
            }
            InstKind::WeakFrom(operand)
            | InstKind::WeakUpgrade(operand)
            | InstKind::WeakIsAlive(operand)
            | InstKind::Clone(operand) => vec![operand],
            InstKind::JournalBegin => Vec::new(),
            InstKind::JournalRecordSlot { journal, .. } => vec![journal],
            InstKind::JournalRecordField {
                journal, object, ..
            } => vec![journal, object],
            InstKind::JournalCommit { .. } | InstKind::JournalRollback { .. } => Vec::new(),
            InstKind::NativeSliceValidate {
                pointer, length, ..
            } => vec![pointer, length],
            InstKind::NativeSliceValue { pointer, length } => vec![pointer, length],
            InstKind::NativeSliceLength(operand) => vec![operand],
            InstKind::ArrayLength(operand) | InstKind::ListLength(operand) => vec![operand],
            InstKind::NativeSliceLoad { receiver, index } => vec![receiver, index],
            InstKind::NativeSliceStore {
                receiver,
                index,
                value,
            } => vec![receiver, index, value],
            InstKind::MakeCallable { captures, .. } => captures.iter_mut().collect(),
            InstKind::CallCallable { callable, args } => {
                let mut operands = vec![callable];
                operands.extend(args.iter_mut());
                operands
            }
            InstKind::ThreadRun { .. } => Vec::new(),
            InstKind::ResourceTransfer { source } => vec![source],
            InstKind::DependentFrom { base, field_ptr } => vec![base, field_ptr],
            InstKind::PinObject { object } | InstKind::UnpinObject { object } => vec![object],
            InstKind::ArrayNew { capacity, .. } => vec![capacity],
            InstKind::ListNew { .. }
            | InstKind::DequeNew { .. }
            | InstKind::PriorityQueueNew { .. }
            | InstKind::MapNew { .. }
            | InstKind::SetNew { .. } => Vec::new(),
            InstKind::ArrayListLoad { receiver, index }
            | InstKind::ArrayLoadInBounds { receiver, index }
            | InstKind::ArrayPrefetch {
                receiver, index, ..
            }
            | InstKind::IndexOutside { receiver, index } => vec![receiver, index],
            InstKind::ScanBlock {
                receiver,
                index,
                value,
                ..
            } => vec![receiver, index, value],
            InstKind::ScanSelect { receiver, length } => vec![receiver, length],
            InstKind::DequeLength(receiver)
            | InstKind::DequeIsEmpty(receiver)
            | InstKind::DequeVersion(receiver)
            | InstKind::ListVersion(receiver)
            | InstKind::SetVersion(receiver)
            | InstKind::DequeFront(receiver)
            | InstKind::DequeBack(receiver)
            | InstKind::DequePopFront(receiver)
            | InstKind::DequePopBack(receiver)
            | InstKind::DequeClear(receiver) => vec![receiver],
            InstKind::PriorityQueueLength(receiver)
            | InstKind::PriorityQueueIsEmpty(receiver)
            | InstKind::PriorityQueueVersion(receiver)
            | InstKind::PriorityQueuePeek(receiver)
            | InstKind::PriorityQueueDequeue(receiver) => vec![receiver],
            InstKind::PriorityQueueEnqueue { receiver, value } => vec![receiver, value],
            InstKind::DequePushFront { receiver, value }
            | InstKind::DequePushBack { receiver, value } => vec![receiver, value],
            InstKind::ArrayListStore {
                receiver,
                index,
                value,
            }
            | InstKind::ArrayStoreInBounds {
                receiver,
                index,
                value,
            } => vec![receiver, index, value],
            InstKind::ListAdd { receiver, value } => vec![receiver, value],
            InstKind::ListInsert {
                receiver,
                index,
                value,
            } => vec![receiver, index, value],
            InstKind::ListRemove { receiver, index } => vec![receiver, index],
            InstKind::ListRemoveValue { receiver, value } => vec![receiver, value],
            InstKind::MapLength(receiver)
            | InstKind::MapVersion(receiver)
            | InstKind::MapKeys(receiver)
            | InstKind::MapSortedKeys(receiver)
            | InstKind::MapValues(receiver)
            | InstKind::MapEntries(receiver)
            | InstKind::MapIsEmpty(receiver)
            | InstKind::MapClear(receiver)
            | InstKind::SetLength(receiver)
            | InstKind::SetValues(receiver)
            | InstKind::SetSortedElements(receiver)
            | InstKind::SetIsEmpty(receiver)
            | InstKind::SetClear(receiver)
            | InstKind::ArrayClone { receiver }
            | InstKind::ListClone { receiver } => vec![receiver],
            InstKind::MapSet {
                receiver,
                key,
                value,
            } => vec![receiver, key, value],
            InstKind::MapContainsKey { receiver, key } | InstKind::MapFind { receiver, key } => {
                vec![receiver, key]
            }
            InstKind::MapGet { receiver, key } => vec![receiver, key],
            InstKind::MapRemove { receiver, key } => vec![receiver, key],
            InstKind::SetAdd { receiver, value }
            | InstKind::SetContains { receiver, value }
            | InstKind::SetRemove { receiver, value } => {
                vec![receiver, value]
            }
            InstKind::SetOperation { left, right, .. } => vec![left, right],
            InstKind::ArraySlice {
                receiver,
                start,
                end,
                step,
            } => vec![receiver, start, end, step],
            InstKind::SliceAssign {
                receiver,
                source,
                start,
                end,
                step,
            } => vec![receiver, source, start, end, step],
            InstKind::ScopeEnter | InstKind::ScopeEnterCollectAll => Vec::new(),
            InstKind::ScopeExit { scope }
            | InstKind::ScopeExitCollectAll { scope }
            | InstKind::ScopeCancel { scope } => vec![scope],
            InstKind::JobDiscard { job } => vec![job],
            InstKind::ScopeOutcomeWaitTake { scope, .. } => vec![scope],
            InstKind::BranchStart {
                body, scope, delay, ..
            } => {
                let mut operands = vec![body, scope];
                operands.extend(delay.iter_mut());
                operands
            }
            InstKind::BackgroundStart { body, .. } => vec![body],
            InstKind::ServiceStart { body, .. } => vec![body],
            InstKind::ServiceReady { context, .. } => vec![context],
            InstKind::BranchJoin { scope, job } => vec![scope, job],
            InstKind::ScopeAbandon { scope, thrown } => {
                std::iter::once(scope).chain(thrown).collect()
            }
            InstKind::JobWait { job, .. }
            | InstKind::JobOutcomeWaitTake { job, .. }
            | InstKind::JobOutcomeTake { job, .. }
            | InstKind::JobDone { job }
            | InstKind::JobCancel { job } => {
                vec![job]
            }
            InstKind::JobCancelWithCleanupFailure { job } => vec![job],
            InstKind::JobWaitAny { jobs } | InstKind::JobWaitAnyWithTimer { jobs } => {
                jobs.iter_mut().collect()
            }
            InstKind::JobResultLoad { box_pointer, .. } => vec![box_pointer],
            InstKind::TimerSleep { nanos } => vec![nanos],
            InstKind::AppSetShutdownGrace { nanos } => vec![nanos],
            InstKind::AppSetBackgroundError { callable, .. } => vec![callable],
            InstKind::ChannelNew {
                capacity, limit, ..
            } => vec![capacity, limit],
            InstKind::ChannelSend { channel, value }
            | InstKind::ChannelTrySend { channel, value } => {
                vec![channel, value]
            }
            InstKind::ChannelRecv { channel, .. }
            | InstKind::ChannelTryRecv { channel, .. }
            | InstKind::ChannelClose { channel }
            | InstKind::ChannelLength(channel)
            | InstKind::ChannelIsClosed(channel)
            | InstKind::ChannelCapacity(channel) => vec![channel],
            InstKind::ChannelDrain { channel, .. } => vec![channel],
            InstKind::ParallelForStart {
                body,
                count,
                budget_a,
                budget_b,
                ..
            } => vec![body, count, budget_a, budget_b],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Operand(pub ValueId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

/// Which runtime entry point a [`InstKind::BranchStart`] uses, and whether the
/// scope awaits the branch or cancels it on exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BranchKind {
    /// `spawn` — the scope registers and awaits the branch.
    Spawn,
    /// `Timer.after` — ambient one-shot; the scope cancels it on exit.
    TimerAfter,
    /// `Timer.every` — ambient fixed-delay loop; the scope cancels it on exit.
    TimerEvery,
}

impl BranchKind {
    /// Whether the scope cancels the branch on exit rather than joining it.
    pub const fn is_ambient(self) -> bool {
        matches!(self, BranchKind::TimerAfter | BranchKind::TimerEvery)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SetOperation {
    Union,
    Intersection,
    Difference,
    SymmetricDifference,
    IsSubsetOf,
    IsSupersetOf,
    IsDisjoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
    /// `is`: whether two references name the same instance.
    ///
    /// A comparison of addresses, which is why it needs no contract and no
    /// runtime call: identity *is* the address.
    Identical,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinaryOp {
    /// Type produced by the operator given its operands.
    pub const fn result_type(self, operand: IrType) -> IrType {
        use BinaryOp::*;
        match self {
            Add | Sub | Mul | Div | Rem | BitAnd | BitOr | BitXor | Shl | Shr => operand,
            Eq | NotEq | Lt | LtEq | Gt | GtEq | And | Or | Identical => IrType::Boolean,
        }
    }
}

/// How a basic block ends.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Terminator {
    Return(Option<Operand>),
    /// Propagates cooperative cancellation after this function's cleanup.
    /// This is distinct from exceptions and cannot be handled by `catch`.
    Cancel,
    /// Control never arrives here.
    ///
    /// A block still needs a terminator even when nothing can reach it — the
    /// block after `loop { return x; }` is the ordinary case. Inventing a
    /// return value for it would have to invent one of the function's type,
    /// and that value would be a lie about code that never runs.
    Unreachable,
    Jump(BlockId),
    Branch {
        condition: Operand,
        then_block: BlockId,
        else_block: BlockId,
    },
    /// Exhaustively dispatches to one block per canonical union alternative.
    UnionDispatch {
        value: Operand,
        union_id: u32,
        targets: Vec<BlockId>,
    },
}

impl Terminator {
    /// The blocks control may go to next, to change them.
    pub(crate) fn successors_mut(&mut self) -> Vec<&mut BlockId> {
        match self {
            Terminator::Return(_) | Terminator::Cancel | Terminator::Unreachable => Vec::new(),
            Terminator::Jump(target) => vec![target],
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => vec![then_block, else_block],
            Terminator::UnionDispatch { targets, .. } => targets.iter_mut().collect(),
        }
    }

    /// Blocks this terminator can transfer control to.
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Return(_) | Terminator::Cancel | Terminator::Unreachable => Vec::new(),
            Terminator::Jump(target) => vec![*target],
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Terminator::UnionDispatch { targets, .. } => targets.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_string_needs_allocation_in_this_subset() {
        assert!(IrType::String.needs_allocation());
        assert!(!IrType::Int(IntWidth::I32).needs_allocation());
        assert!(!IrType::Boolean.needs_allocation());
        assert!(!IrType::Void.needs_allocation());
    }

    #[test]
    fn arithmetic_preserves_the_operand_type() {
        assert_eq!(
            BinaryOp::Add.result_type(IrType::Int(IntWidth::I32)),
            IrType::Int(IntWidth::I32)
        );
    }

    #[test]
    fn comparison_and_logic_yield_boolean() {
        for op in [BinaryOp::Eq, BinaryOp::Lt, BinaryOp::And, BinaryOp::Or] {
            assert_eq!(op.result_type(IrType::Int(IntWidth::I32)), IrType::Boolean);
        }
    }

    #[test]
    fn a_return_has_no_successors() {
        assert!(Terminator::Return(None).successors().is_empty());
    }

    #[test]
    fn a_branch_has_two_successors() {
        let t = Terminator::Branch {
            condition: Operand(ValueId(0)),
            then_block: BlockId(1),
            else_block: BlockId(2),
        };
        assert_eq!(t.successors(), vec![BlockId(1), BlockId(2)]);
    }

    #[test]
    fn interning_a_literal_reuses_it() {
        let mut module = Module::default();
        let first = module.intern_string("hola");
        let second = module.intern_string("hola");
        let other = module.intern_string("chau");

        assert_eq!(first, second);
        assert_ne!(first, other);
        assert_eq!(module.strings.len(), 2);
    }
}
