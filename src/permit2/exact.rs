//! `exact` on EVM with `assetTransferMethod: "permit2"`: x402 Foundation
//! `specs/schemes/exact/scheme_exact_evm.md`, "AssetTransferMethod: Permit2".
//!
//! The payer signs Permit2's `permitWitnessTransferFrom` with the canonical
//! `x402ExactPermit2Proxy` as `spender` and the seller's address in a witness;
//! the facilitator calls the proxy's `settle(permit, owner, witness,
//! signature)`, which moves exactly `permitted.amount` of `permitted.token`
//! from `owner` to `witness.to` and nothing else. The facilitator cannot
//! change the amount or the destination: both are under the signature.
//!
//! # What this facilitator accepts
//!
//! - Only for a deployment listed as Permit2-only
//!   ([`crate::network::permit2_only_token`]): a token with EIP-3009 keeps
//!   its EIP-3009 path, and a Permit2-only token never gets an EIP-3009 one.
//! - Only an EOA signature: 65 bytes, `v` 27 or 28, canonical `s`, recovering
//!   to `permit2Authorization.from`. Contract wallets (EIP-1271, EIP-6492)
//!   are not accepted on this path.
//! - Only the spec's standard settlement: no `eip2612GasSponsoring`, no
//!   `erc20ApprovalGasSponsoring`. The payer has approved Permit2 already.
//!
//! # Verify, in order
//!
//! Off-chain, before any RPC ([`check_offline`]): network, scheme, the asset on
//! the network's allow-list and Permit2-only, the signed token is the asset,
//! the spender is the proxy, the witness pays `payTo`, the signed amount is the
//! required amount (equal, as the reference implementations check it) and not
//! zero, the deadline is ahead and `validAfter` behind, and the signature
//! recovers to `from`. Then on-chain ([`assert_onchain`]): the proxy has code,
//! the nonce is unspent in Permit2's bitmap, the payer's allowance to Permit2
//! and balance cover the amount. Then the settlement is simulated.

use alloy::network::TransactionBuilder as _;
use alloy::primitives::{address, Address, Bytes, B256, U256};
use alloy::providers::Provider;
use alloy::rpc::types::TransactionRequest;
use alloy::sol;
use alloy::sol_types::{eip712_domain, SolCall, SolStruct};
use tracing::{info, warn};

use crate::chain::evm::{EvmChain, MetaEvmProvider, MetaTransaction};
use crate::chain::FacilitatorLocalError;
use crate::network::Network;
use crate::types::{
    EvmAddress, ExactEvmPermit2Payload, FacilitatorErrorReason, MixedAddress, PaymentPayload,
    PaymentRequirements, Scheme, SettleRequest, SettleResponse, TransactionHash, VerifyRequest,
    VerifyResponse,
};

use super::PERMIT2_ADDRESS;

/// `x402ExactPermit2Proxy`, the `spender` of every `exact` Permit2 payment
/// (the Foundation's canonical CREATE2 address, the same on every chain it is
/// deployed on).
pub const EXACT_PERMIT2_PROXY_ADDRESS: Address =
    address!("0x402085c248EeA27D92E8b30b2C58ed07f9E20001");

/// Networks where this facilitator settles `exact` through
/// [`EXACT_PERMIT2_PROXY_ADDRESS`].
///
/// Deterministic is not deployed: the CREATE2 deployment is replayed chain by
/// chain. Polygon is listed in the x402 Foundation's deployment table for the
/// proxy (`contracts/evm/README.md`). As with `upto`
/// (`crate::upto::types::UPTO_DEPLOYED_NETWORKS`), a network joins only after
/// `eth_getCode` on two independent RPCs, and verify and settle ask for the
/// proxy's code anyway: a stale entry degrades to `permit2_proxy_not_deployed`,
/// never to a call into an empty address.
pub const EXACT_PERMIT2_DEPLOYED_NETWORKS: &[Network] = &[Network::Polygon];

/// Whether `exact` can settle through the Permit2 proxy on `network`.
pub fn is_proxy_deployed_on(network: Network) -> bool {
    EXACT_PERMIT2_DEPLOYED_NETWORKS.contains(&network)
}

/// How far ahead of now a deadline must be: the reference implementations'
/// buffer, so a payment does not expire between verify and the block.
pub const DEADLINE_GRACE_SECS: u64 = 6;

// The refusal tokens, spelled as the x402 reference implementations
// (TypeScript `exact/facilitator/errors.ts`, Go `exact/facilitator/errors.go`)
// spell them, so a client branches on the same string everywhere.
pub const INVALID_SPENDER: &str = "invalid_permit2_spender";
pub const RECIPIENT_MISMATCH: &str = "invalid_permit2_recipient_mismatch";
pub const DEADLINE_EXPIRED: &str = "permit2_deadline_expired";
pub const NOT_YET_VALID: &str = "permit2_not_yet_valid";
pub const AMOUNT_MISMATCH: &str = "permit2_amount_mismatch";
pub const TOKEN_MISMATCH: &str = "permit2_token_mismatch";
pub const INVALID_SIGNATURE: &str = "invalid_permit2_signature";
pub const ALLOWANCE_REQUIRED: &str = "permit2_allowance_required";
pub const SIMULATION_FAILED: &str = "permit2_simulation_failed";
pub const PROXY_NOT_DEPLOYED: &str = "permit2_proxy_not_deployed";
pub const INVALID_NONCE: &str = "permit2_invalid_nonce";
pub const INVALID_AMOUNT: &str = "permit2_invalid_amount";
/// This facilitator's own: the asset is not moved the way the payload moves
/// it (a Permit2 payload for an EIP-3009 token, or the reverse).
pub const UNSUPPORTED_TRANSFER_METHOD: &str = "unsupported_asset_transfer_method";

