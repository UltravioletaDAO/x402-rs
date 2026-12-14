use std::future::Future;
use std::time::SystemTimeError;

#[cfg(feature = "algorand")]
use crate::chain::algorand::AlgorandProvider;
use crate::chain::evm::EvmProvider;
use crate::chain::near::NearProvider;
use crate::chain::solana::SolanaProvider;
use crate::chain::stellar::StellarProvider;
#[cfg(feature = "sui")]
use crate::chain::sui::SuiProvider;
#[cfg(feature = "xrpl")]
use crate::chain::xrpl::XrplProvider;
use crate::facilitator::Facilitator;
use crate::network::{Network, NetworkFamily};
use crate::types::{
    MixedAddress, Scheme, SettleRequest, SettleResponse, SupportedPaymentKindsResponse,
    TransactionHash, VerifyRequest, VerifyResponse,
};

#[cfg(feature = "algorand")]
pub mod algorand;
pub mod evm;
#[cfg(feature = "hedera")]
pub mod hedera;
#[cfg(feature = "hedera")]
use hedera::HederaProvider;
pub mod eip6492_sponsor;
pub mod failure;
pub mod gas_ceiling;
pub mod near;
pub mod solana;
pub mod stellar;
#[cfg(feature = "sui")]
pub mod sui;
#[cfg(feature = "xrpl")]
pub mod xrpl;

/// Default whole-request timeout for outbound HTTP calls made by chain
/// RPC/API clients on the payment path (verify/settle). Algorand, Stellar and
/// XRPL each build a `reqwest::Client` directly for calls their SDK doesn't
/// cover (simulation, Horizon/Soroban, rippled JSON-RPC). Without this,
/// reqwest's default is no timeout at all, so an RPC that accepts the TCP
/// connection and never responds hangs the request until the ALB's 600s idle
/// timeout. Override with the `RPC_REQUEST_TIMEOUT_SECS` env var.
///
/// Same name and default as EVM's local timeout in `chain/evm.rs` (which
/// builds its own `reqwest::Client` for alloy's transport, since it needs a
/// couple of RPC-specific layers these plain clients don't) - one operator
/// knob (`RPC_REQUEST_TIMEOUT_SECS`) controls the request timeout everywhere
/// a chain module talks HTTP, EVM included, even though EVM does not call the
/// helpers below.
pub const RPC_REQUEST_TIMEOUT_SECS: u64 = 10;

/// Default TCP connect-phase timeout for the same clients. Override with
/// `RPC_CONNECT_TIMEOUT_SECS`. See [`RPC_REQUEST_TIMEOUT_SECS`] for why this
/// name and default are shared with `chain/evm.rs`.
pub const RPC_CONNECT_TIMEOUT_SECS: u64 = 3;

/// [`RPC_REQUEST_TIMEOUT_SECS`], honoring an `RPC_REQUEST_TIMEOUT_SECS` env override.
pub fn rpc_http_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(env_secs_override(
        "RPC_REQUEST_TIMEOUT_SECS",
        RPC_REQUEST_TIMEOUT_SECS,
    ))
}

/// [`RPC_CONNECT_TIMEOUT_SECS`], honoring an `RPC_CONNECT_TIMEOUT_SECS` env
/// override.
pub fn rpc_http_connect_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(env_secs_override(
        "RPC_CONNECT_TIMEOUT_SECS",
        RPC_CONNECT_TIMEOUT_SECS,
    ))
}

/// How long a startup probe that did not pass waits before it runs again: 30 s
/// after the first attempt, 60 s after every later one.
///
/// The re-probe only changes what the logs say. It never decides whether a
/// network is served: a configured network is in `/supported` whatever its
/// probes answer, and `/health/ready` measures its state on its own. Through
/// 2.39.3 a native Hedera ledger whose probe timed out at startup was left out
/// of `/supported` until the next deploy.
pub fn reprobe_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_secs(if attempt == 0 { 30 } else { 60 })
}

/// Wait `delay(attempt)`, run `probe`, and repeat until it gives a verdict;
/// return that verdict with the number of attempts it took. The loop behind
/// both startup re-probes (`chain_identity`, native Hedera), with the delay as
/// a parameter so a test can run it without waiting a minute.
pub async fn reprobe<T, F, Fut>(
    mut probe: F,
    delay: impl Fn(u32) -> std::time::Duration,
) -> (T, u32)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let mut attempt = 0;
    loop {
        tokio::time::sleep(delay(attempt)).await;
        attempt += 1;
        if let Some(verdict) = probe().await {
            return (verdict, attempt);
        }
    }
}

