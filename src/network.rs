//! Network definitions and known token deployments.
//!
//! This module defines supported networks and their chain IDs,
//! and provides statically known USDC deployments per network.

use crate::types::{MixedAddress, TokenAsset, TokenDeployment, TokenDeploymentEip712, TokenType};
use alloy::primitives::address;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use solana_sdk::pubkey::Pubkey;
use std::borrow::Borrow;
use std::fmt::{Display, Formatter};
use std::ops::Deref;
use std::str::FromStr;

/// Supported Ethereum-compatible networks.
///
/// Used to differentiate between testnet and mainnet environments for the x402 protocol.
#[derive(Debug, Hash, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Network {
    /// Base Sepolia testnet (chain ID 84532).
    #[serde(rename = "base-sepolia")]
    BaseSepolia,
    /// Base mainnet (chain ID 8453).
    #[serde(rename = "base")]
    Base,
    /// XDC mainnet (chain ID 50).
    #[serde(rename = "xdc")]
    XdcMainnet,
    /// Avalanche Fuji testnet (chain ID 43113)
    #[serde(rename = "avalanche-fuji")]
    AvalancheFuji,
    /// Avalanche Mainnet (chain ID 43114)
    #[serde(rename = "avalanche")]
    Avalanche,
    /// Solana Mainnet - Live production environment for deployed applications
    #[serde(rename = "solana")]
    Solana,
    /// Solana Devnet - Testing with public accessibility for developers experimenting with their applications
    #[serde(rename = "solana-devnet")]
    SolanaDevnet,
    /// Polygon Amoy testnet (chain ID 80002).
    #[serde(rename = "polygon-amoy")]
    PolygonAmoy,
    /// Polygon mainnet (chain ID 137).
    #[serde(rename = "polygon")]
    Polygon,
    /// Optimism mainnet (chain ID 10).
    #[serde(rename = "optimism")]
    Optimism,
    /// Optimism Sepolia testnet (chain ID 11155420).
    #[serde(rename = "optimism-sepolia")]
    OptimismSepolia,
    /// Celo mainnet (chain ID 42220).
    #[serde(rename = "celo")]
    Celo,
    /// Celo Sepolia testnet (chain ID 11142220). Not Alfajores (44787), the
    /// testnet it replaced -- see [`RETIRED_NETWORK_IDS`].
    #[serde(rename = "celo-sepolia")]
    CeloSepolia,
    /// HyperEVM mainnet (chain ID 999).
    #[serde(rename = "hyperevm")]
    HyperEvm,
    /// HyperEVM testnet (chain ID 998). Not 333, which is registered to
    /// EthStorage Mainnet -- see [`RETIRED_NETWORK_IDS`] for why that id gets
    /// no refusal of its own.
    #[serde(rename = "hyperevm-testnet")]
    HyperEvmTestnet,
    /// Sei mainnet (chain ID 1329).
    #[serde(rename = "sei")]
    Sei,
    /// Sei testnet (chain ID 1328).
    #[serde(rename = "sei-testnet")]
    SeiTestnet,
    /// Ethereum mainnet (chain ID 1).
    #[serde(rename = "ethereum")]
    Ethereum,
    /// Ethereum Sepolia testnet (chain ID 11155111).
    #[serde(rename = "ethereum-sepolia")]
    EthereumSepolia,
    /// Arbitrum One mainnet (chain ID 42161).
    #[serde(rename = "arbitrum")]
    Arbitrum,
    /// Arbitrum Sepolia testnet (chain ID 421614).
    #[serde(rename = "arbitrum-sepolia")]
    ArbitrumSepolia,
    /// Unichain mainnet (chain ID 130).
    #[serde(rename = "unichain")]
    Unichain,
    /// Unichain Sepolia testnet (chain ID 1301).
    #[serde(rename = "unichain-sepolia")]
    UnichainSepolia,
    /// Monad mainnet (chain ID 143).
    #[serde(rename = "monad")]
    Monad,
    /// BSC (BNB Smart Chain) mainnet (chain ID 56).
    #[serde(rename = "bsc")]
    Bsc,
    /// NEAR Protocol mainnet.
    #[serde(rename = "near")]
    Near,
    /// NEAR Protocol testnet.
    #[serde(rename = "near-testnet")]
    NearTestnet,
    /// Stellar mainnet.
    #[serde(rename = "stellar")]
    Stellar,
    /// Stellar testnet.
    #[serde(rename = "stellar-testnet")]
    StellarTestnet,
    /// XRP Ledger mainnet (native XRPL family; NOT the EVM `xrpl-evm` chain).
    #[cfg(feature = "xrpl")]
    #[serde(rename = "xrpl")]
    Xrpl,
    #[cfg(feature = "hedera")]
    #[serde(rename = "hedera:mainnet", alias = "hedera")]
    Hedera,
    #[cfg(feature = "hedera")]
    #[serde(rename = "hedera:testnet", alias = "hedera-testnet")]
    HederaTestnet,
    /// XRP Ledger testnet (native XRPL family; NOT the EVM `xrpl-evm` chain).
    #[cfg(feature = "xrpl")]
    #[serde(rename = "xrpl-testnet")]
    XrplTestnet,
    /// Fogo mainnet (Solana Virtual Machine).
    #[serde(rename = "fogo")]
    Fogo,
    /// Fogo testnet (Solana Virtual Machine).
    #[serde(rename = "fogo-testnet")]
    FogoTestnet,
    /// Algorand mainnet.
    #[cfg(feature = "algorand")]
    #[serde(rename = "algorand")]
    Algorand,
    /// Algorand testnet.
    #[cfg(feature = "algorand")]
    #[serde(rename = "algorand-testnet")]
    AlgorandTestnet,
    /// Sui mainnet (uses sponsored transactions for gasless payments).
    #[cfg(feature = "sui")]
    #[serde(rename = "sui")]
    Sui,
    /// Sui testnet (uses sponsored transactions for gasless payments).
    #[cfg(feature = "sui")]
    #[serde(rename = "sui-testnet")]
    SuiTestnet,
    /// SKALE Base mainnet (chain ID 1187947933) - L3 on Base with gasless transactions.
    #[serde(rename = "skale-base")]
    SkaleBase,
    /// SKALE Base Sepolia testnet (chain ID 324705682) - L3 on Base Sepolia with gasless transactions.
    #[serde(rename = "skale-base-sepolia")]
    SkaleBaseSepolia,
    /// Scroll mainnet (chain ID 534352) - zkEVM L2 on Ethereum.
    #[serde(rename = "scroll")]
    Scroll,
    /// Robinhood Chain mainnet (chain ID 4663) - Arbitrum Orbit L2 on Ethereum.
    /// No native Circle USDC; settlement stablecoin is Paxos USDG.
    #[serde(rename = "robinhood")]
    Robinhood,
    /// Robinhood Chain testnet (chain ID 46630) - settles to Ethereum Sepolia.
    #[serde(rename = "robinhood-testnet")]
    RobinhoodTestnet,
    /// Arc mainnet by Circle (chain ID 5042). USDC pays gas at 18 decimals;
    /// payments use its ERC-20 interface at 6 decimals over the same balance.
    #[serde(rename = "arc")]
    Arc,
    /// Arc testnet by Circle (chain ID 5042002).
    ///
    /// USDC is the NATIVE gas token here, and it carries two precisions over
    /// ONE balance: 18 decimals natively, 6 through the ERC-20 interface, the
    /// second being `floor(native / 10^12)`. Measured 2026-09-16 at block
    /// 62,335,077: an account holding 13,489,266,029,671,387,940 wei reads
    /// 13,489,266 through `balanceOf`. Never add `eth_getBalance` and
    /// `balanceOf` as if they were separate funds.
    ///
    /// Mainnet is a separate network, with its own chain ID and signing domain.
    #[serde(rename = "arc-testnet")]
    ArcTestnet,
    /// HashKey Chain mainnet (chain ID 177), an OP Stack L2 on Ethereum whose
    /// gas token is HSK. Settles Bridged USDC (`USDC.e`) by EIP-3009.
    #[serde(rename = "hashkey")]
    HashKey,
    /// HashKey Chain testnet (chain ID 133). Gas is test HSK; the USDC here is
    /// a different contract from mainnet's, with a different EIP-712 name.
    #[serde(rename = "hashkey-testnet")]
    HashKeyTestnet,
}

impl Display for Network {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Network::BaseSepolia => write!(f, "base-sepolia"),
            Network::Base => write!(f, "base"),
            Network::XdcMainnet => write!(f, "xdc"),
            Network::AvalancheFuji => write!(f, "avalanche-fuji"),
            Network::Avalanche => write!(f, "avalanche"),
            Network::Solana => write!(f, "solana"),
            Network::SolanaDevnet => write!(f, "solana-devnet"),
            Network::PolygonAmoy => write!(f, "polygon-amoy"),
            Network::Polygon => write!(f, "polygon"),
            Network::Optimism => write!(f, "optimism"),
            Network::OptimismSepolia => write!(f, "optimism-sepolia"),
            Network::Celo => write!(f, "celo"),
            Network::CeloSepolia => write!(f, "celo-sepolia"),
            Network::HyperEvm => write!(f, "hyperevm"),
            Network::HyperEvmTestnet => write!(f, "hyperevm-testnet"),
            Network::Sei => write!(f, "sei"),
            Network::SeiTestnet => write!(f, "sei-testnet"),
            Network::Ethereum => write!(f, "ethereum"),
            Network::EthereumSepolia => write!(f, "ethereum-sepolia"),
            Network::Arbitrum => write!(f, "arbitrum"),
            Network::ArbitrumSepolia => write!(f, "arbitrum-sepolia"),
            Network::Unichain => write!(f, "unichain"),
            Network::UnichainSepolia => write!(f, "unichain-sepolia"),
            Network::Monad => write!(f, "monad"),
            Network::Bsc => write!(f, "bsc"),
            Network::Near => write!(f, "near"),
            Network::NearTestnet => write!(f, "near-testnet"),
            Network::Stellar => write!(f, "stellar"),
            #[cfg(feature = "hedera")]
            Network::Hedera => write!(f, "hedera"),
            #[cfg(feature = "hedera")]
            Network::HederaTestnet => write!(f, "hedera-testnet"),
            Network::StellarTestnet => write!(f, "stellar-testnet"),
            #[cfg(feature = "xrpl")]
            Network::Xrpl => write!(f, "xrpl"),
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet => write!(f, "xrpl-testnet"),
            Network::Fogo => write!(f, "fogo"),
            Network::FogoTestnet => write!(f, "fogo-testnet"),
            #[cfg(feature = "algorand")]
            Network::Algorand => write!(f, "algorand"),
            #[cfg(feature = "algorand")]
            Network::AlgorandTestnet => write!(f, "algorand-testnet"),
            #[cfg(feature = "sui")]
            Network::Sui => write!(f, "sui"),
            #[cfg(feature = "sui")]
            Network::SuiTestnet => write!(f, "sui-testnet"),
            Network::SkaleBase => write!(f, "skale-base"),
            Network::SkaleBaseSepolia => write!(f, "skale-base-sepolia"),
            Network::Scroll => write!(f, "scroll"),
            Network::Robinhood => write!(f, "robinhood"),
            Network::RobinhoodTestnet => write!(f, "robinhood-testnet"),
            Network::Arc => write!(f, "arc"),
            Network::ArcTestnet => write!(f, "arc-testnet"),
            Network::HashKey => write!(f, "hashkey"),
            Network::HashKeyTestnet => write!(f, "hashkey-testnet"),
        }
    }
}

/// Error type for parsing Network from string.
#[derive(Debug, Clone, thiserror::Error)]
#[error("Unknown network: {0}")]
pub struct NetworkParseError(pub String);

impl FromStr for Network {
    type Err = NetworkParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "base-sepolia" => Ok(Network::BaseSepolia),
            "base" | "base-mainnet" => Ok(Network::Base),
            "xdc" => Ok(Network::XdcMainnet),
            "avalanche-fuji" => Ok(Network::AvalancheFuji),
            "avalanche" => Ok(Network::Avalanche),
            "solana" => Ok(Network::Solana),
            "solana-devnet" => Ok(Network::SolanaDevnet),
            "polygon-amoy" => Ok(Network::PolygonAmoy),
            "polygon" => Ok(Network::Polygon),
            "optimism" => Ok(Network::Optimism),
            "optimism-sepolia" => Ok(Network::OptimismSepolia),
            "celo" => Ok(Network::Celo),
            "celo-sepolia" => Ok(Network::CeloSepolia),
            "hyperevm" => Ok(Network::HyperEvm),
            "hyperevm-testnet" => Ok(Network::HyperEvmTestnet),
            "sei" => Ok(Network::Sei),
            "sei-testnet" => Ok(Network::SeiTestnet),
            "ethereum" => Ok(Network::Ethereum),
            "ethereum-sepolia" => Ok(Network::EthereumSepolia),
            "arbitrum" => Ok(Network::Arbitrum),
            "arbitrum-sepolia" => Ok(Network::ArbitrumSepolia),
            "unichain" => Ok(Network::Unichain),
            "unichain-sepolia" => Ok(Network::UnichainSepolia),
            "monad" => Ok(Network::Monad),
            "bsc" | "bnb" | "binance" => Ok(Network::Bsc),
            "near" => Ok(Network::Near),
            "near-testnet" => Ok(Network::NearTestnet),
            "stellar" => Ok(Network::Stellar),
            #[cfg(feature = "hedera")]
            "hedera" | "hedera-mainnet" => Ok(Network::Hedera),
            #[cfg(feature = "hedera")]
            "hedera-testnet" => Ok(Network::HederaTestnet),
            "stellar-testnet" => Ok(Network::StellarTestnet),
            #[cfg(feature = "xrpl")]
            "xrpl" | "xrpl-mainnet" => Ok(Network::Xrpl),
            #[cfg(feature = "xrpl")]
            "xrpl-testnet" => Ok(Network::XrplTestnet),
            "fogo" => Ok(Network::Fogo),
            "fogo-testnet" => Ok(Network::FogoTestnet),
            #[cfg(feature = "algorand")]
            "algorand" | "algorand-mainnet" => Ok(Network::Algorand),
            #[cfg(feature = "algorand")]
            "algorand-testnet" => Ok(Network::AlgorandTestnet),
            #[cfg(feature = "sui")]
            "sui" | "sui-mainnet" => Ok(Network::Sui),
            #[cfg(feature = "sui")]
            "sui-testnet" => Ok(Network::SuiTestnet),
            "skale-base" | "skale" => Ok(Network::SkaleBase),
            "skale-base-sepolia" | "skale-testnet" => Ok(Network::SkaleBaseSepolia),
            "scroll" | "scroll-mainnet" => Ok(Network::Scroll),
            "robinhood" | "robinhood-mainnet" | "robinhood-chain" => Ok(Network::Robinhood),
            "robinhood-testnet" => Ok(Network::RobinhoodTestnet),
            // Distinct names: a mainnet request must never resolve to testnet.
            "arc" => Ok(Network::Arc),
            "arc-testnet" => Ok(Network::ArcTestnet),
            "hashkey" => Ok(Network::HashKey),
            "hashkey-testnet" => Ok(Network::HashKeyTestnet),
            _ => Err(NetworkParseError(s.to_string())),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum NetworkFamily {
    Evm,
    Solana,
    Near,
    Stellar,
    #[cfg(feature = "hedera")]
    Hedera,
    #[cfg(feature = "xrpl")]
    Xrpl,
    #[cfg(feature = "algorand")]
    Algorand,
    #[cfg(feature = "sui")]
    Sui,
}

impl From<Network> for NetworkFamily {
    fn from(value: Network) -> Self {
        match value {
            Network::BaseSepolia => NetworkFamily::Evm,
            Network::Base => NetworkFamily::Evm,
            Network::XdcMainnet => NetworkFamily::Evm,
            Network::AvalancheFuji => NetworkFamily::Evm,
            Network::Avalanche => NetworkFamily::Evm,
            Network::Solana => NetworkFamily::Solana,
            Network::SolanaDevnet => NetworkFamily::Solana,
            Network::PolygonAmoy => NetworkFamily::Evm,
            Network::Polygon => NetworkFamily::Evm,
            Network::Optimism => NetworkFamily::Evm,
            Network::OptimismSepolia => NetworkFamily::Evm,
            Network::Celo => NetworkFamily::Evm,
            Network::CeloSepolia => NetworkFamily::Evm,
            Network::HyperEvm => NetworkFamily::Evm,
            Network::HyperEvmTestnet => NetworkFamily::Evm,
            Network::Sei => NetworkFamily::Evm,
            Network::SeiTestnet => NetworkFamily::Evm,
            Network::Ethereum => NetworkFamily::Evm,
            Network::EthereumSepolia => NetworkFamily::Evm,
            Network::Arbitrum => NetworkFamily::Evm,
            Network::ArbitrumSepolia => NetworkFamily::Evm,
            Network::Unichain => NetworkFamily::Evm,
            Network::UnichainSepolia => NetworkFamily::Evm,
            Network::Monad => NetworkFamily::Evm,
            Network::Bsc => NetworkFamily::Evm,
            Network::Near => NetworkFamily::Near,
            Network::NearTestnet => NetworkFamily::Near,
            Network::Stellar => NetworkFamily::Stellar,
            #[cfg(feature = "hedera")]
            Network::Hedera | Network::HederaTestnet => NetworkFamily::Hedera,
            Network::StellarTestnet => NetworkFamily::Stellar,
            #[cfg(feature = "xrpl")]
            Network::Xrpl => NetworkFamily::Xrpl,
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet => NetworkFamily::Xrpl,
            Network::Fogo => NetworkFamily::Solana,
            Network::FogoTestnet => NetworkFamily::Solana,
            #[cfg(feature = "algorand")]
            Network::Algorand => NetworkFamily::Algorand,
            #[cfg(feature = "algorand")]
            Network::AlgorandTestnet => NetworkFamily::Algorand,
            #[cfg(feature = "sui")]
            Network::Sui => NetworkFamily::Sui,
            #[cfg(feature = "sui")]
            Network::SuiTestnet => NetworkFamily::Sui,
            Network::SkaleBase => NetworkFamily::Evm,
            Network::SkaleBaseSepolia => NetworkFamily::Evm,
            Network::Scroll => NetworkFamily::Evm,
            Network::Robinhood => NetworkFamily::Evm,
            Network::RobinhoodTestnet => NetworkFamily::Evm,
            Network::Arc | Network::ArcTestnet => NetworkFamily::Evm,
            Network::HashKey | Network::HashKeyTestnet => NetworkFamily::Evm,
        }
    }
}

impl Network {
    pub fn is_hedera(&self) -> bool {
        #[cfg(feature = "hedera")]
        { matches!(self, Self::Hedera | Self::HederaTestnet) }
        #[cfg(not(feature = "hedera"))]
        { false }
    }

