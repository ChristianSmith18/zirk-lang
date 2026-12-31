//! Compiler-only types for decorator checking and execution.
//!
//! These types intentionally do not implement conversion into [`Type`]. A
//! decorator target or builder is metadata supplied to compile-time code, not
//! a value that can be stored in an ordinary Zirk variable or returned from a
//! runtime function.

use crate::{CanonicalConst, Type};
use zirk_ast::{DecoratorDependencyKind, DecoratorTargetKind, Expr, Mutability, Visibility};
use zirk_diagnostics::Span;

/// Semantic pseudo-types that exist only in a decorator evaluation context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoratorOnlyType {
    Target(DecoratorTargetKind),
    Context,
    Application,
    Applications,
    Builder(DecoratorTargetKind),
    Wrapper(DecoratorTargetKind),
    Next,
}

/// A value tagged with a compiler-only decorator pseudo-type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoratorOnlyValue {
    ty: DecoratorOnlyType,
    span: Span,
}

impl DecoratorOnlyValue {
    pub const fn new(ty: DecoratorOnlyType, span: Span) -> Self {
        Self { ty, span }
    }

    pub const fn ty(&self) -> DecoratorOnlyType {
        self.ty
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Target data is a closed typed snapshot. Its public API exposes shared
/// references only, so decorator evaluation cannot mutate compiler metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorTargetSnapshot {
    kind: DecoratorTargetKind,
    name: String,
    ty: Type,
    span: Span,
    metadata: DecoratorTargetMetadata,
}

impl DecoratorTargetSnapshot {
    pub fn new(
        kind: DecoratorTargetKind,
        name: impl Into<String>,
        ty: Type,
        span: Span,
        metadata: DecoratorTargetMetadata,
    ) -> Result<Self, DecoratorTargetMetadataError> {
        if !metadata.matches(kind) {
            return Err(DecoratorTargetMetadataError { kind });
        }
        Ok(Self {
            kind,
            name: name.into(),
            ty,
            span,
            metadata,
        })
    }

