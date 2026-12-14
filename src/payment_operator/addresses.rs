//! Contract addresses for x402r Escrow Scheme
//!
//! Three address models, one per operator generation:
//! - Existing networks (Base, Ethereum, etc.) use LEGACY per-chain addresses because
//!   their deployed PaymentOperators reference the old infrastructure contracts.
//! - SKALE uses the CREATE3 unified addresses (`create3`).
//! - Arc, Arc testnet and Robinhood Chain use the canonical commerce-payments
//!   v1.0.0 set (`canonical_v1`), whose operators speak their own ABI
//!   (`capture` / `void`).
//!
//! Source: https://github.com/BackTrackCo/x402r-sdk/blob/main/packages/core/src/config/index.ts
//!
//! Supported networks (14 total):
//! - Base Sepolia (testnet)
//! - Ethereum Sepolia (testnet)
//! - Base Mainnet
//! - Ethereum Mainnet
//! - Polygon PoS
//! - Arbitrum One
//! - Celo
//! - Monad
//! - Avalanche C-Chain
//! - Optimism
//! - SKALE Base (gasless L3, CREDIT gas token)
//! - Arc (mainnet)
//! - Arc testnet
//! - Robinhood Chain (mainnet; not its testnet, which carries the canonical set
//!   but no Execution Market operator). Its rail moves USDG only
//!   (`ONE_TOKEN_ESCROW_NETWORKS`)
//!
//! On every one of them the rail relays only to the PaymentOperators
//! `OperatorAddresses::for_network` declares for that network. Adding one is a
//! pull request to that table (README, "Escrow PaymentOperators"). So is
//! declaring, rotating or revoking an operator's lifecycle signer
//! (`OperatorAddresses::lifecycle_signers`).

use std::collections::{BTreeMap, BTreeSet};

use alloy::primitives::{address, Address};

use crate::network::Network;

// ============================================================================
// CREATE3 Unified Addresses (for NEW networks only: SKALE, future chains)
// ============================================================================

/// Infrastructure contracts deployed via CREATE3 — identical address on every chain.
/// Used for SKALE and future network deployments.
/// Existing networks keep their legacy per-chain addresses for backward compatibility
/// with already-deployed PaymentOperators.
pub mod create3 {
    use super::*;

    // Core (3rd redeploy 2026-03-27, SKALE-compatible)
    pub const ESCROW: Address = address!("BC151792f80C0EB1973d56b0235e6bee2A60e245");
    pub const TOKEN_COLLECTOR: Address = address!("9A12A116a44636F55c9e135189A1321Abcfe2f30");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("f62788834C99B2E85a6891C0b46D1EB996f8f596");

    // Factories
    pub const FACTORY_PAYMENT_OPERATOR: Address =
        address!("3Cd5c76Fefe46CB07788Ee8f80B93B20D81941D4");
    pub const FACTORY_REFUND_REQUEST: Address =
        address!("69e9BF2b40Ed472b55E47e9D4205d93Ed673093F");
    pub const FACTORY_REFUND_REQUEST_EVIDENCE: Address =
        address!("6514e417f48c1828A2443C6173fa6E04324166E3");
    pub const FACTORY_ESCROW_PERIOD: Address = address!("22E42a1bC9Fc64ab77E4Bb9968b105034a978bfb");
    pub const FACTORY_FREEZE: Address = address!("67657BefCd872A3AF36F437D53b2D4722392a940");
    pub const FACTORY_STATIC_FEE_CALCULATOR: Address =
        address!("8a9C93F3401A5C712bEd8A52436Ac09cD9aFe2De");
    pub const FACTORY_STATIC_ADDRESS_CONDITION: Address =
        address!("E606cA9568c92115a3Deb76E9f3891BEfac141f3");
    pub const FACTORY_AND_CONDITION: Address = address!("6c3c57071C0Ac144D04e6C66BC809d2951dDF47D");
    pub const FACTORY_OR_CONDITION: Address = address!("3dF6b5B840989Ce466161C31A49b8FadF2DA52E5");
    pub const FACTORY_NOT_CONDITION: Address = address!("269Db5f049A7225E4968Ef7Dee885922da0B8D73");
    pub const FACTORY_RECORDER_COMBINATOR: Address =
        address!("b7571b80C24Ce81C65F6b322a75573B61327cA23");
    pub const FACTORY_SIGNATURE_CONDITION: Address =
        address!("c34EFa7C20940dc2aB50bE23eF150D8B87aEFAc3");

    // Singletons
    pub const USDC_TVL_LIMIT: Address = address!("96a585F0e23eE9FD8722C7a61d3b8B3FAd2419df");
    pub const ARBITER_REGISTRY: Address = address!("dd3954f83CF6D65B07A8a88B117300AE73602333");
    pub const RECEIVER_REFUND_COLLECTOR: Address =
        address!("2C0eC8B33196071cA6d08299844235fD81e1466A");

    // Condition singletons
    pub const CONDITION_PAYER: Address = address!("808bB293AE1473A38Dd4017afa3db941924fD0F3");
    pub const CONDITION_RECEIVER: Address = address!("B82697792e5Fcd644bDEAB23aa4e4511d9024C17");
    pub const CONDITION_ALWAYS_TRUE: Address = address!("A367323189f20706488A1D83430eda82a2eA5320");
}

// ============================================================================
// Canonical commerce-payments v1.0.0 set (Arc, Arc testnet, Robinhood Chain)
// ============================================================================

/// The canonical `commerce-payments` v1.0.0 AuthCaptureEscrow and the x402r
/// contracts bound to it (salt namespaces `x402r-canonical-v1.0.1` and, for the
/// PaymentOperatorFactory, `x402r-canonical-v1.0.2`). Same address on every
/// chain that carries it; used here on Arc, Arc testnet and Robinhood Chain.
///
/// Not the [`create3`] set: that one has no code on Arc. Operators this
/// factory deploys have no `release` / `refundInEscrow`; they `capture` and
/// `void` (see `operator::OperatorAbi::V3`).
///
/// Sources: BackTrackCo/x402r-sdk `packages/core/src/config/index.ts` @ bbfec12c;
/// BackTrackCo/x402r-contracts `deployments/canonical-v1.0.1.json` and
/// `canonical-v1.0.2.json` @ c5223eaa. The code at each address is recorded
/// in `tests/fixtures/escrow/arc-generation-d-chain.json` for both Arc networks
/// and in `tests/fixtures/escrow/robinhood-generation-d-chain.json` for
/// Robinhood Chain.
pub mod canonical_v1 {
    use super::*;

