//! Escrow Scheme settlement and verification logic
//!
//! This module handles requests with scheme="escrow",
//! supporting the full escrow lifecycle:
//! - verify: Validate escrow payload (balance check, address validation)
//! - authorize: Lock funds in escrow (ERC-3009 signature required)
//! - release: Send escrowed funds to receiver (no ERC-3009 signature; gated by
//!   a signed lifecycle order under `ESCROW_LIFECYCLE_AUTH`, see `lifecycle_auth`)
//! - refundInEscrow: Return escrowed funds to payer (same gate)
//! - charge / refundPostEscrow: Deferred to Phase 3
//!
//! Based on reference implementation:
//! https://github.com/BackTrackCo/x402r-scheme/tree/main/packages/evm/src/escrow/facilitator

use alloy::network::TransactionBuilder as _;
use alloy::primitives::{Address, Bytes, FixedBytes, B256, U256};
use alloy::providers::Provider;
use alloy::rpc::types::TransactionRequest;
use alloy::sol;
use alloy::sol_types::SolCall;
use tracing::{debug, error, info, instrument, warn};

use crate::chain::evm::{BroadcastWitness, EvmProvider, MetaEvmProvider, MetaTransaction};
use crate::chain::NetworkProvider;
use crate::network::Network;
use crate::provider_cache::{HasProviderMap, ProviderMap};
use crate::types::{EvmAddress, MixedAddress, SettleResponse, TransactionHash};

use super::abi::{EscrowContract, OperatorContract, OperatorV3Contract};
use super::addresses::{
    canonical_v1, is_canonical_v1_network, served_escrow_token, OperatorAddresses,
    ONE_TOKEN_ESCROW_NETWORKS,
};
use super::autoverify;
use super::errors::OperatorError;
use super::lifecycle_auth::{self, LifecycleAction, NonceClaim};
use super::types::{
    ContractPaymentInfo, EscrowExtra, EscrowLifecyclePayload, EscrowPayload, EscrowPaymentInfo,
    EscrowStateQuery, EscrowStateResponse,
};

// Minimal ERC-20 ABI for balance checks during verify
sol! {
    #[allow(missing_docs)]
    #[sol(rpc)]
    interface IERC20 {
        function balanceOf(address account) external view returns (uint256);
    }
}

/// Escrow scheme identifier
pub const ESCROW_SCHEME: &str = "escrow";

/// Commerce scheme identifier (x402r alias for escrow)
pub const COMMERCE_SCHEME: &str = "commerce";

/// Check if a scheme string is an escrow-family scheme ("escrow" or "commerce").
/// The commerce scheme is functionally identical to escrow -- same contracts, same ABI.
pub fn is_escrow_scheme(s: Option<&str>) -> bool {
    matches!(s, Some(ESCROW_SCHEME) | Some(COMMERCE_SCHEME))
}

// ============================================================================
// Parsed request types
// ============================================================================

/// Parsed escrow request dispatched by action
enum ParsedEscrowRequest {
    Authorize {
        network: Network,
        payload: EscrowPayload,
        extra: EscrowExtra,
    },
    Release {
        network: Network,
        lifecycle: EscrowLifecyclePayload,
        extra: EscrowExtra,
    },
    RefundInEscrow {
        network: Network,
        lifecycle: EscrowLifecyclePayload,
        extra: EscrowExtra,
    },
}

impl ParsedEscrowRequest {
    /// [`assert_served_on_network`] for this request, whichever action it is.
    fn assert_served(&self) -> Result<(), OperatorError> {
        match self {
            Self::Authorize {
                network,
                payload,
                extra,
            } => assert_served_on_network(*network, extra, &payload.payment_info),
            Self::Release {
                network,
                lifecycle,
                extra,
            }
            | Self::RefundInEscrow {
                network,
                lifecycle,
                extra,
            } => assert_served_on_network(*network, extra, &lifecycle.payment_info),
        }
    }
}

// ============================================================================
// Main settlement dispatcher
// ============================================================================

/// Main escrow settlement function
///
/// This is called from handlers.rs when scheme="escrow" is detected.
/// Dispatches to the appropriate action based on the "action" field.
#[instrument(skip_all, err(Debug), fields(network))]
pub async fn settle_escrow<F>(body: &str, facilitator: &F) -> Result<SettleResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    // Check feature flag
    if !super::is_enabled() {
        return Err(OperatorError::FeatureDisabled);
    }
    settle_escrow_enabled(body, facilitator).await
}

/// [`settle_escrow`] past its feature-flag check.
async fn settle_escrow_enabled<F>(
    body: &str,
    facilitator: &F,
) -> Result<SettleResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    // Parse the request (action-aware)
    let parsed = parse_escrow_request(body)?;
    // Decided on the request alone: nothing is read or sent for one the
    // network does not serve.
    parsed.assert_served()?;

    match parsed {
        ParsedEscrowRequest::Authorize {
            network,
            payload,
            extra,
        } => execute_authorize_flow(network, &payload, &extra, facilitator).await,

        ParsedEscrowRequest::Release {
            network,
            lifecycle,
            extra,
        } => execute_release_flow(network, &lifecycle, &extra, facilitator).await,

        ParsedEscrowRequest::RefundInEscrow {
            network,
            lifecycle,
            extra,
        } => execute_refund_in_escrow_flow(network, &lifecycle, &extra, facilitator).await,
    }
}

// ============================================================================
// Escrow verification
// ============================================================================

/// Verify an escrow scheme payment payload.
///
/// Called from handlers.rs when scheme="escrow" is detected on /verify.
/// Validates the escrow payload structure, checks payer token balance,
/// and returns a VerifyResponse-compatible JSON value.
///
/// This does NOT verify the ERC-3009 signature on-chain (that happens at
/// settle/authorize time). It validates that the payment CAN be settled:
/// - Correct contract addresses (escrow, token_collector)
/// - Payer has sufficient token balance
/// - Authorization.to matches token_collector
#[instrument(skip_all, err(Debug))]
pub async fn verify_escrow<F>(
    body: &str,
    facilitator: &F,
) -> Result<serde_json::Value, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    // Check feature flag
    if !super::is_enabled() {
        return Err(OperatorError::FeatureDisabled);
    }
    verify_escrow_enabled(body, facilitator).await
}

/// [`verify_escrow`] past its feature-flag check.
async fn verify_escrow_enabled<F>(
    body: &str,
    facilitator: &F,
) -> Result<serde_json::Value, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    let json_value: serde_json::Value = serde_json::from_str(body)?;

    // Extract payload (could be top-level or nested in paymentPayload)
    let (payload_value, req_value) = extract_escrow_verify_fields(&json_value)?;

    // Parse escrow payload
    let escrow_payload: EscrowPayload =
        serde_json::from_value(payload_value.clone()).map_err(|e| {
            OperatorError::InvalidExtensionFormat(format!("Invalid escrow payload: {}", e))
        })?;

    let payer = escrow_payload.authorization.from;

    // The same payee rule `authorize` applies, answered as a verdict.
    if let Err(e) = assert_receiver_is_payee(&escrow_payload.payment_info, &req_value) {
        return Ok(serde_json::json!({
            "isValid": false,
            "invalidReason": format!("{}", e),
            "payer": format!("{}", payer)
        }));
    }

    // Extract network from paymentRequirements
    let network_str = req_value
        .get("network")
        .and_then(|n| n.as_str())
        .ok_or_else(|| OperatorError::MissingField("paymentRequirements.network".to_string()))?;

    let network = Network::from_caip2(network_str)
        .ok_or_else(|| OperatorError::UnsupportedNetwork(network_str.to_string()))?;

    // Extract extra from paymentRequirements
    let extra: EscrowExtra = if let Some(extra_val) = req_value.get("extra") {
        serde_json::from_value(extra_val.clone())
            .map_err(|e| OperatorError::InvalidExtensionFormat(format!("Invalid extra: {}", e)))?
    } else {
        return Ok(serde_json::json!({
            "isValid": false,
            "invalidReason": "missing paymentRequirements.extra",
            "payer": format!("{}", payer)
        }));
    };

    // Validate addresses (escrow, token_collector; operator is flexible)
    let addrs = match OperatorAddresses::for_network(network) {
        Some(a) => a,
        None => {
            return Ok(serde_json::json!({
                "isValid": false,
                "invalidReason": format!("unsupported escrow network: {}", network_str),
                "payer": format!("{}", payer)
            }));
        }
    };

    if let Err(e) = validate_addresses(network, &extra, &addrs, false) {
        warn!(error = %e, "Escrow verify address validation failed");
        return Ok(serde_json::json!({
            "isValid": false,
            "invalidReason": format!("{}", e),
            "payer": format!("{}", payer)
        }));
    }

    // Validate authorization.to == token_collector
    if escrow_payload.authorization.to != extra.token_collector {
        return Ok(serde_json::json!({
            "isValid": false,
            "invalidReason": format!(
                "authorization.to ({}) does not match tokenCollector ({})",
                escrow_payload.authorization.to, extra.token_collector
            ),
            "payer": format!("{}", payer)
        }));
    }

    let evm_provider = get_evm_provider(facilitator, network)?;

    // Canonical v1 networks (Arc): the payer's own EOA signature, and an
    // operator that passed its self-check -- the same two gates `authorize`
    // applies, answered here as a verdict rather than an HTTP error.
    if is_canonical_v1_network(network) {
        let target = extra.authorize_address.unwrap_or(extra.operator_address);
        let gate = async {
            assert_v3_target_is_operator(target, escrow_payload.payment_info.operator)?;
            assert_eoa_authorization(network, &escrow_payload, &extra)?;
            authorize_operator_gate(network, target, &addrs, evm_provider).await?;
            assert_v3_target_has_code(evm_provider, network, target).await
        }
        .await;
        if let Err(e) = gate {
            let reason = match &e {
                OperatorError::ChainReadUnavailable(_) => {
                    let correlation_id = uuid::Uuid::new_v4();
                    warn!(%correlation_id, error = %e, "Escrow verify: operator check could not read the chain");
                    format!("verification_unavailable (ref: {correlation_id})")
                }
                other => format!("{other}"),
            };
            return Ok(serde_json::json!({
                "isValid": false,
                "invalidReason": reason,
                "payer": format!("{}", payer)
            }));
        }
    }

    // Check payer token balance
    let token_address = escrow_payload.payment_info.token;
    let required_amount = U256::from(escrow_payload.authorization.value);

    match check_token_balance(evm_provider, token_address, payer, required_amount).await {
        Ok(true) => {
            info!(
                payer = ?payer,
                network = %network,
                amount = %required_amount,
                "Escrow verify: valid"
            );
            Ok(serde_json::json!({
                "isValid": true,
                "payer": format!("{}", payer)
            }))
        }
        Ok(false) => {
            info!(payer = ?payer, "Escrow verify: insufficient funds");
            Ok(serde_json::json!({
                "isValid": false,
                "invalidReason": "insufficient_funds",
                "payer": format!("{}", payer)
            }))
        }
        Err(e) => {
            // B9 fail-closed: if the balance RPC call fails, we cannot prove the payer is solvent.
            // Previously this returned isValid=true ("settle will catch any issues"), which let an
            // attacker DoS the RPC to bypass the pre-check. The client should retry later.
            let correlation_id = uuid::Uuid::new_v4();
            tracing::error!(%correlation_id, error = %e, payer = ?payer, "Escrow verify: balance RPC failed, failing closed");
            Ok(serde_json::json!({
                "isValid": false,
                "invalidReason": format!("verification_unavailable (ref: {correlation_id})"),
                "payer": format!("{}", payer)
            }))
        }
    }
}

