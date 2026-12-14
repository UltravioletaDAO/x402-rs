//! Type definitions for the x402 protocol.
//!
//! This mirrors the structures and validation logic from official x402 SDKs (TypeScript/Go).
//! The key objects are `PaymentPayload`, `PaymentRequirements`, `VerifyResponse`, and `SettleResponse`,
//! which encode payment intent, authorization, and the result of verification/settlement.
//!
//! This module supports ERC-3009 style authorization for tokens (EIP-712 typed signatures),
//! and provides serialization logic compatible with external clients.

use alloy::primitives::{Bytes, U256};
use alloy::{hex, sol};
use base64::engine::general_purpose::STANDARD as b64;
use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use rust_decimal::prelude::{FromPrimitive, Zero};
use rust_decimal::Decimal;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use solana_sdk::bs58;
use solana_sdk::pubkey::Pubkey;
use std::borrow::Cow;
use std::fmt;
use std::fmt::{Debug, Display, Formatter};
use std::ops::{Add, Div, Mul, Rem, Sub};
use std::str::FromStr;
use url::Url;

use crate::network::Network;
use crate::timestamp::UnixTimestamp;

/// Represents the protocol version. Supports both v1 and v2 of the x402 protocol.
///
/// # Protocol Versions
/// - **V1**: Original x402 protocol with network enum names (e.g., "base", "solana")
/// - **V2**: Updated protocol using CAIP-2 network identifiers (e.g., "eip155:8453")
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum X402Version {
    /// Version `1` - Legacy format with network enum names
    V1,
    /// Version `2` - CAIP-2 network identifiers and ResourceInfo separation
    V2,
}

impl X402Version {
    /// Returns the numeric value of the protocol version
    pub fn as_u8(&self) -> u8 {
        match self {
            X402Version::V1 => 1,
            X402Version::V2 => 2,
        }
    }
}

impl Serialize for X402Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.as_u8())
    }
}

impl Display for X402Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_u8())
    }
}

#[derive(Debug)]
pub struct X402VersionError(pub u8);

impl Display for X402VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unsupported x402Version: {}", self.0)
    }
}

impl std::error::Error for X402VersionError {}

impl TryFrom<u8> for X402Version {
    type Error = X402VersionError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(X402Version::V1),
            2 => Ok(X402Version::V2),
            _ => Err(X402VersionError(value)),
        }
    }
}

impl<'de> Deserialize<'de> for X402Version {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let num = u8::deserialize(deserializer)?;
        X402Version::try_from(num).map_err(serde::de::Error::custom)
    }
}

/// Enumerates payment schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    /// Standard exact amount transfer (EIP-3009)
    Exact,
    /// Fully Homomorphic Encryption transfer using Zama FHEVM (ERC7984)
    #[serde(rename = "fhe-transfer")]
    FheTransfer,
    /// x402r Escrow scheme - funds held in escrow via PaymentOperator
    #[serde(rename = "escrow")]
    Escrow,
    /// x402r Commerce scheme - functionally identical to Escrow.
    /// Separate variant so /supported advertises both "escrow" and "commerce".
    #[serde(rename = "commerce")]
    Commerce,
    /// Upto scheme - authorize max amount via Permit2, settle actual usage
    #[serde(rename = "upto")]
    Upto,
}

impl Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Scheme::Exact => "exact",
            Scheme::FheTransfer => "fhe-transfer",
            Scheme::Escrow => "escrow",
            Scheme::Commerce => "commerce",
            Scheme::Upto => "upto",
        };
        write!(f, "{s}")
    }
}

/// Enumerates supported stablecoin token types for payment.
///
/// The x402 protocol supports multiple EIP-3009 compatible stablecoins.
/// Each token may have different EIP-712 domain parameters.
///
/// # Decimal Precision
/// All supported stablecoins use 6 decimals (1_000_000 = $1.00).
///
/// # Default Behavior
/// When `token_type` is not specified in a payment request, USDC is used
/// for backward compatibility with existing clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TokenType {
    /// USD Coin by Circle (6 decimals) - Default token
    #[default]
    #[serde(rename = "usdc")]
    Usdc,
    /// Euro Coin by Circle (6 decimals)
    #[serde(rename = "eurc")]
    Eurc,
    /// Agora USD by Agora Finance (6 decimals)
    #[serde(rename = "ausd")]
    Ausd,
    /// PayPal USD by PayPal/Paxos (6 decimals)
    #[serde(rename = "pyusd")]
    Pyusd,
    /// Tether USD (USDT0) by Tether (6 decimals)
    #[serde(rename = "usdt")]
    Usdt,
    /// Global Dollar by Paxos (6 decimals). Primary settlement token on
    /// Robinhood Chain, which has no native Circle USDC.
    #[serde(rename = "usdg")]
    Usdg,
    /// Cloud AUD (8 decimals): one CAUD is one Australian dollar. On Polygon
    /// only, and without EIP-3009 or EIP-2612: `exact` moves it through
    /// Permit2 (`assetTransferMethod: "permit2"`), never anything else.
    #[serde(rename = "caud")]
    Caud,
    /// Ripple USD stablecoin on XRPL (6 decimals). XRPL-only; no EVM deployment.
    #[serde(rename = "rlusd")]
    Rlusd,
    /// Native XRP on the XRP Ledger (6 decimals, integer drops). XRPL-only.
    #[serde(rename = "xrp")]
    Xrp,
    #[serde(rename = "hbar")]
    Hbar,
    #[serde(rename = "hts")]
    Hts,
}

impl TokenType {
    /// The token's USUAL decimals — a default, not an authority.
    ///
    /// # This is wrong on BSC, and knowing that is the point
    ///
    /// Decimals are a property of a DEPLOYMENT, not of a token. USDC is 6
    /// decimals nearly everywhere and **18 on BSC**, so this function returns
    /// the wrong answer there by a factor of 10^12 — in the direction that makes
    /// a total look enormous rather than obviously broken.
    ///
    /// This docstring used to assert "All supported stablecoins use 6 decimals".
    /// That was false while the deployment table three files over already said
    /// otherwise, with a comment. A typed constant reads as authoritative, which
    /// makes a wrong one worse than no constant at all.
    ///
    /// **Prefer [`crate::network::decimals_for_asset`]**, which resolves against
    /// the actual deployment. Use this only where the network genuinely is not
    /// known, and treat the answer as a guess.
    #[must_use]
    pub const fn decimals(&self) -> u8 {
        match self {
            TokenType::Hbar => 8,
            TokenType::Hts => 0,
            TokenType::Usdc => 6,
            TokenType::Eurc => 6,
            TokenType::Ausd => 6,
            TokenType::Pyusd => 6,
            TokenType::Usdt => 6,
            TokenType::Usdg => 6,
            TokenType::Caud => 8,
            TokenType::Rlusd => 6,
            TokenType::Xrp => 6, // 1 XRP = 1_000_000 drops
        }
    }

    /// Returns the ticker symbol for this token (e.g., "USDC", "EURC").
    #[must_use]
    pub const fn symbol(&self) -> &'static str {
        match self {
            TokenType::Hbar => "HBAR",
            TokenType::Hts => "HTS",
            TokenType::Usdc => "USDC",
            TokenType::Eurc => "EURC",
            TokenType::Ausd => "AUSD",
            TokenType::Pyusd => "PYUSD",
            TokenType::Usdt => "USDT",
            TokenType::Usdg => "USDG",
            TokenType::Caud => "CAUD",
            TokenType::Rlusd => "RLUSD",
            TokenType::Xrp => "XRP",
        }
    }

    /// Returns the full display name for this token.
    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        match self {
            TokenType::Hbar => "Hedera",
            TokenType::Hts => "HTS",
            TokenType::Usdc => "USD Coin",
            TokenType::Eurc => "Euro Coin",
            TokenType::Ausd => "Agora USD",
            TokenType::Pyusd => "PayPal USD",
            TokenType::Usdt => "Tether USD",
            TokenType::Usdg => "Global Dollar",
            TokenType::Caud => "Cloud AUD",
            TokenType::Rlusd => "Ripple USD",
            TokenType::Xrp => "XRP",
        }
    }

    /// Returns the currency symbol for display purposes.
    #[must_use]
    pub const fn currency_symbol(&self) -> &'static str {
        match self {
            TokenType::Hbar => "HBAR",
            TokenType::Hts => "HTS",
            TokenType::Usdc => "$",
            TokenType::Eurc => "EUR", // Euro symbol
            TokenType::Ausd => "$",
            TokenType::Pyusd => "$",
            TokenType::Usdt => "$",
            TokenType::Usdg => "$",
            // Australian dollars: not USD-pegged.
            TokenType::Caud => "AUD",
            TokenType::Rlusd => "$",
            TokenType::Xrp => "XRP",
        }
    }

    /// Returns whether this token is fiat-backed.
    #[must_use]
    pub const fn is_fiat_backed(&self) -> bool {
        match self {
            TokenType::Hbar => false,
            TokenType::Hts => false,
            TokenType::Usdc => true,
            TokenType::Eurc => true,
            TokenType::Ausd => true,
            TokenType::Pyusd => true,
            TokenType::Usdt => true,
            TokenType::Usdg => true,
            TokenType::Caud => true,  // AUD-backed
            TokenType::Rlusd => true, // USD-backed stablecoin
            TokenType::Xrp => false,  // Native digital asset, not fiat-backed
        }
    }

    /// Returns a list of all supported token types.
    #[must_use]
    pub const fn all() -> &'static [TokenType] {
        &[
            TokenType::Usdc,
            TokenType::Eurc,
            TokenType::Ausd,
            TokenType::Pyusd,
            TokenType::Usdt,
            TokenType::Usdg,
            TokenType::Caud,
        ]
    }

    /// Returns the EIP-712 domain name for this token.
    ///
    /// This is used in EIP-3009 `transferWithAuthorization` signatures.
    /// The domain name must match exactly what the token contract returns.
    #[must_use]
    pub const fn eip712_name(&self) -> &'static str {
        match self {
            TokenType::Hbar => "",
            TokenType::Hts => "",
            TokenType::Usdc => "USD Coin",
            TokenType::Eurc => "Euro Coin",
            // The domain name on every EVM chain AUSD is registered on; name() answers "AUSD".
            TokenType::Ausd => "Agora Dollar",
            TokenType::Pyusd => "PayPal USD",
            // Note: USDT0 uses different names per network - "USD₮0" (Arbitrum/Optimism),
            // "Tether USD" (Celo) or plain "USDT0" (Monad).
            // The network-specific name is stored in TokenDeployment.eip712
            TokenType::Usdt => "USD\u{20AE}0", // USD₮0 (Unicode TUGRIK SIGN)
            // USDG's on-chain version() getter reverts (Paxos facet dispatcher),
            // so the static domain below is the only reliable source: verified
            // against DOMAIN_SEPARATOR() on Robinhood Chain mainnet and testnet.
            TokenType::Usdg => "Global Dollar",
            // CAUD has no EIP-3009 and no EIP-712 domain of its own: a Permit2
            // payment is signed against Permit2's domain, never the token's.
            TokenType::Caud => "",
            // XRPL tokens do not use EIP-712 (no EVM contract); these are sentinel values.
            TokenType::Rlusd => "",
            TokenType::Xrp => "",
        }
    }

    /// Returns the EIP-712 domain version for this token.
    ///
    /// This is used in EIP-3009 `transferWithAuthorization` signatures.
    /// The version must match exactly what the token contract returns.
    #[must_use]
    pub const fn eip712_version(&self) -> &'static str {
        match self {
            TokenType::Hbar => "",
            TokenType::Hts => "",
            TokenType::Usdc => "2",
            TokenType::Eurc => "2",
            TokenType::Ausd => "1",
            TokenType::Pyusd => "1",
            TokenType::Usdt => "1",
            TokenType::Usdg => "1",
            TokenType::Caud => "",
            // XRPL tokens do not use EIP-712.
            TokenType::Rlusd => "",
            TokenType::Xrp => "",
        }
    }

    /// Returns the EIP-712 domain info for this token as a `TokenDeploymentEip712`.
    ///
    /// Returns `None` for non-EVM tokens that don't use EIP-712.
    #[must_use]
    pub fn eip712_domain(&self) -> TokenDeploymentEip712 {
        TokenDeploymentEip712 {
            name: self.eip712_name().to_string(),
            version: self.eip712_version().to_string(),
        }
    }
}

impl Display for TokenType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.symbol())
    }
}

impl FromStr for TokenType {
    type Err = TokenTypeParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "usdc" => Ok(TokenType::Usdc),
            "eurc" => Ok(TokenType::Eurc),
            "ausd" => Ok(TokenType::Ausd),
            "pyusd" => Ok(TokenType::Pyusd),
            "usdt" => Ok(TokenType::Usdt),
            "usdg" => Ok(TokenType::Usdg),
            "caud" => Ok(TokenType::Caud),
            "rlusd" => Ok(TokenType::Rlusd),
            "xrp" => Ok(TokenType::Xrp),
            "hbar" => Ok(TokenType::Hbar),
            "hts" => Ok(TokenType::Hts),
            _ => Err(TokenTypeParseError(s.to_string())),
        }
    }
}

/// Error returned when parsing an invalid token type string.
#[derive(Debug, Clone, thiserror::Error)]
#[error(
    "Unknown token type: {0}. Supported: usdc, eurc, ausd, pyusd, usdt, usdg, caud, rlusd, xrp"
)]
pub struct TokenTypeParseError(pub String);

/// Represents an EVM signature used in EIP-712 typed data.
/// Serialized as 0x-prefixed hex string.
/// Used to authorize an ERC-3009 transferWithAuthorization.
/// Can contain EOA, EIP-1271, and EIP-6492 signatures.
#[derive(Clone, PartialEq, Eq)]
pub struct EvmSignature(pub Vec<u8>);

impl From<[u8; 65]> for EvmSignature {
    fn from(bytes: [u8; 65]) -> Self {
        EvmSignature(bytes.to_vec())
    }
}

impl From<Bytes> for EvmSignature {
    fn from(bytes: Bytes) -> Self {
        EvmSignature(bytes.to_vec())
    }
}

impl From<EvmSignature> for Bytes {
    fn from(value: EvmSignature) -> Self {
        Bytes::from(value.0)
    }
}

impl Debug for EvmSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EvmSignature(0x{})", hex::encode(self.0.clone()))
    }
}

impl<'de> Deserialize<'de> for EvmSignature {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let bytes = hex::decode(s.trim_start_matches("0x"))
            .map_err(|_| serde::de::Error::custom("Failed to decode EVM signature hex string"))?;