    pub fn supports_v1(&self) -> bool { !self.is_hedera() }

    /// Return all known [`Network`] variants.
    #[cfg(all(feature = "algorand", feature = "sui"))]
    pub fn variants() -> &'static [Network] {
        &[
            Network::BaseSepolia,
            Network::Base,
            Network::AvalancheFuji,
            Network::Avalanche,
            Network::Solana,
            Network::SolanaDevnet,
            Network::PolygonAmoy,
            Network::Polygon,
            Network::Optimism,
            Network::OptimismSepolia,
            Network::Celo,
            Network::CeloSepolia,
            Network::HyperEvm,
            Network::HyperEvmTestnet,
            Network::Ethereum,
            Network::EthereumSepolia,
            Network::Arbitrum,
            Network::ArbitrumSepolia,
            Network::Unichain,
            Network::UnichainSepolia,
            Network::Monad,
            Network::Bsc,
            Network::Near,
            Network::NearTestnet,
            Network::Stellar,
            #[cfg(feature = "hedera")]
            Network::Hedera,
            #[cfg(feature = "hedera")]
            Network::HederaTestnet,
            Network::StellarTestnet,
            #[cfg(feature = "xrpl")]
            Network::Xrpl,
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet,
            Network::Fogo,
            Network::FogoTestnet,
            Network::Algorand,
            Network::AlgorandTestnet,
            Network::Sui,
            Network::SuiTestnet,
            Network::SkaleBase,
            Network::SkaleBaseSepolia,
            Network::Scroll,
            Network::Robinhood,
            Network::RobinhoodTestnet,
            Network::Arc,
            Network::ArcTestnet,
            Network::HashKey,
            Network::HashKeyTestnet,
        ]
    }

    /// Return all known [`Network`] variants.
    #[cfg(all(feature = "algorand", not(feature = "sui")))]
    pub fn variants() -> &'static [Network] {
        &[
            Network::BaseSepolia,
            Network::Base,
            Network::AvalancheFuji,
            Network::Avalanche,
            Network::Solana,
            Network::SolanaDevnet,
            Network::PolygonAmoy,
            Network::Polygon,
            Network::Optimism,
            Network::OptimismSepolia,
            Network::Celo,
            Network::CeloSepolia,
            Network::HyperEvm,
            Network::HyperEvmTestnet,
            Network::Ethereum,
            Network::EthereumSepolia,
            Network::Arbitrum,
            Network::ArbitrumSepolia,
            Network::Unichain,
            Network::UnichainSepolia,
            Network::Monad,
            Network::Bsc,
            Network::Near,
            Network::NearTestnet,
            Network::Stellar,
            #[cfg(feature = "hedera")]
            Network::Hedera,
            #[cfg(feature = "hedera")]
            Network::HederaTestnet,
            Network::StellarTestnet,
            #[cfg(feature = "xrpl")]
            Network::Xrpl,
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet,
            Network::Fogo,
            Network::FogoTestnet,
            Network::Algorand,
            Network::AlgorandTestnet,
            Network::SkaleBase,
            Network::SkaleBaseSepolia,
            Network::Scroll,
            Network::Robinhood,
            Network::RobinhoodTestnet,
            Network::Arc,
            Network::ArcTestnet,
            Network::HashKey,
            Network::HashKeyTestnet,
        ]
    }

    /// Return all known [`Network`] variants.
    #[cfg(all(not(feature = "algorand"), feature = "sui"))]
    pub fn variants() -> &'static [Network] {
        &[
            Network::BaseSepolia,
            Network::Base,
            Network::AvalancheFuji,
            Network::Avalanche,
            Network::Solana,
            Network::SolanaDevnet,
            Network::PolygonAmoy,
            Network::Polygon,
            Network::Optimism,
            Network::OptimismSepolia,
            Network::Celo,
            Network::CeloSepolia,
            Network::HyperEvm,
            Network::HyperEvmTestnet,
            Network::Ethereum,
            Network::EthereumSepolia,
            Network::Arbitrum,
            Network::ArbitrumSepolia,
            Network::Unichain,
            Network::UnichainSepolia,
            Network::Monad,
            Network::Bsc,
            Network::Near,
            Network::NearTestnet,
            Network::Stellar,
            #[cfg(feature = "hedera")]
            Network::Hedera,
            #[cfg(feature = "hedera")]
            Network::HederaTestnet,
            Network::StellarTestnet,
            #[cfg(feature = "xrpl")]
            Network::Xrpl,
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet,
            Network::Fogo,
            Network::FogoTestnet,
            Network::Sui,
            Network::SuiTestnet,
            Network::SkaleBase,
            Network::SkaleBaseSepolia,
            Network::Scroll,
            Network::Robinhood,
            Network::RobinhoodTestnet,
            Network::Arc,
            Network::ArcTestnet,
            Network::HashKey,
            Network::HashKeyTestnet,
        ]
    }

    /// Return all known [`Network`] variants.
    #[cfg(all(not(feature = "algorand"), not(feature = "sui")))]
    pub fn variants() -> &'static [Network] {
        &[
            Network::BaseSepolia,
            Network::Base,
            Network::AvalancheFuji,
            Network::Avalanche,
            Network::Solana,
            Network::SolanaDevnet,
            Network::PolygonAmoy,
            Network::Polygon,
            Network::Optimism,
            Network::OptimismSepolia,
            Network::Celo,
            Network::CeloSepolia,
            Network::HyperEvm,
            Network::HyperEvmTestnet,
            Network::Ethereum,
            Network::EthereumSepolia,
            Network::Arbitrum,
            Network::ArbitrumSepolia,
            Network::Unichain,
            Network::UnichainSepolia,
            Network::Monad,
            Network::Bsc,
            Network::Near,
            Network::NearTestnet,
            Network::Stellar,
            #[cfg(feature = "hedera")]
            Network::Hedera,
            #[cfg(feature = "hedera")]
            Network::HederaTestnet,
            Network::StellarTestnet,
            #[cfg(feature = "xrpl")]
            Network::Xrpl,
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet,
            Network::Fogo,
            Network::FogoTestnet,
            Network::SkaleBase,
            Network::SkaleBaseSepolia,
            Network::Scroll,
            Network::Robinhood,
            Network::RobinhoodTestnet,
            Network::Arc,
            Network::ArcTestnet,
            Network::HashKey,
            Network::HashKeyTestnet,
        ]
    }

    /// Returns true if this network is a testnet environment.
    pub fn is_testnet(&self) -> bool {
        #[cfg(feature = "hedera")]
        if self.is_hedera() { return matches!(self, Network::HederaTestnet); }
        #[cfg(feature = "algorand")]
        if matches!(self, Network::AlgorandTestnet) {
            return true;
        }
        #[cfg(feature = "sui")]
        if matches!(self, Network::SuiTestnet) {
            return true;
        }
        #[cfg(feature = "xrpl")]
        if matches!(self, Network::XrplTestnet) {
            return true;
        }
        matches!(
            self,
            Network::BaseSepolia
                | Network::AvalancheFuji
                | Network::SolanaDevnet
                | Network::PolygonAmoy
                | Network::OptimismSepolia
                | Network::CeloSepolia
                | Network::HyperEvmTestnet
                | Network::SeiTestnet
                | Network::EthereumSepolia
                | Network::ArbitrumSepolia
                | Network::UnichainSepolia
                | Network::NearTestnet
                | Network::StellarTestnet
                | Network::FogoTestnet
                | Network::SkaleBaseSepolia
                | Network::RobinhoodTestnet
                | Network::ArcTestnet
                | Network::HashKeyTestnet
        )
    }

    /// Returns true if this network is a mainnet environment.
    pub fn is_mainnet(&self) -> bool {
        !self.is_testnet()
    }

    /// Convert this network to a CAIP-2 identifier string.
    ///
    /// Format: `{namespace}:{reference}`
    /// - EVM chains: `eip155:{chain_id}`
    /// - Solana: `solana:{genesis_hash}`
    /// - NEAR: `near:{network_name}`
    /// - Stellar: `stellar:{network_name}`
    /// - Fogo: `fogo:{network_name}`
    pub fn to_caip2(&self) -> String {
        match self {
            // EVM chains - eip155:{chain_id}
            Network::Ethereum => "eip155:1".to_string(),
            Network::EthereumSepolia => "eip155:11155111".to_string(),
            Network::Base => "eip155:8453".to_string(),
            Network::BaseSepolia => "eip155:84532".to_string(),
            Network::Arbitrum => "eip155:42161".to_string(),
            Network::ArbitrumSepolia => "eip155:421614".to_string(),
            Network::Optimism => "eip155:10".to_string(),
            Network::OptimismSepolia => "eip155:11155420".to_string(),
            Network::Polygon => "eip155:137".to_string(),
            Network::PolygonAmoy => "eip155:80002".to_string(),
            Network::Avalanche => "eip155:43114".to_string(),
            Network::AvalancheFuji => "eip155:43113".to_string(),
            Network::Celo => "eip155:42220".to_string(),
            // `eth_chainId` answered 0xaa044c = 11142220 on 2026-09-23 from
            // forno.celo-sepolia, drpc and the ankr endpoint production uses.
            Network::CeloSepolia => "eip155:11142220".to_string(),
            Network::HyperEvm => "eip155:999".to_string(),
            // `eth_chainId` answered 0x3e6 = 998 on 2026-09-23 from
            // rpc.hyperliquid-testnet.xyz/evm (the endpoint production uses) and
            // hyperliquid-testnet.drpc.org.
            Network::HyperEvmTestnet => "eip155:998".to_string(),
            Network::Sei => "eip155:1329".to_string(),
            Network::SeiTestnet => "eip155:1328".to_string(),
            Network::Unichain => "eip155:130".to_string(),
            Network::UnichainSepolia => "eip155:1301".to_string(),
            Network::Monad => "eip155:143".to_string(),
            Network::Bsc => "eip155:56".to_string(),
            Network::XdcMainnet => "eip155:50".to_string(),
            // Solana - solana:{genesis_hash}
            Network::Solana => "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp".to_string(),
            Network::SolanaDevnet => "solana:EtWTRABZaYq6iMfeYKouRu166VU2xqa1".to_string(),
            // NEAR - near:{network_name}
            Network::Near => "near:mainnet".to_string(),
            Network::NearTestnet => "near:testnet".to_string(),
            // Stellar - stellar:{network_name}
            Network::Stellar => "stellar:pubnet".to_string(),
            #[cfg(feature = "hedera")]
            Network::Hedera => "hedera:mainnet".to_string(),
            #[cfg(feature = "hedera")]
            Network::HederaTestnet => "hedera:testnet".to_string(),
            Network::StellarTestnet => "stellar:testnet".to_string(),
            // XRPL - xrpl:{network_id} (mainnet NetworkID=0, testnet NetworkID=1)
            #[cfg(feature = "xrpl")]
            Network::Xrpl => "xrpl:0".to_string(),
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet => "xrpl:1".to_string(),
            // Fogo - fogo:{network_name}
            Network::Fogo => "fogo:mainnet".to_string(),
            Network::FogoTestnet => "fogo:testnet".to_string(),
            // Algorand - algorand:{network_name}
            #[cfg(feature = "algorand")]
            Network::Algorand => "algorand:mainnet".to_string(),
            #[cfg(feature = "algorand")]
            Network::AlgorandTestnet => "algorand:testnet".to_string(),
            // Sui - sui:{network_name}
            #[cfg(feature = "sui")]
            Network::Sui => "sui:mainnet".to_string(),
            #[cfg(feature = "sui")]
            Network::SuiTestnet => "sui:testnet".to_string(),
            // SKALE - eip155:{chain_id}
            Network::SkaleBase => "eip155:1187947933".to_string(),
            Network::SkaleBaseSepolia => "eip155:324705682".to_string(),
            // Scroll - eip155:{chain_id}
            Network::Scroll => "eip155:534352".to_string(),
            // Robinhood Chain - eip155:{chain_id}
            Network::Robinhood => "eip155:4663".to_string(),
            Network::RobinhoodTestnet => "eip155:46630".to_string(),
            // Arc - eip155:{chain_id}. `eth_chainId` answered 0x4cef52 on
            // 2026-09-16 at block 62,335,077.
            Network::Arc => "eip155:5042".to_string(),
            Network::ArcTestnet => "eip155:5042002".to_string(),
            // HashKey Chain - eip155:{chain_id}. `eth_chainId` answered 0xb1
            // (177) from mainnet.hsk.xyz and 0x85 (133) from testnet.hsk.xyz on
            // 2026-10-29.
            Network::HashKey => "eip155:177".to_string(),
            Network::HashKeyTestnet => "eip155:133".to_string(),
        }
    }

    /// Parse a CAIP-2 identifier string into a Network.
    ///
    /// Returns `None` if the CAIP-2 identifier is not recognized.
    pub fn from_caip2(caip2: &str) -> Option<Self> {
        match caip2 {
            // EVM chains
            "eip155:1" => Some(Network::Ethereum),
            "eip155:11155111" => Some(Network::EthereumSepolia),
            "eip155:8453" => Some(Network::Base),
            "eip155:84532" => Some(Network::BaseSepolia),
            "eip155:42161" => Some(Network::Arbitrum),
            "eip155:421614" => Some(Network::ArbitrumSepolia),
            "eip155:10" => Some(Network::Optimism),
            "eip155:11155420" => Some(Network::OptimismSepolia),
            "eip155:137" => Some(Network::Polygon),
            "eip155:80002" => Some(Network::PolygonAmoy),
            "eip155:43114" => Some(Network::Avalanche),
            "eip155:43113" => Some(Network::AvalancheFuji),
            "eip155:42220" => Some(Network::Celo),
            "eip155:11142220" => Some(Network::CeloSepolia),
            "eip155:999" => Some(Network::HyperEvm),
            "eip155:998" => Some(Network::HyperEvmTestnet),
            "eip155:1329" => Some(Network::Sei),
            "eip155:1328" => Some(Network::SeiTestnet),
            "eip155:130" => Some(Network::Unichain),
            "eip155:1301" => Some(Network::UnichainSepolia),
            "eip155:143" => Some(Network::Monad),
            "eip155:56" => Some(Network::Bsc),
            "eip155:50" => Some(Network::XdcMainnet),
            // Solana
            "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp" => Some(Network::Solana),
            "solana:EtWTRABZaYq6iMfeYKouRu166VU2xqa1" => Some(Network::SolanaDevnet),
            // NEAR
            "near:mainnet" => Some(Network::Near),
            "near:testnet" => Some(Network::NearTestnet),
            // Stellar
            "stellar:pubnet" => Some(Network::Stellar),
            #[cfg(feature = "hedera")]
            "hedera:mainnet" => Some(Network::Hedera),
            #[cfg(feature = "hedera")]
            "hedera:testnet" => Some(Network::HederaTestnet),
            "stellar:testnet" => Some(Network::StellarTestnet),
            // XRPL (xrpl:0 mainnet, xrpl:1 testnet)
            #[cfg(feature = "xrpl")]
            "xrpl:0" => Some(Network::Xrpl),
            #[cfg(feature = "xrpl")]
            "xrpl:1" => Some(Network::XrplTestnet),
            // Fogo
            "fogo:mainnet" => Some(Network::Fogo),
            "fogo:testnet" => Some(Network::FogoTestnet),
            // Algorand
            #[cfg(feature = "algorand")]
            "algorand:mainnet" => Some(Network::Algorand),
            #[cfg(feature = "algorand")]
            "algorand:testnet" => Some(Network::AlgorandTestnet),
            // Sui
            #[cfg(feature = "sui")]
            "sui:mainnet" => Some(Network::Sui),
            #[cfg(feature = "sui")]
            "sui:testnet" => Some(Network::SuiTestnet),
            // SKALE
            "eip155:1187947933" => Some(Network::SkaleBase),
            "eip155:324705682" => Some(Network::SkaleBaseSepolia),
            // Scroll
            "eip155:534352" => Some(Network::Scroll),
            // Robinhood Chain
            "eip155:4663" => Some(Network::Robinhood),
            "eip155:46630" => Some(Network::RobinhoodTestnet),
            // Arc
            "eip155:5042" => Some(Network::Arc),
            "eip155:5042002" => Some(Network::ArcTestnet),
            // HashKey Chain
            "eip155:177" => Some(Network::HashKey),
            "eip155:133" => Some(Network::HashKeyTestnet),
            _ => None,
        }
    }
}

/// Resolve a network identifier written either way -- the x402 v1 name
/// (`"base"`) or the CAIP-2 identifier (`"eip155:8453"`) -- to its chain.
///
/// The one place that answers "does this string name a chain we know". It
/// lived twice (once private in `facilitator_local`, once about to be copied
/// into `handlers`) and two copies of a question this central drift apart
/// silently: the copy that falls behind does not error, it just stops
/// recognising a chain.
///
/// Note this is the [`FromStr`] half, not the derived serde impl, so it also
/// takes the informal aliases `FromStr` carries (`bnb`, `xrpl-mainnet`). That
/// is right for a lookup and wrong for a wire format, which is why
/// [`deserialize_v1_or_caip2`] does NOT go through here.
pub fn resolve_network(identifier: &str) -> Option<Network> {
    Network::from_str(identifier)
        .ok()
        .or_else(|| Network::from_caip2(identifier))
}