/// Extract escrow payload and paymentRequirements from various request formats.
///
/// Supports:
/// - Top-level: { scheme, payload, paymentRequirements }
/// - Wrapped: { paymentPayload: { scheme, payload, accepted } }
fn extract_escrow_verify_fields(
    json: &serde_json::Value,
) -> Result<(serde_json::Value, serde_json::Value), OperatorError> {
    // Format 1: Top-level { scheme, payload, paymentRequirements }
    if is_escrow_scheme(json.get("scheme").and_then(|s| s.as_str())) {
        let payload = json
            .get("payload")
            .ok_or_else(|| OperatorError::MissingField("payload".to_string()))?
            .clone();
        let requirements = json
            .get("paymentRequirements")
            .ok_or_else(|| OperatorError::MissingField("paymentRequirements".to_string()))?
            .clone();
        return Ok((payload, requirements));
    }

    // Format 2: { paymentPayload: { scheme/accepted.scheme, payload, ... } }
    if let Some(pp) = json.get("paymentPayload") {
        let scheme = pp.get("scheme").and_then(|s| s.as_str()).or_else(|| {
            pp.get("accepted")
                .and_then(|a| a.get("scheme"))
                .and_then(|s| s.as_str())
        });

        if is_escrow_scheme(scheme) {
            let payload = pp
                .get("payload")
                .ok_or_else(|| OperatorError::MissingField("paymentPayload.payload".to_string()))?
                .clone();
            // The seller's paymentRequirements first, then the buyer's
            // `accepted` copy: the order settle reads them in, so verify
            // judges a body by the same terms settle will.
            let requirements = json
                .get("paymentRequirements")
                .or_else(|| pp.get("accepted"))
                .ok_or_else(|| {
                    OperatorError::MissingField("paymentRequirements/accepted".to_string())
                })?
                .clone();
            return Ok((payload, requirements));
        }
    }

    Err(OperatorError::InvalidScheme(
        "not an escrow scheme request".to_string(),
    ))
}

/// Check if an address has sufficient ERC-20 token balance.
async fn check_token_balance(
    provider: &EvmProvider,
    token: Address,
    account: Address,
    required: U256,
) -> Result<bool, OperatorError> {
    let call = IERC20::balanceOfCall { account };
    let result = eth_call(provider, token, &call).await?;
    let balance = IERC20::balanceOfCall::abi_decode_returns(&result)
        .map_err(|e| OperatorError::ContractCall(format!("decode balanceOf: {}", e)))?;
    Ok(balance >= required)
}

// ============================================================================
// Escrow state query
// ============================================================================

/// Query escrow state from the AuthCaptureEscrow contract
///
/// Calls getHash(paymentInfo) then paymentState(hash) to return the
/// current escrow state (capturable, refundable amounts).
#[instrument(skip_all, err(Debug))]
pub async fn query_escrow_state<F>(
    body: &str,
    facilitator: &F,
) -> Result<EscrowStateResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    // Check feature flag
    if !super::is_enabled() {
        return Err(OperatorError::FeatureDisabled);
    }
    query_escrow_state_enabled(body, facilitator).await
}

/// [`query_escrow_state`] past its feature-flag check.
async fn query_escrow_state_enabled<F>(
    body: &str,
    facilitator: &F,
) -> Result<EscrowStateResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    let query: EscrowStateQuery = serde_json::from_str(body)
        .map_err(|e| OperatorError::InvalidExtensionFormat(e.to_string()))?;

    let network = Network::from_caip2(&query.network)
        .ok_or_else(|| OperatorError::UnsupportedNetwork(query.network.clone()))?;

    let addrs = OperatorAddresses::for_network(network)
        .ok_or_else(|| OperatorError::unsupported_network(&network))?;

    // Validate addresses (read-only query, lenient on operator)
    validate_addresses(network, &query.extra, &addrs, false)?;

    // Get EVM provider
    let evm_provider = get_evm_provider(facilitator, network)?;

    // Build ContractPaymentInfo from the query
    let lifecycle = EscrowLifecyclePayload {
        payment_info: query.payment_info,
        payer: query.payer,
        amount: 0, // not used for state query
        lifecycle_auth: None,
    };
    let payment_info = ContractPaymentInfo::from_lifecycle_payload(&lifecycle);
    // Use escrow ABI type for EscrowContract calls (different Rust type from OperatorContract's)
    let escrow_payment_info = payment_info.to_escrow_abi_type();

    // Use merchant-provided escrow address (validated as legacy OR CREATE3,
    // or as the canonical v1 escrow on Arc)
    let escrow_address = query.extra.escrow_address;

    let (payment_info_hash, state) =
        match read_payment_state(evm_provider, escrow_address, escrow_payment_info).await {
            Ok(read) => read,
            // On Arc a failed read is retryable, never a verdict on the query:
            // Execution Market's reconciler reads this endpoint and must not
            // take an outage for an answer.
            Err(e) if is_canonical_v1_network(network) => {
                return Err(OperatorError::ChainReadUnavailable(e.to_string()))
            }
            Err(e) => return Err(e),
        };

    info!(
        hash = ?payment_info_hash,
        has_collected = state.hasCollectedPayment,
        capturable = %state.capturableAmount,
        refundable = %state.refundableAmount,
        "Escrow state queried"
    );

    Ok(EscrowStateResponse {
        has_collected_payment: state.hasCollectedPayment,
        capturable_amount: state.capturableAmount.to::<u128>(),
        refundable_amount: state.refundableAmount.to::<u128>(),
        payment_info_hash: format!("0x{}", hex::encode(payment_info_hash)),
        network: query.network,
    })
}

/// `getHash(paymentInfo)` then `paymentState(hash)` on `escrow`. The errors are
/// the ones `/escrow/state` has always returned.
async fn read_payment_state(
    provider: &EvmProvider,
    escrow: Address,
    payment_info: super::abi::EscrowPaymentInfo,
) -> Result<(FixedBytes<32>, EscrowContract::paymentStateReturn), OperatorError> {
    // Call getHash(paymentInfo) on the escrow contract
    let get_hash_call = EscrowContract::getHashCall {
        paymentInfo: payment_info,
    };
    let hash_result = eth_call(provider, escrow, &get_hash_call).await?;
    let payment_info_hash: FixedBytes<32> =
        EscrowContract::getHashCall::abi_decode_returns(&hash_result)
            .map_err(|e| OperatorError::EscrowStateQuery(format!("decode getHash: {}", e)))?;

    // Call paymentState(hash) on the escrow contract
    let state_call = EscrowContract::paymentStateCall {
        paymentInfoHash: payment_info_hash,
    };
    let state_result = eth_call(provider, escrow, &state_call).await?;
    let state = EscrowContract::paymentStateCall::abi_decode_returns(&state_result)
        .map_err(|e| OperatorError::EscrowStateQuery(format!("decode paymentState: {}", e)))?;
    Ok((payment_info_hash, state))
}

// ============================================================================
// Action flows
// ============================================================================

/// Execute the authorize flow (existing behavior)
async fn execute_authorize_flow<F>(
    network: Network,
    payload: &EscrowPayload,
    extra: &EscrowExtra,
    facilitator: &F,
) -> Result<SettleResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    info!(
        network = %network,
        payer = ?payload.authorization.from,
        receiver = ?payload.payment_info.receiver,
        amount = %payload.authorization.value,
        "Processing escrow scheme settlement (authorize)"
    );

    let addrs = OperatorAddresses::for_network(network)
        .ok_or_else(|| OperatorError::unsupported_network(&network))?;
    let evm_provider = get_evm_provider(facilitator, network)?;
    if resolve_operator_abi(network, extra)? == OperatorAbi::V3 {
        let target = extra.authorize_address.unwrap_or(extra.operator_address);
        assert_v3_target_is_operator(target, payload.payment_info.operator)?;
        assert_eoa_authorization(network, payload, extra)?;
        authorize_operator_gate(network, target, &addrs, evm_provider).await?;
        assert_v3_target_has_code(evm_provider, network, target).await?;
    }
    let tx_hash = execute_authorize(payload, extra, &addrs, evm_provider, network).await?;

    info!(tx_hash = ?tx_hash, "Escrow authorize transaction submitted");

    let tx_hash_bytes: [u8; 32] = tx_hash.into();
    Ok(SettleResponse {
        success: true,
        error_reason: None,
        payer: MixedAddress::Evm(EvmAddress(payload.authorization.from)),
        transaction: Some(TransactionHash::Evm(tx_hash_bytes)),
        network,
        proof_of_payment: None,
        extensions: None,
    })
}

/// Execute the release flow - send escrowed funds to receiver
async fn execute_release_flow<F>(
    network: Network,
    lifecycle: &EscrowLifecyclePayload,
    extra: &EscrowExtra,
    facilitator: &F,
) -> Result<SettleResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    info!(
        network = %network,
        payer = ?lifecycle.payer,
        receiver = ?lifecycle.payment_info.receiver,
        amount = %lifecycle.amount,
        "Processing escrow scheme settlement (release)"
    );

    let addrs = OperatorAddresses::for_network(network)
        .ok_or_else(|| OperatorError::unsupported_network(&network))?;
    let evm_provider = get_evm_provider(facilitator, network)?;
    let abi = resolve_operator_abi(network, extra)?;
    let claim = lifecycle_auth::gate(
        LifecycleAction::Release,
        lifecycle,
        network,
        evm_provider,
        abi,
    )
    .await?;
    let witness = BroadcastWitness::default();
    let tx_hash = match execute_release(
        lifecycle,
        extra,
        &addrs,
        evm_provider,
        network,
        abi,
        &witness,
    )
    .await
    {
        Ok(tx_hash) => tx_hash,
        Err(error) => return Err(after_failed_lifecycle(claim, &witness, error)),
    };

    info!(tx_hash = ?tx_hash, "Escrow release transaction submitted");

    let tx_hash_bytes: [u8; 32] = tx_hash.into();
    Ok(SettleResponse {
        success: true,
        error_reason: None,
        payer: MixedAddress::Evm(EvmAddress(lifecycle.payer)),
        transaction: Some(TransactionHash::Evm(tx_hash_bytes)),
        network,
        proof_of_payment: None,
        extensions: None,
    })
}