        Ok(EvmSignature(bytes))
    }
}

impl Serialize for EvmSignature {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let hex_string = format!("0x{}", hex::encode(self.0.clone()));
        serializer.serialize_str(&hex_string)
    }
}

/// Represents an EVM address.
///
/// Wrapper around `alloy::primitives::Address`, providing display/serialization support.
/// Used throughout the protocol for typed Ethereum address handling.
#[derive(Debug, Copy, Clone, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct EvmAddress(pub alloy::primitives::Address);

impl Display for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Failed to decode EVM address")]
pub struct EvmAddressDecodingError;

impl FromStr for EvmAddress {
    type Err = EvmAddressDecodingError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let address =
            alloy::primitives::Address::from_str(s).map_err(|_| EvmAddressDecodingError)?;
        Ok(Self(address))
    }
}

impl TryFrom<&str> for EvmAddress {
    type Error = EvmAddressDecodingError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::from_str(value)
    }
}

impl From<EvmAddress> for alloy::primitives::Address {
    fn from(address: EvmAddress) -> Self {
        address.0
    }
}

impl From<alloy::primitives::Address> for EvmAddress {
    fn from(address: alloy::primitives::Address) -> Self {
        EvmAddress(address)
    }
}

impl PartialEq<alloy::primitives::Address> for EvmAddress {
    fn eq(&self, other: &alloy::primitives::Address) -> bool {
        let other = *other;
        self.0 == other
    }
}

/// Represents a 32-byte random nonce, hex-encoded with 0x prefix.
/// Must be exactly 64 hex characters long.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct HexEncodedNonce(pub [u8; 32]);

impl Debug for HexEncodedNonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HexEncodedNonce(0x{})", hex::encode(self.0))
    }
}

impl<'de> Deserialize<'de> for HexEncodedNonce {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;

        static NONCE_REGEX: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"^0x[0-9a-fA-F]{64}$").expect("Invalid nonce regex"));

        if !NONCE_REGEX.is_match(&s) {
            return Err(serde::de::Error::custom("Invalid nonce format"));
        }

        let bytes =
            hex::decode(&s[2..]).map_err(|_| serde::de::Error::custom("Invalid hex in nonce"))?;

        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("Invalid length for nonce"))?;

        Ok(HexEncodedNonce(array))
    }
}

impl Serialize for HexEncodedNonce {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let hex_string = format!("0x{}", hex::encode(self.0));
        serializer.serialize_str(&hex_string)
    }
}

/// EIP-712 structured data for ERC-3009-based authorization.
/// Defines who can transfer how much USDC and when.
#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactEvmPayloadAuthorization {
    pub from: EvmAddress,
    pub to: EvmAddress,
    pub value: TokenAmount,
    pub valid_after: UnixTimestamp,
    pub valid_before: UnixTimestamp,
    pub nonce: HexEncodedNonce,
}

/// Full payload required to authorize an ERC-3009 transfer:
/// includes the signature and the EIP-712 struct.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactEvmPayload {
    pub signature: EvmSignature,
    pub authorization: ExactEvmPayloadAuthorization,
}

/// `payload` of the `exact` scheme on EVM when the asset moves through
/// Permit2 (x402 Foundation `specs/schemes/exact/scheme_exact_evm.md`,
/// "AssetTransferMethod: Permit2"): the payer's signature over a Permit2
/// `PermitWitnessTransferFrom` and the fields it signs.
///
/// Settled by `x402ExactPermit2Proxy.settle` ([`crate::permit2::exact`]),
/// which moves exactly `permitted.amount` of `permitted.token` from `from` to
/// `witness.to`. Defined by the spec for x402 v2 only.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactEvmPermit2Payload {
    pub signature: EvmSignature,
    pub permit2_authorization: ExactPermit2Authorization,
}

/// The signed fields of a Permit2 `exact` payment. Every number is a uint256
/// as a decimal string, as the spec writes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactPermit2Authorization {
    /// The payer: the owner whose tokens Permit2 moves and who signed.
    pub from: EvmAddress,
    pub permitted: ExactPermit2Permitted,
    /// Who may spend the permit: the `exact` Permit2 proxy.
    pub spender: EvmAddress,
    /// Permit2's unordered nonce: spent once, by any settlement.
    pub nonce: TokenAmount,
    /// Unix seconds after which Permit2 refuses the permit.
    pub deadline: TokenAmount,
    pub witness: ExactPermit2Witness,
}

/// The token and the amount the payer lets the proxy move.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactPermit2Permitted {
    pub token: EvmAddress,
    /// In the token's own units (CAUD: 8 decimals).
    pub amount: TokenAmount,
}

/// What the proxy enforces beyond Permit2: where the funds go and from when.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactPermit2Witness {
    /// The recipient: the proxy pays here and nowhere else.
    pub to: EvmAddress,
    /// Unix seconds before which the proxy refuses to settle.
    pub valid_after: TokenAmount,
}

/// How an `exact` EVM token is moved, as `/supported` announces it and the
/// spec's `extra.assetTransferMethod` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetTransferMethod {
    /// ERC-3009 `transferWithAuthorization`.
    Eip3009,
    /// Permit2 `permitWitnessTransferFrom`, through the `exact` Permit2 proxy.
    Permit2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactSolanaPayload {
    pub transaction: String,
}

/// Solana settlement account payload for custodial wallets (Crossmint).
///
/// Custodial wallets can only `sendTransaction` (sign+submit atomically),
/// not `signTransaction`. The wallet submits the USDC transfer directly,
/// then provides proof + a secret key for the facilitator to sweep funds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementAccountPayload {
    /// On-chain transaction signature (base58-encoded, already confirmed)
    pub transaction_signature: String,
    /// Secret key of the settlement account (base58-encoded, 64 bytes).
    /// Used by the facilitator to sweep USDC from the settlement account to payTo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settle_secret_key: Option<String>,
    /// Where to send SOL rent when closing the settlement ATA.
    /// Defaults to the facilitator's address if not provided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settlement_rent_destination: Option<String>,
}

/// NEAR payment payload containing a base64-encoded SignedDelegateAction (NEP-366).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactNearPayload {
    /// Base64-encoded borsh-serialized SignedDelegateAction
    pub signed_delegate_action: String,
}

/// Payload for Stellar/Soroban payments using pre-signed authorization entries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactStellarPayload {
    /// Stellar account paying (G... address)
    pub from: String,
    /// Stellar account receiving payment (G... address)
    pub to: String,
    /// Payment amount in stroops (1 USDC = 10^7 stroops for Stellar)
    pub amount: String,
    /// Token contract address (C... for USDC SAC contract)
    pub token_contract: String,
    /// Pre-authorized invocation signature (base64-encoded XDR)
    pub authorization_entry_xdr: String,
    /// Client-provided nonce (for replay protection)
    pub nonce: u64,
    /// Signature expiration ledger number
    pub signature_expiration_ledger: u32,
}

/// Payload for XRPL payments: a pre-signed XRPL transaction blob (t54 scheme).
///
/// Unlike Stellar's decomposed authorization entry, the XRPL t54 wire contract
/// carries a single hex-encoded, fully-signed XRPL transaction blob. All
/// payment-level fields (payTo, amount, asset, issuer, invoiceId, sourceTag)
/// come from `PaymentRequirements`/`extra`, not the payload; the provider
/// re-derives payer/amount/destination by decoding the blob during verify.
///
/// `#[serde(rename_all = "camelCase")]` makes the field serialize as
/// `signedTxBlob`, matching t54's `payload` object.
#[cfg(feature = "xrpl")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactXrplPayload {
    /// Hex-encoded, fully-signed XRPL transaction blob.
    pub signed_tx_blob: String,
}

/// Payload for Algorand payments using atomic transaction groups.
///
/// Implements the GoPlausible x402-avm specification for gasless payments:
/// 1. Client creates an atomic transaction group: [fee_tx, asa_transfer]
/// 2. Client signs only the ASA transfer (index 1) with their wallet
/// 3. Client sends the partially-signed group to facilitator
/// 4. Facilitator verifies the ASA transfer and signs the fee transaction
/// 5. Facilitator submits the complete atomic group
///
/// Key benefits of atomic groups:
/// - Gasless: User pays ZERO ALGO (facilitator pays all fees via fee pooling)
/// - Atomic: Both transactions succeed or both fail
/// - Secure: Facilitator only signs a zero-value fee transaction
#[cfg(feature = "algorand")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactAlgorandPayload {
    /// Index of the payment transaction within the atomic group (typically 1).
    /// The fee transaction is at index 0, signed by the facilitator.
    pub payment_index: usize,
    /// Array of base64-encoded msgpack transactions forming the atomic group.
    /// Format: [unsigned_fee_tx, signed_asa_transfer]
    /// - payment_group[0]: Unsigned fee transaction (facilitator will sign)
    /// - payment_group[1]: Signed ASA transfer (client already signed)
    pub payment_group: Vec<String>,
}

/// Payload for Sui payments using sponsored transactions.
///
/// Implements Sui's native gas sponsorship for gasless payments:
/// 1. Client creates a TransactionData for USDC transfer
/// 2. Client signs the transaction with their wallet
/// 3. Client sends the transaction bytes and signature to facilitator
/// 4. Facilitator adds gas sponsorship and co-signs
/// 5. Facilitator submits the sponsored transaction
///
/// Key benefits of Sui sponsorship:
/// - Gasless: User pays ZERO SUI (facilitator pays all gas)
/// - Protocol-level: Native support, no smart contract wrappers needed
/// - Secure: Client signature only authorizes their specific transfer
#[cfg(feature = "sui")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactSuiPayload {
    /// BCS-encoded transaction bytes (base64).
    /// Contains the USDC transfer from sender to recipient.
    pub transaction_bytes: String,
    /// Client's signature on the transaction (base64).
    /// Signs the transaction intent message using their Sui keypair.
    pub sender_signature: String,
    /// Sender's Sui address (0x-prefixed 64 hex chars).
    pub from: String,
    /// Recipient's Sui address (0x-prefixed 64 hex chars).
    pub to: String,
    /// Amount to transfer in token base units (USDC uses 6 decimals).
    pub amount: String,
    /// USDC coin object ID to transfer from (0x-prefixed 64 hex chars).
    pub coin_object_id: String,
}

/// `payload` of the `exact` scheme on Stellar as the x402 Foundation specifies
/// it (`specs/schemes/exact/scheme_exact_stellar.md`): the client's whole
/// transaction, one `invokeHostFunction` calling `transfer(from, to, amount)`
/// with the payer's signed authorization entry, as base64 XDR. Everything the
/// [`ExactStellarPayload`] declares beside its entry is read out of it.
///
/// Never read from a body by the untagged [`ExactPaymentPayload`]: it has the
/// shape of [`ExactSolanaPayload`]. Only
/// [`crate::types_v2::SpecV2Request`] builds it, once the network says Stellar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExactStellarTransactionPayload {
    /// Base64 XDR of a `TransactionEnvelope`.
    pub transaction: String,
}

/// `payload` of the `exact` scheme on Sui as the x402 Foundation specifies it
/// (`specs/schemes/exact/scheme_exact_sui.md`): the transaction and the
/// sender's signature over it, nothing else. Sender, recipient, amount and
/// coin are read out of the transaction.
///
/// Built only by [`crate::types_v2::SpecV2Request`], like
/// [`ExactStellarTransactionPayload`].
#[cfg(feature = "sui")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExactSuiTransactionPayload {
    /// Base64 of the sender's `Signature` (`flag || sig || pk`).
    pub signature: String,
    /// Base64 BCS of the `TransactionData`.
    pub transaction: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExactPaymentPayload {
    Evm(ExactEvmPayload),
    /// The `exact` EVM payload whose asset moves through Permit2. It needs a
    /// `permit2Authorization`, which no other payload has, so it reads no body
    /// the variants beside it read; right after [`Self::Evm`] so a body that
    /// carries both keys stays EIP-3009.
    EvmPermit2(ExactEvmPermit2Payload),
    Solana(ExactSolanaPayload),
    #[cfg(feature = "hedera")]
    #[serde(skip_deserializing)]
    Hedera(crate::chain::hedera::wire::ExactHederaPayload),
    /// The Foundation spec's Stellar payload. Skipped by deserialization:
    /// `{"transaction"}` would otherwise be read as [`Self::Solana`]'s twin.
    #[serde(skip_deserializing)]
    StellarTransaction(ExactStellarTransactionPayload),
    /// The Foundation spec's Sui payload, skipped for the same reason.
    #[cfg(feature = "sui")]
    #[serde(skip_deserializing)]
    SuiTransaction(ExactSuiTransactionPayload),
    Near(ExactNearPayload),
    Stellar(ExactStellarPayload),
    #[cfg(feature = "xrpl")]
    Xrpl(ExactXrplPayload),
    #[cfg(feature = "algorand")]
    Algorand(ExactAlgorandPayload),
    #[cfg(feature = "sui")]
    Sui(ExactSuiPayload),
    /// Settlement account payload for custodial wallets (Crossmint).
    /// Must be AFTER Solana variant so serde tries standard payload first.
    SolanaSettlementAccount(SettlementAccountPayload),
}

/// Describes a signed request to transfer a specific amount of funds on-chain.
/// Includes the scheme, network, and signed payload contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentPayload {
    pub x402_version: X402Version,
    pub scheme: Scheme,
    /// Written either way: `"base"` or `"eip155:8453"`. One of the two entry
    /// points where a network name arrives from the wire -- see
    /// [`crate::network::deserialize_v1_or_caip2`] for why both are accepted
    /// and why that is an alias rather than a normalisation. The other is
    /// [`PaymentRequirements::network`]; serialisation is unchanged and always
    /// emits the v1 name.
    #[serde(deserialize_with = "crate::network::deserialize_v1_or_caip2")]
    pub network: Network,
    pub payload: ExactPaymentPayload,
}