fn env_secs_override(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

pub enum NetworkProvider {
    Evm(EvmProvider),
    Solana(SolanaProvider),
    Near(NearProvider),
    Stellar(StellarProvider),
    #[cfg(feature = "hedera")]
    Hedera(HederaProvider),
    #[cfg(feature = "xrpl")]
    Xrpl(XrplProvider),
    #[cfg(feature = "algorand")]
    Algorand(AlgorandProvider),
    #[cfg(feature = "sui")]
    Sui(SuiProvider),
}

pub trait FromEnvByNetworkBuild: Sized {
    fn from_env(
        network: Network,
    ) -> impl Future<Output = Result<Option<Self>, Box<dyn std::error::Error>>> + Send;
}

impl FromEnvByNetworkBuild for NetworkProvider {
    async fn from_env(network: Network) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let family: NetworkFamily = network.into();
        let provider = match family {
            NetworkFamily::Evm => {
                let provider = EvmProvider::from_env(network).await?;
                provider.map(NetworkProvider::Evm)
            }
            NetworkFamily::Solana => {
                let provider = SolanaProvider::from_env(network).await?;
                provider.map(NetworkProvider::Solana)
            }
            NetworkFamily::Near => {
                let provider = NearProvider::from_env(network).await?;
                provider.map(NetworkProvider::Near)
            }
            #[cfg(feature = "hedera")]
            NetworkFamily::Hedera => HederaProvider::from_env(network).await?.map(NetworkProvider::Hedera),
            NetworkFamily::Stellar => {
                let provider = StellarProvider::from_env(network).await?;
                provider.map(NetworkProvider::Stellar)
            }
            #[cfg(feature = "xrpl")]
            NetworkFamily::Xrpl => {
                let provider = XrplProvider::from_env(network).await?;
                provider.map(NetworkProvider::Xrpl)
            }
            #[cfg(feature = "algorand")]
            NetworkFamily::Algorand => {
                let provider = AlgorandProvider::from_env(network).await?;
                provider.map(NetworkProvider::Algorand)
            }
            #[cfg(feature = "sui")]
            NetworkFamily::Sui => {
                let provider = SuiProvider::from_env(network).await?;
                provider.map(NetworkProvider::Sui)
            }
        };
        Ok(provider)
    }
}

pub trait NetworkProviderOps {
    fn signer_address(&self) -> MixedAddress;
    fn network(&self) -> Network;
}

impl NetworkProviderOps for NetworkProvider {
    fn signer_address(&self) -> MixedAddress {
        match self {
            NetworkProvider::Evm(provider) => provider.signer_address(),
            NetworkProvider::Solana(provider) => provider.signer_address(),
            NetworkProvider::Near(provider) => provider.signer_address(),
            NetworkProvider::Stellar(provider) => provider.signer_address(),
            #[cfg(feature = "hedera")]
            NetworkProvider::Hedera(provider) => provider.signer_address(),
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(provider) => provider.signer_address(),
            #[cfg(feature = "algorand")]
            NetworkProvider::Algorand(provider) => provider.signer_address(),
            #[cfg(feature = "sui")]
            NetworkProvider::Sui(provider) => provider.signer_address(),
        }
    }

    fn network(&self) -> Network {
        match self {
            NetworkProvider::Evm(provider) => provider.network(),
            NetworkProvider::Solana(provider) => provider.network(),
            NetworkProvider::Near(provider) => provider.network(),
            NetworkProvider::Stellar(provider) => provider.network(),
            #[cfg(feature = "hedera")]
            NetworkProvider::Hedera(provider) => provider.network(),
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(provider) => provider.network(),
            #[cfg(feature = "algorand")]
            NetworkProvider::Algorand(provider) => provider.network(),
            #[cfg(feature = "sui")]
            NetworkProvider::Sui(provider) => provider.network(),
        }
    }
}

impl Facilitator for NetworkProvider {
    type Error = FacilitatorLocalError;

    async fn verify(&self, request: &VerifyRequest) -> Result<VerifyResponse, Self::Error> {
        match self {
            NetworkProvider::Evm(provider) => provider.verify(request).await,
            NetworkProvider::Solana(provider) => provider.verify(request).await,
            NetworkProvider::Near(provider) => provider.verify(request).await,
            NetworkProvider::Stellar(provider) => provider.verify(request).await,
            #[cfg(feature = "hedera")]
            NetworkProvider::Hedera(provider) => provider.verify(request).await,
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(provider) => provider.verify(request).await,
            #[cfg(feature = "algorand")]
            NetworkProvider::Algorand(provider) => provider.verify(request).await,
            #[cfg(feature = "sui")]
            NetworkProvider::Sui(provider) => provider.verify(request).await,
        }
    }

