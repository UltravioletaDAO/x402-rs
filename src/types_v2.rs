//! Type definitions for x402 protocol version 2.
//!
//! This module provides v2 types that use CAIP-2 network identifiers and
//! support the new protocol structure with ResourceInfo separated from
//! PaymentRequirements.
//!
//! Key changes from v1:
//! - Network identifiers use CAIP-2 format (e.g., "eip155:8453" instead of "base")
//! - ResourceInfo is now a separate top-level field
//! - PaymentRequirements renamed fields (maxAmountRequired -> amount)
//! - Support for protocol extensions
//!
//! # Migration
//!
//! During the transition period, both v1 and v2 payloads are supported through
//! envelope types that auto-detect the version and route appropriately.

use alloy::hex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use url::Url;

use crate::caip2::{Caip2NetworkId, Namespace};
use crate::discovery_price::CatalogPaymentOption;
use crate::network::Network;
use crate::timestamp::UnixTimestamp;
use crate::types::{
    EvmAddress, EvmSignature, ExactEvmPayload, ExactEvmPayloadAuthorization, ExactPaymentPayload,
    FacilitatorErrorReason, HexEncodedNonce, MixedAddress, PaymentPayload, PaymentRequirements,
    Scheme, SupportedPaymentKindExtra, SupportedPaymentKindsResponse, TokenAmount, VerifyRequest,
    X402Version,
};

// ============================================================================
// ResourceInfo - New in v2
// ============================================================================

/// Information about the resource requiring payment.
///
/// Introduced in x402 v2 to separate resource metadata from payment requirements.
/// Previously these fields were embedded in PaymentRequirements.
///
/// # References
/// - x402 v2 spec: https://github.com/coinbase/x402/blob/main/specs/x402-specification-v2.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceInfo {
    /// The URL of the protected resource
    pub url: Url,

    /// Human-readable description of the resource
    pub description: String,

    /// MIME type of the resource (e.g., "application/json", "text/html")
    pub mime_type: String,
}

impl ResourceInfo {
    /// Create a new ResourceInfo
    pub fn new(url: Url, description: String, mime_type: String) -> Self {
        Self {
            url,
            description,
            mime_type,
        }
    }
}

// ============================================================================
// PaymentRequirementsV2 - Simplified from v1
// ============================================================================

/// Payment requirements for x402 v2.
///
/// Simplified from v1 - resource metadata moved to ResourceInfo at top level.
///
/// # Breaking Changes from v1
/// - `resource`, `description`, `mime_type`, `output_schema` removed (moved to ResourceInfo)
/// - `max_amount_required` renamed to `amount`
/// - `network` now uses CAIP-2 format
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRequirementsV2 {
    /// Payment scheme (currently only "exact")
    pub scheme: Scheme,

    /// Network in CAIP-2 format (e.g., "eip155:8453", "solana:5eykt...")
    pub network: Caip2NetworkId,

    /// Token contract address or account
    pub asset: MixedAddress,

    /// Exact amount required (renamed from maxAmountRequired)
    pub amount: TokenAmount,

    /// Recipient address for payment
    pub pay_to: MixedAddress,

    /// Maximum seconds before payment expires
    pub max_timeout_seconds: u64,

    /// Optional chain-specific or application-specific data
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::json_depth::deserialize_bounded_extra"
    )]
    pub extra: Option<serde_json::Value>,
}

impl PaymentRequirementsV2 {
    /// Convert to v1 PaymentRequirements for backward compatibility
    pub fn to_v1(
        &self,
        resource_info: &ResourceInfo,
    ) -> Result<PaymentRequirements, NetworkParseError> {
        let network = Network::from_caip2(&self.network.to_string())
            .ok_or_else(|| NetworkParseError::InvalidCaip2(self.network.to_string()))?;

        Ok(PaymentRequirements {
            scheme: self.scheme,
            network,
            max_amount_required: self.amount,
            resource: resource_info.url.clone(),
            description: resource_info.description.clone(),
            mime_type: resource_info.mime_type.clone(),
            output_schema: None, // v2 doesn't have this
            pay_to: self.pay_to.clone(),
            max_timeout_seconds: self.max_timeout_seconds,
            asset: self.asset.clone(),
            extra: self.extra.clone(),
        })
    }

    /// The first of the terms that decide what is paid on which `accepted`
    /// names something other than `self`, or `None` when they agree.
    ///
    /// The terms are `scheme`, `network`, `asset`, `amount` and `payTo`, and
    /// they are compared by what they mean, not by how they are spelled: the
    /// addresses as parsed (an EVM address in any letter case is the same 20
    /// bytes), the amount as a number, the network as the chain it names.
    /// `maxTimeoutSeconds` and `extra` are not terms of the payment and are not
    /// compared, so a copy that leaves them out or carries keys of its own still
    /// agrees.
    pub fn first_differing_term(&self, accepted: &PaymentRequirementsV2) -> Option<PaymentTerm> {
        let same_network = match (
            Network::from_caip2(&self.network.to_string()),
            Network::from_caip2(&accepted.network.to_string()),
        ) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => self.network == accepted.network,
        };
        if self.scheme != accepted.scheme {
            Some(PaymentTerm::Scheme)
        } else if !same_network {
            Some(PaymentTerm::Network)
        } else if self.asset != accepted.asset {
            Some(PaymentTerm::Asset)
        } else if self.amount != accepted.amount {
            Some(PaymentTerm::Amount)
        } else if self.pay_to != accepted.pay_to {
            Some(PaymentTerm::PayTo)
        } else {
            None
        }
    }
}

/// One of the terms that decide what a payment pays: see
/// [`PaymentRequirementsV2::first_differing_term`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentTerm {
    Scheme,
    Network,
    Asset,
    Amount,
    PayTo,
}

impl PaymentTerm {
    /// The field's name on the wire, the same in both copies of the terms.
    pub fn wire_name(self) -> &'static str {
        match self {
            PaymentTerm::Scheme => "scheme",
            PaymentTerm::Network => "network",
            PaymentTerm::Asset => "asset",
            PaymentTerm::Amount => "amount",
            PaymentTerm::PayTo => "payTo",
        }
    }
}

/// The error code of a body whose `paymentPayload.accepted` names other terms
/// than its `paymentRequirements`. The same token the native Hedera envelope
/// refuses that body with.
pub const ACCEPTED_REQUIREMENTS_MISMATCH: &str = "accepted_payment_requirements_mismatch";

/// The code of the `400` for a Permit2 `exact` payload in an x402 v1 body:
/// the spec defines `assetTransferMethod: "permit2"` for v2 only.
pub const PERMIT2_REQUIRES_V2: &str = "permit2_requires_x402_v2";

// ============================================================================
// PaymentRequirements v1 -> v2 conversion
// ============================================================================

/// Extension trait for converting v1 PaymentRequirements to v2 format
pub trait PaymentRequirementsV1ToV2 {
    /// Convert v1 PaymentRequirements to v2 format
    fn to_v2(&self) -> (ResourceInfo, PaymentRequirementsV2);
}

impl PaymentRequirementsV1ToV2 for PaymentRequirements {
    fn to_v2(&self) -> (ResourceInfo, PaymentRequirementsV2) {
        let resource_info = ResourceInfo {
            url: self.resource.clone(),
            description: self.description.clone(),
            mime_type: self.mime_type.clone(),
        };

        // Parse the CAIP-2 string from to_caip2() into a Caip2NetworkId
        let caip2_str = self.network.to_caip2();
        let network = Caip2NetworkId::parse(&caip2_str)
            .expect("Network::to_caip2() should always produce valid CAIP-2");

        let requirements_v2 = PaymentRequirementsV2 {
            scheme: self.scheme,
            network,
            asset: self.asset.clone(),
            amount: self.max_amount_required,
            pay_to: self.pay_to.clone(),
            max_timeout_seconds: self.max_timeout_seconds,
            extra: self.extra.clone(),
        };

        (resource_info, requirements_v2)
    }
}

// ============================================================================
// PaymentPayloadV2
// ============================================================================

/// x402 v2 payment payload structure.
///
/// # Major Changes from v1
/// - New `resource` field (ResourceInfo) at top level
/// - `accepted` field containing payment requirements
/// - New `extensions` field for protocol extensions
/// - `x402_version` is now a plain u8 (value: 2)
///
/// # References
/// - x402 v2 spec: https://github.com/coinbase/x402/blob/main/specs/x402-specification-v2.md
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentPayloadV2 {
    /// Protocol version (always 2 for v2)
    pub x402_version: u8,

    /// Information about the protected resource
    pub resource: ResourceInfo,

    /// Accepted payment requirements
    pub accepted: PaymentRequirementsV2,

    /// Chain-specific payment authorization data
    pub payload: ExactPaymentPayload,

    /// Optional protocol extensions (e.g., "bazaar", "sign_in_with_x")
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extensions: HashMap<String, serde_json::Value>,
}

impl PaymentPayloadV2 {
    /// Create a new v2 payment payload
    pub fn new(
        resource: ResourceInfo,
        accepted: PaymentRequirementsV2,
        payload: ExactPaymentPayload,
    ) -> Self {
        Self {
            x402_version: 2,
            resource,
            accepted,
            payload,
            extensions: HashMap::new(),
        }
    }

    /// Add an extension to the payload
    pub fn with_extension(mut self, name: String, value: serde_json::Value) -> Self {
        self.extensions.insert(name, value);
        self
    }

    /// Convert to v1 PaymentPayload for backward compatibility
    pub fn to_v1(&self) -> Result<PaymentPayload, NetworkParseError> {
        let network = Network::from_caip2(&self.accepted.network.to_string())
            .ok_or_else(|| NetworkParseError::InvalidCaip2(self.accepted.network.to_string()))?;

        Ok(PaymentPayload {
            x402_version: X402Version::V1,
            scheme: self.accepted.scheme,
            network,
            payload: self.payload.clone(),
        })
    }
}

/// Extension trait for converting v1 PaymentPayload to v2 format
pub trait PaymentPayloadV1ToV2 {
    /// Convert v1 PaymentPayload to v2 format
    ///
    /// # Arguments
    /// - `resource_info`: Metadata about the protected resource (not present in v1)
    /// - `amount`: Payment amount
    /// - `asset`: Token address
    /// - `pay_to`: Recipient address
    fn to_v2(
        &self,
        resource_info: ResourceInfo,
        amount: TokenAmount,
        asset: MixedAddress,
        pay_to: MixedAddress,
    ) -> PaymentPayloadV2;
}

impl PaymentPayloadV1ToV2 for PaymentPayload {
    fn to_v2(
        &self,
        resource_info: ResourceInfo,
        amount: TokenAmount,
        asset: MixedAddress,
        pay_to: MixedAddress,
    ) -> PaymentPayloadV2 {
        // Parse the CAIP-2 string from to_caip2() into a Caip2NetworkId
        let caip2_str = self.network.to_caip2();
        let network = Caip2NetworkId::parse(&caip2_str)
            .expect("Network::to_caip2() should always produce valid CAIP-2");

        let accepted = PaymentRequirementsV2 {
            scheme: self.scheme,
            network,
            asset,
            amount,
            pay_to,
            max_timeout_seconds: 300, // Default 5 minutes
            extra: None,
        };

        PaymentPayloadV2 {
            x402_version: 2,
            resource: resource_info,
            accepted,
            payload: self.payload.clone(),
            extensions: HashMap::new(),
        }
    }
}

// ============================================================================
// Envelope Types for Dual v1/v2 Support
// ============================================================================

/// Envelope type for handling both v1 and v2 payment payloads.
///
/// This type enables the facilitator to accept and route both protocol versions
/// during the migration period. Deserialization automatically detects the version
/// from the `x402_version` field.
///
/// # Lifecycle
/// - **Phase 1** (0-6 months): Dual support for v1 and v2
/// - **Phase 2** (6-12 months): v2 preferred, v1 deprecated warnings
/// - **Phase 3** (12+ months): v1 removed, v2 only
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PaymentPayloadEnvelope {
    V2(PaymentPayloadV2),
    V1(PaymentPayload),
}

impl PaymentPayloadEnvelope {
    /// Extract the protocol version
    pub fn version(&self) -> X402Version {
        match self {
            PaymentPayloadEnvelope::V1(_) => X402Version::V1,
            PaymentPayloadEnvelope::V2(_) => X402Version::V2,
        }
    }

    /// Extract the network (v1 enum or v2 CAIP-2)
    pub fn network_v1(&self) -> Result<Network, NetworkParseError> {
        match self {
            PaymentPayloadEnvelope::V1(payload) => Ok(payload.network),
            PaymentPayloadEnvelope::V2(payload) => {
                Network::from_caip2(&payload.accepted.network.to_string()).ok_or_else(|| {
                    NetworkParseError::InvalidCaip2(payload.accepted.network.to_string())
                })
            }
        }
    }

    /// Extract the network as CAIP-2 (for v2 compatibility)
    pub fn network_v2(&self) -> Caip2NetworkId {
        match self {
            PaymentPayloadEnvelope::V1(payload) => {
                let caip2_str = payload.network.to_caip2();
                Caip2NetworkId::parse(&caip2_str)
                    .expect("Network::to_caip2() should always produce valid CAIP-2")
            }
            PaymentPayloadEnvelope::V2(payload) => payload.accepted.network.clone(),
        }
    }

    /// Extract the payment payload (chain-specific authorization)
    pub fn payload(&self) -> &ExactPaymentPayload {
        match self {
            PaymentPayloadEnvelope::V1(p) => &p.payload,
            PaymentPayloadEnvelope::V2(p) => &p.payload,
        }
    }
}

// ============================================================================
// Request/Response Versioning
// ============================================================================

/// x402 v2 verify request (standard format)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequestV2 {
    pub x402_version: u8, // Always 2
    pub payment_payload: PaymentPayloadV2,
    pub resource: ResourceInfo,
    pub accepted: PaymentRequirementsV2,
}

/// The v2 payment payload with the copy of `resource`/`accepted` left out.
///
/// See [`VerifyRequestV2Lean`] for why this shape exists.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentPayloadV2Lean {
    /// Protocol version (always 2 for v2)
    pub x402_version: u8,

    /// Chain-specific payment authorization data
    pub payload: ExactPaymentPayload,

    /// Optional protocol extensions (e.g. "bazaar", "sign_in_with_x")
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extensions: HashMap<String, serde_json::Value>,
}