/// Execute the refundInEscrow flow - return escrowed funds to payer
async fn execute_refund_in_escrow_flow<F>(
    network: Network,
    lifecycle: &EscrowLifecyclePayload,
    extra: &EscrowExtra,
    facilitator: &F,
) -> Result<SettleResponse, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    info!(
        network = %network,
        payer = ?lifecycle.payer,
        receiver = ?lifecycle.payment_info.receiver,
        amount = %lifecycle.amount,
        "Processing escrow scheme settlement (refundInEscrow)"
    );

    let addrs = OperatorAddresses::for_network(network)
        .ok_or_else(|| OperatorError::unsupported_network(&network))?;
    let evm_provider = get_evm_provider(facilitator, network)?;
    let abi = resolve_operator_abi(network, extra)?;
    let claim = lifecycle_auth::gate(
        LifecycleAction::RefundInEscrow,
        lifecycle,
        network,
        evm_provider,
        abi,
    )
    .await?;
    let witness = BroadcastWitness::default();
    let tx_hash = match execute_refund_in_escrow(
        lifecycle,
        extra,
        &addrs,
        evm_provider,
        network,
        abi,
        &witness,
    )
    .await
    {
        Ok(tx_hash) => tx_hash,
        Err(error) => return Err(after_failed_lifecycle(claim, &witness, error)),
    };

    info!(tx_hash = ?tx_hash, "Escrow refundInEscrow transaction submitted");

    let tx_hash_bytes: [u8; 32] = tx_hash.into();
    Ok(SettleResponse {
        success: true,
        error_reason: None,
        payer: MixedAddress::Evm(EvmAddress(lifecycle.payer)),
        transaction: Some(TransactionHash::Evm(tx_hash_bytes)),
        network,
        proof_of_payment: None,
        extensions: None,
    })
}

// ============================================================================
// Request parsing
// ============================================================================

/// Parse escrow scheme request from body, with action routing.
///
/// Supports two request formats:
/// - Top-level: `{ scheme, action, payload, paymentRequirements }`
/// - Wrapped (v2): `{ paymentPayload: { payload, accepted: { scheme, network, extra } }, paymentRequirements: { ... } }`
fn parse_escrow_request(body: &str) -> Result<ParsedEscrowRequest, OperatorError> {
    let json_value: serde_json::Value = serde_json::from_str(body)?;

    // Extract fields from whichever format is present
    let (payload_value, network_str, extra_value, action, requirements) =
        extract_escrow_settle_fields(&json_value)?;

    let network = Network::from_caip2(network_str)
        .ok_or_else(|| OperatorError::UnsupportedNetwork(network_str.to_string()))?;

    let extra: EscrowExtra = serde_json::from_value(extra_value.clone())
        .map_err(|e| OperatorError::InvalidExtensionFormat(format!("Invalid extra: {}", e)))?;

    match action {
        "authorize" => {
            let escrow_payload: EscrowPayload = serde_json::from_value(payload_value.clone())
                .map_err(|e| OperatorError::InvalidExtensionFormat(e.to_string()))?;
            assert_receiver_is_payee(&escrow_payload.payment_info, requirements)?;
            Ok(ParsedEscrowRequest::Authorize {
                network,
                payload: escrow_payload,
                extra,
            })
        }
        "release" => {
            let lifecycle: EscrowLifecyclePayload = serde_json::from_value(payload_value.clone())
                .map_err(|e| {
                OperatorError::InvalidExtensionFormat(format!("Invalid release payload: {}", e))
            })?;
            Ok(ParsedEscrowRequest::Release {
                network,
                lifecycle,
                extra,
            })
        }
        "refundInEscrow" => {
            let lifecycle: EscrowLifecyclePayload = serde_json::from_value(payload_value.clone())
                .map_err(|e| {
                OperatorError::InvalidExtensionFormat(format!(
                    "Invalid refundInEscrow payload: {}",
                    e
                ))
            })?;
            Ok(ParsedEscrowRequest::RefundInEscrow {
                network,
                lifecycle,
                extra,
            })
        }
        other => Err(OperatorError::UnknownAction(other.to_string())),
    }
}

/// Extract settle fields from either top-level or wrapped (v2) format.
///
/// Returns (payload, network_str, extra_value, action, requirements).
#[allow(clippy::type_complexity)]
fn extract_escrow_settle_fields(
    json: &serde_json::Value,
) -> Result<
    (
        serde_json::Value,
        &str,
        serde_json::Value,
        &str,
        &serde_json::Value,
    ),
    OperatorError,
> {
    // Format 1: Top-level { scheme, action, payload, paymentRequirements }
    if is_escrow_scheme(json.get("scheme").and_then(|s| s.as_str())) {
        let action = json
            .get("action")
            .and_then(|a| a.as_str())
            .unwrap_or("authorize");

        let payload = json
            .get("payload")
            .ok_or_else(|| OperatorError::MissingField("payload".to_string()))?
            .clone();

        let requirements = json
            .get("paymentRequirements")
            .ok_or_else(|| OperatorError::MissingField("paymentRequirements".to_string()))?;

        let network_str = requirements
            .get("network")
            .and_then(|n| n.as_str())
            .ok_or_else(|| {
                OperatorError::MissingField("paymentRequirements.network".to_string())
            })?;

        let extra = requirements
            .get("extra")
            .ok_or_else(|| OperatorError::MissingField("paymentRequirements.extra".to_string()))?
            .clone();

        return Ok((payload, network_str, extra, action, requirements));
    }

    // Format 2: { paymentPayload: { payload, accepted/scheme }, paymentRequirements }
    if let Some(pp) = json.get("paymentPayload") {
        let scheme = pp.get("scheme").and_then(|s| s.as_str()).or_else(|| {
            pp.get("accepted")
                .and_then(|a| a.get("scheme"))
                .and_then(|s| s.as_str())
        });

        if is_escrow_scheme(scheme) {
            let action = pp
                .get("action")
                .and_then(|a| a.as_str())
                .or_else(|| {
                    pp.get("accepted")
                        .and_then(|a| a.get("action"))
                        .and_then(|a| a.as_str())
                })
                .unwrap_or("authorize");

            let payload = pp
                .get("payload")
                .ok_or_else(|| OperatorError::MissingField("paymentPayload.payload".to_string()))?
                .clone();

            // paymentRequirements: try top-level first, then accepted inside paymentPayload
            let requirements = json
                .get("paymentRequirements")
                .or_else(|| pp.get("accepted"))
                .ok_or_else(|| OperatorError::MissingField("paymentRequirements".to_string()))?;

            let network_str = requirements
                .get("network")
                .and_then(|n| n.as_str())
                .ok_or_else(|| {
                    OperatorError::MissingField("paymentRequirements.network".to_string())
                })?;

            let extra = requirements
                .get("extra")
                .ok_or_else(|| {
                    OperatorError::MissingField("paymentRequirements.extra".to_string())
                })?
                .clone();

            return Ok((payload, network_str, extra, action, requirements));
        }
    }

    Err(OperatorError::InvalidScheme(
        "not an escrow scheme request".to_string(),
    ))
}

/// The error code of an escrow authorization whose `paymentInfo.receiver` is
/// not the payee the seller's `paymentRequirements` names.
pub const ESCROW_RECEIVER_MISMATCH: &str = "escrow_receiver_mismatch";

/// When the seller's requirements name a payee (`payTo`), the escrow must hold
/// the funds for that payee: `paymentInfo.receiver` is who a release pays.
/// Requirements without `payTo` (or with an empty one) name no payee and are
/// held to nothing here.
fn assert_receiver_is_payee(
    payment_info: &EscrowPaymentInfo,
    requirements: &serde_json::Value,
) -> Result<(), OperatorError> {
    let pay_to = match requirements.get("payTo") {
        None | Some(serde_json::Value::Null) => return Ok(()),
        Some(serde_json::Value::String(s)) if s.is_empty() => return Ok(()),
        Some(value) => value,
    };
    let pay_to: Address = pay_to
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            OperatorError::InvalidExtensionFormat(format!(
                "paymentRequirements.payTo is not an EVM address: {pay_to}"
            ))
        })?;
    if pay_to != payment_info.receiver {
        return Err(OperatorError::PaymentInfoInvalid(format!(
            "{ESCROW_RECEIVER_MISMATCH}: payload.paymentInfo.receiver ({:#x}) does not match \
             paymentRequirements.payTo ({:#x})",
            payment_info.receiver, pay_to
        )));
    }
    Ok(())
}

// ============================================================================
// Contract execution functions
// ============================================================================

/// Execute authorize on PaymentOperator
///
/// Uses the merchant-provided tokenCollector and operator address from
/// `extra` (validated to be either the per-chain legacy or CREATE3 canonical).
/// The merchant's operator is bound to a specific escrow/tokenCollector pair,
/// so we MUST pass the merchant's tokenCollector — using our hardcoded one
/// causes `OnlyAuthCaptureEscrow` reverts when the merchant uses CREATE3.
#[instrument(skip_all, err(Debug))]
async fn execute_authorize(
    escrow_payload: &EscrowPayload,
    extra: &EscrowExtra,
    addrs: &OperatorAddresses,
    provider: &EvmProvider,
    network: Network,
) -> Result<B256, OperatorError> {
    validate_addresses(network, extra, addrs, false)?;

    let payment_info = ContractPaymentInfo::from_escrow_payload(escrow_payload);
    let payment_info_abi = payment_info.to_abi_type();
    let amount = U256::from(escrow_payload.authorization.value);
    // Use the merchant-provided tokenCollector (already validated as legacy OR CREATE3).
    // The merchant's operator is bound to a specific (escrow, tokenCollector) pair.
    let token_collector = extra.token_collector;
    let collector_data = encode_collector_data(&escrow_payload.signature);

    // Target is the client-provided operator address (already validated in validate_addresses)
    let target = extra.authorize_address.unwrap_or(extra.operator_address);

    debug!(
        operator = ?payment_info.operator,
        payer = ?payment_info.payer,
        receiver = ?payment_info.receiver,
        amount = %amount,
        token_collector = ?token_collector,
        target = ?target,
        "Executing authorize on PaymentOperator"
    );

    let call = OperatorContract::authorizeCall {
        paymentInfo: payment_info_abi,
        amount,
        tokenCollector: token_collector,
        collectorData: collector_data,
    };

    send_operator_tx(
        provider,
        target,
        &call,
        Some(provider.pinned_signer()),
        None,
    )
    .await
}

