//! Facilitator implementation for x402 payments using on-chain verification and settlement.
//!
//! This module provides a [`Facilitator`] implementation that validates x402 payment payloads
//! and performs on-chain settlements using ERC-3009 `transferWithAuthorization`.
//!
//! Features include:
//! - EIP-712 signature recovery
//! - ERC-20 balance checks
//! - Contract interaction using Alloy
//! - Network-specific configuration via [`ProviderCache`] and [`USDCDeployment`]

use std::str::FromStr;
use std::sync::Arc;
use tracing::instrument;

use crate::chain::FacilitatorLocalError;
use crate::facilitator::Facilitator;
use crate::network::Network;
use crate::provider_cache::{HasProviderMap, ProviderMap};
use crate::types::{
    EscrowSupportedInfo, EvmAddress, Scheme, SettleRequest, SettleResponse, SupportedPaymentKind,
    SupportedPaymentKindExtra, SupportedPaymentKindsResponse, VerifyRequest, VerifyResponse,
    X402Version,
};

// Compliance module
#[cfg(feature = "solana")]
use x402_compliance::SolanaExtractor;
use x402_compliance::{ComplianceChecker, EvmExtractor, ScreeningDecision, TransactionContext};

/// The chain behind an advertised identifier, whichever way it is written.
/// Defined in `network.rs` since `POST /accepts` needs the same answer.
use crate::network::resolve_network;

/// Every identifier that names this chain, in a stable order: the v1 name
/// first, the CAIP-2 id second.
///
/// Published on each entry as `networkAliases` so that a reader never has to
/// infer that `base` and `eip155:8453` are the same network. Inferring it is
/// not hypothetical: a first attempt at the `/networks` page paired the two
/// forms by their token-and-scheme signature and got 24 of 39 right, which
/// means it could print the wrong chain id beside the right network.
fn network_aliases_of(network: Network) -> Vec<String> {
    if !network.supports_v1() { return vec![network.to_caip2()]; }
    vec![network.to_string(), network.to_caip2()]
}

/// The same payment kind, named the other way round, or `None` when the chain
/// resolves to neither form.
///
/// The x402 version tracks the naming form, exactly as it always has for
/// `exact`: a v1 chain name goes out as x402 v1, a CAIP-2 id as x402 v2.
fn network_form_counterpart(kind: &SupportedPaymentKind) -> Option<SupportedPaymentKind> {
    if !resolve_network(&kind.network)?.supports_v1() { return None; }
    let (x402_version, network) = match Network::from_str(&kind.network) {
        Ok(network) => (X402Version::V2, network.to_caip2()),
        Err(_) => (
            X402Version::V1,
            Network::from_caip2(&kind.network)?.to_string(),
        ),
    };
    Some(SupportedPaymentKind {
        x402_version,
        scheme: kind.scheme,
        network,
        network_aliases: None,
        extra: kind.extra.clone(),
    })
}

/// Everything a client can tell apart about one advertised kind.
///
/// `extra` is part of the identity on purpose: the `escrow` scheme publishes
/// one entry per deployed PaymentOperator on the same network, and those
/// entries differ in nothing else. Keying without it would collapse them.
fn kind_identity(kind: &SupportedPaymentKind) -> String {
    format!(
        "{}|{}|{}|{}",
        kind.x402_version.as_u8(),
        kind.scheme,
        kind.network,
        serde_json::to_string(&kind.extra).unwrap_or_default(),
    )
}

/// The `escrow` and `commerce` entries of `/supported`, one pass over
/// `ESCROW_NETWORKS`.
///
/// - `escrow`: one entry per PaymentOperator the network declares, on the
///   network's own escrow and collector.
/// - `commerce`: the set a merchant deploys its own operator against -- the
///   x402r CREATE3 addresses (interop with `@x402r/helpers`), except on the
///   canonical v1 networks (Arc), where the CREATE3 set has no code and the
///   entry names the canonical v1 escrow, factory and collector instead.
///   `/settle` relays only to declared operators, so an operator deployed
///   this way is served once it is declared in `OperatorAddresses`.
///
/// On the canonical v1 networks an operator is announced only while
/// `operator_verified` says it passed its self-check (`autoverify`). Every
/// other network is announced exactly as it always was.
///
/// Every `escrow` entry also carries `lifecycleSigners` (the network's
/// declared lifecycle signers, `{}` when none) and `lifecycleSignersVersion`,
/// from the same `OperatorAddresses::lifecycle_signer_map` the lifecycle gate
/// admits `declared_signer` from. `commerce` entries carry neither.
///
/// Every `escrow` entry also carries `lifecycleEnforced` and
/// `lifecycleEnforcedVersion`: whether its operator's `release` and
/// `refundInEscrow` are refused without an accepted lifecycle order under the
/// mode the facilitator runs (`lifecycle_auth::effective_mode` of
/// `ESCROW_LIFECYCLE_AUTH` and `OperatorAddresses::lifecycle_enforced_set`,
/// what the gate applies).
pub(crate) fn escrow_supported_kinds(
    operator_verified: impl Fn(Network, alloy::primitives::Address) -> bool,
) -> Vec<SupportedPaymentKind> {
    escrow_supported_kinds_from(
        crate::payment_operator::addresses::OperatorAddresses::for_network,
        crate::payment_operator::lifecycle_auth::mode(),
        operator_verified,
    )
}

/// [`escrow_supported_kinds`] over `table` in place of
/// `OperatorAddresses::for_network` and `global` in place of
/// `ESCROW_LIFECYCLE_AUTH`, so the announcement can be held to a table that
/// declares lifecycle signers and enforced operators.
pub(crate) fn escrow_supported_kinds_from(
    table: impl Fn(Network) -> Option<crate::payment_operator::addresses::OperatorAddresses>,
    global: crate::payment_operator::lifecycle_auth::Mode,
    operator_verified: impl Fn(Network, alloy::primitives::Address) -> bool,
) -> Vec<SupportedPaymentKind> {
    use crate::payment_operator::addresses::{
        canonical_v1, create3, is_canonical_v1_network, ESCROW_NETWORKS,
        LIFECYCLE_ENFORCED_VERSION, LIFECYCLE_SIGNERS_VERSION,
    };
    use crate::payment_operator::lifecycle_auth::{effective_mode, Mode};

    let entry = |scheme: Scheme,
                 network: Network,
                 escrow,
                 operator,
                 collector,
                 lifecycle_signers: Option<
        std::collections::BTreeMap<alloy::primitives::Address, alloy::primitives::Address>,
    >,
                 lifecycle_enforced: Option<bool>| SupportedPaymentKind {
        x402_version: X402Version::V2,
        scheme,
        network: network.to_caip2(),
        network_aliases: None,
        extra: Some(SupportedPaymentKindExtra {
            near_escrow: None,
            fee_payer: None,
            tokens: None,
            escrow: Some(EscrowSupportedInfo {
                escrow_address: EvmAddress(escrow),
                operator_address: EvmAddress(operator),
                token_collector: EvmAddress(collector),
                lifecycle_signers_version: lifecycle_signers
                    .as_ref()
                    .map(|_| LIFECYCLE_SIGNERS_VERSION),
                lifecycle_signers,
                lifecycle_enforced_version: lifecycle_enforced.map(|_| LIFECYCLE_ENFORCED_VERSION),
                lifecycle_enforced,
            }),
            facilitator_address: None,
            are_fees_sponsored: None,
        }),
    };

    let mut kinds = Vec::new();
    for &network in ESCROW_NETWORKS {
        let Some(addrs) = table(network) else {
            continue;
        };
        let canonical = is_canonical_v1_network(network);
        let lifecycle_signers = addrs.lifecycle_signer_map();
        for &operator in &addrs.payment_operators {
            if canonical && !operator_verified(network, operator) {
                continue;
            }
            let enforced =
                effective_mode(global, addrs.lifecycle_enforced_for(operator)) == Mode::Enforce;
            kinds.push(entry(
                Scheme::Escrow,
                network,
                addrs.escrow,
                operator,
                addrs.token_collector,
                Some(lifecycle_signers.clone()),
                Some(enforced),
            ));
        }
        let (escrow, factory, collector) = if canonical {
            (
                canonical_v1::ESCROW,
                canonical_v1::FACTORY_PAYMENT_OPERATOR,
                canonical_v1::TOKEN_COLLECTOR,
            )
        } else {
            (
                create3::ESCROW,
                create3::FACTORY_PAYMENT_OPERATOR,
                create3::TOKEN_COLLECTOR,
            )
        };
        kinds.push(entry(
            Scheme::Commerce,
            network,
            escrow,
            factory,
            collector,
            None,
            None,
        ));
    }
    kinds
}

/// Advertise every kind under BOTH ways of naming its chain.
///
/// `/supported` publishes each chain twice: by its v1 name (`base`) and by its
/// CAIP-2 id (`eip155:8453`). Until 2026-09-03 only `exact` got both, because
/// the mirroring ran as its own pass BEFORE `escrow`, `commerce` and `upto`
/// were pushed. Measured against production on 2026-09-02: `exact` 38 and 38,
/// and zero v1 entries across the other three schemes. A client that
/// discovers schemes by reading the v1 entries -- which is every integration
/// written before CAIP-2 existed -- concluded this facilitator has no escrow
/// at all. The advertisement was not incomplete, it was wrong.
///
/// So the mirroring is ONE pass over the finished list and every scheme goes
/// through it by construction. A scheme added later is advertised under both
/// forms without its author having to know that both forms exist.
///
/// A kind whose network resolves to neither form is left exactly as it is:
/// inventing an identifier would be worse than publishing only one.
pub(crate) fn advertise_under_both_network_forms(
    mut kinds: Vec<SupportedPaymentKind>,
) -> Vec<SupportedPaymentKind> {
    let mut seen: std::collections::HashSet<String> = kinds.iter().map(kind_identity).collect();

    let mirrored: Vec<SupportedPaymentKind> = kinds
        .iter()
        .filter_map(network_form_counterpart)
        .filter(|counterpart| seen.insert(kind_identity(counterpart)))
        .collect();

    kinds.extend(mirrored);

    // Strictly additive, and set here because this is the one place that has
    // already resolved every entry's chain. An entry whose network resolves to
    // no known chain keeps `network_aliases` absent: saying nothing beats
    // inventing an identifier.
    for kind in &mut kinds {
        if let Some(network) = resolve_network(&kind.network) {
            kind.network_aliases = Some(network_aliases_of(network));
        }
    }

    kinds
}

/// x402 v1 defines no Permit2 payload, so a v1 entry lists only the tokens a
/// v1 payload can pay: a Permit2-only token (CAUD) is announced under its
/// network's CAIP-2 id, as x402 v2, alone. A v1 entry left with no token at
/// all is not announced.
fn v1_kinds_without_permit2_only_tokens(
    kinds: Vec<SupportedPaymentKind>,
) -> Vec<SupportedPaymentKind> {
    kinds
        .into_iter()
        .filter_map(|mut kind| {
            if kind.x402_version != X402Version::V1 {
                return Some(kind);
            }
            let Some(tokens) = kind.extra.as_mut().and_then(|extra| extra.tokens.as_mut()) else {
                return Some(kind);
            };
            if tokens
                .iter()
                .all(|token| token.asset_transfer_method.is_none())
            {
                return Some(kind);
            }
            tokens.retain(|token| token.asset_transfer_method.is_none());
            (!tokens.is_empty()).then_some(kind)
        })
        .collect()
}

/// A concrete [`Facilitator`] implementation that verifies and settles x402 payments
/// using a network-aware provider cache.
///
/// This type is generic over the [`ProviderMap`] implementation used to access EVM providers,
/// which enables testing or customization beyond the default [`ProviderCache`].
pub struct FacilitatorLocal<A> {
    provider_map: A,
    compliance_checker: Arc<Box<dyn ComplianceChecker>>,
}

impl<A> FacilitatorLocal<A> {
    /// Creates a new [`FacilitatorLocal`] with the given provider cache and compliance checker.
    ///
    /// The provider cache is used to resolve the appropriate EVM provider for each payment's target network.
    /// The compliance checker is used to screen addresses against OFAC, UN, UK, EU sanctions lists.
    pub fn new(provider_map: A, compliance_checker: Arc<Box<dyn ComplianceChecker>>) -> Self {
        FacilitatorLocal {
            provider_map,
            compliance_checker,
        }
    }

    /// Returns a reference to the underlying provider map.
    ///
    /// This is used by the escrow module to access network-specific providers
    /// for x402r escrow settlement.
    pub fn provider_map(&self) -> &A {
        &self.provider_map
    }
}

// Implement HasProviderMap to allow escrow module to access providers
impl<A: ProviderMap> HasProviderMap for FacilitatorLocal<A> {
    type Map = A;

    fn provider_map(&self) -> &Self::Map {
        &self.provider_map
    }
}

// Delegate ProviderMap so the WS-E attestation task can look up providers
// straight from the shared `Arc<FacilitatorLocal<_>>` axum state.
impl<A: ProviderMap> ProviderMap for FacilitatorLocal<A> {
    type Value = A::Value;

    fn by_network<N: std::borrow::Borrow<crate::network::Network>>(
        &self,
        network: N,
    ) -> Option<&Self::Value> {
        self.provider_map.by_network(network)
    }

    fn values(&self) -> impl Iterator<Item = &Self::Value> + Send {
        self.provider_map.values()
    }
}

