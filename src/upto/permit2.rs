//! Permit2-based verification and settlement for the upto payment scheme.
//!
//! This module implements the core verify and settle logic for the `upto` scheme:
//! - `verify_upto()` - Validates a Permit2 payment authorization (off-chain + on-chain simulation)
//! - `settle_upto()` - Settles a payment for the actual amount used (<= authorized max)

use alloy::network::TransactionBuilder as _;
use alloy::primitives::{Address, Bytes, U256};
use alloy::providers::Provider;
use alloy::rpc::types::TransactionRequest;
use alloy::sol_types::SolCall;
use tracing::{debug, info, instrument, warn};

use crate::chain::evm::{EvmProvider, MetaEvmProvider, MetaTransaction};
use crate::chain::NetworkProvider;
use crate::facilitator::Facilitator;
use crate::network::{is_supported_asset, Network};
use crate::provider_cache::{HasProviderMap, ProviderMap};
use crate::types::MixedAddress;

use super::abi;
use super::errors::UptoError;
use super::types::*;

// ============================================================================
// Public API
// ============================================================================

/// Verify an upto payment authorization.
///
/// Validates off-chain constraints (scheme, amounts, addresses, time), screens
/// the payer and the recipient against the compliance lists, and checks
/// on-chain constraints (Permit2 allowance, balance, settlement simulation).
#[instrument(skip_all, err(Debug))]
pub async fn verify_upto<F>(body: &str, facilitator: &F) -> Result<serde_json::Value, UptoError>
where
    F: Facilitator + HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    if !super::is_enabled() {
        return Err(UptoError::FeatureDisabled);
    }

    let request: UptoRequest =
        serde_json::from_str(body).map_err(UptoError::DeserializationError)?;

    // Validate scheme
    let accepted = &request.payment_payload.accepted;
    if accepted.scheme != super::UPTO_SCHEME {
        return Err(UptoError::InvalidScheme(accepted.scheme.clone()));
    }

    // Resolve network
    let network_str = &accepted.network;
    let network = Network::from_caip2(network_str)
        .ok_or_else(|| UptoError::UnsupportedNetwork(network_str.clone()))?;

    // Get EVM provider
    let evm_provider = get_evm_provider(facilitator, network)?;
    let permit2_auth = &request.payment_payload.payload.permit_2_authorization;

    // Off-chain validations
    validate_offchain(&request)?;

    // The witness pins which of our keys may settle. Resolve it BEFORE any RPC:
    // a payload naming an address we do not hold can never settle, so spending
    // allowance and balance round-trips on it only feeds the RPC pressure that
    // caused INC-2026-07-06. Resolving it here also guarantees verify and
    // settle agree about the sender.
    let settler = resolve_settling_signer(evm_provider, &request)?;

    // Parse amounts and addresses for on-chain checks
    let payer = parse_address(&permit2_auth.from)?;
    let token = parse_address(&permit2_auth.permitted.token)?;
    let max_amount = parse_amount(&permit2_auth.permitted.amount)?;

    // Compliance, before any RPC: the payer and the recipient, as `exact`
    // screens them, logged with the signed ceiling.
    screen_parties(facilitator, &request, network, max_amount).await?;

    // On-chain: the canonical proxy must actually exist on this chain.
    // /supported advertises upto for every EVM network, but the CREATE2
    // deployment is per-chain; without this guard the settlement simulation
    // against a code-less address succeeds vacuously.
    assert_proxy_deployed(evm_provider).await?;

    // On-chain: Check Permit2 allowance
    check_permit2_allowance(evm_provider, token, payer, max_amount).await?;

    // On-chain: Check token balance
    check_token_balance(evm_provider, token, payer, max_amount).await?;

    // On-chain: Simulate settlement with max amount (worst case)
    simulate_settlement(evm_provider, &request, max_amount, settler).await?;

    info!(
        payer = %payer,
        network = %network,
        max_amount = %max_amount,
        "Upto payment verification succeeded"
    );

    Ok(serde_json::json!({
        "isValid": true,
        "payer": format!("{:#x}", payer),
    }))
}