sol! {
    #[derive(Debug)]
    struct TokenPermissions {
        address token;
        uint256 amount;
    }

    /// The exact proxy's witness (post-audit: `to` and `validAfter` only).
    #[derive(Debug)]
    struct Witness {
        address to;
        uint256 validAfter;
    }

    /// What the payer signs. Its EIP-712 type string is the one Permit2
    /// rebuilds from the proxy's `WITNESS_TYPE_STRING`:
    /// `PermitWitnessTransferFrom(TokenPermissions permitted,address spender,
    /// uint256 nonce,uint256 deadline,Witness witness)` followed by
    /// `TokenPermissions(address token,uint256 amount)` and
    /// `Witness(address to,uint256 validAfter)`.
    #[derive(Debug)]
    struct PermitWitnessTransferFrom {
        TokenPermissions permitted;
        address spender;
        uint256 nonce;
        uint256 deadline;
        Witness witness;
    }

    #[derive(Debug)]
    struct PermitTransferFrom {
        TokenPermissions permitted;
        uint256 nonce;
        uint256 deadline;
    }

    /// `x402ExactPermit2Proxy.settle`: moves `permit.permitted.amount` from
    /// `owner` to `witness.to`.
    #[derive(Debug)]
    function settle(
        PermitTransferFrom permit,
        address owner,
        Witness witness,
        bytes signature
    ) external;
}

/// The EIP-712 digest the payer signed: Permit2's domain (`name` "Permit2",
/// the chain id, Permit2's address, no version) over
/// `PermitWitnessTransferFrom`.
pub fn signing_hash(chain_id: u64, payload: &ExactEvmPermit2Payload) -> B256 {
    let auth = &payload.permit2_authorization;
    let domain = eip712_domain! {
        name: "Permit2",
        chain_id: chain_id,
        verifying_contract: PERMIT2_ADDRESS,
    };
    PermitWitnessTransferFrom {
        permitted: TokenPermissions {
            token: auth.permitted.token.0,
            amount: auth.permitted.amount.0,
        },
        spender: auth.spender.0,
        nonce: auth.nonce.0,
        deadline: auth.deadline.0,
        witness: Witness {
            to: auth.witness.to.0,
            validAfter: auth.witness.valid_after.0,
        },
    }
    .eip712_signing_hash(&domain)
}

/// The proxy call that settles `payload`, exactly as signed.
pub fn settle_call(payload: &ExactEvmPermit2Payload) -> settleCall {
    let auth = &payload.permit2_authorization;
    settleCall {
        permit: PermitTransferFrom {
            permitted: TokenPermissions {
                token: auth.permitted.token.0,
                amount: auth.permitted.amount.0,
            },
            nonce: auth.nonce.0,
            deadline: auth.deadline.0,
        },
        owner: auth.from.0,
        witness: Witness {
            to: auth.witness.to.0,
            validAfter: auth.witness.valid_after.0,
        },
        signature: Bytes::from(payload.signature.0.clone()),
    }
}

/// What the off-chain checks established, for the on-chain ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub payer: Address,
    pub token: Address,
    pub amount: U256,
    pub nonce: U256,
}

fn refused(payer: Address, code: &'static str, detail: String) -> FacilitatorLocalError {
    FacilitatorLocalError::Refused {
        payer: MixedAddress::Evm(EvmAddress(payer)),
        code,
        detail,
    }
}

/// secp256k1 `n / 2`: an `s` above it is the malleable twin of a canonical
/// signature (EIP-2).
const SECP256K1_N_HALF: [u8; 32] = [
    0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    0x5D, 0x57, 0x6E, 0x73, 0x57, 0xA4, 0x50, 0x1D, 0xDF, 0xE9, 0x2F, 0x46, 0x68, 0x1B, 0x20, 0xA0,
];

/// The address an EOA signature over `hash` recovers to, the way Permit2's
/// `SignatureVerification` recovers it for an owner without code: 65 bytes,
/// `v` 27 or 28 (`ecrecover` answers the zero address for anything else).
/// A non-canonical `s` is refused as on the EIP-3009 path.
fn recover_eoa(signature: &[u8], hash: &B256) -> Result<Address, String> {
    if signature.len() != 65 {
        return Err(format!(
            "invalid_signature_length: expected 65, got {}",
            signature.len()
        ));
    }
    if signature[32..64] > SECP256K1_N_HALF[..] {
        return Err("non_canonical_signature_high_s".into());
    }
    if !matches!(signature[64], 27 | 28) {
        return Err(format!("invalid_signature_v: {}", signature[64]));
    }
    alloy::primitives::Signature::try_from(signature)
        .map_err(|e| format!("invalid_signature: {e}"))?
        .recover_address_from_prehash(hash)
        .map_err(|e| format!("unrecoverable_signature: {e}"))
}

