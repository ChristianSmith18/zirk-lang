//! Fixed execution stages and safe declared error mapping for framework routes.

pub const MAX_PUBLIC_ERROR_MESSAGE_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteExecutionStage {
    RouteMatch,
    RequestScopeOpen,
    ResolveDependencies,
    Guards,
    BindParameters,
    ValidateParameters,
    BeforeInterceptors,
    Handler,
    AfterInterceptors,
    MapDeclaredError,
    SerializeResponse,
    RequestScopeClose,
}

/// Normative route order. Framework adapters may not reorder these stages;
/// interceptors enter in declaration order and unwind in reverse order.
pub const ROUTE_EXECUTION_ORDER: &[RouteExecutionStage] = &[
    RouteExecutionStage::RouteMatch,
    RouteExecutionStage::RequestScopeOpen,
    RouteExecutionStage::ResolveDependencies,
    RouteExecutionStage::Guards,
    RouteExecutionStage::BindParameters,
    RouteExecutionStage::ValidateParameters,
    RouteExecutionStage::BeforeInterceptors,
    RouteExecutionStage::Handler,
    RouteExecutionStage::AfterInterceptors,
    RouteExecutionStage::MapDeclaredError,
    RouteExecutionStage::SerializeResponse,
    RouteExecutionStage::RequestScopeClose,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredErrorMapping {
    /// Compiler-assigned type identity; runtime mapping does not compare names.
    pub error_type_id: u64,
    pub status: u16,
    pub public_message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorMappingError {
    DuplicateType,
    InvalidStatus,
    InvalidMessage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicHttpError {
    pub status: u16,
    pub message: String,
    pub declared: bool,
}

impl DeclaredErrorMapping {
    pub fn validate_all(mappings: &[Self]) -> Result<(), ErrorMappingError> {
        let mut identities = std::collections::BTreeSet::new();
        for mapping in mappings {
            if !(400..=599).contains(&mapping.status) {
                return Err(ErrorMappingError::InvalidStatus);
            }
            if mapping.public_message.is_empty()
                || mapping.public_message.len() > MAX_PUBLIC_ERROR_MESSAGE_BYTES
                || mapping.public_message.chars().any(char::is_control)
            {
                return Err(ErrorMappingError::InvalidMessage);
            }
            if !identities.insert(mapping.error_type_id) {
                return Err(ErrorMappingError::DuplicateType);
            }
        }
        Ok(())
    }
}

/// Maps only an explicitly declared error identity. The internal message is
/// intentionally not an input, so it cannot leak into the public response.
pub fn map_error(error_type_id: u64, mappings: &[DeclaredErrorMapping]) -> PublicHttpError {
    if let Some(mapping) = mappings
        .iter()
        .find(|mapping| mapping.error_type_id == error_type_id)
    {
        return PublicHttpError {
            status: mapping.status,
            message: mapping.public_message.clone(),
            declared: true,
        };
    }
    PublicHttpError {
        status: 500,
        message: "Internal Server Error".to_owned(),
        declared: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_execution_order_is_fixed_and_places_guards_before_binding() {
        assert_eq!(
            ROUTE_EXECUTION_ORDER,
            &[
                RouteExecutionStage::RouteMatch,
                RouteExecutionStage::RequestScopeOpen,
                RouteExecutionStage::ResolveDependencies,
                RouteExecutionStage::Guards,
                RouteExecutionStage::BindParameters,
                RouteExecutionStage::ValidateParameters,
                RouteExecutionStage::BeforeInterceptors,
                RouteExecutionStage::Handler,
                RouteExecutionStage::AfterInterceptors,
                RouteExecutionStage::MapDeclaredError,
                RouteExecutionStage::SerializeResponse,
                RouteExecutionStage::RequestScopeClose,
            ]
        );
    }

    #[test]
    fn only_declared_error_identity_gets_public_mapping_and_internal_details_stay_hidden() {
        let mappings = vec![DeclaredErrorMapping {
            error_type_id: 42,
            status: 404,
            public_message: "User not found".into(),
        }];
        DeclaredErrorMapping::validate_all(&mappings).unwrap();
        assert_eq!(
            map_error(42, &mappings),
            PublicHttpError {
                status: 404,
                message: "User not found".into(),
                declared: true,
            }
        );
        assert_eq!(
            map_error(99, &mappings),
            PublicHttpError {
                status: 500,
                message: "Internal Server Error".into(),
                declared: false,
            }
        );
    }

    #[test]
    fn declared_error_mappings_reject_collisions_invalid_status_and_unbounded_messages() {
        let mapping = |error_type_id, status, public_message: &str| DeclaredErrorMapping {
            error_type_id,
            status,
            public_message: public_message.into(),
        };
        assert_eq!(
            DeclaredErrorMapping::validate_all(&[
                mapping(1, 404, "missing"),
                mapping(1, 409, "conflict")
            ]),
            Err(ErrorMappingError::DuplicateType)
        );
        assert_eq!(
            DeclaredErrorMapping::validate_all(&[mapping(1, 200, "not an error")]),
            Err(ErrorMappingError::InvalidStatus)
        );
        assert_eq!(
            DeclaredErrorMapping::validate_all(&[mapping(
                1,
                500,
                &"x".repeat(MAX_PUBLIC_ERROR_MESSAGE_BYTES + 1)
            )]),
            Err(ErrorMappingError::InvalidMessage)
        );
    }
}