/// An identifier `/supported` published by mistake, and the network it
/// should have named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredNetworkId {
    /// The identifier exactly as `/supported` used to publish it.
    pub id: &'static str,
    /// Why a caller might still send it: what `/supported` said, and what the
    /// identifier really names.
    pub history: &'static str,
    /// The network a caller who sent `id` almost certainly meant.
    pub replacement: Network,
}

impl RetiredNetworkId {
    /// The sentence a `400` carries: what the identifier is, and what to send
    /// instead. The replacement is spelled from [`Network::to_caip2`] rather
    /// than typed here, so it cannot drift from what `/supported` publishes.
    pub fn explain(&self) -> String {
        let replacement = self.replacement.to_caip2();
        let chain_id = replacement.strip_prefix("eip155:").unwrap_or(&replacement);
        format!(
            "`{id}` is not served; `{name}` is `{replacement}`. {history} \
             Name it `{replacement}` (or by the v1 name `{name}`) and sign the \
             EIP-712 domain with chainId {chain_id}. GET /supported lists every \
             network served, in both spellings",
            id = self.id,
            history = self.history,
            name = self.replacement,
        )
    }
}

/// Identifiers `/supported` published by mistake and no longer does.
///
/// # Why this is not an alias
///
/// `celo-sepolia` was published as `eip155:44787` through 2.39.0. 44787 is
/// Celo Alfajores, the testnet Celo Sepolia (11142220) replaced; on 2026-09-23
/// `alfajores-forno.celo-testnet.org` no longer resolved. Mapping 44787 onto
/// Celo Sepolia would accept a request that names one chain and settle it on
/// another -- and it would not even work, because the chain id is what the
/// EIP-712 domain commits to: a signature made for 44787 does not verify on
/// 11142220. So a request that names it is refused, and the refusal says what
/// to send instead.
///
/// Nothing in the stack sent it on 2026-09-23: neither SDK (source or the
/// published npm 2.96.0 / PyPI 0.88.0) contains 44787, and the discovery
/// catalog held no resource on it.
///
/// # Why `eip155:333` is not here
///
/// `hyperevm-testnet` was published as `eip155:333` through 2.39.0 and is
/// chain 998. But 333 is registered to another project, EthStorage Mainnet
/// (chainid.network, status "incubating"), whose RPC did not answer on
/// 2026-09-23. A refusal that pointed a caller naming 333 at HyperEVM would be
/// the wrong advice for anyone using that chain, so 333 is simply unknown, like
/// any chain this facilitator does not serve.
pub const RETIRED_NETWORK_IDS: &[RetiredNetworkId] = &[RetiredNetworkId {
    id: "eip155:44787",
    history: "Through 2.39.0 `/supported` listed `celo-sepolia` under it by \
              mistake; 44787 is the chain id of Celo Alfajores.",
    replacement: Network::CeloSepolia,
}];

/// The retired identifier `identifier` is, if it is one.
pub fn retired_network_id(identifier: &str) -> Option<&'static RetiredNetworkId> {
    RETIRED_NETWORK_IDS.iter().find(|r| r.id == identifier)
}

/// Deserialize a [`Network`] written EITHER way: the x402 v1 serde name
/// (`"base"`) or the CAIP-2 identifier (`"eip155:8453"`).
///
/// # Why this exists
///
/// `/supported` publishes every network under both spellings and our own
/// Bazaar catalog (`/discovery/resources`) announces `x402Version: 2`, so the
/// offers an agent discovers here are CAIP-2. But the v1 request shape --
/// `{paymentPayload, paymentRequirements}`, which is the shape `/verify` and
/// `/settle` document -- deserialised `network` through the derived impl, which
/// only knows the v1 names. A body that mixed the two, v1 shape with a CAIP-2
/// name, matched no variant of `VerifyRequestEnvelope` and came back `400`,
/// while the `hint` on that very `400` promised both spellings were accepted.
/// Discovery and settlement did not speak the same language inside one house.
///
/// # Why this is an alias and not a normalisation
///
/// `"base"` and `"eip155:8453"` denote the same chain or the request is
/// rejected; nothing economic is rewritten. The chain id that is actually
/// *signed* lives in the EIP-712 domain, not in this field, so widening what
/// this field accepts cannot change what a signature authorises. There is
/// precedent in this file's neighbour: `transaction` is already accepted under
/// three spellings via serde `alias` (`types.rs`).
///
/// The v1 name is tried FIRST, through the derived impl, so the set of v1
/// spellings accepted here is exactly the set accepted before -- this can only
/// add, never move, a name.
pub fn deserialize_v1_or_caip2<'de, D>(deserializer: D) -> Result<Network, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::value::StrDeserializer;
    use serde::de::{Error as DeError, IntoDeserializer};

    let raw = String::deserialize(deserializer)?;

    let as_v1: StrDeserializer<'_, serde::de::value::Error> = raw.as_str().into_deserializer();
    if let Ok(network) = Network::deserialize(as_v1) {
        return Ok(network);
    }
    if let Some(network) = Network::from_caip2(&raw) {
        return Ok(network);
    }
    if let Some(retired) = retired_network_id(&raw) {
        return Err(DeError::custom(retired.explain()));
    }

    Err(DeError::custom(format!(
        "unknown network \"{raw}\": expected an x402 v1 name (\"base\") or a \
         CAIP-2 identifier (\"eip155:8453\"). GET /supported lists both \
         spellings for every network this facilitator serves"
    )))
}

/// Lazily initialized known USDC deployment on Base Sepolia as [`USDCDeployment`].
static USDC_BASE_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x036CbD53842c5426634e7929541eC2318f3dCF7e").into(),
            network: Network::BaseSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Base mainnet as [`USDCDeployment`].
static USDC_BASE: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913").into(),
            network: Network::Base,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on XDC mainnet as [`USDCDeployment`].
static USDC_XDC: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x2A8E898b6242355c290E1f4Fc966b8788729A4D4").into(),
            network: Network::XdcMainnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Bridged USDC(XDC)".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Avalanche Fuji testnet as [`USDCDeployment`].
static USDC_AVALANCHE_FUJI: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x5425890298aed601595a70AB815c96711a31Bc65").into(),
            network: Network::AvalancheFuji,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Avalanche mainnet as [`USDCDeployment`].
static USDC_AVALANCHE: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xB97EF9Ef8734C71904D8002F8b6Bc66Dd9c48a6E").into(),
            network: Network::Avalanche,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Solana mainnet as [`USDCDeployment`].
static USDC_SOLANA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v").unwrap(),
            ),
            network: Network::Solana,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC deployment on Solana devnet as [`USDCDeployment`].
static USDC_SOLANA_DEVNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU").unwrap(),
            ),
            network: Network::SolanaDevnet,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC deployment on Polygon Amoy testnet as [`USDCDeployment`].
static USDC_POLYGON_AMOY: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x41E94Eb019C0762f9Bfcf9Fb1E58725BfB0e7582").into(),
            network: Network::PolygonAmoy,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Polygon mainnet as [`USDCDeployment`].
static USDC_POLYGON: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359").into(),
            network: Network::Polygon,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Optimism mainnet as [`USDCDeployment`].
static USDC_OPTIMISM: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x0b2C639c533813f4Aa9D7837CAf62653d097Ff85").into(),
            network: Network::Optimism,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Optimism Sepolia testnet as [`USDCDeployment`].
static USDC_OPTIMISM_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x5fd84259d66Cd46123540766Be93DFE6D43130D7").into(),
            network: Network::OptimismSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Celo mainnet as [`USDCDeployment`].
static USDC_CELO: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xcebA9300f2b948710d2653dD7B07f33A8B32118C").into(),
            network: Network::Celo,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Celo Sepolia testnet as [`USDCDeployment`].
///
/// Read on 2026-09-23 from chain 11142220 (forno.celo-sepolia and the ankr
/// endpoint production uses): 1,798 bytes of code, `name()` = `"USDC"`,
/// `version()` = `"2"`, `decimals()` = 6, and `DOMAIN_SEPARATOR()` =
/// `0x23f4...9578`, which is exactly keccak(`"USDC"`, `"2"`, 11142220, this
/// address). Through 2.39.0 this said `"USD Coin"` (and the chain id 44787), a
/// domain that matches nothing on-chain. An EOA signature made for the real
/// domain still verified, because the simulation uses the contract's own
/// domain; what could not verify were EIP-6492 signatures and DX402's payer-key
/// recovery, which hash against this one.
static USDC_CELO_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x01C5C0122039549AD1493B8220cABEdD739BC44E").into(),
            network: Network::CeloSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on HyperEVM mainnet as [`USDCDeployment`].
static USDC_HYPEREVM: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xb88339cb7199b77e23db6e890353e22632ba630f").into(),
            network: Network::HyperEvm,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on HyperEVM testnet as [`USDCDeployment`].
///
/// Read on 2026-09-23 from chain 998 (rpc.hyperliquid-testnet.xyz/evm, the
/// endpoint production uses): 1,798 bytes of code, `name()` = `"USDC"`,
/// `version()` = `"2"`, `decimals()` = 6, and `DOMAIN_SEPARATOR()` =
/// `0xf26c...465e`, which is exactly keccak(`"USDC"`, `"2"`, 998, this address).
/// Through 2.39.0 this said `"USD Coin"` with chain id 333 -- the same defect
/// as celo-sepolia, with the same reach: EOA signatures are judged by the
/// contract, EIP-6492 and DX402 hash against this domain.
static USDC_HYPEREVM_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x2B3370eE501B4a559b57D449569354196457D8Ab").into(),
            network: Network::HyperEvmTestnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

static USDC_SEI: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xe15fC38F6D8c56aF07bbCBe3BAf5708A2Bf42392").into(),
            network: Network::Sei,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

static USDC_SEI_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x4fCF1784B31630811181f670Aea7A7bEF803eaED").into(),
            network: Network::SeiTestnet, // Fixed: was Network::Sei in our version
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Ethereum mainnet as [`USDCDeployment`].
static USDC_ETHEREUM: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48").into(),
            network: Network::Ethereum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Ethereum Sepolia testnet as [`USDCDeployment`].
static USDC_ETHEREUM_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238").into(),
            network: Network::EthereumSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Arbitrum One mainnet as [`USDCDeployment`].
static USDC_ARBITRUM: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xaf88d065e77c8cC2239327C5EDb3A432268e5831").into(),
            network: Network::Arbitrum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Arbitrum Sepolia testnet as [`USDCDeployment`].
///
/// EIP-712 name "USD Coin", like Arbitrum One's and unlike most testnet USDCs
/// ("USDC"); this entry carried "USDC" through 2.52.0.
static USDC_ARBITRUM_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x75faf114eafb1BDbe2F0316DF893fd58CE46AA4d").into(),
            network: Network::ArbitrumSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Unichain mainnet as [`USDCDeployment`].
static USDC_UNICHAIN: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x078D782b760474a361dDA0AF3839290b0EF57AD6").into(),
            network: Network::Unichain,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Unichain Sepolia testnet as [`USDCDeployment`].
static USDC_UNICHAIN_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x31d0220469e10c4E71834a79b1f276d740d3768F").into(),
            network: Network::UnichainSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Monad mainnet as [`USDCDeployment`].
static USDC_MONAD: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x754704bc059f8c67012fed69bc8a327a5aafb603").into(),
            network: Network::Monad,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// USDC deployment on BSC mainnet.
/// NOTE: BSC USDC (0x8AC76a51cc950d9822D68b83fE1Ad97B32Cd580d) uses 18 decimals
/// and does NOT support EIP-3009. This is a placeholder for network completeness.
/// Only AUSD supports gasless payments on BSC.
static USDC_BSC: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x8AC76a51cc950d9822D68b83fE1Ad97B32Cd580d").into(),
            network: Network::Bsc,
        },
        decimals: 18, // BSC USDC uses 18 decimals, not 6
        eip712: None, // No EIP-3009 support - gasless payments not available
    })
});

/// Lazily initialized known USDC deployment on NEAR Protocol mainnet as [`USDCDeployment`].
/// NEAR uses native Circle USDC (not bridged).
static USDC_NEAR: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Near(
                "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1".to_string(),
            ),
            network: Network::Near,
        },
        decimals: 6,
        eip712: None, // NEAR uses borsh serialization, not EIP-712
    })
});

/// Lazily initialized known USDC deployment on NEAR Protocol testnet as [`USDCDeployment`].
static USDC_NEAR_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Near(
                "3e2210e1184b45b64c8a434c0a7e7b23cc04ea7eb7a6c3c32520d03d4afcb8af".to_string(),
            ),
            network: Network::NearTestnet,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC deployment on Stellar mainnet as [`USDCDeployment`].
/// Note: Stellar USDC has 7 decimals (not 6 like other chains).
static USDC_STELLAR: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Stellar(
                "CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75".to_string(),
            ),
            network: Network::Stellar,
        },
        decimals: 7,  // Stellar USDC uses 7 decimals
        eip712: None, // Stellar uses XDR, not EIP-712
    })
});

/// Lazily initialized known USDC deployment on Stellar testnet as [`USDCDeployment`].
static USDC_STELLAR_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Stellar(
                "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA".to_string(),
            ),
            network: Network::StellarTestnet,
        },
        decimals: 7, // Stellar USDC uses 7 decimals
        eip712: None,
    })
});

// =============================================================================
// XRPL token deployments
//
// XRPL assets are {currency, issuer} pairs (or native XRP), not a single
// contract address. The MixedAddress::Xrpl(String) convention used here is:
//   - Issued tokens: "<40-char-currency-hex>.<issuer-r-address>"
//   - Native XRP:    "XRP"
// The XRPL provider's decode logic reconstructs the {currency, issuer} pair
// from this string. Decimals are advertised as 6 for cross-chain display
// consistency, though XRPL issued tokens are decimal strings (up to 15
// significant digits), not fixed-base-unit integers. XRP itself is integer
// drops (6 dp). eip712 is always None (XRPL does not use EIP-712).
//
// Currency hex constants (40-char, right-zero-padded; ISO codes >3 chars are
// ALWAYS the 40-char hex on-chain):
//   USDC  = 5553444300000000000000000000000000000000
//   RLUSD = 524C555344000000000000000000000000000000
// =============================================================================

/// Lazily initialized known USDC (Circle native) deployment on XRPL mainnet.
/// Issuer VERIFIED via Circle blog/docs (per XRPL implementation brief).
#[cfg(feature = "xrpl")]
static USDC_XRPL: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            // currency=USDC, issuer=rGm7WCVp9gb4jZHWTEtGUr4dd74z2XuWhE (VERIFIED, Circle)
            address: MixedAddress::Xrpl(
                "5553444300000000000000000000000000000000.rGm7WCVp9gb4jZHWTEtGUr4dd74z2XuWhE"
                    .to_string(),
            ),
            network: Network::Xrpl,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC (Circle native) deployment on XRPL testnet.
/// Issuer VERIFIED via Circle quickstart (per XRPL implementation brief).
#[cfg(feature = "xrpl")]
static USDC_XRPL_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            // currency=USDC, issuer=rHuGNhqTG32mfmAvWA8hUyWRLV3tCSwKQt (VERIFIED, Circle)
            address: MixedAddress::Xrpl(
                "5553444300000000000000000000000000000000.rHuGNhqTG32mfmAvWA8hUyWRLV3tCSwKQt"
                    .to_string(),
            ),
            network: Network::XrplTestnet,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known RLUSD deployment on XRPL mainnet.
/// Issuer VERIFIED via RippleX / xrpscan (per XRPL implementation brief).
/// Surfaced as an additional asset (not the USDCDeployment `by_network` getter).
#[cfg(feature = "xrpl")]
pub(crate) static RLUSD_XRPL: Lazy<TokenAsset> = Lazy::new(|| TokenAsset {
    // currency=RLUSD, issuer=rMxCKbEDwqr76QuheSUMdEGf4B9xJ8m5De (VERIFIED, RippleX)
    address: MixedAddress::Xrpl(
        "524C555344000000000000000000000000000000.rMxCKbEDwqr76QuheSUMdEGf4B9xJ8m5De".to_string(),
    ),
    network: Network::Xrpl,
});

/// Lazily initialized known RLUSD deployment on XRPL testnet.
/// TODO(UNVERIFIED): issuer rQhWct2fv4Vc4KRjRgMrxa8xPN9Zx9iLKV is sourced from
/// official Ripple docs (a JS SPA, attributed via search not direct render).
/// Run a live `account_lines`/`ledger_data` against
/// https://s.altnet.rippletest.net:51234/ to double-confirm before relying on it.
#[cfg(feature = "xrpl")]
pub(crate) static RLUSD_XRPL_TESTNET: Lazy<TokenAsset> = Lazy::new(|| TokenAsset {
    // currency=RLUSD, issuer=rQhWct2fv4Vc4KRjRgMrxa8xPN9Zx9iLKV (UNVERIFIED - confirm live)
    address: MixedAddress::Xrpl(
        "524C555344000000000000000000000000000000.rQhWct2fv4Vc4KRjRgMrxa8xPN9Zx9iLKV".to_string(),
    ),
    network: Network::XrplTestnet,
});

/// Native XRP "asset" sentinel on XRPL mainnet.
/// XRP is the native token (6 dp, integer drops). VERIFIED (xrpl.org currency-formats).
#[cfg(feature = "xrpl")]
pub(crate) static XRP_XRPL: Lazy<TokenAsset> = Lazy::new(|| TokenAsset {
    address: MixedAddress::Xrpl("XRP".to_string()),
    network: Network::Xrpl,
});

/// Native XRP "asset" sentinel on XRPL testnet.
#[cfg(feature = "xrpl")]
pub(crate) static XRP_XRPL_TESTNET: Lazy<TokenAsset> = Lazy::new(|| TokenAsset {
    address: MixedAddress::Xrpl("XRP".to_string()),
    network: Network::XrplTestnet,
});

