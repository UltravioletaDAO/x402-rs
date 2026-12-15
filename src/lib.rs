//! Rust implementation of the x402 protocol.
//!
//! This crate provides the core data structures and logic for working with the x402 protocol,
//! including a reference facilitator implementation for on-chain verification and settlement.
//!
//! It is designed for reuse across all x402 roles:
//! - _Facilitator_: a server that verifies and settles x402 payments (see [`facilitator`] and [`facilitator_local`])
//! - _Seller_: a payment-gated service that consumes shared types from [`types`]
//! - _Buyer_: a client that constructs and submits x402-compliant payments
//!
//! Modules:
//! - [`facilitator`] — defines the [`facilitator::Facilitator`] trait used to validate and settle x402 payments.
//! - [`facilitator_local`] — a concrete implementation of [`facilitator::Facilitator`].
//! - [`network`] — enumerates supported Ethereum-compatible networks and known token deployments.
//! - [`provider_cache`] — dynamic initialization and caching of Ethereum JSON-RPC providers.
//! - [`telemetry`] — OpenTelemetry instrumentation setup for tracing and observability.
//! - [`types`] — all shared x402 protocol structures and payload formats.

pub mod alarm;
pub mod blocklist;
pub mod caip2;
pub mod chain;
pub mod chain_identity;
pub mod client_ip;
pub mod discovery;
pub mod discovery_aggregator;
pub mod discovery_attestation;
pub mod discovery_config;
pub mod discovery_curation;
pub mod discovery_health;
pub mod discovery_owner;
pub mod discovery_price;
pub mod discovery_revalidation;
pub mod discovery_search;
pub mod discovery_security;
pub mod discovery_store;
pub mod discovery_taxonomy;
pub mod discovery_terms;
pub mod discovery_usage;
pub mod dx402;
pub mod erc8004;
pub mod events;
pub mod facilitator;
pub mod facilitator_local;
pub mod fhe_proxy;
pub mod from_env;
pub mod handlers;
pub mod heap_trim;
pub mod idempotency_store;
pub mod interop;
pub mod ip_allowlist;
pub mod receipts;
pub mod json_depth;
pub mod lease;
pub mod negotiate;
pub mod network;
pub mod networks_json;
pub mod nonce_store;
pub mod payment_operator;
pub mod permit2;
pub mod provider_cache;
pub mod rate_policy;
pub mod readiness;
pub mod redact;
pub mod sig_down;
pub mod telemetry;
pub mod timestamp;
pub mod transaction_store;
pub mod types;
pub mod types_v2;
pub mod upto;
pub mod version;
pub mod writer_lease;
pub mod zama;

// config/network_capabilities.json, computed from the code and held to it.
// Test-only, and only under the families CI builds (see the module docs).
#[cfg(all(
    test,
    feature = "algorand",
    feature = "sui",
    feature = "xrpl",
    feature = "hedera"
))]
mod network_manifest;

// Hidden re-exports just for macro expansion.
#[doc(hidden)]
pub mod __reexports {
    pub use alloy;
    pub use solana_sdk;
}
