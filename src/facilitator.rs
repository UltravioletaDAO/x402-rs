//! Core trait defining the verification and settlement interface for x402 facilitators.
//!
//! Implementors of this trait are responsible for validating incoming payment payloads
//! against specified requirements [`Facilitator::verify`] and executing on-chain transfers [`Facilitator::settle`].

use crate::network::Network;
use crate::types::{
    MixedAddress, SettleRequest, SettleResponse, SupportedPaymentKindsResponse, VerifyRequest,
    VerifyResponse,
};
use std::fmt::{Debug, Display};
use std::future::Future;
use std::sync::Arc;

/// Trait defining the asynchronous interface for x402 payment facilitators.
///
/// This interface is implemented by any type that performs validation and
/// settlement of payment payloads according to the x402 specification.
pub trait Facilitator {
    /// The error type returned by this facilitator.
    type Error: Debug + Display;

    /// Verifies a proposed x402 payment payload against a [`VerifyRequest`].
    ///
    /// This includes checking payload integrity, signature validity, balance sufficiency,
    /// network compatibility, and compliance with the declared payment requirements.
    ///
    /// # Returns
    ///
    /// A [`VerifyResponse`] indicating success or failure, wrapped in a [`Result`].
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if any validation step fails.
    fn verify(
        &self,
        request: &VerifyRequest,
    ) -> impl Future<Output = Result<VerifyResponse, Self::Error>> + Send;

    /// Executes an on-chain x402 settlement for a valid [`SettleRequest`].
    ///
    /// This method should re-validate the payment and, if valid, perform
    /// an onchain call to settle the payment.
    ///
    /// # Returns
    ///
    /// A [`SettleResponse`] indicating whether the settlement was successful, and
    /// containing any on-chain transaction metadata.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if verification or settlement fails.
    fn settle(
        &self,
        request: &SettleRequest,
    ) -> impl Future<Output = Result<SettleResponse, Self::Error>> + Send;

    #[allow(dead_code)] // For some reason clippy believes it is not used.
    fn supported(
        &self,
    ) -> impl Future<Output = Result<SupportedPaymentKindsResponse, Self::Error>> + Send;

    /// Returns information about the current blacklist configuration.
    ///
    /// This method provides visibility into which addresses are blocked from
    /// using the facilitator. The default implementation returns an empty response.
    ///
    /// # Returns
    ///
    /// A JSON value containing blacklist statistics and entries.
    fn blacklist_info(
        &self,
    ) -> impl Future<Output = Result<serde_json::Value, Self::Error>> + Send {
        async {
            Ok(serde_json::json!({
                "total_blocked": 0,
                "evm_count": 0,
                "solana_count": 0,
                "entries": [],
                "source": "none",
                "loaded_at_startup": false
            }))
        }
    }

    /// Whether the facilitator may hand something over to `address`.
    ///
    /// `Ok(Some(reason))` when a compliance list (the sanctions lists or the
    /// custom blacklist) blocks it, `Err` when the lists could not be consulted.
    /// `POST /register` gives away an identity NFT and asks this before it
    /// mints one or reclaims a stranded one for a recipient: neither may ever
    /// reach a blocked wallet. The default screens nothing.
    fn screen_recipient(
        &self,
        address: &MixedAddress,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send {
        let _ = address;
        async { Ok(None) }
    }

    /// Whether an EVM payment from `payer` to `payee` may go through: the
    /// screening an `exact` EVM payment gets in `verify` and `settle` (both
    /// parties against the sanctions lists and the custom blacklist, logged
    /// with `amount` in the token's atomic units and `currency`), for a scheme
    /// routed around them. `upto` asks it before anything reaches the chain.
    ///
    /// `Ok(Some(reason))` when a list blocks either party or holds it for
    /// review, `Err` when the lists could not be consulted. The default
    /// screens nothing.
    fn screen_evm_payment_parties(
        &self,
        payer: alloy::primitives::Address,
        payee: alloy::primitives::Address,
        amount: String,
        currency: &str,
        network: Network,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send {
        let _ = (payer, payee, amount, currency, network);
        async { Ok(None) }
    }

    /// The one address that can settle an `upto` payment on this provider's
    /// network, which `/supported` announces as `extra.facilitatorAddress`.
    ///
    /// The payer signs it into the Permit2 witness and the proxy reverts any
    /// other sender, so it is the address settle broadcasts from and
    /// `crate::upto::permit2` requires the witness to name: the EVM provider's
    /// pinned signer. `None` for every provider that does not settle `upto`.
    /// The x402r escrow sends every call from the same signer, so
    /// `FacilitatorLocal::supported` announces escrow and commerce only on a
    /// network whose provider names one.
    fn upto_settling_address(&self) -> Option<alloy::primitives::Address> {
        None
    }

    /// The accounts this facilitator signs or pays for its settlements with,
    /// per network, as each chain spells them: what `/supported` publishes as
    /// `signers`. EVM, Solana, Fogo, Stellar, Algorand and Sui name the
    /// address of a key the provider was built with, so a rotated key is
    /// announced the moment it signs and a retired one the moment it stops;
    /// an EVM provider that rotates through several keys lists all of them,
    /// since a settle lands on any. NEAR and Hedera name an account the
    /// provider is configured with and signs for with its key (NEAR's relayer;
    /// Hedera's fee payer, checked against its key when the provider starts).
    /// A Sui settle whose sender pays its own gas carries no signature of
    /// ours. XRPL lists nothing: it only relays what the payer signed.
    fn settle_signers(&self) -> Vec<(Network, Vec<String>)> {
        Vec::new()
    }
}

impl<T: Facilitator> Facilitator for Arc<T> {
    type Error = T::Error;

    fn verify(
        &self,
        request: &VerifyRequest,
    ) -> impl Future<Output = Result<VerifyResponse, Self::Error>> + Send {
        self.as_ref().verify(request)
    }

    fn settle(
        &self,
        request: &SettleRequest,
    ) -> impl Future<Output = Result<SettleResponse, Self::Error>> + Send {
        self.as_ref().settle(request)
    }

    fn supported(
        &self,
    ) -> impl Future<Output = Result<SupportedPaymentKindsResponse, Self::Error>> + Send {
        self.as_ref().supported()
    }

    fn blacklist_info(
        &self,
    ) -> impl Future<Output = Result<serde_json::Value, Self::Error>> + Send {
        self.as_ref().blacklist_info()
    }

    fn screen_recipient(
        &self,
        address: &MixedAddress,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send {
        self.as_ref().screen_recipient(address)
    }

    fn screen_evm_payment_parties(
        &self,
        payer: alloy::primitives::Address,
        payee: alloy::primitives::Address,
        amount: String,
        currency: &str,
        network: Network,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send {
        self.as_ref()
            .screen_evm_payment_parties(payer, payee, amount, currency, network)
    }

    fn upto_settling_address(&self) -> Option<alloy::primitives::Address> {
        self.as_ref().upto_settling_address()
    }

    fn settle_signers(&self) -> Vec<(Network, Vec<String>)> {
        self.as_ref().settle_signers()
    }
}