/// An x402 v2 verify request that carries `resource` and `accepted` ONCE.
///
/// # The shape this exists for
///
/// [`VerifyRequestV2`] wants `resource` and `accepted` twice: at the top level,
/// and again inside `paymentPayload`. Both copies were load-bearing -- the
/// outer pair becomes the v1 `PaymentRequirements`, the inner pair supplies the
/// `scheme` and `network` a v1 `PaymentPayload` carries at its root -- so a body
/// that named each of them once was refused with `400 data did not match any
/// variant of untagged enum VerifyRequestEnvelope`.
///
/// Nobody writes the duplicated shape by accident. Measured against production
/// 2.10.0 on 2026-09-04, walking the ChatGPT -> Paybox -> MeshRelay flow by
/// hand: the envelope with one copy of each was rejected on shape, and the
/// identical body with the inner pair repeated reached the chain and answered
/// `contract_call_failed`. The only thing separating a parse error from a real
/// verdict was a duplicate of data already in the request.
///
/// # Why a variant and not an `Option`
///
/// Making [`PaymentPayloadV2`]'s two fields optional would have reached
/// `escrow.rs`, which reads `payment_payload.accepted.pay_to` and `.network`
/// off a `PaymentPayloadV2` with no outer envelope in hand. This variant is
/// tried LAST in [`VerifyRequestEnvelope`], after every variant that parses
/// today, so no body already accepted changes the way it is read. It only
/// answers bodies that used to get a 400.
///
/// [`Self::to_full`] fills the inner pair from the outer one, so the lean shape
/// is *defined* as the duplicated shape rather than reimplementing it. There is
/// no second conversion path to drift.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequestV2Lean {
    pub x402_version: u8, // Always 2
    pub payment_payload: PaymentPayloadV2Lean,
    pub resource: ResourceInfo,
    pub accepted: PaymentRequirementsV2,
}

impl VerifyRequestV2Lean {
    pub fn network(&self) -> &Caip2NetworkId {
        &self.accepted.network
    }

    /// Fill the inner `resource`/`accepted` from the outer pair.
    ///
    /// The duplicated envelope is the canonical one; this is the only place the
    /// lean shape is given a meaning, and it gives it the same one.
    pub fn to_full(&self) -> VerifyRequestV2 {
        VerifyRequestV2 {
            x402_version: self.x402_version,
            payment_payload: PaymentPayloadV2 {
                x402_version: self.payment_payload.x402_version,
                resource: self.resource.clone(),
                accepted: self.accepted.clone(),
                payload: self.payment_payload.payload.clone(),
                extensions: self.payment_payload.extensions.clone(),
            },
            resource: self.resource.clone(),
            accepted: self.accepted.clone(),
        }
    }

    /// Convert to v1 for processing, by way of the duplicated envelope.
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        self.to_full().to_v1()
    }
}

// ============================================================================
// x402r Format Support (from x402r SDK)
// ============================================================================

/// x402r authorization structure (inner payload)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct X402rAuthorization {
    pub from: String,
    pub to: String,
    pub value: String,
    pub valid_after: String,
    pub valid_before: String,
    pub nonce: String,
}

/// x402r payload structure (authorization + signature)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct X402rPayload {
    pub authorization: X402rAuthorization,
    pub signature: String,
}

/// x402r verify request format (from x402r SDK) - top-level payload variant
///
/// This is an alternative format used by the x402r SDK for refundable payments.
/// Key differences from standard v2:
/// - Uses `payload` instead of `paymentPayload`
/// - `payload` contains `authorization` + `signature` directly
/// - No nested duplication of `resource`/`accepted` inside payload
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequestX402r {
    pub x402_version: u8, // Always 2
    pub payload: X402rPayload,
    pub resource: ResourceInfo,
    pub accepted: PaymentRequirementsV2,
}

// ============================================================================
// x402r Nested Format (Ali's SDK format)
// ============================================================================

/// Inner payment payload for x402r nested format
///
/// Ali's SDK sends: paymentPayload.payload.authorization
/// This struct represents the inner paymentPayload object.
/// Note: resource may be missing in some SDK versions, so it's optional.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct X402rPaymentPayloadNested {
    pub x402_version: u8,
    pub payload: X402rPayload,
    #[serde(default)]
    pub extensions: HashMap<String, serde_json::Value>,
    /// Resource info - optional since some SDK versions don't include it
    #[serde(default)]
    pub resource: Option<ResourceInfo>,
    pub accepted: PaymentRequirementsV2,
}

/// x402r verify request format with nested paymentPayload (Ali's SDK actual format)
///
/// Ali's SDK sends this structure:
/// ```json
/// {
///   "x402Version": 2,
///   "paymentPayload": {
///     "x402Version": 2,
///     "payload": { "authorization": {...}, "signature": "..." },
///     "extensions": { "refund": {...} },
///     "accepted": {...}
///   },
///   "resource": {...},  // May be at top level or inside paymentPayload
///   "paymentRequirements": {...}
/// }
/// ```
///
/// It is also the x402 v2 body every upstream SDK sends: `paymentRequirements`
/// is what the seller asks for, and `paymentPayload.accepted` is the buyer's
/// copy of it, forwarded by the seller. The payment is checked against the
/// seller's copy. The buyer's copy is held to it on every term that decides
/// what is paid ([`PaymentRequirementsV2::first_differing_term`]): when they
/// disagree the body is refused, never read the buyer's way.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequestX402rNested {
    pub x402_version: u8,
    pub payment_payload: X402rPaymentPayloadNested,
    pub payment_requirements: PaymentRequirementsV2,
    /// Resource info - may be at top level (checked first) or inside paymentPayload
    #[serde(default)]
    pub resource: Option<ResourceInfo>,
}

impl VerifyRequestX402rNested {
    pub fn network(&self) -> &Caip2NetworkId {
        &self.payment_payload.accepted.network
    }

    /// Convert nested x402r format to v1 VerifyRequest for processing
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        use alloy::primitives::{Address, U256};
        use std::str::FromStr;

        let inner = &self.payment_payload;

        // What is owed is the seller's to say. A buyer's copy that names other
        // terms is refused before anything else is read.
        if let Some(term) = self
            .payment_requirements
            .first_differing_term(&inner.accepted)
        {
            return Err(NetworkParseError::RequirementsMismatch(term));
        }

        // Parse the authorization values
        let from = Address::from_str(&inner.payload.authorization.from).map_err(|_| {
            NetworkParseError::InvalidCaip2(inner.payload.authorization.from.clone())
        })?;
        let to = Address::from_str(&inner.payload.authorization.to)
            .map_err(|_| NetworkParseError::InvalidCaip2(inner.payload.authorization.to.clone()))?;
        let value = U256::from_str(&inner.payload.authorization.value).map_err(|_| {
            NetworkParseError::InvalidCaip2(inner.payload.authorization.value.clone())
        })?;
        let valid_after =
            U256::from_str(&inner.payload.authorization.valid_after).map_err(|_| {
                NetworkParseError::InvalidCaip2(inner.payload.authorization.valid_after.clone())
            })?;
        let valid_before =
            U256::from_str(&inner.payload.authorization.valid_before).map_err(|_| {
                NetworkParseError::InvalidCaip2(inner.payload.authorization.valid_before.clone())
            })?;

        // Parse nonce (32 bytes hex)
        let nonce_str = inner.payload.authorization.nonce.trim_start_matches("0x");
        let nonce_bytes = hex::decode(nonce_str).map_err(|_| {
            NetworkParseError::InvalidCaip2(inner.payload.authorization.nonce.clone())
        })?;

        // Parse signature
        let sig_str = inner.payload.signature.trim_start_matches("0x");
        let sig_bytes = hex::decode(sig_str)
            .map_err(|_| NetworkParseError::InvalidCaip2(inner.payload.signature.clone()))?;

        // Get network from accepted (inside paymentPayload)
        let network = Network::from_caip2(&inner.accepted.network.to_string())
            .ok_or_else(|| NetworkParseError::InvalidCaip2(inner.accepted.network.to_string()))?;

        // Convert U256 timestamps to u64 for UnixTimestamp
        let valid_after_u64: u64 = valid_after
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("valid_after too large".to_string()))?;
        let valid_before_u64: u64 = valid_before
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("valid_before too large".to_string()))?;

        // Convert nonce bytes to [u8; 32]
        let nonce_array: [u8; 32] = nonce_bytes
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("nonce must be 32 bytes".to_string()))?;

        let evm_authorization = ExactEvmPayloadAuthorization {
            from: EvmAddress(from),
            to: EvmAddress(to),
            value: TokenAmount(value),
            valid_after: UnixTimestamp(valid_after_u64),
            valid_before: UnixTimestamp(valid_before_u64),
            nonce: HexEncodedNonce(nonce_array),
        };

        let evm_payload = ExactEvmPayload {
            authorization: evm_authorization,
            signature: EvmSignature(sig_bytes),
        };

        let payment_payload = PaymentPayload {
            x402_version: X402Version::V2,
            network,
            scheme: inner.accepted.scheme,
            payload: ExactPaymentPayload::Evm(evm_payload),
        };

        // Get resource from: top-level, inner paymentPayload, or create default
        let resource = self
            .resource
            .clone()
            .or_else(|| inner.resource.clone())
            .unwrap_or_else(|| {
                // Create a minimal ResourceInfo if none provided
                ResourceInfo {
                    url: Url::parse("https://x402r.escrow/resource").unwrap(),
                    description: "x402r escrow payment".to_string(),
                    mime_type: "application/json".to_string(),
                }
            });

        // The seller's requirements, which `accepted` was just held to.
        let payment_requirements = self.payment_requirements.to_v1(&resource)?;

        Ok(VerifyRequest {
            x402_version: X402Version::V1,
            payment_payload,
            payment_requirements,
        })
    }
}

impl VerifyRequestX402r {
    pub fn network(&self) -> &Caip2NetworkId {
        &self.accepted.network
    }

    /// Convert x402r format to v1 VerifyRequest for processing
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        use alloy::primitives::{Address, U256};
        use std::str::FromStr;

        // Parse the authorization values
        let from = Address::from_str(&self.payload.authorization.from).map_err(|_| {
            NetworkParseError::InvalidCaip2(self.payload.authorization.from.clone())
        })?;
        let to = Address::from_str(&self.payload.authorization.to)
            .map_err(|_| NetworkParseError::InvalidCaip2(self.payload.authorization.to.clone()))?;
        let value = U256::from_str(&self.payload.authorization.value).map_err(|_| {
            NetworkParseError::InvalidCaip2(self.payload.authorization.value.clone())
        })?;
        let valid_after =
            U256::from_str(&self.payload.authorization.valid_after).map_err(|_| {
                NetworkParseError::InvalidCaip2(self.payload.authorization.valid_after.clone())
            })?;
        let valid_before =
            U256::from_str(&self.payload.authorization.valid_before).map_err(|_| {
                NetworkParseError::InvalidCaip2(self.payload.authorization.valid_before.clone())
            })?;

        // Parse nonce (32 bytes hex)
        let nonce_str = self.payload.authorization.nonce.trim_start_matches("0x");
        let nonce_bytes = hex::decode(nonce_str).map_err(|_| {
            NetworkParseError::InvalidCaip2(self.payload.authorization.nonce.clone())
        })?;

        // Parse signature
        let sig_str = self.payload.signature.trim_start_matches("0x");
        let sig_bytes = hex::decode(sig_str)
            .map_err(|_| NetworkParseError::InvalidCaip2(self.payload.signature.clone()))?;

        // Get network
        let network = Network::from_caip2(&self.accepted.network.to_string())
            .ok_or_else(|| NetworkParseError::InvalidCaip2(self.accepted.network.to_string()))?;

        // Build v1 PaymentPayload
        // Convert U256 timestamps to u64 for UnixTimestamp
        let valid_after_u64: u64 = valid_after
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("valid_after too large".to_string()))?;
        let valid_before_u64: u64 = valid_before
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("valid_before too large".to_string()))?;

        // Convert nonce bytes to [u8; 32]
        let nonce_array: [u8; 32] = nonce_bytes
            .try_into()
            .map_err(|_| NetworkParseError::InvalidCaip2("nonce must be 32 bytes".to_string()))?;

        let evm_authorization = ExactEvmPayloadAuthorization {
            from: EvmAddress(from),
            to: EvmAddress(to),
            value: TokenAmount(value),
            valid_after: UnixTimestamp(valid_after_u64),
            valid_before: UnixTimestamp(valid_before_u64),
            nonce: HexEncodedNonce(nonce_array),
        };

        let evm_payload = ExactEvmPayload {
            authorization: evm_authorization,
            signature: EvmSignature(sig_bytes),
        };

        let payment_payload = PaymentPayload {
            x402_version: X402Version::V2,
            network,
            scheme: self.accepted.scheme,
            payload: ExactPaymentPayload::Evm(evm_payload),
        };

        // Build v1 PaymentRequirements
        let payment_requirements = self.accepted.to_v1(&self.resource)?;

        Ok(VerifyRequest {
            x402_version: X402Version::V1,
            payment_payload,
            payment_requirements,
        })
    }
}

impl VerifyRequestV2 {
    pub fn network(&self) -> &Caip2NetworkId {
        &self.accepted.network
    }

    /// Convert to v1 VerifyRequest for backward compatibility
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        let payment_payload = self.payment_payload.to_v1()?;
        let payment_requirements = self.accepted.to_v1(&self.resource)?;

        Ok(VerifyRequest {
            x402_version: X402Version::V1,
            payment_payload,
            payment_requirements,
        })
    }
}

// ============================================================================
// x402 Foundation `exact` request on Stellar, Sui and EVM Permit2
// ============================================================================

/// A v2 verify or settle body carrying the `payload` the x402 Foundation
/// specifies for Stellar (`specs/schemes/exact/scheme_exact_stellar.md`), Sui
/// (`specs/schemes/exact/scheme_exact_sui.md`) or an EVM asset moved through
/// Permit2 (`specs/schemes/exact/scheme_exact_evm.md`).
///
/// The untagged [`ExactPaymentPayload`] cannot tell the first two apart by
/// their shape: Stellar's `{"transaction"}` and Sui's
/// `{"signature","transaction"}` both read as the Solana payload. So the
/// network decides, as it does for the native Hedera envelope: this variant
/// claims a body only when `paymentPayload.accepted.network` is a Stellar,
/// Sui or EVM CAIP-2 id AND its `payload` carries exactly the spec's keys
/// (`{"permit2Authorization","signature"}` on EVM). Any other body, every
/// Stellar, Sui and EIP-3009 body in the shapes read before included, fails
/// here and is read by the variants after it, unchanged.
///
/// The seller's terms come from `paymentRequirements` (the spec's request) or
/// from a top-level `accepted` (this facilitator's v2 request); `resource`
/// from the payload or the top level, and may be absent.
#[derive(Debug, Clone)]
pub struct SpecV2Request {
    /// `paymentPayload.accepted`: the buyer's copy of the terms.
    accepted: PaymentRequirementsV2,
    /// `paymentRequirements`, or the top-level `accepted`.
    requirements: PaymentRequirementsV2,
    /// The top-level `accepted` when the body also carries
    /// `paymentRequirements`: a third copy, held to the same terms.
    outer_accepted: Option<PaymentRequirementsV2>,
    resource: Option<ResourceInfo>,
    network: Network,
    payload: ExactPaymentPayload,
    raw: serde_json::Value,
}

/// The exact set of keys `object` carries, each a string, or `None`.
fn string_fields<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<Vec<&'a str>> {
    if object.len() != keys.len() {
        return None;
    }
    keys.iter()
        .map(|key| object.get(*key).and_then(serde_json::Value::as_str))
        .collect()
}