    async fn settle(&self, request: &SettleRequest) -> Result<SettleResponse, Self::Error> {
        match self {
            // Under a receipt admission, an EVM settlement that fails before
            // `send_transaction_from` latched `receipts::sending` never left
            // this process, and the admission can be released. After the latch
            // this mark is ignored.
            NetworkProvider::Evm(provider) => provider
                .settle(request)
                .await
                .inspect_err(|_| crate::receipts::unsent("evm_settle")),
            NetworkProvider::Solana(provider) => provider.settle(request).await,
            NetworkProvider::Near(provider) => provider.settle(request).await,
            NetworkProvider::Stellar(provider) => provider.settle(request).await,
            #[cfg(feature = "hedera")]
            NetworkProvider::Hedera(provider) => provider.settle(request).await,
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(provider) => provider.settle(request).await,
            #[cfg(feature = "algorand")]
            NetworkProvider::Algorand(provider) => provider.settle(request).await,
            #[cfg(feature = "sui")]
            NetworkProvider::Sui(provider) => provider.settle(request).await,
        }
    }

    async fn supported(&self) -> Result<SupportedPaymentKindsResponse, Self::Error> {
        match self {
            NetworkProvider::Evm(provider) => provider.supported().await,
            NetworkProvider::Solana(provider) => provider.supported().await,
            NetworkProvider::Near(provider) => provider.supported().await,
            NetworkProvider::Stellar(provider) => provider.supported().await,
            #[cfg(feature = "hedera")]
            NetworkProvider::Hedera(provider) => provider.supported().await,
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(provider) => provider.supported().await,
            #[cfg(feature = "algorand")]
            NetworkProvider::Algorand(provider) => provider.supported().await,
            #[cfg(feature = "sui")]
            NetworkProvider::Sui(provider) => provider.supported().await,
        }
    }

    fn upto_settling_address(&self) -> Option<alloy::primitives::Address> {
        match self {
            NetworkProvider::Evm(provider) => Some(provider.pinned_signer()),
            _ => None,
        }
    }