impl<A, E> Facilitator for FacilitatorLocal<A>
where
    A: ProviderMap + Sync,
    A::Value: Facilitator<Error = E>,
    E: Send,
    FacilitatorLocalError: From<E>,
{
    type Error = FacilitatorLocalError;

    /// Verifies a proposed x402 payment payload against a passed [`PaymentRequirements`].
    ///
    /// This function validates the signature, timing, receiver match, network, scheme, and on-chain
    /// balance sufficiency for the token. If all checks pass, return a [`VerifyResponse::Valid`].
    ///
    /// Called from the `/verify` HTTP endpoint on the facilitator.
    ///
    /// # Errors
    ///
    /// Returns [`FacilitatorLocalError`] if any check fails, including:
    /// - scheme/network mismatch,
    /// - receiver mismatch,
    /// - invalid signature,
    /// - expired or future-dated timing,
    /// - insufficient funds,
    /// - unsupported network.
    #[instrument(skip_all, err, fields(network = %request.payment_payload.network))]
    async fn verify(&self, request: &VerifyRequest) -> Result<VerifyResponse, Self::Error> {
        tracing::debug!(
            "Verifying payment for network={}",
            request.payment_payload.network
        );

        let network = request.network();

        // Perform compliance screening before verification
        tracing::debug!("Performing compliance screening for verification");
        self.perform_compliance_screening(&request.payment_payload.payload, network)
            .await?;
        tracing::debug!("Compliance screening passed for verification");

        tracing::debug!("Resolving provider for network={}", network);
        let provider = self
            .provider_map
            .by_network(network)
            .ok_or(FacilitatorLocalError::UnsupportedNetwork(None))?;
        tracing::debug!("Provider resolved, calling verify on network provider");
        let verify_response = provider.verify(request).await?;
        match &verify_response {
            VerifyResponse::Valid { payer } => {
                tracing::debug!("Verification complete: Valid, payer={:?}", payer);
            }
            VerifyResponse::Invalid { reason, payer } => {
                tracing::debug!(
                    "Verification complete: Invalid, reason={:?}, payer={:?}",
                    reason,
                    payer
                );
            }
        }
        Ok(verify_response)
    }

    /// Executes an x402 payment on-chain using ERC-3009 `transferWithAuthorization`.
    ///
    /// This function performs the same validations as `verify`, then sends the authorized transfer
    /// via a smart contract and waits for transaction receipt.
    ///
    /// Called from the `/settle` HTTP endpoint on the facilitator.
    ///
    /// # Errors
    ///
    /// Returns [`FacilitatorLocalError`] if validation or contract call fails. Transaction receipt is included
    /// in the response on success or failure.
    #[instrument(skip_all, err, fields(network = %request.payment_payload.network))]
    async fn settle(&self, request: &SettleRequest) -> Result<SettleResponse, Self::Error> {
        use crate::types::ExactPaymentPayload;

        let network = request.network();
        tracing::debug!("Settlement request received for network={}", network);

        // CRITICAL: Re-screen compliance before settlement (don't trust prior verify call)
        tracing::debug!("Performing compliance screening before settlement");
        self.perform_compliance_screening(&request.payment_payload.payload, network)
            .await?;
        tracing::debug!("Compliance screening passed for settlement");

        tracing::debug!("Resolving provider for settlement on network={}", network);
        let provider = self.provider_map.by_network(network).ok_or_else(|| {
            tracing::error!("No provider found for network={}", network);
            FacilitatorLocalError::UnsupportedNetwork(None)
        })?;
        tracing::debug!(
            "Provider resolved, initiating settlement on network={}",
            network
        );
        let settle_response = provider.settle(request).await?;
        tracing::debug!(
            "Settlement response received: success={}, tx_hash={:?}, network={:?}",
            settle_response.success,
            settle_response.transaction,
            settle_response.network
        );
        Ok(settle_response)
    }

    async fn supported(&self) -> Result<SupportedPaymentKindsResponse, Self::Error> {
        let mut kinds = vec![];
        for provider in self.provider_map.values() {
            let supported = provider.supported().await.ok();
            let mut supported_kinds = supported.map(|k| k.kinds).unwrap_or_default();
            kinds.append(&mut supported_kinds);
        }

        // NOTE: the pass that names every chain BOTH ways runs once, at the
        // very END of this function. It used to run here, which is precisely
        // why only `exact` ever got both forms -- everything pushed below was
        // pushed after the mirror had already been taken. Push one entry per
        // scheme here and let `advertise_under_both_network_forms` finish it.

        // Add FHE transfer scheme support (proxied to Zama Lambda)
        // Zama FHEVM on Ethereum Sepolia testnet
        // Note: extra is None because FHE requests are proxied to the Zama Lambda facilitator
        // which handles its own fee_payer and token configuration (ERC7984 standard)
        // Only the v1 form is pushed: the mirroring pass derives
        // `eip155:11155111` from the Network enum, so the CAIP-2 id is never
        // typed out here to drift away from `Network::to_caip2`.
        // Only while ENABLE_ZAMA is on (decision 171: off) -- see crate::zama.
        if crate::zama::is_enabled() {
            kinds.push(SupportedPaymentKind {
                x402_version: X402Version::V1,
                scheme: Scheme::FheTransfer,
                network: "ethereum-sepolia".to_string(),
                network_aliases: None,
                extra: None, // FHE proxy handles fee_payer internally
            });
        }

        // Add x402r escrow/commerce scheme support (PaymentOperator-based escrow)
        // on the networks with deployed PaymentOperator contracts, while
        // ENABLE_PAYMENT_OPERATOR=true -- and only where this facilitator has
        // the EVM provider that settles them. Escrow sends every call from
        // that provider's pinned signer (`payment_operator::operator`); on a
        // network without one, every escrow settle answers `ProviderNotFound`,
        // and a buyer who signed an authorization there finds out only then.
        // Ethereum Sepolia was announced that way until 2.60.3: its contracts
        // are deployed, but production configures no RPC for it.
        if crate::payment_operator::is_enabled() {
            kinds.extend(
                escrow_supported_kinds(crate::payment_operator::autoverify::is_verified)
                    .into_iter()
                    .filter(|kind| {
                        resolve_network(&kind.network).is_some_and(|network| {
                            self.provider_map
                                .by_network(network)
                                .and_then(|provider| provider.upto_settling_address())
                                .is_some()
                        })
                    }),
            );
        }

        // Add upto scheme support (Permit2-based variable amount settlement)
        // Only if ENABLE_UPTO=true
        //
        // ONLY on chains where the proxy actually has code. The address is the
        // same everywhere (deterministic CREATE2), and this used to be read as
        // "therefore it works everywhere" — so `upto` was advertised on every
        // EVM network carrying `exact`, including five where the deployment was
        // never replayed. Advertising an unsettleable scheme is worse than not
        // offering it: the client only finds out after signing a Permit2
        // authorization, and a signed authorization does not un-sign itself.
        if crate::upto::is_enabled() {
            // Collect the EVM networks carrying `exact`, resolved through the
            // Network enum rather than by matching an `eip155:` prefix. The
            // prefix test only ever saw the mirrored CAIP-2 entries, so this
            // list was silently coupled to the mirror running FIRST; now that
            // it runs last, reading the v1 entries is the only thing that
            // works -- and it is the thing that was always meant.
            let mut evm_networks: Vec<Network> = kinds
                .iter()
                .filter(|k| k.scheme == Scheme::Exact)
                .filter_map(|k| resolve_network(&k.network))
                .filter(|network| crate::upto::types::is_proxy_deployed_on(*network))
                .collect();
            evm_networks.sort_by_key(|network| network.to_caip2());
            evm_networks.dedup();

            for network in evm_networks {
                // `extra.facilitatorAddress` (x402 Foundation `scheme_upto_evm.md`,
                // "Facilitator Address Discovery"): the client MUST sign it into
                // `witness.facilitator`, and settle accepts no other. A kind
                // without it cannot be paid, so a network whose provider names
                // no settling address is not offered `upto` at all.
                let Some(settling) = self
                    .provider_map
                    .by_network(network)
                    .and_then(|provider| provider.upto_settling_address())
                else {
                    tracing::warn!(%network, "upto not announced: no settling address for the network");
                    continue;
                };
                kinds.push(SupportedPaymentKind {
                    x402_version: X402Version::V2,
                    scheme: Scheme::Upto,
                    network: network.to_caip2(),
                    network_aliases: None,
                    // The Permit2 domain is always "Permit2": the address is
                    // the only thing a client needs from here.
                    extra: Some(SupportedPaymentKindExtra {
                        fee_payer: None,
                        tokens: None,
                        escrow: None,
                        near_escrow: None,
                        facilitator_address: Some(EvmAddress(settling)),
                        are_fees_sponsored: None,
                    }),
                });
            }
        }

        // Every scheme, under both ways of naming its chain. Once, here, over
        // the finished list -- see the function's own doc comment for what
        // made that placement load-bearing.
        let kinds = advertise_under_both_network_forms(kinds);
        let kinds = v1_kinds_without_permit2_only_tokens(kinds);

        Ok(SupportedPaymentKindsResponse { kinds })
    }

    fn settle_signers(&self) -> Vec<(Network, Vec<String>)> {
        self.provider_map
            .values()
            .flat_map(|provider| provider.settle_signers())
            .collect()
    }

    async fn screen_recipient(
        &self,
        address: &crate::types::MixedAddress,
    ) -> Result<Option<String>, Self::Error> {
        // The same lists `verify` and `settle` screen payers and payees against.
        match self
            .compliance_checker
            .screen_address(&address.to_string())
            .await
        {
            Ok(ScreeningDecision::Clear) => Ok(None),
            Ok(ScreeningDecision::Block { reason }) | Ok(ScreeningDecision::Review { reason }) => {
                Ok(Some(reason))
            }
            Err(e) => Err(FacilitatorLocalError::Other(format!(
                "Compliance screening failed: {e}"
            ))),
        }
    }

    async fn screen_evm_payment_parties(
        &self,
        payer: alloy::primitives::Address,
        payee: alloy::primitives::Address,
        amount: String,
        currency: &str,
        network: crate::network::Network,
    ) -> Result<Option<String>, Self::Error> {
        // `exact`'s own EVM screening, so both schemes consult and log alike.
        match self
            .screen_evm_payment(
                crate::types::EvmAddress(payer),
                crate::types::EvmAddress(payee),
                amount,
                currency,
                network,
            )
            .await
        {
            Ok(()) => Ok(None),
            Err(FacilitatorLocalError::BlockedAddress(_, reason)) => Ok(Some(reason)),
            Err(e) => Err(e),
        }
    }

    async fn blacklist_info(&self) -> Result<serde_json::Value, Self::Error> {
        // Get compliance checker metadata
        let metadata = self.compliance_checker.list_metadata();

        Ok(serde_json::json!({
            "status": "loaded",
            "compliance_enabled": true,
            "lists": metadata.into_iter().map(|(name, meta)| {
                serde_json::json!({
                    "name": name,
                    "enabled": meta.enabled,
                    "record_count": meta.record_count,
                    "last_updated": meta.last_updated,
                    "source_url": meta.source_url
                })
            }).collect::<Vec<_>>()
        }))
    }
}