impl SpecV2Request {
    fn parse(raw: serde_json::Value) -> Result<Self, String> {
        let payment_payload = raw
            .get("paymentPayload")
            .and_then(serde_json::Value::as_object)
            .ok_or("missing paymentPayload")?;
        if payment_payload
            .get("x402Version")
            .and_then(serde_json::Value::as_u64)
            != Some(2)
            || raw
                .get("x402Version")
                .is_some_and(|v| v.as_u64() != Some(2))
        {
            return Err("the x402 Foundation Stellar, Sui and Permit2 payloads are x402 v2".into());
        }
        let accepted: PaymentRequirementsV2 = serde_json::from_value(
            payment_payload
                .get("accepted")
                .ok_or("missing paymentPayload.accepted")?
                .clone(),
        )
        .map_err(|e| e.to_string())?;
        let network = Network::from_caip2(&accepted.network.to_string())
            .ok_or("unknown paymentPayload.accepted.network")?;
        let payload = payment_payload
            .get("payload")
            .and_then(serde_json::Value::as_object)
            .ok_or("missing paymentPayload.payload")?;
        let payload = match network {
            Network::Stellar | Network::StellarTestnet => {
                // One value per key, in the order asked.
                let fields = string_fields(payload, &["transaction"])
                    .ok_or("not the spec's Stellar payload")?;
                ExactPaymentPayload::StellarTransaction(
                    crate::types::ExactStellarTransactionPayload {
                        transaction: fields[0].to_string(),
                    },
                )
            }
            #[cfg(feature = "sui")]
            Network::Sui | Network::SuiTestnet => {
                let fields = string_fields(payload, &["signature", "transaction"])
                    .ok_or("not the spec's Sui payload")?;
                ExactPaymentPayload::SuiTransaction(crate::types::ExactSuiTransactionPayload {
                    signature: fields[0].to_string(),
                    transaction: fields[1].to_string(),
                })
            }
            network
                if matches!(
                    crate::network::NetworkFamily::from(network),
                    crate::network::NetworkFamily::Evm
                ) =>
            {
                // Only the spec's Permit2 payload: an EIP-3009 one, or one
                // carrying both authorizations, keeps the variants after this.
                let mut keys: Vec<&str> = payload.keys().map(String::as_str).collect();
                keys.sort_unstable();
                if keys != ["permit2Authorization", "signature"] {
                    return Err("not the spec's EVM Permit2 payload".into());
                }
                ExactPaymentPayload::EvmPermit2(
                    serde_json::from_value(serde_json::Value::Object(payload.clone()))
                        .map_err(|e| e.to_string())?,
                )
            }
            _ => return Err("not a Stellar, Sui or EVM network".into()),
        };
        let parse_requirements = |value: &serde_json::Value| {
            serde_json::from_value::<PaymentRequirementsV2>(value.clone())
                .map_err(|e| e.to_string())
        };
        let top_accepted = raw.get("accepted").map(parse_requirements).transpose()?;
        let (requirements, outer_accepted) = match raw.get("paymentRequirements") {
            Some(value) => (parse_requirements(value)?, top_accepted),
            None => (top_accepted.ok_or("missing paymentRequirements")?, None),
        };
        let resource = match payment_payload
            .get("resource")
            .or_else(|| raw.get("resource"))
        {
            Some(value) => Some(
                serde_json::from_value::<ResourceInfo>(value.clone()).map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        Ok(Self {
            accepted,
            requirements,
            outer_accepted,
            resource,
            network,
            payload,
            raw,
        })
    }

    pub fn network(&self) -> Network {
        self.network
    }

    /// The request every provider reads: the seller's terms as the v1
    /// requirements, the spec's payload as its own [`ExactPaymentPayload`]
    /// variant. A buyer's copy of the terms that names other ones is refused,
    /// as for every other v2 body.
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        for copy in std::iter::once(&self.accepted).chain(self.outer_accepted.as_ref()) {
            if let Some(term) = self.requirements.first_differing_term(copy) {
                return Err(NetworkParseError::RequirementsMismatch(term));
            }
        }
        // A v2 payload may leave `resource` out; the v1 requirements need one.
        let resource = self.resource.clone().unwrap_or_else(|| ResourceInfo {
            url: Url::parse("https://x402.invalid/payment").expect("static URL parses"),
            description: String::new(),
            mime_type: String::new(),
        });
        Ok(VerifyRequest {
            x402_version: X402Version::V2,
            payment_payload: PaymentPayload {
                x402_version: X402Version::V2,
                scheme: self.accepted.scheme,
                network: self.network,
                payload: self.payload.clone(),
            },
            payment_requirements: self.requirements.to_v1(&resource)?,
        })
    }
}

impl<'de> Deserialize<'de> for SpecV2Request {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(d)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

impl Serialize for SpecV2Request {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(s)
    }
}

/// Unified verify request supporting v1, v2, x402r, and x402r-nested formats
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VerifyRequestEnvelope {
    #[cfg(feature = "hedera")]
    Hedera(crate::chain::hedera::wire::HederaRequest),
    /// The x402 Foundation `exact` payload on Stellar or Sui, or an EVM one
    /// moved through Permit2. Before every variant that would read its
    /// `payload` as another one; it claims nothing else (see
    /// [`SpecV2Request`]).
    SpecV2(SpecV2Request),
    /// x402r nested format (Ali's SDK) - paymentPayload.payload.authorization
    /// MUST be first to try parsing nested format before standard v2
    X402rNested(VerifyRequestX402rNested),
    /// Standard v2 format with paymentPayload
    V2(VerifyRequestV2),
    /// x402r format with top-level payload (authorization + signature)
    X402r(VerifyRequestX402r),
    /// Legacy v1 format
    V1(VerifyRequest),
    /// Standard v2 format WITHOUT the inner copy of `resource`/`accepted`.
    ///
    /// MUST be last: every variant above it parses some body today, and trying
    /// this one first could give a different reading to a request that already
    /// works. Last means it only ever catches what would otherwise be a 400.
    V2Lean(VerifyRequestV2Lean),
}

impl VerifyRequestEnvelope {
    /// Extract the protocol version
    pub fn version(&self) -> X402Version {
        match self {
            #[cfg(feature = "hedera")]
            VerifyRequestEnvelope::Hedera(_) => X402Version::V2,
            VerifyRequestEnvelope::SpecV2(_) => X402Version::V2,
            VerifyRequestEnvelope::V1(_) => X402Version::V1,
            VerifyRequestEnvelope::V2(_) => X402Version::V2,
            VerifyRequestEnvelope::X402r(_) => X402Version::V2,
            VerifyRequestEnvelope::X402rNested(_) => X402Version::V2,
            VerifyRequestEnvelope::V2Lean(_) => X402Version::V2,
        }
    }

    /// Get the network as a v1 Network enum
    pub fn network_v1(&self) -> Result<Network, NetworkParseError> {
        match self {
            #[cfg(feature = "hedera")]
            VerifyRequestEnvelope::Hedera(req) => Ok(req.request.network()),
            VerifyRequestEnvelope::SpecV2(req) => Ok(req.network()),
            VerifyRequestEnvelope::V1(req) => Ok(req.network()),
            VerifyRequestEnvelope::V2(req) => Network::from_caip2(&req.network().to_string())
                .ok_or_else(|| NetworkParseError::InvalidCaip2(req.network().to_string())),
            VerifyRequestEnvelope::X402r(req) => Network::from_caip2(&req.network().to_string())
                .ok_or_else(|| NetworkParseError::InvalidCaip2(req.network().to_string())),
            VerifyRequestEnvelope::X402rNested(req) => {
                Network::from_caip2(&req.network().to_string())
                    .ok_or_else(|| NetworkParseError::InvalidCaip2(req.network().to_string()))
            }
            VerifyRequestEnvelope::V2Lean(req) => Network::from_caip2(&req.network().to_string())
                .ok_or_else(|| NetworkParseError::InvalidCaip2(req.network().to_string())),
        }
    }

    /// Convert to v1 VerifyRequest for processing
    pub fn to_v1(&self) -> Result<VerifyRequest, NetworkParseError> {
        match self {
            #[cfg(feature = "hedera")]
            VerifyRequestEnvelope::Hedera(req) => Ok(req.request.clone()),
            VerifyRequestEnvelope::SpecV2(req) => req.to_v1(),
            VerifyRequestEnvelope::V1(req) => match req.payment_payload.payload {
                ExactPaymentPayload::EvmPermit2(_) => Err(NetworkParseError::Permit2RequiresV2),
                _ => Ok(req.clone()),
            },
            VerifyRequestEnvelope::V2(req) => req.to_v1(),
            VerifyRequestEnvelope::X402r(req) => req.to_v1(),
            VerifyRequestEnvelope::X402rNested(req) => req.to_v1(),
            VerifyRequestEnvelope::V2Lean(req) => req.to_v1(),
        }
    }
}

/// Unified settle request (same structure as verify)
pub type SettleRequestEnvelope = VerifyRequestEnvelope;
pub type SettleRequestV2 = VerifyRequestV2;

// ============================================================================
// Extended SupportedPaymentKindsResponse
// ============================================================================

/// Single supported payment kind in v2 format
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedPaymentKindV2 {
    pub x402_version: u8, // Can be 1 or 2
    pub scheme: Scheme,

    /// Network in CAIP-2 format for v2, v1 string for v1
    pub network: String,

    /// Every identifier naming the same chain as `network`, this one included.
    ///
    /// This is the type that actually reaches the wire: `/supported` converts
    /// the v1 response through [`SupportedPaymentKindsResponseV1ToV2::to_v2`]
    /// before serialising. A field added to the v1 struct alone is computed,
    /// carried, and then silently dropped here -- which is exactly what
    /// happened when `networkAliases` was first written, and it was only
    /// visible by curling the running binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_aliases: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<SupportedPaymentKindExtra>,
}

/// x402 v2 extended response for /supported endpoint.
///
/// # New in v2
/// - `extensions`: List of supported protocol extensions
/// - `signers`: Map of network patterns to facilitator signer addresses
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedPaymentKindsResponseV2 {
    /// List of supported payment methods
    pub kinds: Vec<SupportedPaymentKindV2>,

    /// List of supported extensions (e.g., ["bazaar", "sign_in_with_x"])
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,

    /// Facilitator signer addresses per network pattern
    /// Key format: "namespace:*" (e.g., "eip155:*", "solana:*")
    /// Value: List of signer addresses for that namespace
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub signers: HashMap<String, Vec<String>>,
}

impl SupportedPaymentKindsResponseV2 {
    /// Create a new v2 response with both v1 and v2 network formats
    pub fn new(
        networks: &[Network],
        facilitator_addresses: &HashMap<Namespace, Vec<MixedAddress>>,
    ) -> Self {
        let mut kinds = Vec::new();
        let mut signers = HashMap::new();

        // Generate v1 entries only for networks implementing that protocol.
        for network in networks.iter().filter(|n| n.supports_v1()) {
            kinds.push(SupportedPaymentKindV2 {
                x402_version: 1,
                scheme: Scheme::Exact,
                network: network.to_string(),
                network_aliases: Some(vec![network.to_string(), network.to_caip2()]),
                extra: None,
            });
        }

        // Generate v2 entries (CAIP-2 format)
        for network in networks {
            kinds.push(SupportedPaymentKindV2 {
                x402_version: 2,
                scheme: Scheme::Exact,
                network: network.to_caip2().to_string(),
                network_aliases: Some(vec![network.to_string(), network.to_caip2()]),
                extra: None,
            });
        }

        // Populate signers map
        for (namespace, addresses) in facilitator_addresses {
            let key = format!("{}:*", namespace);
            let address_strings = addresses.iter().map(|a| a.to_string()).collect();
            signers.insert(key, address_strings);
        }

        Self {
            kinds,
            extensions: vec![], // No extensions initially
            signers,
        }
    }
}

/// Extension trait for converting v1 SupportedPaymentKindsResponse to v2
pub trait SupportedPaymentKindsResponseV1ToV2 {
    /// Convert v1 response to v2 format
    fn to_v2(
        &self,
        extensions: Vec<String>,
        signers: HashMap<String, Vec<String>>,
    ) -> SupportedPaymentKindsResponseV2;
}

impl SupportedPaymentKindsResponseV1ToV2 for SupportedPaymentKindsResponse {
    fn to_v2(
        &self,
        extensions: Vec<String>,
        signers: HashMap<String, Vec<String>>,
    ) -> SupportedPaymentKindsResponseV2 {
        let kinds = self
            .kinds
            .iter()
            .map(|kind| SupportedPaymentKindV2 {
                x402_version: match kind.x402_version {
                    X402Version::V1 => 1,
                    X402Version::V2 => 2,
                },
                scheme: kind.scheme,
                network: kind.network.clone(),
                network_aliases: kind.network_aliases.clone(),
                extra: kind.extra.clone(),
            })
            .collect();

        SupportedPaymentKindsResponseV2 {
            kinds,
            extensions,
            signers,
        }
    }
}

// ============================================================================
// Error Types for V2
// ============================================================================

/// Error reasons specific to x402 v2
#[derive(Debug, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum FacilitatorErrorReasonV2 {
    /// Payer doesn't have sufficient funds
    #[error("insufficient_funds")]
    InsufficientFunds,

    /// Invalid payment scheme
    #[error("invalid_scheme")]
    InvalidScheme,

    /// Network not supported or invalid CAIP-2 format
    #[error("invalid_network")]
    InvalidNetwork,

    /// Unexpected settlement error
    #[error("unexpected_settle_error")]
    UnexpectedSettleError,

    /// Invalid CAIP-2 network identifier
    #[error("invalid_caip2_network")]
    InvalidCaip2Network,

    /// Unsupported protocol extension
    #[error("unsupported_extension")]
    UnsupportedExtension,

    /// Resource metadata missing or invalid
    #[error("invalid_resource_info")]
    InvalidResourceInfo,

    /// Free-form error message
    #[error("{0}")]
    FreeForm(String),
}

impl From<FacilitatorErrorReason> for FacilitatorErrorReasonV2 {
    fn from(v1: FacilitatorErrorReason) -> Self {
        match v1 {
            FacilitatorErrorReason::InsufficientFunds => {
                FacilitatorErrorReasonV2::InsufficientFunds
            }
            FacilitatorErrorReason::InvalidScheme => FacilitatorErrorReasonV2::InvalidScheme,
            FacilitatorErrorReason::InvalidNetwork => FacilitatorErrorReasonV2::InvalidNetwork,
            FacilitatorErrorReason::UnexpectedSettleError => {
                FacilitatorErrorReasonV2::UnexpectedSettleError
            }
            FacilitatorErrorReason::FreeForm(msg) => FacilitatorErrorReasonV2::FreeForm(msg),
        }
    }
}

// ============================================================================
// Network Parse Error
// ============================================================================