    pub const ESCROW: Address = address!("BdEA0D1bcC5966192B070Fdf62aB4EF5b4420cff");
    /// ERC3009PaymentCollector(escrow, multicall3).
    pub const TOKEN_COLLECTOR: Address = address!("0E3dF9510de65469C4518D7843919c0b8C7A7757");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("Be2d24614F339a1eB103A399F93AA2a39Ca815Bc");
    /// PaymentOperatorFactory v1.0.2.
    pub const FACTORY_PAYMENT_OPERATOR: Address =
        address!("c24153B7ED8DC03e551F29DDEeA5CadFe57e2716");
    /// RefundRequestFactory v1.0.1.
    pub const FACTORY_REFUND_REQUEST: Address =
        address!("e971C674fD5c3462023f3F891dF6289DFbC9CEFC");
}

/// Networks on the [`canonical_v1`] set. On these, and only these, the
/// facilitator accepts neither the legacy nor the CREATE3 addresses.
/// Robinhood Chain Testnet is not one: the set has code there, but no
/// PaymentOperator of Execution Market does (`eth_getCode`, 2026-11-05).
pub const CANONICAL_V1_NETWORKS: &[Network] =
    &[Network::Arc, Network::ArcTestnet, Network::Robinhood];

/// Whether `network` runs the [`canonical_v1`] set.
pub fn is_canonical_v1_network(network: Network) -> bool {
    CANONICAL_V1_NETWORKS.contains(&network)
}

/// Escrow networks whose rail moves one token only, the one [`served_escrow_token`]
/// names: Robinhood Chain, with USDG. On every other escrow network the token
/// is not restricted here.
pub const ONE_TOKEN_ESCROW_NETWORKS: &[Network] = &[Network::Robinhood];

/// The one token the escrow rail moves on a [`ONE_TOKEN_ESCROW_NETWORKS`]
/// network, read from the token table in `crate::network`: USDG on Robinhood
/// Chain. `None` on every other network.
pub fn served_escrow_token(network: Network) -> Option<Address> {
    if !ONE_TOKEN_ESCROW_NETWORKS.contains(&network) {
        return None;
    }
    match crate::network::USDGDeployment::by_network(network)?.address() {
        crate::types::MixedAddress::Evm(token) => Some(token.0),
        _ => None,
    }
}

/// The `PaymentOperatorFactory.computeAddress` argument the Execution Market
/// operator listed for Arc, Arc testnet and Robinhood Chain in
/// [`OperatorAddresses::for_network`] is derived from (one CREATE2 address,
/// the same on the three networks).
/// Configuration data only: read by the tests and by
/// `scripts/record_arc_escrow_fixture.py`, never at runtime.
#[allow(dead_code)]
pub const ARC_EM_OPERATOR_CONFIG: [Address; 12] = [
    address!("aE07cEB6b395BC685a776a0b4c489E8d9cE9A6ad"),
    address!("25cA273d6f5508f06ed186680D305DC32a997461"),
    Address::ZERO,
    Address::ZERO,
    address!("f50fD76d66c80AEb216c0C5879376C980a2B62eF"),
    Address::ZERO,
    address!("d8023a72f29Bb1AB782c69744893Dea2836cb69C"),
    Address::ZERO,
    address!("402ef720D202cb4BCbfb3Ee6577b204cA06786B9"),
    Address::ZERO,
    Address::ZERO,
    Address::ZERO,
];

// ============================================================================
// Legacy Per-Chain Addresses (for existing networks with deployed operators)
// ============================================================================

/// Base Sepolia testnet (eip155:84532) — legacy deployment
pub mod base_sepolia {
    use super::*;
    pub const ESCROW: Address = address!("29025c0E9D4239d438e169570818dB9FE0A80873");
    pub const FACTORY: Address = address!("97d53e63A9CB97556c00BeFd325AF810c9b267B2");
    pub const TOKEN_COLLECTOR: Address = address!("5cA789000070DF15b4663DB64a50AeF5D49c5Ee0");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("8F96C493bAC365E41f0315cf45830069EBbDCaCe");
    pub const REFUND_REQUEST: Address = address!("1C2Ab244aC8bDdDB74d43389FF34B118aF2E90F4");
}

/// Base mainnet (eip155:8453) — legacy deployment
pub mod base_mainnet {
    use super::*;
    pub const ESCROW: Address = address!("b9488351E48b23D798f24e8174514F28B741Eb4f");
    pub const FACTORY: Address = address!("3D0837fF8Ea36F417261577b9BA568400A840260");
    pub const TOKEN_COLLECTOR: Address = address!("48ADf6E37F9b31dC2AAD0462C5862B5422C736B8");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("59314674BAbb1a24Eb2704468a9cCdD50668a1C6");
    pub const REFUND_REQUEST: Address = address!("35fb2EFEfAc3Ee9f6E52A9AAE5C9655bC08dEc00");
}