// Private helper methods
impl<A> FacilitatorLocal<A>
where
    A: ProviderMap + Sync,
{
    /// Screen an EVM payment's payer and payee: the one EVM screening, for
    /// both `exact` transfer methods.
    async fn screen_evm_payment(
        &self,
        from: crate::types::EvmAddress,
        to: crate::types::EvmAddress,
        amount: String,
        currency: &str,
        network: crate::network::Network,
    ) -> Result<(), FacilitatorLocalError> {
        use crate::types::MixedAddress;

        // Extract payer and payee addresses
        let (payer, payee) = EvmExtractor::extract_addresses(&from, &to).map_err(|e| {
            FacilitatorLocalError::Other(format!("Address extraction failed: {}", e))
        })?;

        // Create transaction context for audit logging
        let context = TransactionContext {
            amount,
            currency: currency.to_string(),
            network: format!("{:?}", network),
            transaction_id: None,
        };

        // Screen both payer and payee
        tracing::debug!("Screening EVM payment: payer={}, payee={}", payer, payee);
        let screening_result = self
            .compliance_checker
            .screen_payment(&payer, &payee, &context)
            .await
            .map_err(|e| {
                FacilitatorLocalError::Other(format!("Compliance screening failed: {}", e))
            })?;

        match screening_result.decision {
            ScreeningDecision::Block { reason } => {
                tracing::warn!("Payment blocked by compliance: {}", reason);
                return Err(FacilitatorLocalError::BlockedAddress(
                    MixedAddress::Evm(from),
                    reason,
                ));
            }
            ScreeningDecision::Review { reason } => {
                tracing::warn!("Payment requires manual review: {}", reason);
                return Err(FacilitatorLocalError::BlockedAddress(
                    MixedAddress::Evm(from),
                    format!("Manual review required: {}", reason),
                ));
            }
            ScreeningDecision::Clear => {
                tracing::debug!("Payment cleared compliance screening");
            }
        }

        Ok(())
    }

    /// Private helper: Perform compliance screening for payment payload
    ///
    /// This method screens both payer and payee addresses against OFAC, UN, UK, EU sanctions lists
    /// and custom blacklist. Used by both verify() and settle() to ensure compliance.
    async fn perform_compliance_screening(
        &self,
        payload: &crate::types::ExactPaymentPayload,
        network: crate::network::Network,
    ) -> Result<(), FacilitatorLocalError> {
        use crate::types::ExactPaymentPayload;

        match payload {
            #[cfg(feature = "hedera")]
            ExactPaymentPayload::Hedera(payload) => {
                let decoded = crate::chain::hedera::codec::Decoded::from_base64(&payload.transaction)
                    .map_err(FacilitatorLocalError::DecodingError)?;
                let (payer, payee, amount, currency) = decoded.screening_parties().map_err(FacilitatorLocalError::DecodingError)?;
                let context = TransactionContext { amount: amount.to_string(), currency, network: network.to_caip2(), transaction_id: None };
                let result = self.compliance_checker.screen_payment(&payer.to_string(), &payee.to_string(), &context).await
                    .map_err(|_| FacilitatorLocalError::Other("Hedera compliance unavailable".into()))?;
                match result.decision {
                    ScreeningDecision::Clear => Ok(()),
                    ScreeningDecision::Block { reason } | ScreeningDecision::Review { reason } => Err(FacilitatorLocalError::BlockedAddress(crate::types::MixedAddress::Hedera(payer), reason)),
                }
            }
            ExactPaymentPayload::Evm(evm_payload) => {
                self.screen_evm_payment(
                    evm_payload.authorization.from,
                    evm_payload.authorization.to,
                    evm_payload.authorization.value.to_string(),
                    "USDC",
                    network,
                )
                .await
            }
            // The payer who signed, and the witness recipient the proxy pays.
            ExactPaymentPayload::EvmPermit2(permit2) => {
                let auth = &permit2.permit2_authorization;
                self.screen_evm_payment(
                    auth.from,
                    auth.witness.to,
                    auth.permitted.amount.to_string(),
                    // The token's own symbol: CAUD is neither USDC nor 6 decimals.
                    crate::network::permit2_only_token(
                        network,
                        &crate::types::MixedAddress::Evm(auth.permitted.token),
                    )
                    .map_or("unknown", |token| token.symbol()),
                    network,
                )
                .await
            }
            ExactPaymentPayload::Solana(solana_payload) => {
                #[cfg(feature = "solana")]
                {
                    // Extract Solana addresses from transaction
                    match SolanaExtractor::extract_addresses(&solana_payload.transaction) {
                        Ok((payer, payee)) => {
                            tracing::debug!(
                                "Extracted Solana addresses: payer={}, payee={}",
                                payer,
                                payee
                            );

                            let context = TransactionContext {
                                amount: "unknown".to_string(),
                                currency: "SOL/SPL".to_string(),
                                network: format!("{:?}", network),
                                transaction_id: None,
                            };

                            let screening_result = self
                                .compliance_checker
                                .screen_payment(&payer, &payee, &context)
                                .await
                                .map_err(|e| {
                                    FacilitatorLocalError::Other(format!(
                                        "Compliance screening failed: {}",
                                        e
                                    ))
                                })?;

                            match screening_result.decision {
                                ScreeningDecision::Block { reason } => {
                                    tracing::warn!(
                                        "Solana payment blocked by compliance: {}",
                                        reason
                                    );
                                    return Err(FacilitatorLocalError::Other(format!(
                                        "Payment blocked: {}",
                                        reason
                                    )));
                                }
                                ScreeningDecision::Review { reason } => {
                                    tracing::warn!(
                                        "Solana payment requires manual review: {}",
                                        reason
                                    );
                                    return Err(FacilitatorLocalError::Other(format!(
                                        "Manual review required: {}",
                                        reason
                                    )));
                                }
                                ScreeningDecision::Clear => {
                                    tracing::debug!("Solana payment cleared compliance screening");
                                }
                            }

                            Ok(())
                        }
                        Err(e) => {
                            // TEMPORARY FIX: FAIL-OPEN until blacklist is properly configured
                            // TODO: Revert to FAIL-CLOSED once Solana blacklist addresses are available
                            // Original error: Failed to deserialize Solana transaction
                            tracing::warn!(
                                "Failed to extract Solana addresses for screening: {}. \
                            ALLOWING transaction temporarily (compliance check bypassed). \
                            TODO: Re-enable strict compliance once blacklist is configured.",
                                e
                            );
                            Ok(())
                        }
                    }
                }

                #[cfg(not(feature = "solana"))]
                {
                    Err(FacilitatorLocalError::Other(
                        "Solana support not enabled".to_string(),
                    ))
                }
            }
            ExactPaymentPayload::Near(_near_payload) => {
                #[cfg(feature = "near")]
                {
                    // Extract NEAR addresses from delegate action
                    // For now, allow NEAR transactions through (compliance will be added later)
                    tracing::debug!(
                        "NEAR payment compliance check: allowing transaction (TODO: implement NEAR compliance)"
                    );
                    Ok(())
                }

                #[cfg(not(feature = "near"))]
                {
                    Err(FacilitatorLocalError::Other(
                        "NEAR support not enabled".to_string(),
                    ))
                }
            }
            ExactPaymentPayload::Stellar(_) | ExactPaymentPayload::StellarTransaction(_) => {
                #[cfg(feature = "stellar")]
                {
                    // For now, allow Stellar transactions through (compliance will be added later)
                    tracing::debug!(
                        "Stellar payment compliance check: allowing transaction (TODO: implement Stellar compliance)"
                    );
                    Ok(())
                }

                #[cfg(not(feature = "stellar"))]
                {
                    Err(FacilitatorLocalError::Other(
                        "Stellar support not enabled".to_string(),
                    ))
                }
            }
            #[cfg(feature = "algorand")]
            ExactPaymentPayload::Algorand(_algorand_payload) => {
                // For now, allow Algorand transactions through (compliance will be added later)
                tracing::debug!(
                    "Algorand payment compliance check: allowing transaction (TODO: implement Algorand compliance)"
                );
                Ok(())
            }
            #[cfg(feature = "sui")]
            ExactPaymentPayload::Sui(_) | ExactPaymentPayload::SuiTransaction(_) => {
                // For now, allow Sui transactions through (compliance will be added later)
                tracing::debug!(
                    "Sui payment compliance check: allowing transaction (TODO: implement Sui compliance)"
                );
                Ok(())
            }
            ExactPaymentPayload::SolanaSettlementAccount(_sa_payload) => {
                // Settlement account payloads contain an already-submitted transaction signature.
                // Compliance screening will be done when verifying the on-chain transaction.
                tracing::debug!(
                    "Settlement account compliance check: will verify on-chain transaction"
                );
                Ok(())
            }
            #[cfg(feature = "xrpl")]
            ExactPaymentPayload::Xrpl(_xrpl_payload) => {
                // XRPL pre-signed transactions: no compliance screening at this layer.
                tracing::debug!("XRPL payment compliance check: allowing transaction");
                Ok(())
            }
        }
    }
}

/// `/supported` the way production builds it, for the tests that guard it.
#[cfg(all(
    test,
    feature = "solana",
    feature = "near",
    feature = "stellar",
    feature = "algorand",
    feature = "sui",
    feature = "xrpl",
    feature = "hedera"
))]
pub(crate) mod production_profile;

#[cfg(test)]
mod supported_advertisement_tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn kind(x402_version: X402Version, scheme: Scheme, network: &str) -> SupportedPaymentKind {
        SupportedPaymentKind {
            x402_version,
            scheme,
            network: network.to_string(),
            network_aliases: None,
            extra: None,
        }
    }

    fn escrow_kind(network: &str, operator_byte: u8) -> SupportedPaymentKind {
        SupportedPaymentKind {
            x402_version: X402Version::V2,
            scheme: Scheme::Escrow,
            network: network.to_string(),
            network_aliases: None,
            extra: Some(SupportedPaymentKindExtra {
                near_escrow: None,
                fee_payer: None,
                tokens: None,
                escrow: Some(EscrowSupportedInfo {
                    escrow_address: EvmAddress(alloy::primitives::Address::repeat_byte(1)),
                    operator_address: EvmAddress(alloy::primitives::Address::repeat_byte(
                        operator_byte,
                    )),
                    token_collector: EvmAddress(alloy::primitives::Address::repeat_byte(3)),
                    lifecycle_signers: None,
                    lifecycle_signers_version: None,
                    lifecycle_enforced: None,
                    lifecycle_enforced_version: None,
                }),
                facilitator_address: None,
                are_fees_sponsored: None,
            }),
        }
    }

    /// The shape `/supported` actually published on 2026-09-02: `exact` under
    /// both ways of naming the chain, `escrow` / `commerce` / `upto` under the
    /// CAIP-2 form alone.
    fn shape_measured_before_the_fix() -> Vec<SupportedPaymentKind> {
        vec![
            kind(X402Version::V1, Scheme::Exact, "base"),
            kind(X402Version::V2, Scheme::Exact, "eip155:8453"),
            kind(X402Version::V1, Scheme::Exact, "polygon"),
            kind(X402Version::V2, Scheme::Exact, "eip155:137"),
            escrow_kind("eip155:8453", 2),
            kind(X402Version::V2, Scheme::Commerce, "eip155:8453"),
            kind(X402Version::V2, Scheme::Upto, "eip155:8453"),
        ]
    }

    /// Which ways of naming a chain each (scheme, chain) pair is published
    /// under: `(v1 name seen, CAIP-2 id seen)`.
    fn forms_seen(kinds: &[SupportedPaymentKind]) -> HashMap<(String, Network), (bool, bool)> {
        let mut seen: HashMap<(String, Network), (bool, bool)> = HashMap::new();
        for k in kinds {
            let (network, is_caip2) = match Network::from_str(&k.network) {
                Ok(network) => (network, false),
                Err(_) => match Network::from_caip2(&k.network) {
                    Some(network) => (network, true),
                    None => continue,
                },
            };
            let entry = seen.entry((k.scheme.to_string(), network)).or_default();
            if is_caip2 {
                entry.1 = true;
            } else {
                entry.0 = true;
            }
        }
        seen
    }

    /// The defect, stated as an invariant: a scheme published under only one
    /// of the two ways of naming a chain, while another scheme on that same
    /// chain gets both, is an advertisement that lies by omission. Measured
    /// before the fix: `exact` 38 v1 entries, `escrow` / `commerce` / `upto`
    /// zero between them, so a v1 client read "this facilitator has no
    /// escrow".
    #[test]
    fn no_scheme_is_advertised_under_fewer_forms_than_another() {
        let published = advertise_under_both_network_forms(shape_measured_before_the_fix());
        let seen = forms_seen(&published);

        assert!(!seen.is_empty(), "the fixture published nothing");
        for ((scheme, network), (v1_name, caip2)) in &seen {
            assert!(
                *v1_name && *caip2,
                "{scheme} on {network} is advertised under one form only \
                 (v1 name: {v1_name}, CAIP-2: {caip2})"
            );
        }
    }

    /// The v1 half is the half that was missing, so name it outright rather
    /// than leaving it implied by the invariant above.
    #[test]
    fn escrow_commerce_and_upto_gain_their_v1_names() {
        let published = advertise_under_both_network_forms(shape_measured_before_the_fix());

        for scheme in [Scheme::Escrow, Scheme::Commerce, Scheme::Upto] {
            let v1_entries: Vec<&SupportedPaymentKind> = published
                .iter()
                .filter(|k| k.scheme == scheme && k.network == "base")
                .collect();
            assert_eq!(
                v1_entries.len(),
                1,
                "{scheme} must be discoverable as `base`, not only as `eip155:8453`"
            );
            assert_eq!(v1_entries[0].x402_version, X402Version::V1);
        }
    }

    /// `escrow` publishes one entry per deployed PaymentOperator on the same
    /// chain, differing in nothing but `extra`. A dedup key that ignored
    /// `extra` would silently drop every operator but the first.
    #[test]
    fn operators_that_differ_only_in_extra_all_survive() {
        let published = advertise_under_both_network_forms(vec![
            escrow_kind("eip155:8453", 2),
            escrow_kind("eip155:8453", 9),
        ]);

        let v1_escrows: Vec<&SupportedPaymentKind> = published
            .iter()
            .filter(|k| k.scheme == Scheme::Escrow && k.network == "base")
            .collect();
        assert_eq!(v1_escrows.len(), 2, "one v1 entry per deployed operator");

        let operators: HashSet<String> = v1_escrows
            .iter()
            .map(|k| {
                k.extra
                    .as_ref()
                    .and_then(|e| e.escrow.as_ref())
                    .map(|e| e.operator_address.0.to_string())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(operators.len(), 2, "the two operators must stay distinct");
    }

    /// A scheme that already pushed both forms by hand must not gain a third
    /// copy. This is what lets the pass be applied to the whole list without
    /// auditing who pushed what.
    #[test]
    fn a_kind_already_published_under_both_forms_is_not_duplicated() {
        let published = advertise_under_both_network_forms(vec![
            kind(X402Version::V1, Scheme::FheTransfer, "ethereum-sepolia"),
            kind(X402Version::V2, Scheme::FheTransfer, "eip155:11155111"),
        ]);
        assert_eq!(published.len(), 2);
    }

    /// A network the enum does not know is left exactly as it was. Inventing
    /// an identifier for it would be worse than publishing only one form.
    #[test]
    fn an_unresolvable_network_is_left_alone() {
        let published = advertise_under_both_network_forms(vec![kind(
            X402Version::V1,
            Scheme::Exact,
            "not-a-network",
        )]);
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].network, "not-a-network");
    }

    /// The mirror derives the CAIP-2 id from the enum, never from a string
    /// typed at the push site, so the two can never drift apart.
    #[test]
    fn the_caip2_twin_comes_from_the_network_enum() {
        let published = advertise_under_both_network_forms(vec![kind(
            X402Version::V1,
            Scheme::FheTransfer,
            "ethereum-sepolia",
        )]);
        let twin = published
            .iter()
            .find(|k| k.x402_version == X402Version::V2)
            .expect("the CAIP-2 twin must be generated");
        assert_eq!(twin.network, Network::EthereumSepolia.to_caip2());
    }
}

