//! ERC-8004 Trustless Agents Integration Module
//!
//! This module implements support for the ERC-8004 "Trustless Agents" standard,
//! enabling AI agent identity, reputation, and validation across multiple networks.
//!
//! # Overview
//!
//! ERC-8004 defines three on-chain registries:
//! - **Identity Registry**: ERC-721 based agent handles with metadata URIs
//! - **Reputation Registry**: Standardized feedback posting and aggregation
//! - **Validation Registry**: Hooks for independent validator checks
//!
//! # Supported Networks
//!
//! ## EVM Mainnets
//! - Ethereum Mainnet
//! - Base Mainnet
//! - Polygon Mainnet
//! - Arbitrum One
//! - Optimism Mainnet
//! - Celo Mainnet
//! - BSC (BNB Smart Chain)
//! - Monad Mainnet
//! - Avalanche C-Chain
//! - Scroll
//! - SKALE Base Mainnet (gasless L3)
//! - Arc Mainnet (Circle; gas is paid in USDC)
//! - Robinhood Chain (Arbitrum Orbit; gas is paid in ETH)
//!
//! ## EVM Testnets
//! - Base Sepolia
//! - Polygon Amoy
//! - Arbitrum Sepolia
//! - Optimism Sepolia
//! - Celo Sepolia
//! - Avalanche Fuji
//! - SKALE Base Sepolia
//! - Arc Testnet
//! - Robinhood Chain Testnet
//!
//! ## Solana (QuantuLabs 8004-solana + ATOM Engine)
//! - Solana Mainnet
//! - Solana Devnet
//!
//! # x402 Integration
//!
//! The `8004-reputation` extension enables:
//! 1. **ProofOfPayment**: Settlement responses include cryptographic proof
//! 2. **Feedback Endpoint**: POST /feedback to submit reputation on-chain
//! 3. **Reputation Query**: GET /reputation/:agentId to read reputation
//! 4. **Identity Query**: GET /identity/:agentId to read agent info
//!
//! # Reference
//!
//! - ERC-8004 Specification: <https://eips.ethereum.org/EIPS/eip-8004>
//! - Official Contracts: <https://github.com/erc-8004/erc-8004-contracts>
//! - x402 Extension: `8004-reputation`

mod abi;
pub mod agent_uri;
pub mod daily_cap;
pub mod max_gas;
pub mod proof;
pub mod register_jobs;
pub mod relay;
pub mod relay_v4;
pub mod retire;
pub mod solana;
pub mod solana_mint;
pub mod summary;
mod types;

pub use abi::*;
pub use types::*;

use crate::network::Network;
use alloy::primitives::Address;

/// x402 extension identifier for ERC-8004 reputation
pub const EXTENSION_ID: &str = "8004-reputation";

// ============================================================================
// Contract Addresses by Network
// ============================================================================

/// ERC-8004 contract addresses for a specific network
#[derive(Debug, Clone, Copy)]
pub struct Erc8004Contracts {
    pub identity_registry: Address,
    pub reputation_registry: Address,
    pub validation_registry: Option<Address>,
}

/// Mainnet ValidationRegistry proxy, deployed after the identity/reputation pair.
///
/// Verified live via `eth_getCode` on Ethereum, Base, Polygon, Arbitrum, Optimism,
/// Celo, BSC, Monad, Avalanche and Scroll (2026-08-21), on Arc (2026-09-22) and
/// on Robinhood Chain (2026-11-04). SKALE Base has no code at this address, so it
/// stays `None` there.
const MAINNET_VALIDATION_REGISTRY: Address =
    alloy::primitives::address!("8004Cc8439f36fd5F9F049D9fF86523Df6dAAB58");

// Ethereum Mainnet - Official deployment (January 29, 2026)
pub const ETHEREUM_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Ethereum Sepolia - Official testnet deployment
pub const ETHEREUM_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// ============================================================================
// Mainnet Contracts - All use CREATE2 deterministic addresses
// ============================================================================