/// Lazily initialized known USDC deployment on Fogo mainnet as [`USDCDeployment`].
static USDC_FOGO: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("uSd2czE61Evaf76RNbq4KPpXnkiL3irdzgLFUMe3NoG").unwrap(),
            ),
            network: Network::Fogo,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC deployment on Fogo testnet as [`USDCDeployment`].
static USDC_FOGO_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("ELNbJ1RtERV2fjtuZjbTscDekWhVzkQ1LjmiPsxp5uND").unwrap(),
            ),
            network: Network::FogoTestnet,
        },
        decimals: 6,
        eip712: None,
    })
});

/// Lazily initialized known USDC deployment on Algorand mainnet as [`USDCDeployment`].
/// Note: Algorand uses Asset IDs (ASA IDs) instead of contract addresses.
/// USDC ASA ID on mainnet: 31566704
#[cfg(feature = "algorand")]
static USDC_ALGORAND: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Algorand("31566704".to_string()),
            network: Network::Algorand,
        },
        decimals: 6,
        eip712: None, // Algorand uses atomic transactions, not EIP-712
    })
});

/// Lazily initialized known USDC deployment on Algorand testnet as [`USDCDeployment`].
/// Note: Algorand uses Asset IDs (ASA IDs) instead of contract addresses.
/// USDC ASA ID on testnet: 10458941
#[cfg(feature = "algorand")]
static USDC_ALGORAND_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Algorand("10458941".to_string()),
            network: Network::AlgorandTestnet,
        },
        decimals: 6,
        eip712: None, // Algorand uses atomic transactions, not EIP-712
    })
});

/// Lazily initialized known USDC deployment on Sui mainnet as [`USDCDeployment`].
/// Note: Sui uses object type IDs (package::module::Type) for tokens.
/// Native Circle USDC on Sui mainnet.
#[cfg(feature = "sui")]
static USDC_SUI: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Sui(
                "0xdba34672e30cb065b1f93e3ab55318768fd6fef66c15942c9f7cb846e2f900e7::usdc::USDC"
                    .to_string(),
            ),
            network: Network::Sui,
        },
        decimals: 6,
        eip712: None, // Sui uses BCS serialization, not EIP-712
    })
});

/// Lazily initialized known USDC deployment on Sui testnet as [`USDCDeployment`].
/// Native Circle USDC on Sui testnet.
#[cfg(feature = "sui")]
static USDC_SUI_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Sui(
                "0xa1ec7fc00a6f40db9693ad1415d0c193ad3906494428cf252621037bd7117e29::usdc::USDC"
                    .to_string(),
            ),
            network: Network::SuiTestnet,
        },
        decimals: 6,
        eip712: None, // Sui uses BCS serialization, not EIP-712
    })
});

/// Lazily initialized known USDC.e deployment on SKALE Base mainnet as [`USDCDeployment`].
/// SKALE Base is an L3 on Base with native EIP-3009 support and gasless transactions (CREDIT).
/// On-chain name() returns "Bridged USDC (SKALE Bridge)" which is the correct EIP-712 domain name.
static USDC_SKALE_BASE: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x85889c8c714505E0c94b30fcfcF64fE3Ac8FCb20").into(),
            network: Network::SkaleBase,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Bridged USDC (SKALE Bridge)".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC.e deployment on SKALE Base Sepolia testnet as [`USDCDeployment`].
/// SKALE Base Sepolia is an L3 on Base Sepolia with native EIP-3009 support and gasless transactions.
/// On-chain name() returns "Bridged USDC (SKALE Bridge)" which is the correct EIP-712 domain name.
static USDC_SKALE_BASE_SEPOLIA: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x2e08028E3C4c2356572E096d8EF835cD5C6030bD").into(),
            network: Network::SkaleBaseSepolia,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Bridged USDC (SKALE Bridge)".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Scroll mainnet as [`USDCDeployment`].
/// Scroll is a zkEVM L2 on Ethereum with native EIP-3009 support.
/// TODO: verify Scroll USDC EIP-3009 domain name/version on-chain before merchant use.
/// Current values (name "USD Coin", version "2") are sourced from contract inspection;
/// confirm via eth_call to token.name() and token.version() on chain ID 534352.
static USDC_SCROLL: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x06eFdBFf2a14a7c8E15944D1F4A48F9F95F663A4").into(),
            network: Network::Scroll,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Arc mainnet USDC: ERC-20 precision is 6; native gas precision is 18.
static USDC_ARC: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x3600000000000000000000000000000000000000").into(),
            network: Network::Arc,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Lazily initialized known USDC deployment on Arc testnet as [`USDCDeployment`].
///
/// USDC is Arc's NATIVE gas token and is reached through this ERC-20 interface
/// at the same time; the two views share one balance and differ only in
/// precision (18 native, 6 here). A payment moves the 6-decimal units, so this
/// entry -- and every amount the x402 protocol carries for Arc -- is the
/// 6-decimal view.
///
/// The name here is NOT cosmetic: `scripts/stablecoin_matrix.py` classifies a
/// deployment by looking for `TESTNET`/`SEPOLIA`/... INSIDE the static's name
/// (`stablecoin_matrix.py:49`). Named `USDC_ARC`, this testnet would be
/// counted among the mainnets and nothing in the build would object.
///
/// Measured against the chain on 2026-09-16 at block 62,335,077:
/// `decimals()` = 6, `name()` = "USDC", `version()` = "2", and a
/// `DOMAIN_SEPARATOR()` that is exactly what these three fields plus chain id
/// 5042002 recompute to locally. That separator is written down once, as
/// `ARC_USDC_DOMAIN_SEPARATOR` in `chain/evm.rs`, and
/// `arc_usdc_domain_separator_is_the_one_the_contract_publishes` fails the
/// moment any of the four fields moves. The contract is a PROXY, so revalidate
/// before switching the network on: the implementation behind it can change.
static USDC_ARC_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x3600000000000000000000000000000000000000").into(),
            network: Network::ArcTestnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDC".into(),
            version: "2".into(),
        }),
    })
});

/// Bridged USDC (`USDC.e`) on HashKey Chain mainnet, the address the official
/// HashKey token list publishes. A FiatToken proxy with both
/// `transferWithAuthorization` variants.
///
/// Read from the contract on 2026-10-29 at block 29,475,689 through
/// `https://mainnet.hsk.xyz`: `name()` = "Bridged USDC", `version()` = "2",
/// `decimals()` = 6, and `DOMAIN_SEPARATOR()` = `0x78101f50…a507259d`, which
/// these fields plus chain id 177 recompute to exactly. The separator is
/// pinned in `chain::evm` (`hashkey_usdc_domain_separators_are_the_ones_the_contracts_publish`):
/// the name is "Bridged USDC", not "USD Coin", and a signature over the other
/// one recovers a different address.
static USDC_HASHKEY: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x054ed45810DbBAb8B27668922D110669c9D88D0a").into(),
            network: Network::HashKey,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Bridged USDC".into(),
            version: "2".into(),
        }),
    })
});

/// USDC on HashKey Chain testnet, the token the HSP sandbox pins. Not in the
/// official token list (which lists mainnet only).
///
/// Read from the contract on 2026-10-29 at block 35,055,934 through
/// `https://testnet.hsk.xyz`: `name()` = "USD Coin", `version()` = "2",
/// `decimals()` = 6, `DOMAIN_SEPARATOR()` = `0x4b73b8fe…be71d09`, which these
/// fields plus chain id 133 recompute to exactly (pinned in `chain::evm`). The
/// testnet's other USDC, "Bridged USDC" at `0x18Ec8e93…69FD4Dfa2`, is not
/// registered: one USDC per network.
static USDC_HASHKEY_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| {
    USDCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x8FE3cB719Ee4410E236Cd6b72ab1fCDC06eF53c6").into(),
            network: Network::HashKeyTestnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD Coin".into(),
            version: "2".into(),
        }),
    })
});

/// A known USDC deployment as a wrapper around [`TokenDeployment`].
#[derive(Clone, Debug)]
pub struct USDCDeployment(pub TokenDeployment);

impl Deref for USDCDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&USDCDeployment> for TokenDeployment {
    fn from(deployment: &USDCDeployment) -> Self {
        deployment.0.clone()
    }
}

impl From<USDCDeployment> for Vec<TokenAsset> {
    fn from(deployment: USDCDeployment) -> Self {
        vec![deployment.asset.clone()]
    }
}

impl From<&USDCDeployment> for Vec<TokenAsset> {
    fn from(deployment: &USDCDeployment) -> Self {
        vec![deployment.asset.clone()]
    }
}

impl USDCDeployment {
    /// Return the known USDC deployment for the given network, if one exists.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static USDCDeployment> {
        match network.borrow() {
            Network::BaseSepolia => Some(&USDC_BASE_SEPOLIA),
            Network::Base => Some(&USDC_BASE),
            Network::XdcMainnet => Some(&USDC_XDC),
            Network::AvalancheFuji => Some(&USDC_AVALANCHE_FUJI),
            Network::Avalanche => Some(&USDC_AVALANCHE),
            Network::Solana => Some(&USDC_SOLANA),
            Network::SolanaDevnet => Some(&USDC_SOLANA_DEVNET),
            Network::PolygonAmoy => Some(&USDC_POLYGON_AMOY),
            Network::Polygon => Some(&USDC_POLYGON),
            Network::Optimism => Some(&USDC_OPTIMISM),
            Network::OptimismSepolia => Some(&USDC_OPTIMISM_SEPOLIA),
            Network::Celo => Some(&USDC_CELO),
            Network::CeloSepolia => Some(&USDC_CELO_SEPOLIA),
            Network::HyperEvm => Some(&USDC_HYPEREVM),
            Network::HyperEvmTestnet => Some(&USDC_HYPEREVM_TESTNET),
            Network::Sei => Some(&USDC_SEI),
            Network::SeiTestnet => Some(&USDC_SEI_TESTNET),
            Network::Ethereum => Some(&USDC_ETHEREUM),
            Network::EthereumSepolia => Some(&USDC_ETHEREUM_SEPOLIA),
            Network::Arbitrum => Some(&USDC_ARBITRUM),
            Network::ArbitrumSepolia => Some(&USDC_ARBITRUM_SEPOLIA),
            Network::Unichain => Some(&USDC_UNICHAIN),
            Network::UnichainSepolia => Some(&USDC_UNICHAIN_SEPOLIA),
            Network::Monad => Some(&USDC_MONAD),
            Network::Bsc => Some(&USDC_BSC),
            Network::Near => Some(&USDC_NEAR),
            Network::NearTestnet => Some(&USDC_NEAR_TESTNET),
            Network::Stellar => Some(&USDC_STELLAR),
            #[cfg(feature = "hedera")]
            Network::Hedera => Some(&USDC_HEDERA),
            #[cfg(feature = "hedera")]
            Network::HederaTestnet => Some(&USDC_HEDERA_TESTNET),
            Network::StellarTestnet => Some(&USDC_STELLAR_TESTNET),
            #[cfg(feature = "xrpl")]
            Network::Xrpl => Some(&USDC_XRPL),
            #[cfg(feature = "xrpl")]
            Network::XrplTestnet => Some(&USDC_XRPL_TESTNET),
            Network::Fogo => Some(&USDC_FOGO),
            Network::FogoTestnet => Some(&USDC_FOGO_TESTNET),
            #[cfg(feature = "algorand")]
            Network::Algorand => Some(&USDC_ALGORAND),
            #[cfg(feature = "algorand")]
            Network::AlgorandTestnet => Some(&USDC_ALGORAND_TESTNET),
            #[cfg(feature = "sui")]
            Network::Sui => Some(&USDC_SUI),
            #[cfg(feature = "sui")]
            Network::SuiTestnet => Some(&USDC_SUI_TESTNET),
            Network::SkaleBase => Some(&USDC_SKALE_BASE),
            Network::SkaleBaseSepolia => Some(&USDC_SKALE_BASE_SEPOLIA),
            Network::Scroll => Some(&USDC_SCROLL),
            // Robinhood Chain has NO Circle USDC (native or bridged); Paxos
            // USDG is the settlement stablecoin there (see USDGDeployment).
            Network::Robinhood => None,
            Network::RobinhoodTestnet => None,
            Network::Arc => Some(&USDC_ARC),
            Network::ArcTestnet => Some(&USDC_ARC_TESTNET),
            Network::HashKey => Some(&USDC_HASHKEY),
            Network::HashKeyTestnet => Some(&USDC_HASHKEY_TESTNET),
        }
    }
}

// ============================================================================
// EURC (Euro Coin) Deployments - Circle
// ============================================================================

/// EURC deployment on Ethereum mainnet.
static EURC_ETHEREUM: Lazy<EURCDeployment> = Lazy::new(|| {
    EURCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x1aBaEA1f7C830bD89Acc67eC4af516284b1bC33c").into(),
            network: Network::Ethereum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Euro Coin".into(),
            version: "2".into(),
        }),
    })
});

/// EURC deployment on Base mainnet.
/// NOTE: Base EURC uses "EURC" as EIP-712 domain name (NOT "Euro Coin" like on Ethereum/Avalanche)
static EURC_BASE: Lazy<EURCDeployment> = Lazy::new(|| {
    EURCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x60a3E35Cc302bFA44Cb288Bc5a4F316Fdb1adb42").into(),
            network: Network::Base,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "EURC".into(),
            version: "2".into(),
        }),
    })
});

/// EURC deployment on Avalanche mainnet.
static EURC_AVALANCHE: Lazy<EURCDeployment> = Lazy::new(|| {
    EURCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xC891EB4cbdEFf6e073e859e987815Ed1505c2ACD").into(),
            network: Network::Avalanche,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Euro Coin".into(),
            version: "2".into(),
        }),
    })
});

/// Circle EURC on Arc mainnet. Amounts are euros with six decimals; gas is USDC.
static EURC_ARC: Lazy<EURCDeployment> = Lazy::new(|| {
    EURCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xbEf5f6d51CB62b58e6A8f77868681825C6fe21c1").into(),
            network: Network::Arc,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "EURC".into(),
            version: "2".into(),
        }),
    })
});

/// Circle EURC on Arc testnet, independently checked against its on-chain domain.
static EURC_ARC_TESTNET: Lazy<EURCDeployment> = Lazy::new(|| {
    EURCDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x89B50855Aa3bE2F677cD6303Cec089B5F319D72a").into(),
            network: Network::ArcTestnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "EURC".into(),
            version: "2".into(),
        }),
    })
});

/// A known EURC (Euro Coin) deployment as a wrapper around [`TokenDeployment`].
#[derive(Clone, Debug)]
pub struct EURCDeployment(pub TokenDeployment);

impl Deref for EURCDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&EURCDeployment> for TokenDeployment {
    fn from(deployment: &EURCDeployment) -> Self {
        deployment.0.clone()
    }
}

impl EURCDeployment {
    /// Return the known EURC deployment for the given network.
    ///
    /// Returns `None` if EURC is not deployed on the specified network.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static EURCDeployment> {
        match network.borrow() {
            Network::Ethereum => Some(&EURC_ETHEREUM),
            Network::Base => Some(&EURC_BASE),
            Network::Avalanche => Some(&EURC_AVALANCHE),
            Network::Arc => Some(&EURC_ARC),
            Network::ArcTestnet => Some(&EURC_ARC_TESTNET),
            _ => None,
        }
    }

    /// Return all networks where EURC is deployed.
    pub fn supported_networks() -> &'static [Network] {
        &[Network::Ethereum, Network::Base, Network::Avalanche, Network::Arc, Network::ArcTestnet]
    }
}

// ============================================================================
// AUSD (Agora USD) Deployments - Agora Finance
// Uses deterministic CREATE2 address: 0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a
//
// EIP-712 domain: ("Agora Dollar", "1") on all six EVM chains below -- what
// `eip712Domain()` answers and what reproduces `DOMAIN_SEPARATOR()` (read
// 2026-10-30). `name()` answers "AUSD",
// which is not the domain name; Ethereum, Polygon, Arbitrum, Avalanche and Monad
// carried "AUSD" through 2.52.0 (`chain::evm`, `static_eip712_domain_tests`).
// ============================================================================

/// AUSD deployment on Ethereum mainnet.
static AUSD_ETHEREUM: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Ethereum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on Polygon mainnet.
static AUSD_POLYGON: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Polygon,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on Arbitrum mainnet.
static AUSD_ARBITRUM: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Arbitrum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on Avalanche mainnet.
static AUSD_AVALANCHE: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Avalanche,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on Monad mainnet.
static AUSD_MONAD: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Monad,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on BSC mainnet.
/// Note: On-chain EIP-712 domain uses "Agora Dollar" as the name.
static AUSD_BSC: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into(),
            network: Network::Bsc,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Agora Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// AUSD deployment on Solana mainnet (Token2022).
/// Address: AUSD1jCcCyPLybk1YnvPWsHQSrZ46dxwoMniN4N2UEB9
/// Extensions read on-chain 2026-09-13: MintCloseAuthority, PermanentDelegate,
/// TransferFeeConfig (0 bps, maximumFee 1_000_000), ConfidentialTransferMint,
/// ConfidentialTransferFeeConfig, TransferHook (no program set), MetadataPointer,
/// TokenMetadata. The transfer fee is re-read on every verify, see
/// `transfer_fee_upper_bound` in `chain/solana.rs`.
static AUSD_SOLANA: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("AUSD1jCcCyPLybk1YnvPWsHQSrZ46dxwoMniN4N2UEB9").unwrap(),
            ),
            network: Network::Solana,
        },
        decimals: 6,
        eip712: None, // Not needed for Solana - uses fee-payer model
    })
});

/// AUSD deployment on Sui mainnet.
/// Coin type: 0x2053d08c1e2bd02791056171aab0fd12bd7cd7efad2ab8f6b9c8902f14df2ff2::ausd::AUSD
/// Uses sponsored transactions (facilitator pays gas).
#[cfg(feature = "sui")]
static AUSD_SUI: Lazy<AUSDDeployment> = Lazy::new(|| {
    AUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Sui(
                "0x2053d08c1e2bd02791056171aab0fd12bd7cd7efad2ab8f6b9c8902f14df2ff2::ausd::AUSD"
                    .to_string(),
            ),
            network: Network::Sui,
        },
        decimals: 6,
        eip712: None, // Not needed for Sui - uses sponsored transactions
    })
});