/// `/supported` before and after celo-sepolia (44787 -> 11142220) and
/// hyperevm-testnet (333 -> 998) moved to the chain ids their RPCs answer for,
/// compared entry by entry.
#[cfg(test)]
mod testnet_chain_id_supported_diff_tests {
    use super::*;
    use crate::network::{exact_payment_tokens, NetworkFamily};
    use alloy::primitives::Address;
    use serde_json::Value;

    /// `GET /supported` as production served it at 2026-09-23T07:19Z, running
    /// 2.39.0 -- the last release that published celo-sepolia as
    /// `eip155:44787` and hyperevm-testnet as `eip155:333`. Captured with
    /// `curl -s .../supported | jq .`, with one
    /// edit: the four Sui 32-byte identifiers (two fee payers, two coin types)
    /// are cut to `0xabcd...wxyz`, because this repository's pre-commit hook
    /// refuses any `0x` + 64 hex, the shape of a private key. They live in
    /// `extra`, which these tests carry as opaque, so nothing checked here
    /// depends on them.
    const SUPPORTED_BEFORE: &str =
        include_str!("../tests/fixtures/supported-before-celo-sepolia.json");

    fn before_json() -> Vec<Value> {
        let response: Value = serde_json::from_str(SUPPORTED_BEFORE).expect("the fixture is JSON");
        response["kinds"].as_array().expect("`kinds`").clone()
    }

    /// A stand-in `extra` that carries only its index into `extras`.
    fn stand_in(index: usize) -> SupportedPaymentKindExtra {
        let tag = EvmAddress(Address::left_padding_from(&(index as u64).to_be_bytes()));
        SupportedPaymentKindExtra {
            near_escrow: None,
            fee_payer: None,
            tokens: None,
            escrow: Some(EscrowSupportedInfo {
                escrow_address: tag,
                operator_address: tag,
                token_collector: tag,
                lifecycle_signers: None,
                lifecycle_signers_version: None,
                lifecycle_enforced: None,
                lifecycle_enforced_version: None,
            }),
            facilitator_address: None,
            are_fees_sponsored: None,
        }
    }

    /// Production's entries as the mirror takes them, plus every distinct
    /// `extra` they carried.
    ///
    /// `extra` rides through the mirror untouched, but not every `extra`
    /// production publishes reads back into the struct: an XRPL token is
    /// published as `currency.issuer`, a spelling `MixedAddress` writes and
    /// does not read. So each distinct `extra` travels as a numbered stand-in
    /// -- distinct, because escrow entries on one chain differ in nothing else
    /// and the mirror must not merge them -- and is put back by [`to_json`].
    fn before() -> (Vec<SupportedPaymentKind>, Vec<Value>) {
        let mut extras: Vec<Value> = Vec::new();
        let kinds = before_json()
            .into_iter()
            .map(|k| {
                let extra = match &k["extra"] {
                    Value::Null => None,
                    extra => {
                        let index = extras.iter().position(|e| e == extra).unwrap_or_else(|| {
                            extras.push(extra.clone());
                            extras.len() - 1
                        });
                        Some(stand_in(index))
                    }
                };
                SupportedPaymentKind {
                    x402_version: serde_json::from_value(k["x402Version"].clone()).unwrap(),
                    scheme: serde_json::from_value(k["scheme"].clone()).unwrap(),
                    network: k["network"].as_str().unwrap().to_string(),
                    network_aliases: serde_json::from_value(k["networkAliases"].clone()).unwrap(),
                    extra,
                }
            })
            .collect();
        (kinds, extras)
    }

    /// An entry back as `/supported` would print it, its real `extra` restored.
    fn to_json(kind: &SupportedPaymentKind, extras: &[Value]) -> Value {
        let mut json = serde_json::to_value(kind).unwrap();
        if let Some(escrow) = kind.extra.as_ref().and_then(|e| e.escrow.as_ref()) {
            let tag = escrow.escrow_address.0;
            let index = u64::from_be_bytes(tag.as_slice()[12..].try_into().unwrap());
            json["extra"] = extras[index as usize].clone();
        }
        json
    }

    /// One comparable line per entry, sorted, so the order the providers
    /// happen to be iterated in does not count as a change.
    fn lines(kinds: &[Value]) -> Vec<String> {
        let mut lines: Vec<String> = kinds.iter().map(Value::to_string).collect();
        lines.sort();
        lines
    }

    /// The same deployment, republished through today's code.
    ///
    /// Each chain goes in once, under the v1 name its provider pushes (or its
    /// only name, for a chain with no v1 form), and the mirror derives the
    /// rest -- the CAIP-2 ids and every `networkAliases` -- from `Network`.
    /// The v1 name is the fixed point: it is what the providers push for
    /// `exact`, and it did not change.
    fn republished(before: &[SupportedPaymentKind]) -> Vec<SupportedPaymentKind> {
        let seeds = before
            .iter()
            .filter(|k| match k.network_aliases.as_deref() {
                Some([v1, _caip2]) => k.network == *v1,
                _ => true,
            })
            .map(|k| SupportedPaymentKind {
                network_aliases: None,
                ..k.clone()
            })
            .collect();
        advertise_under_both_network_forms(seeds)
    }

    /// The whole of `/supported`, before and after: the only differences are
    /// the CAIP-2 ids of celo-sepolia and hyperevm-testnet, each in its own
    /// entry and in the aliases of its v1 entry. Every other chain, scheme,
    /// token, operator and alias comes out exactly as production published it.
    #[test]
    fn moving_the_two_testnets_changes_no_other_entry_of_supported() {
        let (kinds, extras) = before();
        assert_eq!(kinds.len(), 156, "the fixture is the full list");
        let before = before_json();
        let after: Vec<Value> = republished(&kinds)
            .iter()
            .map(|k| to_json(k, &extras))
            .collect();

        let expected: Vec<Value> = before
            .iter()
            .map(|k| {
                Value::from_str(
                    &k.to_string()
                        .replace("\"eip155:44787\"", "\"eip155:11142220\"")
                        .replace("\"eip155:333\"", "\"eip155:998\""),
                )
                .unwrap()
            })
            .collect();
        assert_eq!(lines(&after), lines(&expected));

        // And the entries that moved are exactly the two testnets' two each.
        let before_lines = lines(&before);
        let after_lines = lines(&after);
        let gone: Vec<&String> = before_lines
            .iter()
            .filter(|l| !after_lines.contains(l))
            .collect();
        let new: Vec<&String> = after_lines
            .iter()
            .filter(|l| !before_lines.contains(l))
            .collect();
        assert_eq!(
            (gone.len(), new.len()),
            (4, 4),
            "gone: {gone:#?}\nnew: {new:#?}"
        );
        for (name, old, current) in [
            ("celo-sepolia", "eip155:44787", "eip155:11142220"),
            ("hyperevm-testnet", "eip155:333", "eip155:998"),
        ] {
            let named = |l: &&&String| l.contains(&format!("\"{name}\""));
            assert_eq!(gone.iter().filter(named).count(), 2, "{name}");
            assert_eq!(new.iter().filter(named).count(), 2, "{name}");
            assert!(gone.iter().filter(named).all(|l| l.contains(old)));
            assert!(new.iter().filter(named).all(|l| l.contains(current)));
            assert!(!after_lines
                .iter()
                .any(|l| l.contains(&format!("\"{old}\""))));
        }
    }

    /// The token lists are not rebuilt by the mirror, so they are checked
    /// against the table that builds them: every EVM `exact` entry production
    /// published lists exactly the tokens `exact_payment_tokens` gives today.
    /// The two testnets' USDC keep their address and decimals; only their
    /// EIP-712 name changed, and `/supported` does not publish that. The
    /// Permit2-only tokens (CAUD on Polygon, 2.61.0) postdate the capture and
    /// are left out of the comparison; every other token is held to it.
    #[test]
    fn no_network_publishes_a_different_token() {
        let mut checked = 0;
        for kind in before_json() {
            let Ok(network) = Network::from_str(kind["network"].as_str().unwrap()) else {
                continue;
            };
            if kind["scheme"] != "exact"
                || !matches!(NetworkFamily::from(network), NetworkFamily::Evm)
            {
                continue;
            }
            let published_then: Vec<_> = exact_payment_tokens(network)
                .into_iter()
                .filter(|token| token.asset_transfer_method.is_none())
                .collect();
            assert_eq!(
                kind["extra"]["tokens"],
                serde_json::to_value(published_then).unwrap(),
                "{network}: the token list changed"
            );
            checked += 1;
        }
        // Every EVM chain carrying `exact` in the fixture, celo-sepolia included.
        assert_eq!(checked, 26, "EVM exact entries compared");
    }
}

#[cfg(test)]
mod network_alias_tests {
    use super::*;

    /// Every chain this facilitator can advertise must be able to say its own
    /// name both ways. If one cannot, the test names it rather than skipping
    /// it: a chain with no mapping is information, not an exception to hide.
    #[test]
    fn every_supported_network_resolves_from_both_of_its_names() {
        let mut broken: Vec<String> = Vec::new();

        for &network in Network::variants() {
            let v1_name = network.to_string();
            let caip2 = network.to_caip2();

            if Network::from_str(&v1_name).ok() != Some(network) {
                broken.push(format!(
                    "{network:?}: v1 name `{v1_name}` does not parse back"
                ));
            }
            if Network::from_caip2(&caip2) != Some(network) {
                broken.push(format!(
                    "{network:?}: CAIP-2 id `{caip2}` does not parse back"
                ));
            }
            if resolve_network(&v1_name) != resolve_network(&caip2) {
                broken.push(format!(
                    "{network:?}: `{v1_name}` and `{caip2}` resolve to different chains"
                ));
            }
        }

        assert!(
            broken.is_empty(),
            "networks whose two identifiers do not map to each other:\n  {}",
            broken.join("\n  ")
        );
    }

    /// The alias list is what ties the two entries of one chain together, so
    /// it has to hold BOTH identifiers on BOTH entries -- an entry that listed
    /// only the other form would still leave a reader guessing which entry it
    /// belongs to.
    #[test]
    fn both_entries_of_a_chain_carry_the_same_pair_of_aliases() {
        let published = advertise_under_both_network_forms(vec![SupportedPaymentKind {
            x402_version: X402Version::V1,
            scheme: Scheme::Exact,
            network: "base".to_string(),
            network_aliases: None,
            extra: None,
        }]);

        assert_eq!(
            published.len(),
            2,
            "the chain is published under both names"
        );
        for kind in &published {
            let aliases = kind
                .network_aliases
                .as_ref()
                .unwrap_or_else(|| panic!("{} carries no aliases", kind.network));
            assert_eq!(aliases, &["base".to_string(), "eip155:8453".to_string()]);
            assert!(
                aliases.contains(&kind.network),
                "an entry must appear in its own alias list"
            );
        }
    }

    /// Each alias has to name an entry that is actually published, or the
    /// field points at nothing.
    #[test]
    fn every_alias_names_an_entry_that_exists() {
        let published = advertise_under_both_network_forms(vec![
            SupportedPaymentKind {
                x402_version: X402Version::V2,
                scheme: Scheme::Escrow,
                network: "eip155:8453".to_string(),
                network_aliases: None,
                extra: None,
            },
            SupportedPaymentKind {
                x402_version: X402Version::V1,
                scheme: Scheme::Exact,
                network: "polygon".to_string(),
                network_aliases: None,
                extra: None,
            },
        ]);

        for kind in &published {
            for alias in kind.network_aliases.iter().flatten() {
                assert!(
                    published
                        .iter()
                        .any(|k| k.scheme == kind.scheme && &k.network == alias),
                    "{} lists alias `{alias}`, which no published entry uses",
                    kind.network
                );
            }
        }
    }

    /// The field has to survive the conversion `/supported` actually performs.
    /// `get_supported` does not serialise the v1 struct: it converts through
    /// `SupportedPaymentKindsResponseV1ToV2::to_v2` first, and the first cut of
    /// this change computed `networkAliases` correctly and then dropped it
    /// there. The unit tests above all passed; only curling the running binary
    /// showed 0 of 68 entries carrying the field.
    #[test]
    fn the_alias_survives_the_conversion_that_reaches_the_wire() {
        use crate::types_v2::SupportedPaymentKindsResponseV1ToV2;

        let kinds = advertise_under_both_network_forms(vec![SupportedPaymentKind {
            x402_version: X402Version::V1,
            scheme: Scheme::Exact,
            network: "base".to_string(),
            network_aliases: None,
            extra: None,
        }]);
        let response = SupportedPaymentKindsResponse { kinds }.to_v2(vec![], Default::default());

        let json = serde_json::to_string(&response).expect("serializes");
        for kind in &response.kinds {
            assert_eq!(
                kind.network_aliases.as_deref(),
                Some(["base".to_string(), "eip155:8453".to_string()].as_slice()),
                "the wire type dropped the alias for {}",
                kind.network
            );
        }
        assert_eq!(
            json.matches("networkAliases").count(),
            2,
            "both published entries must carry it on the wire: {json}"
        );
    }