// Base Mainnet - Official deployment (February 4, 2026)
pub const BASE_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Polygon Mainnet - Official deployment (February 2026)
pub const POLYGON_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Arbitrum One Mainnet - Official deployment (February 2026)
pub const ARBITRUM_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Optimism Mainnet - Official deployment (February 9, 2026)
pub const OPTIMISM_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Celo Mainnet - Official deployment (February 2026)
pub const CELO_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// BSC (BNB Smart Chain) Mainnet - Official deployment (February 2026)
pub const BSC_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Monad Mainnet - Official deployment (February 2026)
pub const MONAD_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Avalanche C-Chain Mainnet - Official deployment (February 2026)
pub const AVALANCHE_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Scroll Mainnet - Official deployment (chain 534352)
// Proxy implementations verified identical to Base/Arbitrum/Avalanche (2026-08-21).
pub const SCROLL_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// SKALE Base Mainnet - Official deployment (CREATE2 deterministic)
// Gasless L3 on Base - zero gas cost for reputation operations
pub const SKALE_BASE_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: None,
};

// Arc Mainnet (Circle, chain 5042) - the canonical registries; gas is paid in USDC.
// Read on 2026-09-22 against rpc.mainnet.arc.io, the RPC the facilitator deploys:
// all three are 130-byte proxies whose EIP-1967 implementation is the one Base
// runs, and getVersion() answers 2.0.0 on each.
pub const ARC_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// Robinhood Chain (Arbitrum Orbit, chain 4663) - the canonical registries; gas is
// paid in ETH. Writes take the path ERC-8004 writes take on every EIP-1559 chain
// (`send_call_estimated`, the wallet's default signer), on the provider and nonce
// manager that settle USDG there. Read on 2026-11-04
// against rpc.mainnet.chain.robinhood.com: all three are 130-byte proxies,
// getVersion() answers 2.0.0 on each, and the identity and reputation proxies
// point at the EIP-1967 implementations Base runs. The identity registry has the
// shape the owner lookup assumes on every other chain (totalSupply() reverts, not
// ERC721Enumerable) and Multicall3 is deployed.
pub const ROBINHOOD_MAINNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432"),
    reputation_registry: alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63"),
    validation_registry: Some(MAINNET_VALIDATION_REGISTRY),
};

// ============================================================================
// Testnet Contracts - All use same testnet addresses
// ============================================================================

// Base Sepolia - Official testnet deployment
pub const BASE_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Polygon Amoy Testnet - Official testnet deployment
pub const POLYGON_AMOY_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Arbitrum Sepolia Testnet - Official testnet deployment
pub const ARBITRUM_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Optimism Sepolia Testnet - Official testnet deployment (February 9, 2026)
pub const OPTIMISM_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Celo Sepolia Testnet - Official testnet deployment
pub const CELO_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Avalanche Fuji Testnet - Official testnet deployment
pub const AVALANCHE_FUJI_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// SKALE Base Sepolia Testnet - Official testnet deployment (CREATE2 deterministic)
pub const SKALE_BASE_SEPOLIA_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: None,
};

// Arc Testnet (Circle, chain 5042002) - the canonical testnet registries.
// Read on 2026-09-22 against rpc.testnet.arc.io: 130-byte proxies whose EIP-1967
// implementation is the one Base Sepolia runs, getVersion() = 2.0.0, and the
// validation registry is deployed too.
pub const ARC_TESTNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

// Robinhood Chain Testnet (chain 46630) - the canonical testnet registries.
// Read on 2026-11-04 against rpc.testnet.chain.robinhood.com: 130-byte proxies,
// getVersion() = 2.0.0, identity and reputation on the implementations Base
// Sepolia runs, and the validation registry is deployed too.
pub const ROBINHOOD_TESTNET_CONTRACTS: Erc8004Contracts = Erc8004Contracts {
    identity_registry: alloy::primitives::address!("8004A818BFB912233c491871b3d84c89A494BD9e"),
    reputation_registry: alloy::primitives::address!("8004B663056A597Dffe9eCcC1965A193B7388713"),
    validation_registry: Some(alloy::primitives::address!(
        "8004Cb1BF31DAf7788923b405b754f57acEB4272"
    )),
};