/// Settle an upto payment for the actual amount consumed.
///
/// The actual amount is taken from `paymentRequirements.amount` and must be
/// <= the authorized max in `paymentPayload.accepted.amount`.
///
/// If the actual amount is zero, no on-chain transaction is submitted.
#[instrument(skip_all, err(Debug))]
pub async fn settle_upto<F>(body: &str, facilitator: &F) -> Result<UptoSettleResponse, UptoError>
where
    F: Facilitator + HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    if !super::is_enabled() {
        return Err(UptoError::FeatureDisabled);
    }

    let request: UptoRequest =
        serde_json::from_str(body).map_err(UptoError::DeserializationError)?;

    // Validate scheme
    let accepted = &request.payment_payload.accepted;
    if accepted.scheme != super::UPTO_SCHEME {
        return Err(UptoError::InvalidScheme(accepted.scheme.clone()));
    }

    // Resolve network
    let network_str = &accepted.network;
    let network = Network::from_caip2(network_str)
        .ok_or_else(|| UptoError::UnsupportedNetwork(network_str.clone()))?;

    let evm_provider = get_evm_provider(facilitator, network)?;
    let permit2_auth = &request.payment_payload.payload.permit_2_authorization;

    // Off-chain validations
    validate_offchain(&request)?;

    // Parse amounts
    let payer = parse_address(&permit2_auth.from)?;
    let max_amount = parse_amount(&permit2_auth.permitted.amount)?;
    let actual_amount = parse_amount(&request.payment_requirements.amount)?;

    // Validate: actual <= max
    if actual_amount > max_amount {
        return Err(UptoError::AmountExceedsMax {
            actual: actual_amount.to_string(),
            max: max_amount.to_string(),
        });
    }

    // Compliance, before anything is settled (a zero charge included): the
    // payer and the recipient, as `exact` screens them, logged with the charge.
    screen_parties(facilitator, &request, network, actual_amount).await?;

    // Zero settlement - no on-chain transaction needed
    if actual_amount.is_zero() {
        info!(
            payer = %payer,
            network = %network,
            "Upto zero settlement - no on-chain transaction"
        );
        return Ok(UptoSettleResponse {
            success: true,
            error_reason: None,
            payer: Some(format!("{:#x}", payer)),
            transaction: String::new(),
            network: network_str.clone(),
            amount: "0".to_string(),
        });
    }

    // The canonical proxy must exist on this chain: a transaction to a
    // code-less address succeeds without moving any tokens, which would
    // report a fake successful settlement to the merchant.
    assert_proxy_deployed(evm_provider).await?;

    // Execute the on-chain settlement from the exact signer the payer's
    // witness authorises — the proxy rejects any other sender.
    let settler = resolve_settling_signer(evm_provider, &request)?;
    let tx_hash = execute_settlement(evm_provider, &request, actual_amount, settler).await?;

    info!(
        payer = %payer,
        network = %network,
        actual_amount = %actual_amount,
        max_amount = %max_amount,
        tx = %tx_hash,
        "Upto settlement succeeded"
    );

    Ok(UptoSettleResponse {
        success: true,
        error_reason: None,
        payer: Some(format!("{:#x}", payer)),
        transaction: format!("{:#x}", tx_hash),
        network: network_str.clone(),
        amount: actual_amount.to_string(),
    })
}

// ============================================================================
// Off-chain validation
// ============================================================================

/// Validate off-chain constraints that don't require RPC calls.
fn validate_offchain(request: &UptoRequest) -> Result<(), UptoError> {
    let accepted = &request.payment_payload.accepted;
    let requirements = &request.payment_requirements;
    let permit2_auth = &request.payment_payload.payload.permit_2_authorization;

    // Scheme must match
    if requirements.scheme != super::UPTO_SCHEME {
        return Err(UptoError::InvalidScheme(requirements.scheme.clone()));
    }

    // Network must match
    if accepted.network != requirements.network {
        return Err(UptoError::InvalidPayload(format!(
            "network mismatch: accepted={}, requirements={}",
            accepted.network, requirements.network
        )));
    }

    // Asset must match
    if !accepted.asset.eq_ignore_ascii_case(&requirements.asset) {
        return Err(UptoError::InvalidPayload(format!(
            "asset mismatch: accepted={}, requirements={}",
            accepted.asset, requirements.asset
        )));
    }

    // B6: strict asset allow-list. UPTO is Permit2 + EVM, so the network must
    // resolve to a known EVM Network and the asset must match a deployment
    // listed in `src/network.rs`. Refuses arbitrary ERC-20s before any RPC
    // call so a hostile UPTO payload cannot trick the facilitator into
    // settling against a token we did not pre-approve.
    {
        let network_enum = Network::from_caip2(&accepted.network).ok_or_else(|| {
            UptoError::InvalidPayload(format!(
                "unsupported_asset: unknown network {}",
                accepted.network
            ))
        })?;
        let asset_addr = parse_address(&accepted.asset)?;
        let asset_mixed: MixedAddress = asset_addr.into();
        // A Permit2-only `exact` token (CAUD on Polygon) is an `upto` asset
        // like any other: `upto` moves every token through Permit2. Its
        // amounts are the token's own atomic units here and on chain, so its
        // 8 decimals are never converted (`eight_decimal_tests`).
        if !is_supported_asset(network_enum, &asset_mixed) {
            return Err(UptoError::InvalidPayload(format!(
                "unsupported_asset: network={}, asset={}",
                accepted.network, accepted.asset
            )));
        }
    }

    // Spender must be the UPTO_PERMIT2_PROXY_ADDRESS
    let spender = parse_address(&permit2_auth.spender)?;
    if spender != UPTO_PERMIT2_PROXY_ADDRESS {
        return Err(UptoError::SpenderMismatch {
            expected: format!("{:#x}", UPTO_PERMIT2_PROXY_ADDRESS),
            actual: format!("{:#x}", spender),
        });
    }

    // Witness.to must be the seller's payee (recipient binding). The payee is
    // the one in `paymentRequirements`; the buyer's `accepted` copy is held to
    // it, never used in its place.
    let witness_to = parse_address(&permit2_auth.witness.to)?;
    let pay_to = parse_address(&requirements.pay_to)?;
    if witness_to != pay_to {
        return Err(UptoError::RecipientMismatch {
            expected: format!("{:#x}", pay_to),
            actual: format!("{:#x}", witness_to),
        });
    }
    if parse_address(&accepted.pay_to)? != pay_to {
        return Err(UptoError::InvalidPayload(format!(
            "{}: paymentPayload.accepted.payTo ({}) does not match paymentRequirements.payTo ({})",
            crate::types_v2::ACCEPTED_REQUIREMENTS_MISMATCH,
            accepted.pay_to,
            requirements.pay_to
        )));
    }

    // Permitted amount must match accepted amount (client authorized the max)
    let permitted = parse_amount(&permit2_auth.permitted.amount)?;
    let accepted_amount = parse_amount(&accepted.amount)?;
    if permitted != accepted_amount {
        return Err(UptoError::InvalidPayload(format!(
            "permitted amount ({}) != accepted amount ({})",
            permitted, accepted_amount
        )));
    }

    // Token in permit must match asset
    let permit_token = parse_address(&permit2_auth.permitted.token)?;
    let asset = parse_address(&accepted.asset)?;
    if permit_token != asset {
        return Err(UptoError::InvalidPayload(format!(
            "permit token ({:#x}) != asset ({:#x})",
            permit_token, asset
        )));
    }

    // Time validity (best-effort: we check against current system time)
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    // Check deadline hasn't passed
    if let Ok(deadline) = permit2_auth.deadline.parse::<u64>() {
        if deadline < now {
            return Err(UptoError::Expired { deadline, now });
        }
    }

    // Check validAfter (with 60s tolerance for clock skew)
    if let Ok(valid_after) = permit2_auth.witness.valid_after.parse::<u64>() {
        if valid_after > now + 60 {
            return Err(UptoError::NotYetValid { valid_after, now });
        }
    }

    debug!("Off-chain validation passed for upto payment");
    Ok(())
}