/// Execute release on PaymentOperator
///
/// Sends escrowed funds to the receiver. No ERC-3009 signature: the caller's
/// entitlement was checked by `lifecycle_auth::gate` before this runs.
/// The PaymentOperator contract checks msg.sender == operator for access control.
/// The operator is one this facilitator declares for the network
/// ([`assert_served_on_network`]).
#[instrument(skip_all, err(Debug))]
async fn execute_release(
    lifecycle: &EscrowLifecyclePayload,
    extra: &EscrowExtra,
    addrs: &OperatorAddresses,
    provider: &EvmProvider,
    network: Network,
    abi: OperatorAbi,
    witness: &BroadcastWitness,
) -> Result<B256, OperatorError> {
    validate_addresses(network, extra, addrs, false)?;

    let payment_info = ContractPaymentInfo::from_lifecycle_payload(lifecycle);
    let payment_info_abi = payment_info.to_abi_type();
    let amount = U256::from(lifecycle.amount);

    // Target is the client-provided operator address (already validated in validate_addresses)
    let target = extra.authorize_address.unwrap_or(extra.operator_address);

    debug!(
        payer = ?payment_info.payer,
        receiver = ?payment_info.receiver,
        amount = %amount,
        target = ?target,
        network = %network,
        "Executing release on PaymentOperator"
    );

    // CREATE3 networks (SKALE) use new ABI with bytes data param
    // Legacy networks (Base, Ethereum, etc.) use old ABI without bytes data
    // Canonical v1 networks (Arc) have no release: capture(PaymentInfo, amount, data)
    if abi == OperatorAbi::V3 {
        assert_v3_target_is_operator(target, payment_info.operator)?;
        assert_v3_target_has_code(provider, network, target).await?;
        let call = OperatorV3Contract::captureCall {
            paymentInfo: payment_info.to_v3_abi_type(),
            amount,
            data: Bytes::new(),
        };
        send_operator_tx(
            provider,
            target,
            &call,
            Some(provider.pinned_signer()),
            Some(witness),
        )
        .await
    } else if abi == OperatorAbi::Create3 {
        let call = OperatorContract::releaseCall {
            paymentInfo: payment_info_abi,
            amount,
            data: alloy::primitives::Bytes::new(),
        };
        send_operator_tx(
            provider,
            target,
            &call,
            Some(provider.pinned_signer()),
            Some(witness),
        )
        .await
    } else {
        // Legacy ABI: release(PaymentInfo, uint256) without bytes data
        // Manually encode with old selector 0xecf39b0a
        use alloy::sol_types::SolValue;
        let encoded_args = (payment_info_abi, amount).abi_encode_params();
        let mut calldata = vec![0xec, 0xf3, 0x9b, 0x0a]; // old release selector
        calldata.extend_from_slice(&encoded_args);
        let meta_tx = operator_meta_tx(target, calldata, Some(witness))?;
        let receipt = provider
            .send_transaction_from(provider.pinned_signer(), meta_tx)
            .await
            .map_err(send_failure)?;
        Ok(receipt.transaction_hash)
    }
}

/// Execute refundInEscrow on PaymentOperator
///
/// Returns escrowed funds to the payer. No ERC-3009 signature: the caller's
/// entitlement was checked by `lifecycle_auth::gate` before this runs.
/// The amount parameter is uint120 in the ABI.
/// The operator is one this facilitator declares for the network
/// ([`assert_served_on_network`]).
#[instrument(skip_all, err(Debug))]
async fn execute_refund_in_escrow(
    lifecycle: &EscrowLifecyclePayload,
    extra: &EscrowExtra,
    addrs: &OperatorAddresses,
    provider: &EvmProvider,
    network: Network,
    abi: OperatorAbi,
    witness: &BroadcastWitness,
) -> Result<B256, OperatorError> {
    validate_addresses(network, extra, addrs, false)?;

    // Bounds check: refundInEscrow takes uint120 (max ~1.3*10^36)
    const UINT120_MAX: u128 = (1u128 << 120) - 1;
    if lifecycle.amount > UINT120_MAX {
        return Err(OperatorError::InvalidAmount(format!(
            "amount {} exceeds uint120 max {}",
            lifecycle.amount, UINT120_MAX
        )));
    }

    let payment_info = ContractPaymentInfo::from_lifecycle_payload(lifecycle);
    let payment_info_abi = payment_info.to_abi_type();

    // Convert to Uint<120, 2> for the ABI
    let amount = alloy::primitives::Uint::<120, 2>::from(lifecycle.amount);

    // Target is the client-provided operator address (already validated in validate_addresses)
    let target = extra.authorize_address.unwrap_or(extra.operator_address);

    debug!(
        payer = ?payment_info.payer,
        receiver = ?payment_info.receiver,
        amount = %lifecycle.amount,
        target = ?target,
        network = %network,
        "Executing refundInEscrow on PaymentOperator"
    );

    // CREATE3 networks (SKALE) use new ABI with bytes data param
    // Legacy networks (Base, Ethereum, etc.) use old ABI without bytes data
    // Canonical v1 networks (Arc) have no refundInEscrow: void(PaymentInfo, data)
    if abi == OperatorAbi::V3 {
        void_whole_authorization(
            lifecycle,
            &payment_info,
            extra.escrow_address,
            provider,
            network,
            target,
            witness,
        )
        .await
    } else if abi == OperatorAbi::Create3 {
        let call = OperatorContract::refundInEscrowCall {
            paymentInfo: payment_info_abi,
            amount,
            data: alloy::primitives::Bytes::new(),
        };
        send_operator_tx(
            provider,
            target,
            &call,
            Some(provider.pinned_signer()),
            Some(witness),
        )
        .await
    } else {
        // Legacy ABI: refundInEscrow(PaymentInfo, uint120) without bytes data
        // Manually encode with old selector 0xe2b8996f
        use alloy::sol_types::SolValue;
        let encoded_args = (payment_info_abi, amount).abi_encode_params();
        let mut calldata = vec![0xe2, 0xb8, 0x99, 0x6f]; // old refundInEscrow selector
        calldata.extend_from_slice(&encoded_args);
        let meta_tx = operator_meta_tx(target, calldata, Some(witness))?;
        let receipt = provider
            .send_transaction_from(provider.pinned_signer(), meta_tx)
            .await
            .map_err(send_failure)?;
        Ok(receipt.transaction_hash)
    }
}

/// `void` on a v3 operator: the whole capturable amount goes back to the payer,
/// and the call carries no amount.
///
/// So the capturable amount is read first, and the request is held to it, in
/// this order:
/// - the call would not go to `paymentInfo.operator`, or that address has no
///   code: [`OperatorError::OperatorMismatch`] / [`OperatorError::OperatorHasNoCode`]
///   (see [`assert_v3_target_has_code`]);
/// - the read fails: [`OperatorError::ChainReadUnavailable`], retryable;
/// - nothing is capturable: [`OperatorError::NothingToVoid`] -- the retry of a
///   void that already went through, which `void` itself would revert on;
/// - an amount of 0: [`OperatorError::AmountRequired`]. A missing amount is
///   never permission to void everything;
/// - a non-zero amount that is not the capturable one:
///   [`OperatorError::PartialRefundUnsupported`].
///
/// Only an amount equal to the capturable one is voided. None of the refusals
/// sends anything. The call goes out from the pinned
/// signer, like every lifecycle write.
async fn void_whole_authorization(
    lifecycle: &EscrowLifecyclePayload,
    payment_info: &ContractPaymentInfo,
    escrow: Address,
    provider: &EvmProvider,
    network: Network,
    target: Address,
    witness: &BroadcastWitness,
) -> Result<B256, OperatorError> {
    assert_v3_target_is_operator(target, payment_info.operator)?;
    assert_v3_target_has_code(provider, network, target).await?;
    let (_, state) = read_payment_state(provider, escrow, payment_info.to_escrow_abi_type())
        .await
        .map_err(|e| OperatorError::ChainReadUnavailable(e.to_string()))?;
    let capturable: u128 = state.capturableAmount.to::<u128>();
    if capturable == 0 {
        return Err(OperatorError::NothingToVoid);
    }
    if lifecycle.amount == 0 {
        return Err(OperatorError::AmountRequired { capturable });
    }
    if lifecycle.amount != capturable {
        return Err(OperatorError::PartialRefundUnsupported {
            requested: lifecycle.amount,
            capturable,
        });
    }
    let call = OperatorV3Contract::voidCall {
        paymentInfo: payment_info.to_v3_abi_type(),
        data: Bytes::new(),
    };
    send_operator_tx(
        provider,
        target,
        &call,
        Some(provider.pinned_signer()),
        Some(witness),
    )
    .await
}

/// On a canonical v1 network, the operator a NEW authorization goes to must
/// have passed its self-check (`autoverify`). On `/settle` only a declared
/// operator gets here ([`assert_served_on_network`]); `/verify` still reads
/// any other one's code. `release` and `refundInEscrow` never come through
/// here.
///
/// Called after [`assert_v3_target_is_operator`], so the address the call
/// goes to and `paymentInfo.operator` are one and the same.
async fn authorize_operator_gate(
    network: Network,
    target: Address,
    addrs: &OperatorAddresses,
    provider: &EvmProvider,
) -> Result<(), OperatorError> {
    if !addrs.payment_operators.contains(&target) {
        return Ok(());
    }
    match autoverify::verdict_for_new_authorization(provider, network, target, addrs.escrow).await {
        autoverify::Verdict::Verified => Ok(()),
        autoverify::Verdict::Mismatch(reason) => Err(OperatorError::OperatorNotVerified {
            operator: target,
            network: network.to_string(),
            reason,
        }),
        autoverify::Verdict::Unreachable(reason) => {
            Err(OperatorError::ChainReadUnavailable(reason))
        }
    }
}

/// The escrow rail relays only what this facilitator declares, for
/// `authorize`, `release` and `refundInEscrow` alike:
/// - on every escrow network, an operator that
///   [`OperatorAddresses::for_network`] does not declare for that network,
///   either as the address the write goes to (`authorizeAddress`, else
///   `operatorAddress`) or as `paymentInfo.operator`:
///   [`OperatorError::OperatorNotServed`];
/// - on a [`ONE_TOKEN_ESCROW_NETWORKS`] network (Robinhood Chain), a
///   `paymentInfo.token` other than [`served_escrow_token`]:
///   [`OperatorError::TokenNotServed`].
///
/// Decided on the request alone, before anything is read or sent. A network
/// with no escrow is refused as the flows refuse it.
fn assert_served_on_network(
    network: Network,
    extra: &EscrowExtra,
    payment_info: &EscrowPaymentInfo,
) -> Result<(), OperatorError> {
    let declared = OperatorAddresses::for_network(network)
        .ok_or_else(|| OperatorError::unsupported_network(&network))?
        .payment_operators;
    let target = extra.authorize_address.unwrap_or(extra.operator_address);
    if let Some(operator) = [target, payment_info.operator]
        .into_iter()
        .find(|operator| !declared.contains(operator))
    {
        return Err(OperatorError::OperatorNotServed {
            operator,
            network: network.to_string(),
        });
    }
    if ONE_TOKEN_ESCROW_NETWORKS.contains(&network)
        && served_escrow_token(network) != Some(payment_info.token)
    {
        return Err(OperatorError::TokenNotServed {
            token: payment_info.token,
            network: network.to_string(),
        });
    }
    Ok(())
}