/// Get ERC-8004 contract addresses for a network
pub fn get_contracts(network: &Network) -> Option<Erc8004Contracts> {
    match network {
        // Mainnets
        Network::Ethereum => Some(ETHEREUM_MAINNET_CONTRACTS),
        Network::Base => Some(BASE_MAINNET_CONTRACTS),
        Network::Polygon => Some(POLYGON_MAINNET_CONTRACTS),
        Network::Arbitrum => Some(ARBITRUM_MAINNET_CONTRACTS),
        Network::Optimism => Some(OPTIMISM_MAINNET_CONTRACTS),
        Network::Celo => Some(CELO_MAINNET_CONTRACTS),
        Network::Bsc => Some(BSC_MAINNET_CONTRACTS),
        Network::Monad => Some(MONAD_MAINNET_CONTRACTS),
        Network::Avalanche => Some(AVALANCHE_MAINNET_CONTRACTS),
        Network::Scroll => Some(SCROLL_MAINNET_CONTRACTS),
        Network::SkaleBase => Some(SKALE_BASE_MAINNET_CONTRACTS),
        Network::Arc => Some(ARC_MAINNET_CONTRACTS),
        Network::Robinhood => Some(ROBINHOOD_MAINNET_CONTRACTS),
        // Testnets. Not Ethereum Sepolia: its registries are deployed, but
        // production configures no RPC for it, so every call there failed.
        Network::BaseSepolia => Some(BASE_SEPOLIA_CONTRACTS),
        Network::PolygonAmoy => Some(POLYGON_AMOY_CONTRACTS),
        Network::ArbitrumSepolia => Some(ARBITRUM_SEPOLIA_CONTRACTS),
        Network::OptimismSepolia => Some(OPTIMISM_SEPOLIA_CONTRACTS),
        Network::CeloSepolia => Some(CELO_SEPOLIA_CONTRACTS),
        Network::AvalancheFuji => Some(AVALANCHE_FUJI_CONTRACTS),
        Network::SkaleBaseSepolia => Some(SKALE_BASE_SEPOLIA_CONTRACTS),
        Network::ArcTestnet => Some(ARC_TESTNET_CONTRACTS),
        Network::RobinhoodTestnet => Some(ROBINHOOD_TESTNET_CONTRACTS),
        _ => None,
    }
}

/// Check if ERC-8004 is supported on a network (EVM or Solana)
pub fn is_erc8004_supported(network: &Network) -> bool {
    get_contracts(network).is_some() || solana::is_solana_erc8004_supported(network)
}

/// Get list of all networks with ERC-8004 support
pub fn supported_networks() -> Vec<Network> {
    vec![
        // EVM Mainnets
        Network::Ethereum,
        Network::Base,
        Network::Polygon,
        Network::Arbitrum,
        Network::Optimism,
        Network::Celo,
        Network::Bsc,
        Network::Monad,
        Network::Avalanche,
        Network::Scroll,
        Network::SkaleBase,
        Network::Arc,
        Network::Robinhood,
        // EVM Testnets
        Network::BaseSepolia,
        Network::PolygonAmoy,
        Network::ArbitrumSepolia,
        Network::OptimismSepolia,
        Network::CeloSepolia,
        Network::AvalancheFuji,
        Network::SkaleBaseSepolia,
        Network::ArcTestnet,
        Network::RobinhoodTestnet,
        // Solana (QuantuLabs 8004-solana + ATOM Engine)
        Network::Solana,
        Network::SolanaDevnet,
    ]
}

/// Get list of supported network names for API responses.
/// Derived from `supported_networks()` to avoid name mismatches.
pub fn supported_network_names() -> Vec<String> {
    supported_networks().iter().map(|n| n.to_string()).collect()
}

// ============================================================================
// Legacy compatibility - Global config (deprecated)
// ============================================================================