// ============================================================================
// Compliance
// ============================================================================

/// Refuse a payment whose payer (`permit2Authorization.from`) or recipient
/// (`witness.to`, held to `payTo` by [`validate_offchain`]) a compliance list
/// blocks: the screening an `exact` EVM payment gets
/// ([`Facilitator::screen_evm_payment_parties`]). Lists that cannot be read
/// refuse too. Asks nothing of the chain.
async fn screen_parties<F: Facilitator>(
    facilitator: &F,
    request: &UptoRequest,
    network: Network,
    amount: U256,
) -> Result<(), UptoError> {
    let auth = &request.payment_payload.payload.permit_2_authorization;
    let payer = parse_address(&auth.from)?;
    let payee = parse_address(&auth.witness.to)?;
    let asset: MixedAddress = parse_address(&request.payment_requirements.asset)?.into();
    // The token's own symbol, never "USDC": upto takes CAUD (8 decimals, AUD).
    let currency = crate::discovery_price::known_asset(network, &asset)
        .map_or("unknown", |(symbol, _)| symbol);
    match facilitator
        .screen_evm_payment_parties(payer, payee, amount.to_string(), currency, network)
        .await
    {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => {
            warn!(%payer, %payee, %network, %reason, "upto payment blocked by compliance screening");
            Err(UptoError::BlockedAddress(reason))
        }
        Err(e) => {
            warn!(error = %e, %network, "upto payment could not be screened");
            Err(UptoError::ScreeningUnavailable)
        }
    }
}

// ============================================================================
// On-chain checks
// ============================================================================

/// Refuse to operate against a chain where the canonical upto proxy is not
/// deployed.
///
/// Both `eth_call` and a real transaction against an address with no code
/// succeed vacuously (empty return data, status=1), so without this guard
/// verification would "pass" simulation and settlement would return
/// `success=true` with a tx hash while transferring no tokens.
async fn assert_proxy_deployed(provider: &EvmProvider) -> Result<(), UptoError> {
    let has_code = crate::permit2::has_code(provider.inner(), UPTO_PERMIT2_PROXY_ADDRESS)
        .await
        .map_err(|e| UptoError::ContractCall(e.0))?;
    if !has_code {
        return Err(UptoError::VerificationFailed(format!(
            "x402UptoPermit2Proxy {UPTO_PERMIT2_PROXY_ADDRESS:#x} has no code on this network; the upto scheme is unavailable here until the CREATE2 deployment is replayed"
        )));
    }
    Ok(())
}

/// Check that the payer has sufficient Permit2 allowance.
async fn check_permit2_allowance(
    provider: &EvmProvider,
    token: Address,
    payer: Address,
    required: U256,
) -> Result<(), UptoError> {
    let allowance = crate::permit2::permit2_allowance(provider.inner(), token, payer)
        .await
        .map_err(|e| UptoError::ContractCall(e.0))?;

    if allowance < required {
        return Err(UptoError::InsufficientAllowance {
            has: allowance.to_string(),
            needs: required.to_string(),
        });
    }

    debug!(allowance = %allowance, required = %required, "Permit2 allowance check passed");
    Ok(())
}

/// Check that the payer has sufficient token balance.
async fn check_token_balance(
    provider: &EvmProvider,
    token: Address,
    payer: Address,
    required: U256,
) -> Result<(), UptoError> {
    let balance = crate::permit2::token_balance(provider.inner(), token, payer)
        .await
        .map_err(|e| UptoError::ContractCall(e.0))?;

    if balance < required {
        return Err(UptoError::InsufficientBalance {
            has: balance.to_string(),
            needs: required.to_string(),
        });
    }

    debug!(balance = %balance, required = %required, "Token balance check passed");
    Ok(())
}