/// Error returned when parsing a CAIP-2 network identifier to a Network enum
#[derive(Debug, thiserror::Error)]
pub enum NetworkParseError {
    #[error("Invalid CAIP-2 format: {0}")]
    InvalidCaip2(String),
    #[error("Invalid chain ID: {0}")]
    InvalidChainId(String),
    #[error("Unknown EVM chain ID: {0}")]
    UnknownChainId(u64),
    #[error("Unknown Solana genesis hash: {0}")]
    UnknownSolanaGenesisHash(String),
    #[error("Unknown NEAR network: {0}")]
    UnknownNearNetwork(String),
    #[error("Unknown Stellar network: {0}")]
    UnknownStellarNetwork(String),
    #[error("Unknown Fogo network: {0}")]
    UnknownFogoNetwork(String),
    #[error(
        "{code}: paymentPayload.accepted.{field} does not match \
         paymentRequirements.{field}; the payment is checked against paymentRequirements, \
         so the buyer's copy must name the same {field}",
        code = ACCEPTED_REQUIREMENTS_MISMATCH,
        field = .0.wire_name()
    )]
    RequirementsMismatch(PaymentTerm),
    #[error(
        "{code}: an exact payload with permit2Authorization is defined for x402 v2 only; \
         send it in a v2 body (paymentPayload.accepted or a top-level accepted)",
        code = PERMIT2_REQUIRES_V2
    )]
    Permit2RequiresV2,
}

impl NetworkParseError {
    /// The body of the `400` a conversion refusal answers with: `error` is the
    /// caller's message, and a refusal that has a stable code also carries
    /// `code` and the `field` it names.
    pub fn refusal_body(&self, error: String) -> serde_json::Value {
        let mut body = serde_json::json!({ "error": error });
        match self {
            NetworkParseError::RequirementsMismatch(term) => {
                body["code"] = ACCEPTED_REQUIREMENTS_MISMATCH.into();
                body["field"] = term.wire_name().into();
            }
            NetworkParseError::Permit2RequiresV2 => body["code"] = PERMIT2_REQUIRES_V2.into(),
            _ => {}
        }
        body
    }
}

// ============================================================================
// Discovery API Types (Bazaar)
// ============================================================================

// ============================================================================
// Discovery Source Tracking
// ============================================================================

/// How a resource was discovered and added to the Bazaar registry.
///
/// This enables the "Meta-Bazaar" architecture where resources can come from
/// multiple sources: self-registration, settlement tracking, crawling, or
/// aggregation from other facilitators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    /// Resource was explicitly registered via POST /discovery/register
    #[default]
    SelfRegistered,

    /// Resource was auto-registered during /settle when discoverable=true
    Settlement,

    /// Resource was discovered by crawling /.well-known/x402 endpoints
    Crawled,

    /// Resource was aggregated from another facilitator's Bazaar
    Aggregated,
}

impl std::fmt::Display for DiscoverySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscoverySource::SelfRegistered => write!(f, "self_registered"),
            DiscoverySource::Settlement => write!(f, "settlement"),
            DiscoverySource::Crawled => write!(f, "crawled"),
            DiscoverySource::Aggregated => write!(f, "aggregated"),
        }
    }
}

/// Metadata for a discoverable resource in the Bazaar registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryMetadata {
    /// Category for filtering (e.g., "finance", "ai", "data")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,

    /// Provider name or organization
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,

    /// Tags for search and discovery
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,

    /// The service this listing resells or wraps (`exa`, `tavily`,
    /// `firecrawl`...), as the seller declares it. Stored verbatim, like
    /// `category`; the listing's response-only `upstream` names it only when it
    /// is an id or name of the closed list in `config/bazaar_taxonomy.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
}

impl Default for DiscoveryMetadata {
    fn default() -> Self {
        Self {
            category: None,
            provider: None,
            tags: Vec::new(),
            upstream: None,
        }
    }
}

/// A discoverable paid resource in the Bazaar registry.
///
/// Represents an API endpoint or service that accepts x402 payments.
///
/// # Source Tracking (Meta-Bazaar)
///
/// Resources can come from multiple sources:
/// - `SelfRegistered`: Explicit POST /discovery/register
/// - `Settlement`: Auto-registered via /settle with discoverable=true
/// - `Crawled`: Discovered from /.well-known/x402 endpoints
/// - `Aggregated`: Pulled from another facilitator's Bazaar
///
/// Liveness classification of a resource (WS-B health prober).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// Never probed yet.
    #[default]
    Unknown,
    /// Answers HTTP 402 (a live x402 resource).
    Alive,
    /// Responds but does not challenge for payment (200, unparseable 402, …).
    Degraded,
    /// Auth is required before payment (401/403/405) — healthy for its design.
    AuthGated,
    /// Failing probes (404/dead) — hidden from the default listing.
    Quarantined,
    /// Cannot be probed by a plain request (route templates, mcp/a2a).
    Unprobeable,
}

/// Why a resource is quarantined. Response-facing as `health.quarantineReason`,
/// so a reader can tell a dead endpoint from one whose payment was redirected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuarantineReason {
    /// Consecutive fail-class probes (404/410/5xx/unreachable).
    FailStreak,
    /// A live 402 paid a recipient the listing never declared: a hijack signal.
    PayToDrift,
}

/// How a resource's last probe verified it alive. Response-facing as
/// `health.verifiedBy`, beside `verifiedAt`, so a router can tell a listing
/// whose payment challenge was read from an MCP server that only showed it is
/// up and serving tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifiedBy {
    /// A 402 to the request the listing declares carried a valid x402 challenge
    /// that passed the payTo drift check.
    X402Challenge,
    /// An MCP endpoint completed its handshake (`initialize`, then `tools/list`)
    /// and listed at least one tool.
    McpHandshake,
}

/// Whether a listing's own origin vouches for what the listing says.
/// Response-facing as `health.ownership`, on listings from a route that takes a
/// URL from anyone (`POST /discovery/register`, a discoverable settlement).
///
/// Those routes take the URL and its description from whoever calls them. The
/// probe ties an HTTP listing's payTo to the live 402, but nothing tied the
/// listing to its origin, so a stranger could list somebody else's endpoint
/// with its real payTo and a description and category of their own. The
/// origin's word is an entry for the URL in `/.well-known/x402` on the
/// listing's own host, read by the prober ([`crate::discovery_health`]), never
/// by the register request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ownership {
    /// The origin's `/.well-known/x402` has an entry for this URL declaring the
    /// listing's recipients and description, the category, provider and tags
    /// the listing names, and the `extensions` it registered past what the
    /// probe verified on its own.
    OriginAttested,
    /// No such file, a JSON document from the origin that lists no resources
    /// (an emptied file takes its word back), no entry for this URL, or an
    /// entry that declares something else.
    Unattested,
    /// The file could not be read (network error, 401/403, 429, 5xx, or a 2xx
    /// that is not JSON at all, such as a CDN's challenge page), and no read
    /// within `observedTerms.freshnessWindowSeconds` of `GET /discovery/config`
    /// decided it.
    Unknown,
}

/// Response-facing health snapshot for a resource. Set on list responses from
/// the health overlay; never persisted onto the resource in S3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthState {
    pub status: HealthStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// Share of the `probeCount` probes recorded for this URL that found it up
    /// (alive, auth-gated or degraded), in basis points: 9977 = 99.77%. The
    /// number the uptime attestation publishes, per listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_bps: Option<u16>,
    /// How many probes `uptimeBps` is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_count: Option<u64>,
    /// HTTP method of the last probe (`GET`, `POST`, `PUT`, `PATCH`): the one
    /// the listing declares, or the one the fallback found answering. Absent
    /// for MCP endpoints and for records older than method-aware probing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_method: Option<String>,
    /// Why the resource is quarantined; present only while `status` is
    /// `quarantined`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_reason: Option<QuarantineReason>,
    /// When the last probe verified the resource alive: with the request the
    /// listing declares, or the one its fallback found, it read a valid x402
    /// challenge in a 402 -- or, for an MCP endpoint, its handshake listed at
    /// least one tool. Absent when the last probe did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<u64>,
    /// How `verifiedAt` was earned; present exactly when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_by: Option<VerifiedBy>,
    /// Whether the listing's own origin vouches for it ([`Ownership`]). Only a
    /// listing from an open route (self-registered, or a discoverable
    /// settlement) is asked, once it has verified alive; absent on every other
    /// listing and on one not checked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<Ownership>,
    /// The listing `ownership` was reached on
    /// ([`DiscoveryResource::registered_fingerprint`]). Never published: it is
    /// what [`Self::ownership_of`] checks the verdict against.
    #[serde(skip)]
    pub ownership_basis: Option<String>,
    /// When the read that reached `ownership` was made, for a verdict the
    /// origin gave. Never published either: [`Self::ownership_of`] reads it.
    #[serde(skip)]
    pub ownership_read_at: Option<u64>,
}

impl HealthState {
    /// The origin's verdict on `listing`: the one the prober reached on this
    /// very listing -- this URL with the content it judged
    /// ([`DiscoveryResource::registered_fingerprint`]) -- and `None` for any
    /// other. The health overlay is keyed by URL, so a listing deleted and
    /// registered again by somebody else would otherwise wear the verdict on
    /// the old one until the next probe (refutation of #122, P3-7).
    ///
    /// A verdict the origin gave stands for as long as a verification does
    /// (the observed-terms freshness window) after the read that reached it;
    /// past that, with no read since, it is `Unknown` (refutation of #122,
    /// P3-3).
    pub fn ownership_of(&self, listing: &DiscoveryResource) -> Option<Ownership> {
        let ownership = self.ownership?;
        let basis = self.ownership_basis.as_deref()?;
        if basis != listing.registered_fingerprint() {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let window = crate::discovery_terms::freshness_window_secs();
        let stale = self
            .ownership_read_at
            .is_some_and(|at| now.saturating_sub(at) >= window);
        Some(if stale { Ownership::Unknown } else { ownership })
    }

    /// This state as `listing` publishes it: the ownership verdict only when it
    /// is this listing's ([`Self::ownership_of`]).
    pub fn for_listing(&self, listing: &DiscoveryResource) -> HealthState {
        let mut state = self.clone();
        if state.ownership.is_some() {
            state.ownership = self.ownership_of(listing);
        }
        state
    }
}

/// Curated tier of a resource (WS-C). Orders the listing:
/// `first_party` > `vip` > `verified` > `listed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Our own products (Execution Market, MeshRelay, 402Milly).
    FirstParty,
    /// Curated external partners.
    Vip,
    /// Health-verified (answers 402) but not curated.
    Verified,
    /// Passes ingestion filters, not otherwise curated (default).
    #[default]
    Listed,
}

impl Tier {
    /// Sort rank (lower = shown first).
    pub fn rank(self) -> u8 {
        match self {
            Tier::FirstParty => 0,
            Tier::Vip => 1,
            Tier::Verified => 2,
            Tier::Listed => 3,
        }
    }
}

/// On-chain reputation attestation (WS-E) surfaced on curated items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationInfo {
    /// Attestation protocol (e.g. `erc8004`).
    pub protocol: String,
    /// Network the identity + reputation live on.
    pub network: String,
    /// ERC-8004 agent (token) id.
    pub agent_id: u64,
    /// Number of feedback entries from the trusted reviewer.
    pub feedback_count: u64,
    /// Aggregated uptime percent (0..100), when any feedback exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime: Option<f64>,
}

/// Response-facing curation annotation. Set on listings from the manifest;
/// never persisted onto the resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurationInfo {
    pub tier: Tier,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_party: bool,
    /// On-chain verification (WS-E), populated from the reputation cache.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<VerificationInfo>,
}

/// Version stamped on every record this build writes.
///
/// * **1** -- everything written before the date model existed. Such a record
///   has no `lastSettledAt` and may have no `sourceUpdatedAt`, and in both cases
///   the absence means *we never recorded it*, not *it never happened*. That
///   distinction is the whole reason the number is here: without it a reader
///   cannot tell an unknown date from an event that has not occurred.
/// * **2** -- carries the separated dates.
///
/// The catalog object stays a bare JSON array of records, and the version rides
/// inside each one. An envelope would have been tidier and is the reason it was
/// rejected: a build that predates it reads the object with
/// `from_slice::<Vec<DiscoveryResource>>`, an object where an array is expected
/// fails that outright, and one failed load is the whole catalog. A rollback has
/// to be boring.
pub const RECORD_FORMAT_VERSION: u32 = 2;

/// What a record with no version stamp is: everything written before P1.
fn legacy_record_version() -> u32 {
    1
}