/// A known AUSD (Agora USD) deployment as a wrapper around [`TokenDeployment`].
#[derive(Clone, Debug)]
pub struct AUSDDeployment(pub TokenDeployment);

impl Deref for AUSDDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&AUSDDeployment> for TokenDeployment {
    fn from(deployment: &AUSDDeployment) -> Self {
        deployment.0.clone()
    }
}

impl AUSDDeployment {
    /// Return the known AUSD deployment for the given network.
    ///
    /// Returns `None` if AUSD is not deployed on the specified network.
    /// Note: AUSD uses CREATE2, so address is same on all supported EVM chains.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static AUSDDeployment> {
        match network.borrow() {
            Network::Ethereum => Some(&AUSD_ETHEREUM),
            Network::Polygon => Some(&AUSD_POLYGON),
            Network::Arbitrum => Some(&AUSD_ARBITRUM),
            Network::Avalanche => Some(&AUSD_AVALANCHE),
            Network::Monad => Some(&AUSD_MONAD),
            Network::Bsc => Some(&AUSD_BSC),
            Network::Solana => Some(&AUSD_SOLANA),
            #[cfg(feature = "sui")]
            Network::Sui => Some(&AUSD_SUI),
            _ => None,
        }
    }

    /// Return all networks where AUSD is deployed.
    /// EVM chains use EIP-3009, Solana uses Token2022 fee-payer model, Sui uses sponsored txs.
    #[cfg(feature = "sui")]
    pub fn supported_networks() -> &'static [Network] {
        &[
            Network::Ethereum,
            Network::Polygon,
            Network::Arbitrum,
            Network::Avalanche,
            Network::Monad,
            Network::Bsc,
            Network::Solana,
            Network::Sui,
        ]
    }

    /// Return all networks where AUSD is deployed.
    /// EVM chains use EIP-3009, Solana uses Token2022 fee-payer model.
    #[cfg(not(feature = "sui"))]
    pub fn supported_networks() -> &'static [Network] {
        &[
            Network::Ethereum,
            Network::Polygon,
            Network::Arbitrum,
            Network::Avalanche,
            Network::Monad,
            Network::Bsc,
            Network::Solana,
        ]
    }
}

// ============================================================================
// PYUSD (PayPal USD) Deployments - PayPal/Paxos
// ============================================================================

/// PYUSD deployment on Ethereum mainnet.
static PYUSD_ETHEREUM: Lazy<PYUSDDeployment> = Lazy::new(|| {
    PYUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x6c3ea9036406852006290770BEdFcAbA0e23A0e8").into(),
            network: Network::Ethereum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "PayPal USD".into(),
            version: "1".into(),
        }),
    })
});

/// PYUSD deployment on Solana mainnet (Token-2022).
/// Mint: 2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo
/// Extensions read on-chain 2026-09-13: MintCloseAuthority, PermanentDelegate,
/// TransferFeeConfig (0 bps, maximumFee 0), ConfidentialTransferMint,
/// ConfidentialTransferFeeConfig, TransferHook (no program set), MetadataPointer,
/// TokenMetadata. Same shape as AUSD_SOLANA: only the public TransferChecked
/// path is accepted, and the transfer fee is re-read on every verify, see
/// `transfer_fee_upper_bound` in `chain/solana.rs`.
static PYUSD_SOLANA: Lazy<PYUSDDeployment> = Lazy::new(|| {
    PYUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo").unwrap(),
            ),
            network: Network::Solana,
        },
        decimals: 6,
        eip712: None, // Not needed for Solana - uses fee-payer model
    })
});

/// PYUSD deployment on Solana devnet (Token-2022), the Paxos sandbox mint.
/// Mint: CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM, read on-chain 2026-09-13:
/// decimals 6 and the same extension set as mainnet (fee 0 bps, maximumFee 0).
static PYUSD_SOLANA_DEVNET: Lazy<PYUSDDeployment> = Lazy::new(|| {
    PYUSDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: MixedAddress::Solana(
                Pubkey::from_str("CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM").unwrap(),
            ),
            network: Network::SolanaDevnet,
        },
        decimals: 6,
        eip712: None, // Not needed for Solana - uses fee-payer model
    })
});

/// A known PYUSD (PayPal USD) deployment as a wrapper around [`TokenDeployment`].
#[derive(Clone, Debug)]
pub struct PYUSDDeployment(pub TokenDeployment);

impl Deref for PYUSDDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&PYUSDDeployment> for TokenDeployment {
    fn from(deployment: &PYUSDDeployment) -> Self {
        deployment.0.clone()
    }
}

impl PYUSDDeployment {
    /// Return the known PYUSD deployment for the given network.
    ///
    /// Returns `None` if PYUSD is not deployed on the specified network.
    /// Ethereum uses EIP-3009 (v,r,s variant); Solana uses the Token-2022 fee-payer model.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static PYUSDDeployment> {
        match network.borrow() {
            Network::Ethereum => Some(&PYUSD_ETHEREUM),
            Network::Solana => Some(&PYUSD_SOLANA),
            Network::SolanaDevnet => Some(&PYUSD_SOLANA_DEVNET),
            _ => None,
        }
    }

    /// Return all networks where PYUSD is deployed.
    pub fn supported_networks() -> &'static [Network] {
        &[Network::Ethereum, Network::Solana, Network::SolanaDevnet]
    }
}

// ============================================================================
// USDT (Tether USD / USDT0) Deployments - Tether via LayerZero OFT
// ============================================================================

/// USDT0 deployment on Arbitrum mainnet.
/// Contract: 0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9
/// EIP-712 name: "USD₮0" (with TUGRIK SIGN Unicode character)
static USDT_ARBITRUM: Lazy<USDTDeployment> = Lazy::new(|| {
    USDTDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9").into(),
            network: Network::Arbitrum,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD\u{20AE}0".into(), // USD₮0 (TUGRIK SIGN)
            version: "1".into(),
        }),
    })
});

/// USDT deployment on Celo mainnet.
/// Contract: 0x48065fbBE25f71C9282ddf5e1cD6D6A887483D5e
/// EIP-712 name: "Tether USD" (standard Tether name on Celo)
static USDT_CELO: Lazy<USDTDeployment> = Lazy::new(|| {
    USDTDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x48065fbBE25f71C9282ddf5e1cD6D6A887483D5e").into(),
            network: Network::Celo,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Tether USD".into(),
            version: "1".into(),
        }),
    })
});

/// USDT0 deployment on Optimism mainnet.
/// Contract: 0x01bff41798a0bcf287b996046ca68b395dbc1071
/// EIP-712 name: "USD₮0" (with TUGRIK SIGN Unicode character)
static USDT_OPTIMISM: Lazy<USDTDeployment> = Lazy::new(|| {
    USDTDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x01bff41798a0bcf287b996046ca68b395dbc1071").into(),
            network: Network::Optimism,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USD\u{20AE}0".into(), // USD₮0 (TUGRIK SIGN)
            version: "1".into(),
        }),
    })
});

/// USDT0 deployment on Monad mainnet.
/// Contract: 0xe7cd86e13AC4309349F30B3435a9d337750fC82D
/// EIP-712 name: "USDT0", plain ASCII -- NOT the "USD₮0" of Arbitrum and
/// Optimism, which this entry carried through 2.52.0. `version()` reverts; only
/// ("USDT0", "1") reproduces its `DOMAIN_SEPARATOR()` (`chain::evm`,
/// `static_eip712_domain_tests`).
static USDT_MONAD: Lazy<USDTDeployment> = Lazy::new(|| {
    USDTDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xe7cd86e13AC4309349F30B3435a9d337750fC82D").into(),
            network: Network::Monad,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "USDT0".into(),
            version: "1".into(),
        }),
    })
});

/// A known USDT (Tether USD / USDT0) deployment as a wrapper around [`TokenDeployment`].
///
/// USDT0 is Tether's omnichain stablecoin launched in January 2025 using LayerZero OFT.
/// It supports EIP-3009 `transferWithAuthorization` for gasless transfers.
#[derive(Clone, Debug)]
pub struct USDTDeployment(pub TokenDeployment);

impl Deref for USDTDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&USDTDeployment> for TokenDeployment {
    fn from(deployment: &USDTDeployment) -> Self {
        deployment.0.clone()
    }
}

impl USDTDeployment {
    /// Return the known USDT deployment for the given network.
    ///
    /// Returns `None` if USDT is not deployed on the specified network.
    /// Note: USDT0 (EIP-3009 compatible) is on Arbitrum, Celo, Optimism, and Monad.
    /// Legacy USDT on Ethereum does NOT support EIP-3009.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static USDTDeployment> {
        match network.borrow() {
            Network::Arbitrum => Some(&USDT_ARBITRUM),
            Network::Celo => Some(&USDT_CELO),
            Network::Optimism => Some(&USDT_OPTIMISM),
            Network::Monad => Some(&USDT_MONAD),
            _ => None,
        }
    }

    /// Return all networks where USDT0 is deployed with EIP-3009 support.
    pub fn supported_networks() -> &'static [Network] {
        &[
            Network::Arbitrum,
            Network::Celo,
            Network::Optimism,
            Network::Monad,
        ]
    }
}

// ============================================================================
// USDG (Global Dollar) Deployments - Paxos
// ============================================================================

/// USDG deployment on Robinhood Chain mainnet.
/// Contract: 0x5fc5360D0400a0Fd4f2af552ADD042D716F1d168 (Paxos-issued, listed
/// at https://docs.paxos.com/guides/stablecoin/usdg/mainnet).
/// EIP-712 domain verified against on-chain DOMAIN_SEPARATOR(): name
/// "Global Dollar", version "1". The contract's version() getter reverts
/// (Paxos facet dispatcher), so this static entry is REQUIRED - the on-chain
/// fallback in assert_domain cannot resolve the version for this token.
static USDG_ROBINHOOD: Lazy<USDGDeployment> = Lazy::new(|| {
    USDGDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x5fc5360D0400a0Fd4f2af552ADD042D716F1d168").into(),
            network: Network::Robinhood,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Global Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// USDG deployment on Robinhood Chain testnet.
/// Contract: 0x7E955252E15c84f5768B83c41a71F9eba181802F (listed at
/// https://docs.paxos.com/guides/stablecoin/usdg/testnet).
/// EIP-712 domain verified against on-chain DOMAIN_SEPARATOR().
static USDG_ROBINHOOD_TESTNET: Lazy<USDGDeployment> = Lazy::new(|| {
    USDGDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0x7E955252E15c84f5768B83c41a71F9eba181802F").into(),
            network: Network::RobinhoodTestnet,
        },
        decimals: 6,
        eip712: Some(TokenDeploymentEip712 {
            name: "Global Dollar".into(),
            version: "1".into(),
        }),
    })
});

/// A known USDG (Global Dollar) deployment as a wrapper around [`TokenDeployment`].
///
/// USDG is Paxos' USD stablecoin (Global Dollar Network). It supports EIP-3009
/// `transferWithAuthorization` in both the v,r,s and bytes signature variants,
/// verified against the TokenExtensionsFacet source on Robinhood Chain.
#[derive(Clone, Debug)]
pub struct USDGDeployment(pub TokenDeployment);

impl Deref for USDGDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&USDGDeployment> for TokenDeployment {
    fn from(deployment: &USDGDeployment) -> Self {
        deployment.0.clone()
    }
}

impl USDGDeployment {
    /// Return the known USDG deployment for the given network.
    ///
    /// Returns `None` if USDG is not deployed on the specified network.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static USDGDeployment> {
        match network.borrow() {
            Network::Robinhood => Some(&USDG_ROBINHOOD),
            Network::RobinhoodTestnet => Some(&USDG_ROBINHOOD_TESTNET),
            _ => None,
        }
    }

    /// Return all networks where USDG is deployed.
    pub fn supported_networks() -> &'static [Network] {
        &[Network::Robinhood, Network::RobinhoodTestnet]
    }
}

// ============================================================================
// CAUD (Cloud AUD) Deployments
// ============================================================================

/// CAUD on Polygon mainnet: 0xB1EF313E3119e13f827E14D7c90E03180ac828ed,
/// `decimals()` 8, `symbol()` "CAUD", `name()` "Cloud AUD"; 1 CAUD is one
/// Australian dollar.
///
/// The token implements neither EIP-3009 (`transferWithAuthorization`,
/// `receiveWithAuthorization`) nor EIP-2612 (`permit`), so `exact` moves it
/// through Permit2 only (`crate::permit2::exact`): `eip712` is `None`, and
/// no EIP-3009 call is ever built for it.
static CAUD_POLYGON: Lazy<CAUDDeployment> = Lazy::new(|| {
    CAUDDeployment(TokenDeployment {
        asset: TokenAsset {
            address: address!("0xB1EF313E3119e13f827E14D7c90E03180ac828ed").into(),
            network: Network::Polygon,
        },
        decimals: 8,
        eip712: None,
    })
});

/// A known CAUD deployment as a wrapper around [`TokenDeployment`].
#[derive(Clone, Debug)]
pub struct CAUDDeployment(pub TokenDeployment);

impl Deref for CAUDDeployment {
    type Target = TokenDeployment;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&CAUDDeployment> for TokenDeployment {
    fn from(deployment: &CAUDDeployment) -> Self {
        deployment.0.clone()
    }
}

impl CAUDDeployment {
    /// Return the known CAUD deployment for the given network.
    pub fn by_network<N: Borrow<Network>>(network: N) -> Option<&'static CAUDDeployment> {
        match network.borrow() {
            Network::Polygon => Some(&CAUD_POLYGON),
            _ => None,
        }
    }

    /// Return all networks where CAUD is deployed.
    pub fn supported_networks() -> &'static [Network] {
        &[Network::Polygon]
    }
}

// ============================================================================
// Generic Token Deployment Lookup
// ============================================================================

/// Get a token deployment for any supported token type on a given network.
///
/// Returns `None` if the token is not deployed on the specified network.
/// For USDC, this returns `Some` on every network except Robinhood Chain,
/// which has no Circle USDC (its settlement stablecoin is Paxos USDG).
///
/// # Example
/// ```ignore
/// use x402_rs::network::{get_token_deployment, Network};
/// use x402_rs::types::TokenType;
///
/// let deployment = get_token_deployment(Network::Ethereum, TokenType::Eurc);
/// assert!(deployment.is_some());
/// ```
pub fn get_token_deployment(network: Network, token_type: TokenType) -> Option<TokenDeployment> {
    match token_type {
        TokenType::Usdc => USDCDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Eurc => EURCDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Ausd => AUSDDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Pyusd => PYUSDDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Usdt => USDTDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Usdg => USDGDeployment::by_network(network).map(|d| d.0.clone()),
        TokenType::Caud => CAUDDeployment::by_network(network).map(|d| d.0.clone()),
        // XRPL-only tokens: no EVM deployment registry.
        TokenType::Rlusd | TokenType::Xrp | TokenType::Hbar | TokenType::Hts => None,
    }
}

/// Decimals for the token deployed at `asset` on `network`.
///
/// **Use this, not `TokenType::decimals()`.** Decimals are a property of a
/// DEPLOYMENT, not of a token: USDC is 6 decimals nearly everywhere and **18 on
/// BSC**. Anything that scales an amount with a per-token constant is wrong on
/// BSC by a factor of 10^12 — and wrong in the direction that makes a total look
/// enormous rather than obviously broken.
///
/// Matching is case-insensitive because addresses reach us in mixed EIP-55
/// checksum form from some clients and lowercased from others.
///
/// Returns `None` when the asset is not one we have registered, so a caller can
/// say "unknown" instead of guessing 6 and being confidently wrong.
pub fn decimals_for_asset(network: Network, asset: &str) -> Option<u8> {
    if network.is_hedera() && asset == "0.0.0" { return Some(8); }
    #[cfg(feature = "hedera")]
    if network.is_hedera() {
        if let Some(decimals) = crate::chain::hedera::asset_decimals(network, asset) { return Some(decimals); }
    }
    let needle = asset.trim().to_ascii_lowercase();
    TokenType::all().iter().find_map(|token_type| {
        let deployment = get_token_deployment(network, *token_type)?;
        (deployment.asset.address.to_string().to_ascii_lowercase() == needle)
            .then_some(deployment.decimals)
    })
}

/// Check if a token type is supported on a given network.
///
/// # Example
/// ```ignore
/// use x402_rs::network::{is_token_supported, Network};
/// use x402_rs::types::TokenType;
///
/// assert!(is_token_supported(Network::Ethereum, TokenType::Usdc));
/// assert!(is_token_supported(Network::Ethereum, TokenType::Eurc));
/// assert!(!is_token_supported(Network::Solana, TokenType::Eurc)); // EURC not on Solana
/// ```
pub fn is_token_supported(network: Network, token_type: TokenType) -> bool {
    get_token_deployment(network, token_type).is_some()
}

/// Get all supported token types for a given network.
///
/// # Example
/// ```ignore
/// use x402_rs::network::{supported_tokens_for_network, Network};
///
/// let tokens = supported_tokens_for_network(Network::Ethereum);
/// // Returns [USDC, EURC, AUSD, PYUSD] for Ethereum
/// ```
pub fn supported_tokens_for_network(network: Network) -> Vec<TokenType> {
    TokenType::all()
        .iter()
        .filter(|&&token| is_token_supported(network, token))
        .copied()
        .collect()
}

/// The tokens `exact` moves through Permit2 and through nothing else
/// (`assetTransferMethod: "permit2"`, [`crate::permit2::exact`]): their
/// contracts have neither EIP-3009 nor EIP-2612. An EIP-3009 payload naming
/// one is refused before anything is asked of the chain. `upto`, which moves
/// every token through Permit2, takes them like any other allow-listed token.
pub const PERMIT2_ONLY_TOKENS: &[TokenType] = &[TokenType::Caud];