    /// The field is additive: an entry on a chain the enum does not know keeps
    /// it absent, so nothing existing changes shape and no identifier is
    /// invented.
    #[test]
    fn an_unknown_chain_gets_no_invented_alias() {
        let published = advertise_under_both_network_forms(vec![SupportedPaymentKind {
            x402_version: X402Version::V1,
            scheme: Scheme::Exact,
            network: "not-a-network".to_string(),
            network_aliases: None,
            extra: None,
        }]);

        assert_eq!(published.len(), 1);
        assert!(published[0].network_aliases.is_none());

        // ...and `networkAliases` disappears from the JSON entirely, rather
        // than showing up as null for a client to trip over.
        let json = serde_json::to_string(&published[0]).expect("serializes");
        assert!(!json.contains("networkAliases"), "got: {json}");
    }
}

#[cfg(test)]
mod escrow_supported_tests {
    use super::*;
    use crate::payment_operator::addresses::{
        canonical_v1, create3, OperatorAddresses, ESCROW_NETWORKS,
    };
    use alloy::primitives::Address;
    use serde_json::Value;
    use std::collections::HashMap;

    /// The escrow/commerce entries exactly as `supported()` built them through
    /// 2.40.0, kept verbatim as the oracle for every network but Arc.
    fn as_built_through_2_40(networks: &[Network]) -> Vec<SupportedPaymentKind> {
        let mut kinds = Vec::new();
        for &network in networks {
            if let Some(addrs) = OperatorAddresses::for_network(network) {
                // Escrow scheme: per-chain legacy addresses, one entry per deployed operator
                for &operator in &addrs.payment_operators {
                    let escrow_extra = SupportedPaymentKindExtra {
                        near_escrow: None,
                        fee_payer: None,
                        tokens: None,
                        escrow: Some(EscrowSupportedInfo {
                            escrow_address: EvmAddress(addrs.escrow),
                            operator_address: EvmAddress(operator),
                            token_collector: EvmAddress(addrs.token_collector),
                            lifecycle_signers: None,
                            lifecycle_signers_version: None,
                            lifecycle_enforced: None,
                            lifecycle_enforced_version: None,
                        }),
                        facilitator_address: None,
                        are_fees_sponsored: None,
                    };

                    kinds.push(SupportedPaymentKind {
                        x402_version: X402Version::V2,
                        scheme: Scheme::Escrow,
                        network: network.to_caip2(),
                        network_aliases: None,
                        extra: Some(escrow_extra),
                    });
                }

                // Commerce scheme: CREATE3 canonical addresses (no operator — merchant-specific)
                let commerce_extra = SupportedPaymentKindExtra {
                    near_escrow: None,
                    fee_payer: None,
                    tokens: None,
                    escrow: Some(EscrowSupportedInfo {
                        escrow_address: EvmAddress(create3::ESCROW),
                        operator_address: EvmAddress(create3::FACTORY_PAYMENT_OPERATOR),
                        token_collector: EvmAddress(create3::TOKEN_COLLECTOR),
                        lifecycle_signers: None,
                        lifecycle_signers_version: None,
                        lifecycle_enforced: None,
                        lifecycle_enforced_version: None,
                    }),
                    facilitator_address: None,
                    are_fees_sponsored: None,
                };

                kinds.push(SupportedPaymentKind {
                    x402_version: X402Version::V2,
                    scheme: Scheme::Commerce,
                    network: network.to_caip2(),
                    network_aliases: None,
                    extra: Some(commerce_extra),
                });
            }
        }
        kinds
    }

    fn json(kinds: &[SupportedPaymentKind]) -> Vec<Value> {
        kinds
            .iter()
            .map(|k| serde_json::to_value(k).unwrap())
            .collect()
    }

    /// [`json`] without `lifecycleSigners` / `lifecycleSignersVersion`, which
    /// 2.57.0 added to every `escrow` entry, nor `lifecycleEnforced` /
    /// `lifecycleEnforcedVersion` (2.62.0): everything an entry published
    /// before stays byte for byte (the announcements themselves are held by
    /// `the_lifecycle_signer_announcement_is_the_table` and
    /// `the_lifecycle_enforced_announcement_is_the_table`).
    fn json_without_lifecycle_signers(kinds: &[SupportedPaymentKind]) -> Vec<Value> {
        json(kinds)
            .into_iter()
            .map(|mut kind| {
                if let Some(extra) = kind.get_mut("extra").and_then(Value::as_object_mut) {
                    extra.remove("lifecycleSigners");
                    extra.remove("lifecycleSignersVersion");
                    extra.remove("lifecycleEnforced");
                    extra.remove("lifecycleEnforcedVersion");
                }
                kind
            })
            .collect()
    }

    fn on(kinds: &[SupportedPaymentKind], network: Network) -> Vec<SupportedPaymentKind> {
        kinds
            .iter()
            .filter(|k| k.network == network.to_caip2())
            .cloned()
            .collect()
    }

    /// (scheme, escrow, operator, collector) of each entry.
    fn addresses(kinds: &[SupportedPaymentKind]) -> Vec<(Scheme, Address, Address, Address)> {
        kinds
            .iter()
            .map(|k| {
                let e = k.extra.as_ref().unwrap().escrow.as_ref().unwrap();
                (
                    k.scheme,
                    e.escrow_address.0,
                    e.operator_address.0,
                    e.token_collector.0,
                )
            })
            .collect()
    }

    #[test]
    fn supported_arc_announces_generation_d_only() {
        use crate::payment_operator::addresses::{is_canonical_v1_network, CANONICAL_V1_NETWORKS};
        let others: Vec<Network> = ESCROW_NETWORKS
            .iter()
            .copied()
            .filter(|n| !is_canonical_v1_network(*n))
            .collect();
        assert_eq!(others.len(), 11);
        assert_eq!(
            CANONICAL_V1_NETWORKS,
            &[Network::Arc, Network::ArcTestnet, Network::Robinhood]
        );

        for verified in [false, true] {
            let kinds = escrow_supported_kinds(|_, _| verified);

            // Every other network: byte for byte what 2.40.0 published, and
            // independent of the self-check.
            let rest: Vec<SupportedPaymentKind> =
                others.iter().flat_map(|&n| on(&kinds, n)).collect();
            assert_eq!(
                json_without_lifecycle_signers(&rest),
                json(&as_built_through_2_40(&others))
            );

            for &network in CANONICAL_V1_NETWORKS {
                let operator = OperatorAddresses::for_network(network)
                    .unwrap()
                    .payment_operators[0];
                let mut expected = vec![];
                // The operator's escrow entry exists only once it verified.
                if verified {
                    expected.push((
                        Scheme::Escrow,
                        canonical_v1::ESCROW,
                        operator,
                        canonical_v1::TOKEN_COLLECTOR,
                    ));
                }
                // The commerce entry names the canonical v1 set, never CREATE3.
                expected.push((
                    Scheme::Commerce,
                    canonical_v1::ESCROW,
                    canonical_v1::FACTORY_PAYMENT_OPERATOR,
                    canonical_v1::TOKEN_COLLECTOR,
                ));
                assert_eq!(addresses(&on(&kinds, network)), expected, "{network}");
            }
        }

        // Per operator, not per network: the verdict of one does not announce
        // another.
        let only_mainnet = escrow_supported_kinds(|n, _| n == Network::Arc);
        assert_eq!(
            addresses(&on(&only_mainnet, Network::Arc)).len(),
            2,
            "escrow + commerce on Arc"
        );
        assert_eq!(
            addresses(&on(&only_mainnet, Network::ArcTestnet)).len(),
            1,
            "commerce only on Arc testnet"
        );

        // Robinhood Chain: escrow + commerce once verified; its testnet none.
        let only_robinhood = escrow_supported_kinds(|n, _| n == Network::Robinhood);
        assert_eq!(addresses(&on(&only_robinhood, Network::Robinhood)).len(), 2);
        assert!(on(&only_robinhood, Network::RobinhoodTestnet).is_empty());

        // Published under both names, like every other scheme.
        let published = advertise_under_both_network_forms(escrow_supported_kinds(|_, _| true));
        for name in [
            "arc",
            "eip155:5042",
            "arc-testnet",
            "eip155:5042002",
            "robinhood",
            "eip155:4663",
        ] {
            assert!(
                published
                    .iter()
                    .any(|k| k.network == name && k.scheme == Scheme::Escrow),
                "escrow under {name}"
            );
        }
    }

    /// An offline EVM provider on every escrow network: `supported()`
    /// announces escrow only where a provider settles it. Nothing listens on
    /// the RPC; announcing reads no chain.
    async fn escrow_providers() -> crate::payment_operator::test_rpc::Providers {
        let key = alloy::signers::local::PrivateKeySigner::random();
        let mut map = HashMap::new();
        for &network in crate::payment_operator::addresses::ESCROW_NETWORKS {
            let provider = crate::chain::evm::EvmProvider::try_new(
                alloy::network::EthereumWallet::from(key.clone()),
                "http://127.0.0.1:1/",
                true,
                network,
            )
            .await
            .expect("an offline provider");
            map.insert(network, crate::chain::NetworkProvider::Evm(provider));
        }
        crate::payment_operator::test_rpc::Providers(map)
    }

    /// A compliance checker `supported()` never consults.
    pub(super) struct NoScreening;

    #[async_trait::async_trait]
    impl ComplianceChecker for NoScreening {
        async fn screen_payment(
            &self,
            _payer: &str,
            _payee: &str,
            _context: &TransactionContext,
        ) -> x402_compliance::Result<x402_compliance::ScreeningResult> {
            unreachable!("supported() screens nothing")
        }
        async fn screen_address(
            &self,
            _address: &str,
        ) -> x402_compliance::Result<ScreeningDecision> {
            unreachable!("supported() screens nothing")
        }
        fn is_list_enabled(&self, _list_name: &str) -> bool {
            false
        }
        fn list_metadata(&self) -> HashMap<String, x402_compliance::checker::ListMetadata> {
            HashMap::new()
        }
        async fn reload_lists(&mut self) -> x402_compliance::Result<()> {
            Ok(())
        }
    }

    /// The wiring, not only the builder: `supported()` itself, with escrow
    /// switched on, announces a declared Arc operator only once its
    /// self-check verified it -- and the commerce entry either way.
    #[tokio::test]
    async fn supported_announces_an_arc_operator_only_once_it_verified() {
        use crate::payment_operator::autoverify::{self, Verdict};
        let facilitator = FacilitatorLocal::new(
            escrow_providers().await,
            Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
        );
        let _flags = crate::payment_operator::test_rpc::ESCROW_FLAGS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("ENABLE_PAYMENT_OPERATOR").ok();
        std::env::set_var("ENABLE_PAYMENT_OPERATOR", "true");
        let arc_operator = |network| {
            OperatorAddresses::for_network(network)
                .unwrap()
                .payment_operators[0]
        };
        let announced = |kinds: &[SupportedPaymentKind], name: &str, scheme: Scheme| {
            kinds
                .iter()
                .filter(|k| k.network == name && k.scheme == scheme)
                .count()
        };

        for network in [Network::Arc, Network::ArcTestnet] {
            autoverify::set_for_test(network, arc_operator(network), None);
        }
        let kinds = facilitator.supported().await.unwrap().kinds;
        for name in ["arc", "eip155:5042", "arc-testnet", "eip155:5042002"] {
            assert_eq!(
                announced(&kinds, name, Scheme::Escrow),
                0,
                "{name}: nothing verified yet"
            );
            assert_eq!(announced(&kinds, name, Scheme::Commerce), 1, "{name}");
        }
        // Every other escrow network is announced regardless.
        assert!(announced(&kinds, "base", Scheme::Escrow) > 0);

        autoverify::set_for_test(
            Network::Arc,
            arc_operator(Network::Arc),
            Some(Verdict::Verified),
        );
        let kinds = facilitator.supported().await.unwrap().kinds;
        for name in ["arc", "eip155:5042"] {
            assert_eq!(
                announced(&kinds, name, Scheme::Escrow),
                1,
                "{name}: verified"
            );
        }
        for name in ["arc-testnet", "eip155:5042002"] {
            assert_eq!(
                announced(&kinds, name, Scheme::Escrow),
                0,
                "{name}: still unverified"
            );
        }

        autoverify::set_for_test(Network::Arc, arc_operator(Network::Arc), None);
        match previous {
            Some(v) => std::env::set_var("ENABLE_PAYMENT_OPERATOR", v),
            None => std::env::remove_var("ENABLE_PAYMENT_OPERATOR"),
        }
    }

    /// Escrow and commerce are announced only on a network with the EVM
    /// provider that settles them. Ethereum Sepolia has its contracts
    /// deployed but no provider in production, and until 2.60.3 it was
    /// announced with nothing to settle a payment there.
    #[tokio::test]
    async fn escrow_is_announced_only_where_a_provider_settles_it() {
        let crate::payment_operator::test_rpc::Providers(mut map) = escrow_providers().await;
        assert!(map.remove(&Network::EthereumSepolia).is_some());
        let facilitator = FacilitatorLocal::new(
            crate::payment_operator::test_rpc::Providers(map),
            Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
        );
        let kinds = {
            let _flags = crate::payment_operator::test_rpc::ESCROW_FLAGS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let previous = std::env::var("ENABLE_PAYMENT_OPERATOR").ok();
            std::env::set_var("ENABLE_PAYMENT_OPERATOR", "true");
            let kinds = facilitator.supported().await.unwrap().kinds;
            match previous {
                Some(v) => std::env::set_var("ENABLE_PAYMENT_OPERATOR", v),
                None => std::env::remove_var("ENABLE_PAYMENT_OPERATOR"),
            }
            kinds
        };
        let announced = |name: &str, scheme: Scheme| {
            kinds
                .iter()
                .any(|k| k.network == name && k.scheme == scheme)
        };
        for name in ["ethereum-sepolia", "eip155:11155111"] {
            assert!(!announced(name, Scheme::Escrow), "escrow on {name}");
            assert!(!announced(name, Scheme::Commerce), "commerce on {name}");
        }
        for name in ["base-sepolia", "eip155:84532", "base", "eip155:8453"] {
            assert!(announced(name, Scheme::Escrow), "escrow on {name}");
            assert!(announced(name, Scheme::Commerce), "commerce on {name}");
        }
    }