/// Resolve which of our signers is allowed to broadcast this settlement.
///
/// The proxy enforces `msg.sender == witness.facilitator` unconditionally.
/// Verified on Base against the deployed contract (2026-07-26): a zero
/// facilitator is NOT a wildcard — it reverts `UnauthorizedFacilitator`
/// (`0x0f6fae87`) exactly like a mismatched address, while a witness whose
/// facilitator equals the sender passes the gate and proceeds to Permit2
/// signature checks.
///
/// The payer signs the witness, so the payload decides which key may settle.
/// A witness naming an address we do not hold can never be settled at all —
/// rejecting it here turns a guaranteed on-chain revert into a clear error
/// before verify tells the merchant the payment is good.
pub(crate) fn resolve_settling_signer(
    provider: &EvmProvider,
    request: &UptoRequest,
) -> Result<Address, UptoError> {
    let witness = &request
        .payment_payload
        .payload
        .permit_2_authorization
        .witness;

    let declared = witness.facilitator.as_ref().ok_or_else(|| {
        UptoError::InvalidPayload(
            "witness.facilitator is required: the proxy rejects every sender that does not \
             match it, so an omitted facilitator can only revert"
                .to_string(),
        )
    })?;

    let declared = parse_address(declared)?;

    // Must equal the pinned signer specifically, not merely any key we hold.
    // `facilitator` sits inside the EIP-712 witness typehash, so the payer has
    // to commit to one address at signing time — which means the facilitator
    // can only ever advertise a single settling address for this scheme.
    // Rotating it across a pool is a protocol change, not a scheduling one.
    let expected = provider.pinned_signer();
    if declared != expected {
        return Err(UptoError::InvalidPayload(format!(
            "witness.facilitator {declared:#x} does not match this facilitator's \
             settling address {expected:#x}"
        )));
    }
    Ok(declared)
}

/// Simulate settlement with the specified amount via eth_call.
///
/// `from` must be the same address that will broadcast, otherwise verify and
/// settle can disagree: the merchant would be told the payment is valid and
/// then find it unsettleable.
async fn simulate_settlement(
    provider: &EvmProvider,
    request: &UptoRequest,
    amount: U256,
    from: Address,
) -> Result<(), UptoError> {
    let settle_call = build_settle_call(request, amount)?;
    let calldata = settle_call.abi_encode();

    let tx = TransactionRequest::default()
        .with_to(UPTO_PERMIT2_PROXY_ADDRESS)
        .with_input(Bytes::from(calldata));

    let tx = tx.with_from(from);

    provider.inner().call(tx).await.map_err(|e| {
        warn!(error = %crate::redact::scrub_urls(&e.to_string()), "Upto settlement simulation failed");
        UptoError::VerificationFailed(crate::redact::scrub_urls(&format!(
            "settlement simulation reverted: {e}"
        )))
    })?;

    debug!("Settlement simulation passed");
    Ok(())
}

// ============================================================================
// Settlement execution
// ============================================================================

/// Execute the on-chain settlement for the actual amount.
async fn execute_settlement(
    provider: &EvmProvider,
    request: &UptoRequest,
    actual_amount: U256,
    from: Address,
) -> Result<alloy::primitives::B256, UptoError> {
    let settle_call = build_settle_call(request, actual_amount)?;
    let calldata = settle_call.abi_encode();

    let meta_tx = MetaTransaction {
        witness: None,
        authorization_list: None,
        gas_kind: crate::chain::gas_ceiling::GasKind::UptoSettle,
        to: UPTO_PERMIT2_PROXY_ADDRESS,
        calldata: Bytes::from(calldata),
        confirmations: 1,
    };

    // Pinned, never round-robin: the proxy only accepts the facilitator address
    // the payer signed into the witness.
    let receipt = provider
        .send_transaction_from(from, meta_tx)
        .await
        .map_err(|e| match e {
            crate::chain::FacilitatorLocalError::SettlementUnconfirmed(tx, network) => {
                UptoError::SettlementUnconfirmed(tx, network)
            }
            e => UptoError::SettlementFailed(crate::redact::scrub_urls(&format!("{e}"))),
        })?;

    if !receipt.status() {
        return Err(UptoError::SettlementFailed(format!(
            "transaction {} reverted",
            receipt.transaction_hash
        )));
    }

    Ok(receipt.transaction_hash)
}

// ============================================================================
// Helpers
// ============================================================================

/// Build the `settle()` calldata for the X402UptoPermit2Proxy contract.
fn build_settle_call(request: &UptoRequest, amount: U256) -> Result<abi::settleCall, UptoError> {
    let permit2_auth = &request.payment_payload.payload.permit_2_authorization;

    // Parse all fields
    let token = parse_address(&permit2_auth.permitted.token)?;
    let permitted_amount = parse_amount(&permit2_auth.permitted.amount)?;
    let nonce = parse_amount(&permit2_auth.nonce)?;
    let deadline = parse_amount(&permit2_auth.deadline)?;
    let owner = parse_address(&permit2_auth.from)?;
    let witness_to = parse_address(&permit2_auth.witness.to)?;
    let valid_after = parse_amount(&permit2_auth.witness.valid_after)?;

    // Parse facilitator address from witness (if present) or use zero address
    let facilitator_addr = permit2_auth
        .witness
        .facilitator
        .as_ref()
        .map(|f| parse_address(f))
        .transpose()?
        .unwrap_or(Address::ZERO);

    // Parse signature
    let sig_hex = request
        .payment_payload
        .payload
        .signature
        .strip_prefix("0x")
        .unwrap_or(&request.payment_payload.payload.signature);
    let sig_bytes = hex::decode(sig_hex)
        .map_err(|e| UptoError::InvalidPayload(format!("invalid signature hex: {e}")))?;

    Ok(abi::settleCall {
        permit: abi::PermitTransferFrom {
            permitted: abi::TokenPermissions {
                token,
                amount: permitted_amount,
            },
            nonce,
            deadline,
        },
        amount,
        owner,
        witness: abi::Witness {
            to: witness_to,
            facilitator: facilitator_addr,
            validAfter: valid_after,
        },
        signature: Bytes::from(sig_bytes),
    })
}