    pub const fn kind(&self) -> DecoratorTargetKind {
        self.kind
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn ty(&self) -> Type {
        self.ty
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    pub fn metadata(&self) -> &DecoratorTargetMetadata {
        &self.metadata
    }
}

/// Rejects metadata whose shape does not match its target kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoratorTargetMetadataError {
    pub kind: DecoratorTargetKind,
}

/// Immutable data exposed for one target category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoratorTargetMetadata {
    Class {
        is_abstract: bool,
        type_parameters: Vec<DecoratorTypeParameter>,
        members: Vec<DecoratorMemberSnapshot>,
    },
    Attribute {
        visibility: Visibility,
        mutability: Mutability,
    },
    Callable {
        signature: DecoratorCallableSignature,
        visibility: Visibility,
        is_static: bool,
        has_body: bool,
    },
    Parameter {
        parameter: DecoratorParameterSnapshot,
        position: usize,
    },
}

impl DecoratorTargetMetadata {
    fn matches(&self, kind: DecoratorTargetKind) -> bool {
        matches!(
            (kind, self),
            (DecoratorTargetKind::Class, Self::Class { .. })
                | (DecoratorTargetKind::Attribute, Self::Attribute { .. })
                | (DecoratorTargetKind::Function, Self::Callable { .. })
                | (DecoratorTargetKind::Method, Self::Callable { .. })
                | (DecoratorTargetKind::Parameter, Self::Parameter { .. })
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorTypeParameter {
    pub name: String,
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorMemberSnapshot {
    pub name: String,
    pub ty: Type,
    pub visibility: Visibility,
    pub mutability: Option<Mutability>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorParameterSnapshot {
    pub name: String,
    pub ty: Type,
    pub optional: bool,
    pub variadic: bool,
    pub promoted: Option<(Visibility, Mutability)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorCallableSignature {
    pub parameters: Vec<DecoratorParameterSnapshot>,
    pub returns: Type,
    pub throws: Vec<Type>,
    pub type_parameters: Vec<DecoratorTypeParameter>,
    pub receiver_mutability: Option<Mutability>,
    pub has_body: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorArgument {
    pub name: Option<String>,
    pub value: CanonicalConst,
    pub span: Span,
}

/// Fully resolved record for one source application. Arguments remain local
/// to this record, including when the record belongs to a repeatable group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorApplicationRecord {
    decorator: String,
    arguments: Vec<DecoratorArgument>,
    application_span: Span,
    target_span: Span,
}

/// A decorator declaration after parameter types, dependency names, and
/// supported target blocks have been resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedDecoratorParameter {
    pub name: String,
    pub ty: Type,
    pub optional: bool,
    pub has_default: bool,
    pub variadic: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedDecoratorDependency {
    pub kind: DecoratorDependencyKind,
    pub names: Vec<String>,
    pub span: Span,
}

/// A contract without members that a decorator implements, directly or through
/// another family. `span` is the declaration of the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorFamily {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedDecoratorDeclaration {
    pub name: String,
    pub shared: bool,
    pub repeatable: bool,
    pub parameters: Vec<CheckedDecoratorParameter>,
    pub dependencies: Vec<CheckedDecoratorDependency>,
    pub families: Vec<DecoratorFamily>,
    pub targets: Vec<DecoratorTargetKind>,
    pub span: Span,
}

/// An argument checked against its resolved decorator parameter schema. The
/// expression is retained for deterministic compile-time evaluation later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedDecoratorArgument {
    pub name: Option<String>,
    pub is_spread: bool,
    pub ty: Type,
    pub expression: Expr,
    /// The identity of each class the argument names as a value, in order, as
    /// [`crate::CheckedProgram::class_values`] writes it.
    pub classes: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDecoratorApplication {
    pub decorator_name: String,
    pub decorator_span: Span,
    pub target_kind: DecoratorTargetKind,
    pub target_name: String,
    pub target_span: Span,
    pub application_span: Span,
    pub arguments: Vec<TypedDecoratorArgument>,
    /// The decorators of the members of a class, and of the parameters of a
    /// callable, when this one reads them.
    pub member_decorators: Vec<MemberDecorator>,
}

/// A decorator applied to a member or a parameter, as the decorator of the
/// declaration that contains it sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberDecorator {
    pub member: Span,
    /// The declared name, whatever name the import gave it.
    pub name: String,
    pub package: String,
    pub arguments: Vec<MemberDecoratorArgument>,
    /// The declared name and the package of each family.
    pub families: Vec<(String, String)>,
}

/// The evaluated argument of one parameter: `values` for a list, and `value`
/// for anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberDecoratorArgument {
    pub name: String,
    pub type_name: String,
    pub value: String,
    pub values: Vec<String>,
    /// The package of the class `value` names, empty for any other value.
    pub package: String,
    /// The same for each of `values`.
    pub packages: Vec<String>,
    pub is_null: bool,
}

/// Contiguous applications of one decorator on one target. Each record keeps
/// its own typed arguments and source spans in application order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorApplicationGroup {
    pub decorator_name: String,
    pub target_kind: DecoratorTargetKind,
    pub target_name: String,
    pub target_span: Span,
    pub applications: Vec<ResolvedDecoratorApplication>,
}

impl DecoratorApplicationRecord {
    pub fn new(
        decorator: impl Into<String>,
        arguments: Vec<DecoratorArgument>,
        application_span: Span,
        target_span: Span,
    ) -> Self {
        Self {
            decorator: decorator.into(),
            arguments,
            application_span,
            target_span,
        }
    }

    pub fn decorator(&self) -> &str {
        &self.decorator
    }

    pub fn arguments(&self) -> &[DecoratorArgument] {
        &self.arguments
    }

    pub const fn application_span(&self) -> Span {
        self.application_span
    }

    pub const fn target_span(&self) -> Span {
        self.target_span
    }
}

/// Ordering phase selected by `target.transform` or `target.wrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecoratorPhase {
    Inspect,
    Augment,
    Wrap,
}

/// Immutable invocation payload shared by one decorator phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorContext {
    target: DecoratorTargetSnapshot,
    phase: DecoratorPhase,
    applications: Vec<DecoratorApplicationRecord>,
}

impl DecoratorContext {
    pub fn new(
        target: DecoratorTargetSnapshot,
        phase: DecoratorPhase,
        applications: Vec<DecoratorApplicationRecord>,
    ) -> Self {
        Self {
            target,
            phase,
            applications,
        }
    }

    pub fn target(&self) -> &DecoratorTargetSnapshot {
        &self.target
    }

    pub const fn phase(&self) -> DecoratorPhase {
        self.phase
    }

    pub fn applications(&self) -> &[DecoratorApplicationRecord] {
        &self.applications
    }
}

/// Capability-bearing compiler object made available only in the matching
/// explicit phase payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorBuilder {
    target: DecoratorTargetKind,
    allowed_operations: Vec<DecoratorBuildOperation>,
}