/// The `source` and `source_facilitator` fields enable filtering and attribution.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryResource {
    /// The URL of the paid resource
    pub url: Url,

    /// Type of resource ("http", "mcp", "a2a")
    #[serde(rename = "type")]
    pub resource_type: String,

    /// x402 protocol version this resource supports
    pub x402_version: u8,

    /// Human-readable description of the resource
    pub description: String,

    /// Accepted payment methods, as the source declared them.
    ///
    /// [`CatalogPaymentOption`], not [`PaymentRequirementsV2`]: a catalog has to
    /// be able to carry an offer whose scheme this build cannot settle, and say
    /// so, instead of relabelling it as one it can.
    pub accepts: Vec<CatalogPaymentOption>,

    /// Unix timestamp this registry last wrote the record.
    ///
    /// **Ours, not the source's.** It answers "when did we touch this", which is
    /// never the same question as "when did these terms change". For the
    /// source's own claim see `source_updated_at`, which stays absent when the
    /// source made none.
    pub last_updated: u64,

    /// The date the SOURCE claimed for this content, when it claimed one.
    ///
    /// Absent means unknown, and unknown stays unknown: filling it with `now`
    /// let an undated re-download of stale content outrank a dated record purely
    /// by being downloaded again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_updated_at: Option<u64>,

    /// Optional metadata for categorization and search
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<DiscoveryMetadata>,

    /// Resource-level x402 extensions, preserved verbatim and size-bounded.
    ///
    /// Carries the `bazaar` extension's declared input/output schema, which is
    /// what says *what* is being sold. Two prices are not comparable without it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::discovery_price::deserialize_tolerant_extensions"
    )]
    pub extensions: Option<serde_json::Value>,

    /// Where the parts of `extensions` listed in `extensions_adopted` came
    /// from: `origin_response`, the listing's own 402, read by the prober and
    /// adopted into a listing registered without saying what to send
    /// ([`DiscoveryResource::with_offered_bazaar`]). Everything else in
    /// `extensions` is the seller's registration. Absent when nothing was
    /// adopted. Persisted, and never taken from a caller
    /// ([`DiscoveryResource::strip_response_only`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions_provenance: Option<crate::discovery_terms::TermsProvenance>,

    /// The parts of `extensions` an adoption filled in, as JSON Pointers
    /// (RFC 6901), e.g. `/bazaar/info/input`. A newer 402 replaces exactly
    /// these and never a key the seller registered. Set and cleared together
    /// with `extensions_provenance`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions_adopted: Option<Vec<String>>,

    /// When the prober last moved an amount in `accepts` to the one this
    /// listing's own live 402 quotes for the same offer -- same scheme,
    /// network, asset and recipient -- (Unix seconds). Absent while every
    /// amount is the one the source declared. Only an amount ever moves: a
    /// recipient, a network or an asset is never taken from the 402
    /// ([`crate::discovery::DiscoveryRegistry::adopt_live_price`]). Persisted,
    /// and never taken from a caller ([`DiscoveryResource::strip_response_only`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_adopted_at: Option<u64>,

    // ========== Meta-Bazaar Source Tracking ==========
    /// How this resource was discovered/registered
    #[serde(default)]
    pub source: DiscoverySource,

    /// Origin facilitator for aggregated resources (e.g., "coinbase", "ultravioleta")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_facilitator: Option<String>,

    /// Unix timestamp when we first discovered this resource
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<u64>,

    /// Number of settlements observed (for Settlement source)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_count: Option<u32>,

    /// When a payment for this resource last settled through us.
    ///
    /// **Activity, not verification.** A settlement proves somebody paid; it
    /// says nothing about whether the terms this record publishes are still the
    /// terms on offer, and for `upto` the amount that settled is legitimately
    /// below the ceiling that was authorized. It used to be recorded by moving
    /// `last_updated` instead, which made a payment look like a content update
    /// and let commercial activity reorder the catalog and outrank imports (F7).
    ///
    /// Absent on a `recordVersion: 1` record means unknown, not "never settled".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_settled_at: Option<u64>,

    /// Which version of the persisted shape this record was written in.
    ///
    /// See [`RECORD_FORMAT_VERSION`]. Read as 1 when absent, which is what every
    /// record stored before this field existed serializes as.
    #[serde(default = "legacy_record_version")]
    pub record_version: u32,

    /// Fingerprint of the commercially meaningful content. Response-only.
    ///
    /// Resolved at read time from the record itself, exactly like `health` and
    /// the price annotations: a stored hash is a hash of whatever the record was
    /// when somebody last wrote it down, which is a different claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,

    /// `fresh` | `stale` | `unknown` | `conflict`. Response-only.
    ///
    /// Independent of `health`: an endpoint can be alive with a price nothing
    /// has ever checked, and can have a freshly read price while quarantined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_freshness: Option<String>,

    /// When the origin's live payment terms were last read. Response-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_observed_at: Option<u64>,

    /// `idle` | `pending` | `not_verifiable`. Response-only.
    ///
    /// The point of this field is that "we are re-reading it" and "this is
    /// current" are different answers. A caller that needs current terms and
    /// sees `pending` knows the amounts beside it are the PREVIOUS reading, and
    /// a caller that sees `not_verifiable` knows no amount of waiting will
    /// produce one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_revalidation: Option<String>,

    /// Why this resource's price cannot be checked by observation, when it
    /// cannot. Response-only; see `discovery_revalidation::NotVerifiable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_verifiable_reason: Option<String>,

    /// When the observation stops counting as current. Response-only, derived
    /// from `termsObservedAt` and the freshness window in force.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_expires_at: Option<u64>,

    /// The origin's live payment terms as last read, with the context, phase and
    /// provenance of the reading. Response-only; the record itself is stored in
    /// its own overlay so an import cannot erase it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_terms: Option<crate::discovery_terms::ObservedTerms>,

    /// Liveness health (WS-B). Response-only: the cache/S3 copy keeps this
    /// `None` (skipped on serialize); `list()` annotates response clones from
    /// the separate health overlay so imports can never clobber it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthState>,

    /// Curated tier (WS-C). Response-only, resolved from the manifest at read
    /// time; never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curation: Option<CurationInfo>,

    /// `api` or `content`: whether the listing sells a call to a tool or a
    /// piece of content. Response-only, resolved at read time from the
    /// declared taxonomy (`config/bazaar_taxonomy.json`); never persisted, so a
    /// registrant cannot assert it and a vocabulary change needs no rewrite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<crate::discovery_taxonomy::Kind>,

    /// The categories this listing belongs to, from the one closed list in
    /// `config/bazaar_taxonomy.json`. Response-only, like `kind`. Absent when
    /// nothing maps: an unmapped spelling is never guessed into a category.
    ///
    /// New field rather than a rewrite of `metadata.category`, which stays
    /// exactly what the seller declared: other systems admit or refuse a
    /// listing on that declaration, and must never read one nobody made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,

    /// How `categories` were obtained: `declared` (the seller's own value, the
    /// id itself), `normalized` (the seller's value in another spelling) or
    /// `inferred` (assigned by the operator's curation). Response-only; absent
    /// exactly when `categories` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_source: Option<crate::discovery_taxonomy::CategorySource>,

    /// Whether the listing declares what to send. Response-only, derived from
    /// `extensions.bazaar` by [`DiscoveryResource::has_input_schema`]; the
    /// declaration itself stays where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_input_schema: Option<bool>,

    /// The service this listing resells or wraps, an id of the closed list in
    /// `config/bazaar_taxonomy.json` (`exa`, `tavily`, `firecrawl`...).
    /// Response-only, resolved at read time; absent when nothing names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,

    /// How `upstream` was obtained: `declared` (the seller's own
    /// `metadata.upstream` or `extensions.bazaar.upstream`) or `inferred`
    /// (its host, a path segment or its description names it; never for
    /// content). Response-only; absent exactly when `upstream` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_source: Option<crate::discovery_taxonomy::UpstreamSource>,

    /// How much the listing was paid for through this facilitator in the last
    /// 30 days. Response-only, from the settlements this facilitator records
    /// (`crate::discovery_usage`); absent when this deployment records none,
    /// and for a templated URL. Only mainnet settlements matching one of the
    /// listing's own payment options (network, payTo, asset, scheme, and for
    /// `exact` at least its price), for its URL, by a payer other than that
    /// recipient, count. A FLOOR, never a ledger: the record is written after
    /// a payment settles and is lost when the store is unreachable, and
    /// settlements through other facilitators are invisible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::discovery_usage::ListingUsage>,
}

/// Whether an `extensions` blob says what to send
/// ([`DiscoveryResource::has_input_schema`]).
fn declares_input(extensions: Option<&serde_json::Value>) -> bool {
    let Some(bazaar) = extensions.and_then(|e| e.get("bazaar")) else {
        return false;
    };
    let declared = |v: Option<&serde_json::Value>| {
        v.and_then(serde_json::Value::as_object)
            .is_some_and(|o| !o.is_empty())
    };
    declared(bazaar.get("info").and_then(|i| i.get("input")))
        || declared(
            bazaar
                .get("schema")
                .and_then(|s| s.get("properties"))
                .and_then(|p| p.get("input")),
        )
}