/// Ethereum Sepolia testnet (eip155:11155111) — legacy deployment
pub mod ethereum_sepolia {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

/// Ethereum mainnet (eip155:1) — legacy deployment
pub mod ethereum_mainnet {
    use super::*;
    pub const ESCROW: Address = address!("9D4146EF898c8E60B3e865AE254ef438E7cEd2A0");
    pub const FACTORY: Address = address!("1e52a74cE6b69F04a506eF815743E1052A1BD28F");
    pub const TOKEN_COLLECTOR: Address = address!("206D4DbB6E7b876e4B5EFAAD2a04e7d7813FB6ba");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("5b3e33791C1764cF7e2573Bf8116F1D361FD97Cd");
    pub const REFUND_REQUEST: Address = address!("Fa8C4Cb156053b867Ae7489220A29b5939E3Df70");
}

/// Polygon PoS (eip155:137) — legacy deployment
pub mod polygon {
    use super::*;
    pub const ESCROW: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const FACTORY: Address = address!("b33D6502EdBbC47201cd1E53C49d703EC0a660b8");
    pub const TOKEN_COLLECTOR: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("E78648e7af7B1BaDE717FF6E410B922F92adE80f");
    pub const REFUND_REQUEST: Address = address!("ed02d3E5167BCc9582D851885A89b050AB816a56");
}

/// Arbitrum One (eip155:42161) — legacy deployment
pub mod arbitrum {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

/// Celo (eip155:42220) — legacy deployment
pub mod celo {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

/// Monad (eip155:143) — legacy deployment
pub mod monad {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

/// Avalanche C-Chain (eip155:43114) — legacy deployment
pub mod avalanche {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

/// Optimism (eip155:10) — legacy deployment
pub mod optimism {
    use super::*;
    pub const ESCROW: Address = address!("320a3c35F131E5D2Fb36af56345726B298936037");
    pub const FACTORY: Address = address!("32d6AC59BCe8DFB3026F10BcaDB8D00AB218f5b6");
    pub const TOKEN_COLLECTOR: Address = address!("230fd3A171750FA45db2976121376b7F47Cba308");
    pub const PROTOCOL_FEE_CONFIG: Address = address!("D979dBfBdA5f4b16AAF60Eaab32A44f352076838");
    pub const REFUND_REQUEST: Address = address!("c1256Bb30bd0cdDa07D8C8Cf67a59105f2EA1b98");
}

// ============================================================================
// Network Support
// ============================================================================

/// All networks that have x402r escrow contracts deployed.
pub const ESCROW_NETWORKS: &[Network] = &[
    Network::BaseSepolia,
    Network::Base,
    Network::EthereumSepolia,
    Network::Ethereum,
    Network::Polygon,
    Network::Arbitrum,
    Network::Celo,
    Network::Monad,
    Network::Avalanche,
    Network::Optimism,
    Network::SkaleBase,
    Network::Arc,
    Network::ArcTestnet,
    Network::Robinhood,
];

// ============================================================================
// Helper Functions
// ============================================================================

/// Get escrow address for a given network
pub fn escrow_for_network(network: Network) -> Option<Address> {
    match network {
        Network::BaseSepolia => Some(base_sepolia::ESCROW),
        Network::Base => Some(base_mainnet::ESCROW),
        Network::EthereumSepolia => Some(ethereum_sepolia::ESCROW),
        Network::Ethereum => Some(ethereum_mainnet::ESCROW),
        Network::Polygon => Some(polygon::ESCROW),
        Network::Arbitrum => Some(arbitrum::ESCROW),
        Network::Celo => Some(celo::ESCROW),
        Network::Monad => Some(monad::ESCROW),
        Network::Avalanche => Some(avalanche::ESCROW),
        Network::Optimism => Some(optimism::ESCROW),
        Network::SkaleBase => Some(create3::ESCROW),
        Network::Arc | Network::ArcTestnet | Network::Robinhood => Some(canonical_v1::ESCROW),
        _ => None,
    }
}

/// Get factory address for a given network
pub fn factory_for_network(network: Network) -> Option<Address> {
    match network {
        Network::BaseSepolia => Some(base_sepolia::FACTORY),
        Network::Base => Some(base_mainnet::FACTORY),
        Network::EthereumSepolia => Some(ethereum_sepolia::FACTORY),
        Network::Ethereum => Some(ethereum_mainnet::FACTORY),
        Network::Polygon => Some(polygon::FACTORY),
        Network::Arbitrum => Some(arbitrum::FACTORY),
        Network::Celo => Some(celo::FACTORY),
        Network::Monad => Some(monad::FACTORY),
        Network::Avalanche => Some(avalanche::FACTORY),
        Network::Optimism => Some(optimism::FACTORY),
        Network::SkaleBase => Some(create3::FACTORY_PAYMENT_OPERATOR),
        Network::Arc | Network::ArcTestnet | Network::Robinhood => {
            Some(canonical_v1::FACTORY_PAYMENT_OPERATOR)
        }
        _ => None,
    }
}

/// Get token collector address for a given network
pub fn token_collector_for_network(network: Network) -> Option<Address> {
    match network {
        Network::BaseSepolia => Some(base_sepolia::TOKEN_COLLECTOR),
        Network::Base => Some(base_mainnet::TOKEN_COLLECTOR),
        Network::EthereumSepolia => Some(ethereum_sepolia::TOKEN_COLLECTOR),
        Network::Ethereum => Some(ethereum_mainnet::TOKEN_COLLECTOR),
        Network::Polygon => Some(polygon::TOKEN_COLLECTOR),
        Network::Arbitrum => Some(arbitrum::TOKEN_COLLECTOR),
        Network::Celo => Some(celo::TOKEN_COLLECTOR),
        Network::Monad => Some(monad::TOKEN_COLLECTOR),
        Network::Avalanche => Some(avalanche::TOKEN_COLLECTOR),
        Network::Optimism => Some(optimism::TOKEN_COLLECTOR),
        Network::SkaleBase => Some(create3::TOKEN_COLLECTOR),
        Network::Arc | Network::ArcTestnet | Network::Robinhood => {
            Some(canonical_v1::TOKEN_COLLECTOR)
        }
        _ => None,
    }
}

/// Get protocol fee config address for a given network
pub fn protocol_fee_config_for_network(network: Network) -> Option<Address> {
    match network {
        Network::BaseSepolia => Some(base_sepolia::PROTOCOL_FEE_CONFIG),
        Network::Base => Some(base_mainnet::PROTOCOL_FEE_CONFIG),
        Network::EthereumSepolia => Some(ethereum_sepolia::PROTOCOL_FEE_CONFIG),
        Network::Ethereum => Some(ethereum_mainnet::PROTOCOL_FEE_CONFIG),
        Network::Polygon => Some(polygon::PROTOCOL_FEE_CONFIG),
        Network::Arbitrum => Some(arbitrum::PROTOCOL_FEE_CONFIG),
        Network::Celo => Some(celo::PROTOCOL_FEE_CONFIG),
        Network::Monad => Some(monad::PROTOCOL_FEE_CONFIG),
        Network::Avalanche => Some(avalanche::PROTOCOL_FEE_CONFIG),
        Network::Optimism => Some(optimism::PROTOCOL_FEE_CONFIG),
        Network::SkaleBase => Some(create3::PROTOCOL_FEE_CONFIG),
        Network::Arc | Network::ArcTestnet | Network::Robinhood => {
            Some(canonical_v1::PROTOCOL_FEE_CONFIG)
        }
        _ => None,
    }
}

/// Get refund request address for a given network
pub fn refund_request_for_network(network: Network) -> Option<Address> {
    match network {
        Network::BaseSepolia => Some(base_sepolia::REFUND_REQUEST),
        Network::Base => Some(base_mainnet::REFUND_REQUEST),
        Network::EthereumSepolia => Some(ethereum_sepolia::REFUND_REQUEST),
        Network::Ethereum => Some(ethereum_mainnet::REFUND_REQUEST),
        Network::Polygon => Some(polygon::REFUND_REQUEST),
        Network::Arbitrum => Some(arbitrum::REFUND_REQUEST),
        Network::Celo => Some(celo::REFUND_REQUEST),
        Network::Monad => Some(monad::REFUND_REQUEST),
        Network::Avalanche => Some(avalanche::REFUND_REQUEST),
        Network::Optimism => Some(optimism::REFUND_REQUEST),
        Network::SkaleBase => Some(create3::FACTORY_REFUND_REQUEST),
        Network::Arc | Network::ArcTestnet | Network::Robinhood => {
            Some(canonical_v1::FACTORY_REFUND_REQUEST)
        }
        _ => None,
    }
}

/// Check if a network supports the escrow scheme
pub fn is_supported(network: Network) -> bool {
    ESCROW_NETWORKS.contains(&network)
}

// ============================================================================
// Per-Network Operator Addresses
// ============================================================================

/// Version of the `lifecycleSigners` announcement in `/supported`, published
/// beside it as `lifecycleSignersVersion`. A reader accepts the version it
/// knows and nothing else; a change to the announcement's shape or meaning is
/// a new version under a new key, never a silent edit of this one.
pub const LIFECYCLE_SIGNERS_VERSION: u32 = 1;

/// The version of `/supported`'s `extra.lifecycleEnforced`, published beside
/// it as `lifecycleEnforcedVersion`. A new meaning gets a new key, never a new
/// value under this one.
pub const LIFECYCLE_ENFORCED_VERSION: u32 = 1;

/// The operators each escrow network enforces lifecycle orders for
/// ([`OperatorAddresses::lifecycle_enforced_set`]), by CAIP-2 id; a network
/// with none is left out. What `GET /settle` publishes as
/// `escrowLifecycleEnforced`.
pub fn lifecycle_enforced_by_network() -> BTreeMap<String, Vec<Address>> {
    lifecycle_enforced_by_network_from(OperatorAddresses::for_network)
}

/// [`lifecycle_enforced_by_network`] of the operator table `table`.
pub(crate) fn lifecycle_enforced_by_network_from(
    table: impl Fn(Network) -> Option<OperatorAddresses>,
) -> BTreeMap<String, Vec<Address>> {
    ESCROW_NETWORKS
        .iter()
        .filter_map(|&network| {
            let enforced = table(network)?.lifecycle_enforced_set();
            (!enforced.is_empty()).then(|| (network.to_caip2(), enforced.into_iter().collect()))
        })
        .collect()
}

/// Execution Market's lifecycle signer: one key of Execution Market's own,
/// which the facilitator never holds, declared for Execution Market's operator
/// on each network where Execution Market signs its `release` and
/// `refundInEscrow` orders. Public by design: `/supported` announces it.
pub const EXECUTION_MARKET_LIFECYCLE_SIGNER: Address =
    address!("59E44Faac5c56E5e31602A45262f1EB5Df193b3e");

/// The one row declaring [`EXECUTION_MARKET_LIFECYCLE_SIGNER`] for `operator`.
fn execution_market(operator: Address) -> Vec<LifecycleSigner> {
    vec![LifecycleSigner {
        operator,
        signer: EXECUTION_MARKET_LIFECYCLE_SIGNER,
    }]
}

/// A lifecycle signer declared for one PaymentOperator on one network.
///
/// An order for `operator` on that network signed by `signer` is admitted as
/// `declared_signer` (`lifecycle_auth::Role::DeclaredSigner`): it may
/// `release` or `refundInEscrow` ANY escrow of that operator, refund before
/// `authorizationExpiry` included. The destinations stay the ones the
/// `paymentInfo` fixes, but the key holds that power over every open escrow of
/// the operator, so it is declared, rotated and revoked only by a pull request
/// to [`OperatorAddresses::for_network`] -- never by configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecycleSigner {
    pub operator: Address,
    pub signer: Address,
}

/// All escrow contract addresses for a network.
#[derive(Debug, Clone)]
pub struct OperatorAddresses {
    pub escrow: Address,
    pub factory: Address,
    /// The only PaymentOperators the escrow rail relays to on this network
    /// (`operator::assert_served_on_network`); `/supported` announces them.
    pub payment_operators: Vec<Address>,
    pub token_collector: Address,
    pub protocol_fee_config: Address,
    pub refund_request: Address,
    /// Declared lifecycle signers on this network, at most one per operator,
    /// each operator one of `payment_operators` (the table test holds both).
    /// Read only through [`Self::lifecycle_signer_map`]. A signer comes in,
    /// rotates or leaves by a pull request to this table and to its test
    /// (`the_declared_lifecycle_signers_are_these`).
    pub lifecycle_signers: Vec<LifecycleSigner>,
    /// The operators on this network whose `release` and `refundInEscrow`
    /// need an accepted lifecycle order even while `ESCROW_LIFECYCLE_AUTH` is
    /// `log` (`lifecycle_auth::effective_mode`). Read only through
    /// [`Self::lifecycle_enforced_set`]: an operator counts only if it is one of
    /// `payment_operators` (fail closed, as [`Self::lifecycle_signer_map`]). An
    /// operator enters or leaves by a pull request to this table and to its
    /// test (`the_lifecycle_enforced_operators_are_these`), never by
    /// configuration. An enforced operator without a declared signer is valid:
    /// its escrows then take the orders the lifecycle gate admits without one
    /// (the payer, the receiver, the operator owner).
    pub lifecycle_enforced: Vec<Address>,
}

impl OperatorAddresses {
    /// Operator -> declared lifecycle signer on this network: the ONE source
    /// for both what the lifecycle gate admits as `declared_signer` and what
    /// `/supported` announces as `lifecycleSigners`.
    ///
    /// A row grants nothing (fail closed) when its operator is not one of
    /// `payment_operators`, when its signer is the zero address, or when its
    /// operator has more than one row -- a rotation that kept the revoked row
    /// must not leave the old key in force. The table test keeps all three out
    /// of [`Self::for_network`].
    pub fn lifecycle_signer_map(&self) -> BTreeMap<Address, Address> {
        let mut map = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for row in &self.lifecycle_signers {
            if !self.payment_operators.contains(&row.operator) || row.signer == Address::ZERO {
                continue;
            }
            if map.insert(row.operator, row.signer).is_some() {
                ambiguous.insert(row.operator);
            }
        }
        for operator in ambiguous {
            map.remove(&operator);
        }
        map
    }