/// Every check that needs no RPC, in the order a caller would fix them.
///
/// `now` is the facilitator's clock in Unix seconds, passed in so the time
/// checks can be tested at their edges.
pub fn check_offline(
    chain: &EvmChain,
    payload: &PaymentPayload,
    permit2: &ExactEvmPermit2Payload,
    requirements: &PaymentRequirements,
    now: u64,
) -> Result<Checked, FacilitatorLocalError> {
    let auth = &permit2.permit2_authorization;
    let payer = auth.from.0;
    let payer_mixed = || Some(MixedAddress::Evm(auth.from));

    if payload.network != chain.network {
        return Err(FacilitatorLocalError::NetworkMismatch(
            payer_mixed(),
            chain.network,
            payload.network,
        ));
    }
    if requirements.network != chain.network {
        return Err(FacilitatorLocalError::NetworkMismatch(
            payer_mixed(),
            chain.network,
            requirements.network,
        ));
    }
    if payload.scheme != Scheme::Exact || requirements.scheme != Scheme::Exact {
        return Err(FacilitatorLocalError::SchemeMismatch(
            payer_mixed(),
            Scheme::Exact,
            if payload.scheme != Scheme::Exact {
                payload.scheme
            } else {
                requirements.scheme
            },
        ));
    }

    // The network: one where the x402ExactPermit2Proxy is listed. Its code is
    // read again on chain before anything is sent.
    if !is_proxy_deployed_on(chain.network) {
        return Err(refused(
            payer,
            PROXY_NOT_DEPLOYED,
            format!("no x402ExactPermit2Proxy is listed on {}", chain.network),
        ));
    }

    // The asset: on the network's allow-list, and one this facilitator moves
    // through Permit2. A Permit2 payload for an EIP-3009 token is refused: that
    // token keeps the path its receipts, stats and screening were built for.
    crate::chain::assert_supported_asset(chain.network, payer_mixed(), &requirements.asset)?;
    if crate::network::permit2_only_token(chain.network, &requirements.asset).is_none() {
        return Err(refused(
            payer,
            UNSUPPORTED_TRANSFER_METHOD,
            format!(
                "{} on {} is not moved through Permit2 by this facilitator",
                requirements.asset, chain.network
            ),
        ));
    }
    let asset: EvmAddress = requirements
        .asset
        .clone()
        .try_into()
        .map_err(|e| FacilitatorLocalError::InvalidAddress(format!("{e:?}")))?;
    if auth.permitted.token != asset {
        return Err(refused(
            payer,
            TOKEN_MISMATCH,
            format!(
                "permitted.token {} is not the asset {}",
                auth.permitted.token, asset
            ),
        ));
    }

    if auth.spender.0 != EXACT_PERMIT2_PROXY_ADDRESS {
        return Err(refused(
            payer,
            INVALID_SPENDER,
            format!(
                "spender {} is not x402ExactPermit2Proxy {EXACT_PERMIT2_PROXY_ADDRESS}",
                auth.spender
            ),
        ));
    }

    let pay_to: EvmAddress = requirements
        .pay_to
        .clone()
        .try_into()
        .map_err(|e| FacilitatorLocalError::InvalidAddress(format!("{e:?}")))?;
    if auth.witness.to != pay_to {
        return Err(refused(
            payer,
            RECIPIENT_MISMATCH,
            format!("witness.to {} is not payTo {}", auth.witness.to, pay_to),
        ));
    }

    // Equal, not "at least": the proxy always moves the whole signed amount,
    // so a larger signature would charge the payer more than the seller asked.
    let amount = auth.permitted.amount.0;
    if amount != requirements.max_amount_required.0 {
        return Err(refused(
            payer,
            AMOUNT_MISMATCH,
            format!(
                "permitted.amount {} is not the required amount {}",
                amount, requirements.max_amount_required
            ),
        ));
    }
    if amount.is_zero() {
        return Err(refused(payer, INVALID_AMOUNT, "a zero amount".into()));
    }

    if auth.deadline.0 < U256::from(now) + U256::from(DEADLINE_GRACE_SECS) {
        return Err(refused(
            payer,
            DEADLINE_EXPIRED,
            format!(
                "deadline {} is not {DEADLINE_GRACE_SECS}s past now {now}",
                auth.deadline
            ),
        ));
    }
    if auth.witness.valid_after.0 > U256::from(now) {
        return Err(refused(
            payer,
            NOT_YET_VALID,
            format!("validAfter {} is after now {now}", auth.witness.valid_after),
        ));
    }

    let hash = signing_hash(chain.chain_id, permit2);
    match recover_eoa(&permit2.signature.0, &hash) {
        Ok(recovered) if recovered == payer => {}
        Ok(recovered) => {
            return Err(refused(
                payer,
                INVALID_SIGNATURE,
                format!("the signature recovers to {recovered}, not from {payer}"),
            ))
        }
        Err(reason) => return Err(refused(payer, INVALID_SIGNATURE, reason)),
    }

    Ok(Checked {
        payer,
        token: asset.0,
        amount,
        nonce: auth.nonce.0,
    })
}

/// A read that reached no answer is not a verdict on the payment.
fn unread(error: super::ReadFailed) -> FacilitatorLocalError {
    FacilitatorLocalError::ContractCall(error.0)
}

/// The on-chain checks: the proxy has code, the nonce is unspent, the payer's
/// allowance to Permit2 and balance cover the amount.
pub async fn assert_onchain<P: Provider>(
    provider: &P,
    checked: &Checked,
) -> Result<(), FacilitatorLocalError> {
    if !super::has_code(provider, EXACT_PERMIT2_PROXY_ADDRESS)
        .await
        .map_err(unread)?
    {
        return Err(refused(
            checked.payer,
            PROXY_NOT_DEPLOYED,
            format!("x402ExactPermit2Proxy {EXACT_PERMIT2_PROXY_ADDRESS} has no code here"),
        ));
    }
    if super::nonce_spent(provider, checked.payer, checked.nonce)
        .await
        .map_err(unread)?
    {
        return Err(refused(
            checked.payer,
            INVALID_NONCE,
            format!(
                "Permit2 nonce {} of {} is spent",
                checked.nonce, checked.payer
            ),
        ));
    }
    let allowance = super::permit2_allowance(provider, checked.token, checked.payer)
        .await
        .map_err(unread)?;
    if allowance < checked.amount {
        return Err(refused(
            checked.payer,
            ALLOWANCE_REQUIRED,
            format!(
                "allowance to Permit2 is {allowance}, the payment needs {}",
                checked.amount
            ),
        ));
    }
    let balance = super::token_balance(provider, checked.token, checked.payer)
        .await
        .map_err(unread)?;
    if balance < checked.amount {
        return Err(FacilitatorLocalError::InsufficientFunds(MixedAddress::Evm(
            EvmAddress(checked.payer),
        )));
    }
    Ok(())
}

/// `eth_call` of the settlement. A revert is a verdict on the payment; a node
/// that did not answer is not.
async fn simulate<P: Provider>(
    provider: &P,
    payer: Address,
    call: &settleCall,
) -> Result<(), FacilitatorLocalError> {
    let request = TransactionRequest::default()
        .with_to(EXACT_PERMIT2_PROXY_ADDRESS)
        .with_input(Bytes::from(call.abi_encode()));
    match provider.call(request).await {
        Ok(_) => Ok(()),
        Err(e) => {
            let detail = crate::redact::scrub_urls(&format!("settle simulation: {e}"));
            let failure = crate::chain::failure::ChainFailure::classify(&detail);
            if failure.reason == crate::chain::failure::Reason::PayloadRejected {
                warn!(%payer, detail, "exact Permit2 settlement simulation reverted");
                Err(refused(payer, SIMULATION_FAILED, detail))
            } else {
                Err(FacilitatorLocalError::ContractCall(detail))
            }
        }
    }
}

fn now_secs() -> Result<u64, FacilitatorLocalError> {
    crate::timestamp::UnixTimestamp::try_now()
        .map(|t| t.seconds_since_epoch())
        .map_err(FacilitatorLocalError::ClockError)
}