/// Get the EVM provider for a network from the facilitator's provider map.
fn get_evm_provider<'a, F>(
    facilitator: &'a F,
    network: Network,
) -> Result<&'a EvmProvider, UptoError>
where
    F: HasProviderMap,
    F::Map: ProviderMap<Value = NetworkProvider>,
{
    let provider_map = facilitator.provider_map();
    let network_provider = provider_map
        .by_network(&network)
        .ok_or_else(|| UptoError::ProviderNotFound(network.to_string()))?;

    match network_provider {
        NetworkProvider::Evm(provider) => Ok(provider),
        _ => Err(UptoError::NonEvmNetwork),
    }
}

#[cfg(test)]
mod payee_tests {
    use super::*;
    use serde_json::json;

    const SELLER: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
    const BUYER: &str = "0x1111111111111111111111111111111111111111";
    const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";

    /// An upto request on Base that passes every off-chain check but the
    /// payee: `seller` is `paymentRequirements.payTo`, `accepted` the buyer's
    /// copy of it, `witness` the recipient the buyer signed.
    fn request(seller: &str, accepted: &str, witness: &str) -> UptoRequest {
        let terms = |pay_to: &str| {
            json!({
                "scheme": "upto", "network": "eip155:8453", "amount": "1000000",
                "asset": BASE_USDC, "payTo": pay_to, "maxTimeoutSeconds": 60,
            })
        };
        serde_json::from_value(json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "accepted": terms(accepted),
                "payload": {
                    "permit2Authorization": {
                        "deadline": "1900000000",
                        "from": BUYER,
                        "nonce": "1",
                        "permitted": {"token": BASE_USDC, "amount": "1000000"},
                        "spender": format!("{:#x}", UPTO_PERMIT2_PROXY_ADDRESS),
                        "witness": {"to": witness, "validAfter": "0"},
                    },
                    "signature": format!("0x{}", "11".repeat(65)),
                },
            },
            "paymentRequirements": terms(seller),
        }))
        .unwrap()
    }

    /// The buyer signs itself as recipient and echoes itself as `accepted`:
    /// the seller's payee is the one the witness is held to.
    #[test]
    fn the_witness_is_held_to_the_seller_payee() {
        match validate_offchain(&request(SELLER, BUYER, BUYER)) {
            Err(UptoError::RecipientMismatch { expected, actual }) => {
                assert_eq!(expected, SELLER);
                assert_eq!(actual, BUYER);
            }
            other => panic!("a payment to the buyer was not refused: {other:?}"),
        }
    }

    /// A buyer's copy that names another payee is refused even when the
    /// witness pays the seller, and the refusal names the field.
    #[test]
    fn the_buyer_copy_is_held_to_the_seller_payee() {
        let refusal = validate_offchain(&request(SELLER, BUYER, SELLER))
            .expect_err("a buyer's copy naming another payee was accepted")
            .to_string();
        assert!(
            refusal.contains("accepted_payment_requirements_mismatch"),
            "{refusal}"
        );
        assert!(
            refusal.contains("paymentPayload.accepted.payTo"),
            "{refusal}"
        );
    }

    /// The request of [`request`] moved to `asset` on Polygon.
    fn on_polygon(asset: &str) -> UptoRequest {
        let mut body = serde_json::to_value(request(SELLER, SELLER, SELLER)).unwrap();
        body["paymentPayload"]["accepted"]["network"] = json!("eip155:137");
        body["paymentPayload"]["accepted"]["asset"] = json!(asset);
        body["paymentRequirements"]["network"] = json!("eip155:137");
        body["paymentRequirements"]["asset"] = json!(asset);
        body["paymentPayload"]["payload"]["permit2Authorization"]["permitted"]["token"] =
            json!(asset);
        serde_json::from_value(body).unwrap()
    }

    /// CAUD, Permit2-only for `exact`, is an `upto` asset on Polygon: `upto`
    /// moves every token through Permit2.
    #[test]
    fn caud_is_an_upto_asset_on_polygon() {
        validate_offchain(&on_polygon("0xB1EF313E3119e13f827E14D7c90E03180ac828ed"))
            .expect("CAUD on Polygon was refused by upto");
    }

    /// Polygon's allow-list still holds: a token it does not list is refused.
    #[test]
    fn a_token_off_polygons_list_is_still_refused() {
        let refusal = validate_offchain(&on_polygon(BUYER))
            .expect_err("an unlisted token was taken as an upto asset")
            .to_string();
        assert!(refusal.contains("unsupported_asset"), "{refusal}");
    }

    /// The same payee in another letter case is the same payee.
    #[test]
    fn the_seller_payee_in_any_letter_case_passes() {
        let shouted = format!("0x{}", SELLER[2..].to_uppercase());
        validate_offchain(&request(&shouted, SELLER, &shouted)).expect("one payee, two spellings");
    }
}