/// Error returned when decoding a base64-encoded [`PaymentPayload`] fails.
///
/// This error type is used by a payment-gated endpoint or a facilitator to signal that the client-supplied
/// `X-Payment` header could not be decoded into a valid [`PaymentPayload`].
#[derive(Debug, thiserror::Error)]
pub enum PaymentPayloadB64DecodingError {
    /// The input bytes were not valid base64.
    #[error("base64 decode error: {0}")]
    Base64Decode(#[from] base64::DecodeError),

    /// The decoded bytes could not be interpreted as a UTF-8 JSON string.
    #[error("utf-8 decode error: {0}")]
    Utf8(#[from] std::str::Utf8Error),

    /// The JSON structure was invalid or did not conform to [`PaymentPayload`].
    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
}

impl TryFrom<Base64Bytes<'_>> for PaymentPayload {
    type Error = PaymentPayloadB64DecodingError;

    fn try_from(value: Base64Bytes) -> Result<Self, Self::Error> {
        let decoded = value.decode()?;
        serde_json::from_slice(&decoded).map_err(PaymentPayloadB64DecodingError::from)
    }
}

/// A precise on-chain token amount in base units (e.g., USDC with 6 decimals).
/// Represented as a stringified `U256` in JSON to prevent precision loss.
#[derive(Debug, Copy, Clone, PartialEq, Ord, PartialOrd, Eq, Hash)]
pub struct TokenAmount(pub U256);

impl TokenAmount {
    /// Computes the absolute difference between `self` and `other`.
    ///
    /// Returns $\left\vert \mathtt{self} - \mathtt{other} \right\vert$.
    #[must_use]
    pub fn abs_diff(self, other: Self) -> Self {
        Self(self.0.abs_diff(other.0))
    }

    /// Computes `self + rhs`, returning [`None`] if overflow occurred.
    #[must_use]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Computes `-self`, returning [`None`] unless `self == 0`.
    #[must_use]
    pub const fn checked_neg(self) -> Option<Self> {
        match self.0.checked_neg() {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Computes `self - rhs`, returning [`None`] if overflow occurred.
    #[must_use]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Calculates $\mod{\mathtt{self} + \mathtt{rhs}}_{2^{BITS}}$.
    ///
    /// Returns a tuple of the addition along with a boolean indicating whether
    /// an arithmetic overflow would occur. If an overflow would have occurred
    /// then the wrapped value is returned.
    #[must_use]
    pub const fn overflowing_add(self, rhs: Self) -> (Self, bool) {
        let add = self.0.overflowing_add(rhs.0);
        (Self(add.0), add.1)
    }

    /// Calculates $\mod{-\mathtt{self}}_{2^{BITS}}$.
    ///
    /// Returns `!self + 1` using wrapping operations to return the value that
    /// represents the negation of this unsigned value. Note that for positive
    /// unsigned values overflow always occurs, but negating 0 does not
    /// overflow.
    #[must_use]
    pub const fn overflowing_neg(self) -> (Self, bool) {
        let neg = self.0.overflowing_neg();
        (Self(neg.0), neg.1)
    }

    /// Calculates $\mod{\mathtt{self} - \mathtt{rhs}}_{2^{BITS}}$.
    ///
    /// Returns a tuple of the subtraction along with a boolean indicating
    /// whether an arithmetic overflow would occur. If an overflow would have
    /// occurred then the wrapped value is returned.
    #[must_use]
    pub const fn overflowing_sub(self, rhs: Self) -> (Self, bool) {
        let sub = self.0.overflowing_sub(rhs.0);
        (Self(sub.0), sub.1)
    }

    /// Computes `self + rhs`, saturating at the numeric bounds instead of
    /// overflowing.
    #[must_use]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    /// Computes `self - rhs`, saturating at the numeric bounds instead of
    /// overflowing
    #[must_use]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    /// Computes `self + rhs`, wrapping around at the boundary of the type.
    #[must_use]
    pub const fn wrapping_add(self, rhs: Self) -> Self {
        Self(self.0.wrapping_add(rhs.0))
    }

    /// Computes `-self`, wrapping around at the boundary of the type.
    #[must_use]
    pub const fn wrapping_neg(self) -> Self {
        self.overflowing_neg().0
    }

    /// Computes `self - rhs`, wrapping around at the boundary of the type.
    #[must_use]
    pub const fn wrapping_sub(self, rhs: Self) -> Self {
        self.overflowing_sub(rhs).0
    }

    /// Computes `self * rhs`, returning [`None`] if overflow occurred.
    #[inline(always)]
    #[must_use]
    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        match self.overflowing_mul(rhs) {
            (value, false) => Some(value),
            _ => None,
        }
    }

    /// Calculates the multiplication of self and rhs.
    ///
    /// Returns a tuple of the multiplication along with a boolean indicating
    /// whether an arithmetic overflow would occur. If an overflow would have
    /// occurred then the wrapped value is returned.
    #[inline]
    #[must_use]
    pub fn overflowing_mul(self, rhs: Self) -> (Self, bool) {
        let (mul, overflow) = self.0.overflowing_mul(rhs.0);
        (Self(mul), overflow)
    }

    /// Computes `self * rhs`, saturating at the numeric bounds instead of
    /// overflowing.
    #[inline(always)]
    #[must_use]
    pub fn saturating_mul(self, rhs: Self) -> Self {
        Self(self.0.saturating_mul(rhs.0))
    }

    /// Computes `self * rhs`, wrapping around at the boundary of the type.
    #[inline(always)]
    #[must_use]
    pub fn wrapping_mul(self, rhs: Self) -> Self {
        Self(self.0.wrapping_mul(rhs.0))
    }

    /// Computes the inverse modulo $2^{\mathtt{BITS}}$ of `self`, returning
    /// [`None`] if the inverse does not exist.
    #[inline]
    #[must_use]
    pub fn inv_ring(self) -> Option<Self> {
        self.0.inv_ring().map(Self)
    }

    /// Computes `self / rhs`, returning [`None`] if `rhs == 0`.
    #[inline]
    #[must_use]
    #[allow(clippy::missing_const_for_fn)] // False positive
    pub fn checked_div(self, rhs: Self) -> Option<Self> {
        self.0.checked_div(rhs.0).map(Self)
    }

    /// Computes `self % rhs`, returning [`None`] if `rhs == 0`.
    #[inline]
    #[must_use]
    #[allow(clippy::missing_const_for_fn)] // False positive
    pub fn checked_rem(self, rhs: Self) -> Option<Self> {
        self.0.checked_rem(rhs.0).map(Self)
    }

    /// Computes `self / rhs` rounding up.
    ///
    /// # Panics
    ///
    /// Panics if `rhs == 0`.
    #[inline]
    #[must_use]
    #[track_caller]
    pub fn div_ceil(self, rhs: Self) -> Self {
        Self(self.0.div_ceil(rhs.0))
    }

    /// Computes `self / rhs` and `self % rhs`.
    ///
    /// # Panics
    ///
    /// Panics if `rhs == 0`.
    #[inline]
    #[must_use]
    #[track_caller]
    pub fn div_rem(self, rhs: Self) -> (Self, Self) {
        let (d, m) = self.0.div_rem(rhs.0);
        (Self(d), Self(m))
    }

    /// Computes `self / rhs` rounding down.
    ///
    /// # Panics
    ///
    /// Panics if `rhs == 0`.
    #[inline]
    #[must_use]
    #[track_caller]
    pub fn wrapping_div(self, rhs: Self) -> Self {
        self.div_rem(rhs).0
    }

    /// Computes `self % rhs`.
    ///
    /// # Panics
    ///
    /// Panics if `rhs == 0`.
    #[inline]
    #[must_use]
    #[track_caller]
    pub fn wrapping_rem(self, rhs: Self) -> Self {
        self.div_rem(rhs).1
    }
}

impl From<TokenAmount> for U256 {
    fn from(value: TokenAmount) -> Self {
        value.0
    }
}

impl From<U256> for TokenAmount {
    fn from(value: U256) -> Self {
        TokenAmount(value)
    }
}

impl<T: Into<TokenAmount>> Add<T> for TokenAmount {
    type Output = TokenAmount;

    fn add(self, rhs: T) -> Self::Output {
        self.wrapping_add(rhs.into())
    }
}

impl<T: Into<TokenAmount>> Sub<T> for TokenAmount {
    type Output = TokenAmount;
    fn sub(self, rhs: T) -> Self::Output {
        self.wrapping_sub(rhs.into())
    }
}

impl<T: Into<TokenAmount>> Mul<T> for TokenAmount {
    type Output = TokenAmount;
    fn mul(self, rhs: T) -> Self::Output {
        self.wrapping_mul(rhs.into())
    }
}

impl<T: Into<TokenAmount>> Div<T> for TokenAmount {
    type Output = TokenAmount;
    fn div(self, rhs: T) -> Self::Output {
        self.wrapping_div(rhs.into())
    }
}

impl<T: Into<TokenAmount>> Rem<T> for TokenAmount {
    type Output = TokenAmount;
    fn rem(self, rhs: T) -> Self::Output {
        self.wrapping_rem(rhs.into())
    }
}

impl Zero for TokenAmount {
    fn zero() -> Self {
        TokenAmount(U256::from(0))
    }

    fn is_zero(&self) -> bool {
        self.0.is_zero()
    }
}

impl<'de> Deserialize<'de> for TokenAmount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let string = String::deserialize(deserializer)?;
        let value = U256::from_str(&string).map_err(serde::de::Error::custom)?;
        Ok(TokenAmount(value))
    }
}

impl Serialize for TokenAmount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl Display for TokenAmount {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u128> for TokenAmount {
    fn from(value: u128) -> Self {
        TokenAmount(U256::from(value))
    }
}

impl From<u64> for TokenAmount {
    fn from(value: u64) -> Self {
        TokenAmount(U256::from(value))
    }
}

/// Represents either an EVM address (0x...), or an off-chain address, Solana address, or NEAR account.
/// The format is used for routing settlement.
#[derive(Debug, Hash, Clone, PartialEq, Eq)]
pub enum MixedAddress {
    /// EVM address
    Evm(EvmAddress),
    /// Off-chain address in `^[A-Za-z0-9][A-Za-z0-9-]{0,34}[A-Za-z0-9]$` format.
    Offchain(String),
    Solana(Pubkey),
    /// NEAR Protocol account ID (e.g., "alice.near" or implicit hex account)
    Near(String),
    #[cfg(feature = "hedera")]
    Hedera(crate::chain::hedera::id::EntityId),
    /// Stellar contract ID (C...) or account ID (G...)
    Stellar(String),
    /// XRPL classic account address (r...)
    #[cfg(feature = "xrpl")]
    Xrpl(String),
    /// Algorand address (58-character base32-encoded)
    Algorand(String),
    /// Sui address (32-byte hex with 0x prefix) or object type ID (package::module::Type)
    #[cfg(feature = "sui")]
    Sui(String),
}

#[macro_export]
macro_rules! address_evm {
    ($s:literal) => {
        $crate::types::MixedAddress::Evm(
            $crate::__reexports::alloy::primitives::address!($s).into(),
        )
    };
}

#[macro_export]
macro_rules! address_sol {
    ($s:literal) => {
        $crate::types::MixedAddress::Solana($crate::__reexports::solana_sdk::pubkey!($s))
    };
}

impl From<Pubkey> for MixedAddress {
    fn from(value: Pubkey) -> Self {
        MixedAddress::Solana(value)
    }
}

impl From<alloy::primitives::Address> for MixedAddress {
    fn from(value: alloy::primitives::Address) -> Self {
        MixedAddress::Evm(value.into())
    }
}

impl TryFrom<MixedAddress> for alloy::primitives::Address {
    type Error = MixedAddressError;

    fn try_from(value: MixedAddress) -> Result<Self, Self::Error> {
        match value {
            MixedAddress::Evm(address) => Ok(address.into()),
            MixedAddress::Offchain(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Solana(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Near(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "hedera")]
            MixedAddress::Hedera(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Stellar(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "xrpl")]
            MixedAddress::Xrpl(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Algorand(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "sui")]
            MixedAddress::Sui(_) => Err(MixedAddressError::NotEvmAddress),
        }
    }
}

impl From<EvmAddress> for MixedAddress {
    fn from(address: EvmAddress) -> Self {
        MixedAddress::Evm(address)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MixedAddressError {
    #[error("Not an EVM address")]
    NotEvmAddress,
    #[error("Invalid address format")]
    InvalidAddressFormat,
}

impl TryInto<EvmAddress> for MixedAddress {
    type Error = MixedAddressError;

    fn try_into(self) -> Result<EvmAddress, Self::Error> {
        match self {
            MixedAddress::Evm(address) => Ok(address),
            MixedAddress::Offchain(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Solana(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Near(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "hedera")]
            MixedAddress::Hedera(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Algorand(_) => Err(MixedAddressError::NotEvmAddress),
            MixedAddress::Stellar(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "xrpl")]
            MixedAddress::Xrpl(_) => Err(MixedAddressError::NotEvmAddress),
            #[cfg(feature = "sui")]
            MixedAddress::Sui(_) => Err(MixedAddressError::NotEvmAddress),
        }
    }
}

impl Display for MixedAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MixedAddress::Evm(address) => write!(f, "{address}"),
            MixedAddress::Offchain(address) => write!(f, "{address}"),
            MixedAddress::Solana(pubkey) => write!(f, "{pubkey}"),
            MixedAddress::Near(account_id) => write!(f, "{account_id}"),
            #[cfg(feature = "hedera")]
            MixedAddress::Hedera(account_id) => write!(f, "{account_id}"),
            MixedAddress::Stellar(address) => write!(f, "{address}"),
            #[cfg(feature = "xrpl")]
            MixedAddress::Xrpl(address) => write!(f, "{address}"),
            MixedAddress::Algorand(address) => write!(f, "{address}"),
            #[cfg(feature = "sui")]
            MixedAddress::Sui(address) => write!(f, "{address}"),
        }
    }
}

impl<'de> Deserialize<'de> for MixedAddress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        static OFFCHAIN_ADDRESS_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]{0,34}[A-Za-z0-9]$")
                .expect("Invalid regex for offchain address")
        });

        // NEAR account ID regex: implicit (64 hex chars) or named (.near, .testnet, etc.)
        static NEAR_ACCOUNT_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^([a-f0-9]{64}|([a-z0-9_-]+\.)+([a-z0-9_-]+))$")
                .expect("Invalid regex for NEAR account")
        });

        // Stellar address regex: G... (accounts) or C... (contracts), 56 chars base32
        static STELLAR_ADDRESS_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^[GC][A-Z2-7]{55}$").expect("Invalid regex for Stellar address")
        });

        // Algorand address regex: 58-character base32 (uppercase letters A-Z, digits 2-7)
        static ALGORAND_ADDRESS_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^[A-Z2-7]{58}$").expect("Invalid regex for Algorand address")
        });

        // XRPL classic address regex: 'r' prefix + base58 (Ripple alphabet, no 0OIl).
        // Length 25-35 chars total. Checked before the permissive Offchain fallback.
        #[cfg(feature = "xrpl")]
        static XRPL_ADDRESS_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^r[1-9A-HJ-NP-Za-km-z]{24,34}$").expect("Invalid regex for XRPL address")
        });

        // Sui address regex: 0x-prefixed 64 hex chars, or object type ID (package::module::Type)
        #[cfg(feature = "sui")]
        static SUI_ADDRESS_REGEX: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"^(0x[a-fA-F0-9]{64}|0x[a-fA-F0-9]{64}::[a-zA-Z_][a-zA-Z0-9_]*::[a-zA-Z_][a-zA-Z0-9_]*)$")
                .expect("Invalid regex for Sui address")
        });

        let s = String::deserialize(deserializer)?;
        // 1) EVM address (e.g., 0x... 20 bytes, hex)
        if let Ok(addr) = EvmAddress::from_str(&s) {
            return Ok(MixedAddress::Evm(addr));
        }
        // 2) Solana Pubkey (base58, 32 bytes)
        if let Ok(pk) = Pubkey::from_str(&s) {
            return Ok(MixedAddress::Solana(pk));
        }
        // 3) NEAR account ID (implicit 64 hex or named like "alice.near")
        if NEAR_ACCOUNT_REGEX.is_match(&s) {
            return Ok(MixedAddress::Near(s));
        }
        // 4) Stellar address (G... accounts or C... contracts, 56 chars base32)
        if STELLAR_ADDRESS_REGEX.is_match(&s) {
            return Ok(MixedAddress::Stellar(s));
        }
        // 5) Algorand address (58 chars base32)
        if ALGORAND_ADDRESS_REGEX.is_match(&s) {
            return Ok(MixedAddress::Algorand(s));
        }
        // 6) XRPL classic address ('r' + base58, Ripple alphabet).
        // Placed before the permissive Offchain fallback (which would also match).
        // Does not collide with Solana (base58 -> 32 bytes; XRPL decodes to 25)
        // nor Stellar ([GC]...) nor Algorand (uppercase base32).
        #[cfg(feature = "xrpl")]
        if XRPL_ADDRESS_REGEX.is_match(&s) {
            return Ok(MixedAddress::Xrpl(s));
        }
        // 7) Sui address (0x-prefixed 64 hex or object type ID)
        #[cfg(feature = "sui")]
        if SUI_ADDRESS_REGEX.is_match(&s) {
            return Ok(MixedAddress::Sui(s));
        }
        // 8) Off-chain address by regex
        if OFFCHAIN_ADDRESS_REGEX.is_match(&s) {
            return Ok(MixedAddress::Offchain(s));
        }
        Err(serde::de::Error::custom("Invalid address format"))
    }
}