/// `path` as a JSON Pointer (RFC 6901).
fn json_pointer(path: &[String]) -> String {
    path.iter()
        .map(|key| format!("/{}", key.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// Remove the key `pointer` names from `map`, if it is there.
fn remove_pointer(map: &mut serde_json::Map<String, serde_json::Value>, pointer: &str) {
    let mut keys: Vec<String> = pointer
        .split('/')
        .skip(1)
        .map(|key| key.replace("~1", "/").replace("~0", "~"))
        .collect();
    let Some(last) = keys.pop() else {
        return;
    };
    let mut parent = map;
    for key in &keys {
        match parent.get_mut(key) {
            Some(serde_json::Value::Object(child)) => parent = child,
            _ => return,
        }
    }
    parent.remove(&last);
}

/// The objects of a `bazaar` declaration that only hold other declarations,
/// and so are completed key by key ([`fill_gaps`]).
const DECLARATION_CONTAINERS: [&str; 3] = ["info", "schema", "properties"];

/// Copy into `target` every key of `source` it does not have, and push the
/// path of each key copied -- `at` is where `target` sits -- onto `filled`. A
/// key `target` already has is never replaced, and is descended into only when
/// it is one of the [`DECLARATION_CONTAINERS`]: anything else the seller wrote
/// -- its `output`, an example -- is kept whole, not completed with someone
/// else's.
fn fill_gaps(
    target: &mut serde_json::Map<String, serde_json::Value>,
    source: &serde_json::Map<String, serde_json::Value>,
    at: &mut Vec<String>,
    filled: &mut Vec<String>,
) {
    for (key, offered) in source {
        match target.get_mut(key) {
            None => {
                target.insert(key.clone(), offered.clone());
                at.push(key.clone());
                filled.push(json_pointer(at));
                at.pop();
            }
            Some(serde_json::Value::Object(held))
                if DECLARATION_CONTAINERS.contains(&key.as_str()) =>
            {
                if let Some(offered) = offered.as_object() {
                    at.push(key.clone());
                    fill_gaps(held, offered, at, filled);
                    at.pop();
                }
            }
            Some(_) => {}
        }
    }
}

impl DiscoveryResource {
    /// Create a new discovery resource (defaults to SelfRegistered source)
    pub fn new(
        url: Url,
        resource_type: String,
        description: String,
        accepts: Vec<CatalogPaymentOption>,
    ) -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        // Response-only fields are resolved at read time; nobody upstream gets
        // to assert them. See `CatalogPaymentOption::strip_response_only`.
        let mut accepts = accepts;
        for option in accepts.iter_mut() {
            option.strip_response_only();
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Self {
            url,
            resource_type,
            x402_version: 2,
            description,
            accepts,
            last_updated: now,
            // First-hand: the owner is telling us these terms right now. That is
            // a real claim with a real date, not a date invented for content
            // somebody else published at an unknown time.
            source_updated_at: Some(now),
            metadata: None,
            extensions: None,
            source: DiscoverySource::SelfRegistered,
            source_facilitator: None,
            first_seen: Some(now),
            settlement_count: None,
            last_settled_at: None,
            record_version: RECORD_FORMAT_VERSION,
            content_hash: None,
            price_freshness: None,
            terms_observed_at: None,
            price_revalidation: None,
            not_verifiable_reason: None,
            observation_expires_at: None,
            observed_terms: None,
            health: None,
            curation: None,
            kind: None,
            categories: Vec::new(),
            category_source: None,
            has_input_schema: None,
            upstream: None,
            upstream_source: None,
            extensions_provenance: None,
            extensions_adopted: None,
            price_adopted_at: None,
            usage: None,
        }
    }

    /// Create a resource from aggregation (another facilitator's Bazaar)
    /// Create a resource from aggregation (another facilitator's Bazaar).
    ///
    /// `source_updated_at` is the date the feed itself published, or `None` when
    /// it published none. It is deliberately not defaulted: an undated feed used
    /// to be stamped with `now`, which made a re-download of unchanged, stale
    /// content look newer than a record that carried a real date.
    pub fn from_aggregation(
        url: Url,
        resource_type: String,
        description: String,
        accepts: Vec<CatalogPaymentOption>,
        source_facilitator: String,
        source_updated_at: Option<u64>,
    ) -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        // Response-only fields are resolved at read time; nobody upstream gets
        // to assert them. See `CatalogPaymentOption::strip_response_only`.
        let mut accepts = accepts;
        for option in accepts.iter_mut() {
            option.strip_response_only();
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Self {
            url,
            resource_type,
            x402_version: 2,
            description,
            accepts,
            // Our own write time when the source declared no date. `last_updated`
            // means "when we touched this"; the source's claim, present or
            // absent, lives in `source_updated_at`.
            last_updated: source_updated_at.unwrap_or(now),
            source_updated_at,
            metadata: None,
            extensions: None,
            source: DiscoverySource::Aggregated,
            source_facilitator: Some(source_facilitator),
            first_seen: Some(now),
            settlement_count: None,
            last_settled_at: None,
            record_version: RECORD_FORMAT_VERSION,
            content_hash: None,
            price_freshness: None,
            terms_observed_at: None,
            price_revalidation: None,
            not_verifiable_reason: None,
            observation_expires_at: None,
            observed_terms: None,
            health: None,
            curation: None,
            kind: None,
            categories: Vec::new(),
            category_source: None,
            has_input_schema: None,
            upstream: None,
            upstream_source: None,
            extensions_provenance: None,
            extensions_adopted: None,
            price_adopted_at: None,
            usage: None,
        }
    }

    /// Create a resource from settlement tracking
    pub fn from_settlement(
        url: Url,
        resource_type: String,
        description: String,
        accepts: Vec<CatalogPaymentOption>,
    ) -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        // Response-only fields are resolved at read time; nobody upstream gets
        // to assert them. See `CatalogPaymentOption::strip_response_only`.
        let mut accepts = accepts;
        for option in accepts.iter_mut() {
            option.strip_response_only();
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Self {
            url,
            resource_type,
            x402_version: 2,
            description,
            accepts,
            last_updated: now,
            // First-hand again: these are terms we just saw settle, observed at
            // this instant. Note that observing a settlement dates the
            // observation, not the seller's price list.
            source_updated_at: Some(now),
            metadata: None,
            extensions: None,
            source: DiscoverySource::Settlement,
            source_facilitator: None,
            first_seen: Some(now),
            settlement_count: Some(1),
            // The one date a settlement is entitled to move.
            last_settled_at: Some(now),
            record_version: RECORD_FORMAT_VERSION,
            content_hash: None,
            price_freshness: None,
            terms_observed_at: None,
            price_revalidation: None,
            not_verifiable_reason: None,
            observation_expires_at: None,
            observed_terms: None,
            health: None,
            curation: None,
            kind: None,
            categories: Vec::new(),
            category_source: None,
            has_input_schema: None,
            upstream: None,
            upstream_source: None,
            extensions_provenance: None,
            extensions_adopted: None,
            price_adopted_at: None,
            usage: None,
        }
    }

    /// Set metadata for the resource
    pub fn with_metadata(mut self, metadata: DiscoveryMetadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Set the source facilitator (for aggregated resources)
    pub fn with_source_facilitator(mut self, facilitator: String) -> Self {
        self.source_facilitator = Some(facilitator);
        self
    }

    /// Record that a payment for this resource settled.
    ///
    /// Moves `settlement_count` and `last_settled_at`, and **deliberately not
    /// `last_updated`**. A settlement is commercial activity; the terms in this
    /// record did not change because somebody paid, and nothing about the
    /// payment was checked against them.
    ///
    /// Moving `last_updated` here had three effects, all wrong (F7). It reordered
    /// the listing, which sorts on that field, so a busy resource floated above
    /// recently-updated ones. It reset the age a reader uses to judge the record.
    /// And because `merge_resource` refuses to walk `last_updated` backwards, a
    /// settlement could make an in-flight import look stale and lose.
    pub fn record_settlement(&mut self) {
        self.settlement_count = Some(self.settlement_count.unwrap_or(0) + 1);
        use std::time::{SystemTime, UNIX_EPOCH};
        self.last_settled_at = Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        );
        // A record we are rewriting is a record in this build's shape.
        self.record_version = RECORD_FORMAT_VERSION;
    }

    /// Fingerprint of everything that describes what is being sold and for how
    /// much, and of nothing else.
    ///
    /// Two records with the same fingerprint are the same offer, however many
    /// times either was downloaded. That is what makes "this feed republished
    /// the same page" distinguishable from "the terms changed", which is the
    /// question `import_supersedes` cannot answer from dates alone when neither
    /// side carries one.
    ///
    /// Excluded on purpose: every date, `first_seen`, `settlement_count`,
    /// `source`, `source_facilitator`, and every response-only field. Those
    /// describe our relationship with the record, not the offer -- fold any of
    /// them in and an unchanged feed hashes differently on every cycle, which is
    /// precisely the false change this exists to detect.
    ///
    /// The hash detects change. It does not prove origin and it does not prove
    /// currency; a stale document hashes as confidently as a fresh one.
    pub fn content_fingerprint(&self) -> String {
        self.fingerprint_with(self.extensions.as_ref())
    }

    /// [`Self::content_fingerprint`] of the listing as its seller registered
    /// it: `extensions` without what an adoption filled in
    /// ([`Self::registered_extensions`]). What the origin proof judges, and so
    /// what its verdict is bound to ([`HealthState::ownership_of`]): an
    /// adoption leaves it where it was.
    pub fn registered_fingerprint(&self) -> String {
        self.fingerprint_with(self.registered_extensions().as_ref())
    }

    fn fingerprint_with(&self, extensions: Option<&serde_json::Value>) -> String {
        use sha2::{Digest, Sha256};
        // `serde_json::Value` maps are BTreeMaps in this build (no
        // `preserve_order`), so a nested `extra` or `extensions` blob serializes
        // with its keys sorted regardless of how the source ordered them. Two
        // feeds publishing the same object in different key order agree here.
        let canonical = serde_json::json!({
            "url": self.url.as_str(),
            "type": self.resource_type,
            "x402Version": self.x402_version,
            "description": self.description,
            "accepts": self.accepts.iter().map(|o| {
                serde_json::json!({
                    "scheme": o.scheme.to_string(),
                    "network": o.network.to_string(),
                    "asset": o.asset.to_string(),
                    "amount": o.amount.to_string(),
                    "payTo": o.pay_to.to_string(),
                    "maxTimeoutSeconds": o.max_timeout_seconds,
                    "extra": o.extra,
                })
            }).collect::<Vec<_>>(),
            "metadata": self.metadata,
            "extensions": extensions,
        });
        let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
        hex::encode(Sha256::digest(bytes))
    }

    /// Drop the fields that are resolved when a listing is composed.
    ///
    /// Same discipline as [`CatalogPaymentOption::strip_response_only`], one
    /// level up: a caller must not be able to *assert* that its own price is
    /// fresh, or that we observed terms we never observed.
    pub fn strip_response_only(&mut self) {
        self.content_hash = None;
        self.price_freshness = None;
        self.terms_observed_at = None;
        self.price_revalidation = None;
        self.not_verifiable_reason = None;
        self.observation_expires_at = None;
        self.observed_terms = None;
        self.health = None;
        self.curation = None;
        self.kind = None;
        self.categories.clear();
        self.category_source = None;
        self.has_input_schema = None;
        self.upstream = None;
        self.upstream_source = None;
        self.usage = None;
        // Not response-only, but just as much ours: only this registry's prober
        // says a declaration came from the origin, never whoever registers it.
        self.extensions_provenance = None;
        self.extensions_adopted = None;
        self.price_adopted_at = None;
    }

    /// Write a re-registration's payment terms onto `held`, the listing held
    /// for the same URL: `accepts`, which the caller verified against the
    /// URL's live 402 and took from it as it makes them, and nothing else.
    /// Description, metadata, extensions, type and source stay `held`'s. A
    /// price the prober had adopted is the seller's from here on
    /// (`price_adopted_at` cleared), and `last_updated` is the later of the
    /// two.
    ///
    /// The one place a re-registration's fields are chosen, for the cache and
    /// for the store alike ([`crate::discovery::DiscoveryRegistry::apply_reregistration`]).
    pub fn revise_onto(&self, held: &mut DiscoveryResource) {
        held.accepts = self.accepts.clone();
        held.price_adopted_at = None;
        held.last_updated = held.last_updated.max(self.last_updated);
    }

    /// Whether the listing says what to send: the `bazaar` extension's
    /// `info.input`, or an `input` property in its JSON Schema.
    ///
    /// The question a router asks before it can call anything on an agent's
    /// behalf. A listing without it can still be paid; it cannot be used
    /// without guessing the request.
    pub fn has_input_schema(&self) -> bool {
        declares_input(self.extensions.as_ref())
    }

    /// What the seller registered in `extensions`: the blob without the parts
    /// an adoption filled in (`extensions_adopted`). `None` when that is
    /// nothing. An adoption recorded without its parts is all kept: nothing
    /// tells the seller's keys apart from the 402's.
    pub fn registered_extensions(&self) -> Option<serde_json::Value> {
        let adopted = self.extensions_provenance
            == Some(crate::discovery_terms::TermsProvenance::OriginResponse);
        let (Some(serde_json::Value::Object(map)), true, Some(parts)) =
            (&self.extensions, adopted, &self.extensions_adopted)
        else {
            return self.extensions.clone();
        };
        let mut map = map.clone();
        for pointer in parts {
            remove_pointer(&mut map, pointer);
        }
        (!map.is_empty()).then_some(serde_json::Value::Object(map))
    }

    /// This listing's `extensions` with `offered` -- the `bazaar` extension its
    /// own 402 declares -- filled into what the seller left out, and the parts
    /// filled in as JSON Pointers; `None` when there is nothing to adopt
    /// (X4-BAZAAR-ADOPTA).
    ///
    /// Only for a listing whose seller declared no input, and only into gaps: a
    /// key the seller registered is never replaced or removed, at any depth, so
    /// this can complete a declaration but never rewrite one. What an earlier
    /// adoption filled in (`extensions_adopted`) was never the seller's, and is
    /// taken whole from the newer 402 -- input, output, examples -- never as a
    /// blend of two. `None` unless the result declares an input, fits the
    /// bounds of a registered `extensions`
    /// ([`crate::discovery_price::sanitize_extensions`]) and differs from what
    /// the listing already carries.
    pub fn with_offered_bazaar(
        &self,
        offered: &serde_json::Value,
    ) -> Option<(serde_json::Value, Vec<String>)> {
        // An adoption recorded without its parts counts whole as registered,
        // input included, and so is never adopted over.
        let registered = self.registered_extensions();
        if declares_input(registered.as_ref()) {
            return None;
        }
        let offered = offered.as_object()?;
        let mut extensions = match registered {
            None => serde_json::Map::new(),
            Some(serde_json::Value::Object(map)) => map,
            Some(_) => return None,
        };
        let mut filled = Vec::new();
        match extensions.get_mut("bazaar") {
            None => {
                extensions.insert(
                    "bazaar".to_string(),
                    serde_json::Value::Object(offered.clone()),
                );
                filled.push(json_pointer(&["bazaar".to_string()]));
            }
            Some(registered) => fill_gaps(
                registered.as_object_mut()?,
                offered,
                &mut vec!["bazaar".to_string()],
                &mut filled,
            ),
        }
        let adopted = serde_json::Value::Object(extensions);
        if !declares_input(Some(&adopted)) {
            return None;
        }
        let adopted = crate::discovery_price::sanitize_extensions(Some(adopted))?;
        // The same declaration again: nothing to write, on every probe.
        (self.extensions.as_ref() != Some(&adopted)).then_some((adopted, filled))
    }

    /// Fill this record's missing descriptive fields from another copy of the
    /// same listing. Returns whether anything was filled.
    ///
    /// Descriptive means what is being sold, never on what terms: the
    /// description, the `bazaar` extension (the declared input and output),
    /// and the tags. Never the declared category or provider. Price, dates and
    /// provenance are not touched -- which copy's terms stand is
    /// `import_verdict`'s question, and it is answered by authority and date.
    ///
    /// Only gaps are filled, so text is never replaced, only never lost. Two
    /// sources publishing the same listing used to decide this the same way
    /// they decide the price: the copy that won the merge was kept whole, and a
    /// newer copy with an empty description erased one that had text. A copy
    /// that carries nothing now leaves the other's text where it is.
    ///
    /// Which copy may complete which is the caller's call: `bulk_import` only
    /// lets a source at least as authoritative donate, so a feed never
    /// completes an owner's own registration.
    pub fn fill_descriptive_gaps_from(&mut self, other: &DiscoveryResource) -> bool {
        let mut filled = false;

        if self.description.trim().is_empty() && !other.description.trim().is_empty() {
            self.description = other.description.clone();
            filled = true;
        }

        let theirs = other
            .extensions
            .as_ref()
            .and_then(|e| e.get("bazaar"))
            .filter(|b| !b.is_null());
        let ours_missing = match self.extensions.as_ref() {
            None => true,
            Some(serde_json::Value::Object(map)) => map.get("bazaar").is_none_or(|b| b.is_null()),
            // Not an object: there is no slot to fill without discarding it.
            Some(_) => false,
        };
        if let (Some(bazaar), true) = (theirs, ours_missing) {
            let mut map = match self.extensions.clone() {
                Some(serde_json::Value::Object(map)) => map,
                _ => serde_json::Map::new(),
            };
            map.insert("bazaar".to_string(), bazaar.clone());
            // Same bound as any published blob; over it, keep what we had.
            if let Some(ext) =
                crate::discovery_price::sanitize_extensions(Some(serde_json::Value::Object(map)))
            {
                self.extensions = Some(ext);
                filled = true;
            }
        }

        // Tags only. `metadata.category`, `provider` and `upstream` are this
        // record's source's own declaration and stay exactly that: other systems admit
        // or refuse a listing on the declared category, so it must never be
        // one this copy's seller did not make. The closed-list `categories`
        // are resolved separately, at read time.
        let their_tags = other.metadata.as_ref().map(|m| &m.tags);
        if let Some(tags) = their_tags.filter(|t| !t.is_empty()) {
            let ours_empty = self.metadata.as_ref().is_none_or(|m| m.tags.is_empty());
            if ours_empty {
                self.metadata
                    .get_or_insert_with(DiscoveryMetadata::default)
                    .tags = tags.clone();
                filled = true;
            }
        }

        filled
    }
}

/// Pagination information for discovery responses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    /// Maximum number of items per page
    pub limit: u32,

    /// Number of items to skip
    pub offset: u32,

    /// Total number of matching items
    pub total: u32,
}

impl Pagination {
    pub fn new(limit: u32, offset: u32, total: u32) -> Self {
        Self {
            limit,
            offset,
            total,
        }
    }
}

/// Response from GET /discovery/resources endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryResponse {
    /// x402 protocol version
    pub x402_version: u8,

    /// List of discoverable resources
    pub items: Vec<DiscoveryResource>,

    /// Pagination information
    pub pagination: Pagination,
}

impl DiscoveryResponse {
    pub fn new(items: Vec<DiscoveryResource>, pagination: Pagination) -> Self {
        Self {
            x402_version: 2,
            items,
            pagination,
        }
    }

    pub fn empty() -> Self {
        Self {
            x402_version: 2,
            items: Vec::new(),
            pagination: Pagination::new(10, 0, 0),
        }
    }
}

/// Request to register a resource with the discovery service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterResourceRequest {
    /// The URL of the paid resource
    pub url: Url,

    /// Type of resource ("http", "mcp", "a2a")
    #[serde(rename = "type")]
    pub resource_type: String,

    /// Human-readable description
    pub description: String,

    /// Accepted payment methods.
    ///
    /// Same type, and therefore the same parsing rules, as every other ingestion
    /// route. `maxAmountRequired` is accepted as the v1 spelling of `amount`;
    /// an amount that is not an integer in atomic units is a `400`, never a zero.
    pub accepts: Vec<CatalogPaymentOption>,

    /// Optional metadata for categorization
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<DiscoveryMetadata>,

    /// Resource-level x402 extensions, preserved verbatim.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::discovery_price::deserialize_tolerant_extensions"
    )]
    pub extensions: Option<serde_json::Value>,
}

impl RegisterResourceRequest {
    /// Convert to a DiscoveryResource
    pub fn into_resource(self) -> DiscoveryResource {
        let mut resource =
            DiscoveryResource::new(self.url, self.resource_type, self.description, self.accepts);
        // Same size cap the crawl paths apply. The catalog snapshot is written
        // whole on every import, so one caller's blob is everyone's latency.
        resource.extensions = crate::discovery_price::sanitize_extensions(self.extensions);
        match self.metadata {
            Some(meta) => resource.with_metadata(meta),
            None => resource,
        }
    }
}

/// Query parameters for filtering discovery results.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryFilters {
    /// Filter by category
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,

    /// Filter by network (CAIP-2 format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,

    /// Filter by provider name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,

    /// Filter by tag
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,

    // ========== Meta-Bazaar Filters ==========
    /// Filter by discovery source (self_registered, settlement, crawled, aggregated)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,

    /// Filter by source facilitator (e.g., "coinbase", "ultravioleta")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_facilitator: Option<String>,

    /// Filter by liveness (WS-B): `alive|degraded|auth_gated|quarantined|unknown|unprobeable|any`.
    /// Absent = default visibility (hide quarantined).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,

    /// Filter by curated tier (WS-C): `first_party|vip|verified|listed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,

    /// Search: a keyword or a whole request in plain words. See
    /// `discovery_search` for how it matches and ranks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,

    /// `relevance` | `tier`: how results with `q` are ordered. Absent picks by
    /// the shape of `q` (`discovery_search::SearchQuery::default_sort`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,

    // ========== Router filters ==========
    /// Highest price, in US dollars, of at least one dollar-stablecoin option.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_price_usd: Option<String>,

    /// HTTP method the listing is called with (`GET` when it declares none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,

    /// Whether the listing declares its request in `extensions.bazaar`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_input_schema: Option<bool>,

    /// `api` | `content`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,

    /// Hosts to leave out, each with its subdomains (comma-separated lists).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_host: Option<Vec<String>>,
}

impl DiscoveryFilters {
    pub fn is_empty(&self) -> bool {
        self.category.is_none()
            && self.network.is_none()
            && self.provider.is_none()
            && self.tag.is_none()
            && self.source.is_none()
            && self.source_facilitator.is_none()
            && self.health.is_none()
            && self.tier.is_none()
            && self.q.is_none()
            && self.sort.is_none()
            && self.max_price_usd.is_none()
            && self.method.is_none()
            && self.has_input_schema.is_none()
            && self.kind.is_none()
            && self.exclude_host.is_none()
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caip2::Caip2NetworkId;

    /// An adopted part is named by a JSON Pointer and removed by the same one,
    /// whatever its keys hold: `/` and `~` are escaped, never path separators.
    #[test]
    fn an_adopted_part_is_removed_by_its_own_pointer_and_nothing_else() {
        let path = ["bazaar".to_string(), "a/b~c".to_string()];
        let pointer = json_pointer(&path);
        assert_eq!(pointer, "/bazaar/a~1b~0c");
        let mut map = serde_json::json!({
            "bazaar": { "a/b~c": 1, "a": { "b~c": 2 }, "kept": 3 }
        })
        .as_object()
        .unwrap()
        .clone();
        remove_pointer(&mut map, &pointer);
        assert_eq!(
            serde_json::Value::Object(map),
            serde_json::json!({ "bazaar": { "a": { "b~c": 2 }, "kept": 3 } })
        );
    }

    #[test]
    fn test_resource_info_creation() {
        let resource = ResourceInfo::new(
            Url::parse("https://api.example.com/data").unwrap(),
            "Premium data".to_string(),
            "application/json".to_string(),
        );

        assert_eq!(resource.url.as_str(), "https://api.example.com/data");
        assert_eq!(resource.description, "Premium data");
        assert_eq!(resource.mime_type, "application/json");
    }

    #[test]
    fn test_resource_info_serde() {
        let resource = ResourceInfo::new(
            Url::parse("https://api.example.com/data").unwrap(),
            "Premium data".to_string(),
            "application/json".to_string(),
        );

        let json = serde_json::to_string(&resource).unwrap();
        let parsed: ResourceInfo = serde_json::from_str(&json).unwrap();

        assert_eq!(resource, parsed);
    }

    #[test]
    fn test_payment_requirements_v2_serde() {
        let json = r#"{
            "scheme": "exact",
            "network": "eip155:8453",
            "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "amount": "1000000",
            "payTo": "0x1234567890123456789012345678901234567890",
            "maxTimeoutSeconds": 300
        }"#;

        let reqs: PaymentRequirementsV2 = serde_json::from_str(json).unwrap();
        assert_eq!(reqs.scheme, Scheme::Exact);
        assert_eq!(reqs.network.to_string(), "eip155:8453");
        assert_eq!(reqs.max_timeout_seconds, 300);
    }