/// CAUD (Cloud AUD, 8 decimals) through `upto` on Polygon, against a node
/// double: every amount is the token's own atomic units, never a conversion
/// from the 6 decimals of the dollar tokens.
#[cfg(test)]
mod eight_decimal_tests {
    use super::*;
    use crate::facilitator_local::FacilitatorLocal;
    use crate::payment_operator::test_rpc::{self, CallAnswer, MockNode, Providers, ESCROW_FLAGS};
    use alloy::primitives::address;
    use serde_json::json;
    use std::sync::Arc;
    use x402_compliance::ComplianceChecker;

    const CAUD: Address = address!("0xB1EF313E3119e13f827E14D7c90E03180ac828ed");
    const PAYER: Address = address!("0x1111111111111111111111111111111111111111");
    const PAY_TO: Address = address!("0x209693Bc6afc0C5328bA36FaF03C514EF312287C");
    /// On the blacklist of every test; party to no payment unless a test
    /// makes it one.
    const BLOCKED: Address = address!("0x5555555555555555555555555555555555555555");
    /// 0.05 CAUD: the ceiling the buyer signs.
    const CEILING: u64 = 5_000_000;
    /// 0.015 CAUD: what the resource used.
    const USED: u64 = 1_500_000;

    fn word(value: U256) -> CallAnswer {
        CallAnswer::Return(value.to_be_bytes::<32>().to_vec())
    }

    /// A Polygon node where the upto proxy has code, the payer has approved
    /// Permit2 without limit and holds exactly the ceiling, and the
    /// settlement simulates.
    async fn node() -> MockNode {
        let node = MockNode::start(Network::Polygon).await;
        node.set_code(UPTO_PERMIT2_PROXY_ADDRESS, vec![0x60, 0x80]);
        node.on_call(
            CAUD,
            crate::permit2::allowanceCall::SELECTOR,
            word(U256::MAX),
        );
        node.on_call(
            CAUD,
            crate::permit2::balanceOfCall::SELECTOR,
            word(U256::from(CEILING)),
        );
        node.on_call(
            UPTO_PERMIT2_PROXY_ADDRESS,
            abi::settleCall::SELECTOR,
            CallAnswer::Return(Vec::new()),
        );
        node
    }