impl Serialize for MixedAddress {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            MixedAddress::Evm(addr) => serializer.serialize_str(&addr.to_string()),
            MixedAddress::Offchain(s) => serializer.serialize_str(s),
            MixedAddress::Solana(pubkey) => serializer.serialize_str(pubkey.to_string().as_str()),
            MixedAddress::Near(account_id) => serializer.serialize_str(account_id),
            #[cfg(feature = "hedera")]
            MixedAddress::Hedera(account_id) => serializer.collect_str(account_id),
            MixedAddress::Stellar(address) => serializer.serialize_str(address),
            #[cfg(feature = "xrpl")]
            MixedAddress::Xrpl(address) => serializer.serialize_str(address),
            MixedAddress::Algorand(address) => serializer.serialize_str(address),
            #[cfg(feature = "sui")]
            MixedAddress::Sui(address) => serializer.serialize_str(address),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransactionHash {
    /// A 32-byte EVM transaction hash, encoded as 0x-prefixed hex string.
    Evm([u8; 32]),
    Solana([u8; 64]),
    /// A 32-byte NEAR transaction hash (CryptoHash), encoded as base58.
    Near([u8; 32]),
    /// A 32-byte Stellar transaction hash, encoded as 64-character hex string.
    Stellar([u8; 32]),
    /// A 32-byte XRPL transaction hash, encoded as 64-character hex string.
    ///
    /// NOTE: XRPL tx hashes are byte-for-byte identical on the wire to
    /// `TransactionHash::Stellar` (both bare 64-hex / 32 bytes). To avoid an
    /// ambiguous `Deserialize` (first-match-wins would decode as `Stellar`),
    /// this variant is emitted by the settle path (Serialize/Display) but is
    /// intentionally NOT decoded by the shared 64-hex `Deserialize` branch.
    #[cfg(feature = "xrpl")]
    Xrpl([u8; 32]),
    /// A 52-character Algorand transaction ID, encoded as base32.
    Algorand(String),
    #[cfg(feature = "hedera")]
    Hedera(String),
    /// Sui transaction digest (base58-encoded 32 bytes).
    #[cfg(feature = "sui")]
    Sui(String),
}

impl<'de> Deserialize<'de> for TransactionHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;

        static EVM_TX_HASH_REGEX: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"^0x[0-9a-fA-F]{64}$").expect("invalid regex"));

        #[cfg(feature = "hedera")]
        if crate::chain::hedera::id::valid_transaction_id(&s) { return Ok(TransactionHash::Hedera(s)); }
        // EVM: 0x-prefixed, 32 bytes hex
        if EVM_TX_HASH_REGEX.is_match(&s) {
            let bytes = hex::decode(s.trim_start_matches("0x"))
                .map_err(|_| serde::de::Error::custom("Invalid hex in transaction hash"))?;
            let array: [u8; 32] = bytes.try_into().map_err(|_| {
                serde::de::Error::custom("Transaction hash must be exactly 32 bytes")
            })?;
            return Ok(TransactionHash::Evm(array));
        }

        // Stellar: 64-character hex string (no 0x prefix, 32 bytes)
        static STELLAR_TX_HASH_REGEX: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"^[0-9a-fA-F]{64}$").expect("invalid regex"));

        if STELLAR_TX_HASH_REGEX.is_match(&s) {
            let bytes = hex::decode(&s)
                .map_err(|_| serde::de::Error::custom("Invalid hex in Stellar transaction hash"))?;
            let array: [u8; 32] = bytes.try_into().map_err(|_| {
                serde::de::Error::custom("Stellar transaction hash must be exactly 32 bytes")
            })?;
            return Ok(TransactionHash::Stellar(array));
        }

        // Solana: base58 string, decodes to exactly 64 bytes
        if let Ok(bytes) = bs58::decode(&s).into_vec() {
            if bytes.len() == 64 {
                let array: [u8; 64] = bytes.try_into().unwrap(); // safe after length check
                return Ok(TransactionHash::Solana(array));
            }
            // NEAR: base58 string, decodes to exactly 32 bytes (CryptoHash)
            if bytes.len() == 32 {
                let array: [u8; 32] = bytes.try_into().unwrap(); // safe after length check
                return Ok(TransactionHash::Near(array));
            }
        }

        // Algorand: 52-character base32 string (uppercase letters A-Z and digits 2-7)
        static ALGORAND_TX_ID_REGEX: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"^[A-Z2-7]{52}$").expect("invalid regex"));

        if ALGORAND_TX_ID_REGEX.is_match(&s) {
            return Ok(TransactionHash::Algorand(s));
        }

        // Sui: Base58 transaction digest (44 characters)
        #[cfg(feature = "sui")]
        {
            static SUI_TX_DIGEST_REGEX: Lazy<Regex> = Lazy::new(|| {
                Regex::new(r"^[123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{43,44}$")
                    .expect("invalid regex")
            });
            if SUI_TX_DIGEST_REGEX.is_match(&s) {
                return Ok(TransactionHash::Sui(s));
            }
        }

        Err(serde::de::Error::custom("Invalid transaction hash format"))
    }
}

impl Serialize for TransactionHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            #[cfg(feature = "hedera")]
            TransactionHash::Hedera(id) => serializer.serialize_str(id),
            TransactionHash::Evm(bytes) => {
                let hex_string = format!("0x{}", hex::encode(bytes));
                serializer.serialize_str(&hex_string)
            }
            TransactionHash::Solana(bytes) => {
                let b58_string = bs58::encode(bytes).into_string();
                serializer.serialize_str(&b58_string)
            }
            TransactionHash::Near(bytes) => {
                let b58_string = bs58::encode(bytes).into_string();
                serializer.serialize_str(&b58_string)
            }
            TransactionHash::Stellar(bytes) => {
                // Stellar uses hex encoding without 0x prefix
                serializer.serialize_str(&hex::encode(bytes))
            }
            #[cfg(feature = "xrpl")]
            TransactionHash::Xrpl(bytes) => {
                // XRPL uses hex encoding without 0x prefix (identical to Stellar)
                serializer.serialize_str(&hex::encode(bytes))
            }
            TransactionHash::Algorand(tx_id) => {
                // Algorand uses base32 string directly
                serializer.serialize_str(tx_id)
            }
            #[cfg(feature = "sui")]
            TransactionHash::Sui(digest) => {
                // Sui uses base58 string directly
                serializer.serialize_str(digest)
            }
        }
    }
}

impl Display for TransactionHash {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(feature = "hedera")]
            TransactionHash::Hedera(id) => write!(f, "{id}"),
            TransactionHash::Evm(bytes) => {
                write!(f, "0x{}", hex::encode(bytes))
            }
            TransactionHash::Solana(bytes) => {
                write!(f, "{}", bs58::encode(bytes).into_string())
            }
            TransactionHash::Near(bytes) => {
                write!(f, "{}", bs58::encode(bytes).into_string())
            }
            TransactionHash::Stellar(bytes) => {
                write!(f, "{}", hex::encode(bytes))
            }
            #[cfg(feature = "xrpl")]
            TransactionHash::Xrpl(bytes) => {
                write!(f, "{}", hex::encode(bytes))
            }
            TransactionHash::Algorand(tx_id) => {
                write!(f, "{}", tx_id)
            }
            #[cfg(feature = "sui")]
            TransactionHash::Sui(digest) => {
                write!(f, "{}", digest)
            }
        }
    }
}

/// Requirements set by the payment-gated endpoint for an acceptable payment.
/// This includes min/max amounts, recipient, asset, network, and metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRequirements {
    pub scheme: Scheme,
    /// Written either way: `"base"` or `"eip155:8453"`. See
    /// [`crate::network::deserialize_v1_or_caip2`]. This is the field a
    /// merchant's 402 body and our own Bazaar catalog fill in, and the catalog
    /// is 100% CAIP-2.
    #[serde(deserialize_with = "crate::network::deserialize_v1_or_caip2")]
    pub network: Network,
    pub max_amount_required: TokenAmount,
    pub resource: Url,
    pub description: String,
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    pub pay_to: MixedAddress,
    pub max_timeout_seconds: u64,
    pub asset: MixedAddress,
    #[serde(
        default,
        deserialize_with = "crate::json_depth::deserialize_bounded_extra"
    )]
    pub extra: Option<serde_json::Value>,
}

impl PaymentRequirements {
    /// Returns the [`TokenAsset`] that identifies the token required for payment.
    ///
    /// This includes the ERC-20 contract address and the associated network.
    /// It can be used for comparisons, lookups, or matching against maximum allowed token amounts.
    ///
    /// # Panics
    ///
    /// Panics if the internal `asset` field cannot be converted into an [`EvmAddress`].
    /// This should not occur if `asset` was originally derived from a valid address.
    ///
    /// # Example
    /// ```ignore
    /// use x402_rs::types::{PaymentRequirements, TokenAsset};
    ///
    /// let reqs: PaymentRequirements = /* from parsed response or constructed */;
    /// let token: TokenAsset = reqs.token_asset();
    /// ```
    #[allow(dead_code)] // Public for consumption by downstream crates.
    pub fn token_asset(&self) -> TokenAsset {
        TokenAsset {
            address: self.asset.clone(),
            network: self.network,
        }
    }
}

/// Wrapper for a payment payload and requirements sent by the client to a facilitator
/// to be verified.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequest {
    pub x402_version: X402Version,
    pub payment_payload: PaymentPayload,
    pub payment_requirements: PaymentRequirements,
}

impl Display for VerifyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "VerifyRequest(version={:?}, payment_payload={:?}, payment_requirements={:?})",
            self.x402_version, self.payment_payload, self.payment_requirements
        )
    }
}

impl VerifyRequest {
    pub fn network(&self) -> Network {
        self.payment_payload.network
    }
}

/// Wrapper for a payment payload and requirements sent by the client
/// to be used for settlement.
pub type SettleRequest = VerifyRequest;

/// Why a payment was rejected.
///
/// On the wire this is always a **snake_case token string**, never `null` and
/// never an object. That is worth stating because it was not always true: the
/// enum used to derive `Serialize` with `#[serde(untagged)]`, and an untagged
/// unit variant serialises as `null` -- so all four fixed reasons went out as
/// `"invalidReason": null` and `#[serde(rename = ...)]` never applied. Three
/// genuinely different rejections (network mismatch, expired window, bad
/// signature) were byte-identical to each other, our own `VerifyResponse`
/// deserialiser rejected the body we emitted (`invalidReason` must be present
/// when `isValid` is false), and `tests/x402/TROUBLESHOOTING.md` had to *guess*
/// the cause in prose ("likely bad signature") because the field would not say.
///
/// The token is [`std::fmt::Display`], i.e. the `#[error(...)]` string, so the
/// wire value and the log line cannot drift apart. Reading is lenient by
/// design: the four canonical tokens map back to their variants and anything
/// else becomes [`FacilitatorErrorReason::FreeForm`], which is what lets the
/// vocabulary grow without breaking a client that pattern-matches on the four.
#[derive(Debug, Clone, thiserror::Error)]
pub enum FacilitatorErrorReason {
    /// Payer doesn't have sufficient funds.
    #[error("insufficient_funds")]
    InsufficientFunds,
    /// The scheme in PaymentPayload didn't match expected (e.g., not 'exact'), or settlement failed.
    #[error("invalid_scheme")]
    InvalidScheme,
    /// Network in PaymentPayload didn't match a facilitator's expected network.
    #[error("invalid_network")]
    InvalidNetwork,
    /// Unexpected settle error
    #[error("unexpected_settle_error")]
    UnexpectedSettleError,
    #[error("{0}")]
    FreeForm(String),
}

impl FacilitatorErrorReason {
    /// The four tokens this facilitator promises to keep spelling the same way.
    ///
    /// Anything outside this set arrives as [`FacilitatorErrorReason::FreeForm`];
    /// a client should treat an unrecognised token as "rejected, reason not in
    /// my vocabulary" rather than as a parse failure.
    pub const CANONICAL: [&'static str; 4] = [
        "insufficient_funds",
        "invalid_scheme",
        "invalid_network",
        "unexpected_settle_error",
    ];
}