    #[test]
    fn test_payment_payload_envelope_version_detection() {
        // Test that envelope correctly wraps v1 and v2 payloads
        // and can determine their version

        // V1: Direct PaymentPayload
        let v1_payload = PaymentPayload {
            x402_version: X402Version::V1,
            scheme: Scheme::Exact,
            network: Network::Base,
            payload: ExactPaymentPayload::Evm(crate::types::ExactEvmPayload {
                signature: crate::types::EvmSignature(vec![0u8; 65]),
                authorization: crate::types::ExactEvmPayloadAuthorization {
                    from: "0x1234567890123456789012345678901234567890"
                        .parse()
                        .unwrap(),
                    to: "0x1234567890123456789012345678901234567890"
                        .parse()
                        .unwrap(),
                    value: TokenAmount::from(1000000u64),
                    valid_after: crate::timestamp::UnixTimestamp(0),
                    valid_before: crate::timestamp::UnixTimestamp(2000000000),
                    nonce: crate::types::HexEncodedNonce([0u8; 32]),
                },
            }),
        };

        let envelope_v1 = PaymentPayloadEnvelope::V1(v1_payload);
        assert!(matches!(envelope_v1.version(), X402Version::V1));

        // V2: PaymentPayloadV2
        let resource = ResourceInfo::new(
            Url::parse("https://example.com").unwrap(),
            "test".to_string(),
            "application/json".to_string(),
        );
        let requirements = PaymentRequirementsV2 {
            scheme: Scheme::Exact,
            network: Caip2NetworkId::eip155(8453),
            asset: MixedAddress::Evm(
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
            ),
            amount: TokenAmount::from(1000000u64),
            pay_to: MixedAddress::Evm(
                "0x1234567890123456789012345678901234567890"
                    .parse()
                    .unwrap(),
            ),
            max_timeout_seconds: 300,
            extra: None,
        };
        let v2_payload = PaymentPayloadV2::new(
            resource,
            requirements,
            ExactPaymentPayload::Evm(crate::types::ExactEvmPayload {
                signature: crate::types::EvmSignature(vec![0u8; 65]),
                authorization: crate::types::ExactEvmPayloadAuthorization {
                    from: "0x1234567890123456789012345678901234567890"
                        .parse()
                        .unwrap(),
                    to: "0x1234567890123456789012345678901234567890"
                        .parse()
                        .unwrap(),
                    value: TokenAmount::from(1000000u64),
                    valid_after: crate::timestamp::UnixTimestamp(0),
                    valid_before: crate::timestamp::UnixTimestamp(2000000000),
                    nonce: crate::types::HexEncodedNonce([0u8; 32]),
                },
            }),
        );

        let envelope_v2 = PaymentPayloadEnvelope::V2(v2_payload);
        assert!(matches!(envelope_v2.version(), X402Version::V2));
    }

    #[test]
    fn test_supported_payment_kinds_response_v2_new() {
        let networks = vec![Network::Base, Network::Solana];
        let mut facilitator_addresses = HashMap::new();
        facilitator_addresses.insert(
            Namespace::Eip155,
            vec![MixedAddress::Evm(
                "0x1234567890123456789012345678901234567890"
                    .parse()
                    .unwrap(),
            )],
        );

        let response = SupportedPaymentKindsResponseV2::new(&networks, &facilitator_addresses);

        // Should have 4 entries: 2 v1 + 2 v2
        assert_eq!(response.kinds.len(), 4);

        // Check v1 entries exist
        let v1_networks: Vec<_> = response
            .kinds
            .iter()
            .filter(|k| k.x402_version == 1)
            .map(|k| k.network.as_str())
            .collect();
        assert!(v1_networks.contains(&"base"));
        assert!(v1_networks.contains(&"solana"));

        // Check v2 entries exist (CAIP-2 format)
        let v2_networks: Vec<_> = response
            .kinds
            .iter()
            .filter(|k| k.x402_version == 2)
            .map(|k| k.network.as_str())
            .collect();
        assert!(v2_networks.contains(&"eip155:8453"));
        assert!(v2_networks.iter().any(|n| n.starts_with("solana:")));

        // Check signers
        assert!(response.signers.contains_key("eip155:*"));
    }

    #[test]
    fn test_facilitator_error_reason_v2_from_v1() {
        let v1_error = FacilitatorErrorReason::InsufficientFunds;
        let v2_error: FacilitatorErrorReasonV2 = v1_error.into();
        assert!(matches!(
            v2_error,
            FacilitatorErrorReasonV2::InsufficientFunds
        ));

        let v1_error = FacilitatorErrorReason::FreeForm("test error".to_string());
        let v2_error: FacilitatorErrorReasonV2 = v1_error.into();
        assert!(matches!(v2_error, FacilitatorErrorReasonV2::FreeForm(msg) if msg == "test error"));
    }

    fn bare_listing(description: &str) -> DiscoveryResource {
        DiscoveryResource::new(
            Url::parse("https://api.example.com/x").unwrap(),
            "http".to_string(),
            description.to_string(),
            Vec::new(),
        )
    }

    #[test]
    fn descriptive_gaps_are_filled_and_nothing_present_is_replaced() {
        let mut donor = bare_listing("the donor's text");
        donor.extensions =
            Some(serde_json::json!({ "bazaar": { "info": { "input": { "method": "GET" } } } }));
        donor.metadata = Some(DiscoveryMetadata {
            upstream: None,
            category: Some("finance".to_string()),
            provider: Some("Donor".to_string()),
            tags: vec!["quotes".to_string()],
        });

        // Whitespace is a gap; an extensions blob without `bazaar` is a gap in
        // that slot only; empty tags are a gap. The declared category and
        // provider are never filled: they are this record's seller's own.
        let mut held = bare_listing("  ");
        held.extensions = Some(serde_json::json!({ "builder-code": { "code": "abc" } }));
        held.metadata = Some(DiscoveryMetadata::default());
        assert!(held.fill_descriptive_gaps_from(&donor));
        assert_eq!(held.description, "the donor's text");
        let ext = held.extensions.as_ref().unwrap();
        assert_eq!(ext["builder-code"]["code"], "abc");
        assert_eq!(ext["bazaar"]["info"]["input"]["method"], "GET");
        assert!(held.has_input_schema());
        let meta = held.metadata.as_ref().unwrap();
        assert_eq!(meta.tags, vec!["quotes".to_string()]);
        assert_eq!(
            meta.category, None,
            "a category nobody declared for this copy"
        );
        assert_eq!(meta.provider, None);

        // Without a metadata block at all, the tags still land, alone.
        let mut bare = bare_listing("text");
        assert!(bare.fill_descriptive_gaps_from(&donor));
        let meta = bare.metadata.as_ref().unwrap();
        assert_eq!(
            (meta.category.as_deref(), meta.tags.len()),
            (None, 1),
            "only the tags"
        );

        // A second pass has nothing left to take.
        assert!(!held.fill_descriptive_gaps_from(&donor));

        // Present values are never replaced, whoever the donor is.
        let mut own = bare_listing("its own words");
        own.extensions = Some(serde_json::json!({ "bazaar": { "info": { "output": {} } } }));
        own.metadata = Some(DiscoveryMetadata {
            upstream: None,
            category: Some("crypto".to_string()),
            provider: Some("Own".to_string()),
            tags: vec!["mine".to_string()],
        });
        let before = own.clone();
        assert!(!own.fill_descriptive_gaps_from(&donor));
        assert_eq!(own.description, before.description);
        assert_eq!(own.extensions, before.extensions);
        assert_eq!(own.metadata, before.metadata);
    }

    #[test]
    fn a_donor_with_nothing_to_give_changes_nothing() {
        let mut held = bare_listing("");
        let mut empty_donor = bare_listing("   ");
        empty_donor.metadata = Some(DiscoveryMetadata {
            upstream: None,
            category: Some(" ".to_string()),
            provider: None,
            tags: Vec::new(),
        });
        empty_donor.extensions = Some(serde_json::json!({ "bazaar": null }));
        assert!(!held.fill_descriptive_gaps_from(&empty_donor));
        assert_eq!(held.metadata, None, "no empty block is invented");
        assert_eq!(held.extensions, None);

        // An extensions value that is not an object is left alone rather than
        // discarded to make room.
        let mut odd = bare_listing("text");
        odd.extensions = Some(serde_json::json!("opaque"));
        let donor = {
            let mut d = bare_listing("x");
            d.extensions = Some(serde_json::json!({ "bazaar": { "info": {} } }));
            d
        };
        assert!(!odd.fill_descriptive_gaps_from(&donor));
        assert_eq!(odd.extensions, Some(serde_json::json!("opaque")));
    }

    #[test]
    fn an_input_schema_is_declared_by_info_or_by_the_json_schema() {
        let with = |ext: serde_json::Value| {
            let mut r = bare_listing("x");
            r.extensions = Some(ext);
            r.has_input_schema()
        };
        assert!(with(
            serde_json::json!({ "bazaar": { "info": { "input": { "method": "GET" } } } })
        ));
        assert!(with(serde_json::json!({
            "bazaar": { "schema": { "properties": { "input": { "type": "object" } } } }
        })));
        assert!(!with(
            serde_json::json!({ "bazaar": { "info": { "input": {} } } })
        ));
        assert!(!with(
            serde_json::json!({ "bazaar": { "info": { "output": { "a": 1 } } } })
        ));
        assert!(!with(
            serde_json::json!({ "bazaar": { "info": { "input": "GET" } } })
        ));
        assert!(!with(
            serde_json::json!({ "other": { "info": { "input": { "method": "GET" } } } })
        ));
        assert!(!bare_listing("x").has_input_schema());
    }
}

/// The upstream v2 body: `paymentRequirements` from the seller next to the
/// buyer's `paymentPayload.accepted`.
#[cfg(test)]
mod nested_terms_tests {
    use super::*;
    use serde_json::{json, Value};

    const SELLER: &str = "0x5555555555555555555555555555555555555555";
    const BUYER: &str = "0x1111111111111111111111111111111111111111";
    const OTHER: &str = "0x2222222222222222222222222222222222222222";
    const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const CODE: &str = "accepted_payment_requirements_mismatch";

    fn terms(pay_to: &str, amount: &str) -> Value {
        json!({
            "scheme": "exact",
            "network": "eip155:8453",
            "asset": BASE_USDC,
            "amount": amount,
            "payTo": pay_to,
            "maxTimeoutSeconds": 60,
            "extra": { "name": "USD Coin", "version": "2" },
        })
    }

    /// A body whose authorization pays what `accepted` names.
    fn body(seller: Value, accepted: Value) -> Value {
        json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "resource": {
                    "url": "https://seller.example/item",
                    "description": "one item",
                    "mimeType": "application/json",
                },
                "accepted": accepted.clone(),
                "payload": {
                    "authorization": {
                        "from": BUYER,
                        "to": accepted["payTo"],
                        "value": accepted["amount"],
                        "validAfter": "0",
                        "validBefore": "1900000000",
                        "nonce": format!("0x{}", "ab".repeat(32)),
                    },
                    "signature": format!("0x{}", "11".repeat(65)),
                },
            },
            "paymentRequirements": seller,
        })
    }

    fn parse(body: &Value) -> VerifyRequestEnvelope {
        let envelope: VerifyRequestEnvelope = serde_json::from_value(body.clone()).unwrap();
        assert!(
            matches!(envelope, VerifyRequestEnvelope::X402rNested(_)),
            "the upstream v2 body is read as the nested shape"
        );
        envelope
    }

    /// The seller asks 1 USDC to its own address; the buyer's copy names 1
    /// unit to an address of the buyer's, and the authorization pays that.
    #[test]
    fn a_buyer_copy_naming_its_own_terms_is_refused() {
        let body = body(terms(SELLER, "1000000"), terms(BUYER, "1"));
        let refusal = match parse(&body).to_v1() {
            Ok(request) => panic!(
                "converted against the buyer's terms: payTo {} amount {}",
                request.payment_requirements.pay_to,
                request.payment_requirements.max_amount_required
            ),
            Err(e) => e.to_string(),
        };
        assert!(refusal.contains(CODE), "{refusal}");
        assert!(refusal.contains("paymentRequirements.amount"), "{refusal}");
    }

    /// Each term that decides what is paid, alone, is enough to refuse.
    #[test]
    fn every_payment_term_is_held_to_the_seller() {
        let cases = [
            ("scheme", json!("upto")),
            ("network", json!("eip155:84532")),
            ("asset", json!(OTHER)),
            ("amount", json!("999999")),
            ("payTo", json!(BUYER)),
        ];
        for (field, buyer_value) in cases {
            let mut accepted = terms(SELLER, "1000000");
            accepted[field] = buyer_value;
            let body = body(terms(SELLER, "1000000"), accepted);
            let refusal = match parse(&body).to_v1() {
                Ok(_) => panic!("{field}: a buyer's {field} was accepted"),
                Err(e) => e.to_string(),
            };
            assert!(refusal.contains(CODE), "{field}: {refusal}");
            assert!(
                refusal.contains(&format!("paymentPayload.accepted.{field} ")),
                "{field}: the refusal names the field: {refusal}"
            );
        }
    }

    /// Spelling is not a term: letter case of an address, and what neither
    /// term compares (`maxTimeoutSeconds`, `extra`, keys of the buyer's own).
    /// What is checked is the seller's object, whole.
    #[test]
    fn copies_that_agree_on_the_terms_pass_with_the_seller_requirements() {
        let seller = terms(SELLER, "1000000");
        let mut accepted = terms(&SELLER.to_lowercase(), "1000000");
        accepted["asset"] = json!(BASE_USDC.to_lowercase());
        accepted["maxTimeoutSeconds"] = json!(300);
        accepted.as_object_mut().unwrap().remove("extra");
        accepted["maxAmountRequired"] = json!("1000000");
        accepted["description"] = json!("echoed from the 402");
        let request = parse(&body(seller.clone(), accepted)).to_v1().unwrap();
        let r = &request.payment_requirements;
        assert_eq!(r.pay_to.to_string(), SELLER);
        assert_eq!(r.asset.to_string(), BASE_USDC);
        assert_eq!(r.max_amount_required, TokenAmount::from(1_000_000u64));
        assert_eq!(r.network, Network::Base);
        assert_eq!(r.max_timeout_seconds, 60, "the seller's timeout");
        assert_eq!(r.extra, Some(seller["extra"].clone()), "the seller's extra");
        assert_eq!(request.payment_payload.network, Network::Base);
    }

    /// The common case: the seller forwards the buyer's copy unchanged.
    #[test]
    fn identical_copies_pass() {
        let request = parse(&body(terms(SELLER, "1000000"), terms(SELLER, "1000000")))
            .to_v1()
            .unwrap();
        assert_eq!(request.payment_requirements.pay_to.to_string(), SELLER);
        assert_eq!(
            request.payment_requirements.max_amount_required,
            TokenAmount::from(1_000_000u64)
        );
    }
}