    /// The facilitator on Polygon, screening against a blacklist that holds
    /// only `blocked` (and no sanctions list).
    async fn screening(node: &MockNode, blocked: Address) -> FacilitatorLocal<Providers> {
        static FILES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "x402-upto-screening-{}-{}.json",
            std::process::id(),
            FILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(
            &path,
            format!(r#"[{{"account_type": "evm", "wallet": "{blocked:#x}", "reason": "test"}}]"#),
        )
        .unwrap();
        let checker = x402_compliance::ComplianceCheckerBuilder::new()
            .with_ofac(false)
            .with_blacklist(&path)
            .build()
            .await
            .unwrap();
        let _ = std::fs::remove_file(&path);
        with_checker(node, Arc::new(checker)).await
    }

    async fn with_checker(
        node: &MockNode,
        checker: Arc<Box<dyn ComplianceChecker>>,
    ) -> FacilitatorLocal<Providers> {
        FacilitatorLocal::new(
            Providers::one(
                Network::Polygon,
                test_rpc::provider(Network::Polygon, node, true).await,
            ),
            checker,
        )
    }

    /// The facilitator on Polygon, with neither party of the payment blocked.
    async fn polygon(node: &MockNode) -> FacilitatorLocal<Providers> {
        screening(node, BLOCKED).await
    }

    fn settler_of(facilitator: &FacilitatorLocal<Providers>) -> Address {
        test_rpc::evm(facilitator.provider_map(), Network::Polygon).pinned_signer()
    }

    /// The spec's upto request for CAUD: the buyer signs `ceiling`, the
    /// seller's requirements carry `amount` (the ceiling at verify, the
    /// charge at settle), and the witness names `settler`.
    fn body(settler: Address, ceiling: u64, amount: u64) -> String {
        body_between(PAYER, PAY_TO, settler, ceiling, amount)
    }

    /// [`body`] from `payer` to `pay_to`.
    fn body_between(
        payer: Address,
        pay_to: Address,
        settler: Address,
        ceiling: u64,
        amount: u64,
    ) -> String {
        let deadline = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 600;
        let caud = format!("{CAUD:#x}");
        let pay_to = format!("{pay_to:#x}");
        let terms = |amount: u64| {
            json!({
                "scheme": "upto", "network": "eip155:137", "amount": amount.to_string(),
                "asset": caud, "payTo": pay_to, "maxTimeoutSeconds": 300,
            })
        };
        json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "accepted": terms(ceiling),
                "payload": {
                    "permit2Authorization": {
                        "from": format!("{payer:#x}"),
                        "permitted": {"token": caud, "amount": ceiling.to_string()},
                        "spender": format!("{UPTO_PERMIT2_PROXY_ADDRESS:#x}"),
                        "nonce": "7",
                        "deadline": deadline.to_string(),
                        "witness": {
                            "to": pay_to,
                            "facilitator": format!("{settler:#x}"),
                            "validAfter": "0",
                        },
                    },
                    "signature": format!("0x{}", "11".repeat(65)),
                },
            },
            "paymentRequirements": terms(amount),
        })
        .to_string()
    }

    /// `ENABLE_UPTO` on for the closure's duration, as production sets it.
    async fn with_upto<T>(run: impl std::future::Future<Output = T>) -> T {
        let _flags = ESCROW_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("ENABLE_UPTO").ok();
        std::env::set_var("ENABLE_UPTO", "true");
        let out = run.await;
        match previous {
            Some(value) => std::env::set_var("ENABLE_UPTO", value),
            None => std::env::remove_var("ENABLE_UPTO"),
        }
        out
    }

    /// The buyer signs 0.05 CAUD, the resource uses 0.015: the proxy is asked
    /// to move exactly 1500000 atomic units of CAUD to the seller, under the
    /// signed ceiling of 5000000, from the signer the witness names.
    #[tokio::test]
    async fn an_eight_decimal_upto_settles_exactly_what_was_used() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        let providers = polygon(&node).await;
        let settler = settler_of(&providers);
        let response = with_upto(settle_upto(&body(settler, CEILING, USED), &providers))
            .await
            .expect("settles");
        assert!(response.success, "{response:?}");
        assert_eq!(response.amount, USED.to_string());
        assert_eq!(response.payer, Some(format!("{PAYER:#x}")));
        let sent = node.sent();
        assert_eq!(sent.len(), 1, "one transaction");
        assert_eq!(sent[0].to, Some(UPTO_PERMIT2_PROXY_ADDRESS));
        assert_eq!(sent[0].from, settler);
        let call = abi::settleCall::abi_decode(&sent[0].input).unwrap();
        assert_eq!(call.amount, U256::from(USED), "the charge");
        assert_eq!(
            call.permit.permitted.amount,
            U256::from(CEILING),
            "the ceiling"
        );
        assert_eq!(call.permit.permitted.token, CAUD);
        assert_eq!(call.owner, PAYER);
        assert_eq!(call.witness.to, PAY_TO);
        assert_eq!(call.witness.facilitator, settler);
    }

    /// A charge one atomic unit above the signed ceiling is refused, and
    /// nothing is sent.
    #[tokio::test]
    async fn an_upto_charge_above_the_signed_ceiling_sends_nothing() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        let providers = polygon(&node).await;
        let settler = settler_of(&providers);
        let refused = with_upto(settle_upto(
            &body(settler, CEILING, CEILING + 1),
            &providers,
        ))
        .await
        .expect_err("a charge above the ceiling settled");
        assert!(
            matches!(refused, UptoError::AmountExceedsMax { .. }),
            "{refused:?}"
        );
        assert!(node.sent().is_empty(), "a transaction went out");
    }

    /// Verify passes when the payer holds exactly the ceiling in CAUD's own
    /// units, and is asked about this payer and Permit2.
    #[tokio::test]
    async fn an_eight_decimal_upto_verify_passes_on_the_ceiling() {
        let node = node().await;
        let providers = polygon(&node).await;
        let settler = settler_of(&providers);
        let verdict = with_upto(verify_upto(&body(settler, CEILING, CEILING), &providers))
            .await
            .expect("valid");
        assert_eq!(verdict["isValid"], json!(true));
        assert_eq!(verdict["payer"], json!(format!("{PAYER:#x}")));
        let allowance = node
            .call_log()
            .into_iter()
            .find(|(to, input, _)| {
                *to == CAUD && input[..4] == crate::permit2::allowanceCall::SELECTOR
            })
            .map(|(_, input, _)| crate::permit2::allowanceCall::abi_decode(&input).unwrap())
            .expect("the allowance was read");
        assert_eq!(allowance.owner, PAYER);
        assert_eq!(allowance.spender, crate::permit2::PERMIT2_ADDRESS);
    }

    /// The ceiling is read in CAUD's 8 decimals: 50000 atomic units are 0.05
    /// of a 6-decimal token but 0.0005 CAUD, which does not cover a 0.05 CAUD
    /// ceiling (5000000).
    #[tokio::test]
    async fn the_upto_ceiling_is_read_in_the_tokens_own_units() {
        let node = node().await;
        node.on_call(
            CAUD,
            crate::permit2::balanceOfCall::SELECTOR,
            word(U256::from(50_000u64)),
        );
        let providers = polygon(&node).await;
        let settler = settler_of(&providers);
        let refused = with_upto(verify_upto(&body(settler, CEILING, CEILING), &providers))
            .await
            .expect_err("a balance of 0.0005 CAUD covered 0.05");
        assert!(
            matches!(refused, UptoError::InsufficientBalance { .. }),
            "{refused:?}"
        );
    }

    /// An allowance to Permit2 one unit short of the ceiling is refused.
    #[tokio::test]
    async fn an_upto_allowance_below_the_ceiling_is_refused() {
        let node = node().await;
        node.on_call(
            CAUD,
            crate::permit2::allowanceCall::SELECTOR,
            word(U256::from(CEILING - 1)),
        );
        let providers = polygon(&node).await;
        let settler = settler_of(&providers);
        let refused = with_upto(verify_upto(&body(settler, CEILING, CEILING), &providers))
            .await
            .expect_err("an allowance below the ceiling passed");
        assert!(
            matches!(refused, UptoError::InsufficientAllowance { .. }),
            "{refused:?}"
        );
    }

    /// The lists cannot be read: every screening errs.
    struct ListsUnreadable;

    #[async_trait::async_trait]
    impl ComplianceChecker for ListsUnreadable {
        async fn screen_payment(
            &self,
            _payer: &str,
            _payee: &str,
            _context: &x402_compliance::TransactionContext,
        ) -> x402_compliance::Result<x402_compliance::ScreeningResult> {
            Err(x402_compliance::ComplianceError::ListLoadError(
                "unreadable".into(),
            ))
        }
        async fn screen_address(
            &self,
            _address: &str,
        ) -> x402_compliance::Result<x402_compliance::ScreeningDecision> {
            Err(x402_compliance::ComplianceError::ListLoadError(
                "unreadable".into(),
            ))
        }
        fn is_list_enabled(&self, _list_name: &str) -> bool {
            false
        }
        fn list_metadata(
            &self,
        ) -> std::collections::HashMap<String, x402_compliance::checker::ListMetadata> {
            std::collections::HashMap::new()
        }
        async fn reload_lists(&mut self) -> x402_compliance::Result<()> {
            Ok(())
        }
    }

    /// A blocked payer, and a blocked recipient, are refused by verify like
    /// an `exact` payment is, before anything is asked of the chain.
    #[tokio::test]
    async fn an_upto_verify_screens_its_payer_and_its_recipient() {
        for (payer, pay_to) in [(BLOCKED, PAY_TO), (PAYER, BLOCKED)] {
            let node = node().await;
            let facilitator = screening(&node, BLOCKED).await;
            let settler = settler_of(&facilitator);
            node.clear_log();
            let body = body_between(payer, pay_to, settler, CEILING, CEILING);
            let refused = with_upto(verify_upto(&body, &facilitator))
                .await
                .expect_err("a blocked party was verified");
            assert!(
                matches!(refused, UptoError::BlockedAddress(_)),
                "{payer} to {pay_to}: {refused:?}"
            );
            assert_eq!(node.requests(), Vec::<String>::new(), "the chain was asked");
        }
    }

    /// A blocked payer, and a blocked recipient, are refused by settle and
    /// nothing is sent; a zero charge is no way around it.
    #[tokio::test]
    async fn an_upto_settle_screens_its_payer_and_its_recipient() {
        crate::writer_lease::set_writer_for_test(true);
        for (payer, pay_to) in [(BLOCKED, PAY_TO), (PAYER, BLOCKED)] {
            for charge in [USED, 0] {
                let node = node().await;
                let facilitator = screening(&node, BLOCKED).await;
                let settler = settler_of(&facilitator);
                let body = body_between(payer, pay_to, settler, CEILING, charge);
                let refused = with_upto(settle_upto(&body, &facilitator))
                    .await
                    .expect_err("a blocked party settled");
                assert!(
                    matches!(refused, UptoError::BlockedAddress(_)),
                    "{payer} to {pay_to}, charge {charge}: {refused:?}"
                );
                assert!(node.sent().is_empty(), "a transaction went out");
            }
        }
    }

    /// The server's state is an `Arc` of the facilitator, and the screening
    /// reaches `upto` through it: a blocked payer, and a blocked recipient,
    /// are refused by verify and by settle, the chain is asked nothing and
    /// nothing is sent.
    #[tokio::test]
    async fn an_upto_payment_through_the_shared_facilitator_is_screened() {
        crate::writer_lease::set_writer_for_test(true);
        for (payer, pay_to) in [(BLOCKED, PAY_TO), (PAYER, BLOCKED)] {
            let node = node().await;
            let shared: Arc<FacilitatorLocal<Providers>> =
                Arc::new(screening(&node, BLOCKED).await);
            let settler = settler_of(&shared);
            node.clear_log();
            let verified = with_upto(verify_upto::<Arc<FacilitatorLocal<Providers>>>(
                &body_between(payer, pay_to, settler, CEILING, CEILING),
                &shared,
            ))
            .await
            .expect_err("a blocked party was verified");
            let settled = with_upto(settle_upto::<Arc<FacilitatorLocal<Providers>>>(
                &body_between(payer, pay_to, settler, CEILING, USED),
                &shared,
            ))
            .await
            .expect_err("a blocked party settled");
            for refused in [verified, settled] {
                assert!(
                    matches!(refused, UptoError::BlockedAddress(_))
                        && refused.to_string().starts_with("Address blocked"),
                    "{payer} to {pay_to}: {refused:?}"
                );
            }
            assert_eq!(node.requests(), Vec::<String>::new(), "the chain was asked");
            assert!(node.sent().is_empty(), "a transaction went out");
        }
    }

    /// Lists that cannot be read refuse: nothing is verified or settled
    /// unscreened.
    #[tokio::test]
    async fn an_upto_payment_is_refused_when_the_lists_cannot_be_read() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        let facilitator = with_checker(
            &node,
            Arc::new(Box::new(ListsUnreadable) as Box<dyn ComplianceChecker>),
        )
        .await;
        let settler = settler_of(&facilitator);
        let verified = with_upto(verify_upto(&body(settler, CEILING, CEILING), &facilitator)).await;
        assert!(
            matches!(verified, Err(UptoError::ScreeningUnavailable)),
            "{verified:?}"
        );
        let settled = with_upto(settle_upto(&body(settler, CEILING, USED), &facilitator)).await;
        assert!(
            matches!(settled, Err(UptoError::ScreeningUnavailable)),
            "{settled:?}"
        );
        assert!(node.sent().is_empty(), "a transaction went out");
    }
}