/// The Permit2-only token deployed at `asset` on `network`, if it is one.
///
/// EVM addresses compare as 20 bytes, so the letter case of `asset` does not
/// matter.
pub fn permit2_only_token(network: Network, asset: &MixedAddress) -> Option<TokenType> {
    PERMIT2_ONLY_TOKENS.iter().copied().find(|token| {
        get_token_deployment(network, *token).is_some_and(|d| &d.asset.address == asset)
    })
}

/// Discovery for the exact-payment providers backed by this registry.
/// A deployment alone is insufficient: EVM requires ERC-3009, or for a
/// Permit2-only token ([`PERMIT2_ONLY_TOKENS`]) the `exact` Permit2 proxy on
/// that network ([`crate::permit2::exact::is_proxy_deployed_on`]); the native
/// NEAR/Stellar/Algorand/Sui implementations currently accept USDC only.
/// XRPL and Hedera publish their own provider-specific metadata.
pub fn exact_payment_tokens(network: Network) -> Vec<crate::types::SupportedTokenInfo> {
    supported_tokens_for_network(network)
        .into_iter()
        .filter_map(|token| {
            let deployment = get_token_deployment(network, token)?;
            let permit2_only = PERMIT2_ONLY_TOKENS.contains(&token);
            let supported = match NetworkFamily::from(network) {
                NetworkFamily::Evm if permit2_only => {
                    crate::permit2::exact::is_proxy_deployed_on(network)
                }
                NetworkFamily::Evm => deployment.eip712.is_some(),
                NetworkFamily::Solana => !permit2_only,
                _ => token == TokenType::Usdc,
            };
            supported.then(|| crate::types::SupportedTokenInfo {
                token,
                address: deployment.address(),
                decimals: deployment.decimals,
                asset_transfer_method: permit2_only
                    .then_some(crate::types::AssetTransferMethod::Permit2),
            })
        })
        .collect()
}

/// Get all supported networks for a given token type.
///
/// # Example
/// ```ignore
/// use x402_rs::network::{supported_networks_for_token, Network};
/// use x402_rs::types::TokenType;
///
/// let networks = supported_networks_for_token(TokenType::Eurc);
/// // Returns [Ethereum, Base, Avalanche]
/// ```
pub fn supported_networks_for_token(token_type: TokenType) -> Vec<Network> {
    match token_type {
        // Not all networks carry USDC (Robinhood Chain has none), so filter
        // by actual registered deployments instead of assuming variants().
        TokenType::Usdc => Network::variants()
            .iter()
            .filter(|network| USDCDeployment::by_network(*network).is_some())
            .copied()
            .collect(),
        TokenType::Eurc => EURCDeployment::supported_networks().to_vec(),
        TokenType::Ausd => AUSDDeployment::supported_networks().to_vec(),
        TokenType::Pyusd => PYUSDDeployment::supported_networks().to_vec(),
        TokenType::Usdt => USDTDeployment::supported_networks().to_vec(),
        TokenType::Usdg => USDGDeployment::supported_networks().to_vec(),
        TokenType::Caud => CAUDDeployment::supported_networks().to_vec(),
        // XRPL-only tokens: surfaced by the XrplProvider::supported() method.
        TokenType::Rlusd | TokenType::Xrp | TokenType::Hbar | TokenType::Hts => vec![],
    }
}

/// Return the canonical asset addresses (MixedAddress) that the facilitator
/// accepts on this network, aggregating all known stablecoin deployments
/// (USDC, EURC, AUSD, PYUSD, USDT, USDG, CAUD) from this module.
///
/// Used as the **strict allow-list** for asset validation in verify/settle:
/// any `PaymentRequirements.asset` that is not in this list is rejected
/// upfront, without touching the RPC layer. This closes the attack surface
/// where an attacker submits an `asset` pointing at an arbitrary ERC-20
/// (or SPL mint) that happens to expose a similarly-named function but
/// drains funds or bypasses our verification logic.
///
/// Returns an empty `Vec` if no stablecoin is deployed on the given network.
pub fn supported_asset_addresses(network: Network) -> Vec<MixedAddress> {
    let mut addrs: Vec<MixedAddress> = Vec::with_capacity(7);
    if let Some(d) = USDCDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    if let Some(d) = EURCDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    if let Some(d) = AUSDDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    if let Some(d) = PYUSDDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    if let Some(d) = USDTDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    if let Some(d) = USDGDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    // Permit2-only: `exact` refuses an EIP-3009 payload for it
    // (`permit2_only_token`); `upto` takes it like any Permit2 token.
    if let Some(d) = CAUDDeployment::by_network(network) {
        addrs.push(d.0.asset.address.clone());
    }
    addrs
}

/// Return `true` if `asset` is in the strict allow-list for `network`.
///
/// EVM addresses compare canonically (alloy `Address` is 20 raw bytes).
/// Solana / NEAR / Stellar / Algorand / Sui compare on their string form,
/// which is already canonical for each chain.
pub fn is_supported_asset(network: Network, asset: &MixedAddress) -> bool {
    supported_asset_addresses(network)
        .iter()
        .any(|allowed| allowed == asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_discovery_reports_payment_capabilities_not_every_deployment() {
        let names = |network| exact_payment_tokens(network).into_iter().map(|t| t.token).collect::<Vec<_>>();
        assert_eq!(names(Network::Bsc), vec![TokenType::Ausd]);
        // Keep the deployment for address/decimal lookup, even though ERC-3009
        // payments are unavailable. Discovery must not advertise that path.
        assert_eq!(get_token_deployment(Network::Bsc, TokenType::Usdc).unwrap().decimals, 18);
        for network in [Network::Arc, Network::ArcTestnet] {
            assert_eq!(names(network), vec![TokenType::Usdc, TokenType::Eurc]);
        }
        assert_eq!(names(Network::Solana), vec![TokenType::Usdc, TokenType::Ausd, TokenType::Pyusd]);
        assert_eq!(names(Network::SolanaDevnet), vec![TokenType::Usdc, TokenType::Pyusd]);
        for network in [Network::Near, Network::NearTestnet, Network::Fogo, Network::FogoTestnet, Network::Stellar, Network::StellarTestnet] {
            assert_eq!(names(network), vec![TokenType::Usdc]);
            let t = &exact_payment_tokens(network)[0];
            assert_eq!(t.address, get_token_deployment(network, TokenType::Usdc).unwrap().address());
        }
        assert_eq!(exact_payment_tokens(Network::Stellar)[0].decimals, 7);
        // CAUD has no ERC-3009: it is announced only through Permit2, with its
        // own 8 decimals, and only where the `exact` Permit2 proxy is.
        let polygon = exact_payment_tokens(Network::Polygon);
        let caud = polygon
            .iter()
            .find(|t| t.token == TokenType::Caud)
            .expect("CAUD on Polygon");
        assert_eq!(caud.decimals, 8);
        assert_eq!(
            caud.asset_transfer_method,
            Some(crate::types::AssetTransferMethod::Permit2)
        );
        assert!(polygon
            .iter()
            .filter(|t| t.token != TokenType::Caud)
            .all(|t| t.asset_transfer_method.is_none()));
        assert!(
            Network::variants()
                .iter()
                .filter(|n| !crate::permit2::exact::is_proxy_deployed_on(**n))
                .all(|n| exact_payment_tokens(*n)
                    .iter()
                    .all(|t| t.token != TokenType::Caud)),
            "CAUD announced where no exact Permit2 proxy is"
        );
        #[cfg(feature = "sui")]
        for network in [Network::Sui, Network::SuiTestnet] {
            assert_eq!(names(network), vec![TokenType::Usdc]);
        }
        #[cfg(feature = "algorand")]
        for network in [Network::Algorand, Network::AlgorandTestnet] {
            assert_eq!(names(network), vec![TokenType::Usdc]);
        }
    }
    use crate::types::EvmAddress;
    use alloy::primitives::address;

    /// CAUD is Permit2-only on Polygon, in any letter case; the EIP-3009
    /// tokens beside it are not, nor is CAUD's address on another network.
    #[test]
    fn caud_is_the_permit2_only_token_on_polygon() {
        let caud = |hex: &str| MixedAddress::Evm(EvmAddress(hex.parse().unwrap()));
        let checksummed = "0xB1EF313E3119e13f827E14D7c90E03180ac828ed";
        assert_eq!(
            permit2_only_token(Network::Polygon, &caud(checksummed)),
            Some(TokenType::Caud)
        );
        assert_eq!(
            permit2_only_token(Network::Polygon, &caud(&checksummed.to_lowercase())),
            Some(TokenType::Caud)
        );
        assert_eq!(permit2_only_token(Network::Base, &caud(checksummed)), None);
        let usdc = USDCDeployment::by_network(Network::Polygon)
            .unwrap()
            .asset
            .address
            .clone();
        assert_eq!(permit2_only_token(Network::Polygon, &usdc), None);
        let deployment = get_token_deployment(Network::Polygon, TokenType::Caud).unwrap();
        assert_eq!(deployment.decimals, 8);
        assert!(deployment.eip712.is_none(), "CAUD has no EIP-3009 domain");
        assert!(is_supported_asset(Network::Polygon, &caud(checksummed)));
        assert_eq!(decimals_for_asset(Network::Polygon, checksummed), Some(8));
    }

    /// `base-mainnet` names Base, the way `xrpl-mainnet`, `sui-mainnet` and
    /// `scroll-mainnet` already name theirs. Base was the one mainnet without
    /// the alias, so a caller spelling it that way got `400 Invalid network`
    /// from every path-parsed endpoint (`/identity`, `/reputation`). The wire
    /// name does not move: it still serialises as `base`.
    #[test]
    fn base_mainnet_is_an_alias_for_base() {
        assert_eq!(Network::from_str("base-mainnet").unwrap(), Network::Base);
        assert_eq!(Network::from_str("base").unwrap(), Network::Base);
        assert_eq!(resolve_network("base-mainnet"), Some(Network::Base));
        assert_eq!(Network::Base.to_string(), "base");
        assert_eq!(
            serde_json::to_value(Network::Base).unwrap(),
            serde_json::json!("base")
        );
    }

    // ============================================================
    // USDC Deployment Tests
    // ============================================================

    #[test]
    fn test_usdc_available_on_all_networks() {
        // USDC should be available on all networks in variants(),
        // except Robinhood Chain which has no Circle USDC (USDG instead).
        for network in Network::variants() {
            if matches!(network, Network::Robinhood | Network::RobinhoodTestnet) {
                assert!(
                    !is_token_supported(*network, TokenType::Usdc),
                    "Robinhood Chain must NOT claim USDC support"
                );
                continue;
            }
            assert!(
                is_token_supported(*network, TokenType::Usdc),
                "USDC should be supported on {:?}",
                network
            );
            assert!(
                get_token_deployment(*network, TokenType::Usdc).is_some(),
                "USDC deployment should exist for {:?}",
                network
            );
        }
    }

    #[test]
    fn test_usdc_decimals() {
        for network in Network::variants() {
            // No USDC on Robinhood Chain (USDG is its settlement token).
            if matches!(network, Network::Robinhood | Network::RobinhoodTestnet) {
                continue;
            }
            let deployment = get_token_deployment(*network, TokenType::Usdc).unwrap();
            let expected_decimals = match network {
                Network::Stellar | Network::StellarTestnet => 7,
                Network::Bsc => 18, // BSC USDC uses 18 decimals
                _ => 6,
            };
            assert_eq!(
                deployment.decimals, expected_decimals,
                "USDC should have {} decimals on {:?}",
                expected_decimals, network
            );
        }
    }

    #[test]
    fn test_usdc_base_address() {
        let deployment = get_token_deployment(Network::Base, TokenType::Usdc).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913").into())
        );
    }

    // ============================================================
    // EURC Deployment Tests
    // ============================================================

    #[test]
    fn test_eurc_supported_networks() {
        let networks = EURCDeployment::supported_networks();
        assert!(networks.contains(&Network::Ethereum));
        assert!(networks.contains(&Network::Base));
        assert!(networks.contains(&Network::Avalanche));
        assert!(networks.contains(&Network::Arc));
        assert!(networks.contains(&Network::ArcTestnet));
        assert_eq!(networks.len(), 5);
    }

    #[test]
    fn test_eurc_not_on_unsupported_networks() {
        assert!(!is_token_supported(Network::Polygon, TokenType::Eurc));
        assert!(!is_token_supported(Network::Optimism, TokenType::Eurc));
        assert!(get_token_deployment(Network::Polygon, TokenType::Eurc).is_none());
    }

    #[test]
    fn test_eurc_ethereum_address() {
        let deployment = get_token_deployment(Network::Ethereum, TokenType::Eurc).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("1aBaEA1f7C830bD89Acc67eC4af516284b1bC33c").into())
        );
        assert_eq!(deployment.decimals, 6);
    }

    // ============================================================
    // AUSD Deployment Tests (CREATE2 - same address on EVM chains)
    // ============================================================

    #[test]
    fn test_ausd_same_address_all_evm_networks() {
        let expected_address: EvmAddress =
            address!("00000000eFE302BEAA2b3e6e1b18d08D69a9012a").into();
        // Only check EVM networks - Solana has different address format
        let evm_networks = [
            Network::Ethereum,
            Network::Polygon,
            Network::Arbitrum,
            Network::Avalanche,
            Network::Monad,
        ];

        for network in evm_networks {
            let deployment = get_token_deployment(network, TokenType::Ausd).unwrap();
            assert_eq!(
                deployment.asset.address,
                MixedAddress::Evm(expected_address.clone()),
                "AUSD should have same CREATE2 address on {:?}",
                network
            );
        }
    }

    #[test]
    fn test_ausd_supported_networks() {
        let networks = AUSDDeployment::supported_networks();
        assert!(networks.contains(&Network::Ethereum));
        assert!(networks.contains(&Network::Polygon));
        assert!(networks.contains(&Network::Arbitrum));
        assert!(networks.contains(&Network::Avalanche));
        assert!(networks.contains(&Network::Monad));
        assert!(networks.contains(&Network::Solana));
    }

    #[test]
    fn test_ausd_solana_address() {
        let deployment = get_token_deployment(Network::Solana, TokenType::Ausd).unwrap();
        assert!(matches!(deployment.asset.address, MixedAddress::Solana(_)));
        assert_eq!(deployment.decimals, 6);
    }

    // ============================================================
    // PYUSD Deployment Tests (Ethereum + Solana Token-2022)
    // ============================================================

    #[test]
    fn test_pyusd_supported_networks() {
        let networks = PYUSDDeployment::supported_networks();
        assert_eq!(networks.len(), 3);
        assert!(networks.contains(&Network::Ethereum));
        assert!(networks.contains(&Network::Solana));
        assert!(networks.contains(&Network::SolanaDevnet));
    }

    #[test]
    fn test_pyusd_supported_on_solana_not_on_base_or_polygon() {
        assert!(is_token_supported(Network::Solana, TokenType::Pyusd));
        assert!(is_token_supported(Network::SolanaDevnet, TokenType::Pyusd));
        assert!(!is_token_supported(Network::Base, TokenType::Pyusd));
        assert!(!is_token_supported(Network::Polygon, TokenType::Pyusd));
        // Fogo is SVM as well, but there is no PYUSD mint on it.
        assert!(!is_token_supported(Network::Fogo, TokenType::Pyusd));
    }

    #[test]
    fn test_pyusd_solana_address() {
        // Read on-chain 2026-09-13: owner TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb, decimals 6.
        let mint = Pubkey::from_str("2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo").unwrap();
        let deployment = get_token_deployment(Network::Solana, TokenType::Pyusd).unwrap();
        assert!(matches!(deployment.asset.address, MixedAddress::Solana(_)));
        assert_eq!(deployment.asset.address, MixedAddress::Solana(mint));
        assert_eq!(deployment.decimals, 6);
        assert!(deployment.eip712.is_none());
        // verify/settle gate on this allow-list before touching the RPC.
        assert!(is_supported_asset(
            Network::Solana,
            &MixedAddress::Solana(mint)
        ));
    }

    #[test]
    fn test_pyusd_solana_devnet_address() {
        let devnet_mint = Pubkey::from_str("CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM").unwrap();
        let mainnet_mint =
            Pubkey::from_str("2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo").unwrap();
        let deployment = get_token_deployment(Network::SolanaDevnet, TokenType::Pyusd).unwrap();
        assert_eq!(deployment.asset.address, MixedAddress::Solana(devnet_mint));
        assert_eq!(deployment.decimals, 6);
        assert!(is_supported_asset(
            Network::SolanaDevnet,
            &MixedAddress::Solana(devnet_mint)
        ));
        // Each cluster accepts only its own mint.
        assert!(!is_supported_asset(
            Network::SolanaDevnet,
            &MixedAddress::Solana(mainnet_mint)
        ));
        assert!(!is_supported_asset(
            Network::Solana,
            &MixedAddress::Solana(devnet_mint)
        ));
    }

    #[test]
    fn test_pyusd_not_on_other_networks() {
        assert!(!is_token_supported(Network::Base, TokenType::Pyusd));
        assert!(!is_token_supported(Network::Polygon, TokenType::Pyusd));
        assert!(get_token_deployment(Network::Base, TokenType::Pyusd).is_none());
    }

    #[test]
    fn test_pyusd_ethereum_address() {
        let deployment = get_token_deployment(Network::Ethereum, TokenType::Pyusd).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("6c3ea9036406852006290770BEdFcAbA0e23A0e8").into())
        );
        assert_eq!(deployment.decimals, 6);
    }

    // ============================================================
    // USDT (Tether USD / USDT0) Deployment Tests
    // ============================================================

    #[test]
    fn test_usdt_supported_networks() {
        let networks = USDTDeployment::supported_networks();
        assert_eq!(networks.len(), 4);
        assert!(networks.contains(&Network::Arbitrum));
        assert!(networks.contains(&Network::Celo));
        assert!(networks.contains(&Network::Optimism));
        assert!(networks.contains(&Network::Monad));
    }

    #[test]
    fn test_usdt_not_on_ethereum() {
        // Legacy USDT on Ethereum does NOT support EIP-3009
        assert!(!is_token_supported(Network::Ethereum, TokenType::Usdt));
        assert!(get_token_deployment(Network::Ethereum, TokenType::Usdt).is_none());
    }

    #[test]
    fn test_usdt_arbitrum_address() {
        let deployment = get_token_deployment(Network::Arbitrum, TokenType::Usdt).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("Fd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9").into())
        );
        assert_eq!(deployment.decimals, 6);
        // Check EIP-712 name (USD₮0 with Unicode TUGRIK SIGN)
        assert_eq!(deployment.eip712.as_ref().unwrap().name, "USD\u{20AE}0");
    }

    #[test]
    fn test_usdt_celo_address() {
        let deployment = get_token_deployment(Network::Celo, TokenType::Usdt).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("48065fbBE25f71C9282ddf5e1cD6D6A887483D5e").into())
        );
        assert_eq!(deployment.decimals, 6);
        // Celo uses "Tether USD" as EIP-712 name
        assert_eq!(deployment.eip712.as_ref().unwrap().name, "Tether USD");
    }

    #[test]
    fn test_usdt_optimism_address() {
        let deployment = get_token_deployment(Network::Optimism, TokenType::Usdt).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("01bff41798a0bcf287b996046ca68b395dbc1071").into())
        );
        assert_eq!(deployment.decimals, 6);
        // Check EIP-712 name (USD₮0 with Unicode TUGRIK SIGN)
        assert_eq!(deployment.eip712.as_ref().unwrap().name, "USD\u{20AE}0");
    }

    #[test]
    fn test_usdt_monad_address() {
        let deployment = get_token_deployment(Network::Monad, TokenType::Usdt).unwrap();
        assert_eq!(
            deployment.asset.address,
            MixedAddress::Evm(address!("e7cd86e13AC4309349F30B3435a9d337750fC82D").into())
        );
        assert_eq!(deployment.decimals, 6);
        // Plain ASCII "USDT0" on Monad, unlike Arbitrum's and Optimism's USD₮0
        assert_eq!(deployment.eip712.as_ref().unwrap().name, "USDT0");
    }

    // ============================================================
    // Helper Function Tests
    // ============================================================

    #[test]
    fn test_supported_tokens_for_ethereum() {
        // Ethereum supports all tokens
        let tokens = supported_tokens_for_network(Network::Ethereum);
        assert_eq!(tokens.len(), 4);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Eurc));
        assert!(tokens.contains(&TokenType::Ausd));
        assert!(tokens.contains(&TokenType::Pyusd));
    }

    #[test]
    fn test_supported_tokens_for_base() {
        // Base supports USDC, EURC
        let tokens = supported_tokens_for_network(Network::Base);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Eurc));
        assert!(!tokens.contains(&TokenType::Pyusd));
        assert!(!tokens.contains(&TokenType::Ausd));
        assert!(!tokens.contains(&TokenType::Usdt));
    }

    #[test]
    fn test_supported_tokens_for_polygon() {
        // Polygon supports USDC, AUSD and CAUD
        let tokens = supported_tokens_for_network(Network::Polygon);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Ausd));
        assert!(tokens.contains(&TokenType::Caud));
        assert!(!tokens.contains(&TokenType::Eurc));
        assert!(!tokens.contains(&TokenType::Usdt));
    }

    #[test]
    fn test_supported_tokens_for_arbitrum() {
        // Arbitrum supports USDC, AUSD, USDT
        let tokens = supported_tokens_for_network(Network::Arbitrum);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Ausd));
        assert!(tokens.contains(&TokenType::Usdt));
        assert!(!tokens.contains(&TokenType::Eurc));
        assert!(!tokens.contains(&TokenType::Pyusd));
    }

    #[test]
    fn test_supported_tokens_for_optimism() {
        // Optimism supports USDC, USDT
        let tokens = supported_tokens_for_network(Network::Optimism);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Usdt));
        assert!(!tokens.contains(&TokenType::Eurc));
        assert!(!tokens.contains(&TokenType::Pyusd));
    }

    #[test]
    fn test_supported_tokens_for_celo() {
        // Celo supports USDC, USDT
        let tokens = supported_tokens_for_network(Network::Celo);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Usdt));
        assert!(!tokens.contains(&TokenType::Eurc));
        assert!(!tokens.contains(&TokenType::Pyusd));
    }

    #[test]
    fn test_supported_tokens_for_solana() {
        // Solana supports USDC (SPL Token) plus AUSD and PYUSD (Token-2022)
        let tokens = supported_tokens_for_network(Network::Solana);
        assert_eq!(tokens.len(), 3);
        assert!(tokens.contains(&TokenType::Usdc));
        assert!(tokens.contains(&TokenType::Ausd));
        assert!(tokens.contains(&TokenType::Pyusd));
    }

    #[test]
    fn test_supported_networks_for_usdc() {
        let networks = supported_networks_for_token(TokenType::Usdc);
        // USDC is on all networks except the two Robinhood Chain variants
        assert_eq!(networks.len(), Network::variants().len() - 2);
        assert!(!networks.contains(&Network::Robinhood));
        assert!(!networks.contains(&Network::RobinhoodTestnet));
    }

    // ============================================================
    // USDG (Global Dollar) Deployment Tests
    // ============================================================

    #[test]
    fn test_usdg_robinhood_only() {
        let networks = supported_networks_for_token(TokenType::Usdg);
        assert_eq!(networks.len(), 2);
        assert!(networks.contains(&Network::Robinhood));
        assert!(networks.contains(&Network::RobinhoodTestnet));
        assert!(USDGDeployment::by_network(Network::Base).is_none());
        assert!(USDGDeployment::by_network(Network::Ethereum).is_none());
    }

    #[test]
    fn test_usdg_robinhood_addresses() {
        let mainnet = get_token_deployment(Network::Robinhood, TokenType::Usdg).unwrap();
        assert_eq!(
            mainnet.asset.address,
            MixedAddress::Evm(address!("5fc5360D0400a0Fd4f2af552ADD042D716F1d168").into())
        );
        assert_eq!(mainnet.decimals, 6);

        let testnet = get_token_deployment(Network::RobinhoodTestnet, TokenType::Usdg).unwrap();
        assert_eq!(
            testnet.asset.address,
            MixedAddress::Evm(address!("7E955252E15c84f5768B83c41a71F9eba181802F").into())
        );
        assert_eq!(testnet.decimals, 6);
    }

    #[test]
    fn test_usdg_eip712_domain() {
        // Verified against on-chain DOMAIN_SEPARATOR() on chains 4663 and 46630:
        // name "Global Dollar", version "1". The static entry is mandatory
        // because USDG's version() getter reverts on-chain.
        for network in [Network::Robinhood, Network::RobinhoodTestnet] {
            let deployment = get_token_deployment(network, TokenType::Usdg).unwrap();
            let eip712 = deployment
                .eip712
                .expect("USDG must carry a static EIP-712 domain");
            assert_eq!(eip712.name, "Global Dollar");
            assert_eq!(eip712.version, "1");
        }
    }

    #[test]
    fn every_evm_ausd_deployment_signs_under_the_ausd_default_domain() {
        // AUSD's domain is ("Agora Dollar", "1") on every EVM chain it is
        // registered on (eip712Domain(), 2026-10-30), while name() answers
        // "AUSD". Five entries and the TokenType default carried "AUSD"
        // through 2.52.0; this holds them to one value.
        assert_eq!(
            TokenType::Ausd.eip712_domain(),
            TokenDeploymentEip712 {
                name: "Agora Dollar".into(),
                version: "1".into()
            }
        );
        let mut evm = 0;
        for network in AUSDDeployment::supported_networks() {
            let deployment = get_token_deployment(*network, TokenType::Ausd).unwrap();
            if let Some(eip712) = deployment.eip712 {
                assert_eq!(eip712, TokenType::Ausd.eip712_domain(), "{network}");
                evm += 1;
            }
        }
        assert_eq!(evm, 6, "the six EVM AUSD deployments");
    }

    #[test]
    fn test_robinhood_asset_allowlist_is_usdg_only() {
        // The strict allow-list for Robinhood Chain must contain exactly USDG:
        // no USDC exists there, and impostor 18-decimal "USDC"/"PYUSD"/"USDT0"
        // scam tokens on that chain must never pass is_supported_asset.
        for (network, usdg_addr) in [
            (
                Network::Robinhood,
                address!("5fc5360D0400a0Fd4f2af552ADD042D716F1d168"),
            ),
            (
                Network::RobinhoodTestnet,
                address!("7E955252E15c84f5768B83c41a71F9eba181802F"),
            ),
        ] {
            let addrs = supported_asset_addresses(network);
            assert_eq!(addrs.len(), 1, "only USDG should be allowed on {network:?}");
            assert!(is_supported_asset(
                network,
                &MixedAddress::Evm(usdg_addr.into())
            ));
        }
    }

    #[test]
    fn test_supported_tokens_for_robinhood() {
        let tokens = supported_tokens_for_network(Network::Robinhood);
        assert_eq!(tokens, vec![TokenType::Usdg]);
        let tokens = supported_tokens_for_network(Network::RobinhoodTestnet);
        assert_eq!(tokens, vec![TokenType::Usdg]);
    }

    #[test]
    fn test_supported_networks_for_eurc() {
        let networks = supported_networks_for_token(TokenType::Eurc);
        assert_eq!(networks.len(), 5);
        assert!(networks.contains(&Network::Ethereum));
        assert!(networks.contains(&Network::Base));
        assert!(networks.contains(&Network::Avalanche));
        assert!(networks.contains(&Network::Arc));
        assert!(networks.contains(&Network::ArcTestnet));
    }

    #[test]
    fn test_supported_networks_for_usdt() {
        let networks = supported_networks_for_token(TokenType::Usdt);
        assert_eq!(networks.len(), 4);
        assert!(networks.contains(&Network::Arbitrum));
        assert!(networks.contains(&Network::Celo));
        assert!(networks.contains(&Network::Optimism));
        assert!(networks.contains(&Network::Monad));
        // USDT not on Ethereum (legacy contract doesn't support EIP-3009)
        assert!(!networks.contains(&Network::Ethereum));
    }

    #[test]
    fn test_get_token_deployment_returns_correct_type() {
        // Verify the deployment contains correct token info
        let usdc = get_token_deployment(Network::Base, TokenType::Usdc).unwrap();
        assert_eq!(usdc.decimals, 6);

        let eurc = get_token_deployment(Network::Ethereum, TokenType::Eurc).unwrap();
        assert_eq!(eurc.decimals, 6);
    }

    #[test]
    fn test_token_deployment_address_method() {
        let deployment = get_token_deployment(Network::Base, TokenType::Usdc).unwrap();
        let address = deployment.address();
        assert!(matches!(address, MixedAddress::Evm(_)));
    }
}