    fn settle_signers(&self) -> Vec<(Network, Vec<String>)> {
        let signers = match self {
            // Every key the provider rotates through (`EvmProvider::signer_addresses`),
            // the pinned one among them: `exact`, `upto`, the escrow and
            // commerce operators and the ERC-8004 writes all send from these.
            // EIP-55 checksummed.
            NetworkProvider::Evm(provider) => provider
                .signer_addresses()
                .iter()
                .map(|address| address.to_checksum(None))
                .collect(),
            // Nothing: the XRPL provider only relays. The payer signs the
            // Payment and pays its fee, and the facilitator submits it. A
            // configured seed derives an address, but nothing is ever signed
            // with it, so naming it would attribute settles to an account
            // that took no part in them.
            #[cfg(feature = "xrpl")]
            NetworkProvider::Xrpl(_) => Vec::new(),
            // The fee payer (SVM), relayer (NEAR), fee-paying account (Stellar,
            // Algorand, Hedera) or gas sponsor (Sui) that signs each settle.
            other => vec![other.signer_address().to_string()],
        };
        if signers.is_empty() {
            return Vec::new();
        }
        vec![(NetworkProviderOps::network(self), signers)]
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FacilitatorLocalError {
    /// The network is not supported by this facilitator.
    #[error("Unsupported network")]
    UnsupportedNetwork(Option<MixedAddress>),
    /// The network is not supported by this facilitator.
    #[error("Network mismatch: expected {1}, actual {2}")]
    NetworkMismatch(Option<MixedAddress>, Network, Network),
    /// Scheme mismatch.
    #[error("Scheme mismatch: expected {1}, actual {2}")]
    SchemeMismatch(Option<MixedAddress>, Scheme, Scheme),
    /// Invalid address.
    #[error("Invalid address: {0}")]
    InvalidAddress(String),
    /// The `pay_to` recipient in the requirements doesn't match the `to` address in the payload.
    #[error("Incompatible payload receivers (payload: {1}, requirements: {2})")]
    ReceiverMismatch(MixedAddress, String, String),
    /// Failed to read a system clock to check timing.
    #[error("Can not get system clock")]
    ClockError(#[source] SystemTimeError),
    /// The `validAfter`/`validBefore` fields on the authorization are not within bounds.
    #[error("Invalid timing: {1}")]
    InvalidTiming(MixedAddress, String),
    /// Low-level contract interaction failure (e.g. call failed, method not found).
    #[error("Invalid contract call: {0}")]
    ContractCall(String),
    /// EIP-712 signature is invalid or mismatched.
    #[error("Invalid signature: {1}")]
    InvalidSignature(MixedAddress, String),
    /// The payer's on-chain balance is insufficient for the payment.
    #[error("Insufficient funds")]
    InsufficientFunds(MixedAddress),
    /// The payload's `value` is not enough to meet the requirements.
    #[error("Insufficient value")]
    InsufficientValue(MixedAddress),
    /// The payload decoding failed.
    #[error("Decoding error: {0}")]
    DecodingError(String),
    /// Address is blocked by blacklist.
    #[error("Blocked address: {1}")]
    BlockedAddress(MixedAddress, String),
    /// The transaction was broadcast and we never reached a verdict on it.
    ///
    /// This is NOT a failed settlement: the transaction may well be mined. It
    /// is the one place where the "settlement submitted" / "settlement
    /// confirmed" distinction survives past the response, so the hash has to
    /// travel with the error. Reported as `ContractCall` until now, which
    /// threw the hash away and left the caller with a correlation id and
    /// nothing to look up on chain -- the concrete shape of the double-spend
    /// risk, because a caller with no hash can only retry.
    #[error("Settlement unconfirmed: {0} on {1}")]
    SettlementUnconfirmed(TransactionHash, Network),
    /// This process is not currently authorized to sign for the shared EVM
    /// signer.
    ///
    /// Not a failure of the request and not a failure of the chain: the writer
    /// lease moved, or its grant ran out, between the moment the request was
    /// routed here and the moment it asked to sign. Reported as `ContractCall`
    /// until 2026-09-10, which made it a `400` — telling a caller with a
    /// perfectly good payload that the payload was wrong.
    #[error("writer lease not held: {0}")]
    WriterLeaseUnavailable(String),
    /// The transaction's gas estimate is above the ceiling for its kind of
    /// call on its network (`chain::gas_ceiling`). Refused before a nonce was
    /// reserved: nothing was sent.
    #[error("gas_over_limit: estimated {estimated} gas on {network}, above the ceiling of {ceiling} for this call; not sent")]
    GasOverLimit {
        network: Network,
        estimated: u64,
        ceiling: u64,
    },
    /// The asset is not on this network's allow-list (`src/network.rs`).
    ///
    /// A verdict on the request, not a failure of the facilitator. Reported as
    /// `Other` until 2.28.0, which answered `internal_error (ref: <uuid>)`: a
    /// client with a wrong `asset` was told we had broken, and handed a
    /// correlation id only we can resolve.
    #[error("unsupported_asset: network={1}, asset={2}")]
    UnsupportedAsset(Option<MixedAddress>, Network, String),
    /// The recipient of a NEAR payment is not registered on the token, and the
    /// relayer is not paying for new registrations right now: a spending cap or
    /// its balance floor (`chain::near`), or a count it could not read.
    ///
    /// A verdict on the payment as it stands, answered
    /// `recipient_not_registered` before anything is spent. Registering the
    /// recipient on the token (`storage_deposit`) or retrying later clears it.
    /// The string is which limit refused it, for the logs.
    #[error("recipient_not_registered: {1}")]
    RecipientNotRegistered(MixedAddress, String),
    /// A verdict on the payment, named by a stable token from a closed set
    /// (`crate::permit2::exact`'s refusals): the caller gets `code` as its
    /// `invalidReason`, and `detail` stays in the server log.
    #[error("{code}: {detail}")]
    Refused {
        payer: MixedAddress,
        code: &'static str,
        detail: String,
    },
    /// Other errors.
    #[error("{0}")]
    Other(String),
}

/// Refuse an asset that is not on `network`'s allow-list in `src/network.rs`.
///
/// The one place every family asks, so the rejection has one shape:
/// [`FacilitatorLocalError::UnsupportedAsset`], which reaches the caller as the
/// verdict `invalid_asset`.
pub fn assert_supported_asset(
    network: Network,
    payer: Option<MixedAddress>,
    asset: &MixedAddress,
) -> Result<(), FacilitatorLocalError> {
    if crate::network::is_supported_asset(network, asset) {
        Ok(())
    } else {
        Err(FacilitatorLocalError::UnsupportedAsset(
            payer,
            network,
            asset.to_string(),
        ))
    }
}