    /// `extra.lifecycleSigners` / `extra.lifecycleSignersVersion` of one kind,
    /// `None` each when absent.
    fn lifecycle_announcement(kind: &SupportedPaymentKind) -> (Option<Value>, Option<Value>) {
        let value = serde_json::to_value(kind).unwrap();
        let extra = &value["extra"];
        (
            extra.get("lifecycleSigners").cloned(),
            extra.get("lifecycleSignersVersion").cloned(),
        )
    }

    /// `extra.lifecycleEnforced` is the enforced column under the global mode,
    /// as the shared vector states it, on every escrow kind, with its version;
    /// no other kind carries it. A kind that announced something the gate
    /// does not apply fails here.
    #[test]
    fn the_lifecycle_enforced_announcement_is_the_table() {
        use crate::payment_operator::addresses::LIFECYCLE_ENFORCED_VERSION;
        use crate::payment_operator::lifecycle_auth::Mode;
        let v = crate::payment_operator::lifecycle_vector::vector();
        assert_eq!(
            v.enforce.announcement.lifecycle_enforced_version,
            LIFECYCLE_ENFORCED_VERSION
        );
        for (table, by_mode) in &v.enforce.announcements {
            for (mode_name, by_network) in by_mode {
                let mode = match mode_name.as_str() {
                    "off" => Mode::Off,
                    "log" => Mode::Log,
                    "enforce" => Mode::Enforce,
                    other => panic!("mode {other}"),
                };
                let kinds =
                    escrow_supported_kinds_from(v.table_enforcing("empty", table), mode, |_, _| {
                        true
                    });
                for (caip2, operators) in by_network {
                    for (operator, enforced) in operators {
                        let escrow = kinds
                            .iter()
                            .filter(|k| k.scheme == Scheme::Escrow && k.network == *caip2)
                            .filter_map(|k| k.extra.as_ref()?.escrow.as_ref())
                            .find(|e| e.operator_address.0 == *operator)
                            .unwrap_or_else(|| {
                                panic!(
                                    "{table}/{mode_name}: no escrow kind for {operator} on {caip2}"
                                )
                            });
                        assert_eq!(
                            escrow.lifecycle_enforced,
                            Some(*enforced),
                            "{table}/{mode_name}: {operator} on {caip2}"
                        );
                        assert_eq!(
                            escrow.lifecycle_enforced_version,
                            Some(LIFECYCLE_ENFORCED_VERSION)
                        );
                    }
                }
                for kind in kinds.iter().filter(|k| k.scheme != Scheme::Escrow) {
                    let escrow = kind.extra.as_ref().and_then(|e| e.escrow.as_ref());
                    assert!(
                        escrow.is_none_or(|e| e.lifecycle_enforced.is_none()
                            && e.lifecycle_enforced_version.is_none()),
                        "{kind:?}"
                    );
                }
            }
        }
    }

    /// The contract of the lifecycle signer announcement, held to the shared
    /// policy vector: for each of its tables, every `escrow` kind of a
    /// network, under both of its names, announces exactly that network's
    /// declared signers -- the JSON the vector states, byte for byte, and the
    /// map the lifecycle gate reads (`lifecycle_signer_map`) -- with version
    /// 1; a network with none announces `{}`; no other scheme carries either
    /// field. An announcement that differs from the table goes red here.
    #[test]
    fn the_lifecycle_signer_announcement_is_the_table() {
        use crate::payment_operator::addresses::LIFECYCLE_SIGNERS_VERSION;
        use crate::payment_operator::lifecycle_vector;
        let v = lifecycle_vector::vector();
        assert_eq!(LIFECYCLE_SIGNERS_VERSION, 1);
        for (name, by_network) in &v.announcements {
            let table = v.table(name);
            let kinds = advertise_under_both_network_forms(escrow_supported_kinds_from(
                &table,
                crate::payment_operator::lifecycle_auth::Mode::Off,
                |_, _| true,
            ));
            let mut networks_seen = std::collections::BTreeSet::new();
            for kind in &kinds {
                let (signers, version) = lifecycle_announcement(kind);
                if kind.scheme != Scheme::Escrow {
                    assert_eq!((&signers, &version), (&None, &None), "{name} {kind:?}");
                    continue;
                }
                let network = resolve_network(&kind.network).unwrap();
                networks_seen.insert(network.to_caip2());
                let from_table: serde_json::Map<String, Value> = table(network)
                    .unwrap()
                    .lifecycle_signer_map()
                    .into_iter()
                    .map(|(op, signer)| (format!("{op:#x}"), Value::String(format!("{signer:#x}"))))
                    .collect();
                assert_eq!(
                    signers,
                    Some(Value::Object(from_table)),
                    "{name} {}",
                    kind.network
                );
                assert_eq!(
                    version,
                    Some(Value::from(LIFECYCLE_SIGNERS_VERSION)),
                    "{name} {}",
                    kind.network
                );
                let expected = by_network
                    .get(&network.to_caip2())
                    .cloned()
                    .unwrap_or_else(|| {
                        serde_json::json!({
                            "lifecycleSigners": {},
                            "lifecycleSignersVersion": LIFECYCLE_SIGNERS_VERSION,
                        })
                    });
                assert_eq!(
                    serde_json::json!({
                        "lifecycleSigners": signers,
                        "lifecycleSignersVersion": version,
                    }),
                    expected,
                    "{name} {}",
                    kind.network
                );
            }
            // Every escrow network was looked at.
            let all: std::collections::BTreeSet<String> =
                ESCROW_NETWORKS.iter().map(|n| n.to_caip2()).collect();
            assert_eq!(networks_seen, all, "{name}");
        }
        // The vector does declare somebody: the test above is not vacuous.
        let declared = &v.announcements["declared"]["eip155:8453"]["lifecycleSigners"];
        assert_eq!(declared.as_object().map(|m| m.len()), Some(1));

        // A canonical v1 network whose operator has not verified announces no
        // escrow kind, so no declared signer either: a reader finds nothing and
        // grants nothing. The other networks announce as before.
        use crate::payment_operator::addresses::is_canonical_v1_network;
        let table = v.table("declared");
        for kind in escrow_supported_kinds_from(
            &table,
            crate::payment_operator::lifecycle_auth::Mode::Off,
            |_, _| false,
        ) {
            let network = resolve_network(&kind.network).unwrap();
            if kind.scheme == Scheme::Escrow {
                assert!(!is_canonical_v1_network(network), "{}", kind.network);
                assert!(
                    lifecycle_announcement(&kind).1.is_some(),
                    "{}",
                    kind.network
                );
            }
        }
    }

    /// The body `GET /supported` answers with (`supported_body` over
    /// `supported()`, escrow switched on) announces the production table:
    /// every x402r `escrow` kind of the nine networks where Execution Market
    /// signs carries `lifecycleSigners: {<its operator>: <its signer>}`, every
    /// other one `{}` -- not an absent field, which is what a facilitator
    /// older than the announcement publishes -- each with its version, and no
    /// other kind carries either. Written out here, lowercase as announced, so
    /// a table and an announcement that drifted together still go red. Only
    /// the escrow networks' EVM providers are configured here, so the NEAR
    /// `escrow` kind is not in this body, and `exact` builds no
    /// `EscrowSupportedInfo`.
    #[tokio::test]
    async fn supported_announces_the_declared_lifecycle_signers_with_their_version() {
        use crate::payment_operator::autoverify::{self, Verdict};
        let facilitator = FacilitatorLocal::new(
            escrow_providers().await,
            Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
        );
        let _flags = crate::payment_operator::test_rpc::ESCROW_FLAGS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("ENABLE_PAYMENT_OPERATOR").ok();
        std::env::set_var("ENABLE_PAYMENT_OPERATOR", "true");
        let arc_operator = OperatorAddresses::for_network(Network::Arc)
            .unwrap()
            .payment_operators[0];
        autoverify::set_for_test(Network::Arc, arc_operator, Some(Verdict::Verified));

        let supported = facilitator.supported().await.unwrap();
        let body = crate::handlers::supported_body(supported, &facilitator.settle_signers());
        let kinds = body["kinds"].as_array().expect("kinds");
        let em = "0x59e44faac5c56e5e31602a45262f1eb5df193b3e";
        let declared: HashMap<&str, &str> = [
            ("eip155:8453", "0x271f9fa7f8907acf178ccfb470076d9129d8f0eb"),
            ("eip155:1", "0x69b67962ffb7c5c7078ff348a87df604dfa8001b"),
            ("eip155:137", "0xb87f1ecc85f074e50df3dd16a1f40e4e1ec4102e"),
            ("eip155:42161", "0xc2377a9db1de2520bd6b2756ed012f4e82f7938e"),
            ("eip155:42220", "0xc2377a9db1de2520bd6b2756ed012f4e82f7938e"),
            ("eip155:43114", "0xc2377a9db1de2520bd6b2756ed012f4e82f7938e"),
            ("eip155:10", "0xc2377a9db1de2520bd6b2756ed012f4e82f7938e"),
            ("eip155:143", "0x9620dbe2bb549e1d080dc8e7982623a9e1df8cc3"),
            ("eip155:5042", "0x0258472a1410ac3ad720f1bc83f22b3c0af1fd9d"),
        ]
        .into_iter()
        .collect();
        let mut escrow = 0;
        let mut announced_by = std::collections::BTreeSet::new();
        for kind in kinds {
            let extra = &kind["extra"];
            if kind["scheme"] == "escrow" {
                escrow += 1;
                let caip2 = resolve_network(kind["network"].as_str().unwrap())
                    .unwrap()
                    .to_caip2();
                let expected = match declared.get(caip2.as_str()) {
                    Some(operator) => {
                        announced_by.insert(caip2.clone());
                        let mut map = serde_json::Map::new();
                        map.insert(operator.to_string(), Value::from(em));
                        Value::Object(map)
                    }
                    None => serde_json::json!({}),
                };
                assert_eq!(extra["lifecycleSigners"], expected, "{kind}");
                assert_eq!(extra["lifecycleSignersVersion"], 1, "{kind}");
            } else {
                assert!(extra.get("lifecycleSigners").is_none(), "{kind}");
                assert!(extra.get("lifecycleSignersVersion").is_none(), "{kind}");
            }
        }
        assert!(
            kinds
                .iter()
                .any(|k| k["scheme"] == "escrow" && k["network"] == "base"),
            "under the v1 name too"
        );
        assert!(escrow > 0);
        let all: std::collections::BTreeSet<String> =
            declared.keys().map(|n| n.to_string()).collect();
        assert_eq!(announced_by, all, "every declaring network was announced");

        autoverify::set_for_test(Network::Arc, arc_operator, None);
        match previous {
            Some(v) => std::env::set_var("ENABLE_PAYMENT_OPERATOR", v),
            None => std::env::remove_var("ENABLE_PAYMENT_OPERATOR"),
        }
    }

    /// `fhe-transfer` is in `/supported`, under both names of its chain, only
    /// while ENABLE_ZAMA is on ([`crate::zama`]; decision 171: off). Off is
    /// what an unset variable means.
    #[test]
    fn supported_lists_fhe_transfer_only_while_zama_is_on() {
        let facilitator = FacilitatorLocal::new(
            crate::payment_operator::test_rpc::Providers(HashMap::new()),
            Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
        );
        let fhe = |flag| {
            crate::zama::with_flag(flag, || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(facilitator.supported())
                    .unwrap()
                    .kinds
                    .into_iter()
                    .filter(|k| k.scheme == Scheme::FheTransfer)
                    .map(|k| (k.x402_version, k.network))
                    .collect::<Vec<_>>()
            })
        };
        assert!(fhe(None).is_empty(), "unset must be off");
        assert!(fhe(Some("false")).is_empty());
        assert!(fhe(Some("yes")).is_empty(), "only true/1 turn it on");
        let on = fhe(Some("true"));
        assert_eq!(on.len(), 2, "{on:?}");
        assert!(on.contains(&(X402Version::V1, "ethereum-sepolia".to_string())));
        assert!(on.contains(&(X402Version::V2, Network::EthereumSepolia.to_caip2())));
    }
}

/// `screen_recipient` consults the lists `verify` and `settle` use: what
/// `POST /register` relies on to never deliver an identity to a blocked wallet.
#[cfg(test)]
mod screen_recipient_tests {
    use super::*;
    use crate::types::{EvmAddress, MixedAddress};
    use std::collections::HashMap;

    const BLOCKED: &str = "0x5555555555555555555555555555555555555555";
    const CLEAN: &str = "0x6666666666666666666666666666666666666666";