#[cfg(test)]
mod decimals_resolution_tests {
    use super::*;

    /// The case the whole function exists for.
    ///
    /// USDC is 6 decimals nearly everywhere and 18 on BSC. A metrics page that
    /// scales by a per-token constant reports BSC volume 10^12 times too large —
    /// and it looks impressive rather than broken, which is why nobody catches
    /// it by eye.
    #[test]
    fn usdc_is_eighteen_decimals_on_bsc_and_six_on_base() {
        let bsc = get_token_deployment(Network::Bsc, TokenType::Usdc).expect("USDC on BSC");
        let base = get_token_deployment(Network::Base, TokenType::Usdc).expect("USDC on Base");
        assert_eq!(bsc.decimals, 18, "BSC USDC is 18 decimals");
        assert_eq!(base.decimals, 6);

        assert_eq!(
            decimals_for_asset(Network::Bsc, &bsc.asset.address.to_string()),
            Some(18)
        );
        assert_eq!(
            decimals_for_asset(Network::Base, &base.asset.address.to_string()),
            Some(6)
        );
    }

    /// The per-token constant disagrees with the deployment, deliberately
    /// documented as a default. Pinned so nobody "fixes" the deployment to match
    /// the constant instead of the other way round.
    #[test]
    fn the_per_token_constant_disagrees_with_bsc_on_purpose() {
        let bsc = get_token_deployment(Network::Bsc, TokenType::Usdc).unwrap();
        assert_ne!(
            u8::from(TokenType::Usdc.decimals()),
            bsc.decimals,
            "TokenType::decimals() cannot know the network; the deployment wins"
        );
    }

    /// Addresses arrive EIP-55 checksummed from some clients and lowercased from
    /// others. A case-sensitive match would return None for half of them and the
    /// caller would render an unscaled atomic amount.
    #[test]
    fn asset_matching_ignores_address_case() {
        let d = get_token_deployment(Network::Base, TokenType::Usdc).unwrap();
        let addr = d.asset.address.to_string();
        assert_eq!(
            decimals_for_asset(Network::Base, &addr.to_lowercase()),
            Some(6)
        );
        assert_eq!(
            decimals_for_asset(Network::Base, &addr.to_uppercase().replace("0X", "0x")),
            Some(6)
        );
    }

    /// An unregistered asset yields None, never a guess. A caller that receives
    /// None can show the atomic value; one that receives a fabricated 6 shows a
    /// number that is wrong and looks fine.
    #[test]
    fn unknown_assets_return_none_rather_than_a_default() {
        assert_eq!(
            decimals_for_asset(Network::Base, "0x00000000000000000000000000000000deadbeef"),
            None
        );
    }
}

#[cfg(test)]
mod network_name_aliasing_tests {
    use super::*;

    /// Deserialise a bare JSON string through the lenient helper.
    fn parse(name: &str) -> Result<Network, serde_json::Error> {
        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_v1_or_caip2")]
            network: Network,
        }
        serde_json::from_value::<Wrapper>(serde_json::json!({ "network": name })).map(|w| w.network)
    }

    /// The failure this helper exists for: a v1-shaped body naming its chain
    /// the CAIP-2 way. Measured against production on 2026-09-03 as
    /// `400 data did not match any variant of untagged enum
    /// VerifyRequestEnvelope`, on a request whose own error `hint` promised
    /// that spelling was accepted.
    #[test]
    fn a_caip2_identifier_resolves_to_its_chain() {
        assert_eq!(parse("eip155:8453").unwrap(), Network::Base);
        assert_eq!(parse("eip155:84532").unwrap(), Network::BaseSepolia);
        assert_eq!(
            parse("solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp").unwrap(),
            Network::Solana
        );
    }

    /// The v1 name is tried first, through the derived impl, so this can only
    /// ever be additive. Checked over EVERY variant rather than a sample: a
    /// helper that silently stopped resolving one chain would be invisible.
    #[test]
    fn every_v1_name_that_parsed_before_still_parses() {
        for network in Network::variants() {
            let v1_name = network.to_string();
            assert_eq!(
                parse(&v1_name).unwrap_or_else(|e| panic!("`{v1_name}` regressed: {e}")),
                *network,
                "`{v1_name}` must keep resolving to {network:?}"
            );
            let caip2 = network.to_caip2();
            assert_eq!(
                parse(&caip2).unwrap_or_else(|e| panic!("`{caip2}` must parse: {e}")),
                *network,
                "`{caip2}` and `{v1_name}` must denote the same chain"
            );
        }
    }

    /// The one identifier we know and still refuse: `eip155:44787`, which
    /// `/supported` published for celo-sepolia through 2.39.0 and which names
    /// Celo Alfajores. The refusal has to say what to send instead, or a
    /// client that did nothing but trust our old `/supported` is left with a
    /// bare "unknown network".
    #[test]
    fn a_retired_identifier_is_refused_with_its_replacement() {
        let message = parse("eip155:44787")
            .expect_err("eip155:44787 must no longer resolve")
            .to_string();
        for needle in [
            "eip155:44787",
            "Alfajores",
            "eip155:11142220",
            "celo-sepolia",
        ] {
            assert!(message.contains(needle), "missing `{needle}` in: {message}");
        }
        assert_eq!(parse("eip155:11142220").unwrap(), Network::CeloSepolia);
    }

    /// Widening the field must not empty it. A chain we do not serve stays a
    /// hard error, and the message names both spellings so the caller is not
    /// left guessing which half it got wrong.
    #[test]
    fn an_unknown_name_is_still_an_error() {
        for unknown in ["cosmos:hub-4", "eip155:99999999", "not-a-network", ""] {
            let error = parse(unknown).expect_err(&format!("`{unknown}` must be refused"));
            let message = error.to_string();
            assert!(
                message.contains("CAIP-2") && message.contains("/supported"),
                "the error must point at both spellings and at /supported, got: {message}"
            );
        }
    }
}

/// Celo Sepolia: the identity, pinned to what the chain answered on
/// 2026-09-23 -- `eth_chainId` = `0xaa044c` (11142220) on
/// forno.celo-sepolia.celo-testnet.org, celo-sepolia.drpc.org and
/// rpc.ankr.com/celo_sepolia, the endpoint production uses. Through 2.39.0 it
/// was published as `eip155:44787`, which is Celo Alfajores.
#[cfg(test)]
mod celo_sepolia_identity_tests {
    use super::*;

    #[test]
    fn celo_sepolia_is_chain_11142220_under_both_spellings() {
        assert_eq!(Network::CeloSepolia.to_caip2(), "eip155:11142220");
        assert_eq!(
            Network::from_caip2("eip155:11142220"),
            Some(Network::CeloSepolia)
        );
        assert_eq!(
            resolve_network("eip155:11142220"),
            Some(Network::CeloSepolia)
        );
        // The v1 name does not move, so no v1 client has anything to change.
        assert_eq!(Network::CeloSepolia.to_string(), "celo-sepolia");
        assert_eq!(
            Network::from_str("celo-sepolia").unwrap(),
            Network::CeloSepolia
        );
        assert_eq!(
            serde_json::to_value(Network::CeloSepolia).unwrap(),
            serde_json::json!("celo-sepolia")
        );
        assert_eq!(resolve_network("celo-sepolia"), Some(Network::CeloSepolia));
        assert!(Network::CeloSepolia.is_testnet());
    }