/// Emit the token, not `null`.
///
/// Delegates to `Display` so there is exactly one place where the spelling of a
/// reason lives.
impl Serialize for FacilitatorErrorReason {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(self)
    }
}

/// Read the token back, and never fail on one we have not seen.
///
/// A facilitator that learns a new reason must not break a pinned client, and a
/// client reading a newer facilitator must not fail closed on a string it does
/// not know -- so an unknown token lands in `FreeForm` instead of erroring.
impl<'de> Deserialize<'de> for FacilitatorErrorReason {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "insufficient_funds" => FacilitatorErrorReason::InsufficientFunds,
            "invalid_scheme" => FacilitatorErrorReason::InvalidScheme,
            "invalid_network" => FacilitatorErrorReason::InvalidNetwork,
            "unexpected_settle_error" => FacilitatorErrorReason::UnexpectedSettleError,
            _ => FacilitatorErrorReason::FreeForm(raw),
        })
    }
}

/// Returned from a facilitator after attempting to settle a payment on-chain.
/// Indicates success/failure, transaction hash, and payer identity.
///
/// When the `8004-reputation` extension is active in PaymentRequirements.extra,
/// the response includes a `proof_of_payment` field containing cryptographic proof
/// that can be used to submit reputation feedback on-chain.
#[derive(Debug, Deserialize)]
#[serde(try_from = "SettleResponseWire")]
pub struct SettleResponse {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<FacilitatorErrorReason>,
    pub payer: MixedAddress,
    /// The settlement transaction hash.
    ///
    /// Emitted under three spellings on the way out -- see the `Serialize` impl
    /// below for why -- and read back under any of them, including all three at
    /// once, which is what that impl writes (see [`SettleResponseWire`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<TransactionHash>,
    pub network: Network,
    /// ERC-8004 proof of payment (included when `8004-reputation` extension is active)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_of_payment: Option<crate::erc8004::ProofOfPayment>,
    /// Optional protocol extensions (e.g., "offer-receipt" from x402 PR #935).
    /// Pass-through field: the facilitator preserves extensions from requests
    /// and may populate extensions in responses for downstream consumers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<std::collections::HashMap<String, serde_json::Value>>,
}

/// A [`SettleResponse`] as it reads on the wire, before its hash is settled on.
///
/// A response this crate writes names the hash `transaction`,
/// `transactionHash` and `transaction_hash` at once; one written elsewhere may
/// use any one of them. Declaring the last two as `alias`es of the first reads
/// the single-name documents but refuses the three-name one as a duplicate
/// field, so each name gets its own field here and [`TryFrom`] reduces them to
/// the one hash they must all be.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettleResponseWire {
    success: bool,
    #[serde(default)]
    error_reason: Option<FacilitatorErrorReason>,
    payer: MixedAddress,
    #[serde(default)]
    transaction: Option<TransactionHash>,
    #[serde(default, rename = "transactionHash")]
    transaction_hash_camel: Option<TransactionHash>,
    #[serde(default, rename = "transaction_hash")]
    transaction_hash_snake: Option<TransactionHash>,
    /// Either name of the chain: the v1 name a v1 request is answered with,
    /// or the CAIP-2 id an x402 v2 request is.
    #[serde(deserialize_with = "crate::network::deserialize_v1_or_caip2")]
    network: Network,
    #[serde(default)]
    proof_of_payment: Option<crate::erc8004::ProofOfPayment>,
    #[serde(default)]
    extensions: Option<std::collections::HashMap<String, serde_json::Value>>,
}

impl TryFrom<SettleResponseWire> for SettleResponse {
    type Error = String;

    /// Every name present must carry the same hash. Two that disagree are
    /// refused rather than resolved: picking one would hand a caller a receipt
    /// for a transaction the response also says it is not.
    fn try_from(wire: SettleResponseWire) -> Result<Self, Self::Error> {
        let mut transaction: Option<(&str, TransactionHash)> = None;
        for (name, hash) in [
            ("transaction", wire.transaction),
            ("transactionHash", wire.transaction_hash_camel),
            ("transaction_hash", wire.transaction_hash_snake),
        ] {
            let Some(hash) = hash else { continue };
            match transaction.as_ref() {
                None => transaction = Some((name, hash)),
                Some((first, kept)) if *kept != hash => {
                    return Err(format!(
                        "`{first}` and `{name}` name different settlement transactions"
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(SettleResponse {
            success: wire.success,
            error_reason: wire.error_reason,
            payer: wire.payer,
            transaction: transaction.map(|(_, hash)| hash),
            network: wire.network,
            proof_of_payment: wire.proof_of_payment,
            extensions: wire.extensions,
        })
    }
}

/// Emit the settlement hash under every name the ecosystem reads it by.
///
/// This is a compatibility fix for a real, measured failure. The server called
/// the field `transaction`; our own TypeScript SDK's `FacilitatorClient.settle`
/// read `result.transactionHash || result.transaction_hash`. Neither name
/// existed in the response, so the official client silently handed back
/// `undefined` for the most important field it returns — and at least one
/// consumer failed closed on that and revoked access to a payment that had
/// already settled on-chain. The money moved; the receipt was unreadable.
///
/// Emitting all three costs a few bytes and fixes every client already pinned
/// to an old SDK, which is the population that cannot act on a fix of their
/// own. `transaction` stays the canonical name; the other two are aliases.
///
/// Written by hand rather than derived because serde's `alias` only applies to
/// deserialization — there is no derive-level way to write one value out under
/// several keys.
impl Serialize for SettleResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("success", &self.success)?;
        if let Some(reason) = &self.error_reason {
            map.serialize_entry("errorReason", reason)?;
        }
        map.serialize_entry("payer", &self.payer)?;
        if let Some(tx) = &self.transaction {
            map.serialize_entry("transaction", tx)?;
            map.serialize_entry("transactionHash", tx)?;
            map.serialize_entry("transaction_hash", tx)?;
            // The canonical id for this payment, derived rather than stored so
            // it cannot disagree with the hash printed beside it.
            //
            // It already existed and was already load-bearing -- DX402 keys
            // evidence by it and binds an anchor to it
            // (`dx402::gate::verify_anchor`) -- but only a caller who knew the
            // recipe could compute it, so a settle response and the evidence
            // it can be looked up by shared no identifier. Emitting it is what
            // lets a payer go from `/settle` straight to
            // `/dx402/evidence/{paymentId}` without reimplementing a keccak.
            //
            // Derivation is `dx402::payment_id` called with `tx.to_string()`,
            // the same expression `verify_anchor` binds against. A second,
            // subtly different derivation here is exactly how a pointer stops
            // opening -- so there is not one.
            map.serialize_entry(
                "paymentId",
                &crate::dx402::payment_id(self.network, &tx.to_string()),
            )?;
        }
        map.serialize_entry("network", &self.network)?;
        if let Some(proof) = &self.proof_of_payment {
            map.serialize_entry("proofOfPayment", proof)?;
        }
        if let Some(ext) = &self.extensions {
            map.serialize_entry("extensions", ext)?;
        }
        map.end()
    }
}

/// Error returned when encoding a [`SettleResponse`] into base64 fails.
///
/// This typically occurs if the response cannot be serialized to JSON,
/// which is a prerequisite for base64 encoding in the x402 protocol.
#[derive(Debug)]
pub struct SettleResponseB64EncodingError(pub serde_json::Error);

impl Display for SettleResponseB64EncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Failed to encode settle response as base64 string {}",
            self.0
        )
    }
}

impl TryInto<Base64Bytes<'static>> for SettleResponse {
    type Error = SettleResponseB64EncodingError;

    fn try_into(self) -> Result<Base64Bytes<'static>, Self::Error> {
        let json = serde_json::to_vec(&self).map_err(SettleResponseB64EncodingError)?;
        Ok(Base64Bytes::encode(json))
    }
}

/// Result returned by a facilitator after verifying a [`PaymentPayload`] against the provided [`PaymentRequirements`].
///
/// This response indicates whether the payment authorization is valid and identifies the payer. If invalid,
/// it includes a reason describing why verification failed (e.g., wrong network, an invalid scheme, insufficient funds).
#[derive(Debug)]
pub enum VerifyResponse {
    /// The payload matches the requirements and passes all checks.
    Valid { payer: MixedAddress },
    /// The payload was well-formed but failed verification due to the specified [`FacilitatorErrorReason`]
    Invalid {
        reason: FacilitatorErrorReason,
        payer: Option<MixedAddress>,
    },
}

impl VerifyResponse {
    /// Constructs a successful verification response with the given `payer` address.
    ///
    /// Indicates that the provided payment payload has been validated against the payment requirements.
    pub fn valid(payer: MixedAddress) -> Self {
        VerifyResponse::Valid { payer }
    }

    /// Constructs a failed verification response with the given `payer` address and error `reason`.
    ///
    /// Indicates that the payment was recognized but rejected due to reasons such as
    /// insufficient funds, invalid network, or scheme mismatch.
    pub fn invalid(payer: Option<MixedAddress>, reason: FacilitatorErrorReason) -> Self {
        VerifyResponse::Invalid { reason, payer }
    }
}

impl Serialize for VerifyResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut s = match self {
            VerifyResponse::Valid { .. } => serializer.serialize_struct("VerifyResponse", 2)?,
            VerifyResponse::Invalid { .. } => serializer.serialize_struct("VerifyResponse", 3)?,
        };

        match self {
            VerifyResponse::Valid { payer } => {
                s.serialize_field("isValid", &true)?;
                s.serialize_field("payer", payer)?;
            }
            VerifyResponse::Invalid { reason, payer } => {
                s.serialize_field("isValid", &false)?;
                s.serialize_field("invalidReason", reason)?;
                if let Some(payer) = payer {
                    s.serialize_field("payer", payer)?
                }
            }
        }

        s.end()
    }
}

impl<'de> Deserialize<'de> for VerifyResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            is_valid: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            payer: Option<MixedAddress>,
            #[serde(default)]
            invalid_reason: Option<FacilitatorErrorReason>,
        }

        let raw = Raw::deserialize(deserializer)?;

        match (raw.is_valid, raw.invalid_reason) {
            (true, None) => match raw.payer {
                None => Err(serde::de::Error::custom(
                    "`payer` must be present when `isValid` is true",
                )),
                Some(payer) => Ok(VerifyResponse::Valid { payer }),
            },
            (false, Some(reason)) => Ok(VerifyResponse::Invalid {
                payer: raw.payer,
                reason,
            }),
            (true, Some(_)) => Err(serde::de::Error::custom(
                "`invalidReason` must be absent when `isValid` is true",
            )),
            (false, None) => Err(serde::de::Error::custom(
                "`invalidReason` must be present when `isValid` is false",
            )),
        }
    }
}

/// A simple error structure returned on unexpected or fatal server errors.
/// Used when no structured protocol-level response is appropriate.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    pub error: String,
}

/// The body of a `502` for a settlement that was broadcast and never reached a
/// verdict.
///
/// Separate from [`ErrorResponse`] because this is the one error on the money
/// path that must carry data: a bare `{"error": "..."}` here is what left a
/// caller unable to tell "the payment did not happen" from "the payment may
/// have happened and I cannot name it".
///
/// `retryable` is `false` and is not a hint. The transaction may be mined;
/// retrying re-signs a fresh authorization for the same purchase, which the
/// token's own nonce check cannot stop. The hash is here to be *looked up*,
/// not to be retried -- and `paymentId` is the same identifier `/settle`
/// returns on success, so a caller that later confirms the transaction can
/// correlate the two.
#[derive(Debug, Serialize, Deserialize)]
pub struct SettlementUnconfirmedResponse {
    /// Always `settlement_unconfirmed`.
    pub error: String,
    /// The hash of the transaction we were waiting on, in that chain's own
    /// encoding -- the same value `SettleResponse.transaction` would carry.
    pub transaction: String,
    /// `keccak256(caip2 ‖ txHash)`, derived exactly as on the success path.
    #[serde(rename = "paymentId")]
    pub payment_id: String,
    /// Always `false`. See the type docs.
    pub retryable: bool,
}

/// Contains bytes of base64 encoded some other bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base64Bytes<'a>(pub Cow<'a, [u8]>);

impl Base64Bytes<'_> {
    /// Decode base64 string bytes to raw binary payload.
    pub fn decode(&self) -> Result<Vec<u8>, base64::DecodeError> {
        b64.decode(&self.0)
    }

    /// Encode raw binary input into base64 string bytes
    pub fn encode<T: AsRef<[u8]>>(input: T) -> Base64Bytes<'static> {
        let encoded = b64.encode(input.as_ref());
        Base64Bytes(Cow::Owned(encoded.into_bytes()))
    }
}

impl AsRef<[u8]> for Base64Bytes<'_> {
    fn as_ref(&self) -> &[u8] {
        self.0.as_ref()
    }
}

impl<'a> From<&'a [u8]> for Base64Bytes<'a> {
    fn from(slice: &'a [u8]) -> Self {
        Base64Bytes(Cow::Borrowed(slice))
    }
}

/// Represents a price-like numeric value in human-readable currency format.
/// Accepts strings like "$0.01", "1,000", "€20", or raw numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct MoneyAmount(pub Decimal);

impl MoneyAmount {
    /// Returns the number of digits after the decimal point in the original input.
    ///
    /// This is useful for checking precision constraints when converting
    /// human-readable amounts (e.g., `$0.01`) to on-chain token values.
    pub fn scale(&self) -> u32 {
        self.0.scale()
    }

    /// Returns the absolute mantissa of the decimal value as an unsigned integer.
    ///
    /// For example, the mantissa of `-12.34` is `1234`.
    /// Used when scaling values to match token decimal places.
    pub fn mantissa(&self) -> u128 {
        self.0.mantissa().unsigned_abs()
    }