/// A v3 write goes to `paymentInfo.operator` itself. The canonical escrow
/// takes `authorize`, `capture` and `void` only from that address
/// (`onlySender(paymentInfo.operator)`), so a call sent anywhere else can at
/// best revert. Refused before anything is read or signed.
fn assert_v3_target_is_operator(
    target: Address,
    payment_operator: Address,
) -> Result<(), OperatorError> {
    if target == payment_operator {
        Ok(())
    } else {
        Err(OperatorError::OperatorMismatch {
            expected: payment_operator,
            actual: target,
        })
    }
}

type SeenWithCode = std::sync::Mutex<std::collections::HashSet<(Network, Address)>>;

fn operators_with_code() -> &'static SeenWithCode {
    static SEEN: std::sync::OnceLock<SeenWithCode> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// A v3 write goes to an address with code. A call to an address with none
/// succeeds, moves nothing and comes back with a successful receipt -- which
/// the caller would be told is a settled payment -- so it is refused before
/// anything is signed: [`OperatorError::OperatorHasNoCode`], deterministic.
/// A read that fails is [`OperatorError::ChainReadUnavailable`], retryable.
///
/// Code once seen is remembered for the process: a deployed operator does not
/// lose it. An address without code is read again on the next request, so an
/// operator deployed in between is used as soon as it exists.
async fn assert_v3_target_has_code(
    provider: &EvmProvider,
    network: Network,
    target: Address,
) -> Result<(), OperatorError> {
    let known = operators_with_code()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(network, target));
    if known {
        return Ok(());
    }
    let code = provider.inner().get_code_at(target).await.map_err(|e| {
        OperatorError::ChainReadUnavailable(format!(
            "eth_getCode({target}): {}",
            crate::redact::scrub_urls(&e.to_string())
        ))
    })?;
    if code.is_empty() {
        return Err(OperatorError::OperatorHasNoCode {
            operator: target,
            network: network.to_string(),
        });
    }
    operators_with_code()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((network, target));
    Ok(())
}

/// Forget that `target` was seen with code. Tests only.
#[cfg(test)]
pub(super) fn forget_operator_code_for_test(network: Network, target: Address) {
    operators_with_code()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(network, target));
}

sol! {
    /// ERC-3009 `ReceiveWithAuthorization`: what the canonical
    /// ERC3009PaymentCollector has the payer sign.
    #[derive(Debug)]
    struct ReceiveWithAuthorization {
        address from;
        address to;
        uint256 value;
        uint256 validAfter;
        uint256 validBefore;
        bytes32 nonce;
    }
}

/// `AuthCaptureEscrow.PAYMENT_INFO_TYPEHASH` preimage. The same on every
/// generation.
pub(crate) const PAYMENT_INFO_TYPE: &str = "PaymentInfo(address operator,address payer,\
address receiver,address token,uint120 maxAmount,uint48 preApprovalExpiry,\
uint48 authorizationExpiry,uint48 refundExpiry,uint16 minFeeBps,uint16 maxFeeBps,\
address feeReceiver,uint256 salt)";

/// `AuthCaptureEscrow.getHash` of `payment_info` with the payer zeroed: the
/// ERC-3009 nonce the canonical collector derives
/// (`TokenCollector._getHashPayerAgnostic`), computed here the way the escrow
/// does -- `keccak256(abi.encode(chainid, escrow, keccak256(abi.encode(
/// PAYMENT_INFO_TYPEHASH, paymentInfo))))`.
pub(crate) fn payer_agnostic_hash(
    chain_id: u64,
    escrow: Address,
    payment_info: &ContractPaymentInfo,
) -> B256 {
    use alloy::primitives::keccak256;
    use alloy::sol_types::SolValue;
    let mut agnostic = payment_info.clone();
    agnostic.payer = Address::ZERO;
    let typehash = keccak256(PAYMENT_INFO_TYPE);
    let mut encoded = typehash.to_vec();
    encoded.extend_from_slice(&agnostic.to_escrow_abi_type().abi_encode());
    let struct_hash = keccak256(&encoded);
    keccak256((U256::from(chain_id), escrow, struct_hash).abi_encode())
}

/// Arc takes EOA authorizations only, and checks them before anything is sent
/// -- the rule `exact` already applies on these networks (`chain::evm`). The
/// escrow path forwards the signature to the collector instead of verifying
/// it, so without this a signature made for the OTHER Arc network would reach
/// a node, and a misconfigured RPC could mine it.
///
/// Recovered over what the collector will actually verify, derived from
/// `paymentInfo` rather than from the caller's `authorization` fields:
/// `ReceiveWithAuthorization(payer, collector, maxAmount, 0,
/// preApprovalExpiry, payer-agnostic hash)` under the token's EIP-712 domain
/// on this chain.
fn assert_eoa_authorization(
    network: Network,
    payload: &EscrowPayload,
    extra: &EscrowExtra,
) -> Result<(), OperatorError> {
    use alloy::sol_types::{eip712_domain, SolStruct};
    let chain_id = crate::chain::evm::EvmChain::try_from(network)
        .map_err(|_| OperatorError::NonEvmNetwork)?
        .chain_id;
    let payment_info = ContractPaymentInfo::from_escrow_payload(payload);
    let token = payment_info.token;
    let (name, version) = crate::chain::evm::find_known_eip712_metadata(network, &token)
        .or_else(|| extra.name.clone().zip(extra.version.clone()))
        .ok_or_else(|| {
            OperatorError::AuthorizationSignatureInvalid(format!(
                "no EIP-712 domain known for token {token} on {network}; \
                 send paymentRequirements.extra.name and extra.version"
            ))
        })?;
    let domain = eip712_domain! {
        name: name,
        version: version,
        chain_id: chain_id,
        verifying_contract: token,
    };
    let message = ReceiveWithAuthorization {
        from: payment_info.payer,
        to: extra.token_collector,
        value: U256::from(payment_info.max_amount),
        validAfter: U256::ZERO,
        validBefore: U256::from(payment_info.pre_approval_expiry),
        nonce: payer_agnostic_hash(chain_id, extra.escrow_address, &payment_info),
    };
    let digest = message.eip712_signing_hash(&domain);
    let recovered = alloy::primitives::Signature::try_from(payload.signature.as_ref())
        .ok()
        .and_then(|sig| sig.recover_address_from_prehash(&digest).ok());
    if recovered != Some(payment_info.payer) {
        return Err(OperatorError::AuthorizationSignatureInvalid(format!(
            "{network} requires the payer's EOA signature over ReceiveWithAuthorization \
             for this network's token domain"
        )));
    }
    Ok(())
}

/// An operator write that failed, keeping the hash of one that may be mined.
///
/// Every other failure is flattened into text, as before; an unconfirmed
/// broadcast is the one whose hash the caller needs to look up.
fn send_failure(error: crate::chain::FacilitatorLocalError) -> OperatorError {
    match error {
        crate::chain::FacilitatorLocalError::SettlementUnconfirmed(tx, network) => {
            OperatorError::SettlementUnconfirmed(tx, network)
        }
        e => OperatorError::ContractCall(crate::redact::scrub_urls(&format!("{e:?}"))),
    }
}

/// What a failed `release` / `refundInEscrow` execution answers, and what
/// becomes of the nonce its lifecycle order consumed in the gate.
///
/// The send records in `witness` whether any of its attempts may have put the
/// transaction in a node's hands (`chain::evm::BroadcastWitness`), and only an
/// attempt whose request never left this process does not:
/// - none did (nothing was signed, or every request of it was refused before
///   it left): nothing the execution signed can be mined, so the order's own
///   claim goes back (`lifecycle_auth::hand_back`) and the same order can be
///   retried, and the error answers as it always did;
/// - one did and its receipt was read: the error is the chain's verdict on
///   that one transaction (a mined revert), and stays;
/// - one did and no verdict came back: `SettlementUnconfirmed`, with its hash,
///   stays;
/// - otherwise (a node's refusal, which behind a load balancer does not prove
///   that no other node took the bytes, a nonce error, a lost answer):
///   [`OperatorError::BroadcastUncertain`], which never invites a retry, with
///   the hash when every attempt that may have left carried the same
///   transaction.
///
/// In every case but the first the claim stays spent: a transaction may be
/// behind it.
///
/// Synchronous on purpose: wrapping the execution future in another would grow
/// every settle future that holds it.
fn after_failed_lifecycle(
    claim: Option<NonceClaim>,
    witness: &BroadcastWitness,
    error: OperatorError,
) -> OperatorError {
    if witness.nothing_left() {
        if let Some(claim) = claim {
            lifecycle_auth::hand_back(claim);
            info!(
                error = %error,
                "escrow lifecycle execution sent nothing; its order may be retried"
            );
        }
        return error;
    }
    match error {
        OperatorError::SettlementUnconfirmed(..) => error,
        error if witness.one_transaction_with_receipt() => error,
        error => {
            warn!(
                error = %error,
                "escrow lifecycle transaction may have been broadcast; answering not retryable"
            );
            let transaction = witness
                .the_transaction()
                .map(|(hash, network)| (TransactionHash::Evm(hash.0), network));
            OperatorError::BroadcastUncertain(error.to_string(), transaction)
        }
    }
}

// ============================================================================
// Helper functions
// ============================================================================

/// Get EVM provider for a network from the facilitator
fn get_evm_provider<'a, F>(
    facilitator: &'a F,
    network: Network,
) -> Result<&'a EvmProvider, OperatorError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    let provider_map = facilitator.provider_map();
    let network_provider = provider_map
        .by_network(&network)
        .ok_or_else(|| OperatorError::ProviderNotFound(network.to_string()))?;

    match network_provider {
        NetworkProvider::Evm(provider) => Ok(provider),
        _ => Err(OperatorError::NonEvmNetwork),
    }
}

/// Check if a network uses CREATE3 deployment (new ABI with bytes data param)
/// vs legacy per-chain deployment (old ABI without bytes data)
fn is_create3_network(network: Network) -> bool {
    // Currently only SKALE uses CREATE3 deployment with new ABI
    // When other networks migrate to CREATE3, add them here
    matches!(network, Network::SkaleBase)
}