    async fn with_blacklist(
        entries: &str,
    ) -> FacilitatorLocal<crate::payment_operator::test_rpc::Providers> {
        let path = std::env::temp_dir().join(format!(
            "x402-screen-recipient-{}-{}.json",
            std::process::id(),
            entries.len()
        ));
        std::fs::write(&path, entries).unwrap();
        let checker = x402_compliance::ComplianceCheckerBuilder::new()
            .with_ofac(false)
            .with_blacklist(&path)
            .build()
            .await
            .unwrap();
        let _ = std::fs::remove_file(&path);
        FacilitatorLocal::new(
            crate::payment_operator::test_rpc::Providers(HashMap::new()),
            Arc::new(checker),
        )
    }

    fn evm(address: &str) -> MixedAddress {
        MixedAddress::Evm(EvmAddress(address.parse().unwrap()))
    }

    #[tokio::test]
    async fn a_blacklisted_wallet_is_blocked_and_a_clean_one_is_not() {
        let facilitator = with_blacklist(&format!(
            r#"[{{"account_type": "evm", "wallet": "{BLOCKED}", "reason": "test"}}]"#
        ))
        .await;
        let verdict = facilitator.screen_recipient(&evm(BLOCKED)).await.unwrap();
        assert!(verdict.is_some(), "a blacklisted wallet was cleared");
        assert_eq!(
            facilitator.screen_recipient(&evm(CLEAN)).await.unwrap(),
            None
        );
    }

    /// A Permit2 payment is screened like an EIP-3009 one: its signer and the
    /// witness recipient the proxy pays.
    #[tokio::test]
    async fn a_permit2_payment_screens_its_payer_and_its_recipient() {
        let facilitator = with_blacklist(&format!(
            r#"[{{"account_type": "evm", "wallet": "{BLOCKED}", "reason": "test"}}]"#
        ))
        .await;
        let caud = "0xB1EF313E3119e13f827E14D7c90E03180ac828ed";
        let permit2 = |from: &str, to: &str| -> crate::types::ExactPaymentPayload {
            serde_json::from_value(serde_json::json!({
                "signature": format!("0x{}", "11".repeat(65)),
                "permit2Authorization": {
                    "from": from,
                    "permitted": {"token": caud, "amount": "1500000"},
                    "spender": "0x402085c248EeA27D92E8b30b2C58ed07f9E20001",
                    "nonce": "7", "deadline": "1900000000",
                    "witness": {"to": to, "validAfter": "0"}
                }
            }))
            .unwrap()
        };
        let screen = |payload| {
            let facilitator = &facilitator;
            async move {
                facilitator
                    .perform_compliance_screening(&payload, crate::network::Network::Polygon)
                    .await
            }
        };
        assert!(screen(permit2(CLEAN, CLEAN)).await.is_ok());
        for (from, to) in [(BLOCKED, CLEAN), (CLEAN, BLOCKED)] {
            let verdict = screen(permit2(from, to)).await;
            assert!(
                matches!(verdict, Err(FacilitatorLocalError::BlockedAddress(..))),
                "from {from} to {to}: {verdict:?}"
            );
        }
    }

    /// A list that answers "needs review" for every address.
    struct ReviewEverything;

    #[async_trait::async_trait]
    impl ComplianceChecker for ReviewEverything {
        async fn screen_payment(
            &self,
            _payer: &str,
            _payee: &str,
            _context: &TransactionContext,
        ) -> x402_compliance::Result<x402_compliance::ScreeningResult> {
            unreachable!("only screen_address is under test")
        }
        async fn screen_address(
            &self,
            _address: &str,
        ) -> x402_compliance::Result<ScreeningDecision> {
            Ok(ScreeningDecision::Review {
                reason: "manual review".to_string(),
            })
        }
        fn is_list_enabled(&self, _list_name: &str) -> bool {
            false
        }
        fn list_metadata(&self) -> HashMap<String, x402_compliance::checker::ListMetadata> {
            HashMap::new()
        }
        async fn reload_lists(&mut self) -> x402_compliance::Result<()> {
            Ok(())
        }
    }

    /// "Review" is not "clear": nothing is handed to a wallet a human still
    /// has to look at, the same rule `verify` and `settle` apply.
    #[tokio::test]
    async fn a_review_verdict_blocks_like_a_block() {
        let facilitator = FacilitatorLocal::new(
            crate::payment_operator::test_rpc::Providers(HashMap::new()),
            Arc::new(Box::new(ReviewEverything) as Box<dyn ComplianceChecker>),
        );
        let verdict = facilitator.screen_recipient(&evm(CLEAN)).await.unwrap();
        assert_eq!(verdict.as_deref(), Some("manual review"));
    }
}

/// `/supported` as the x402 Foundation specs read it: `upto` announces the
/// address that settles it (`scheme_upto_evm.md`), and Stellar and Sui are
/// announced under their CAIP-2 ids for x402 v2 (`scheme_exact_stellar.md`,
/// `scheme_exact_sui.md`) while keeping their v1 names.
#[cfg(test)]
mod spec_announcement_tests {
    use super::escrow_supported_tests::NoScreening;
    use super::*;
    use crate::chain::evm::EvmProvider;
    use crate::chain::NetworkProvider;
    use crate::payment_operator::test_rpc::{Providers, ESCROW_FLAGS};
    use crate::upto::types::UPTO_DEPLOYED_NETWORKS;
    use alloy::network::EthereumWallet;
    use alloy::signers::local::PrivateKeySigner;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    fn facilitator<M: ProviderMap>(map: M) -> FacilitatorLocal<M> {
        FacilitatorLocal::new(
            map,
            Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
        )
    }

    /// `ENABLE_UPTO` as production sets it, for the closure's duration.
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

    /// Production's split: one key signs every EVM mainnet, another every
    /// testnet (`EVM_PRIVATE_KEY_MAINNET` / `_TESTNET`). Nothing listens on
    /// the RPC: announcing reads no chain.
    async fn evm_providers(mainnet: &PrivateKeySigner, testnet: &PrivateKeySigner) -> Providers {
        let mut map = HashMap::new();
        for &network in UPTO_DEPLOYED_NETWORKS {
            let signer = if network.is_testnet() {
                testnet
            } else {
                mainnet
            };
            let provider = EvmProvider::try_new(
                EthereumWallet::from(signer.clone()),
                "http://127.0.0.1:1/",
                true,
                network,
            )
            .await
            .expect("an offline provider");
            map.insert(network, NetworkProvider::Evm(provider));
        }
        Providers(map)
    }

    /// One offline provider for every EVM network, on production's split of
    /// keys: `mainnet` signs every mainnet, `testnet` every testnet.
    pub(super) async fn every_evm_network(
        mainnet: &PrivateKeySigner,
        testnet: &PrivateKeySigner,
    ) -> Providers {
        let mut map = HashMap::new();
        for &network in Network::variants() {
            if !matches!(
                crate::network::NetworkFamily::from(network),
                crate::network::NetworkFamily::Evm
            ) {
                continue;
            }
            let signer = if network.is_testnet() {
                testnet
            } else {
                mainnet
            };
            let provider = EvmProvider::try_new(
                EthereumWallet::from(signer.clone()),
                "http://127.0.0.1:1/",
                true,
                network,
            )
            .await
            .expect("an offline provider");
            map.insert(network, NetworkProvider::Evm(provider));
        }
        Providers(map)
    }

    /// `/supported.signers` names, under each EVM network's CAIP-2 id, the
    /// address of the key its provider was built with -- the mainnet key on
    /// every mainnet, the testnet key on every testnet, EIP-55 checksummed --
    /// and no EVM network `/supported` announces is left without one. The
    /// keys are random: an address can only be right by coming from its key.
    #[tokio::test]
    async fn supported_publishes_each_evm_networks_signer_from_its_key() {
        let mainnet = PrivateKeySigner::random();
        let testnet = PrivateKeySigner::random();
        let facilitator = facilitator(every_evm_network(&mainnet, &testnet).await);
        let supported = facilitator.supported().await.unwrap();
        let body = crate::handlers::supported_body(supported, &facilitator.settle_signers());
        let signers = body["signers"].as_object().expect("signers");

        let mut evm_announced = 0;
        for kind in body["kinds"].as_array().expect("kinds") {
            let Some(network) = resolve_network(kind["network"].as_str().unwrap()) else {
                continue;
            };
            if !matches!(
                crate::network::NetworkFamily::from(network),
                crate::network::NetworkFamily::Evm
            ) {
                continue;
            }
            evm_announced += 1;
            let expected = if network.is_testnet() {
                testnet.address()
            } else {
                mainnet.address()
            };
            assert_eq!(
                signers.get(&network.to_caip2()),
                Some(&json!([expected.to_checksum(None)])),
                "{network} is announced without its signer: {signers:?}"
            );
        }
        assert!(evm_announced > 0, "no EVM kind announced");
        // Robinhood Chain, by name: the signer an external report attributes
        // its settles to.
        assert_eq!(
            signers["eip155:4663"],
            json!([mainnet.address().to_checksum(None)])
        );
        assert_eq!(
            signers["eip155:46630"],
            json!([testnet.address().to_checksum(None)])
        );
        // Per network, never a pattern: the two keys cannot share one.
        assert!(!signers.contains_key("eip155:*"));
    }

    /// x402 v1 defines no Permit2 payload: CAUD is announced on Polygon's
    /// CAIP-2 entry (x402 v2) with `assetTransferMethod: "permit2"`, and the
    /// v1 `polygon` entry lists every other token but not CAUD.
    #[tokio::test]
    async fn a_permit2_only_token_is_announced_to_x402_v2_alone() {
        let key = PrivateKeySigner::random();
        let facilitator = facilitator(every_evm_network(&key, &key).await);
        let supported = facilitator.supported().await.unwrap();
        let tokens = |version: X402Version, network: &str| -> Vec<Value> {
            let kind = supported
                .kinds
                .iter()
                .find(|k| {
                    k.x402_version == version && k.scheme == Scheme::Exact && k.network == network
                })
                .unwrap_or_else(|| panic!("no exact kind on {network}"));
            let extra = kind.extra.as_ref().expect("tokens");
            serde_json::to_value(&extra.tokens)
                .unwrap()
                .as_array()
                .expect("a token list")
                .clone()
        };
        let is_caud = |token: &&Value| token["token"] == "caud";
        let v2 = tokens(X402Version::V2, "eip155:137");
        let v1 = tokens(X402Version::V1, "polygon");
        let announced: Vec<&Value> = v2.iter().filter(is_caud).collect();
        assert_eq!(announced.len(), 1, "{v2:?}");
        assert_eq!(announced[0]["assetTransferMethod"], "permit2");
        assert_eq!(announced[0]["decimals"], 8);
        assert!(!v1.iter().any(|token| is_caud(&token)), "{v1:?}");
        assert_eq!(v1.len() + 1, v2.len(), "v1 keeps every other token");
    }