use once_cell::sync::Lazy;
use std::str::FromStr;

/// Placeholder address used when contracts are not configured
const PLACEHOLDER_ADDRESS: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000000");

/// Legacy global configuration (deprecated - use get_contracts() instead)
pub struct Erc8004Config {
    pub identity_registry: Address,
    pub reputation_registry: Address,
    pub validation_registry: Address,
    pub is_configured: bool,
}

impl Erc8004Config {
    fn from_env() -> Self {
        // Try environment variables first (for custom deployments)
        let identity_registry = std::env::var("ERC8004_IDENTITY_REGISTRY")
            .ok()
            .and_then(|s| Address::from_str(&s).ok())
            .unwrap_or(ETHEREUM_MAINNET_CONTRACTS.identity_registry);

        let reputation_registry = std::env::var("ERC8004_REPUTATION_REGISTRY")
            .ok()
            .and_then(|s| Address::from_str(&s).ok())
            .unwrap_or(ETHEREUM_MAINNET_CONTRACTS.reputation_registry);

        let validation_registry = std::env::var("ERC8004_VALIDATION_REGISTRY")
            .ok()
            .and_then(|s| Address::from_str(&s).ok())
            .unwrap_or(PLACEHOLDER_ADDRESS);

        let is_configured = reputation_registry != PLACEHOLDER_ADDRESS;

        if is_configured {
            tracing::info!(
                identity = %identity_registry,
                reputation = %reputation_registry,
                validation = %validation_registry,
                "ERC-8004 contracts configured"
            );
        }

        Self {
            identity_registry,
            reputation_registry,
            validation_registry,
            is_configured,
        }
    }
}

/// Global configuration (legacy - use get_contracts() for multi-network)
pub static ERC8004_CONFIG: Lazy<Erc8004Config> = Lazy::new(Erc8004Config::from_env);

/// Get the Identity Registry address for legacy code
#[deprecated(note = "Use get_contracts(network) instead")]
pub fn identity_registry_address() -> Address {
    ERC8004_CONFIG.identity_registry
}

/// Get the Reputation Registry address for legacy code
pub fn reputation_registry_address() -> Address {
    ERC8004_CONFIG.reputation_registry
}

/// Get the Validation Registry address for legacy code
#[deprecated(note = "Use get_contracts(network) instead")]
pub fn validation_registry_address() -> Address {
    ERC8004_CONFIG.validation_registry
}

/// Check if ERC-8004 is configured (legacy)
pub fn is_configured() -> bool {
    ERC8004_CONFIG.is_configured
}

// Keep old constants for backward compatibility
pub const IDENTITY_REGISTRY_ADDRESS: Address =
    alloy::primitives::address!("8004A169FB4a3325136EB29fA0ceB6D2e539a432");
pub const REPUTATION_REGISTRY_ADDRESS: Address =
    alloy::primitives::address!("8004BAa17C55a88189AE136b182e5fdA19dE9b63");