    /// Not an alias. 44787 resolves to nothing, and is known only well enough
    /// to explain itself.
    #[test]
    fn alfajores_resolves_to_nothing_and_names_its_replacement() {
        assert_eq!(Network::from_caip2("eip155:44787"), None);
        assert_eq!(resolve_network("eip155:44787"), None);
        let retired = retired_network_id("eip155:44787").expect("44787 is retired");
        assert_eq!(retired.replacement, Network::CeloSepolia);
        let message = retired.explain();
        for needle in [
            "eip155:44787",
            "Alfajores",
            "eip155:11142220",
            "chainId 11142220",
        ] {
            assert!(message.contains(needle), "missing `{needle}` in: {message}");
        }
    }

    /// A retired identifier must never be one a live network answers to, and
    /// what it points at must be a network that is served and not itself
    /// retired. Otherwise the refusal would shadow a real chain, or send the
    /// caller in a circle.
    #[test]
    fn a_retired_identifier_never_shadows_a_live_one() {
        for retired in RETIRED_NETWORK_IDS {
            assert_eq!(resolve_network(retired.id), None, "{} resolves", retired.id);
            assert!(
                Network::variants().contains(&retired.replacement),
                "{} points at a network nothing serves",
                retired.id
            );
            assert!(
                retired_network_id(&retired.replacement.to_caip2()).is_none(),
                "{} points at a retired identifier",
                retired.id
            );
        }
        assert!(retired_network_id("eip155:11142220").is_none());
        assert!(retired_network_id("celo-sepolia").is_none());
    }

    /// The deployment, as read from the contract on 11142220: `name()` =
    /// `"USDC"`, `version()` = `"2"`, `decimals()` = 6. The domain separator
    /// these reproduce is pinned in `chain::evm`.
    #[test]
    fn celo_sepolia_usdc_carries_the_contracts_own_name() {
        let usdc = USDCDeployment::by_network(Network::CeloSepolia).unwrap();
        assert_eq!(
            usdc.address(),
            MixedAddress::from(address!("0x01C5C0122039549AD1493B8220cABEdD739BC44E"))
        );
        assert_eq!(usdc.decimals, 6);
        let eip712 = usdc.eip712.as_ref().expect("a static domain");
        assert_eq!(eip712.name, "USDC");
        assert_eq!(eip712.version, "2");
    }
}

/// HyperEVM testnet: the identity, pinned to what the chain answered on
/// 2026-09-23 -- `eth_chainId` = `0x3e6` (998) on
/// rpc.hyperliquid-testnet.xyz/evm, the endpoint production uses, and on
/// hyperliquid-testnet.drpc.org. Through 2.39.0 it was published as
/// `eip155:333`, which chainid.network assigns to EthStorage Mainnet.
#[cfg(test)]
mod hyperevm_testnet_identity_tests {
    use super::*;

    #[test]
    fn hyperevm_testnet_is_chain_998_under_both_spellings() {
        assert_eq!(Network::HyperEvmTestnet.to_caip2(), "eip155:998");
        assert_eq!(
            Network::from_caip2("eip155:998"),
            Some(Network::HyperEvmTestnet)
        );
        assert_eq!(
            resolve_network("eip155:998"),
            Some(Network::HyperEvmTestnet)
        );
        assert_eq!(Network::HyperEvmTestnet.to_string(), "hyperevm-testnet");
        assert_eq!(
            resolve_network("hyperevm-testnet"),
            Some(Network::HyperEvmTestnet)
        );
        assert!(Network::HyperEvmTestnet.is_testnet());
        // Mainnet is untouched: 999, and the two are distinct.
        assert_eq!(Network::HyperEvm.to_caip2(), "eip155:999");
        assert_eq!(Network::from_caip2("eip155:999"), Some(Network::HyperEvm));
    }

    /// 333 belongs to another chain, so it gets no refusal of its own and no
    /// pointer to HyperEVM: it is unknown, and says so the way any unknown
    /// chain does.
    #[test]
    fn eip155_333_is_unknown_and_points_nowhere() {
        assert_eq!(Network::from_caip2("eip155:333"), None);
        assert_eq!(resolve_network("eip155:333"), None);
        assert!(retired_network_id("eip155:333").is_none());

        #[derive(Debug, Deserialize)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_v1_or_caip2")]
            #[allow(dead_code)]
            network: Network,
        }
        let message =
            serde_json::from_value::<Wrapper>(serde_json::json!({"network": "eip155:333"}))
                .expect_err("eip155:333 must not resolve")
                .to_string();
        assert!(message.contains("/supported"), "{message}");
        assert!(!message.to_lowercase().contains("hyperevm"), "{message}");
    }

    /// The deployment, as read from the contract on 998: `name()` = `"USDC"`,
    /// `version()` = `"2"`, `decimals()` = 6. The domain separator these
    /// reproduce is pinned in `chain::evm`.
    #[test]
    fn hyperevm_testnet_usdc_carries_the_contracts_own_name() {
        let usdc = USDCDeployment::by_network(Network::HyperEvmTestnet).unwrap();
        assert_eq!(
            usdc.address(),
            MixedAddress::from(address!("0x2B3370eE501B4a559b57D449569354196457D8Ab"))
        );
        assert_eq!(usdc.decimals, 6);
        let eip712 = usdc.eip712.as_ref().expect("a static domain");
        assert_eq!(eip712.name, "USDC");
        assert_eq!(eip712.version, "2");
    }
}

/// Arc testnet (Circle): the identity and the deployment, both pinned to what
/// the chain answered on 2026-09-16 at block 62,335,077 through
/// `https://rpc.testnet.arc.io`.
#[cfg(test)]
mod arc_testnet_identity_tests {
    use super::*;
    use alloy::primitives::address;

    /// The chain id is the only number here that a signature commits to, so it
    /// gets spelled out once, in both directions, next to the name it must
    /// denote.
    #[test]
    fn arc_testnet_is_the_measured_chain_under_both_spellings() {
        assert_eq!(Network::ArcTestnet.to_caip2(), "eip155:5042002");
        assert_eq!(
            Network::from_caip2("eip155:5042002"),
            Some(Network::ArcTestnet)
        );
        assert_eq!(
            Network::from_str("arc-testnet").unwrap(),
            Network::ArcTestnet
        );
        assert_eq!(Network::ArcTestnet.to_string(), "arc-testnet");
        assert_eq!(
            serde_json::to_value(Network::ArcTestnet).unwrap(),
            serde_json::json!("arc-testnet")
        );
        assert_eq!(resolve_network("eip155:5042002"), Some(Network::ArcTestnet));
        assert_eq!(resolve_network("arc-testnet"), Some(Network::ArcTestnet));
    }

    /// Mainnet must resolve independently of testnet, under both protocol names.
    #[test]
    fn arc_mainnet_is_distinct_from_testnet() {
        assert_eq!(Network::from_str("arc").unwrap(), Network::Arc);
        assert_eq!(resolve_network("arc"), Some(Network::Arc));
        assert_eq!(Network::Arc.to_string(), "arc");
        assert_eq!(Network::Arc.to_caip2(), "eip155:5042");
        assert_eq!(resolve_network("eip155:5042"), Some(Network::Arc));
        assert!(Network::Arc.is_mainnet());
        assert!(!Network::Arc.is_testnet());
        assert!(Network::variants().contains(&Network::Arc));
        let usdc = USDCDeployment::by_network(Network::Arc).unwrap();
        assert_eq!(usdc.decimals, 6);
        assert_eq!(usdc.asset.network, Network::Arc);
        assert_eq!(
            usdc.address(),
            USDCDeployment::by_network(Network::ArcTestnet)
                .unwrap()
                .address()
        );
        assert_eq!(
            supported_tokens_for_network(Network::Arc),
            vec![TokenType::Usdc, TokenType::Eurc]
        );
        assert_eq!(resolve_network("arc-mainnet"), None);
        assert_eq!(Network::from_caip2("eip155:5042001"), None);
    }

    /// Arc must not move the public mainnet count. `is_testnet` is what every
    /// mainnet-only surface filters on -- the landing check, the readiness
    /// probe's severity, the stablecoin matrix.
    #[test]
    fn arc_testnet_adds_a_testnet_and_no_mainnet() {
        assert!(Network::ArcTestnet.is_testnet());
        assert!(!Network::ArcTestnet.is_mainnet());
        assert!(
            Network::variants().contains(&Network::ArcTestnet),
            "a variant absent from variants() is served by nothing and still \
             compiles -- the state sei, sei-testnet and xdc are already in"
        );
    }

    /// Every field the EIP-712 digest is built from, pinned to what the
    /// contract answered. Change any one of them and the signature the payer
    /// produced stops recovering their address.
    #[test]
    fn arc_usdc_is_the_deployment_the_contract_reports() {
        let usdc = USDCDeployment::by_network(Network::ArcTestnet)
            .expect("Arc testnet has a USDC deployment");
        assert_eq!(
            usdc.asset.address,
            MixedAddress::Evm(address!("0x3600000000000000000000000000000000000000").into())
        );
        assert_eq!(
            usdc.decimals, 6,
            "the ERC-20 view is 6 decimals; the NATIVE \
             balance behind it is 18 and is not what a payment moves"
        );
        let eip712 = usdc.eip712.as_ref().expect("Arc USDC has a static domain");
        assert_eq!(eip712.name, "USDC");
        assert_eq!(eip712.version, "2");
        assert_eq!(usdc.asset.network, Network::ArcTestnet);
    }

    /// The asset allow-list is checked before any RPC call, so this is what
    /// refuses an `asset` that is not a registered Arc token -- including Circle Gateway's
    /// own `verifyingContract`, which announces the same `exact` scheme on the
    /// same `eip155:5042002` while signing against a different domain.
    #[test]
    fn arc_accepts_registered_usdc_and_eurc_but_not_gateway() {
        let usdc: MixedAddress = address!("0x3600000000000000000000000000000000000000").into();
        assert!(is_supported_asset(Network::ArcTestnet, &usdc));

        // Circle Gateway Wallet, from its own /supported on 2026-09-15.
        let gateway: MixedAddress = address!("0x0077777d7eba4688bdef3e311b846f25870a19b9").into();
        assert!(!is_supported_asset(Network::ArcTestnet, &gateway));

        // Euro settlement is distinct from the USDC gas balance.
        let eurc: MixedAddress = address!("0x89B50855Aa3bE2F677cD6303Cec089B5F319D72a").into();
        assert!(is_supported_asset(Network::ArcTestnet, &eurc));
        assert_eq!(
            supported_tokens_for_network(Network::ArcTestnet),
            vec![TokenType::Usdc, TokenType::Eurc],
            "Arc announces USDC and EURC"
        );
    }
}

/// HashKey Chain: the identity and the deployments, pinned to what the chains
/// answered on 2026-10-29 -- `eth_chainId` 0xb1 from mainnet.hsk.xyz and 0x85
/// from testnet.hsk.xyz, and each USDC's own `name()`, `version()` and
/// `decimals()`. The domain separators these reproduce are pinned in
/// `chain::evm`.
#[cfg(test)]
mod hashkey_identity_tests {
    use super::*;
    use alloy::primitives::address;

    const MAINNET_USDC: alloy::primitives::Address =
        address!("0x054ed45810DbBAb8B27668922D110669c9D88D0a");
    const TESTNET_USDC: alloy::primitives::Address =
        address!("0x8FE3cB719Ee4410E236Cd6b72ab1fCDC06eF53c6");

    #[test]
    fn hashkey_is_chain_177_and_its_testnet_133_under_both_spellings() {
        for (network, v1, caip2) in [
            (Network::HashKey, "hashkey", "eip155:177"),
            (Network::HashKeyTestnet, "hashkey-testnet", "eip155:133"),
        ] {
            assert_eq!(network.to_string(), v1);
            assert_eq!(network.to_caip2(), caip2);
            assert_eq!(Network::from_str(v1).unwrap(), network);
            assert_eq!(Network::from_caip2(caip2), Some(network));
            assert_eq!(resolve_network(v1), Some(network));
            assert_eq!(resolve_network(caip2), Some(network));
            assert_eq!(
                serde_json::to_value(network).unwrap(),
                serde_json::json!(v1)
            );
            assert_eq!(
                serde_json::from_value::<Network>(serde_json::json!(v1)).unwrap(),
                network
            );
            assert!(
                Network::variants().contains(&network),
                "{v1} is in no variants() copy this build compiles, so nothing serves it"
            );
            assert!(matches!(NetworkFamily::from(network), NetworkFamily::Evm));
        }
        assert!(Network::HashKey.is_mainnet());
        assert!(Network::HashKeyTestnet.is_testnet());
    }

    /// No alias was added: only the two names `/supported` publishes resolve,
    /// and an identifier that is almost one of them is still unknown.
    #[test]
    fn only_the_published_hashkey_names_resolve() {
        for near_miss in [
            "HashKey",
            "HASHKEY",
            "hashkey-mainnet",
            "hashkey ",
            " hashkey",
            "hsk",
            "hashkey-sepolia",
            "eip155:0177",
            "eip155:177 ",
            "eip155:1770",
            "eip155:13",
        ] {
            assert_eq!(resolve_network(near_miss), None, "`{near_miss}` resolved");
        }
    }

    #[test]
    fn hashkey_usdc_is_the_deployment_each_contract_reports() {
        for (network, usdc, name) in [
            (Network::HashKey, MAINNET_USDC, "Bridged USDC"),
            (Network::HashKeyTestnet, TESTNET_USDC, "USD Coin"),
        ] {
            let deployment =
                get_token_deployment(network, TokenType::Usdc).expect("HashKey carries USDC");
            assert_eq!(deployment.asset.address, MixedAddress::Evm(usdc.into()));
            assert_eq!(deployment.asset.network, network);
            assert_eq!(deployment.decimals, 6);
            let eip712 = deployment.eip712.expect("a static EIP-712 domain");
            assert_eq!(eip712.name, name, "{network}");
            assert_eq!(eip712.version, "2", "{network}");
            assert_eq!(decimals_for_asset(network, &usdc.to_string()), Some(6));
        }
    }

    /// USDC only. HashKey's USDT has no EIP-3009 and no permit, so registering
    /// it would announce a payment that cannot settle; the testnet's second
    /// USDC ("Bridged USDC") is not the one the HSP sandbox pins. And each
    /// network's USDC is refused on the other.
    #[test]
    fn hashkey_accepts_its_own_usdc_and_nothing_else() {
        for network in [Network::HashKey, Network::HashKeyTestnet] {
            assert_eq!(supported_tokens_for_network(network), vec![TokenType::Usdc]);
            assert_eq!(exact_payment_tokens(network).len(), 1, "{network}");
            assert_eq!(supported_asset_addresses(network).len(), 1, "{network}");
        }
        let mainnet_usdc: MixedAddress = MAINNET_USDC.into();
        let testnet_usdc: MixedAddress = TESTNET_USDC.into();
        assert!(is_supported_asset(Network::HashKey, &mainnet_usdc));
        assert!(is_supported_asset(Network::HashKeyTestnet, &testnet_usdc));
        assert!(!is_supported_asset(Network::HashKey, &testnet_usdc));
        assert!(!is_supported_asset(Network::HashKeyTestnet, &mainnet_usdc));

        let usdt: MixedAddress = address!("0xf1b50ed67a9e2cc94ad3c477779e2d4cbfff9029").into();
        assert!(!is_supported_asset(Network::HashKey, &usdt));
        let testnet_bridged: MixedAddress =
            address!("0x18Ec8e93627c893ae61ae0491c1C98769FD4Dfa2").into();
        assert!(!is_supported_asset(
            Network::HashKeyTestnet,
            &testnet_bridged
        ));
    }
}

/// `variants()` is written out four times, one per `algorand`/`sui` feature
/// combination, and any build compiles exactly one of them. It is an array, not
/// a `match`: a network missing from another copy compiles everywhere and is
/// served nowhere in the builds that use that copy. CI builds only the
/// production combination, so this reads all four copies from the source and
/// holds them to one list (guides/ADDING_NEW_CHAINS.md, "The four copies of
/// `variants()`").
#[cfg(test)]
mod variants_copies_tests {
    use std::collections::BTreeSet;

    #[test]
    fn the_four_variants_copies_list_the_same_networks() {
        // Spelled in two pieces so this line is not a fifth copy.
        let needle = concat!("pub fn ", "variants() -> &'static [Network] {");
        let copies: Vec<BTreeSet<&str>> = include_str!("network.rs")
            .split(needle)
            .skip(1)
            .map(|body| {
                body.lines()
                    .map(str::trim)
                    .take_while(|line| *line != "]")
                    .filter_map(|line| line.strip_prefix("Network::"))
                    .map(|name| name.trim_end_matches(','))
                    // The one difference the feature gates are there for.
                    .filter(|name| {
                        !matches!(*name, "Algorand" | "AlgorandTestnet" | "Sui" | "SuiTestnet")
                    })
                    .collect()
            })
            .collect();
        assert_eq!(copies.len(), 4, "expected the four feature-gated copies");
        for (i, copy) in copies.iter().enumerate().skip(1) {
            assert_eq!(
                copy.symmetric_difference(&copies[0]).collect::<Vec<_>>(),
                Vec::<&&str>::new(),
                "copy {} of variants() lists different networks than the first",
                i + 1
            );
        }
        for network in ["HashKey", "HashKeyTestnet", "Base", "ArcTestnet"] {
            assert!(copies[0].contains(network), "{network} is missing");
        }
    }
}

#[cfg(feature = "hedera")]
static USDC_HEDERA: Lazy<USDCDeployment> = Lazy::new(|| USDCDeployment(TokenDeployment { asset: TokenAsset { address: MixedAddress::Hedera("0.0.456858".parse().unwrap()), network: Network::Hedera }, decimals: 6, eip712: None }));

#[cfg(feature = "hedera")]
static USDC_HEDERA_TESTNET: Lazy<USDCDeployment> = Lazy::new(|| USDCDeployment(TokenDeployment { asset: TokenAsset { address: MixedAddress::Hedera("0.0.429274".parse().unwrap()), network: Network::HederaTestnet }, decimals: 6, eip712: None }));