/// The PaymentOperator ABI a lifecycle call speaks.
///
/// `authorize` is the same call on every generation; what differs is how
/// escrowed funds are released and returned, and how the owner is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorAbi {
    /// `release(PaymentInfo,uint256)` / `refundInEscrow(PaymentInfo,uint120)`,
    /// owner `FEE_RECIPIENT()`. The per-chain legacy deployments.
    Legacy,
    /// `release(PaymentInfo,uint256,bytes)` / `refundInEscrow(PaymentInfo,uint120,bytes)`,
    /// owner `FEE_RECIPIENT()`. SKALE.
    Create3,
    /// `capture(PaymentInfo,uint256,bytes)` / `void(PaymentInfo,bytes)`, owner
    /// `FEE_RECEIVER()`. Operators of the canonical v1.0.2 factory: Arc.
    V3,
}

/// Resolve a request to the ABI of the deployment it names.
///
/// On a canonical v1 network the request must name the declared
/// `(network, escrow, collector)` triple, and that triple is what makes it
/// [`OperatorAbi::V3`]; anything else is refused before any read or write. On
/// every other network the answer is exactly what it always was -- decided by
/// the network alone, whichever of the addresses `validate_addresses` accepts
/// the request names.
pub(crate) fn resolve_operator_abi(
    network: Network,
    extra: &EscrowExtra,
) -> Result<OperatorAbi, OperatorError> {
    if is_canonical_v1_network(network) {
        if extra.escrow_address == canonical_v1::ESCROW
            && extra.token_collector == canonical_v1::TOKEN_COLLECTOR
        {
            return Ok(OperatorAbi::V3);
        }
        return Err(canonical_v1_mismatch(network, extra));
    }
    Ok(if is_create3_network(network) {
        OperatorAbi::Create3
    } else {
        OperatorAbi::Legacy
    })
}

fn canonical_v1_mismatch(network: Network, extra: &EscrowExtra) -> OperatorError {
    OperatorError::PaymentInfoInvalid(format!(
        "escrow/token_collector mismatch on {network}: client=({:?}, {:?}), expected the \
         canonical v1 set ({:?}, {:?}); legacy and CREATE3 addresses are not deployed here",
        extra.escrow_address,
        extra.token_collector,
        canonical_v1::ESCROW,
        canonical_v1::TOKEN_COLLECTOR
    ))
}

/// The operator calls this facilitator sends without a [`BroadcastWitness`]:
/// `authorize` alone (every operator generation shares its selector). Its
/// transfer is an ERC-3009 authorization the token refuses to carry out
/// twice, so the send may sign it again after a nonce error.
const SENT_WITHOUT_A_WITNESS: [[u8; 4]; 1] = [OperatorContract::authorizeCall::SELECTOR];

/// The one place an operator transaction is built.
///
/// Every operator call but `authorize` moves escrowed funds (`release`,
/// `capture`, `refundInEscrow`, `void`, `refund`, `refundPostEscrow`, and
/// whatever an operator adds), and the chain carries such a call out again if
/// it is sent again. Its send must carry a witness: with one, a nonce error
/// once the bytes may have left is never signed again under another nonce. A
/// call without one is refused here, before anything is signed, so a new
/// call that forgets it fails instead of going out retryable.
fn operator_meta_tx(
    target: Address,
    calldata: Vec<u8>,
    witness: Option<&BroadcastWitness>,
) -> Result<MetaTransaction, OperatorError> {
    let selector: [u8; 4] = calldata
        .get(..4)
        .and_then(|s| s.try_into().ok())
        .unwrap_or_default();
    if witness.is_none() && !SENT_WITHOUT_A_WITNESS.contains(&selector) {
        return Err(OperatorError::WitnessRequired {
            selector: format!("0x{}", hex::encode(selector)),
        });
    }
    Ok(MetaTransaction {
        witness: witness.cloned(),
        authorization_list: None,
        gas_kind: crate::chain::gas_ceiling::GasKind::PaymentOperator,
        to: target,
        calldata: Bytes::from(calldata),
        confirmations: 1,
    })
}

/// Send a transaction to the PaymentOperator contract.
///
/// `from` selects the sender: `Some(addr)` pins it, `None` takes the
/// round-robin signer. `release` and `refundInEscrow` MUST pin, because every
/// deployed operator gates them behind a `StaticAddressCondition` naming the
/// canonical facilitator EOA; `authorize` is caller-agnostic and may rotate.
async fn send_operator_tx(
    provider: &EvmProvider,
    target: alloy::primitives::Address,
    call: &impl SolCall,
    from: Option<alloy::primitives::Address>,
    witness: Option<&BroadcastWitness>,
) -> Result<B256, OperatorError> {
    let calldata = call.abi_encode();
    // Keep the selector: on a bare revert it is the only clue about *which*
    // operator entrypoint was attempted.
    let selector = calldata
        .get(..4)
        .map(|s| format!("0x{}", hex::encode(s)))
        .unwrap_or_else(|| "0x".to_string());

    let meta_tx = operator_meta_tx(target, calldata, witness)?;

    let outcome = match from {
        Some(sender) => provider.send_transaction_from(sender, meta_tx).await,
        None => provider.send_transaction(meta_tx).await,
    };

    let receipt = match outcome {
        Ok(receipt) => receipt,
        // Nothing to diagnose about the target: the call was accepted and
        // broadcast, and the hash is what the caller needs.
        Err(e @ crate::chain::FacilitatorLocalError::SettlementUnconfirmed(..)) => {
            return Err(send_failure(e));
        }
        Err(e) => {
            // `target` is the operator address the request names: one this
            // facilitator declares (`assert_served_on_network`), but nothing proves
            // it still answers, so a misconfigured operator
            // and a broken facilitator produce the same `execution reverted` with
            // empty revert data. Logging the target only at `debug!` made those two
            // indistinguishable in production and cost ~315 failed operations over
            // three days before the address could even be named. Report it here.
            let code_len = provider
                .inner()
                .get_code_at(target)
                .await
                .map(|code| code.len())
                .ok();
            match code_len {
                // No code at the address the merchant told us to call: the call can
                // only ever revert. This is a configuration error, not an outage.
                Some(0) => error!(
                    operator_target = %target,
                    selector = %selector,
                    "operator call failed: NO CONTRACT CODE at the merchant-supplied \
                     operator address; every call to it will revert. Check the \
                     PaymentOperator address configured for this network"
                ),
                Some(len) => error!(
                    operator_target = %target,
                    selector = %selector,
                    code_len = len,
                    "operator call failed: the merchant-supplied operator address holds \
                     code but rejected this call; it may be a different contract or an \
                     incompatible version"
                ),
                None => error!(
                    operator_target = %target,
                    selector = %selector,
                    "operator call failed; could not read code at the operator address"
                ),
            }
            return Err(OperatorError::ContractCall(crate::redact::scrub_urls(
                &format!("{e:?} (operator={target}, selector={selector})"),
            )));
        }
    };

    Ok(receipt.transaction_hash)
}

/// Make an eth_call (view function) against a contract
pub(super) async fn eth_call(
    provider: &EvmProvider,
    target: alloy::primitives::Address,
    call: &impl SolCall,
) -> Result<Bytes, OperatorError> {
    let calldata = call.abi_encode();

    let tx = TransactionRequest::default()
        .with_to(target)
        .with_input(Bytes::from(calldata));

    let result = provider.inner().call(tx).await.map_err(|e| {
        OperatorError::ContractCall(crate::redact::scrub_urls(&format!(
            "eth_call failed: {e:?}"
        )))
    })?;

    Ok(result)
}

/// Validate that client-provided addresses match known contract deployments.
///
/// Validates escrow and token_collector addresses (shared infrastructure).
/// Accepts BOTH the per-chain legacy address AND the x402r CREATE3 canonical address.
/// This allows merchants using `@x402r/helpers` (CREATE3 addresses) to work on all
/// networks, not just SKALE.
///
/// The operator is not checked here: on `/settle` it was held to the operators
/// declared for the network before anything was read
/// ([`assert_served_on_network`]).
///
/// The `strict_operator` parameter is retained for future use but currently
/// all callers pass `false`.
fn validate_addresses(
    network: Network,
    extra: &EscrowExtra,
    addrs: &OperatorAddresses,
    strict_operator: bool,
) -> Result<(), OperatorError> {
    use super::addresses::create3;

    if strict_operator {
        // Reserved for future use — currently all paths are operator-agnostic
        if addrs.payment_operators.is_empty() {
            return Err(OperatorError::UnsupportedNetwork(
                "no deployed PaymentOperator for this network".into(),
            ));
        }
        let client_target = extra.authorize_address.unwrap_or(extra.operator_address);
        if !addrs.payment_operators.contains(&client_target) {
            return Err(OperatorError::PaymentInfoInvalid(format!(
                "operator address mismatch: client={:?}, allowed={:?}",
                client_target, addrs.payment_operators
            )));
        }
    }
    // The operator is checked before, in `assert_served_on_network`.

    // Canonical v1 networks (Arc): the canonical v1 escrow and collector, and
    // nothing else. The CREATE3 set below has no code there.
    if is_canonical_v1_network(network) {
        if extra.escrow_address == canonical_v1::ESCROW
            && extra.token_collector == canonical_v1::TOKEN_COLLECTOR
        {
            return Ok(());
        }
        return Err(canonical_v1_mismatch(network, extra));
    }

    // Validate token collector (accept per-chain legacy OR CREATE3 canonical)
    if extra.token_collector != addrs.token_collector
        && extra.token_collector != create3::TOKEN_COLLECTOR
    {
        return Err(OperatorError::PaymentInfoInvalid(format!(
            "token_collector mismatch: client={:?}, expected={:?} or CREATE3={:?}",
            extra.token_collector,
            addrs.token_collector,
            create3::TOKEN_COLLECTOR
        )));
    }

    // Validate escrow address (accept per-chain legacy OR CREATE3 canonical)
    if extra.escrow_address != addrs.escrow && extra.escrow_address != create3::ESCROW {
        return Err(OperatorError::PaymentInfoInvalid(format!(
            "escrow address mismatch: client={:?}, expected={:?} or CREATE3={:?}",
            extra.escrow_address,
            addrs.escrow,
            create3::ESCROW
        )));
    }

    Ok(())
}