pub const VALIDATION_REGISTRY_ADDRESS: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000000");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ethereum_mainnet_supported() {
        assert!(is_erc8004_supported(&Network::Ethereum));
        let contracts = get_contracts(&Network::Ethereum).unwrap();
        assert_eq!(
            contracts.identity_registry,
            ETHEREUM_MAINNET_CONTRACTS.identity_registry
        );
    }

    /// Ethereum Sepolia is not served: production has no RPC for it, so the
    /// handlers refuse it as an unsupported network instead of failing.
    #[test]
    fn ethereum_sepolia_is_not_served() {
        assert!(!is_erc8004_supported(&Network::EthereumSepolia));
        assert!(get_contracts(&Network::EthereumSepolia).is_none());
        assert!(!supported_networks().contains(&Network::EthereumSepolia));
    }

    #[test]
    fn test_base_mainnet_supported() {
        assert!(is_erc8004_supported(&Network::Base));
        let contracts = get_contracts(&Network::Base).unwrap();
        // Same addresses as Ethereum (CREATE2 deterministic deployment)
        assert_eq!(
            contracts.identity_registry,
            ETHEREUM_MAINNET_CONTRACTS.identity_registry
        );
        assert_eq!(
            contracts.reputation_registry,
            ETHEREUM_MAINNET_CONTRACTS.reputation_registry
        );
    }

    #[test]
    fn scroll_uses_the_canonical_registries_and_has_a_validation_registry() {
        assert!(is_erc8004_supported(&Network::Scroll));
        let contracts = get_contracts(&Network::Scroll).unwrap();
        assert_eq!(
            contracts.identity_registry,
            ETHEREUM_MAINNET_CONTRACTS.identity_registry
        );
        assert_eq!(
            contracts.reputation_registry,
            ETHEREUM_MAINNET_CONTRACTS.reputation_registry
        );
        // Verified live on chain 534352 via two independent RPCs; SKALE Base is the
        // only mainnet without it, so a blanket None here would be wrong.
        assert_eq!(
            contracts.validation_registry,
            Some(MAINNET_VALIDATION_REGISTRY)
        );
    }

    /// Arc runs the canonical registries on both networks, all three of them.
    ///
    /// Each address was read with `eth_getCode` against the RPC the facilitator
    /// deploys for that network (2026-09-22): a proxy whose implementation is
    /// the one Base and Base Sepolia run. Unlike SKALE Base, the validation
    /// registry exists on both, so neither side may be `None`.
    #[test]
    fn arc_uses_the_canonical_registries_on_both_networks() {
        for (network, canonical) in [
            (Network::Arc, ETHEREUM_MAINNET_CONTRACTS),
            (Network::ArcTestnet, ETHEREUM_SEPOLIA_CONTRACTS),
        ] {
            assert!(is_erc8004_supported(&network), "{network} must be served");
            let contracts = get_contracts(&network).unwrap();
            assert_eq!(contracts.identity_registry, canonical.identity_registry);
            assert_eq!(contracts.reputation_registry, canonical.reputation_registry);
            assert!(contracts.validation_registry.is_some());
            assert_eq!(contracts.validation_registry, canonical.validation_registry);
        }
    }

    /// Robinhood Chain runs the canonical registries on both networks, all
    /// three of them, served under its v1 name.
    ///
    /// Each address was read with `eth_getCode` against the chain's public RPC
    /// (2026-11-04): a proxy whose identity and reputation implementations are
    /// the ones Base and Base Sepolia run. The validation registry exists on
    /// both, so neither side may be `None`.
    #[test]
    fn robinhood_uses_the_canonical_registries_on_both_networks() {
        for (network, canonical, name) in [
            (Network::Robinhood, ETHEREUM_MAINNET_CONTRACTS, "robinhood"),
            (
                Network::RobinhoodTestnet,
                ETHEREUM_SEPOLIA_CONTRACTS,
                "robinhood-testnet",
            ),
        ] {
            assert!(is_erc8004_supported(&network), "{network} must be served");
            let contracts = get_contracts(&network).unwrap();
            assert_eq!(contracts.identity_registry, canonical.identity_registry);
            assert_eq!(contracts.reputation_registry, canonical.reputation_registry);
            assert!(contracts.validation_registry.is_some());
            assert_eq!(contracts.validation_registry, canonical.validation_registry);
            assert!(supported_networks().contains(&network));
            assert!(supported_network_names().contains(&name.to_string()));
            // What the routes parse: the path segment through `FromStr`, a
            // request body through serde. Neither takes a CAIP-2 id.
            assert_eq!(name.parse::<Network>().unwrap(), network);
            assert_eq!(
                serde_json::from_value::<Network>(serde_json::json!(name)).unwrap(),
                network
            );
        }
    }

    #[test]
    fn test_all_mainnets_use_deterministic_addresses() {
        let mainnet_networks = vec![
            Network::Ethereum,
            Network::Base,
            Network::Polygon,
            Network::Arbitrum,
            Network::Optimism,
            Network::Celo,
            Network::Bsc,
            Network::Monad,
            Network::Avalanche,
            Network::Scroll,
            Network::SkaleBase,
            Network::Arc,
            Network::Robinhood,
        ];

        for network in mainnet_networks {
            assert!(
                is_erc8004_supported(&network),
                "Network {:?} should be supported",
                network
            );
            let contracts = get_contracts(&network).unwrap();
            assert_eq!(
                contracts.identity_registry, ETHEREUM_MAINNET_CONTRACTS.identity_registry,
                "Network {:?} should use deterministic identity address",
                network
            );
            assert_eq!(
                contracts.reputation_registry, ETHEREUM_MAINNET_CONTRACTS.reputation_registry,
                "Network {:?} should use deterministic reputation address",
                network
            );
        }
    }

    #[test]
    fn test_all_testnets_use_testnet_addresses() {
        let testnet_networks = vec![
            Network::BaseSepolia,
            Network::PolygonAmoy,
            Network::ArbitrumSepolia,
            Network::OptimismSepolia,
            Network::CeloSepolia,
            Network::AvalancheFuji,
            Network::SkaleBaseSepolia,
            Network::ArcTestnet,
            Network::RobinhoodTestnet,
        ];

        for network in testnet_networks {
            assert!(
                is_erc8004_supported(&network),
                "Network {:?} should be supported",
                network
            );
            let contracts = get_contracts(&network).unwrap();
            assert_eq!(
                contracts.identity_registry, ETHEREUM_SEPOLIA_CONTRACTS.identity_registry,
                "Network {:?} should use testnet identity address",
                network
            );
            if network != Network::SkaleBaseSepolia {
                assert!(
                    contracts.validation_registry.is_some(),
                    "Network {:?} should have validation registry",
                    network
                );
            }
        }
    }

    #[test]
    fn test_unsupported_network() {
        assert!(!is_erc8004_supported(&Network::HyperEvm));
        assert!(get_contracts(&Network::HyperEvm).is_none());
    }

    /// The count that `src/openapi.rs` states in prose, pinned here.
    ///
    /// That prose said "18 networks (10 mainnets + 8 testnets)" in four places
    /// while the real set was 20 -- it counted only the EVM half and dropped
    /// Solana. A number written in a doc string ages silently; this test is what
    /// makes it fail loudly instead. If it breaks, update `supported_networks()`
    /// AND the strings in `src/openapi.rs`, which
    /// `the_erc8004_prose_names_every_supported_network` checks there.
    #[test]
    fn the_supported_network_count_matches_what_openapi_advertises() {
        let networks = supported_networks();
        assert_eq!(networks.len(), 24, "openapi.rs advertises 24 networks");

        let solana = networks
            .iter()
            .filter(|n| matches!(n, Network::Solana | Network::SolanaDevnet))
            .count();
        assert_eq!(solana, 2, "Solana mainnet + devnet are part of the count");
        assert_eq!(networks.len() - solana, 22, "22 EVM networks");
    }

    /// Every network, by name, and nothing else.
    ///
    /// This test never ran until 2.37.0: its `#[test]` had been duplicated onto
    /// the test above, and it went on asserting 20 while the list held 21.
    /// Twenty-four distinct `contains` plus a length of 24 pin the exact set.
    #[test]
    fn test_supported_networks_list() {
        let networks = supported_networks();
        // EVM Mainnets
        assert!(networks.contains(&Network::Ethereum));
        assert!(networks.contains(&Network::Base));
        assert!(networks.contains(&Network::Polygon));
        assert!(networks.contains(&Network::Arbitrum));
        assert!(networks.contains(&Network::Optimism));
        assert!(networks.contains(&Network::Celo));
        assert!(networks.contains(&Network::Bsc));
        assert!(networks.contains(&Network::Monad));
        assert!(networks.contains(&Network::Avalanche));
        assert!(networks.contains(&Network::Scroll));
        // EVM Testnets
        assert!(networks.contains(&Network::BaseSepolia));
        assert!(networks.contains(&Network::PolygonAmoy));
        assert!(networks.contains(&Network::ArbitrumSepolia));
        assert!(networks.contains(&Network::OptimismSepolia));
        assert!(networks.contains(&Network::CeloSepolia));
        assert!(networks.contains(&Network::AvalancheFuji));
        // Solana
        assert!(networks.contains(&Network::Solana));
        assert!(networks.contains(&Network::SolanaDevnet));
        // SKALE
        assert!(networks.contains(&Network::SkaleBase));
        assert!(networks.contains(&Network::SkaleBaseSepolia));
        // Arc
        assert!(networks.contains(&Network::Arc));
        assert!(networks.contains(&Network::ArcTestnet));
        // Robinhood Chain
        assert!(networks.contains(&Network::Robinhood));
        assert!(networks.contains(&Network::RobinhoodTestnet));
        // Total count: 16 EVM + 2 SKALE + 2 Arc + 2 Robinhood + 2 Solana = 24
        assert_eq!(networks.len(), 24);
    }

    #[test]
    fn test_supported_network_names() {
        let names = supported_network_names();
        // EVM names must match Network::Display (what serde/FromStr accept)
        assert!(names.contains(&"ethereum".to_string()));
        assert!(names.contains(&"base".to_string())); // NOT "base-mainnet"
        assert!(names.contains(&"polygon".to_string()));
        assert!(names.contains(&"arbitrum".to_string()));
        assert!(names.contains(&"optimism".to_string()));
        assert!(names.contains(&"celo".to_string()));
        assert!(names.contains(&"bsc".to_string()));
        assert!(names.contains(&"monad".to_string()));
        assert!(names.contains(&"avalanche".to_string()));
        assert!(names.contains(&"scroll".to_string()));
        assert!(!names.contains(&"ethereum-sepolia".to_string()));
        assert!(names.contains(&"base-sepolia".to_string()));
        assert!(names.contains(&"polygon-amoy".to_string()));
        assert!(names.contains(&"arbitrum-sepolia".to_string()));
        assert!(names.contains(&"optimism-sepolia".to_string()));
        assert!(names.contains(&"celo-sepolia".to_string()));
        assert!(names.contains(&"avalanche-fuji".to_string()));
        // Solana names
        assert!(names.contains(&"solana".to_string()));
        assert!(names.contains(&"solana-devnet".to_string()));
        // SKALE names
        assert!(names.contains(&"skale-base".to_string()));
        assert!(names.contains(&"skale-base-sepolia".to_string()));
        // Arc names
        assert!(names.contains(&"arc".to_string()));
        assert!(names.contains(&"arc-testnet".to_string()));
        // Robinhood Chain names
        assert!(names.contains(&"robinhood".to_string()));
        assert!(names.contains(&"robinhood-testnet".to_string()));
        assert_eq!(names.len(), 24);
    }

    /// Every ERC-8004 count and network list typed by hand in a published
    /// document states what `supported_networks()` serves.
    ///
    /// Adding Robinhood Chain moved them in seven files: the landing (markup
    /// and both dictionaries), `/erc8004`, `llms.txt`, `skill.md`, `auth.md`
    /// and the two agent cards. Until 2.56.0 only the landing's title and
    /// stat card were checked (`scripts/verify_landing_canonical.py`), so the
    /// rest could keep a stale number, as the `/docs` prose once did.
    #[test]
    fn every_published_erc8004_count_and_list_is_the_served_one() {
        use std::collections::BTreeSet;

        // Whitespace collapsed: a wrapped line or a CRLF checkout must not
        // split the sentence being looked for.
        fn flat(text: &str) -> String {
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        }

        let networks = supported_networks();
        let total = networks.len();
        let mainnets: BTreeSet<String> = networks
            .iter()
            .filter(|n| n.is_mainnet())
            .map(|n| n.to_string())
            .collect();
        let m = mainnets.len();
        let testnets = total - m;

        let raw_landing = include_str!("../../static/index.html");
        let landing = flat(raw_landing);
        let page = flat(include_str!("../../static/erc8004.html"));
        let llms = flat(include_str!("../../static/llms.txt"));
        let skill = flat(include_str!("../../static/skill.md"));
        let auth = flat(include_str!("../../static/auth.md"));
        let card = flat(include_str!("../../static/.well-known/agent-card.json"));
        let legacy_card = flat(include_str!("../../static/.well-known/agent.json"));

        // (document, its text, the sentence, how many times the document states it)
        let stated = [
            (
                "llms.txt",
                &llms,
                format!("live on {m} mainnets and {total} networks in total"),
                1,
            ),
            (
                "skill.md",
                &skill,
                format!("Live on {m} mainnets, {total} networks in total"),
                1,
            ),
            (
                "auth.md",
                &auth,
                format!("live on {m} mainnets ({total} networks counting testnets)"),
                1,
            ),
            (
                "agent-card.json",
                &card,
                format!("on {m} mainnets ({total} networks including testnets)"),
                1,
            ),
            (
                "agent.json",
                &legacy_card,
                format!("on {m} mainnets ({total} networks including testnets)"),
                1,
            ),
            // The markup and `en`, then `es`.
            (
                "index.html",
                &landing,
                format!("validation registries across {total} networks"),
                2,
            ),
            (
                "index.html",
                &landing,
                format!("en {total} redes (EVM + Solana)"),
                1,
            ),
            // The markup, `en` and `es`.
            ("index.html", &landing, format!("+ {testnets} testnets."), 3),
            ("index.html", &landing, format!("{total} networks: "), 2),
            ("index.html", &landing, format!("{total} redes: "), 1),
            ("erc8004.html", &page, format!("{total} networks: "), 2),
            ("erc8004.html", &page, format!("{total} redes: "), 1),
        ];
        for (document, text, sentence, times) in &stated {
            assert_eq!(
                text.matches(sentence.as_str()).count(),
                *times,
                "{document} must state `{sentence}` {times} time(s): ERC-8004 is served on \
                 {m} mainnets, {total} networks"
            );
        }

        // The `erc8004Note` lists, in the markup and both dictionaries of each
        // page: one short name per mainnet (SKALE Base is written `skale`).
        let short: BTreeSet<String> = mainnets
            .iter()
            .map(|name| name.split('-').next().unwrap_or(name.as_str()).to_string())
            .collect();
        for (document, text) in [("index.html", &landing), ("erc8004.html", &page)] {
            let mut lists = 0;
            for opener in [format!("{total} networks: "), format!("{total} redes: ")] {
                for (at, _) in text.match_indices(opener.as_str()) {
                    let rest = &text[at + opener.len()..];
                    let end = rest
                        .find(" + testnets")
                        .expect("the list ends in `+ testnets`");
                    let named: BTreeSet<String> =
                        rest[..end].split(", ").map(str::to_string).collect();
                    assert_eq!(
                        named,
                        short,
                        "{document} lists other mainnets than ERC-8004 serves: {}",
                        &rest[..end]
                    );
                    lists += 1;
                }
            }
            assert_eq!(lists, 3, "{document}: the markup, `en` and `es`");
        }

        // The landing's grid shows one card per mainnet, named by its id.
        let grid = raw_landing
            .split("data-i18n=\"erc8004.networksTitle\"")
            .nth(1)
            .and_then(|rest| rest.split("data-i18n=\"erc8004.create2Note\"").next())
            .expect("the landing carries the ERC-8004 network grid");
        let cards: BTreeSet<String> = grid
            .split("data-net-icon=\"")
            .skip(1)
            .map(|rest| rest[..rest.find('"').expect("terminated")].to_string())
            .collect();
        assert_eq!(cards, mainnets, "the landing's ERC-8004 network grid");
    }

    #[test]
    fn test_solana_erc8004_supported() {
        assert!(is_erc8004_supported(&Network::Solana));
        assert!(is_erc8004_supported(&Network::SolanaDevnet));
    }
}