    /// Converts the [`MoneyAmount`] into a raw on-chain [`TokenAmount`] by scaling
    /// the mantissa to match a given token's decimal precision.
    ///
    /// For example, `$0.01` becomes `10000` when targeting a token with 6 decimals.
    ///
    /// Returns an error if the precision of the money amount exceeds the allowed token precision,
    /// to prevent unintentional truncation or rounding errors.
    ///
    /// This method is useful for converting user-input values like `"0.01"` into
    /// canonical [`U256`] token amounts that are expected in protocol-layer messages.
    #[allow(dead_code)] // Public for consumption by downstream crates.
    pub fn as_token_amount(
        &self,
        token_decimals: u32,
    ) -> Result<TokenAmount, MoneyAmountParseError> {
        let money_amount = self;
        let money_decimals = money_amount.scale();
        if money_decimals > token_decimals {
            return Err(MoneyAmountParseError::WrongPrecision {
                money: money_decimals,
                token: token_decimals,
            });
        }
        let scale_diff = token_decimals - money_decimals;
        let multiplier = U256::from(10).pow(U256::from(scale_diff));
        let digits = money_amount.mantissa();
        let value = U256::from(digits).mul(multiplier);
        Ok(TokenAmount(value))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MoneyAmountParseError {
    #[error("Invalid number format")]
    InvalidFormat,
    #[error(
        "Amount must be between {} and {}",
        money_amount::MIN_STR,
        money_amount::MAX_STR
    )]
    OutOfRange,
    #[error("Negative value is not allowed")]
    Negative,
    #[error("Too big of a precision: {money} vs {token} on token")]
    WrongPrecision { money: u32, token: u32 },
}

mod money_amount {
    use super::*;

    pub const MIN_STR: &str = "0.000000001";
    pub const MAX_STR: &str = "999999999";

    pub static MIN: Lazy<Decimal> =
        Lazy::new(|| Decimal::from_str(MIN_STR).expect("valid decimal"));
    pub static MAX: Lazy<Decimal> =
        Lazy::new(|| Decimal::from_str(MAX_STR).expect("valid decimal"));
}

impl MoneyAmount {
    pub fn parse(input: &str) -> Result<Self, MoneyAmountParseError> {
        // Remove anything that isn't digit, dot, minus
        let cleaned = Regex::new(r"[^\d\.\-]+")
            .unwrap()
            .replace_all(input, "")
            .to_string();

        let parsed =
            Decimal::from_str(&cleaned).map_err(|_| MoneyAmountParseError::InvalidFormat)?;

        if parsed.is_sign_negative() {
            return Err(MoneyAmountParseError::Negative);
        }

        if parsed < *money_amount::MIN || parsed > *money_amount::MAX {
            return Err(MoneyAmountParseError::OutOfRange);
        }

        Ok(MoneyAmount(parsed))
    }
}

impl FromStr for MoneyAmount {
    type Err = MoneyAmountParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        MoneyAmount::parse(s)
    }
}

impl TryFrom<&str> for MoneyAmount {
    type Error = MoneyAmountParseError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        MoneyAmount::from_str(value)
    }
}

impl From<u128> for MoneyAmount {
    fn from(value: u128) -> Self {
        MoneyAmount(Decimal::from(value))
    }
}

impl TryFrom<f64> for MoneyAmount {
    type Error = MoneyAmountParseError;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        let decimal = Decimal::from_f64(value).ok_or(MoneyAmountParseError::OutOfRange)?;
        if decimal.is_sign_negative() {
            return Err(MoneyAmountParseError::Negative);
        }
        if decimal < *money_amount::MIN || decimal > *money_amount::MAX {
            return Err(MoneyAmountParseError::OutOfRange);
        }
        Ok(MoneyAmount(decimal))
    }
}

impl Display for MoneyAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.normalize())
    }
}

/// Metadata required to identify a token in EIP-712 typed data signatures.
///
/// This struct contains the `name` and `version` fields used in the EIP-712 domain separator,
/// as required when signing `transferWithAuthorization` messages for ERC-3009-compatible tokens.
///
/// These values must match exactly what the token contract returns from `name()` and `version()`
/// and are critical for ensuring signature validity and replay protection across different token versions.
///
/// Used in conjunction with [`TokenDeployment`] to define a token asset for payment authorization.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct TokenDeploymentEip712 {
    pub name: String,
    pub version: String,
}

/// Represents a fungible token identified by its address and network,
/// used for selecting or matching assets across chains (e.g., USDC on Base).
///
/// This struct does not include metadata like `decimals` or EIP-712 signing info.
///
/// # Example
///
/// ```ignore
/// use x402_rs::types::{TokenAsset, EvmAddress};
/// use x402_rs::network::Network;
///
/// let asset = TokenAsset {
///     address: "0x036CbD53842c5426634e7929541eC2318f3dCF7e".parse().unwrap(),
///     network: Network::BaseSepolia,
/// };
///
/// assert_eq!(asset.address.to_string(), "0x036CbD53842c5426634e7929541eC2318f3dCF7e");
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct TokenAsset {
    pub address: MixedAddress,
    #[allow(dead_code)] // Public for consumption by downstream crates.
    pub network: Network,
}

impl From<TokenAsset> for Vec<TokenAsset> {
    fn from(asset: TokenAsset) -> Vec<TokenAsset> {
        vec![asset]
    }
}

impl Display for TokenAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.address)
    }
}

/// Describes a specific deployed ERC-20 token instance, including metadata
/// required for value formatting and EIP-712 signing.
///
/// This is the canonical representation used when signing `TransferWithAuthorization`.
///
/// # Example
///
/// ```ignore
/// use x402_rs::types::{TokenAsset, TokenDeployment, TokenDeploymentEip712};
/// use x402_rs::network::Network;
///
/// let asset = TokenAsset {
///     address: "0x036CbD53842c5426634e7929541eC2318f3dCF7e".parse().unwrap(),
///     network: Network::BaseSepolia,
/// };
///
/// let deployment = TokenDeployment {
///     asset,
///     decimals: 6,
///     eip712: TokenDeploymentEip712 {
///         name: "MyToken".into(),
///         version: "1".into(),
///     },
/// };
///
/// assert_eq!(deployment.asset.address.to_string(), "0x036CbD53842c5426634e7929541eC2318f3dCF7e");
/// assert_eq!(deployment.decimals, 6);
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct TokenDeployment {
    pub asset: TokenAsset,
    #[allow(dead_code)] // Public for consumption by downstream crates.
    pub decimals: u8,
    pub eip712: Option<TokenDeploymentEip712>,
}

impl TokenDeployment {
    pub fn address(&self) -> MixedAddress {
        self.asset.address.clone()
    }

    #[allow(dead_code)] // Public for consumption by downstream crates.
    pub fn network(&self) -> Network {
        self.asset.network
    }
}

impl From<TokenDeployment> for Vec<TokenAsset> {
    fn from(value: TokenDeployment) -> Self {
        vec![value.asset]
    }
}

impl From<TokenDeployment> for TokenAsset {
    fn from(value: TokenDeployment) -> Self {
        value.asset
    }
}

/// Response returned from an x402 payment-gated endpoint when no valid payment was provided or accepted.
///
/// This structure informs the client that payment is required to proceed and communicates:
/// - an `error` message describing the reason (e.g., missing header, invalid format, no matching requirements),
/// - a list of acceptable [`PaymentRequirements`],
/// - an optional `payer` address if one could be extracted from a failed verification/settlement,
/// - and the `x402_version` to indicate protocol compatibility.
///
/// This type is serialized into an HTTP 402 ("Payment Required") response and consumed by clients implementing the x402 protocol.
///
/// It may be returned in the following cases (not exhaustive):
/// - Missing `X-Payment` header
/// - Malformed or unverifiable payment payload
/// - No matching payment requirements found
/// - Verification or settlement failed
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)] // Public for consumption by downstream crates.
pub struct PaymentRequiredResponse {
    pub error: String,
    /// `paymentRequirements` is the v1 spelling of the same field. A seller
    /// answering with it was unpayable by this crate -- the challenge simply
    /// failed to deserialize. Found by KarmaKadabra's buyer, which matched both
    /// keys in production, 2026-08-20.
    pub accepts: Vec<PaymentRequirements>,

    /// Offers in this challenge that this build could not read, kept as a
    /// count and a scheme name rather than dropped in silence.
    ///
    /// Not on the wire: filled in while deserializing `accepts`. A seller that
    /// serializes a challenge does not emit it.
    #[serde(skip)]
    pub unreadable_offers: Vec<UnreadableOffer>,
    pub x402_version: X402Version,
    /// Extensions declared on this challenge, keyed by extension key, each an
    /// `{ info, schema }` object as the core specification (§5) requires.
    ///
    /// Top-level, a sibling of `accepts`, for v1 and v2 alike -- the placement
    /// every merged extension uses. Which offers an extension applies to is
    /// said inside `info` (`acceptIndex` / `acceptIndexes`), never by nesting
    /// it under one requirement.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub extensions: std::collections::HashMap<String, serde_json::Value>,
}

/// Extension key under which a seller declares how long its offer stands.
///
/// Defined here, once, because BOTH sides need it and they do not depend on each
/// other: `x402-axum` writes it and `x402-reqwest` reads it. Two constants would
/// be two chances to disagree, and a seller and a buyer naming different keys is
/// a seller and a buyer with nothing to say to each other.
///
/// The version is in the key. The offer-and-receipt extension's transport may
/// still change, and a value read from an unversioned key could not be compared
/// against anything later.
pub const OFFER_VALIDITY_EXTENSION: &str = "offer-receipt/1";

/// An offer in a 402 that this build cannot interpret.
///
/// Carries the scheme name and nothing else. Enough for a buyer to refuse with a
/// concrete cause -- "the only offers were `batch-settlement`" -- without
/// pretending to understand terms it could not parse.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableOffer {
    /// The `scheme` the seller named, when it named one. Bounded in length: it
    /// is somebody else's string and it ends up in an error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
}

/// Longest scheme name kept from an unreadable offer.
const MAX_UNREADABLE_SCHEME_LEN: usize = 64;

/// Wire shape of a challenge, before the offers are sorted into readable and not.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaymentRequiredResponseWire {
    error: String,
    #[serde(alias = "paymentRequirements", default)]
    accepts: Vec<serde_json::Value>,
    x402_version: X402Version,
    #[serde(default)]
    extensions: std::collections::HashMap<String, serde_json::Value>,
}

/// Read a challenge, keeping the offers this build understands.
///
/// # Why this is tolerant
///
/// [`Scheme`] is a closed enum, because a payment we cannot name is a payment we
/// cannot make. But `accepts` is a LIST of offers, and one unreadable entry used
/// to fail the whole list -- so a seller advertising `exact` alongside anything
/// this build does not implement was **unpayable**, and the buyer never learned
/// that a perfectly payable offer had been sitting beside it.
///
/// That is the mistake the catalog made before P0, one layer along: a closed
/// type doing duty for an open collection. The offers we can read are kept; the
/// ones we cannot are counted, with their scheme name, so a refusal can say what
/// the seller actually offered instead of "could not parse".
///
/// A challenge whose `accepts` is not an array at all is still an error. That is
/// a malformed challenge, not an unfamiliar offer.
impl<'de> Deserialize<'de> for PaymentRequiredResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PaymentRequiredResponseWire::deserialize(deserializer)?;
        let mut accepts = Vec::with_capacity(wire.accepts.len());
        let mut unreadable_offers = Vec::new();
        for value in wire.accepts {
            match serde_json::from_value::<PaymentRequirements>(value.clone()) {
                Ok(requirement) => accepts.push(requirement),
                Err(_) => {
                    // The scheme name is the one thing worth keeping, and it is
                    // somebody else's string: bounded before it can reach a log
                    // line or an error message.
                    let scheme = value
                        .get("scheme")
                        .and_then(|s| s.as_str())
                        .map(|s| s.chars().take(MAX_UNREADABLE_SCHEME_LEN).collect());
                    unreadable_offers.push(UnreadableOffer { scheme });
                }
            }
        }
        Ok(PaymentRequiredResponse {
            error: wire.error,
            accepts,
            unreadable_offers,
            x402_version: wire.x402_version,
            extensions: wire.extensions,
        })
    }
}

impl Display for PaymentRequiredResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PaymentRequiredResponse: error='{}', accepts={} requirement(s), version={}",
            self.error,
            self.accepts.len(),
            self.x402_version
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedPaymentKind {
    pub x402_version: X402Version,
    pub scheme: Scheme,
    pub network: String,
    /// Every identifier that names the SAME chain as `network`, this one
    /// included: `["base", "eip155:8453"]`.
    ///
    /// `/supported` publishes a chain twice, once under its v1 name and once
    /// under its CAIP-2 id, and nothing used to say the two entries were the
    /// same chain. A first attempt at the `/networks` page tried to pair them
    /// by their token-and-scheme signature and got 24 of 39 right, which means
    /// it could print the wrong chain id next to the right network -- worse
    /// than printing none.
    ///
    /// Strictly additive: absent from the JSON when unknown, and no existing
    /// field changes shape or name. A client that ignores it reads exactly
    /// what it read before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_aliases: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<SupportedPaymentKindExtra>,
}

/// Information about a supported token in the /supported endpoint response.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedTokenInfo {
    /// Token type (usdc, eurc, ausd, pyusd)
    pub token: TokenType,
    /// Contract address on this network
    pub address: MixedAddress,
    /// Decimals of this deployment (for example, Stellar USDC uses 7).
    pub decimals: u8,
    /// How `exact` moves this token when it is not ERC-3009: `"permit2"` for a
    /// Permit2-only token (`crate::network::PERMIT2_ONLY_TOKENS`). Absent for
    /// every other token, whose JSON is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_transfer_method: Option<AssetTransferMethod>,
}