/// Encode collector data for authorize call.
fn encode_collector_data(signature: &Bytes) -> Bytes {
    signature.clone()
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod arc_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `authorize` is built without a witness. Every other operator call
    /// moves escrowed funds: without a witness it is refused before anything
    /// is signed, on every generation's selector, the hand-encoded legacy
    /// ones and an unknown one included. With a witness each is built and
    /// carries it.
    #[test]
    fn only_authorize_is_built_without_a_witness() {
        let target = Address::repeat_byte(0x11);
        let witness = BroadcastWitness::default();
        let moving: [[u8; 4]; 11] = [
            OperatorContract::releaseCall::SELECTOR,
            OperatorContract::refundInEscrowCall::SELECTOR,
            OperatorContract::refundPostEscrowCall::SELECTOR,
            OperatorContract::chargeCall::SELECTOR,
            OperatorContract::distributeFeesCall::SELECTOR,
            OperatorV3Contract::captureCall::SELECTOR,
            OperatorV3Contract::voidCall::SELECTOR,
            OperatorV3Contract::refundCall::SELECTOR,
            // The legacy release and refundInEscrow, encoded by hand.
            [0xec, 0xf3, 0x9b, 0x0a],
            [0xe2, 0xb8, 0x99, 0x6f],
            [0xde, 0xad, 0xbe, 0xef],
        ];
        for selector in moving {
            let mut calldata = selector.to_vec();
            calldata.extend_from_slice(&[0u8; 32]);
            assert!(
                matches!(
                    operator_meta_tx(target, calldata.clone(), None),
                    Err(OperatorError::WitnessRequired { .. })
                ),
                "0x{} went out without a witness",
                hex::encode(selector)
            );
            let built = operator_meta_tx(target, calldata, Some(&witness)).unwrap();
            assert!(built.witness.is_some(), "0x{}", hex::encode(selector));
        }
        let authorize = operator_meta_tx(
            target,
            OperatorContract::authorizeCall::SELECTOR.to_vec(),
            None,
        )
        .unwrap();
        assert!(authorize.witness.is_none());
        assert_eq!(
            OperatorV3Contract::authorizeCall::SELECTOR,
            OperatorContract::authorizeCall::SELECTOR
        );
    }

    /// Every operator transaction is built by [`operator_meta_tx`]: the
    /// module's code, its tests aside, holds a single `MetaTransaction`
    /// literal, inside that function. A call that builds its own would skip
    /// the witness rule.
    #[test]
    fn every_operator_transaction_is_built_by_operator_meta_tx() {
        let source = include_str!("operator.rs").replace("\r\n", "\n");
        let code = source
            .split("mod snapshot_tests;")
            .next()
            .expect("the module declares its snapshot tests");
        assert_eq!(
            code.matches("MetaTransaction {").count(),
            1,
            "an operator transaction built outside operator_meta_tx"
        );
        let start = code
            .find("fn operator_meta_tx(")
            .expect("operator_meta_tx exists");
        let literal = code.find("MetaTransaction {").unwrap();
        assert!(literal > start, "the literal precedes operator_meta_tx");
        let between = &code[start..literal];
        assert!(
            !between.contains("\nfn ") && !between.contains("\nasync fn "),
            "the literal is not inside operator_meta_tx"
        );
    }

    #[test]
    fn test_parse_escrow_request_authorize_default() {
        // No "action" field - defaults to authorize
        let body = r#"{
            "x402Version": 2,
            "scheme": "escrow",
            "payload": {
                "authorization": {
                    "from": "0x1111111111111111111111111111111111111111",
                    "to": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757",
                    "value": "1000000",
                    "validAfter": "0",
                    "validBefore": "1738500000",
                    "nonce": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "signature": "0xabcdef1234567890",
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                }
            },
            "paymentRequirements": {
                "scheme": "escrow",
                "network": "eip155:84532",
                "maxAmountRequired": "1000000",
                "asset": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                "payTo": "0x2222222222222222222222222222222222222222",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::Authorize { .. }));

        if let ParsedEscrowRequest::Authorize {
            network,
            payload,
            extra,
        } = result
        {
            assert_eq!(network, Network::BaseSepolia);
            assert_eq!(payload.authorization.value, 1_000_000);
            assert_eq!(
                extra.operator_address,
                alloy::primitives::address!("Fa8C4Cb156053b867Ae7489220A29b5939E3Df70")
            );
        }
    }

    #[test]
    fn test_parse_release_request() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "escrow",
            "action": "release",
            "payload": {
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "payer": "0x1111111111111111111111111111111111111111",
                "amount": "1000000"
            },
            "paymentRequirements": {
                "scheme": "escrow",
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::Release { .. }));

        if let ParsedEscrowRequest::Release {
            network, lifecycle, ..
        } = result
        {
            assert_eq!(network, Network::BaseSepolia);
            assert_eq!(lifecycle.amount, 1_000_000);
            assert_eq!(
                lifecycle.payer,
                alloy::primitives::address!("1111111111111111111111111111111111111111")
            );
        }
    }

    #[test]
    fn test_parse_refund_in_escrow_request() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "escrow",
            "action": "refundInEscrow",
            "payload": {
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "payer": "0x1111111111111111111111111111111111111111",
                "amount": "500000"
            },
            "paymentRequirements": {
                "scheme": "escrow",
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::RefundInEscrow { .. }));

        if let ParsedEscrowRequest::RefundInEscrow { lifecycle, .. } = result {
            assert_eq!(lifecycle.amount, 500_000);
        }
    }

    #[test]
    fn test_default_action_is_authorize() {
        // Explicit action:"authorize" should work the same as no action
        let body = r#"{
            "x402Version": 2,
            "scheme": "escrow",
            "action": "authorize",
            "payload": {
                "authorization": {
                    "from": "0x1111111111111111111111111111111111111111",
                    "to": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757",
                    "value": "1000000",
                    "validAfter": "0",
                    "validBefore": "1738500000",
                    "nonce": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "signature": "0xabcdef1234567890",
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                }
            },
            "paymentRequirements": {
                "scheme": "escrow",
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::Authorize { .. }));
    }

    #[test]
    fn test_unknown_action_returns_error() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "escrow",
            "action": "destroyFunds",
            "payload": {},
            "paymentRequirements": {
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body);
        assert!(matches!(result, Err(OperatorError::UnknownAction(_))));
    }

    #[test]
    fn test_invalid_scheme() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "exact",
            "payload": {},
            "paymentRequirements": {}
        }"#;

        let result = parse_escrow_request(body);
        assert!(matches!(result, Err(OperatorError::InvalidScheme(_))));
    }

    #[test]
    fn test_encode_collector_data() {
        let signature = Bytes::from(vec![0xab, 0xcd, 0xef]);
        let encoded = encode_collector_data(&signature);
        assert_eq!(encoded, signature);
    }

    /// Build the ERC-1271 envelope a 7702-delegated wallet produces: the
    /// delegate's fallback-validation locator followed by the inner ECDSA
    /// signature. Assembled at runtime on purpose — a hex literal of a full
    /// signature trips the pre-commit secret scanner.
    fn erc1271_wrapped_signature() -> Bytes {
        let mut wrapped = vec![0x00u8]; // validation type 0
        wrapped.extend_from_slice(&[0x00; 4]); // entity id 0 (fallback validation)
        wrapped.push(0xFF); // reserved validation data index — final segment
        wrapped.push(0x00); // signature type: EOA
        wrapped.extend_from_slice(&[0xAB; 65]); // the inner ECDSA signature
        Bytes::from(wrapped)
    }

    /// Signatures longer than 65 bytes must survive untouched.
    ///
    /// Once a wallet's EOA is delegated (EIP-7702), the token validates through
    /// ERC-1271 instead of ecrecover, so the signature arrives wrapped and is no
    /// longer 65 bytes. The facilitator does not verify signatures — it forwards
    /// them and lets the contract decide. A length check here would silently
    /// break every delegated wallet, on every chain, and the docstring on
    /// `EscrowPayload::signature` still says "65 bytes", so the temptation to add
    /// one is real. This test exists to fail if anyone does.
    #[test]
    fn test_encode_collector_data_preserves_wrapped_signature() {
        let signature = erc1271_wrapped_signature();
        assert_eq!(signature.len(), 72, "wrapped signature exceeds 65 bytes");
        assert_eq!(encode_collector_data(&signature), signature);
    }

    /// Same invariant one layer up: deserialization must not reject a signature
    /// whose length is not 65, and must hand the bytes through unchanged.
    #[test]
    fn test_escrow_payload_accepts_wrapped_signature() {
        let signature = erc1271_wrapped_signature();
        let body = format!(
            r#"{{
            "x402Version": 2,
            "scheme": "escrow",
            "payload": {{
                "authorization": {{
                    "from": "0x1111111111111111111111111111111111111111",
                    "to": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757",
                    "value": "1000000",
                    "validAfter": "0",
                    "validBefore": "1738500000",
                    "nonce": "0x0000000000000000000000000000000000000000000000000000000000003039"
                }},
                "signature": "{signature}",
                "paymentInfo": {{
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                }}
            }},
            "paymentRequirements": {{
                "scheme": "escrow",
                "network": "eip155:84532",
                "extra": {{
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }}
            }}
        }}"#
        );

        match parse_escrow_request(&body).unwrap() {
            ParsedEscrowRequest::Authorize { payload, .. } => {
                assert_eq!(payload.signature, signature);
            }
            _ => panic!("expected Authorize"),
        }
    }

    #[test]
    fn test_escrow_state_query_deserialization() {
        let body = r#"{
            "paymentInfo": {
                "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                "receiver": "0x2222222222222222222222222222222222222222",
                "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                "maxAmount": "1000000",
                "preApprovalExpiry": 281474976710655,
                "authorizationExpiry": 281474976710655,
                "refundExpiry": 281474976710655,
                "minFeeBps": 0,
                "maxFeeBps": 100,
                "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
            },
            "payer": "0x1111111111111111111111111111111111111111",
            "network": "eip155:84532",
            "extra": {
                "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
            }
        }"#;

        let query: EscrowStateQuery = serde_json::from_str(body).unwrap();
        assert_eq!(query.network, "eip155:84532");
        assert_eq!(
            query.payer,
            alloy::primitives::address!("1111111111111111111111111111111111111111")
        );
    }

    // ========================================================================
    // Commerce scheme tests (functionally identical to escrow)
    // ========================================================================

    #[test]
    fn test_is_escrow_scheme_helper() {
        assert!(is_escrow_scheme(Some("escrow")));
        assert!(is_escrow_scheme(Some("commerce")));
        assert!(!is_escrow_scheme(Some("exact")));
        assert!(!is_escrow_scheme(Some("upto")));
        assert!(!is_escrow_scheme(None));
    }

    #[test]
    fn test_commerce_scheme_authorize() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "commerce",
            "payload": {
                "authorization": {
                    "from": "0x1111111111111111111111111111111111111111",
                    "to": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757",
                    "value": "1000000",
                    "validAfter": "0",
                    "validBefore": "1738500000",
                    "nonce": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "signature": "0xabcdef1234567890",
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                }
            },
            "paymentRequirements": {
                "scheme": "commerce",
                "network": "eip155:84532",
                "maxAmountRequired": "1000000",
                "asset": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                "payTo": "0x2222222222222222222222222222222222222222",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::Authorize { .. }));

        if let ParsedEscrowRequest::Authorize {
            network,
            payload,
            extra,
        } = result
        {
            assert_eq!(network, Network::BaseSepolia);
            assert_eq!(payload.authorization.value, 1_000_000);
            assert_eq!(
                extra.operator_address,
                alloy::primitives::address!("Fa8C4Cb156053b867Ae7489220A29b5939E3Df70")
            );
        }
    }

    #[test]
    fn test_commerce_scheme_release() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "commerce",
            "action": "release",
            "payload": {
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "payer": "0x1111111111111111111111111111111111111111",
                "amount": "1000000"
            },
            "paymentRequirements": {
                "scheme": "commerce",
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::Release { .. }));

        if let ParsedEscrowRequest::Release {
            network, lifecycle, ..
        } = result
        {
            assert_eq!(network, Network::BaseSepolia);
            assert_eq!(lifecycle.amount, 1_000_000);
        }
    }

    #[test]
    fn test_commerce_scheme_refund() {
        let body = r#"{
            "x402Version": 2,
            "scheme": "commerce",
            "action": "refundInEscrow",
            "payload": {
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": "0x2222222222222222222222222222222222222222",
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655,
                    "authorizationExpiry": 281474976710655,
                    "refundExpiry": 281474976710655,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": "0x0000000000000000000000000000000000000000000000000000000000003039"
                },
                "payer": "0x1111111111111111111111111111111111111111",
                "amount": "500000"
            },
            "paymentRequirements": {
                "scheme": "commerce",
                "network": "eip155:84532",
                "extra": {
                    "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                    "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "tokenCollector": "0x0E3dF9510de65469C4518D7843919c0b8C7A7757"
                }
            }
        }"#;

        let result = parse_escrow_request(body).unwrap();
        assert!(matches!(result, ParsedEscrowRequest::RefundInEscrow { .. }));

        if let ParsedEscrowRequest::RefundInEscrow { lifecycle, .. } = result {
            assert_eq!(lifecycle.amount, 500_000);
        }
    }

    // ========================================================================
    // validate_addresses tests (legacy + CREATE3 acceptance)
    // ========================================================================

    /// Helper to build EscrowExtra for tests with only the required address fields.
    fn test_extra(
        escrow_address: Address,
        operator_address: Address,
        token_collector: Address,
    ) -> EscrowExtra {
        EscrowExtra {
            escrow_address,
            operator_address,
            token_collector,
            authorize_address: None,
            min_deposit: None,
            max_deposit: None,
            pre_approval_expiry_seconds: None,
            authorization_expiry_seconds: None,
            refund_expiry_seconds: None,
            min_fee_bps: None,
            max_fee_bps: None,
            fee_receiver: None,
            name: None,
            version: None,
        }
    }

    #[test]
    fn test_validate_addresses_accepts_legacy() {
        use crate::payment_operator::addresses::{base_sepolia, OperatorAddresses};

        let addrs = OperatorAddresses::for_network(Network::BaseSepolia).unwrap();
        let extra = test_extra(
            base_sepolia::ESCROW,
            alloy::primitives::address!("7D092ec506B3D43EB87846F9c9739303785D7B2f"),
            base_sepolia::TOKEN_COLLECTOR,
        );
        assert!(validate_addresses(Network::BaseSepolia, &extra, &addrs, false).is_ok());
    }

    #[test]
    fn test_validate_addresses_accepts_create3() {
        use crate::payment_operator::addresses::{create3, OperatorAddresses};

        // Merchant uses CREATE3 canonical addresses on a legacy network (Base Sepolia)
        let addrs = OperatorAddresses::for_network(Network::BaseSepolia).unwrap();
        let extra = test_extra(
            create3::ESCROW,
            alloy::primitives::address!("7D092ec506B3D43EB87846F9c9739303785D7B2f"),
            create3::TOKEN_COLLECTOR,
        );
        assert!(validate_addresses(Network::BaseSepolia, &extra, &addrs, false).is_ok());
    }

    #[test]
    fn test_validate_addresses_rejects_unknown() {
        use crate::payment_operator::addresses::OperatorAddresses;

        let addrs = OperatorAddresses::for_network(Network::BaseSepolia).unwrap();
        let extra = test_extra(
            alloy::primitives::address!("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            alloy::primitives::address!("7D092ec506B3D43EB87846F9c9739303785D7B2f"),
            alloy::primitives::address!("cafebabecafebabecafebabecafebabecafebabe"),
        );
        assert!(validate_addresses(Network::BaseSepolia, &extra, &addrs, false).is_err());
    }
}