    /// A provider that rotates through two keys publishes both, in its order;
    /// a network no kind is announced on publishes none.
    #[tokio::test]
    async fn supported_publishes_every_key_a_network_rotates_through() {
        let first = PrivateKeySigner::random();
        let second = PrivateKeySigner::random();
        let mut wallet = EthereumWallet::from(first.clone());
        wallet.register_signer(second.clone());
        let provider = EvmProvider::try_new(wallet, "http://127.0.0.1:1/", true, Network::Base)
            .await
            .expect("an offline provider");
        let facilitator = facilitator(Providers::one(Network::Base, provider));
        let supported = facilitator.supported().await.unwrap();
        let mut signers = facilitator.settle_signers();
        signers.push((Network::Polygon, vec![first.address().to_checksum(None)]));
        let body = crate::handlers::supported_body(supported, &signers);
        let listed = body["signers"]["eip155:8453"]
            .as_array()
            .expect("base signers");
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed.contains(&json!(first.address().to_checksum(None))));
        assert!(listed.contains(&json!(second.address().to_checksum(None))));
        assert!(
            body["signers"].get("eip155:137").is_none(),
            "a signer for a network nothing is announced on"
        );
    }

    /// The networks `/supported` may announce with no signer, and why. Each
    /// is an exception the facilitator cannot fill, never a gap: a network
    /// added without its signer fails
    /// [`every_network_supported_announces_has_its_signers`].
    #[cfg(feature = "xrpl")]
    const SIGNERLESS: &[(Network, &str)] = &[
        (
            Network::Xrpl,
            "relay mode: the payer signs the XRPL Payment and the facilitator only submits it; production holds no XRPL key",
        ),
        (
            Network::XrplTestnet,
            "relay mode: the payer signs the XRPL Payment and the facilitator only submits it; production holds no XRPL key",
        ),
    ];

    /// Every network `/supported` announces a settling scheme on carries the
    /// address its settles are signed with -- every family, through the
    /// providers production builds -- or is one of the [`SIGNERLESS`]
    /// exceptions, which then carry none. A network added without its signer
    /// fails here.
    #[cfg(all(
        feature = "solana",
        feature = "near",
        feature = "stellar",
        feature = "algorand",
        feature = "sui",
        feature = "xrpl",
        feature = "hedera"
    ))]
    #[tokio::test]
    async fn every_network_supported_announces_has_its_signers() {
        let mainnet = PrivateKeySigner::random();
        let testnet = PrivateKeySigner::random();
        let (providers, expected) =
            super::production_profile::every_network(&mainnet, &testnet).await;
        let facilitator = facilitator(providers);
        let supported = facilitator.supported().await.unwrap();
        let body = crate::handlers::supported_body(supported, &facilitator.settle_signers());
        let signers = body["signers"].as_object().expect("signers");
        let mut families = std::collections::BTreeSet::new();
        for kind in body["kinds"].as_array().expect("kinds") {
            let network = resolve_network(kind["network"].as_str().unwrap())
                .unwrap_or_else(|| panic!("an unknown network announced: {kind}"));
            let caip2 = network.to_caip2();
            if let Some((_, why)) = SIGNERLESS.iter().find(|(n, _)| *n == network) {
                assert!(!why.is_empty());
                assert!(
                    signers.get(&caip2).is_none(),
                    "{network} is an exception and publishes a signer"
                );
                continue;
            }
            let want = expected
                .get(&network)
                .unwrap_or_else(|| panic!("no provider built for {network}"));
            assert_eq!(
                signers.get(&caip2),
                Some(&json!([want])),
                "{} on {network} is announced without the signer of its settles",
                kind["scheme"]
            );
            families.insert(crate::networks_json::family_slug(
                crate::network::NetworkFamily::from(network),
            ));
        }
        // Every family that signs or pays for its own settles was announced
        // and checked.
        for family in ["evm", "svm", "near", "stellar", "algorand", "sui", "hedera"] {
            assert!(
                families.contains(family),
                "no {family} kind announced: {families:?}"
            );
        }
        // Each exception is announced, so its reason is about a real network.
        for (network, _) in SIGNERLESS {
            assert!(
                body["kinds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|k| resolve_network(k["network"].as_str().unwrap()) == Some(*network)),
                "{network} is an exception /supported does not announce"
            );
        }
    }

    /// The same, on `/supported` as production builds it: only the networks
    /// it builds a provider for, with `ENABLE_UPTO`, `ENABLE_PAYMENT_OPERATOR`,
    /// the NEAR escrow and `ENABLE_ZAMA` as the production Terraform sets
    /// them. A scheme announced on a network with nothing to sign its settles
    /// (escrow on Ethereum Sepolia until 2.60.3; `fhe-transfer` there if Zama
    /// were switched on) fails here.
    #[cfg(all(
        feature = "solana",
        feature = "near",
        feature = "stellar",
        feature = "algorand",
        feature = "sui",
        feature = "xrpl",
        feature = "hedera"
    ))]
    #[tokio::test]
    async fn every_network_production_announces_carries_its_signer() {
        let production = super::production_profile::production_supported().await;
        let body = &production.body;
        let signers = body["signers"].as_object().expect("signers");
        let mut unsigned = std::collections::BTreeMap::new();
        for kind in body["kinds"].as_array().expect("kinds") {
            let network = resolve_network(kind["network"].as_str().unwrap())
                .unwrap_or_else(|| panic!("an unknown network announced: {kind}"));
            if SIGNERLESS.iter().any(|(n, _)| *n == network) {
                continue;
            }
            let want = production
                .signers_from_keys
                .get(&network)
                .map(|s| json!([s]));
            if want.is_none() || signers.get(&network.to_caip2()) != want.as_ref() {
                unsigned
                    .entry(network.to_caip2())
                    .or_insert_with(std::collections::BTreeSet::new)
                    .insert(kind["scheme"].as_str().unwrap_or_default().to_string());
            }
        }
        assert!(
            unsigned.is_empty(),
            "announced without the signer of its settles: {unsigned:?}"
        );
    }

    /// An XRPL provider never signs: the payer signs the Payment and the
    /// facilitator relays it. So even with a seed configured it names no
    /// signer and no fee payer -- the address the seed derives would be one
    /// that never signs nor pays anything.
    #[cfg(feature = "xrpl")]
    #[tokio::test]
    async fn an_xrpl_provider_with_a_seed_names_no_signer_and_no_fee_payer() {
        for network in [Network::Xrpl, Network::XrplTestnet] {
            let provider = crate::chain::xrpl::XrplProvider::try_new(
                Some("sEdSKaCy2JT7JaM7v95H9SxkhP9wS2r".to_string()),
                None,
                network,
            )
            .unwrap();
            assert!(provider.facilitator_address().is_some(), "the seed is read");
            let provider = NetworkProvider::Xrpl(provider);
            assert!(provider.settle_signers().is_empty(), "{network}");
            let facilitator = facilitator(Providers(HashMap::from([(network, provider)])));
            let supported = facilitator.supported().await.unwrap();
            for kind in &supported.kinds {
                assert!(
                    kind.extra.as_ref().is_none_or(|e| e.fee_payer.is_none()),
                    "{network}: {kind:?}"
                );
            }
            let body = crate::handlers::supported_body(supported, &facilitator.settle_signers());
            assert!(body["signers"].get(&network.to_caip2()).is_none(), "{body}");
        }
    }

    fn upto_kinds(kinds: &[SupportedPaymentKind]) -> Vec<&SupportedPaymentKind> {
        kinds.iter().filter(|k| k.scheme == Scheme::Upto).collect()
    }

    /// One `upto` request naming `facilitator` in its witness; nothing else
    /// in it is read by `resolve_settling_signer`.
    fn upto_request(
        network: Network,
        facilitator: alloy::primitives::Address,
    ) -> crate::upto::types::UptoRequest {
        let terms = json!({
            "scheme": "upto",
            "network": network.to_caip2(),
            "amount": "5000000",
            "asset": "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
            "payTo": "0x209693Bc6afc0C5328bA36FaF03C514EF312287C",
            "maxTimeoutSeconds": 300,
        });
        serde_json::from_value(json!({
            "x402Version": 2,
            "paymentPayload": {
                "x402Version": 2,
                "accepted": terms,
                "payload": {
                    "signature": "0x00",
                    "permit2Authorization": {
                        "permitted": {"token": terms["asset"], "amount": "5000000"},
                        "from": "0x857b06519E91e3A54538791bDbb0E22373e36b66",
                        "spender": "0x4020A4f3b7b90ccA423B9fabCc0CE57C6C240002",
                        "nonce": "0x01",
                        "deadline": "1740672154",
                        "witness": {
                            "to": terms["payTo"],
                            "facilitator": format!("{facilitator:#x}"),
                            "validAfter": "1740672089",
                        },
                    },
                },
            },
            "paymentRequirements": terms,
        }))
        .expect("the spec's upto request shape")
    }

    /// Every `upto` kind, under either name of its chain, names the signer of
    /// that chain: the mainnet key on the eight mainnets, the testnet key on
    /// the three testnets -- and nothing else in `extra`.
    #[tokio::test]
    async fn every_upto_kind_announces_the_signer_that_settles_on_its_network() {
        let mainnet = PrivateKeySigner::random();
        let testnet = PrivateKeySigner::random();
        let facilitator = facilitator(evm_providers(&mainnet, &testnet).await);
        let kinds = with_upto(facilitator.supported()).await.unwrap().kinds;
        let upto = upto_kinds(&kinds);

        assert_eq!(
            upto.len(),
            2 * UPTO_DEPLOYED_NETWORKS.len(),
            "every deployed network, under its v1 name and its CAIP-2 id"
        );
        for &network in UPTO_DEPLOYED_NETWORKS {
            for (version, name) in [
                (X402Version::V1, network.to_string()),
                (X402Version::V2, network.to_caip2()),
            ] {
                let kind = upto
                    .iter()
                    .find(|k| k.x402_version == version && k.network == name)
                    .unwrap_or_else(|| panic!("upto on {name} ({version:?}) is announced"));
                let expected = if network.is_testnet() {
                    testnet.address()
                } else {
                    mainnet.address()
                };
                let NetworkProvider::Evm(provider) =
                    facilitator.provider_map.by_network(network).unwrap()
                else {
                    unreachable!("an EVM map")
                };
                assert_eq!(provider.pinned_signer(), expected);
                let extra = serde_json::to_value(kind).unwrap()["extra"].clone();
                assert_eq!(
                    extra,
                    json!({ "facilitatorAddress": format!("{expected:#x}") }),
                    "upto on {name}"
                );
            }
        }
    }

    /// The address a client copies from `/supported` into its witness is the
    /// one `upto` settle accepts on that network, and the other key's is not.
    #[tokio::test]
    async fn the_announced_address_is_the_one_upto_settle_accepts() {
        let mainnet = PrivateKeySigner::random();
        let testnet = PrivateKeySigner::random();
        let facilitator = facilitator(evm_providers(&mainnet, &testnet).await);
        let kinds = with_upto(facilitator.supported()).await.unwrap().kinds;

        for kind in upto_kinds(&kinds) {
            let network = resolve_network(&kind.network).unwrap();
            let announced = kind.extra.as_ref().unwrap().facilitator_address.unwrap().0;
            let NetworkProvider::Evm(provider) =
                facilitator.provider_map.by_network(network).unwrap()
            else {
                unreachable!("an EVM map")
            };
            let accepted = crate::upto::permit2::resolve_settling_signer(
                provider,
                &upto_request(network, announced),
            );
            assert_eq!(accepted.ok(), Some(announced), "{}", kind.network);

            let other = if network.is_testnet() {
                mainnet.address()
            } else {
                testnet.address()
            };
            assert!(
                crate::upto::permit2::resolve_settling_signer(
                    provider,
                    &upto_request(network, other)
                )
                .is_err(),
                "{}: only the announced signer settles",
                kind.network
            );
        }
    }

    /// A provider that carries `exact` on an `upto` network but names no
    /// settling address.
    struct ExactOnly(Network);

    impl Facilitator for ExactOnly {
        type Error = FacilitatorLocalError;
        async fn verify(&self, _: &VerifyRequest) -> Result<VerifyResponse, Self::Error> {
            unreachable!("supported() verifies nothing")
        }
        async fn settle(&self, _: &SettleRequest) -> Result<SettleResponse, Self::Error> {
            unreachable!("supported() settles nothing")
        }
        async fn supported(&self) -> Result<SupportedPaymentKindsResponse, Self::Error> {
            Ok(SupportedPaymentKindsResponse {
                kinds: vec![SupportedPaymentKind {
                    x402_version: X402Version::V1,
                    scheme: Scheme::Exact,
                    network: self.0.to_string(),
                    network_aliases: None,
                    extra: None,
                }],
            })
        }
    }

    struct ExactOnlyMap(HashMap<Network, ExactOnly>);

    impl ProviderMap for ExactOnlyMap {
        type Value = ExactOnly;
        fn by_network<N: std::borrow::Borrow<Network>>(&self, network: N) -> Option<&ExactOnly> {
            self.0.get(network.borrow())
        }
        fn values(&self) -> impl Iterator<Item = &ExactOnly> + Send {
            self.0.values()
        }
    }

    /// A kind the client cannot sign for is not announced: no address, no
    /// `upto`, while `exact` stays.
    #[tokio::test]
    async fn no_upto_kind_is_announced_without_a_settling_address() {
        let map = ExactOnlyMap(HashMap::from([(Network::Base, ExactOnly(Network::Base))]));
        let kinds = with_upto(facilitator(map).supported()).await.unwrap().kinds;
        assert!(upto_kinds(&kinds).is_empty(), "{kinds:?}");
        assert!(kinds
            .iter()
            .any(|k| k.scheme == Scheme::Exact && k.network == "base"));
    }

    /// Stellar and Sui under their CAIP-2 ids for x402 v2 and under their v1
    /// names, the two entries of a chain alike; Stellar's saying the
    /// facilitator pays the fees, Sui's not carrying that Stellar-only key.
    #[cfg(feature = "sui")]
    #[tokio::test]
    async fn stellar_and_sui_are_announced_under_caip2_and_still_under_their_v1_names() {
        let stellar_key = |seed: u8| stellar_strkey::ed25519::PrivateKey([seed; 32]).to_string();
        let mut map = HashMap::new();
        for (network, seed) in [(Network::Stellar, 1), (Network::StellarTestnet, 2)] {
            map.insert(
                network,
                NetworkProvider::Stellar(
                    crate::chain::stellar::StellarProvider::try_new(
                        stellar_key(seed),
                        None,
                        network,
                    )
                    .unwrap(),
                ),
            );
        }
        for network in [Network::Sui, Network::SuiTestnet] {
            map.insert(
                network,
                NetworkProvider::Sui(crate::chain::sui::SuiProvider::for_test(network)),
            );
        }
        let kinds = facilitator(Providers(map)).supported().await.unwrap().kinds;
        let json: Vec<Value> = kinds
            .iter()
            .map(|k| serde_json::to_value(k).unwrap())
            .collect();

        for (v1, caip2, sponsored) in [
            ("stellar", "stellar:pubnet", true),
            ("stellar-testnet", "stellar:testnet", true),
            ("sui", "sui:mainnet", false),
            ("sui-testnet", "sui:testnet", false),
        ] {
            let find = |version: u64, network: &str| {
                let found: Vec<&Value> = json
                    .iter()
                    .filter(|k| {
                        k["x402Version"] == json!(version)
                            && k["scheme"] == json!("exact")
                            && k["network"] == json!(network)
                    })
                    .collect();
                assert_eq!(
                    found.len(),
                    1,
                    "exactly one exact kind for {network} v{version}"
                );
                found[0].clone()
            };
            let as_v2 = find(2, caip2);
            let as_v1 = find(1, v1);
            assert_eq!(
                as_v2["extra"], as_v1["extra"],
                "{v1}: the twins carry one extra"
            );
            assert!(as_v2["extra"]["feePayer"].is_string(), "{caip2}");
            assert!(as_v2["extra"]["tokens"].is_array(), "{caip2}");
            if sponsored {
                assert_eq!(as_v2["extra"]["areFeesSponsored"], json!(true), "{caip2}");
            } else {
                assert!(as_v2["extra"].get("areFeesSponsored").is_none(), "{caip2}");
            }
            assert!(
                as_v2["extra"].get("facilitatorAddress").is_none(),
                "{caip2}"
            );
        }
    }
}
