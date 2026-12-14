//! Uniswap Permit2, read the same way by the two schemes that move funds
//! through it: `upto` ([`crate::upto`]) and `exact` with
//! `assetTransferMethod: "permit2"` ([`exact`]).
//!
//! What lives here is what both schemes ask the chain identically: the
//! canonical Permit2 address, the ERC-20 allowance a payer gave Permit2, the
//! payer's token balance, whether a proxy has code, and whether a Permit2
//! nonce is spent. Each scheme keeps its own proxy, witness and error
//! vocabulary.

pub mod exact;

use alloy::network::TransactionBuilder as _;
use alloy::primitives::{address, Address, Bytes, U256};
use alloy::providers::Provider;
use alloy::rpc::types::TransactionRequest;
use alloy::sol;
use alloy::sol_types::SolCall;

/// Canonical Uniswap Permit2 contract address (same on every EVM chain via
/// CREATE2).
pub const PERMIT2_ADDRESS: Address = address!("0x000000000022D473030F116dDEE9F6B43aC78BA3");

sol! {
    /// ERC-20 allowance and balance.
    function allowance(address owner, address spender) external view returns (uint256);
    function balanceOf(address account) external view returns (uint256);
    /// Permit2's unordered nonces: bit `nonce & 0xff` of word `nonce >> 8`.
    function nonceBitmap(address owner, uint256 wordPosition) external view returns (uint256);
}

/// A read that reached no answer. The text is scrubbed of RPC URLs (an API key
/// rides in some of them) and is for the server log, never for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFailed(pub String);

impl std::fmt::Display for ReadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `eth_call` of a view, decoded.
async fn view<P: Provider, C: SolCall>(
    provider: &P,
    target: Address,
    call: &C,
) -> Result<C::Return, ReadFailed> {
    let request = TransactionRequest::default()
        .with_to(target)
        .with_input(Bytes::from(call.abi_encode()));
    let raw = provider
        .call(request)
        .await
        .map_err(|e| ReadFailed(crate::redact::scrub_urls(&format!("eth_call failed: {e}"))))?;
    C::abi_decode_returns(&raw).map_err(|e| ReadFailed(format!("decode: {e}")))
}

/// How much of `token` the `owner` lets Permit2 move.
pub async fn permit2_allowance<P: Provider>(
    provider: &P,
    token: Address,
    owner: Address,
) -> Result<U256, ReadFailed> {
    view(
        provider,
        token,
        &allowanceCall {
            owner,
            spender: PERMIT2_ADDRESS,
        },
    )
    .await
}

/// The `owner`'s balance of `token`.
pub async fn token_balance<P: Provider>(
    provider: &P,
    token: Address,
    owner: Address,
) -> Result<U256, ReadFailed> {
    view(provider, token, &balanceOfCall { account: owner }).await
}

/// Whether `address` has code. A call to an address without code succeeds
/// and moves nothing, so every proxy is asked this before it is trusted with a
/// simulation or a settlement.
pub async fn has_code<P: Provider>(provider: &P, address: Address) -> Result<bool, ReadFailed> {
    provider
        .get_code_at(address)
        .await
        .map(|code| !code.is_empty())
        .map_err(|e| {
            ReadFailed(crate::redact::scrub_urls(&format!(
                "eth_getCode failed: {e}"
            )))
        })
}

/// Where Permit2 keeps `nonce`: the word of the owner's bitmap and the bit
/// inside it (`SignatureTransfer.bitmapPositions`).
pub fn nonce_position(nonce: U256) -> (U256, U256) {
    let word = nonce >> 8;
    let bit = U256::from(1u8) << (nonce & U256::from(0xffu8)).to::<usize>();
    (word, bit)
}

/// Whether Permit2 already spent the `owner`'s `nonce`. A spent nonce makes
/// `permitWitnessTransferFrom` revert `InvalidNonce`, so the payment can never
/// settle again: this is the replay check of a Permit2 payment.
pub async fn nonce_spent<P: Provider>(
    provider: &P,
    owner: Address,
    nonce: U256,
) -> Result<bool, ReadFailed> {
    let (word, bit) = nonce_position(nonce);
    let bitmap = view(
        provider,
        PERMIT2_ADDRESS,
        &nonceBitmapCall {
            owner,
            wordPosition: word,
        },
    )
    .await?;
    Ok(bitmap & bit != U256::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The positions Permit2 itself computes: `wordPos = uint248(nonce >> 8)`,
    /// `bitPos = uint8(nonce)`.
    #[test]
    fn a_nonce_is_found_where_permit2_keeps_it() {
        assert_eq!(nonce_position(U256::ZERO), (U256::ZERO, U256::from(1u8)));
        assert_eq!(
            nonce_position(U256::from(255u16)),
            (U256::ZERO, U256::from(1u8) << 255)
        );
        assert_eq!(
            nonce_position(U256::from(256u16)),
            (U256::from(1u8), U256::from(1u8))
        );
        assert_eq!(
            nonce_position(U256::MAX),
            (U256::MAX >> 8, U256::from(1u8) << 255)
        );
    }
}