/// [`SpecV2Request`]: which bodies it claims, and that it claims nothing a
/// variant after it read before.
#[cfg(test)]
mod spec_v2_request_tests {
    use super::*;
    use serde_json::{json, Value};

    const STELLAR_PAYLOAD: &str =
        include_str!("../tests/fixtures/x402-spec/stellar_exact_payment_payload.json");
    const STELLAR_REQUIREMENTS: &str =
        include_str!("../tests/fixtures/x402-spec/stellar_exact_payment_requirements.json");

    fn stellar_payload() -> Value {
        serde_json::from_str(STELLAR_PAYLOAD).unwrap()
    }

    fn stellar_requirements() -> Value {
        serde_json::from_str(STELLAR_REQUIREMENTS).unwrap()
    }

    /// The spec's request: payload and requirements, nothing else.
    fn spec_body(payload: Value) -> Value {
        json!({"x402Version": 2, "paymentPayload": payload, "paymentRequirements": stellar_requirements()})
    }

    fn envelope(body: Value) -> VerifyRequestEnvelope {
        serde_json::from_value(body).expect("a body some variant reads")
    }

    #[test]
    fn the_spec_stellar_body_is_claimed_with_the_sellers_terms() {
        let request = match envelope(spec_body(stellar_payload())) {
            VerifyRequestEnvelope::SpecV2(request) => request.to_v1().unwrap(),
            other => panic!("not claimed: {other:?}"),
        };
        assert_eq!(request.x402_version, X402Version::V2);
        assert_eq!(request.payment_payload.network, Network::StellarTestnet);
        assert!(matches!(
            &request.payment_payload.payload,
            ExactPaymentPayload::StellarTransaction(p)
                if Some(p.transaction.as_str()) == stellar_payload()["payload"]["transaction"].as_str()
        ));
        let terms = stellar_requirements();
        assert_eq!(
            request.payment_requirements.pay_to.to_string(),
            terms["payTo"].as_str().unwrap()
        );
        assert_eq!(
            request.payment_requirements.max_amount_required.to_string(),
            terms["amount"].as_str().unwrap()
        );
        assert_eq!(
            request.payment_requirements.resource.as_str(),
            "https://example.com/weather"
        );
        assert_eq!(
            request.payment_requirements.extra,
            Some(json!({"areFeesSponsored": true}))
        );
    }

    #[test]
    fn this_facilitators_v2_shape_with_the_spec_payload_is_claimed_too() {
        let payload = stellar_payload();
        let body = json!({
            "x402Version": 2,
            "paymentPayload": payload,
            "resource": payload["resource"],
            "accepted": payload["accepted"],
        });
        assert!(matches!(envelope(body), VerifyRequestEnvelope::SpecV2(_)));
    }

    #[test]
    fn a_body_without_resource_still_converts() {
        let mut payload = stellar_payload();
        payload.as_object_mut().unwrap().remove("resource");
        let VerifyRequestEnvelope::SpecV2(request) = envelope(spec_body(payload)) else {
            panic!("not claimed");
        };
        assert!(request.to_v1().is_ok());
    }

    #[test]
    fn a_buyer_copy_that_names_other_terms_is_refused() {
        let mut payload = stellar_payload();
        payload["accepted"]["payTo"] =
            json!("GCHPGXJT2WFFRFCA5TV4G4E3PMMXLNIDUH27PKDYA4QJ2XGYZWGFZNHB");
        let VerifyRequestEnvelope::SpecV2(request) = envelope(spec_body(payload)) else {
            panic!("not claimed");
        };
        assert!(matches!(
            request.to_v1(),
            Err(NetworkParseError::RequirementsMismatch(PaymentTerm::PayTo))
        ));
    }

    #[test]
    fn a_third_copy_of_the_terms_is_held_to_them_too() {
        let payload = stellar_payload();
        let mut outer = payload["accepted"].clone();
        outer["amount"] = json!("1");
        let mut body = spec_body(payload);
        body["accepted"] = outer;
        let VerifyRequestEnvelope::SpecV2(request) = envelope(body) else {
            panic!("not claimed");
        };
        assert!(matches!(
            request.to_v1(),
            Err(NetworkParseError::RequirementsMismatch(PaymentTerm::Amount))
        ));
    }

    /// This facilitator's v2 request around `payload`: what the variants
    /// after the spec one read.
    fn v2_body(payload: &Value) -> Value {
        let mut payload = payload.clone();
        let resource = json!({"url": "https://example.com/r", "description": "", "mimeType": ""});
        if payload.get("resource").is_none() {
            payload["resource"] = resource;
        }
        json!({
            "x402Version": 2,
            "paymentPayload": payload,
            "resource": payload["resource"],
            "accepted": payload["accepted"],
        })
    }

    /// The payload a body reads as when the `V2` variant claims it.
    fn read_as_v2(body: Value) -> ExactPaymentPayload {
        match envelope(body) {
            VerifyRequestEnvelope::V2(request) => request.payment_payload.payload,
            other => panic!("not read by the V2 variant as before: {other:?}"),
        }
    }

    /// Bodies the spec variant must leave alone: each is still read by the
    /// variant that read it before, as the payload it was read as.
    #[test]
    fn bodies_that_are_not_the_spec_payload_are_left_to_the_other_variants() {
        // A key beside `transaction`: the Solana payload, as before.
        let mut extra_key = stellar_payload();
        extra_key["payload"]["memo"] = json!("x");
        assert!(matches!(
            read_as_v2(v2_body(&extra_key)),
            ExactPaymentPayload::Solana(_)
        ));

        // x402 v1 inside the payload.
        let mut v1 = stellar_payload();
        v1["x402Version"] = json!(1);
        assert!(matches!(
            read_as_v2(v2_body(&v1)),
            ExactPaymentPayload::Solana(_)
        ));

        // `{"transaction"}` on Solana is Solana's payload.
        let mut solana = stellar_payload();
        solana["accepted"]["network"] = json!("solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp");
        solana["accepted"]["asset"] = json!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
        solana["accepted"]["payTo"] = json!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
        assert!(matches!(
            read_as_v2(v2_body(&solana)),
            ExactPaymentPayload::Solana(_)
        ));
    }

    /// The outer `x402Version`, when present, must say 2 as well.
    #[test]
    fn a_spec_body_whose_outer_version_is_not_2_is_not_claimed() {
        let mut body = spec_body(stellar_payload());
        body["x402Version"] = json!(1);
        assert!(
            serde_json::from_value::<VerifyRequestEnvelope>(body.clone())
                .map_or(true, |e| !matches!(e, VerifyRequestEnvelope::SpecV2(_)))
        );
        body["x402Version"] = json!(2);
        assert!(matches!(envelope(body), VerifyRequestEnvelope::SpecV2(_)));
    }

    /// The payload this facilitator defined for Stellar, in its v2 shape,
    /// reads exactly as before.
    #[test]
    fn the_entry_only_stellar_payload_is_read_as_before() {
        let mut payload = stellar_payload();
        payload["payload"] = json!({
            "from": "GBHEGW3KWOY2OFH767EDALFGCUTBOEVBDQMCKU4APMDLQNBW5QV3W3KO",
            "to": "GBHEGW3KWOY2OFH767EDALFGCUTBOEVBDQMCKU4APMDLQNBW5QV3W3KO",
            "amount": "10000000",
            "tokenContract": "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA",
            "authorizationEntryXdr": "AAAA",
            "nonce": 1,
            "signatureExpirationLedger": 2,
        });
        let body = json!({
            "x402Version": 2,
            "paymentPayload": payload,
            "resource": payload["resource"],
            "accepted": payload["accepted"],
        });
        match envelope(body) {
            VerifyRequestEnvelope::V2(request) => assert!(matches!(
                request.payment_payload.payload,
                ExactPaymentPayload::Stellar(_)
            )),
            other => panic!("the entry-only payload changed variant: {other:?}"),
        }
    }

    #[cfg(feature = "sui")]
    #[test]
    fn the_spec_sui_payload_is_claimed_and_the_declared_one_is_not() {
        let payload = |inner: Value| {
            json!({
                "x402Version": 2,
                "accepted": {
                    "scheme": "exact",
                    "network": "sui:testnet",
                    "amount": "1000000",
                    // Built, not typed: the pre-commit hook refuses 0x + 64 hex.
                    "asset": format!("0x{}::usdc::USDC", "cd".repeat(32)),
                    "payTo": format!("0x{}", "ab".repeat(32)),
                    "maxTimeoutSeconds": 60,
                },
                "payload": inner,
            })
        };
        let body = |p: Value| json!({"x402Version": 2, "paymentPayload": p, "paymentRequirements": p["accepted"]});

        let spec = body(payload(json!({"signature": "c2ln", "transaction": "dHg="})));
        let VerifyRequestEnvelope::SpecV2(request) = envelope(spec) else {
            panic!("not claimed");
        };
        let request = request.to_v1().unwrap();
        assert_eq!(request.payment_payload.network, Network::SuiTestnet);
        assert!(matches!(
            &request.payment_payload.payload,
            ExactPaymentPayload::SuiTransaction(p) if p.signature == "c2ln" && p.transaction == "dHg="
        ));

        // Only the transaction, or a signature that is not a string: not the
        // spec's Sui payload, read by the V2 variant as before.
        for inner in [
            json!({"transaction": "dHg="}),
            json!({"signature": 1, "transaction": "dHg="}),
        ] {
            assert!(matches!(
                read_as_v2(v2_body(&payload(inner))),
                ExactPaymentPayload::Solana(_)
            ));
        }

        // The payload this facilitator defined for Sui is its own variant.
        let declared = payload(json!({
            "transactionBytes": "dHg=",
            "senderSignature": "c2ln",
            "from": format!("0x{}", "ab".repeat(32)),
            "to": format!("0x{}", "ab".repeat(32)),
            "amount": "1000000",
            "coinObjectId": format!("0x{}", "11".repeat(32)),
        }));
        assert!(matches!(
            read_as_v2(v2_body(&declared)),
            ExactPaymentPayload::Sui(_)
        ));
    }

    /// The x402 Foundation EVM `exact` request whose asset moves through
    /// Permit2 (CAUD on Polygon), built here with test values.
    fn permit2_spec_body() -> Value {
        let caud = "0xB1EF313E3119e13f827E14D7c90E03180ac828ed";
        let terms = json!({
            "scheme": "exact", "network": "eip155:137",
            "asset": "0xB1EF313E3119e13f827E14D7c90E03180ac828ed",
            "amount": "1500000", "payTo": "0x2222222222222222222222222222222222222222",
            "maxTimeoutSeconds": 120,
            "extra": {"assetTransferMethod": "permit2", "name": "Cloud AUD", "decimals": 8}
        });
        json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "resource": {"url": "https://seller.example/paid", "description": "", "mimeType": "application/json"},
                "accepted": terms,
                "payload": {
                    "signature": format!("0x{}", "11".repeat(65)),
                    "permit2Authorization": {
                        "from": "0x1111111111111111111111111111111111111111",
                        "permitted": {"token": caud, "amount": "1500000"},
                        "spender": "0x402085c248EeA27D92E8b30b2C58ed07f9E20001",
                        "nonce": "115792089237316195423570985008687907853269984665640564039457584007913129639935",
                        "deadline": "1900000000",
                        "witness": {"to": "0x2222222222222222222222222222222222222222", "validAfter": "0"}
                    }
                }
            },
            "paymentRequirements": terms
        })
    }

    /// The spec's Permit2 request is claimed, with the seller's terms and the
    /// largest uint256 nonce read whole.
    #[test]
    fn the_spec_permit2_body_is_claimed_with_the_sellers_terms() {
        let request = match envelope(permit2_spec_body()) {
            VerifyRequestEnvelope::SpecV2(request) => request.to_v1().unwrap(),
            other => panic!("not claimed: {other:?}"),
        };
        assert_eq!(request.payment_payload.network, Network::Polygon);
        let ExactPaymentPayload::EvmPermit2(permit2) = &request.payment_payload.payload else {
            panic!("not read as Permit2: {:?}", request.payment_payload.payload);
        };
        assert_eq!(
            permit2.permit2_authorization.nonce.to_string(),
            "115792089237316195423570985008687907853269984665640564039457584007913129639935"
        );
        assert_eq!(
            request.payment_requirements.pay_to.to_string(),
            "0x2222222222222222222222222222222222222222"
        );
        assert_eq!(
            request.payment_requirements.max_amount_required,
            TokenAmount::from(1_500_000u64)
        );
    }

    /// An EIP-3009 payload in the same envelope, or one carrying both
    /// authorizations, is not claimed here: the variants after read it as
    /// before.
    #[test]
    fn an_eip3009_spec_body_on_evm_is_not_claimed() {
        let authorization = json!({
            "from": "0x1111111111111111111111111111111111111111",
            "to": "0x2222222222222222222222222222222222222222",
            "value": "1500000", "validAfter": "0", "validBefore": "1900000000",
            "nonce": format!("0x{}", "ab".repeat(32))
        });
        let mut eip3009 = permit2_spec_body();
        eip3009["paymentPayload"]["payload"] =
            json!({"signature": format!("0x{}", "11".repeat(65)), "authorization": authorization});
        let mut both = permit2_spec_body();
        both["paymentPayload"]["payload"]["authorization"] = authorization;
        for body in [eip3009, both] {
            assert!(serde_json::from_value::<VerifyRequestEnvelope>(body)
                .map_or(true, |e| !matches!(e, VerifyRequestEnvelope::SpecV2(_))));
        }
    }

    /// The buyer's copy naming another recipient than the seller's terms is
    /// refused, never settled to either.
    #[test]
    fn a_permit2_buyer_copy_naming_another_payee_is_refused() {
        let mut body = permit2_spec_body();
        body["paymentPayload"]["accepted"]["payTo"] =
            json!("0x3333333333333333333333333333333333333333");
        let VerifyRequestEnvelope::SpecV2(request) = envelope(body) else {
            panic!("not claimed");
        };
        assert!(matches!(
            request.to_v1(),
            Err(NetworkParseError::RequirementsMismatch(PaymentTerm::PayTo))
        ));
    }
}