impl DecoratorBuilder {
    pub fn new(
        target: DecoratorTargetKind,
        allowed_operations: Vec<DecoratorBuildOperation>,
    ) -> Self {
        Self {
            target,
            allowed_operations,
        }
    }

    pub const fn target(&self) -> DecoratorTargetKind {
        self.target
    }

    pub fn allowed_operations(&self) -> &[DecoratorBuildOperation] {
        &self.allowed_operations
    }

    pub fn permits(&self, operation: DecoratorBuildOperation) -> bool {
        self.allowed_operations.contains(&operation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecoratorBuildOperation {
    AddMember,
    AddCompatibleContract,
    AddDescriptor,
    AddRegistryEntry,
}

/// Typed wrapper handle with the callable contract it must preserve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorWrapper {
    target: DecoratorTargetKind,
    signature: DecoratorCallableSignature,
}

impl DecoratorWrapper {
    pub fn new(target: DecoratorTargetKind, signature: DecoratorCallableSignature) -> Self {
        Self { target, signature }
    }

    pub const fn target(&self) -> DecoratorTargetKind {
        self.target
    }

    pub fn signature(&self) -> &DecoratorCallableSignature {
        &self.signature
    }
}

/// Explicit phase payloads prevent an inspection-only decorator from
/// receiving an augmentation builder or executable wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorInspectionPayload {
    context: DecoratorContext,
}

impl DecoratorInspectionPayload {
    pub fn new(context: DecoratorContext) -> Result<Self, DecoratorPhasePayloadError> {
        if context.phase() != DecoratorPhase::Inspect {
            return Err(DecoratorPhasePayloadError::WrongPhase {
                expected: DecoratorPhase::Inspect,
                actual: context.phase(),
            });
        }
        Ok(Self { context })
    }