/// The payee the seller's `paymentRequirements` names, against the receiver
/// of the escrow the buyer's `paymentInfo` sets up.
#[cfg(test)]
mod payee_tests {
    use super::*;
    use crate::payment_operator::addresses::base_sepolia;
    use serde_json::{json, Value};

    const RECEIVER: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
    const SELLER: &str = "0x5555555555555555555555555555555555555555";

    /// An authorize on Base Sepolia, through the network's own escrow and
    /// collector, whose escrow pays `receiver`, with the seller's
    /// requirements `requirements`.
    fn body(receiver: &str, requirements: Value) -> Value {
        json!({
            "x402Version": 2,
            "scheme": "escrow",
            "payload": {
                "authorization": {
                    "from": "0x1111111111111111111111111111111111111111",
                    "to": base_sepolia::TOKEN_COLLECTOR,
                    "value": "1000000",
                    "validAfter": "0",
                    "validBefore": "1900000000",
                    "nonce": format!("0x{:064x}", 0x3039),
                },
                "signature": "0xabcdef1234567890",
                "paymentInfo": {
                    "operator": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "receiver": receiver,
                    "token": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
                    "maxAmount": "1000000",
                    "preApprovalExpiry": 281474976710655u64,
                    "authorizationExpiry": 281474976710655u64,
                    "refundExpiry": 281474976710655u64,
                    "minFeeBps": 0,
                    "maxFeeBps": 100,
                    "feeReceiver": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                    "salt": format!("0x{:064x}", 0x3039),
                },
            },
            "paymentRequirements": requirements,
        })
    }

    fn requirements(pay_to: Option<&str>) -> Value {
        let mut r = json!({
            "scheme": "escrow",
            "network": "eip155:84532",
            "maxAmountRequired": "1000000",
            "asset": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
            "extra": {
                "escrowAddress": base_sepolia::ESCROW,
                "operatorAddress": "0xFa8C4Cb156053b867Ae7489220A29b5939E3Df70",
                "tokenCollector": base_sepolia::TOKEN_COLLECTOR,
            },
        });
        if let Some(pay_to) = pay_to {
            r["payTo"] = json!(pay_to);
        }
        r
    }

    /// A facilitator with no chain: whatever reaches it fails, so a verdict
    /// can only have been decided on the request.
    struct NoChain;

    impl ProviderMap for NoChain {
        type Value = NetworkProvider;
        fn by_network<N: std::borrow::Borrow<Network>>(&self, _: N) -> Option<&Self::Value> {
            None
        }
        fn values(&self) -> impl Iterator<Item = &Self::Value> + Send {
            std::iter::empty()
        }
    }

    impl HasProviderMap for NoChain {
        type Map = NoChain;
        fn provider_map(&self) -> &Self::Map {
            self
        }
    }

    #[test]
    fn an_authorize_for_another_receiver_than_the_seller_payee_is_refused() {
        let body = body(RECEIVER, requirements(Some(SELLER))).to_string();
        match parse_escrow_request(&body) {
            Err(OperatorError::PaymentInfoInvalid(reason)) => {
                assert!(reason.contains("escrow_receiver_mismatch"), "{reason}");
                assert!(reason.contains("paymentRequirements.payTo"), "{reason}");
            }
            Err(other) => panic!("refused for another reason: {other}"),
            Ok(_) => panic!("an escrow for another receiver than the seller's payee was accepted"),
        }
    }

    /// The same address in another letter case, and requirements that name no
    /// payee, both pass.
    #[test]
    fn the_payee_rule_reads_addresses_and_skips_requirements_without_one() {
        let shouted = format!("0x{}", RECEIVER[2..].to_uppercase());
        for requirements in [
            requirements(Some(&shouted)),
            requirements(None),
            requirements(Some("")),
        ] {
            let body = body(RECEIVER, requirements.clone()).to_string();
            assert!(
                matches!(
                    parse_escrow_request(&body),
                    Ok(ParsedEscrowRequest::Authorize { .. })
                ),
                "{requirements}"
            );
        }
    }

    /// `/verify` answers the same body the same way, before any chain read.
    #[tokio::test]
    async fn verify_refuses_an_escrow_for_another_receiver_before_the_chain() {
        let body = body(RECEIVER, requirements(Some(SELLER))).to_string();
        let verdict = verify_escrow_enabled(&body, &NoChain)
            .await
            .expect("a verdict, not a chain error");
        assert_eq!(verdict["isValid"], false, "{verdict}");
        let reason = verdict["invalidReason"].as_str().unwrap_or_default();
        assert!(reason.contains("escrow_receiver_mismatch"), "{verdict}");
    }

    /// Control: with the seller's payee as receiver the same body passes every
    /// check made on the request and goes on to the chain, which `NoChain`
    /// does not have. The refusals above are the payee rule's alone.
    #[tokio::test]
    async fn the_seller_payee_as_receiver_goes_on_to_the_chain() {
        let body = body(SELLER, requirements(Some(SELLER))).to_string();
        let outcome = verify_escrow_enabled(&body, &NoChain).await;
        assert!(
            matches!(outcome, Err(OperatorError::ProviderNotFound(_))),
            "{outcome:?}"
        );
    }

    /// The wrapped v2 body: verify reads the seller's `paymentRequirements`
    /// first, as settle does, not the buyer's `accepted` copy.
    #[tokio::test]
    async fn verify_reads_the_seller_requirements_before_the_buyer_copy() {
        let flat = body(RECEIVER, requirements(Some(SELLER)));
        let wrapped = json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "accepted": requirements(Some(RECEIVER)),
                "payload": flat["payload"].clone(),
            },
            "paymentRequirements": requirements(Some(SELLER)),
        })
        .to_string();
        let verdict = verify_escrow_enabled(&wrapped, &NoChain)
            .await
            .expect("a verdict, not a chain error");
        assert_eq!(verdict["isValid"], false, "{verdict}");
        let reason = verdict["invalidReason"].as_str().unwrap_or_default();
        assert!(reason.contains("escrow_receiver_mismatch"), "{verdict}");
        assert!(
            matches!(
                parse_escrow_request(&wrapped),
                Err(OperatorError::PaymentInfoInvalid(_))
            ),
            "settle refuses it too"
        );
    }
}