/// Information about escrow scheme support (x402r PaymentOperator)
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscrowSupportedInfo {
    /// AuthCaptureEscrow contract address
    pub escrow_address: EvmAddress,
    /// PaymentOperator contract address (our permissionless operator)
    pub operator_address: EvmAddress,
    /// TokenCollector contract address (receives ERC-3009 transfers)
    pub token_collector: EvmAddress,
    /// `extra.lifecycleSigners`: operator -> the lifecycle signer this
    /// facilitator admits for it as `declared_signer`, for every declared
    /// operator of the network (`OperatorAddresses::lifecycle_signer_map`, the
    /// table the gate reads), the same map on every escrow kind of the
    /// network. Only on the x402r (EVM) `escrow` kinds, and there always, `{}`
    /// when nothing is declared, so a reader tells "no declared signer" from a
    /// facilitator older than the field (absent). A future shape goes under a
    /// new key: a v1 reader must never mis-parse it (and, flattened, a parse
    /// failure here would drop the escrow addresses beside it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_signers:
        Option<std::collections::BTreeMap<alloy::primitives::Address, alloy::primitives::Address>>,
    /// `extra.lifecycleSignersVersion`: `LIFECYCLE_SIGNERS_VERSION`, present
    /// exactly when `lifecycleSigners` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_signers_version: Option<u32>,
    /// `extra.lifecycleEnforced`: whether this facilitator refuses a
    /// `release` or `refundInEscrow` of this kind's operator without an
    /// accepted lifecycle order, as it runs now: `true` for every operator
    /// under `escrowLifecycleAuth: enforce`, for the operators the table
    /// enforces (`OperatorAddresses::lifecycle_enforced_set`) under `log`,
    /// for none under `off` (`lifecycle_auth::effective_mode`). Only on the
    /// x402r (EVM) `escrow` kinds, and there always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_enforced: Option<bool>,
    /// `extra.lifecycleEnforcedVersion`: `LIFECYCLE_ENFORCED_VERSION`, present
    /// exactly when `lifecycleEnforced` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_enforced_version: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedPaymentKindExtra {
    /// Facilitator address that pays gas fees
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fee_payer: Option<MixedAddress>,
    /// List of supported tokens on this network
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Vec<SupportedTokenInfo>>,
    /// Escrow scheme information (for scheme="escrow")
    /// Flattened so escrowAddress/operatorAddress/tokenCollector appear at the top level
    /// of extra, matching the format merchants use in paymentRequirements.extra.
    #[serde(flatten)]
    pub escrow: Option<EscrowSupportedInfo>,
    /// NEAR `escrow` scheme (the Arras contracts): what the facilitator relays
    /// for. A field of its own, absent from every other kind, so the EVM
    /// escrow kinds above keep exactly the shape they had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near_escrow: Option<NearEscrowSupportedInfo>,
    /// `extra.facilitatorAddress` of the `upto` kinds: the one address that
    /// settles on that network, which the payer signs into
    /// `permit2Authorization.witness.facilitator` (x402 Foundation spec
    /// `scheme_upto_evm.md`, "Facilitator Address Discovery": the client MUST
    /// include it). Absent from every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facilitator_address: Option<EvmAddress>,
    /// `extra.areFeesSponsored` of the Stellar `exact` kinds
    /// (`scheme_exact_stellar.md`): the facilitator pays the fees. The
    /// reference client refuses to pay a requirement without it, and a
    /// resource server copies it from this kind into its requirements.
    /// Absent from every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub are_fees_sponsored: Option<bool>,
}

/// `extra.nearEscrow` of the NEAR `escrow` kind in `/supported`: every
/// contract and operator the facilitator accepts on that network (plural; a
/// 402 names one of each), and the limits a delegate action is held to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NearEscrowSupportedInfo {
    pub contracts: Vec<String>,
    pub operator_ids: Vec<String>,
    /// Gas range, in TGas, of an authorization's `ft_transfer_call`.
    pub min_gas_tgas: u64,
    pub max_gas_tgas: u64,
    /// Lifecycle and budget relays one sender gets per UTC hour.
    pub sender_per_hour: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)] // Public for consumption by downstream crates.
pub struct SupportedPaymentKindsResponse {
    pub kinds: Vec<SupportedPaymentKind>,
}

sol!(
    /// Solidity-compatible struct definition for ERC-3009 `transferWithAuthorization`.
    ///
    /// This matches the EIP-3009 format used in EIP-712 typed data:
    /// it defines the authorization to transfer tokens from `from` to `to`
    /// for a specific `value`, valid only between `validAfter` and `validBefore`
    /// and identified by a unique `nonce`.
    ///
    /// This struct is primarily used to reconstruct the typed data domain/message
    /// when verifying a client's signature.
    #[derive(Serialize, Deserialize)]
    struct TransferWithAuthorization {
        address from;
        address to;
        uint256 value;
        uint256 validAfter;
        uint256 validBefore;
        bytes32 nonce;
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    // ============================================================
    // ExactPaymentPayload: every shape read before Permit2 still reads the same
    // ============================================================

    fn payload(value: serde_json::Value) -> ExactPaymentPayload {
        serde_json::from_value(value).expect("the payload parses")
    }

    fn eip3009() -> serde_json::Value {
        serde_json::json!({
            "signature": format!("0x{}", "11".repeat(65)),
            "authorization": {
                "from": "0x1111111111111111111111111111111111111111",
                "to": "0x2222222222222222222222222222222222222222",
                "value": "1000", "validAfter": "0", "validBefore": "2000000000",
                "nonce": format!("0x{}", "01".repeat(32))
            }
        })
    }

    fn permit2() -> serde_json::Value {
        let caud = "0xB1EF313E3119e13f827E14D7c90E03180ac828ed";
        serde_json::json!({
            "signature": format!("0x{}", "11".repeat(65)),
            "permit2Authorization": {
                "from": "0x1111111111111111111111111111111111111111",
                "permitted": {"token": caud, "amount": "1500000"},
                "spender": "0x402085c248EeA27D92E8b30b2C58ed07f9E20001",
                "nonce": "7", "deadline": "1900000000",
                "witness": {"to": "0x2222222222222222222222222222222222222222", "validAfter": "0"}
            }
        })
    }

    #[test]
    fn an_eip3009_payload_still_reads_as_evm() {
        assert!(matches!(payload(eip3009()), ExactPaymentPayload::Evm(_)));
    }

    /// A body carrying both keys keeps its EIP-3009 reading: `Evm` is tried
    /// first, as it was before Permit2 existed.
    #[test]
    fn a_payload_with_both_authorizations_stays_eip3009() {
        let mut both = eip3009();
        both["permit2Authorization"] = permit2()["permit2Authorization"].clone();
        assert!(matches!(payload(both), ExactPaymentPayload::Evm(_)));
    }

    #[test]
    fn a_permit2_payload_reads_as_evm_permit2() {
        let ExactPaymentPayload::EvmPermit2(p) = payload(permit2()) else {
            panic!("not read as Permit2");
        };
        let auth = &p.permit2_authorization;
        assert_eq!(auth.permitted.amount, TokenAmount::from(1_500_000u64));
        assert_eq!(auth.nonce, TokenAmount::from(7u64));
        assert_eq!(auth.witness.valid_after, TokenAmount::from(0u64));
        // What it writes reads back as the same payload (addresses come out
        // lowercase, as every `EvmAddress` does).
        let written = serde_json::to_value(&p).unwrap();
        let ExactPaymentPayload::EvmPermit2(again) = payload(written.clone()) else {
            panic!("its own JSON is not read as Permit2");
        };
        assert_eq!(serde_json::to_value(&again).unwrap(), written);
        assert_eq!(
            written["permit2Authorization"]["witness"]["to"],
            "0x2222222222222222222222222222222222222222"
        );
    }

    /// A Permit2 payload missing any signed field is no payload at all.
    #[test]
    fn a_permit2_payload_missing_a_signed_field_does_not_read() {
        for field in [
            "from",
            "permitted",
            "spender",
            "nonce",
            "deadline",
            "witness",
        ] {
            let mut body = permit2();
            body["permit2Authorization"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(
                serde_json::from_value::<ExactPaymentPayload>(body).is_err(),
                "read without {field}"
            );
        }
        let mut no_to = permit2();
        no_to["permit2Authorization"]["witness"]
            .as_object_mut()
            .unwrap()
            .remove("to");
        assert!(serde_json::from_value::<ExactPaymentPayload>(no_to).is_err());
        let mut number = permit2();
        number["permit2Authorization"]["permitted"]["amount"] = serde_json::json!(1500000);
        assert!(
            serde_json::from_value::<ExactPaymentPayload>(number).is_err(),
            "a JSON number"
        );
    }

    #[test]
    fn a_solana_payload_still_reads_as_solana() {
        let read = payload(serde_json::json!({"transaction": "AQID"}));
        assert!(matches!(read, ExactPaymentPayload::Solana(_)), "{read:?}");
    }

    #[test]
    fn a_near_payload_still_reads_as_near() {
        let read = payload(serde_json::json!({"signedDelegateAction": "AQID"}));
        assert!(matches!(read, ExactPaymentPayload::Near(_)), "{read:?}");
    }

    #[test]
    fn a_stellar_payload_still_reads_as_stellar() {
        let read = payload(serde_json::json!({
            "from": "GA", "to": "GB", "amount": "1", "tokenContract": "CA",
            "authorizationEntryXdr": "AAAA", "nonce": 1, "signatureExpirationLedger": 2
        }));
        assert!(matches!(read, ExactPaymentPayload::Stellar(_)), "{read:?}");
    }

    #[cfg(feature = "xrpl")]
    #[test]
    fn an_xrpl_payload_still_reads_as_xrpl() {
        let read = payload(serde_json::json!({"signedTxBlob": "12000022"}));
        assert!(matches!(read, ExactPaymentPayload::Xrpl(_)), "{read:?}");
    }

    #[cfg(feature = "algorand")]
    #[test]
    fn an_algorand_payload_still_reads_as_algorand() {
        let read = payload(serde_json::json!({"paymentIndex": 1, "paymentGroup": ["AQ", "Ag"]}));
        assert!(matches!(read, ExactPaymentPayload::Algorand(_)), "{read:?}");
    }

    #[cfg(feature = "sui")]
    #[test]
    fn a_sui_payload_still_reads_as_sui() {
        let read = payload(serde_json::json!({
            "transactionBytes": "AQ", "senderSignature": "Ag", "from": "0x1", "to": "0x2",
            "amount": "1", "coinObjectId": "0x3"
        }));
        assert!(matches!(read, ExactPaymentPayload::Sui(_)), "{read:?}");
    }

    #[test]
    fn a_settlement_account_payload_still_reads_as_one() {
        let read = payload(serde_json::json!({"transactionSignature": "5x"}));
        assert!(
            matches!(read, ExactPaymentPayload::SolanaSettlementAccount(_)),
            "{read:?}"
        );
    }

    // ============================================================
    // TokenType Tests
    // ============================================================

    #[test]
    fn test_token_type_default_is_usdc() {
        let token: TokenType = Default::default();
        assert_eq!(token, TokenType::Usdc);
    }

    #[test]
    fn test_token_type_decimals() {
        // Standard 6 decimal tokens
        // The USUAL value. See the doc comment: BSC USDC is 18, and this
        // function cannot know that because it has no network.
        assert_eq!(TokenType::Usdc.decimals(), 6);
        assert_eq!(TokenType::Eurc.decimals(), 6);
        assert_eq!(TokenType::Ausd.decimals(), 6);
        assert_eq!(TokenType::Pyusd.decimals(), 6);
        assert_eq!(TokenType::Usdt.decimals(), 6);
    }

    #[test]
    fn test_token_type_symbol() {
        assert_eq!(TokenType::Usdc.symbol(), "USDC");
        assert_eq!(TokenType::Eurc.symbol(), "EURC");
        assert_eq!(TokenType::Ausd.symbol(), "AUSD");
        assert_eq!(TokenType::Pyusd.symbol(), "PYUSD");
        assert_eq!(TokenType::Usdt.symbol(), "USDT");
    }

    #[test]
    fn test_token_type_all() {
        let all = TokenType::all();
        assert_eq!(all.len(), 7);
        assert!(all.contains(&TokenType::Usdc));
        assert!(all.contains(&TokenType::Eurc));
        assert!(all.contains(&TokenType::Ausd));
        assert!(all.contains(&TokenType::Pyusd));
        assert!(all.contains(&TokenType::Usdt));
        assert!(all.contains(&TokenType::Usdg));
        assert!(all.contains(&TokenType::Caud));
    }

    /// CAUD: 8 decimals, AUD and not USD, `caud` on the wire.
    #[test]
    fn caud_is_an_eight_decimal_aud_token() {
        assert_eq!(TokenType::Caud.decimals(), 8);
        assert_eq!(TokenType::Caud.symbol(), "CAUD");
        assert_eq!(TokenType::Caud.currency_symbol(), "AUD");
        assert_eq!(serde_json::to_string(&TokenType::Caud).unwrap(), "\"caud\"");
        assert_eq!("CAUD".parse::<TokenType>().unwrap(), TokenType::Caud);
    }

    #[test]
    fn test_token_type_serde_serialization() {
        // Serialize each token type
        assert_eq!(serde_json::to_string(&TokenType::Usdc).unwrap(), "\"usdc\"");
        assert_eq!(serde_json::to_string(&TokenType::Eurc).unwrap(), "\"eurc\"");
        assert_eq!(serde_json::to_string(&TokenType::Ausd).unwrap(), "\"ausd\"");
        assert_eq!(
            serde_json::to_string(&TokenType::Pyusd).unwrap(),
            "\"pyusd\""
        );
        assert_eq!(serde_json::to_string(&TokenType::Usdt).unwrap(), "\"usdt\"");
    }

    #[test]
    fn test_token_type_serde_deserialization() {
        // Deserialize each token type
        assert_eq!(
            serde_json::from_str::<TokenType>("\"usdc\"").unwrap(),
            TokenType::Usdc
        );
        assert_eq!(
            serde_json::from_str::<TokenType>("\"eurc\"").unwrap(),
            TokenType::Eurc
        );
        assert_eq!(
            serde_json::from_str::<TokenType>("\"ausd\"").unwrap(),
            TokenType::Ausd
        );
        assert_eq!(
            serde_json::from_str::<TokenType>("\"pyusd\"").unwrap(),
            TokenType::Pyusd
        );
        assert_eq!(
            serde_json::from_str::<TokenType>("\"usdt\"").unwrap(),
            TokenType::Usdt
        );
    }

    #[test]
    fn test_token_type_invalid_deserialization() {
        // Invalid token should fail to deserialize
        let result = serde_json::from_str::<TokenType>("\"invalid\"");
        assert!(result.is_err());
    }

    #[test]
    fn test_token_type_display() {
        // Display uses symbol() which returns uppercase
        assert_eq!(format!("{}", TokenType::Usdc), "USDC");
        assert_eq!(format!("{}", TokenType::Eurc), "EURC");
        assert_eq!(format!("{}", TokenType::Ausd), "AUSD");
        assert_eq!(format!("{}", TokenType::Pyusd), "PYUSD");
        assert_eq!(format!("{}", TokenType::Usdt), "USDT");
    }

    #[test]
    fn test_token_type_from_str() {
        assert_eq!("usdc".parse::<TokenType>().unwrap(), TokenType::Usdc);
        assert_eq!("eurc".parse::<TokenType>().unwrap(), TokenType::Eurc);
        assert_eq!("ausd".parse::<TokenType>().unwrap(), TokenType::Ausd);
        assert_eq!("pyusd".parse::<TokenType>().unwrap(), TokenType::Pyusd);
        assert_eq!("usdt".parse::<TokenType>().unwrap(), TokenType::Usdt);
    }

    #[test]
    fn test_token_type_from_str_case_insensitive() {
        // Should work with uppercase
        assert_eq!("USDC".parse::<TokenType>().unwrap(), TokenType::Usdc);
        assert_eq!("EURC".parse::<TokenType>().unwrap(), TokenType::Eurc);
        assert_eq!("PYUSD".parse::<TokenType>().unwrap(), TokenType::Pyusd);
        assert_eq!("USDT".parse::<TokenType>().unwrap(), TokenType::Usdt);

        // Mixed case
        assert_eq!("Usdc".parse::<TokenType>().unwrap(), TokenType::Usdc);
        assert_eq!("Ausd".parse::<TokenType>().unwrap(), TokenType::Ausd);
        assert_eq!("Usdt".parse::<TokenType>().unwrap(), TokenType::Usdt);
    }

    #[test]
    fn test_token_type_from_str_invalid() {
        assert!("invalid".parse::<TokenType>().is_err());
        assert!("".parse::<TokenType>().is_err());
        assert!("dai".parse::<TokenType>().is_err()); // Not supported (EIP-2612 only)
        assert!("gho".parse::<TokenType>().is_err()); // Not supported (EIP-2612 only)
    }

    // ============================================================
    // SupportedTokenInfo Tests
    // ============================================================

    #[test]
    fn test_supported_token_info_serialization() {
        let info = SupportedTokenInfo {
            token: TokenType::Usdc,
            address: MixedAddress::Evm(
                alloy::primitives::address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913").into(),
            ),
            decimals: 6,
            asset_transfer_method: None,
        };

        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("\"token\":\"usdc\""));
        // An ERC-3009 token's entry is unchanged: no transfer method key.
        assert!(!json.contains("assetTransferMethod"), "{json}");
        assert!(json.contains("\"decimals\":6"));
        // Address is checksummed (mixed case)
        assert!(json
            .to_lowercase()
            .contains("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"));
    }

    #[test]
    fn test_supported_payment_kind_extra_with_tokens() {
        let extra = SupportedPaymentKindExtra {
            near_escrow: None,
            fee_payer: None,
            tokens: Some(vec![
                SupportedTokenInfo {
                    token: TokenType::Usdc,
                    address: MixedAddress::Evm(
                        alloy::primitives::address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")
                            .into(),
                    ),
                    decimals: 6,
                    asset_transfer_method: None,
                },
                SupportedTokenInfo {
                    token: TokenType::Eurc,
                    address: MixedAddress::Evm(
                        alloy::primitives::address!("60a3E35Cc302bFA44Cb288Bc5a4F316Fdb1adb42")
                            .into(),
                    ),
                    decimals: 6,
                    asset_transfer_method: None,
                },
            ]),
            escrow: None,
            facilitator_address: None,
            are_fees_sponsored: None,
        };

        let json = serde_json::to_string(&extra).unwrap();
        // fee_payer should be omitted (skip_serializing_if = None)
        assert!(!json.contains("feePayer"));
        // tokens should be present
        assert!(json.contains("\"tokens\""));
        assert!(json.contains("\"usdc\""));
        assert!(json.contains("\"eurc\""));
    }

    #[test]
    fn test_supported_payment_kind_extra_empty() {
        let extra = SupportedPaymentKindExtra {
            near_escrow: None,
            fee_payer: None,
            tokens: None,
            escrow: None,
            facilitator_address: None,
            are_fees_sponsored: None,
        };

        let json = serde_json::to_string(&extra).unwrap();
        // All fields should be omitted (skip_serializing_if = None)
        assert_eq!(json, "{}");
    }

    /// `extra.facilitatorAddress` and `extra.areFeesSponsored` under the
    /// names the x402 Foundation specs give them, and read back.
    #[test]
    fn the_spec_extra_fields_keep_their_wire_names() {
        let address = alloy::primitives::Address::repeat_byte(0x42);
        let extra = SupportedPaymentKindExtra {
            near_escrow: None,
            fee_payer: None,
            tokens: None,
            escrow: None,
            facilitator_address: Some(EvmAddress(address)),
            are_fees_sponsored: Some(true),
        };
        let json = serde_json::to_value(&extra).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "facilitatorAddress": format!("{address:#x}"),
                "areFeesSponsored": true,
            })
        );
        let back: SupportedPaymentKindExtra = serde_json::from_value(json).unwrap();
        assert_eq!(back.facilitator_address, Some(EvmAddress(address)));
        assert_eq!(back.are_fees_sponsored, Some(true));
    }
}