    pub fn context(&self) -> &DecoratorContext {
        &self.context
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorAugmentationPayload {
    context: DecoratorContext,
    builder: DecoratorBuilder,
}

impl DecoratorAugmentationPayload {
    pub fn new(
        context: DecoratorContext,
        builder: DecoratorBuilder,
    ) -> Result<Self, DecoratorPhasePayloadError> {
        if context.phase() != DecoratorPhase::Augment {
            return Err(DecoratorPhasePayloadError::WrongPhase {
                expected: DecoratorPhase::Augment,
                actual: context.phase(),
            });
        }
        if context.target().kind() != builder.target() {
            return Err(DecoratorPhasePayloadError::BuilderTargetMismatch {
                target: context.target().kind(),
                handle: builder.target(),
            });
        }
        Ok(Self { context, builder })
    }

    pub fn context(&self) -> &DecoratorContext {
        &self.context
    }

    pub fn builder(&self) -> &DecoratorBuilder {
        &self.builder
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoratorWrappingPayload {
    context: DecoratorContext,
    wrapper: DecoratorWrapper,
}

impl DecoratorWrappingPayload {
    pub fn new(
        context: DecoratorContext,
        wrapper: DecoratorWrapper,
    ) -> Result<Self, DecoratorPhasePayloadError> {
        if context.phase() != DecoratorPhase::Wrap {
            return Err(DecoratorPhasePayloadError::WrongPhase {
                expected: DecoratorPhase::Wrap,
                actual: context.phase(),
            });
        }
        if context.target().kind() != wrapper.target() {
            return Err(DecoratorPhasePayloadError::WrapperTargetMismatch {
                target: context.target().kind(),
                handle: wrapper.target(),
            });
        }
        Ok(Self { context, wrapper })
    }

    pub fn context(&self) -> &DecoratorContext {
        &self.context
    }

    pub fn wrapper(&self) -> &DecoratorWrapper {
        &self.wrapper
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoratorPhasePayloadError {
    WrongPhase {
        expected: DecoratorPhase,
        actual: DecoratorPhase,
    },
    BuilderTargetMismatch {
        target: DecoratorTargetKind,
        handle: DecoratorTargetKind,
    },
    WrapperTargetMismatch {
        target: DecoratorTargetKind,
        handle: DecoratorTargetKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoratorPhasePayload {
    Inspect(DecoratorInspectionPayload),
    Augment(DecoratorAugmentationPayload),
    Wrap(DecoratorWrappingPayload),
}

impl DecoratorPhasePayload {
    pub const fn phase(&self) -> DecoratorPhase {
        match self {
            Self::Inspect(_) => DecoratorPhase::Inspect,
            Self::Augment(_) => DecoratorPhase::Augment,
            Self::Wrap(_) => DecoratorPhase::Wrap,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(kind: DecoratorTargetKind) -> DecoratorTargetSnapshot {
        let metadata = match kind {
            DecoratorTargetKind::Class => DecoratorTargetMetadata::Class {
                is_abstract: false,
                type_parameters: Vec::new(),
                members: Vec::new(),
            },
            DecoratorTargetKind::Attribute => DecoratorTargetMetadata::Attribute {
                visibility: Visibility::Private,
                mutability: Mutability::Immutable,
            },
            DecoratorTargetKind::Function | DecoratorTargetKind::Method => {
                DecoratorTargetMetadata::Callable {
                    signature: DecoratorCallableSignature {
                        parameters: Vec::new(),
                        returns: Type::VOID,
                        throws: Vec::new(),
                        type_parameters: Vec::new(),
                        receiver_mutability: None,
                        has_body: true,
                    },
                    visibility: Visibility::Public,
                    is_static: false,
                    has_body: true,
                }
            }
            DecoratorTargetKind::Parameter => DecoratorTargetMetadata::Parameter {
                parameter: DecoratorParameterSnapshot {
                    name: "value".into(),
                    ty: Type::STRING,
                    optional: false,
                    variadic: false,
                    promoted: None,
                    span: Span::new(10, 15),
                },
                position: 0,
            },
        };
        DecoratorTargetSnapshot::new(kind, "sample", Type::STRING, Span::new(0, 20), metadata)
            .expect("target metadata shape matches target kind")
    }

    #[test]
    fn target_snapshot_rejects_metadata_for_a_different_target_kind() {
        let error = DecoratorTargetSnapshot::new(
            DecoratorTargetKind::Attribute,
            "value",
            Type::STRING,
            Span::new(0, 5),
            DecoratorTargetMetadata::Class {
                is_abstract: false,
                type_parameters: Vec::new(),
                members: Vec::new(),
            },
        )
        .expect_err("attribute metadata cannot be supplied as class metadata");
        assert_eq!(error.kind, DecoratorTargetKind::Attribute);
    }

    #[test]
    fn application_records_keep_typed_arguments_and_source_order() {
        let first = DecoratorApplicationRecord::new(
            "Trace",
            vec![DecoratorArgument {
                name: Some("label".into()),
                value: CanonicalConst {
                    type_identity: "String".into(),
                    value: crate::ConstValue::String("first".into()),
                },
                span: Span::new(3, 16),
            }],
            Span::new(0, 17),
            Span::new(20, 30),
        );
        let second = DecoratorApplicationRecord::new(
            "Cache",
            Vec::new(),
            Span::new(18, 24),
            Span::new(20, 30),
        );
        let context = DecoratorContext::new(
            target(DecoratorTargetKind::Function),
            DecoratorPhase::Inspect,
            vec![first.clone(), second.clone()],
        );
        assert_eq!(context.applications(), [first, second]);
        assert_eq!(context.target().name(), "sample");
        assert_eq!(context.phase(), DecoratorPhase::Inspect);
    }

    #[test]
    fn phase_payloads_only_expose_the_handle_for_the_selected_phase() {
        let context = DecoratorContext::new(
            target(DecoratorTargetKind::Function),
            DecoratorPhase::Augment,
            Vec::new(),
        );
        let payload = DecoratorPhasePayload::Augment(
            DecoratorAugmentationPayload::new(
                context,
                DecoratorBuilder::new(
                    DecoratorTargetKind::Function,
                    vec![DecoratorBuildOperation::AddMember],
                ),
            )
            .expect("matching phase and target should construct the payload"),
        );
        assert_eq!(payload.phase(), DecoratorPhase::Augment);
        let DecoratorPhasePayload::Augment(augmentation) = payload else {
            panic!("augmentation payload must carry its typed builder");
        };
        assert_eq!(
            augmentation.builder().allowed_operations(),
            &[DecoratorBuildOperation::AddMember]
        );
        assert!(
            augmentation
                .builder()
                .permits(DecoratorBuildOperation::AddMember)
        );
        assert!(
            !augmentation
                .builder()
                .permits(DecoratorBuildOperation::AddDescriptor)
        );
    }
}

/// Whether a parameter takes the name of a class, or a list of them.
pub fn takes_classes(ty: &zirk_ast::TypeRef) -> bool {
    match (ty.name.as_str(), ty.arguments.as_slice()) {
        ("Class", [_]) => true,
        ("List" | "Array", [element]) => takes_classes(element),
        _ => false,
    }
}