    /// The operators this network enforces lifecycle orders for: the rows of
    /// `lifecycle_enforced` whose operator is one of `payment_operators`. The
    /// ONE source for both the lifecycle gate and what `/supported` announces
    /// as `lifecycleEnforced`.
    pub fn lifecycle_enforced_set(&self) -> BTreeSet<Address> {
        self.lifecycle_enforced
            .iter()
            .copied()
            .filter(|operator| self.payment_operators.contains(operator))
            .collect()
    }

    /// Whether this network enforces lifecycle orders for `operator`.
    pub fn lifecycle_enforced_for(&self, operator: Address) -> bool {
        self.lifecycle_enforced_set().contains(&operator)
    }

    /// The declared lifecycle signer of `operator` on this network, if any.
    pub fn lifecycle_signer(&self, operator: Address) -> Option<Address> {
        self.lifecycle_signer_map().get(&operator).copied()
    }

    /// Get addresses for a network.
    ///
    /// Legacy networks use per-chain infrastructure addresses, SKALE the
    /// CREATE3 unified ones, Arc, Arc testnet and Robinhood Chain the canonical
    /// v1 set.
    pub fn for_network(network: Network) -> Option<Self> {
        match network {
            // Testnets (legacy)
            Network::BaseSepolia => Some(Self {
                escrow: base_sepolia::ESCROW,
                factory: base_sepolia::FACTORY,
                payment_operators: vec![address!("7D092ec506B3D43EB87846F9c9739303785D7B2f")],
                token_collector: base_sepolia::TOKEN_COLLECTOR,
                protocol_fee_config: base_sepolia::PROTOCOL_FEE_CONFIG,
                refund_request: base_sepolia::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: vec![],
            }),
            Network::EthereumSepolia => Some(Self {
                escrow: ethereum_sepolia::ESCROW,
                factory: ethereum_sepolia::FACTORY,
                payment_operators: vec![address!("a8d2432C7ab8bA551feC15e09b64F44505e72b36")],
                token_collector: ethereum_sepolia::TOKEN_COLLECTOR,
                protocol_fee_config: ethereum_sepolia::PROTOCOL_FEE_CONFIG,
                refund_request: ethereum_sepolia::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: vec![],
            }),

            // Mainnets (legacy)
            Network::Base => Some(Self {
                escrow: base_mainnet::ESCROW,
                factory: base_mainnet::FACTORY,
                payment_operators: vec![
                    address!("271f9fa7f8907aCf178CCFB470076D9129D8F0Eb"),
                    address!("030353642B936c9D4213caD7BcB0fB8a1489cBe5"),
                ],
                token_collector: base_mainnet::TOKEN_COLLECTOR,
                protocol_fee_config: base_mainnet::PROTOCOL_FEE_CONFIG,
                refund_request: base_mainnet::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                // Execution Market's operator only, not the second one.
                lifecycle_signers: execution_market(address!(
                    "271f9fa7f8907aCf178CCFB470076D9129D8F0Eb"
                )),
            }),
            Network::Ethereum => Some(Self {
                escrow: ethereum_mainnet::ESCROW,
                factory: ethereum_mainnet::FACTORY,
                payment_operators: vec![address!("69B67962ffb7c5C7078ff348a87DF604dfA8001b")],
                token_collector: ethereum_mainnet::TOKEN_COLLECTOR,
                protocol_fee_config: ethereum_mainnet::PROTOCOL_FEE_CONFIG,
                refund_request: ethereum_mainnet::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "69B67962ffb7c5C7078ff348a87DF604dfA8001b"
                )),
            }),
            Network::Polygon => Some(Self {
                escrow: polygon::ESCROW,
                factory: polygon::FACTORY,
                payment_operators: vec![address!("B87F1ECC85f074e50df3DD16A1F40e4e1EC4102e")],
                token_collector: polygon::TOKEN_COLLECTOR,
                protocol_fee_config: polygon::PROTOCOL_FEE_CONFIG,
                refund_request: polygon::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "B87F1ECC85f074e50df3DD16A1F40e4e1EC4102e"
                )),
            }),
            Network::Arbitrum => Some(Self {
                escrow: arbitrum::ESCROW,
                factory: arbitrum::FACTORY,
                payment_operators: vec![address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e")],
                token_collector: arbitrum::TOKEN_COLLECTOR,
                protocol_fee_config: arbitrum::PROTOCOL_FEE_CONFIG,
                refund_request: arbitrum::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "C2377a9Db1de2520BD6b2756eD012f4E82F7938e"
                )),
            }),
            Network::Celo => Some(Self {
                escrow: celo::ESCROW,
                factory: celo::FACTORY,
                payment_operators: vec![address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e")],
                token_collector: celo::TOKEN_COLLECTOR,
                protocol_fee_config: celo::PROTOCOL_FEE_CONFIG,
                refund_request: celo::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "C2377a9Db1de2520BD6b2756eD012f4E82F7938e"
                )),
            }),
            Network::Monad => Some(Self {
                escrow: monad::ESCROW,
                factory: monad::FACTORY,
                payment_operators: vec![address!("9620Dbe2BB549E1d080Dc8e7982623A9e1Df8cC3")],
                token_collector: monad::TOKEN_COLLECTOR,
                protocol_fee_config: monad::PROTOCOL_FEE_CONFIG,
                refund_request: monad::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "9620Dbe2BB549E1d080Dc8e7982623A9e1Df8cC3"
                )),
            }),
            Network::Avalanche => Some(Self {
                escrow: avalanche::ESCROW,
                factory: avalanche::FACTORY,
                payment_operators: vec![address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e")],
                token_collector: avalanche::TOKEN_COLLECTOR,
                protocol_fee_config: avalanche::PROTOCOL_FEE_CONFIG,
                refund_request: avalanche::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "C2377a9Db1de2520BD6b2756eD012f4E82F7938e"
                )),
            }),
            Network::Optimism => Some(Self {
                escrow: optimism::ESCROW,
                factory: optimism::FACTORY,
                payment_operators: vec![address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e")],
                token_collector: optimism::TOKEN_COLLECTOR,
                protocol_fee_config: optimism::PROTOCOL_FEE_CONFIG,
                refund_request: optimism::REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: execution_market(address!(
                    "C2377a9Db1de2520BD6b2756eD012f4E82F7938e"
                )),
            }),

            // New networks (CREATE3)
            Network::SkaleBase => Some(Self {
                escrow: create3::ESCROW,
                factory: create3::FACTORY_PAYMENT_OPERATOR,
                payment_operators: vec![
                    address!("942cDC281F5Bd7bF3fAE8973253fd708f23ef442"), // Marketplace operator (7d escrow, facilitator-as-arbiter, no fees)
                    address!("28c23AE8f55aDe5Ea10a5353FC40418D0c1B3d33"), // EM operator v1 (broken OrCondition)
                    address!("43E46d4587fCCc382285C52012227555ed78D183"), // EM operator v2 (fixed OrCondition, 1300bps, OR release payer|facilitator)
                ],
                token_collector: create3::TOKEN_COLLECTOR,
                protocol_fee_config: create3::PROTOCOL_FEE_CONFIG,
                refund_request: create3::FACTORY_REFUND_REQUEST,
                lifecycle_enforced: vec![],
                lifecycle_signers: vec![],
            }),

            // Canonical commerce-payments v1.0.0 set. Execution Market's
            // operator is one CREATE2 address on the three networks; each
            // keeps its own lifecycle signer list, so a signer declared for
            // one network is never declared on another (a testnet and a
            // mainnet least of all) by sharing an arm.
            Network::Arc => Some(Self::canonical_v1_set(execution_market(address!(
                "0258472A1410Ac3Ad720f1BC83f22B3c0af1Fd9D"
            )))),
            Network::ArcTestnet => Some(Self::canonical_v1_set(vec![])),
            Network::Robinhood => Some(Self::canonical_v1_set(vec![])),

            _ => None,
        }
    }

    /// The canonical v1 set with Execution Market's operator, the same on
    /// Arc, Arc testnet and Robinhood Chain, and that network's own lifecycle
    /// signers.
    fn canonical_v1_set(lifecycle_signers: Vec<LifecycleSigner>) -> Self {
        Self {
            escrow: canonical_v1::ESCROW,
            factory: canonical_v1::FACTORY_PAYMENT_OPERATOR,
            payment_operators: vec![address!("0258472A1410Ac3Ad720f1BC83f22B3c0af1Fd9D")],
            token_collector: canonical_v1::TOKEN_COLLECTOR,
            protocol_fee_config: canonical_v1::PROTOCOL_FEE_CONFIG,
            refund_request: canonical_v1::FACTORY_REFUND_REQUEST,
            lifecycle_enforced: vec![],
            lifecycle_signers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_escrow_for_all_supported_networks() {
        for &network in ESCROW_NETWORKS {
            assert!(
                escrow_for_network(network).is_some(),
                "escrow_for_network should return Some for {:?}",
                network
            );
        }
    }

    #[test]
    fn test_is_supported() {
        for &network in ESCROW_NETWORKS {
            assert!(is_supported(network), "{:?} should be supported", network);
        }
        assert!(!is_supported(Network::Solana));
        assert!(!is_supported(Network::HyperEvm));
    }

    #[test]
    fn test_escrow_networks_count() {
        assert_eq!(ESCROW_NETWORKS.len(), 14);
    }

    /// Robinhood Chain (4663) runs the canonical v1 set with Execution
    /// Market's operator, the same addresses as Arc; its testnet is not an
    /// escrow network (no operator deployed there).
    #[test]
    fn robinhood_runs_the_canonical_v1_set_and_its_testnet_none() {
        let network = Network::Robinhood;
        assert!(is_supported(network));
        assert!(is_canonical_v1_network(network));
        let addrs = OperatorAddresses::for_network(network).unwrap();
        assert_eq!(
            addrs.escrow,
            address!("BdEA0D1bcC5966192B070Fdf62aB4EF5b4420cff")
        );
        assert_eq!(
            addrs.factory,
            address!("c24153B7ED8DC03e551F29DDEeA5CadFe57e2716")
        );
        assert_eq!(
            addrs.token_collector,
            address!("0E3dF9510de65469C4518D7843919c0b8C7A7757")
        );
        assert_eq!(
            addrs.protocol_fee_config,
            address!("Be2d24614F339a1eB103A399F93AA2a39Ca815Bc")
        );
        assert_eq!(
            addrs.refund_request,
            address!("e971C674fD5c3462023f3F891dF6289DFbC9CEFC")
        );
        assert_eq!(
            addrs.payment_operators,
            vec![address!("0258472A1410Ac3Ad720f1BC83f22B3c0af1Fd9D")]
        );
        assert_eq!(escrow_for_network(network), Some(addrs.escrow));
        assert_eq!(factory_for_network(network), Some(addrs.factory));
        assert_eq!(
            token_collector_for_network(network),
            Some(addrs.token_collector)
        );
        assert_eq!(
            protocol_fee_config_for_network(network),
            Some(addrs.protocol_fee_config)
        );
        assert_eq!(
            refund_request_for_network(network),
            Some(addrs.refund_request)
        );
        let arc = OperatorAddresses::for_network(Network::Arc).unwrap();
        assert_eq!(addrs.payment_operators, arc.payment_operators);

        let testnet = Network::RobinhoodTestnet;
        assert!(!is_supported(testnet));
        assert!(!is_canonical_v1_network(testnet));
        assert!(OperatorAddresses::for_network(testnet).is_none());
        assert!(escrow_for_network(testnet).is_none());
        assert!(factory_for_network(testnet).is_none());
        assert!(token_collector_for_network(testnet).is_none());
        assert!(protocol_fee_config_for_network(testnet).is_none());
        assert!(refund_request_for_network(testnet).is_none());
    }

    #[test]
    fn test_operator_addresses_all_networks() {
        for &network in ESCROW_NETWORKS {
            let addrs = OperatorAddresses::for_network(network);
            assert!(
                addrs.is_some(),
                "OperatorAddresses::for_network should return Some for {:?}",
                network
            );
        }
    }

    #[test]
    fn test_legacy_networks_use_per_chain_addresses() {
        // Base mainnet should use legacy addresses, NOT CREATE3
        let addrs = OperatorAddresses::for_network(Network::Base).unwrap();
        assert_eq!(addrs.escrow, base_mainnet::ESCROW);
        assert_eq!(addrs.token_collector, base_mainnet::TOKEN_COLLECTOR);
        assert_ne!(addrs.token_collector, create3::TOKEN_COLLECTOR);
    }

    #[test]
    fn test_skale_uses_create3_addresses() {
        let addrs = OperatorAddresses::for_network(Network::SkaleBase).unwrap();
        assert_eq!(addrs.escrow, create3::ESCROW);
        assert_eq!(addrs.token_collector, create3::TOKEN_COLLECTOR);
        assert_eq!(addrs.factory, create3::FACTORY_PAYMENT_OPERATOR);
        assert_eq!(addrs.payment_operators.len(), 3);
    }

    #[test]
    fn test_base_mainnet_has_payment_operators() {
        let addrs = OperatorAddresses::for_network(Network::Base).unwrap();
        assert!(!addrs.payment_operators.is_empty());
        assert_eq!(addrs.payment_operators.len(), 2);
    }

    #[test]
    fn test_factory_for_all_networks() {
        for &network in ESCROW_NETWORKS {
            assert!(
                factory_for_network(network).is_some(),
                "factory_for_network should return Some for {:?}",
                network
            );
        }
    }

    #[test]
    fn test_token_collector_for_all_networks() {
        for &network in ESCROW_NETWORKS {
            assert!(
                token_collector_for_network(network).is_some(),
                "token_collector_for_network should return Some for {:?}",
                network
            );
        }
    }

    /// Every reason a lifecycle signer row of `addrs` would grant nothing.
    fn lifecycle_table_faults(addrs: &OperatorAddresses) -> Vec<String> {
        let mut faults = Vec::new();
        for (i, row) in addrs.lifecycle_signers.iter().enumerate() {
            if !addrs.payment_operators.contains(&row.operator) {
                faults.push(format!(
                    "row {i}: {} is not a payment operator of this network",
                    row.operator
                ));
            }
            if row.signer == Address::ZERO {
                faults.push(format!("row {i}: the signer is the zero address"));
            }
            if addrs.lifecycle_signers[..i]
                .iter()
                .any(|earlier| earlier.operator == row.operator)
            {
                faults.push(format!("row {i}: {} already has a row", row.operator));
            }
        }
        faults
    }

    /// Every lifecycle signer the table declares is one the gate admits and
    /// `/supported` announces: its operator is a payment operator of THAT
    /// network (the same address on another network does not count), its
    /// signer is not the zero address, and its operator has no second row (a
    /// rotation removes the revoked row). `lifecycle_signer_map` would drop a
    /// row that breaks one of these; this keeps it from being merged at all.
    #[test]
    fn every_declared_lifecycle_signer_is_valid_for_its_own_network() {
        for &network in ESCROW_NETWORKS {
            let addrs = OperatorAddresses::for_network(network).unwrap();
            assert_eq!(
                lifecycle_table_faults(&addrs),
                Vec::<String>::new(),
                "{network}"
            );
            assert_eq!(
                addrs.lifecycle_signer_map().len(),
                addrs.lifecycle_signers.len(),
                "{network}: every row is in force"
            );
        }
    }

    /// A lifecycle signer of a testnet is never a lifecycle signer of a
    /// mainnet: the key that may release or refund real escrows is never also
    /// the one that does so on a test network, where keys are handled loosely.
    #[test]
    fn no_lifecycle_signer_is_declared_on_both_a_testnet_and_a_mainnet() {
        let signers = |testnet: bool| -> BTreeSet<Address> {
            ESCROW_NETWORKS
                .iter()
                .filter(|n| n.is_testnet() == testnet)
                .flat_map(|n| {
                    OperatorAddresses::for_network(*n)
                        .unwrap()
                        .lifecycle_signers
                })
                .map(|row| row.signer)
                .collect()
        };
        let shared: Vec<Address> = signers(true)
            .intersection(&signers(false))
            .copied()
            .collect();
        assert!(
            shared.is_empty(),
            "declared on a testnet and a mainnet: {shared:?}"
        );
    }

    /// No key of the shared policy vector (nor the canonical 0x01 test key) is
    /// ever declared, on any network. Their private keys are public (keccak256
    /// of seed strings, thirty-two 0x01 bytes): declaring one
    /// would let anyone release or refund every escrow of that operator. This
    /// test stays when the first real signer is declared.
    #[test]
    fn no_test_key_of_the_shared_vector_is_ever_declared() {
        let vector = crate::payment_operator::lifecycle_vector::vector();
        let mut test_keys: BTreeSet<Address> = vector.keys.values().map(|k| k.address).collect();
        assert!(test_keys.len() >= 5);
        // And the canonical test key of thirty-two 0x01 bytes, which signs the
        // independent digest vector in `lifecycle_auth`.
        test_keys.insert(address!("1a642f0E3c3aF545E7AcBD38b07251B3990914F1"));
        for &network in ESCROW_NETWORKS {
            for row in OperatorAddresses::for_network(network)
                .unwrap()
                .lifecycle_signers
            {
                assert!(
                    !test_keys.contains(&row.signer),
                    "{network}: {} is a public test key",
                    row.signer
                );
            }
        }
    }

    /// No operator is enforced today: under `ESCROW_LIFECYCLE_AUTH=log` every
    /// operator still only logs. An operator is enforced by a pull request to
    /// this table and to this test.
    #[test]
    fn the_lifecycle_enforced_operators_are_these() {
        for &network in Network::variants() {
            if let Some(addrs) = OperatorAddresses::for_network(network) {
                assert!(
                    addrs.lifecycle_enforced.is_empty(),
                    "{network}: {:?}",
                    addrs.lifecycle_enforced
                );
                assert!(addrs.lifecycle_enforced_set().is_empty(), "{network}");
            }
        }
        assert!(lifecycle_enforced_by_network().is_empty());
    }

    /// A row enforces only an operator its network declares (fail closed), and
    /// only on that network.
    #[test]
    fn an_enforced_row_counts_only_for_an_operator_of_its_network() {
        let mut base = OperatorAddresses::for_network(Network::Base).unwrap();
        let declared = base.payment_operators[0];
        let other = base.payment_operators[1];
        let foreign = OperatorAddresses::for_network(Network::Ethereum)
            .unwrap()
            .payment_operators[0];
        base.lifecycle_enforced = vec![declared, foreign];
        assert!(base.lifecycle_enforced_for(declared));
        assert!(!base.lifecycle_enforced_for(other));
        assert!(
            !base.lifecycle_enforced_for(foreign),
            "not one of Base's operators"
        );
        assert_eq!(
            base.lifecycle_enforced_set()
                .into_iter()
                .collect::<Vec<_>>(),
            vec![declared]
        );
        // The same address on another network is not enforced there.
        let polygon = OperatorAddresses::for_network(Network::Polygon).unwrap();
        assert!(!polygon.lifecycle_enforced_for(declared));
    }

    /// What `GET /settle` publishes as `escrowLifecycleEnforced`, for a table
    /// with rows: each network with an enforced operator, by CAIP-2 id, with
    /// the operators it declares; a row for an operator the network does not
    /// declare, and a network with no row, are left out. Arbitrum and Celo
    /// share their operator address, and a row for Arbitrum names Arbitrum only.
    #[test]
    fn the_settle_info_lists_the_enforced_operators_of_a_table() {
        let base_declared = OperatorAddresses::for_network(Network::Base)
            .unwrap()
            .payment_operators[0];
        let foreign = OperatorAddresses::for_network(Network::Ethereum)
            .unwrap()
            .payment_operators[0];
        let shared = OperatorAddresses::for_network(Network::Arbitrum)
            .unwrap()
            .payment_operators[0];
        assert!(OperatorAddresses::for_network(Network::Celo)
            .unwrap()
            .payment_operators
            .contains(&shared));
        let table = |network: Network| {
            OperatorAddresses::for_network(network).map(|mut addrs| {
                addrs.lifecycle_enforced = match network {
                    Network::Base => vec![base_declared, foreign],
                    Network::Arbitrum => vec![shared],
                    Network::Polygon => vec![foreign],
                    _ => vec![],
                };
                addrs
            })
        };
        let listed = lifecycle_enforced_by_network_from(table);
        let expected: BTreeMap<String, Vec<Address>> = [
            (Network::Base.to_caip2(), vec![base_declared]),
            (Network::Arbitrum.to_caip2(), vec![shared]),
        ]
        .into_iter()
        .collect();
        assert_eq!(listed, expected);
    }

    /// The lifecycle signers in force, network by network, written out here
    /// rather than read back from the table: Execution Market's signer for its
    /// operator on the nine networks where it signs its own orders, and nobody
    /// anywhere else -- not the second operator of Base, SKALE, Robinhood
    /// Chain, Arc testnet nor any testnet. A change to the table is a change to
    /// this test.
    #[test]
    fn the_declared_lifecycle_signers_are_these() {
        let em = EXECUTION_MARKET_LIFECYCLE_SIGNER;
        let expected: [(Network, Address); 9] = [
            (
                Network::Base,
                address!("271f9fa7f8907aCf178CCFB470076D9129D8F0Eb"),
            ),
            (
                Network::Ethereum,
                address!("69B67962ffb7c5C7078ff348a87DF604dfA8001b"),
            ),
            (
                Network::Polygon,
                address!("B87F1ECC85f074e50df3DD16A1F40e4e1EC4102e"),
            ),
            (
                Network::Arbitrum,
                address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e"),
            ),
            (
                Network::Celo,
                address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e"),
            ),
            (
                Network::Avalanche,
                address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e"),
            ),
            (
                Network::Optimism,
                address!("C2377a9Db1de2520BD6b2756eD012f4E82F7938e"),
            ),
            (
                Network::Monad,
                address!("9620Dbe2BB549E1d080Dc8e7982623A9e1Df8cC3"),
            ),
            (
                Network::Arc,
                address!("0258472A1410Ac3Ad720f1BC83f22B3c0af1Fd9D"),
            ),
        ];
        for &network in ESCROW_NETWORKS {
            let map = OperatorAddresses::for_network(network)
                .unwrap()
                .lifecycle_signer_map();
            match expected.iter().find(|(n, _)| *n == network) {
                Some((_, operator)) => {
                    assert_eq!(map, BTreeMap::from([(*operator, em)]), "{network}")
                }
                None => assert!(map.is_empty(), "{network}: {map:?}"),
            }
        }
        for (network, _) in expected {
            assert!(ESCROW_NETWORKS.contains(&network), "{network}");
        }
    }

    /// The signer is the address Execution Market published, checksum and
    /// all: a transcription error in it would fail here rather than declare a
    /// key nobody holds.
    #[test]
    fn execution_markets_signer_is_the_checksummed_address_it_published() {
        let published = "0x59E44Faac5c56E5e31602A45262f1EB5Df193b3e";
        assert_eq!(
            Address::parse_checksummed(published, None).unwrap(),
            EXECUTION_MARKET_LIFECYCLE_SIGNER
        );
        assert_eq!(
            EXECUTION_MARKET_LIFECYCLE_SIGNER.to_checksum(None),
            published
        );
    }

    /// The table check, and the map, against the rows it exists to refuse.
    #[test]
    fn a_lifecycle_signer_row_for_a_foreign_unknown_or_repeated_operator_grants_nothing() {
        let signer = Address::repeat_byte(0xd1);
        let other = Address::repeat_byte(0xe2);
        let base = OperatorAddresses::for_network(Network::Base).unwrap();
        let a = base.payment_operators[0];
        let b = base.payment_operators[1];
        let with = |rows: Vec<LifecycleSigner>| OperatorAddresses {
            lifecycle_enforced: vec![],
            lifecycle_signers: rows,
            ..base.clone()
        };
        let row = |operator, signer| LifecycleSigner { operator, signer };

        let valid = with(vec![row(a, signer)]);
        assert!(lifecycle_table_faults(&valid).is_empty());
        assert_eq!(valid.lifecycle_signer(a), Some(signer));
        assert_eq!(valid.lifecycle_signer(b), None);

        // Ethereum's operator, declared under Base.
        let ethereum = OperatorAddresses::for_network(Network::Ethereum)
            .unwrap()
            .payment_operators[0];
        // An operator no network declares.
        let unknown = address!("00000000000000000000000000000000000000aa");
        for bad in [
            vec![row(ethereum, signer)],
            vec![row(unknown, signer)],
            vec![row(a, Address::ZERO)],
            vec![row(a, signer), row(a, other)],
        ] {
            let table = with(bad.clone());
            assert!(!lifecycle_table_faults(&table).is_empty(), "{bad:?}");
            assert!(table.lifecycle_signer_map().is_empty(), "{bad:?}");
            for r in &bad {
                assert_eq!(table.lifecycle_signer(r.operator), None, "{bad:?}");
            }
        }

        // The same operator address on two networks: a row on one says
        // nothing about the other.
        let arbitrum = OperatorAddresses::for_network(Network::Arbitrum).unwrap();
        let celo = OperatorAddresses {
            lifecycle_enforced: vec![],
            lifecycle_signers: vec![],
            ..OperatorAddresses::for_network(Network::Celo).unwrap()
        };
        assert_eq!(arbitrum.payment_operators, celo.payment_operators);
        let shared = arbitrum.payment_operators[0];
        let declared = OperatorAddresses {
            lifecycle_enforced: vec![],
            lifecycle_signers: vec![row(shared, signer)],
            ..arbitrum
        };
        assert_eq!(declared.lifecycle_signer(shared), Some(signer));
        assert_eq!(celo.lifecycle_signer(shared), None);
    }

    #[test]
    fn test_unsupported_network_returns_none() {
        assert!(escrow_for_network(Network::Solana).is_none());
        assert!(factory_for_network(Network::Solana).is_none());
        assert!(OperatorAddresses::for_network(Network::Solana).is_none());
    }
}