/// `/verify` for an `exact` Permit2 payment.
pub async fn verify<P: MetaEvmProvider>(
    provider: &P,
    request: &VerifyRequest,
    permit2: &ExactEvmPermit2Payload,
) -> Result<VerifyResponse, FacilitatorLocalError> {
    let checked = check_offline(
        provider.chain(),
        &request.payment_payload,
        permit2,
        &request.payment_requirements,
        now_secs()?,
    )?;
    assert_onchain(provider.inner(), &checked).await?;
    simulate(provider.inner(), checked.payer, &settle_call(permit2)).await?;
    info!(
        payer = %checked.payer,
        network = %provider.chain().network,
        amount = %checked.amount,
        "exact Permit2 payment verified"
    );
    Ok(VerifyResponse::valid(MixedAddress::Evm(EvmAddress(
        checked.payer,
    ))))
}

/// `/settle` for an `exact` Permit2 payment: the same checks as `/verify`, then
/// the proxy's `settle` through the same send path as every `exact` EVM
/// settlement (its signer rotation, nonces, gas estimate and ceiling, writer
/// lease and receipt handling).
pub async fn settle<P>(
    provider: &P,
    request: &SettleRequest,
    permit2: &ExactEvmPermit2Payload,
) -> Result<SettleResponse, FacilitatorLocalError>
where
    P: MetaEvmProvider,
    FacilitatorLocalError: From<P::Error>,
{
    let payload = &request.payment_payload;
    let requirements = &request.payment_requirements;
    let checked = check_offline(
        provider.chain(),
        payload,
        permit2,
        requirements,
        now_secs()?,
    )?;
    assert_onchain(provider.inner(), &checked).await?;
    let call = settle_call(permit2);
    let receipt = provider
        .send_transaction(MetaTransaction {
            to: EXACT_PERMIT2_PROXY_ADDRESS,
            calldata: call.abi_encode().into(),
            confirmations: 1,
            authorization_list: None,
            gas_kind: crate::chain::gas_ceiling::GasKind::ExactSettle,
            witness: None,
        })
        .await?;
    let payer = MixedAddress::Evm(EvmAddress(checked.payer));
    let transaction = Some(TransactionHash::Evm(receipt.transaction_hash.0));
    if !receipt.status() {
        warn!(tx = %receipt.transaction_hash, "exact Permit2 settlement reverted");
        return Ok(SettleResponse {
            success: false,
            error_reason: Some(FacilitatorErrorReason::InvalidScheme),
            payer,
            transaction,
            network: payload.network,
            proof_of_payment: None,
            extensions: None,
        });
    }
    info!(
        tx = %receipt.transaction_hash,
        payer = %checked.payer,
        amount = %checked.amount,
        "exact Permit2 settlement succeeded"
    );
    let proof_of_payment = crate::chain::evm::create_proof_of_payment(
        provider.inner(),
        &receipt,
        requirements,
        payload.network,
        payer.clone(),
        requirements.pay_to.clone(),
        permit2.permit2_authorization.permitted.amount,
        requirements.asset.clone(),
    )
    .await;
    Ok(SettleResponse {
        success: true,
        error_reason: None,
        payer,
        transaction,
        network: payload.network,
        proof_of_payment,
        extensions: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facilitator::Facilitator as _;
    use crate::payment_operator::test_rpc::{self, CallAnswer, MockNode};
    use crate::types::{
        EvmSignature, ExactPaymentPayload, ExactPermit2Authorization, ExactPermit2Permitted,
        ExactPermit2Witness, TokenAmount,
    };
    use alloy::primitives::keccak256;
    use alloy::signers::local::PrivateKeySigner;
    use alloy::signers::SignerSync;
    use serde_json::json;

    /// The clock of the offline checks.
    const NOW: u64 = 1_800_000_000;
    const CAUD: Address = address!("0xB1EF313E3119e13f827E14D7c90E03180ac828ed");
    const PAY_TO: Address = address!("0x209693Bc6afc0C5328bA36FaF03C514EF312287C");
    /// 0.015 CAUD: CAUD has 8 decimals.
    const AMOUNT: u64 = 1_500_000;
    const NONCE: u64 = 7;

    /// The digest and signature viem 2 computes for [`vector_payload`] with the
    /// key derived from the same seed (`hashTypedData` and
    /// `privateKeyToAccount(keccak256(seed)).signTypedData`). Hex without its
    /// prefix.
    const VIEM_HASH: &str = "39c98a6977b7c644778943163b12de5e207d15a14663b07eb73e48dd44c5204c";
    const VIEM_SIGNATURE: &str = "dc059ad8fe09eccbafd9355bc61cb59589f25ed651c4e1e96343b5c76cbef25744d1792890634459a20e99349799b162c475eab59910fff218cd8c4e1fa580e41c";
    const VIEM_PAYER: Address = address!("0xb26Ed8cDa83b48546514e3BeAcF6978EE90fAC82");

    /// A key made in the test from a public seed: it guards nothing.
    fn key(seed: &str) -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&keccak256(seed.as_bytes())).expect("a valid scalar")
    }

    fn payer_key() -> PrivateKeySigner {
        key("x402-rs exact permit2 test key")
    }

    fn polygon() -> EvmChain {
        EvmChain::new(Network::Polygon, 137)
    }

    fn authorization(from: Address, now: u64) -> ExactPermit2Authorization {
        ExactPermit2Authorization {
            from: EvmAddress(from),
            permitted: ExactPermit2Permitted {
                token: EvmAddress(CAUD),
                amount: TokenAmount::from(AMOUNT),
            },
            spender: EvmAddress(EXACT_PERMIT2_PROXY_ADDRESS),
            nonce: TokenAmount::from(NONCE),
            deadline: TokenAmount::from(now + 300),
            witness: ExactPermit2Witness {
                to: EvmAddress(PAY_TO),
                valid_after: TokenAmount::from(now - 60),
            },
        }
    }

    /// `auth` as `signer` signs it for `chain_id`.
    fn signed(
        signer: &PrivateKeySigner,
        chain_id: u64,
        auth: ExactPermit2Authorization,
    ) -> ExactEvmPermit2Payload {
        let mut payload = ExactEvmPermit2Payload {
            signature: EvmSignature(Vec::new()),
            permit2_authorization: auth,
        };
        let hash = signing_hash(chain_id, &payload);
        payload.signature = EvmSignature(
            signer
                .sign_hash_sync(&hash)
                .expect("signs")
                .as_bytes()
                .to_vec(),
        );
        payload
    }

    /// The payer's own signature over the default authorization at `now`.
    fn good(now: u64) -> ExactEvmPermit2Payload {
        let signer = payer_key();
        signed(&signer, 137, authorization(signer.address(), now))
    }

    /// The request `/verify` and `/settle` hand the provider for `payload`,
    /// against a price of `amount` CAUD units to [`PAY_TO`] on Polygon.
    fn request_for(payload: &ExactEvmPermit2Payload, asset: Address, amount: u64) -> VerifyRequest {
        serde_json::from_value(json!({
            "x402Version": 1,
            "paymentPayload": {
                "x402Version": 1, "scheme": "exact", "network": "polygon",
                "payload": payload,
            },
            "paymentRequirements": {
                "scheme": "exact", "network": "polygon",
                "maxAmountRequired": amount.to_string(),
                "resource": "https://merchant.example/data", "description": "",
                "mimeType": "application/json",
                "payTo": PAY_TO, "maxTimeoutSeconds": 60, "asset": asset,
                "extra": {"assetTransferMethod": "permit2"},
            }
        }))
        .expect("the request parses")
    }

    fn request(payload: &ExactEvmPermit2Payload) -> VerifyRequest {
        request_for(payload, CAUD, AMOUNT)
    }

    fn offline(request: &VerifyRequest) -> Result<Checked, FacilitatorLocalError> {
        let ExactPaymentPayload::EvmPermit2(permit2) = &request.payment_payload.payload else {
            panic!(
                "not a Permit2 payload: {:?}",
                request.payment_payload.payload
            );
        };
        check_offline(
            &polygon(),
            &request.payment_payload,
            permit2,
            &request.payment_requirements,
            NOW,
        )
    }

    /// The refusal's token, or the error itself for any other error.
    fn code<T: std::fmt::Debug>(result: Result<T, FacilitatorLocalError>) -> String {
        match result {
            Err(FacilitatorLocalError::Refused { code, .. }) => code.to_string(),
            other => format!("{other:?}"),
        }
    }

    // --- the signed message ----------------------------------------------

    /// The digest is the one Permit2 checks, as an independent EIP-712
    /// implementation computes it, and the payer's signature over it is
    /// viem's byte for byte (RFC 6979).
    #[test]
    fn the_signing_hash_is_the_one_viem_computes() {
        let signer = payer_key();
        assert_eq!(signer.address(), VIEM_PAYER, "the seed derives viem's key");
        let mut auth = authorization(VIEM_PAYER, NOW);
        auth.nonce = TokenAmount(
            "33247007178036348590600198031289925668252061821958005840077069883511451257277"
                .parse()
                .unwrap(),
        );
        auth.deadline = TokenAmount::from(1_900_000_000u64);
        auth.witness.valid_after = TokenAmount::from(1_740_672_089u64);
        let payload = signed(&signer, 137, auth);
        assert_eq!(hex::encode(signing_hash(137, &payload)), VIEM_HASH);
        assert_eq!(hex::encode(&payload.signature.0), VIEM_SIGNATURE);
    }

    /// The type the payer signs is Permit2's `PermitWitnessTransferFrom`
    /// stub followed by the proxy's `WITNESS_TYPE_STRING`, and its hash is the
    /// one clients sign over (hex below without its `0x`). The settle call is
    /// the proxy's `settle`, selector `0x13cd3b53`, as a settled Polygon
    /// transaction to the proxy calls it.
    #[test]
    fn the_signed_type_and_the_settle_selector_are_the_proxys() {
        let encoded = PermitWitnessTransferFrom::eip712_encode_type();
        assert_eq!(
            encoded,
            "PermitWitnessTransferFrom(TokenPermissions permitted,address spender,\
             uint256 nonce,uint256 deadline,Witness witness)\
             TokenPermissions(address token,uint256 amount)\
             Witness(address to,uint256 validAfter)"
        );
        assert_eq!(
            hex::encode(keccak256(encoded.as_bytes())),
            "ebc156cd23678a74c94df13d772ef5478420637f0c94bd10d509e1dc98f521c7"
        );
        assert_eq!(settleCall::SELECTOR, [0x13, 0xcd, 0x3b, 0x53]);
    }

    /// The call carries what was signed, field for field: the proxy moves
    /// `permitted.amount` to `witness.to`, and nothing the facilitator chose.
    #[test]
    fn the_settle_call_carries_exactly_what_was_signed() {
        let payload = good(NOW);
        let call = settleCall::abi_decode(&settle_call(&payload).abi_encode()).unwrap();
        let auth = &payload.permit2_authorization;
        assert_eq!(call.permit.permitted.token, CAUD);
        assert_eq!(call.permit.permitted.amount, U256::from(AMOUNT));
        assert_eq!(call.permit.nonce, U256::from(NONCE));
        assert_eq!(call.permit.deadline, auth.deadline.0);
        assert_eq!(call.owner, auth.from.0);
        assert_eq!(call.witness.to, PAY_TO);
        assert_eq!(call.witness.validAfter, auth.witness.valid_after.0);
        assert_eq!(call.signature.to_vec(), payload.signature.0);
    }

    // --- verify, off-chain: one test per guard -----------------------------

    #[test]
    fn a_signed_permit2_payment_passes_every_offline_check() {
        let payload = good(NOW);
        let checked = offline(&request(&payload)).expect("a good payment");
        assert_eq!(
            checked,
            Checked {
                payer: payer_key().address(),
                token: CAUD,
                amount: U256::from(AMOUNT),
                nonce: U256::from(NONCE),
            }
        );
    }

    #[test]
    fn another_keys_signature_is_refused() {
        let auth = authorization(payer_key().address(), NOW);
        let payload = signed(&key("someone else"), 137, auth);
        assert_eq!(code(offline(&request(&payload))), INVALID_SIGNATURE);
    }

    #[test]
    fn a_signature_for_another_chain_is_refused() {
        let signer = payer_key();
        let payload = signed(&signer, 8453, authorization(signer.address(), NOW));
        assert_eq!(code(offline(&request(&payload))), INVALID_SIGNATURE);
    }

    /// The payer signed more than the price: the proxy would move all of it.
    #[test]
    fn a_signed_amount_above_the_price_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.amount = TokenAmount::from(AMOUNT + 1);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), AMOUNT_MISMATCH);
    }

    #[test]
    fn a_signed_amount_below_the_price_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.amount = TokenAmount::from(AMOUNT - 1);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), AMOUNT_MISMATCH);
    }

    /// Read as 6 decimals, 0.015 CAUD would be 15,000 units: the amount is
    /// compared in the token's own units, never rescaled.
    #[test]
    fn the_amount_is_compared_in_the_tokens_own_units() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.amount = TokenAmount::from(15_000u64);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), AMOUNT_MISMATCH);
    }

    #[test]
    fn a_zero_amount_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.amount = TokenAmount::from(0u64);
        let payload = signed(&signer, 137, auth);
        assert_eq!(
            code(offline(&request_for(&payload, CAUD, 0))),
            INVALID_AMOUNT
        );
    }

    #[test]
    fn an_expired_deadline_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.deadline = TokenAmount::from(NOW + DEADLINE_GRACE_SECS - 1);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), DEADLINE_EXPIRED);
    }

    #[test]
    fn a_deadline_at_the_grace_edge_passes() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.deadline = TokenAmount::from(NOW + DEADLINE_GRACE_SECS);
        let payload = signed(&signer, 137, auth);
        offline(&request(&payload)).expect("a deadline exactly the grace ahead");
    }

    #[test]
    fn a_payment_not_yet_valid_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.witness.valid_after = TokenAmount::from(NOW + 1);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), NOT_YET_VALID);
    }

    #[test]
    fn a_payment_valid_from_now_passes() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.witness.valid_after = TokenAmount::from(NOW);
        let payload = signed(&signer, 137, auth);
        offline(&request(&payload)).expect("validAfter == now is active");
    }

    /// The payer signed a permit for USDC; the seller asked for CAUD.
    #[test]
    fn a_permit_for_another_token_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.token = EvmAddress(address!("0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359"));
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), TOKEN_MISMATCH);
    }

    /// `upto`'s proxy as spender: it would take a different witness.
    #[test]
    fn a_permit_naming_another_spender_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.spender = EvmAddress(crate::upto::types::UPTO_PERMIT2_PROXY_ADDRESS);
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), INVALID_SPENDER);
    }

    #[test]
    fn a_witness_paying_someone_else_is_refused() {
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.witness.to = EvmAddress(address!("0x1111111111111111111111111111111111111111"));
        let payload = signed(&signer, 137, auth);
        assert_eq!(code(offline(&request(&payload))), RECIPIENT_MISMATCH);
    }

    /// The same recipient in another letter case is the same recipient.
    #[test]
    fn the_recipient_in_any_letter_case_passes() {
        let payload = good(NOW);
        let mut body = serde_json::to_value(request(&payload)).unwrap();
        body["paymentRequirements"]["payTo"] = json!(format!("{PAY_TO:#x}"));
        body["paymentPayload"]["payload"]["permit2Authorization"]["witness"]["to"] =
            json!(format!("0x{}", hex::encode(PAY_TO).to_uppercase()));
        let request: VerifyRequest = serde_json::from_value(body).unwrap();
        offline(&request).expect("one recipient, two spellings");
    }

    #[test]
    fn a_payment_naming_another_network_is_refused() {
        let mut request = request(&good(NOW));
        request.payment_payload.network = Network::Base;
        assert!(
            matches!(
                offline(&request),
                Err(FacilitatorLocalError::NetworkMismatch(..))
            ),
            "{:?}",
            offline(&request)
        );
    }

    #[test]
    fn requirements_on_another_network_are_refused() {
        let mut request = request(&good(NOW));
        request.payment_requirements.network = Network::Base;
        assert!(matches!(
            offline(&request),
            Err(FacilitatorLocalError::NetworkMismatch(..))
        ));
    }

    #[test]
    fn a_scheme_other_than_exact_is_refused() {
        let mut request = request(&good(NOW));
        request.payment_payload.scheme = Scheme::Upto;
        request.payment_requirements.scheme = Scheme::Upto;
        assert!(matches!(
            offline(&request),
            Err(FacilitatorLocalError::SchemeMismatch(..))
        ));
    }

    #[test]
    fn an_asset_off_the_allow_list_is_refused() {
        let stranger = address!("0x000000000000000000000000000000000000dEaD");
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.token = EvmAddress(stranger);
        let payload = signed(&signer, 137, auth);
        assert!(matches!(
            offline(&request_for(&payload, stranger, AMOUNT)),
            Err(FacilitatorLocalError::UnsupportedAsset(..))
        ));
    }

    /// Polygon USDC has EIP-3009: it is not moved through Permit2 here.
    #[test]
    fn an_eip3009_token_is_not_moved_through_permit2() {
        let usdc = address!("0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359");
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.token = EvmAddress(usdc);
        let payload = signed(&signer, 137, auth);
        assert_eq!(
            code(offline(&request_for(&payload, usdc, AMOUNT))),
            UNSUPPORTED_TRANSFER_METHOD
        );
    }

    /// A Permit2 payment on a network where no x402ExactPermit2Proxy is
    /// listed (Base) is refused for that, before its asset is looked at.
    #[test]
    fn a_network_without_the_proxy_is_refused() {
        let base_usdc = address!("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");
        let signer = payer_key();
        let mut auth = authorization(signer.address(), NOW);
        auth.permitted.token = EvmAddress(base_usdc);
        let payload = signed(&signer, 8453, auth);
        let mut body = serde_json::to_value(request_for(&payload, base_usdc, AMOUNT)).unwrap();
        body["paymentPayload"]["network"] = json!("base");
        body["paymentRequirements"]["network"] = json!("base");
        let request: VerifyRequest = serde_json::from_value(body).unwrap();
        let ExactPaymentPayload::EvmPermit2(permit2) = &request.payment_payload.payload else {
            panic!("not a Permit2 payload");
        };
        let checked = check_offline(
            &EvmChain::new(Network::Base, 8453),
            &request.payment_payload,
            permit2,
            &request.payment_requirements,
            NOW,
        );
        assert_eq!(code(checked), PROXY_NOT_DEPLOYED);
    }

    /// `s` and `n - s` both recover the signer; only the canonical one passes.
    #[test]
    fn a_high_s_signature_is_refused() {
        let mut payload = good(NOW);
        let signature =
            alloy::primitives::Signature::try_from(payload.signature.0.as_slice()).unwrap();
        let n = U256::from_str_radix(
            "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141",
            16,
        )
        .unwrap();
        let mut flipped = Vec::with_capacity(65);
        flipped.extend_from_slice(&signature.r().to_be_bytes::<32>());
        flipped.extend_from_slice(&(n - signature.s()).to_be_bytes::<32>());
        flipped.push(if signature.v() { 27 } else { 28 });
        payload.signature = EvmSignature(flipped);
        assert_eq!(code(offline(&request(&payload))), INVALID_SIGNATURE);
    }

    /// `ecrecover` answers the zero address for `v` 0 or 1, so Permit2 would
    /// revert: the signature is refused here instead.
    #[test]
    fn a_v_of_0_or_1_is_refused() {
        let mut payload = good(NOW);
        payload.signature.0[64] -= 27;
        assert_eq!(code(offline(&request(&payload))), INVALID_SIGNATURE);
    }

    #[test]
    fn a_short_signature_is_refused() {
        let mut payload = good(NOW);
        payload.signature.0.truncate(64);
        assert_eq!(code(offline(&request(&payload))), INVALID_SIGNATURE);
    }

    // --- verify and settle against a node -----------------------------------

    fn unix_now() -> u64 {
        crate::timestamp::UnixTimestamp::try_now()
            .unwrap()
            .seconds_since_epoch()
    }

    fn word(value: U256) -> CallAnswer {
        CallAnswer::Return(value.to_be_bytes::<32>().to_vec())
    }

    /// A Polygon node where the proxy has code, the payer's nonce is unspent,
    /// its allowance to Permit2 and its balance cover the payment, and the
    /// settlement simulates.
    async fn node() -> MockNode {
        let node = MockNode::start(Network::Polygon).await;
        node.set_code(EXACT_PERMIT2_PROXY_ADDRESS, vec![0x60, 0x80]);
        node.on_call(
            PERMIT2_ADDRESS,
            super::super::nonceBitmapCall::SELECTOR,
            word(U256::ZERO),
        );
        node.on_call(CAUD, super::super::allowanceCall::SELECTOR, word(U256::MAX));
        node.on_call(
            CAUD,
            super::super::balanceOfCall::SELECTOR,
            word(U256::from(AMOUNT)),
        );
        node.on_call(
            EXACT_PERMIT2_PROXY_ADDRESS,
            settleCall::SELECTOR,
            CallAnswer::Return(Vec::new()),
        );
        node
    }

    /// The chain is asked about this payer: its nonce word at Permit2, its
    /// allowance to Permit2 (not to the proxy) and its balance of the token.
    #[tokio::test]
    async fn the_chain_is_asked_about_this_payer_and_permit2() {
        let node = node().await;
        verify_on(&node, &request(&good(unix_now())))
            .await
            .expect("valid");
        let payer = payer_key().address();
        let log = node.call_log();
        let calldata = |to: Address, selector: [u8; 4]| {
            log.iter()
                .find(|(at, input, _)| *at == to && input[..4] == selector)
                .map(|(_, input, _)| input.clone())
                .unwrap_or_else(|| panic!("no read of {selector:?} at {to}"))
        };
        let nonce = super::super::nonceBitmapCall::abi_decode(&calldata(
            PERMIT2_ADDRESS,
            super::super::nonceBitmapCall::SELECTOR,
        ))
        .unwrap();
        assert_eq!(nonce.owner, payer);
        assert_eq!(nonce.wordPosition, U256::from(NONCE >> 8));
        let allowance = super::super::allowanceCall::abi_decode(&calldata(
            CAUD,
            super::super::allowanceCall::SELECTOR,
        ))
        .unwrap();
        assert_eq!(allowance.owner, payer);
        assert_eq!(allowance.spender, PERMIT2_ADDRESS);
        let balance = super::super::balanceOfCall::abi_decode(&calldata(
            CAUD,
            super::super::balanceOfCall::SELECTOR,
        ))
        .unwrap();
        assert_eq!(balance.account, payer);
    }

    async fn verify_on(
        node: &MockNode,
        request: &VerifyRequest,
    ) -> Result<VerifyResponse, FacilitatorLocalError> {
        let provider = test_rpc::provider(Network::Polygon, node, true).await;
        provider.verify(request).await
    }

    #[tokio::test]
    async fn verify_passes_with_allowance_balance_and_an_unspent_nonce() {
        let node = node().await;
        let response = verify_on(&node, &request(&good(unix_now())))
            .await
            .expect("valid");
        match response {
            VerifyResponse::Valid { payer } => {
                assert_eq!(payer, MixedAddress::Evm(EvmAddress(payer_key().address())))
            }
            other => panic!("not valid: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_proxy_without_code_is_refused() {
        let node = node().await;
        node.set_code(EXACT_PERMIT2_PROXY_ADDRESS, Vec::new());
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert_eq!(code(verdict), PROXY_NOT_DEPLOYED);
    }

    #[tokio::test]
    async fn a_spent_nonce_is_refused() {
        let node = node().await;
        node.on_call(
            PERMIT2_ADDRESS,
            super::super::nonceBitmapCall::SELECTOR,
            word(U256::from(1u8) << NONCE as usize),
        );
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert_eq!(code(verdict), INVALID_NONCE);
    }

    /// Every other nonce of the word spent: this one is still free.
    #[tokio::test]
    async fn the_neighbouring_nonces_being_spent_does_not_refuse() {
        let node = node().await;
        node.on_call(
            PERMIT2_ADDRESS,
            super::super::nonceBitmapCall::SELECTOR,
            word(!(U256::from(1u8) << NONCE as usize)),
        );
        verify_on(&node, &request(&good(unix_now())))
            .await
            .expect("nonce 7 is unspent");
    }

    #[tokio::test]
    async fn an_allowance_below_the_amount_is_refused() {
        let node = node().await;
        node.on_call(
            CAUD,
            super::super::allowanceCall::SELECTOR,
            word(U256::from(AMOUNT - 1)),
        );
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert_eq!(code(verdict), ALLOWANCE_REQUIRED);
    }

    #[tokio::test]
    async fn a_balance_below_the_amount_is_refused() {
        let node = node().await;
        node.on_call(
            CAUD,
            super::super::balanceOfCall::SELECTOR,
            word(U256::from(AMOUNT - 1)),
        );
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert!(
            matches!(verdict, Err(FacilitatorLocalError::InsufficientFunds(_))),
            "{verdict:?}"
        );
    }

    #[tokio::test]
    async fn a_reverting_simulation_is_refused() {
        let node = node().await;
        node.on_call(
            EXACT_PERMIT2_PROXY_ADDRESS,
            settleCall::SELECTOR,
            CallAnswer::Error {
                code: 3,
                message: "execution reverted".into(),
            },
        );
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert_eq!(code(verdict), SIMULATION_FAILED);
    }

    /// A node that does not answer is not a verdict on the payment.
    #[tokio::test]
    async fn a_node_that_cannot_answer_is_not_a_verdict() {
        let node = node().await;
        node.fail_reads(true);
        let verdict = verify_on(&node, &request(&good(unix_now()))).await;
        assert!(
            matches!(verdict, Err(FacilitatorLocalError::ContractCall(_))),
            "{verdict:?}"
        );
    }

    /// An EIP-3009 payload naming CAUD is refused before anything is asked of
    /// the chain: the token has no `transferWithAuthorization`.
    #[tokio::test]
    async fn an_eip3009_payload_for_a_permit2_only_token_is_refused_before_any_rpc() {
        let node = node().await;
        let provider = test_rpc::provider(Network::Polygon, &node, true).await;
        node.clear_log();
        let request: VerifyRequest = serde_json::from_value(json!({
            "x402Version": 1,
            "paymentPayload": {"x402Version": 1, "scheme": "exact", "network": "polygon", "payload": {
                "signature": format!("0x{}{}", "11".repeat(32), "22".repeat(33)),
                "authorization": {
                    "from": payer_key().address(), "to": PAY_TO, "value": AMOUNT.to_string(),
                    "validAfter": "0", "validBefore": (unix_now() + 300).to_string(),
                    "nonce": format!("0x{}", "01".repeat(32))}}},
            "paymentRequirements": {"scheme": "exact", "network": "polygon",
                "maxAmountRequired": AMOUNT.to_string(), "resource": "https://merchant.example/data",
                "description": "", "mimeType": "application/json", "payTo": PAY_TO,
                "maxTimeoutSeconds": 60, "asset": CAUD}
        }))
        .unwrap();
        let verdict = provider.verify(&request).await;
        assert_eq!(code(verdict), UNSUPPORTED_TRANSFER_METHOD);
        let settled = provider.settle(&request).await;
        assert_eq!(code(settled), UNSUPPORTED_TRANSFER_METHOD);
        assert_eq!(node.requests(), Vec::<String>::new(), "the chain was asked");
    }

    /// The settlement is the proxy's `settle` with the payer's own terms, sent
    /// through the exact send path, and its success names the payer.
    #[tokio::test]
    async fn settle_sends_the_signed_terms_to_the_proxy() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        let provider = test_rpc::provider(Network::Polygon, &node, true).await;
        let payload = good(unix_now());
        let response = provider.settle(&request(&payload)).await.expect("settles");
        assert!(response.success, "{response:?}");
        assert_eq!(
            response.payer,
            MixedAddress::Evm(EvmAddress(payer_key().address()))
        );
        let sent = node.sent();
        assert_eq!(sent.len(), 1, "one transaction");
        assert_eq!(sent[0].to, Some(EXACT_PERMIT2_PROXY_ADDRESS));
        assert_eq!(sent[0].input, settle_call(&payload).abi_encode());
        let call = settleCall::abi_decode(&sent[0].input).unwrap();
        assert_eq!(call.permit.permitted.amount, U256::from(AMOUNT));
        assert_eq!(call.witness.to, PAY_TO);
        assert_eq!(call.owner, payer_key().address());
    }

    /// A settlement mined and reverted is a failure that names its
    /// transaction, as on the EIP-3009 path: never a success.
    #[tokio::test]
    async fn a_reverted_settlement_is_reported_as_failed() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        node.revert_receipts(true);
        let provider = test_rpc::provider(Network::Polygon, &node, true).await;
        let settled = provider.settle(&request(&good(unix_now()))).await;
        match &settled {
            Err(FacilitatorLocalError::ContractCall(detail)) => {
                assert!(detail.contains("reverted"), "{detail}")
            }
            other => panic!("a reverted settlement answered {other:?}"),
        }
        assert_eq!(node.sent().len(), 1, "one transaction went out");
    }

    /// A replayed payment is refused before a transaction is built.
    #[tokio::test]
    async fn settle_sends_nothing_for_a_spent_nonce() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        node.on_call(
            PERMIT2_ADDRESS,
            super::super::nonceBitmapCall::SELECTOR,
            word(U256::from(1u8) << NONCE as usize),
        );
        let provider = test_rpc::provider(Network::Polygon, &node, true).await;
        let settled = provider.settle(&request(&good(unix_now()))).await;
        assert_eq!(code(settled), INVALID_NONCE);
        assert!(node.sent().is_empty(), "a transaction went out");
    }

    /// Settle runs the offline checks too: a payment to someone else never
    /// reaches the node.
    #[tokio::test]
    async fn settle_sends_nothing_to_another_recipient() {
        crate::writer_lease::set_writer_for_test(true);
        let node = node().await;
        let provider = test_rpc::provider(Network::Polygon, &node, true).await;
        let signer = payer_key();
        let mut auth = authorization(signer.address(), unix_now());
        auth.witness.to = EvmAddress(address!("0x1111111111111111111111111111111111111111"));
        let settled = provider.settle(&request(&signed(&signer, 137, auth))).await;
        assert_eq!(code(settled), RECIPIENT_MISMATCH);
        assert!(node.sent().is_empty());
    }
}