#[cfg(test)]
mod settle_response_tx_alias_tests {
    use super::*;

    fn sample() -> SettleResponse {
        // The exact raw response a consumer received and could not parse,
        // reported from production on 2026-08-01.
        serde_json::from_str(
            r#"{"success":true,
                "payer":"0x7052cA449702e5ffafbE3dc63b74C7b7d8aF402B",
                "transaction":"0x4e186e8c76658ea699ff55413d268e7b806d6b93cea880bd215ef1cdd187c3b7",
                "network":"base"}"#,
        )
        .expect("the shape the server actually emits must deserialize")
    }

    /// The regression this guards: our own SDK reads `transactionHash ||
    /// transaction_hash`, the server emitted only `transaction`, and a consumer
    /// revoked access to an already-settled payment because the hash read as
    /// undefined. All three names must go out together.
    #[test]
    fn hash_is_emitted_under_all_three_names() {
        let v: serde_json::Value = serde_json::to_value(sample()).unwrap();
        let expected = "0x4e186e8c76658ea699ff55413d268e7b806d6b93cea880bd215ef1cdd187c3b7";
        for key in ["transaction", "transactionHash", "transaction_hash"] {
            assert_eq!(
                v.get(key).and_then(|x| x.as_str()),
                Some(expected),
                "consumers read the hash under `{key}`; dropping it breaks them silently"
            );
        }
    }

    /// A client that sends the hash back under either alias must be understood.
    #[test]
    fn every_spelling_is_accepted_on_the_way_in() {
        for key in ["transaction", "transactionHash", "transaction_hash"] {
            let body = format!(
                r#"{{"success":true,"payer":"0x7052cA449702e5ffafbE3dc63b74C7b7d8aF402B",
                     "{key}":"0x4e186e8c76658ea699ff55413d268e7b806d6b93cea880bd215ef1cdd187c3b7",
                     "network":"base"}}"#
            );
            let parsed: SettleResponse =
                serde_json::from_str(&body).unwrap_or_else(|e| panic!("`{key}` rejected: {e}"));
            assert!(
                parsed.transaction.is_some(),
                "`{key}` did not populate the hash"
            );
        }
    }

    /// No hash means no keys at all — never an empty string, which a consumer
    /// would happily treat as a real receipt.
    #[test]
    fn absent_hash_emits_no_alias_keys() {
        let mut r = sample();
        r.transaction = None;
        let v: serde_json::Value = serde_json::to_value(r).unwrap();
        for key in ["transaction", "transactionHash", "transaction_hash"] {
            assert!(v.get(key).is_none(), "`{key}` must be absent, not empty");
        }
        assert_eq!(v.get("success").and_then(|x| x.as_bool()), Some(true));
    }

    /// What this crate writes, it reads back: all three names at once, and the
    /// same bytes when written again. The idempotency cache, the pre-receipt
    /// replay and `x402-axum`'s client all depend on it.
    #[test]
    fn a_response_reads_back_what_it_wrote() {
        let mut written = sample();
        written.transaction = Some(TransactionHash::Evm([0x11; 32]));
        let wire = serde_json::to_string(&written).unwrap();
        for key in [
            "\"transaction\"",
            "\"transactionHash\"",
            "\"transaction_hash\"",
        ] {
            assert!(wire.contains(key), "{key} missing from {wire}");
        }
        let read: SettleResponse = serde_json::from_str(&wire)
            .unwrap_or_else(|e| panic!("its own serialization must parse: {e}\n{wire}"));
        assert_eq!(read.transaction, Some(TransactionHash::Evm([0x11; 32])));
        assert_eq!(serde_json::to_string(&read).unwrap(), wire);
    }

    /// Two names carrying different hashes are refused, whichever two they
    /// are: a caller must never get back one of two transactions at random.
    #[test]
    fn names_that_disagree_are_refused() {
        let one = format!("0x{}", "11".repeat(32));
        let other = format!("0x{}", "22".repeat(32));
        for (a, b) in [
            ("transaction", "transactionHash"),
            ("transaction", "transaction_hash"),
            ("transactionHash", "transaction_hash"),
        ] {
            let body = serde_json::json!({
                "success": true,
                "payer": "0x7052cA449702e5ffafbE3dc63b74C7b7d8aF402B",
                "network": "base",
                a: one,
                b: other,
            });
            let error = serde_json::from_value::<SettleResponse>(body)
                .expect_err(&format!("`{a}` and `{b}` disagree; this must not parse"));
            let error = error.to_string();
            assert!(
                error.contains(a) && error.contains(b),
                "the error must name both fields: {error}"
            );
        }
    }
}

#[cfg(test)]
mod facilitator_error_reason_tests {
    use super::*;

    /// Every fixed reason reaches the wire as its own token.
    ///
    /// Under `#[serde(untagged)]` all four serialised as `null`: an untagged
    /// unit variant is written with `serialize_unit`, and `#[serde(rename)]`
    /// never applies. The rename attributes were there, and did nothing.
    #[test]
    fn every_fixed_reason_serialises_as_its_own_token() {
        let cases = [
            (
                FacilitatorErrorReason::InsufficientFunds,
                "insufficient_funds",
            ),
            (FacilitatorErrorReason::InvalidScheme, "invalid_scheme"),
            (FacilitatorErrorReason::InvalidNetwork, "invalid_network"),
            (
                FacilitatorErrorReason::UnexpectedSettleError,
                "unexpected_settle_error",
            ),
        ];
        for (reason, token) in cases {
            assert_eq!(
                serde_json::to_value(&reason).unwrap(),
                serde_json::json!(token),
                "`{token}` did not survive serialisation"
            );
        }
    }

    /// The wire token and the log line are the same string, by construction.
    #[test]
    fn the_token_is_the_display_string() {
        for token in FacilitatorErrorReason::CANONICAL {
            let reason: FacilitatorErrorReason =
                serde_json::from_value(serde_json::json!(token)).unwrap();
            assert_eq!(reason.to_string(), token);
            assert_eq!(
                serde_json::to_value(&reason).unwrap(),
                serde_json::json!(token)
            );
        }
    }

    /// A token we do not know must not fail the parse -- that is what lets the
    /// vocabulary grow without breaking a pinned client.
    #[test]
    fn an_unknown_token_becomes_free_form_rather_than_an_error() {
        let reason: FacilitatorErrorReason =
            serde_json::from_value(serde_json::json!("invalid_signature")).unwrap();
        assert!(matches!(
            &reason,
            FacilitatorErrorReason::FreeForm(s) if s == "invalid_signature"
        ));
        assert_eq!(
            serde_json::to_value(&reason).unwrap(),
            serde_json::json!("invalid_signature"),
            "a free-form token must be indistinguishable from a fixed one on the wire"
        );
    }

    /// `SettleResponse` carries the SAME enum, so a failed settle had the same
    /// hole: `errorReason` was emitted as `null` next to `success: false`.
    #[test]
    fn a_failed_settle_names_its_reason_too() {
        let response = SettleResponse {
            success: false,
            error_reason: Some(FacilitatorErrorReason::InsufficientFunds),
            payer: "0x0000000000000000000000000000000000000001"
                .parse::<EvmAddress>()
                .unwrap()
                .into(),
            transaction: None,
            network: crate::network::Network::Base,
            proof_of_payment: None,
            extensions: None,
        };
        let v = serde_json::to_value(&response).unwrap();
        assert_eq!(
            v["errorReason"],
            serde_json::json!("insufficient_funds"),
            "a settle failure must say why: {v}"
        );
    }
}

#[cfg(test)]
mod settle_response_payment_id_tests {
    use super::*;

    fn tx() -> TransactionHash {
        TransactionHash::Evm([0x11u8; 32])
    }

    fn response(transaction: Option<TransactionHash>) -> SettleResponse {
        SettleResponse {
            success: transaction.is_some(),
            error_reason: None,
            payer: "0x0000000000000000000000000000000000000001"
                .parse::<EvmAddress>()
                .unwrap()
                .into(),
            transaction,
            network: crate::network::Network::Base,
            proof_of_payment: None,
            extensions: None,
        }
    }

    /// Pinned against an INDEPENDENT keccak256 (pycryptodome), not against our
    /// own function -- comparing an implementation only to itself is how three
    /// fabricated SEAL v1 hashes passed CI for months.
    ///
    ///   preimage = "eip155:8453" ++ "11" * 32   (the tx hash, `0x` trimmed)
    #[test]
    fn the_payment_id_matches_an_independent_keccak() {
        let v = serde_json::to_value(response(Some(tx()))).unwrap();
        assert_eq!(
            v["paymentId"],
            serde_json::json!("0x411fe7c2e9a1b4fbecf94b48cc628d9c69c0752b90bfd313965a3607d322d466"),
            "settle emitted a paymentId nothing else can reproduce: {v}"
        );
    }

    /// The property that actually matters: the id we hand the payer is the one
    /// the anchor gate binds against. Derived differently, a pointer would
    /// simply never resolve -- and nothing would say why.
    #[test]
    fn the_payment_id_is_the_one_the_anchor_gate_binds_against() {
        let v = serde_json::to_value(response(Some(tx()))).unwrap();
        let bound = crate::dx402::payment_id(crate::network::Network::Base, &tx().to_string());
        assert_eq!(v["paymentId"].as_str().unwrap(), bound);
    }

    /// No transaction, no payment: an id derived from a hash that does not
    /// exist would name a payment that never happened.
    #[test]
    fn a_settle_without_a_transaction_has_no_payment_id() {
        let v = serde_json::to_value(response(None)).unwrap();
        assert!(
            v.get("paymentId").is_none(),
            "`paymentId` must be absent when nothing settled: {v}"
        );
    }

    /// The same transaction on a different chain is a different payment.
    #[test]
    fn the_network_is_part_of_the_identity() {
        let base = crate::dx402::payment_id(crate::network::Network::Base, &tx().to_string());
        let avax = crate::dx402::payment_id(crate::network::Network::Avalanche, &tx().to_string());
        assert_ne!(base, avax);
    }
}
