//! OpenAPI/Swagger documentation for the x402 Facilitator API.
//!
//! This module provides interactive API documentation via Swagger UI at `/docs`.
//!
//! **IMPORTANT**: Keep this file in sync with actual endpoints in `src/handlers.rs`.
//! When adding new endpoints, update this file accordingly. The version needs no
//! attention: it is patched at runtime from the `VERSION` file via
//! `FACILITATOR_VERSION` (see `src/version.rs`), and the literal below is a
//! placeholder that is always overridden.

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

/// OpenAPI documentation for the x402 Facilitator API
#[derive(OpenApi)]
#[openapi(
    info(
        title = "x402 Payment Facilitator API",
        version = "0.0.0",  // Overridden at runtime by crate::version::facilitator_version()
        description = r#"
Ultravioleta DAO x402 Payment Facilitator - Gasless micropayments for the agentic economy.

## Overview

The x402 facilitator enables gasless micropayments across multiple blockchain networks using the HTTP 402 Payment Required protocol. It acts as a settlement intermediary, verifying each network's signed payment authorization and submitting it on-chain: EIP-3009/EIP-712 on EVM, native CryptoTransfer on Hedera, and the corresponding native primitive on other families.

## Supported Networks

### EVM Chains (Mainnet)
Ethereum, Base, Polygon, Optimism, Avalanche, Arbitrum, Celo, HyperEVM, Unichain, Monad, Scroll, Robinhood Chain (settles Paxos USDG - no native USDC), BSC, SKALE Base, Arc (`arc` / `eip155:5042`, USDC/EURC exact EOA payments; served only where `RPC_URL_ARC` is configured; check `/supported`), HashKey Chain (`hashkey` / `eip155:177`, Bridged USDC, EIP-712 domain `Bridged USDC` / `2`; EOA signatures only, no EIP-6492)

### EVM Chains (Testnet)
Base Sepolia, Polygon Amoy, Optimism Sepolia, Avalanche Fuji, Arbitrum Sepolia, Celo Sepolia, HyperEVM Testnet, Unichain Sepolia, SKALE Base Sepolia, Robinhood Chain Testnet, Arc Testnet (`arc-testnet` / `eip155:5042002`, Circle — USDC is the native gas token; served only where `RPC_URL_ARC_TESTNET` is configured, so check `/supported` rather than this list), HashKey Chain Testnet (`hashkey-testnet` / `eip155:133`, USDC with EIP-712 domain `USD Coin` / `2`, not mainnet's name)

Ethereum Sepolia is not in `/supported`: production configures no RPC for it, so nothing could settle a payment there under any scheme. Its x402r escrow contracts are deployed, and `/supported` announces them only where the facilitator has the provider that settles them (until 2.60.3 it announced them there anyway).

### SVM Chains (Solana Virtual Machine)
- **Solana**: Mainnet (`solana`) and Devnet (`solana-devnet`)
- **Fogo**: Mainnet (`fogo`) and Testnet (`fogo-testnet`)

### Other Non-EVM Chains
- **XRPL (XRP Ledger)**: Mainnet (`xrpl`) and Testnet (`xrpl-testnet`) — native XRP, pre-signed Payment transaction blobs; not the EVM `xrpl-evm` sidechain
- **NEAR Protocol**: Mainnet (`near`) and Testnet (`near-testnet`)
- **Stellar/Soroban**: Mainnet (`stellar`) and Testnet (`stellar-testnet`); for x402 v2 `stellar:pubnet` and `stellar:testnet`. `/verify` and `/settle` take the x402 Foundation's payload (`scheme_exact_stellar.md`: `{"transaction": "<base64 TransactionEnvelope XDR>"}`, the facilitator paying the fees, `extra.areFeesSponsored: true` in `/supported`; `/verify` simulates it) beside this facilitator's authorization-entry payload
- **Algorand**: Mainnet (`algorand`) and Testnet (`algorand-testnet`)
- **Sui**: Mainnet (`sui`) and Testnet (`sui-testnet`); for x402 v2 `sui:mainnet` and `sui:testnet`. `/verify` and `/settle` take the x402 Foundation's payload (`scheme_exact_sui.md`: `{"signature", "transaction"}`, base64), from one coin or several merged first, its gas sponsored by the facilitator (`extra.feePayer`) or paid by the sender, beside this facilitator's sponsored payload
- **Hedera**: Native mainnet (`hedera:mainnet`) and testnet (`hedera:testnet`), x402 v2/exact only. HBAR is used only for sponsor network fees. Payments accept native USDC `0.0.456858` mainnet / `0.0.429274` testnet (6 decimals). Discover the network-specific `extra.feePayer` from `/supported`. Current sponsor IDs: mainnet `0.0.10868300`, testnet `0.0.10576385`. Native account/token IDs are not EVM chain IDs 295/296.

Arc uses USDC `0x3600000000000000000000000000000000000000` with 6 payment decimals and EIP-712 domain `USDC` / `2`. Its gas view uses 18 decimals of the same balance. EURC is also supported: mainnet `0xbEf5f6d51CB62b58e6A8f77868681825C6fe21c1`, testnet `0x89B50855Aa3bE2F677cD6303Cec089B5F319D72a`, 6 decimals, EIP-712 `EURC` / `2`. EURC amounts are euros, without automatic USD conversion. Gas remains USDC. EURC live payment acceptance was proven on Arc mainnet on 2026-09-22; Arc testnet is still pending. Arc also serves the x402r `escrow` and `commerce` schemes, on the canonical commerce-payments v1.0.0 contracts (see the escrow section of `POST /settle`). Neither Arc nor native Hedera adds upto or Gateway support, and native Hedera adds no escrow. ERC-8004 identity and reputation are served on both Arc networks (not on Hedera). Native Hedera also rejects durable-evidence and unsupported extensions.

## Core Endpoints

- `POST /verify` - Verify payment authorization structure and signatures
- `POST /settle` - Submit verified payment to blockchain for settlement
- `GET /supported` - List all supported networks and payment schemes

## ERC-8004 Reputation (Trustless Agents)

The facilitator supports [ERC-8004](https://eips.ethereum.org/EIPS/eip-8004) for AI agent identity and reputation across **24 networks** (14 mainnets + 10 testnets), spanning both EVM and Solana.

**EVM networks:** `ethereum`, `base`, `polygon`, `arbitrum`, `optimism`, `celo`, `bsc`, `monad`, `avalanche`, `scroll`, `skale-base`, `arc`, `robinhood`, `base-sepolia`, `polygon-amoy`, `arbitrum-sepolia`, `optimism-sepolia`, `celo-sepolia`, `avalanche-fuji`, `skale-base-sepolia`, `arc-testnet`, `robinhood-testnet`

**Solana networks:** `solana`, `solana-devnet` (via [QuantuLabs 8004-solana](https://github.com/QuantuLabs/8004-solana) + [ATOM Engine](https://github.com/QuantuLabs/8004-atom))

**Note:** For EVM networks, `agentId` is a numeric uint256 (e.g., `42`). For Solana, `agentId` is a base58 Pubkey (e.g., `7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv`). Solana reputation responses include bonus `atomStats` with trust tiers, quality scores, and anti-Sybil metrics.

### Endpoints:
- `POST /register` - Register a new agent on-chain (gasless; sync or async via `Prefer: respond-async`)
- `GET /register/status/{job_id}` - Poll an async registration until `agentId` is ready
- `POST /feedback` - Reputation feedback the facilitator signs as itself, for its own stack services only (`X-UVD-Stack-Key`; anyone else gets `403 feedback_stack_services_only`). Raters use the prepare/submit pairs below
- `POST /feedback/revoke` - Revoke previously submitted feedback (EVM only). **Admin only**: requires `Authorization: Bearer <ERC8004_ADMIN_TOKEN>` and returns 404 when no token is configured
- `POST /erc8004/admin/retire-identity` - Retire an identity the facilitator holds by pointing its `agentURI` at the retirement document (EVM only). **Admin only**, same token and same 404
- `GET /erc8004/retired` - The registration file a retired identity points at
- `POST /feedback/evm/prepare` - Build the digest the RATER signs, for an EIP-7702 relayed rating (EVM)
- `POST /feedback/evm/submit` - Relay a rater-authored rating as a type-4 transaction, paying the gas (EVM)
- `POST /feedback/solana/prepare` - Build a feedback transaction for the RATER to sign (Solana)
- `POST /feedback/solana/submit` - Co-sign and send a rater-signed feedback transaction (Solana)
- `POST /feedback/response` - A response the facilitator signs as itself, for its own stack services only (same key, same `403`). Responders use `POST /feedback/response/evm/prepare` + `/submit`
- `GET /reputation/:network/:agentId` - Query agent reputation summary (EVM + Solana)
- `GET /identity/:network/:agentId` - Get agent identity from registry (EVM + Solana)
- `GET /identity/:network/:agentId/metadata/:key` - Read specific agent metadata (EVM + Solana)
- `GET /identity/:network/total-supply` - Get total registered agents on a network (EVM + Solana)

## Bazaar Discovery

Curated resource discovery for x402-enabled services. Entries carry a discovery `source`,
a liveness `health` status from periodic probing, and a curated `tier`
(`first_party` > `vip` > `verified` > `listed`) which also drives listing order.

Every public Bazaar surface exposes only what is **verified alive**: the last probe, made with
the request the listing declares, read a valid x402 challenge in the listing's own 402 -- or, for
an MCP endpoint, completed its handshake and listed a tool -- within the observed-terms freshness
window. Everything else stays in the catalog and keeps being probed, unseen.

- `GET /discovery/resources` - List verified-alive resources (filters: category, provider, tag, network, source, sourceFacilitator, health, tier; search: q, sort; router filters: maxPriceUsd, method, hasInputSchema, kind, excludeHost; any other parameter is a 400)
- `GET /discovery/stats` - Aggregate metrics of what is exposed (60s cache)
- `GET /bazaar` - HTML Bazaar explorer UI
- `GET /discovery/attestation/{hash}` - ERC-8004 attestation evidence body
- `GET /discovery/config` - The tuning this task resolved, and what it is spending
- `POST /discovery/register` - Register a new resource (rate limited)

**Admin** (require `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>`; return 404 when no admin token is configured):
- `POST /discovery/refresh` - Invalidate and re-read a resource's terms (never accepts terms)

- `DELETE /discovery/resources?url=...` - Permanently unregister a resource
- `POST /discovery/admin/suppress` - Hide a resource from listings without deleting it
- `POST /discovery/admin/release` - Un-suppress a resource
- `GET /discovery/admin/pending` - What is not exposed (not verified alive), with its health

## Errors

Every refusal is JSON with `content-type: application/json`, including the ones
a framework normally answers with an empty body: a `405` for the wrong method,
a `404` for a path nothing serves, and the `429` from the rate limiter. The
shape is:

```json
{
  "error": "human-readable, may change",
  "code": "machine_readable_stable",
  "hint": "what to do about it"
}
```

Branch on `code`, never on the prose in `error`. Codes in use include
`invalid_request_body`, `method_not_allowed`, `not_found`, `not_acceptable`,
`rate_limited` and `rate_limit_key_unavailable`; endpoint-specific codes are
documented on the operations that return them.

`network_retired` (`400` on `/verify` and `/settle`) means the request named a
chain by an identifier this facilitator used to publish and no longer serves.
The body carries the identifier sent as `network` and the one to use instead as
`replacement`. Today that is only `eip155:44787`, Celo Alfajores' chain id,
which `/supported` put on `celo-sepolia` by mistake through 2.39.0;
`celo-sepolia` is `eip155:11142220`. `eip155:333`, which it put on
`hyperevm-testnet` (chain 998), is not in the list: 333 belongs to another
chain, so it is refused as unknown.

`refund_extension_retired` (`400` on `/verify` and `/settle`, in `invalidReason` or
`errorReason`, with a `message` and a `hint`) means the payment carried the x402r
`refund` extension (`paymentPayload.extensions.refund`, a DepositRelay proxy as
`payTo`), retired in 2.59.0. Nothing was read from or sent to a chain, and the
payment is not verified or settled as `exact` either. Refundable payments use the
`escrow` scheme (PaymentOperator), listed in `/supported`.

`accepted_payment_requirements_mismatch` (`400` on `/verify` and `/settle`, in `code`,
with the term it names in `field`) means a v2 body whose `paymentPayload.accepted`
names other terms than its `paymentRequirements`. The payment is checked against
`paymentRequirements`, the seller's terms, so the buyer's copy must name the same.

`gas_over_limit` (`400` on `/settle`, in `error`) means the transaction would cost
more gas than the facilitator pays for its kind of call on that network
(`GET /config`, `evmGasCeilings`). Nothing was sent and no nonce was used; the same
request is refused again.

`settlement_landed_without_payment` (`200` on `/settle` with `success: false`, in
`errorReason`; Solana and Fogo) means a smart-wallet transaction confirmed on chain
without crediting `payTo` the price. The payment did not happen.

## Rate limits

Limits are per client IP and are reported on every rate-limited response, not
just on the refusal:

| Header | Present on | Meaning |
|---|---|---|
| `RateLimit-Policy` | `200` and `429` | the bucket this route draws on: `"<name>";q=<quota>;w=<window seconds>` |
| `RateLimit` | `200` and `429` | what is left of it: `"<name>";r=<remaining>;t=<seconds>` |
| `x-ratelimit-limit` | `200` and `429` | burst size of the bucket this route draws on |
| `x-ratelimit-remaining` | `200` and `429` | tokens left in that bucket |
| `retry-after` | `429` | seconds to wait before retrying |
| `x-ratelimit-after` | `429` | the same value under tower_governor's own name |

`RateLimit-Policy` and `RateLimit` follow draft-ietf-httpapi-ratelimit-headers
(Structured Fields). A caller that sends at most `q` requests in any `w`
seconds is never refused; `r` is what it may still spend within the next `t`
seconds. Two routes that share a bucket share its name (`/mcp` answers with
`"verify-settle"`). Every limit is also listed, before any request, in
`rate_limits` of `/.well-known/uvd-stack.json`.

Read `x-ratelimit-remaining` and slow down before it reaches zero. The buckets
refill one token every N seconds rather than granting N per minute, so the
sustained rate and the burst are different numbers. Surfaces have separate
buckets, with one deliberate exception: `POST /mcp` shares the `/verify` and
`/settle` bucket, because an `x402_settle` tool call costs the chain exactly
what `POST /settle` does. Free static routes (`/health`, `/supported`, the
discovery documents) carry no limit and therefore no headers.

The ERC-8004 writes that send a transaction (`POST /register`, `POST /feedback`
and the `/feedback/*` submits) are also limited per network per UTC day. Past
that limit they answer `429` with code `erc8004_daily_write_limit` and a
`retry-after` that runs to 00:00 UTC; other networks are not affected. On
`robinhood` and `robinhood-testnet` each transaction those writes send is also
held to a gas ceiling: one whose gas estimate is above it is not sent, and a
write refused that way before it sent anything answers `400` with `errorCode`
`erc8004_gas_over_limit` (`GET /config`, `erc8004DailyWriteCap.maxGasPerWrite`).

Separately from any bucket, admission to each task is checked before any
route runs, and a refusal means nothing was done; resend the same request:

| Status | `code` | When |
|---|---|---|
| `429` | `too_many_concurrent_requests` | this client IP already has its maximum of requests in flight |
| `408` | `request_timeout` | the whole body did not arrive within the deadline after the headers |
| `503` | `overloaded` | the task is at its ceiling of concurrent requests, whoever sent this one |

The `429` and `503` carry `retry-after: 1`. A request counts against the
task's ceiling only once its body is in. `/health` is never refused.

Ultravioleta DAO's own services present an `X-UVD-Stack-Key` and are not
charged to their address by any bucket or by the per-address ceiling (the
response carries `x-ratelimit-exempt` instead of the rate-limit headers above:
there is no bucket to report on); the body deadline, the task's ceiling and the
daily write limit still apply to them. The same holds for a client address on
the operator's IP allowlist (`x-ratelimit-exempt: ip-allowlist`). Every value in
force is published at `GET /config`, each bucket under the name its
`RateLimit-Policy` carries.

## Content negotiation

`GET /` answers `text/html` by default and `text/markdown` -- the bytes of
`/index.md` -- to a request whose `Accept` prefers it. `/llms.txt` relabels its
own bytes the same way. Those responses carry `Vary: Accept, Accept-Encoding`.
Negotiation follows RFC 9110 12.5.1: ranked by `q`, ties broken by specificity,
`q=0` honoured as a refusal, and a missing `Accept` or `*/*` treated as no
constraint rather than as grounds for a `406`.

## Protocol Documentation

- [x402 Protocol](https://x402.org)
- [EIP-3009 (transferWithAuthorization)](https://eips.ethereum.org/EIPS/eip-3009)
- [ERC-8004 (Trustless Agents)](https://eips.ethereum.org/EIPS/eip-8004)
- [Ultravioleta DAO](https://ultravioletadao.xyz)
"#,
        contact(
            name = "Ultravioleta DAO",
            url = "https://ultravioletadao.xyz",
        ),
        license(
            name = "Apache-2.0",
            url = "https://www.apache.org/licenses/LICENSE-2.0"
        )
    ),
    servers(
        (url = "https://facilitator.ultravioletadao.xyz", description = "Production"),
        (url = "http://localhost:8080", description = "Local Development")
    ),
    tags(
        (name = "Core", description = "Core x402 payment verification and settlement (exact, upto, escrow schemes)"),
        (name = "Escrow", description = "Gasless escrow lifecycle (authorize, release, refund, state query)"),
        (name = "Discovery", description = "Network and scheme discovery"),
        (name = "ERC-8004", description = "AI Agent reputation and identity (ERC-8004 Trustless Agents) - 24 networks (EVM + Solana)"),
        (name = "Bazaar", description = "Decentralized resource discovery registry"),
        (name = "Compliance", description = "OFAC compliance and sanctions screening"),
        (name = "Health", description = "Service health and status"),
        (name = "Agentic", description = "Machine-readable discovery surfaces (llms.txt, A2A card, x402 discovery, RFC 9727 catalog, skills index, MCP server card)"),
        (name = "MCP", description = "Model Context Protocol server (Streamable HTTP, stateless) exposing verify/settle/supported/accepts as tools")
    ),
    paths(
        // Core endpoints
        path_verify_get,
        path_verify_post,
        path_settle_get,
        path_settle_post,
        path_accepts_post,
        // Escrow endpoints
        path_escrow_state,
        // Discovery endpoints
        path_supported,
        path_networks_json,
        path_version,
        path_events,
        path_transactions,
        path_api_stats,
        // ERC-8004 endpoints
        path_register_get,
        path_register_post,
        path_register_status,
        path_feedback_get,
        path_feedback_post,
        path_feedback_evm_prepare,
        path_feedback_evm_submit,
        path_feedback_solana_prepare,
        path_feedback_solana_submit,
        path_feedback_revoke,
        path_erc8004_retire_identity,
        path_erc8004_retired,
        path_feedback_response,
        path_reputation,
        path_identity,
        path_identity_by_owner,
        path_identity_metadata,
        path_identity_total_supply,
        // Bazaar endpoints
        path_bazaar_list,
        path_bazaar_config,
        path_bazaar_refresh,
        path_bazaar_stats,
        path_bazaar_ui,
        path_bazaar_attestation,
        path_bazaar_register,
        path_bazaar_admin_delete,
        path_bazaar_admin_suppress,
        path_bazaar_admin_release,
        path_bazaar_admin_pending,
        // DX402 durable-evidence
        path_dx402_anchor,
        path_dx402_evidence,
        path_dx402_receipt,
        path_dx402_stats,
        path_dx402_blob,
        path_dx402_recover,
        path_dx402_repair,
        // Compliance
        path_blacklist,
        // Health
        path_health,
        path_health_ready,
        path_config,
        // Agentic discovery surfaces
        path_llms_txt,
        path_llms_full_txt,
        path_robots_txt,
        path_sitemap_xml,
        path_index_md,
        path_skill_md,
        path_auth_md,
        path_workflows_json,
        path_openapi_json,
        path_ard_json,
        path_agent_card,
        path_agent_json_legacy,
        path_x402_discovery,
        path_api_catalog,
        path_oauth_protected_resource,
        path_agent_skills_index,
        path_mcp_server_card,
        path_uvd_stack,
        // MCP
        path_mcp_post,
        path_mcp_get,
    )
)]
pub struct ApiDoc;

// ============================================================================
// Core Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/verify",
    tag = "Core",
    summary = "Get verification schema",
    description = "Returns the JSON schema for payment verification requests.",
    responses(
        (status = 200, description = "Verification schema", body = Object)
    )
)]
async fn path_verify_get() {}

#[utoipa::path(
    post,
    path = "/verify",
    tag = "Core",
    summary = "Verify payment authorization",
    description = r#"
Verifies an x402 payment authorization without settling it on-chain.

**Checks performed:**
- Payload structure validation
- Network-specific signature verification (EIP-712 on EVM; native buyer signatures on Hedera)
- Nonce validity
- Amount matching
- Network-specific validity windows (validAfter/validBefore on EVM; native transaction validity on Hedera)
- Token and network support

**Request body:**
```json
{
  "x402Version": 1,
  "paymentPayload": {
    "x402Version": 1,
    "scheme": "exact",
    "network": "base",
    "payload": {
      "signature": "0x111111111111111111111111111111111111111111111111111111111111111122222222222222222222222222222222222222222222222222222222222222221b",
      "authorization": {
        "from": "0x0000000000000000000000000000000000000001",
        "to": "0x0000000000000000000000000000000000000002",
        "value": "1000000",
        "validAfter": "1700000000",
        "validBefore": "1700100000",
        "nonce": "0x0000000000000000000000000000000000000000000000000000000000000001"
      }
    }
  },
  "paymentRequirements": {
    "scheme": "exact",
    "network": "base",
    "maxAmountRequired": "1000000",
    "resource": "https://example.com/protected",
    "description": "One API call",
    "mimeType": "application/json",
    "payTo": "0x0000000000000000000000000000000000000002",
    "maxTimeoutSeconds": 60,
    "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
  }
}
```

That body is runnable as printed. The signature and nonce are well-formed
placeholders, not a real authorization, so copied verbatim it answers `200` with
`"isValid": false` and `"invalidReason": "invalid_signature"`.

`invalidReason` is a snake_case token, one per cause: `invalid_signature`,
`invalid_timing`, `insufficient_funds`, `insufficient_value`,
`receiver_mismatch`, `invalid_network`, `invalid_scheme`,
`unexpected_settle_error`. Switch on it, but keep a default arm -- the list is
open. It was `null` for every cause before 2.13.0. On NEAR,
`recipient_not_registered` means `payTo` is not registered on the USDC
contract and the facilitator is not paying for new registrations right now;
registering it (`storage_deposit`) or retrying later clears it.

**Smart-wallet signatures.** An EVM `exact` signature must be 65 bytes. A
counterfactual wallet's EIP-6492 envelope never is, so it is `invalid_signature`
and no wallet is deployed on any network: the wallet has to be deployed first, or
the payer pays from an EOA. A deployed contract wallet's ERC-1271 signature passes
only when it is 65 bytes; the wrapped or passkey signatures most smart wallets
produce are longer and are refused the same way. Deployments are not sponsored;
the policy one would answer to (factories per network, the gas ceiling of that
transaction) is published by `GET /config` (`eip6492Sponsorship`), in `log` mode.

**Five things in that shape are load-bearing:**
- `paymentPayload` carries its own `x402Version`, `scheme` and `network` at its root.
- The signed data sits under `payload.authorization`, not directly under `payload`.
- The authorization's amount field is `value` (`maxAmountRequired` is the
  requirements' name for its own limit).
- `validAfter` and `validBefore` are **strings**: `"1700000000"`, not `1700000000`.
- `resource`, `description`, `mimeType` and `maxTimeoutSeconds` are required in
  `paymentRequirements` and have no defaults.

`network` is accepted in either spelling, in both objects: the x402 v1 name
(`"base"`) or the CAIP-2 identifier (`"eip155:8453"`). This is what lets an offer
taken straight from `/discovery/resources`, which is CAIP-2, be paid unmodified.

**The x402 v2 request body:**
```json
{
  "x402Version": 2,
  "paymentPayload": {
    "x402Version": 2,
    "payload": {
      "signature": "0x111111111111111111111111111111111111111111111111111111111111111122222222222222222222222222222222222222222222222222222222222222221b",
      "authorization": {
        "from": "0x0000000000000000000000000000000000000001",
        "to": "0x0000000000000000000000000000000000000002",
        "value": "1000000",
        "validAfter": "1700000000",
        "validBefore": "1700100000",
        "nonce": "0x0000000000000000000000000000000000000000000000000000000000000001"
      }
    }
  },
  "resource": {
    "url": "https://example.com/protected",
    "description": "One API call",
    "mimeType": "application/json"
  },
  "accepted": {
    "scheme": "exact",
    "network": "eip155:8453",
    "amount": "1000000",
    "payTo": "0x0000000000000000000000000000000000000002",
    "maxTimeoutSeconds": 60,
    "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
  }
}
```

v2 is a **different envelope**, not the v1 one with a `2` in it. There is no
`paymentRequirements`: the requirements split into `accepted` (what is charged:
`scheme`, `network`, `asset`, `amount`, `payTo`, `maxTimeoutSeconds`, optional
`extra`) and `resource` (what is sold: `url`, `description`, `mimeType`), both at
the top level. `maxAmountRequired` becomes `accepted.amount`, and
`paymentPayload` no longer carries `scheme`/`network` at its root — they live in
`accepted`. Unknown keys in `accepted` are ignored, so a `402` offer that also
carries `maxAmountRequired` or `resource` can be forwarded unedited.

`accepted.network` is **CAIP-2 only** — the one field where the two spellings are
not interchangeable. The v1 `paymentRequirements.network` and
`paymentPayload.network` take `"base"` or `"eip155:8453"`; `accepted.network`
takes `"eip155:8453"` and refuses `"base"`.

The two bodies above are the same payment written two ways, and they reduce to
the same internal request. Both are runnable as printed.

**On the inner copy of `resource`/`accepted`.** Earlier builds also required them
repeated *inside* `paymentPayload` and answered `400 data did not match any
variant of untagged enum VerifyRequestEnvelope` without it. The inner copy is now
optional and derived from the outer pair when absent; sending it still works
unchanged.

`POST /settle` takes exactly this body, in either version.

**Native Hedera v2 request:**
```json
{
  "x402Version": 2,
  "paymentPayload": {
    "x402Version": 2,
    "resource": {
      "url": "https://example.com/protected",
      "description": "One API call",
      "mimeType": "application/json"
    },
    "accepted": {
      "scheme": "exact",
      "network": "hedera:testnet",
      "asset": "0.0.429274",
      "amount": "1000",
      "payTo": "0.0.10576387",
      "maxTimeoutSeconds": 180,
      "extra": {
        "feePayer": "0.0.10576385"
      }
    },
    "payload": {
      "transaction": "BASE64_BUYER_SIGNED_TRANSACTION_LIST"
    }
  },
  "paymentRequirements": {
    "scheme": "exact",
    "network": "hedera:testnet",
    "asset": "0.0.429274",
    "amount": "1000",
    "payTo": "0.0.10576387",
    "maxTimeoutSeconds": 180,
    "extra": {
      "feePayer": "0.0.10576385"
    }
  }
}
```

The base64 value is a placeholder for the buyer-signed protobuf TransactionList;
build it with the Hedera client. The inner `accepted` and outer
`paymentRequirements` must match exactly. The generic EVM convenience rule about
omitting inner `accepted` does not apply to native Hedera. Unknown requirements,
extra fields and unsupported extensions are rejected. The buyer signs every frozen
node variant; the facilitator adds its signature only after inspection. Retry the
same payload and transaction ID after uncertainty. A successful settlement returns
a native ID such as `0.0.10576385@1789609553.483480778`; it is not an EVM hash.


"#,
    request_body(content = Object, description = "x402 verify request"),
    responses(
        (status = 200, description = "Verification result", body = Object,
            example = json!({
                "isValid": true
            })
        ),
        (status = 400, description = "Invalid request", body = Object,
            example = json!({
                "error": "Invalid signature"
            })
        )
    )
)]
async fn path_verify_post() {}

#[utoipa::path(
    get,
    path = "/settle",
    tag = "Core",
    summary = "Get settlement schema",
    description = "Returns the JSON schema for payment settlement requests.",
    responses(
        (status = 200, description = "Settlement schema", body = Object)
    )
)]
async fn path_settle_get() {}

#[utoipa::path(
    post,
    path = "/settle",
    tag = "Core",
    summary = "Settle payment on-chain",
    description = r#"
Submits a verified payment authorization to the blockchain for settlement.

**Process:**
1. Verifies the payment (same as /verify)
2. Calls `transferWithAuthorization` on the token contract
3. Returns transaction hash on success

**Exact with Permit2 (`extra.assetTransferMethod: "permit2"`, x402 v2 only):** for a token without ERC-3009, which `/supported` lists with `"assetTransferMethod": "permit2"`, the payload is `{signature, permit2Authorization: {from, permitted: {token, amount}, spender, nonce, deadline, witness: {to, validAfter}}}`. `spender` must be the `x402ExactPermit2Proxy` (`0x402085c248EeA27D92E8b30b2C58ed07f9E20001`), `witness.to` the `payTo`, `permitted.token` the `asset`, and `permitted.amount` exactly the required amount. `/verify` checks the EIP-712 signature (an EOA's, recovering `from`), the deadline and `validAfter`, that the Permit2 nonce is unspent, and the payer's allowance to Permit2 and balance; `/settle` calls the proxy's `settle`, which moves exactly the signed amount to the signed recipient. A refusal is `isValid: false` with a token such as `permit2_allowance_required`, `invalid_permit2_spender`, `permit2_amount_mismatch` or `permit2_invalid_nonce`.

**Response `network`:** an x402 v2 `exact` request is answered with the chain's CAIP-2 id (`eip155:8453`, `stellar:testnet`), as the v2 `SettlementResponse` names it; an x402 v1 request with its v1 name (`base`). An idempotent replay answers the bytes of the settle it replays.

**Upto Settlement (scheme: "upto"):**

When `scheme: "upto"`, the client provides a Permit2-signed authorization for a maximum amount.
The server settles for the actual usage amount (<= authorized max). If actual amount is 0, no
on-chain transaction is submitted.

Uses `x402UptoPermit2Proxy.settle(permit, amount, owner, witness, signature)` via Uniswap Permit2.
Each `upto` kind of `/supported` names `extra.facilitatorAddress`, the one address that settles on its network:
the client signs it into `permit2Authorization.witness.facilitator` (x402 Foundation `scheme_upto_evm.md`), and
a witness naming any other address is refused.

**Escrow / Commerce Lifecycle (scheme: "escrow" or "commerce"):**

Both `"escrow"` and `"commerce"` schemes are supported and functionally identical.
The `"commerce"` alias was introduced by x402r for marketplace integrations (e.g., Execution Market).
The `action` field controls the operation:

| Action | Description | Signature Required |
|--------|-------------|-------------------|
| `authorize` (default) | Lock funds in escrow | Yes (ERC-3009, by the payer) |
| `release` | Send escrowed funds to receiver | EIP-712 lifecycle order by the payer, the operator's declared lifecycle signer, or the operator owner (`payload.lifecycleAuth`) |
| `refundInEscrow` | Return escrowed funds to payer | EIP-712 lifecycle order by the receiver, the operator's declared lifecycle signer, the operator owner, or the payer once `authorizationExpiry` has passed |

Escrow contracts deployed on 13 networks. See `/supported` for networks with active PaymentOperator deployments.

`/settle` relays `authorize`, `release` and `refundInEscrow` only to the PaymentOperators this facilitator declares
for the network -- each `escrow` entry of `/supported` names one of them. A request whose `paymentInfo.operator`, or
the address the call would go to (`authorizeAddress`, else `operatorAddress`), is any other answers
`400 escrow_operator_not_served`, before anything is read or sent. To have an operator added, see "Escrow
PaymentOperators" in the repository's README.

**NEAR escrow (scheme `escrow` on `near` / `near-testnet`)** is a path of its own, into the Arras escrow
contracts: served only while `ENABLE_NEAR_ESCROW` is on and a contract is configured for the network
(`/supported` then lists an `escrow` kind there). The payload is `{"signedDelegateAction": "<base64 borsh>"}`,
relayed by NEP-366 like `exact` on NEAR, and the requirements name the one payment in `extra.nearEscrow`:
- a payment: `{contract, operatorId, msg, paymentId}`. The payer's delegate action calls `ft_transfer_call` on
  the network's USDC with `contract` as receiver, the required amount (never 0) and `msg` byte for byte.
- a lifecycle call: `{contract, action}`, `action` one of `release`, `refund`, `reclaim`, `withdraw`,
  `withdraw_for`, and no amount. The delegate action calls that method on `contract`; who may have it relayed
  is read from the escrow first (the operator's capturers, the payment's payer, status and deadlines, a
  claimable balance on an account registered on USDC).

Every relay counts against its sender's hour, authorizations and lifecycle calls alike: settle takes the slot
before sending (`NEAR_ESCROW_SENDER_PER_HOUR`, published as `senderPerHour`), and a sender whose hour is full is
refused with `near_escrow_sender_rate_limited` before anything is sent.

What the chain would refuse is refused before relaying, as far as the chain shows it. A payment is held to the
escrow's own state, read from its views (`get_config`, `get_operator`, `get_payment`, the payer's NEP-145
balance on the escrow), and a partial `release` to the payment's live amount; each refusal names the condition
(`near_escrow_paused`, `near_escrow_over_per_payment_cap`, `near_escrow_amount_exceeds_live`, ...). A
delegate action whose `max_block_height` is at or below the head the node answers is
`near_escrow_delegate_expired`, and one whose nonce is at or over that head's height times 1000000 is
`near_escrow_delegate_nonce_too_large`.

`authorize_from_budget` is validated, not relayed until v2 exposes a budget view
(`near_escrow_method_not_allowed`). A refusal is `isValid: false` / `success: false` with a `near_escrow_*`
reason; an outcome that shows no verdict is `502 settlement_unconfirmed` with the hash. A success carries
`extensions.nearEscrow` (`action`, `contract`, and `paymentId` or `account`).

**Arc, Arc testnet and Robinhood Chain (`robinhood`, not its testnet)** run the canonical commerce-payments v1.0.0 set -- AuthCaptureEscrow
`0xBdEA0D1bcC5966192B070Fdf62aB4EF5b4420cff`, ERC-3009 collector `0x0E3dF9510de65469C4518D7843919c0b8C7A7757`,
PaymentOperatorFactory v1.0.2 `0xc24153B7ED8DC03e551F29DDEeA5CadFe57e2716` -- and a request there must name
that escrow and collector. Every write there (`authorize`, `release`, `refundInEscrow`) goes to `paymentInfo.operator`
itself, and only once that address has code: a request whose call would go anywhere else answers
`400 escrow_operator_not_served` (above), and one whose operator has no code on the network answers
`422 operator_has_no_code`; neither sends a transaction. Their operators have no `release` / `refundInEscrow`: `release` is sent as
`capture(paymentInfo, amount, 0x)` and `refundInEscrow` as `void(paymentInfo, 0x)`, which returns the WHOLE
capturable amount, so `refundInEscrow` must name exactly that amount. Nothing capturable left answers
`409 nothing_to_void`; an `amount` of `0` answers `422 amount_required_on_generation` (it is never read as
"all of it"); any other amount answers `422 partial_refund_unsupported_on_generation`; and a chain read that
fails answers `502 chain_read_unavailable` with `retryable: true`. None of them sends a transaction.
`authorize` on these networks takes EOA signatures only, and is placed against a listed PaymentOperator only once that
operator has passed its on-chain self-check: until then it answers `503 operator_not_verified`, retryable --
the expected case being an operator that is declared but not deployed yet. On Robinhood Chain the token is
USDG (`0x5fc5360D0400a0Fd4f2af552ADD042D716F1d168`, EIP-712 domain `Global Dollar` / `1`), and the only one its rail
moves: on `/settle` a request moving any other `paymentInfo.token` answers `400 escrow_token_not_served`, for all
three writes and before anything is read or sent.

**Lifecycle orders.** `release` and `refundInEscrow` carry no ERC-3009 signature (the funds are
already escrowed) but they do move money, so they carry `payload.lifecycleAuth`: an EIP-712
signature over `LifecycleOrder(string action, uint256 amount, uint256 deadline, bytes32 nonce, PaymentInfo paymentInfo)`
with domain `{ name: "x402 escrow lifecycle", version: "1", chainId }` and `PaymentInfo` the
AuthCaptureEscrow type verbatim. The "operator owner" is the operator's `FEE_RECIPIENT()`
(`FEE_RECEIVER()` on Arc and Robinhood Chain), read on chain. The operator's declared lifecycle signer is the key this
facilitator's operator table names for `paymentInfo.operator` on that network (role `declared_signer`), checked
without reading the chain; every x402r (EVM) `escrow` entry of `/supported` announces the network's declared
signers in `extra.lifecycleSigners` (operator -> signer, `{}` when none, lowercase addresses, the same map on every
escrow entry of the network) with `extra.lifecycleSignersVersion: 1`, and both fields are absent from every other
entry (the NEAR `escrow` one included). Without `lifecycleSignersVersion`, or with a version other than `1`, there
is no declared signer. Whether the order is required is governed by `ESCROW_LIFECYCLE_AUTH` (`off` | `log` |
`enforce`) and, per operator, by the operator table: an operator the table enforces requires it even under `log`
(`off` turns every check off). `GET /settle` publishes the global mode as `escrowLifecycleAuth` and the enforced
operators per network as `escrowLifecycleEnforced`; every x402r `escrow` entry of `/supported` says whether its
operator requires the order now in `extra.lifecycleEnforced` (boolean) with `extra.lifecycleEnforcedVersion: 1`.
Under enforcement a missing or invalid order is 403 with a bounded `errorReason` (`missing`, `bad_signature`,
`expired`, `deadline_too_far`, `replayed`, `unauthorized_role`); `owner_unverifiable` is 502 and retryable,
and its nonce is not spent. Neither is the nonce of an order whose send never left the facilitator (nothing was
signed, or the connection was refused): the same request can be retried. Once a request of the send has left, a
failed `release` or `refundInEscrow` is 502 with `error: broadcast_uncertain` and `retryable: false` whatever the
answer, a node's refusal included (behind a load balancer another node may hold the transaction), plus
`transaction` and `paymentId` when one transaction may have left, and its nonce stays spent: check the chain before
anything else, and sign a new order to try again.

**Escrow release/refund payload**:
```json
{
  "scheme": "escrow",
  "action": "release",
  "payload": {
    "paymentInfo": { "operator": "0x...", "receiver": "0x...", ... },
    "payer": "0x...",
    "amount": "1000000",
    "lifecycleAuth": {
      "signer": "0x...",
      "deadline": 1757088000,
      "nonce": "0x<32 bytes>",
      "signature": "0x<65 bytes>"
    }
  },
  "paymentRequirements": {
    "network": "eip155:8453",
    "extra": { "escrowAddress": "0x...", "operatorAddress": "0x...", "tokenCollector": "0x..." }
  }
}
```

**Response on success:**
```json
{
  "success": true,
  "transaction": "0x...",
  "transactionHash": "0x...",
  "paymentId": "0x...",
  "network": "base",
  "payer": "0x..."
}
```

`transaction`, `transactionHash` and `transaction_hash` are the same value under
the three names clients read it by. `paymentId` is `keccak256(caip2 || txHash)`,
the key DX402 evidence is stored under, so it is what `/dx402/evidence/{paymentId}`
and `/dx402/receipt/{paymentId}` take.

Send an `Idempotency-Key` header to make a retry safe: the same key with the same
body replays the first response (marked `Idempotent-Replayed: true`), the same
key with a different body is refused with `409`, and an unreachable idempotency
store fails closed with `503` rather than settling something it could not
deduplicate.

**Response on failure:**
```json
{
  "success": false,
  "errorReason": "insufficient_funds",
  "payer": "0x...",
  "network": "base"
}
```

**Response when the transaction may already be on chain** (`502`):
```json
{
  "error": "settlement_unconfirmed",
  "transaction": "0x...",
  "paymentId": "0x...",
  "retryable": false
}
```

This is not a verdict. The transaction was handed to the network, or may have
been, and the facilitator never learned its fate: the receipt did not arrive,
the node's answer to the send itself was lost (a timeout, a dropped connection,
a gateway error), or the node said it already holds the transaction. It may be
mined. `retryable` is `false` and is load-bearing: retrying re-signs a **fresh**
authorization for the same purchase, which is a new and perfectly valid payment
that the token's own EIP-3009 nonce check cannot stop, so a retry here is how a
buyer pays twice. Look the `transaction` up on chain instead. `paymentId` is
derived exactly as on the success path, so a transaction later found confirmed
carries the same identifier.

Every network family answers this way, with the hash in its own chain's
encoding: EVM, Solana, NEAR, Stellar, Algorand, Sui, XRPL and native Hedera
(where it is the transaction id). On Solana that includes the sweep of a
settlement account (`settleSecretKey`), which answered `400
contract_call_failed` until 2.39.6. Until 2.39.6 NEAR, Stellar, Algorand, Sui and
XRPL reported a submission whose answer was lost as `200` with
`success: false` and no transaction, which reads as "the payment did not
happen".

Do not collapse this with the other `502`, `upstream_rpc_unavailable`, which
carries `Retry-After` and is a plain upstream failure. Branch on `error`.

**The rule for every `/settle` failure.** An answer produced after the
transaction may have left says so in its body: `"retryable": false`, no
`Retry-After`, and `transaction` with its `paymentId` whenever the facilitator
knows them. For a seller that means one thing: **do not ask the buyer to sign
again.** Look the transaction up (on the receipt rail, poll the receipt) and
deliver if it settled; only a transaction not found after that chain's finality
window is gone, and only then is a new authorization safe. An answer that
carries neither `retryable: false` nor a `transaction` was produced before
anything was sent, with one exception: `200` with `success: false` and
`errorReason: "transaction_already_submitted"` (Sui and native Hedera) means
another settle already took that transaction or has already settled it, and
this one sent nothing of its own. It is not a payment for this request, so do
not deliver on it, and before asking for a new signature look the transaction
up: on native Hedera it is gone only once its validity window (`validStart`
plus its valid duration) has passed and the chain does not have it.

**Why a chain write failed, as a token.** Since 2026-09-10 the `error` field on a
failed write names the stage and reason rather than only saying "node or caller".
The set is closed:

| `error` | Status | `Retry-After` | Body | What it means for a seller |
|---|---|---|---|---|
| `settlement_unconfirmed` | 502 | **none** | `retryable: false`, `transaction`, `paymentId` | Sent, no verdict. **Do not ask for a new signature**: look the transaction up. |
| `broadcast_uncertain` | 502 | **none** | `retryable: false`, and `transaction` + `paymentId` when one transaction may have left | The transaction may have been handed to the network: the send was refused on nonce grounds after the signer's count moved (no hash can be named), or, for an escrow `release` or `refundInEscrow`, the node refused a request of the send that had left the facilitator (behind a load balancer another node may hold the transaction). **Do not ask for a new signature**: check the payer's transfer on chain first. |
| `receipt_pending` | 502 | **none** | `retryable: false` | Broadcast succeeded, the receipt has not arrived. **Do not ask for a new signature.** |
| `contract_call_failed` | 400 | — | — | The chain executed the call and rejected it, or the failure could not be classified. Fix the request. |
| `facilitator_signer_unfunded` | **503** | ~300s | — | **The facilitator's own signer cannot cover gas on this network.** Nothing about the request is wrong. Until 2026-09-10 this was reported as `upstream_rpc_unavailable` with `Retry-After: 30`, because the node returns it under JSON-RPC code `-32000` like a genuine outage. A retry cannot help before an operator restores the signer's usable margin, so the hint is minutes and jittered. Not an escrow `release` or `refundInEscrow`: refused for gas once a request of its send has left, it answers `broadcast_uncertain`. |
| `upstream_nonce_or_mempool` | 502 | 30s | — | The node refused on nonce or mempool grounds and never queued the transaction. Safe to resend the same request. Not an escrow `release` or `refundInEscrow`, which answers `broadcast_uncertain`. |
| `upstream_rate_limited` | 503 | 60s | — | The facilitator is being rate limited by this network's RPC provider. |
| `upstream_rpc_unavailable` | 502 | 30s | — | The node could not answer before anything was sent. Unchanged. |
| `writer_lease_unavailable` | 503 | 5s | — | This facilitator task was not authorised to sign for the shared EVM signer at the moment it asked. Nothing about the request is wrong; another task can serve it within a lease interval. |

A task that is not the EVM signer forwards the settle to the one that is. When
that hop fails before the signer received it, the answer is `503` with
`reason: forward_failed` and `Retry-After: 5`: resend. When the signer may have
received it (the hop timed out or dropped after sending, or its answer was
lost), the answer is `502` with `reason: forward_unconfirmed`,
`retryable: false` and no `Retry-After`: it may have been executed, so do not
ask for a new signature.

`upto` and `escrow` answer a transaction that may have left the same way:
`502` with `success: false`, `retryable: false`, `error`
(`settlement_unconfirmed` with `transaction` and `paymentId`, or
`broadcast_uncertain`) and `errorReason`. Until 2.39.6 `upto` answered `400`
with the error text, and the escrow scheme answered without the
hash. `fhe-transfer` settles on the FHE facilitator's side: its `502` carries
`retryable: false` unless the request provably never reached it or it answered
with a `4xx`.

On the receipt rail (the networks `GET /receipts` lists), a failure answered after the send
latched or its bytes were prepared carries `retryable: false`, no
`Retry-After`, and the prepared `transaction` with its `paymentId`; so does
`502 receipt_response_unreadable`, with the receipt. The `503` answers with
`safeToRetry: true` sent nothing and are unchanged.

The body is the signal, not the status code: three of these are `502` and must
never be retried automatically, and each says so with `"retryable": false`.

**Envelope shapes.** `/settle` and `/verify` share one parser, so both the x402
v1 envelope (`paymentPayload` + `paymentRequirements`) and the x402 v2 envelope
(`paymentPayload` + `resource` + `accepted`, no `paymentRequirements`) are
accepted here on identical terms. Both are written out under `POST /verify`.
"#,
    request_body(content = Object, description = "x402 settle request"),
    responses(
        (status = 200, description = "Settlement result", body = Object),
        (status = 400, description = "Settlement failed", body = Object),
        (
            status = 503,
            description = "`facilitator_signer_unfunded` (the facilitator's signer cannot cover gas                            on this network), `upstream_rate_limited`, or                            `writer_lease_unavailable` (this task was not authorised to sign).                            None is caused by the request; all carry `Retry-After`.",
            body = Object
        ),
        (
            status = 502,
            description = "`settlement_unconfirmed` / `broadcast_uncertain` / `receipt_pending`: the                            transaction may already be on chain -- the body carries                            `retryable: false` (and `transaction` + `paymentId` when known) and                            there is NO `Retry-After`. Do not ask the buyer to sign again. Also                            `upstream_rpc_unavailable` and `upstream_nonce_or_mempool`, which                            were answered before anything was sent and carry `Retry-After`.",
            body = Object
        )
    )
)]
async fn path_settle_post() {}

#[utoipa::path(
    post,
    path = "/accepts",
    tag = "Core",
    summary = "Negotiate payment requirements (Faremeter middleware)",
    description = r#"
Negotiation endpoint used by `@faremeter/middleware` and compatible x402 clients.

Receives merchant payment requirements, matches them against the facilitator's
supported capabilities, and returns enriched requirements with facilitator-specific
data (feePayer, tokens, escrow contracts, etc.).

**How it works:**
1. Middleware sends the merchant's desired payment requirements
2. Facilitator filters to only those it can handle (matching scheme + network)
3. Facilitator enriches each match with `extra` data (feePayer, tokens, features)
4. Middleware uses the enriched requirements in the 402 response to clients

**Supports both v1 and v2 network formats** (auto-detected):
- v1: `"network": "base"` (string enum)
- v2: `"network": "eip155:8453"` (CAIP-2 format)

**Request body:**
```json
{
  "x402Version": 1,
  "accepts": [
    {
      "scheme": "exact",
      "network": "solana",
      "maxAmountRequired": "10000",
      "asset": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
      "payTo": "SomePublicKey...",
      "description": "Access to premium API",
      "maxTimeoutSeconds": 90,
      "resource": "https://api.example.com/data"
    }
  ],
  "error": ""
}
```

**Response (enriched):**
```json
{
  "x402Version": 1,
  "accepts": [
    {
      "scheme": "exact",
      "network": "solana",
      "maxAmountRequired": "10000",
      "asset": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
      "payTo": "SomePublicKey...",
      "description": "Access to premium API",
      "maxTimeoutSeconds": 90,
      "resource": "https://api.example.com/data",
      "extra": {
        "feePayer": "F742C4VfFLQ9zRQyithoj5229ZgtX2WqKCSFKgH2EThq",
        "tokens": [
          { "token": "usdc", "address": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v", "decimals": 6 }
        ]
      }
    }
  ],
  "error": ""
}
```

**Requirements this facilitator cannot serve are reported, not dropped.**

Every requirement that does not survive the match comes back in `rejected`, an
array that is ALWAYS present -- empty when everything matched. Each entry carries
the offending `index`, the `scheme` and `network` as you sent them, a `reason`
from a bounded vocabulary, and an advisory `detail`.

| `reason` | What it means | What to do |
|---|---|---|
| `malformed` | `scheme` or `network` missing, or not a string | Fix the requirement |
| `network_unknown` | That string names no chain, in either spelling | Read `GET /supported` |
| `scheme_unknown` | Not an x402 scheme this facilitator implements | Read `GET /supported` |
| `network_unsupported` | A known chain this deployment does not serve | Offer another chain |
| `scheme_unsupported_on_network` | Both known, but not that pair | `detail` names what IS served there |

`reason` is a closed set -- switch on it. `detail` is prose and may change.

Note the status code does not move: a negotiation in which nothing matched is
still `HTTP 200`, because the request was well formed. Branch on
`accepts.length` and `rejected`, not on the status.
"#,
    request_body(content = Object, description = "Merchant payment requirements to negotiate"),
    responses(
        (status = 200, description = "Enriched payment requirements", body = Object,
            example = json!({
                "x402Version": 1,
                "accepts": [
                    {
                        "scheme": "exact",
                        "network": "base",
                        "maxAmountRequired": "1000000",
                        "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                        "payTo": "0x...",
                        "extra": {
                            "tokens": [
                                { "token": "usdc", "address": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", "decimals": 6 }
                            ]
                        }
                    }
                ],
                "rejected": [
                    {
                        "index": 1,
                        "scheme": "exact",
                        "network": "cosmos:hub-4",
                        "reason": "network_unknown",
                        "detail": "`cosmos:hub-4` names no chain this facilitator knows, under either the x402 v1 name (\"base\") or the CAIP-2 identifier (\"eip155:8453\"). GET /supported lists every network served, in both spellings"
                    }
                ],
                "error": ""
            })
        ),
        (status = 400, description = "Invalid request", body = Object,
            example = json!({
                "x402Version": 1,
                "accepts": [],
                "error": "Missing or invalid 'accepts' array"
            })
        )
    )
)]
async fn path_accepts_post() {}

// ============================================================================
// Escrow Endpoints
// ============================================================================

#[utoipa::path(
    post,
    path = "/escrow/state",
    tag = "Escrow",
    summary = "Query escrow payment state",
    description = r#"
Queries the on-chain state of an escrow payment from the AuthCaptureEscrow contract.
This is a read-only view call (no gas consumed).

Returns the capturable amount, refundable amount, and whether payment has been fully collected.

**Request body:**
```json
{
  "paymentInfo": {
    "operator": "0x...",
    "receiver": "0x...",
    "token": "0x...",
    "maxAmount": "1000000",
    "preApprovalExpiry": 281474976710655,
    "authorizationExpiry": 281474976710655,
    "refundExpiry": 281474976710655,
    "minFeeBps": 0,
    "maxFeeBps": 100,
    "feeReceiver": "0x...",
    "salt": "0x..."
  },
  "payer": "0x...",
  "network": "eip155:8453",
  "extra": {
    "escrowAddress": "0x...",
    "operatorAddress": "0x...",
    "tokenCollector": "0x..."
  }
}
```

**Response:**
```json
{
  "hasCollectedPayment": false,
  "capturableAmount": "1000000",
  "refundableAmount": "0",
  "paymentInfoHash": "0x...",
  "network": "eip155:8453"
}
```
"#,
    request_body(content = Object, description = "Escrow state query"),
    responses(
        (status = 200, description = "Escrow state", body = Object,
            example = json!({
                "hasCollectedPayment": false,
                "capturableAmount": "1000000",
                "refundableAmount": "0",
                "paymentInfoHash": "0xabcdef...",
                "network": "eip155:8453"
            })
        ),
        (status = 400, description = "Query failed", body = Object)
    )
)]
async fn path_escrow_state() {}

// ============================================================================
// Discovery Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/supported",
    tag = "Discovery",
    summary = "List supported payment kinds",
    description = r#"
Returns all supported payment kinds (network + scheme + version combinations).

**Schemes:** every one of them is advertised under BOTH ways of naming a chain (v1 and v2 formats).
- `exact` - Direct EIP-3009 payment settlement; a token listed with `"assetTransferMethod": "permit2"` is paid through Permit2 and the `x402ExactPermit2Proxy` instead (x402 v2 only)
- `upto` - Permit2-based variable amount settlement. Client authorizes a max amount; server settles actual usage (<= max). Ideal for usage-based pricing (LLM tokens, bandwidth, metered APIs).
- `escrow` / `commerce` - x402r PaymentOperator escrow
- `fhe_transfer` - FHE encrypted transfer via Zama

Until 2026-09-03 `escrow`, `commerce` and `upto` appeared **only** under CAIP-2 network ids, so a client that discovered schemes by reading the v1 entries concluded this facilitator had no escrow at all. They now appear under both.

**Upto networks (11):** Base, Optimism, Arbitrum, Polygon, BSC, Ethereum, HyperEVM, Monad, Base Sepolia, Avalanche Fuji, Arbitrum Sepolia — via the x402UptoPermit2Proxy contract (Permit2-based, canonical CREATE2 address `0x4020A4f3b7b90ccA423B9fabCc0CE57C6C240002`).

`upto` is **not** available on every EVM network that supports `exact`. The proxy address is identical on all chains because it is deployed with CREATE2, but the deployment still has to be replayed per chain, and on Avalanche, Celo, Scroll, Unichain, Optimism Sepolia and HashKey Chain (mainnet and testnet) it never was — the address has no code there. Query `/supported` rather than assuming: it now lists `upto` only where settlement can actually succeed.

**Escrow networks (13):** `base-sepolia`, `base`, `ethereum`, `polygon`, `arbitrum`, `celo`, `monad`, `avalanche`, `optimism`, `skale-base`, `arc`, `arc-testnet`, `robinhood`.
Each lists `commerce`, and `escrow` once per PaymentOperator the facilitator declares for it; on `arc`, `arc-testnet` and `robinhood` an operator is listed only once it has passed its on-chain self-check.

**NEAR escrow:** `near` / `near-testnet` list an `escrow` kind only while `ENABLE_NEAR_ESCROW` is on and a contract is configured for the network; they are not PaymentOperator networks. Its `extra.nearEscrow` is plural -- `{contracts, operatorIds, minGasTgas, maxGasTgas, senderPerHour}`, every contract and operator accepted -- while a 402 names one of each in its own `extra.nearEscrow` (see `POST /settle`). `POST /accepts` never merges the plural one into a requirement.

**Extensions:** the `extensions` array lists what this deployment actually serves — `bazaar`, and `durable-evidence` **only when DX402 is serviceable** (enabled *and* its store and index are configured), so no client builds against `/dx402/*` routes that would 404.

**Signers:** `signers` maps each network, by its CAIP-2 id, to the accounts the facilitator signs or pays for its settlements with there. On EVM networks, every key it rotates through (the mainnet key on mainnets, the testnet key on testnets; EIP-55 checksummed). On Solana and Fogo, the fee payer; on Stellar and Algorand, the account that signs and pays; on Sui, the gas sponsor (a settle whose sender pays its own gas carries no signature of ours). Those are derived from the keys at runtime, so a rotated key appears as soon as it signs. On NEAR, the relayer account, and on native Hedera, the fee payer account: accounts the facilitator is configured with and signs for with their keys. XRPL lists none: the payer signs and pays for its own transaction, and the facilitator only relays it. Use `signers` to attribute a settlement to this facilitator; it is never a `payTo`.

**Response includes both v1 and v2 formats:**
- v1: `"network": "base"` (string enum)
- v2: `"network": "eip155:8453"` (CAIP-2 format)

The two entries for one chain are separate objects. `networkAliases` is what ties them together: it lists every identifier naming that same chain, the entry's own included, so a reader never has to pair them by guesswork. The field is optional and additive - it is absent for a network the facilitator cannot resolve, and no other field changed shape or name.
"#,
    responses(
        (status = 200, description = "Supported payment kinds", body = Object,
            example = json!({
                "kinds": [
                    {
                        "x402Version": 1,
                        "scheme": "exact",
                        "network": "base",
                        "networkAliases": ["base", "eip155:8453"]
                    },
                    {
                        "x402Version": 2,
                        "scheme": "exact",
                        "network": "eip155:8453",
                        "networkAliases": ["base", "eip155:8453"]
                    },
                    {
                        "x402Version": 1,
                        "scheme": "upto",
                        "network": "base",
                        "networkAliases": ["base", "eip155:8453"]
                    },
                    {
                        "x402Version": 2,
                        "scheme": "upto",
                        "network": "eip155:8453",
                        "networkAliases": ["base", "eip155:8453"]
                    },
                    {
                        "x402Version": 2,
                        "scheme": "escrow",
                        "network": "eip155:8453",
                        "networkAliases": ["base", "eip155:8453"],
                        "extra": {
                            "escrowAddress": "0xb9488351E48b23D798f24e8174514F28B741Eb4f",
                            "operatorAddress": "0x...",
                            "tokenCollector": "0x48ADf6E37F9b31dC2AAD0462C5862B5422C736B8"
                        }
                    }
                ]
            })
        )
    )
)]
async fn path_supported() {}

#[utoipa::path(
    get,
    path = "/networks.json",
    tag = "Discovery",
    summary = "How to present each served network",
    description = r#"
One row per network `/supported` serves, with what a network picker needs and `/supported` does not carry: a name, an icon, an explorer and the testnet flag.

**The rows are `/supported`.** The document is built from the `/supported` body itself, grouped by chain: a network has a row if and only if `/supported` names it, and `id` / `caip2` are the two identifiers `/supported` uses for it (native Hedera has no v1 name, so its `id` is its CAIP-2 id, as on `/supported`). Every `network` in `/supported` is some row's `id` or `caip2`. `schemes`, and each token's `address` and `decimals`, are read off the same entries.

- `family`: `evm`, `svm`, `near`, `stellar`, `algorand`, `sui`, `xrpl` or `hedera`. `chainId` is the EVM chain id, `null` elsewhere.
- `explorer`: `{base, tx, address}`, where `tx` and `address` are templates with a `{tx}` / `{address}` placeholder. Substitute a URL-encoded value.
- `icon`: absolute URL of a PNG this facilitator serves.
- `tokens[]`: `{symbol, address, decimals, eip712, usdPegged, icon}`. `eip712` is the `{name, version}` domain `/verify` resolves for that EVM deployment (`null` off EVM); `usdPegged` is false for EURC and XRP; `icon` is `null` where no image exists (XRP); `assetTransferMethod` appears only on a token paid through Permit2 (`"permit2"`: CAUD on Polygon), as `/supported` publishes it.

Only the presentation (names, icons, explorers, `usdPegged`) comes from `config/supported_tokens.json` in the repository, compiled into the binary. A served network it does not describe still gets its row, with `explorer` and `icon` null, rather than disappearing. Cached for five minutes. `/supported` itself is unchanged: it is protocol, and this is not.
"#,
    responses(
        (status = 200, description = "One row per served network", body = Object,
            example = json!({
                "networks": [
                    {
                        "id": "base",
                        "caip2": "eip155:8453",
                        "family": "evm",
                        "chainId": 8453,
                        "testnet": false,
                        "displayName": "Base",
                        "explorer": {
                            "base": "https://basescan.org",
                            "tx": "https://basescan.org/tx/{tx}",
                            "address": "https://basescan.org/address/{address}"
                        },
                        "icon": "https://facilitator.ultravioletadao.xyz/base.png",
                        "schemes": ["commerce", "escrow", "exact", "upto"],
                        "tokens": [
                            {
                                "symbol": "USDC",
                                "address": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                                "decimals": 6,
                                "eip712": {"name": "USD Coin", "version": "2"},
                                "usdPegged": true,
                                "icon": "https://facilitator.ultravioletadao.xyz/usdc.png"
                            }
                        ]
                    },
                    {
                        "id": "hedera:mainnet",
                        "caip2": "hedera:mainnet",
                        "family": "hedera",
                        "chainId": null,
                        "testnet": false,
                        "displayName": "Hedera",
                        "explorer": {
                            "base": "https://hashscan.io/mainnet",
                            "tx": "https://hashscan.io/mainnet/transaction/{tx}",
                            "address": "https://hashscan.io/mainnet/account/{address}"
                        },
                        "icon": "https://facilitator.ultravioletadao.xyz/hedera.png",
                        "schemes": ["exact"],
                        "tokens": [
                            {"symbol": "USDC", "address": "0.0.456858", "decimals": 6, "eip712": null, "usdPegged": true, "icon": "https://facilitator.ultravioletadao.xyz/usdc.png"}
                        ]
                    }
                ]
            })
        )
    )
)]
async fn path_networks_json() {}

#[utoipa::path(
    get,
    path = "/version",
    tag = "Discovery",
    summary = "Get facilitator version",
    description = "Returns the current version of the facilitator. The version always matches the Cargo.toml package version.",
    responses(
        (status = 200, description = "Version info", body = Object,
            example = json!({
                "version": "(current Cargo.toml version)"
            })
        )
    )
)]
async fn path_version() {}

#[utoipa::path(
    get,
    path = "/events",
    tag = "Discovery",
    summary = "Live traffic stream (Server-Sent Events)",
    description = "Streams one Server-Sent Event per facilitator operation, so observers can \
render live traffic without scraping logs. The SSE `event:` name is the operation \
(`verify` or `settle`) and `data:` is the JSON payload below; a `:keepalive` comment every \
15s holds the connection open through the load balancer.\n\n\
`network` is the facilitator's canonical slug, the same one `/supported` uses. A `settle` \
carries the transaction hash; a `verify` has none, because nothing has settled yet.\n\n\
The stream is lossy on purpose: it can never slow down or fail a payment, so a subscriber \
that falls behind loses events and stays connected. It is also bounded — the endpoint \
returns **503** with `Retry-After` once the concurrent-subscriber cap is reached, and **404** \
when the operator has disabled it with `X402_EVENTS_ENABLED=false`.\n\n\
Operators can narrow what is published without a code change: `X402_EVENTS_DETAIL=minimal` \
drops `payer`/`tx`/`amount`/`asset`, and `X402_EVENTS_SCOPE=allowlist` restricts the stream \
to payers in `X402_EVENTS_ALLOWLIST`.\n\n\
By default operations that ERROR are not published, so `ok:false` only ever means \
\"resolved and came back negative\". Set `X402_EVENTS_PUBLISH_FAILURES=true` to emit them; \
they carry an `error` field holding a bounded CATEGORY (`contract_revert`, \
`invalid_signature`, `insufficient_funds`, …) and never the error text.",
    responses(
        (status = 200, description = "SSE stream of traffic events (`text/event-stream`)", body = Object,
            example = json!({
                "ts": 1769000000000_u64,
                "kind": "settle",
                "network": "base",
                "ok": true,
                "payer": "0x...",
                "tx": "0x...",
                "amount": "20000",
                "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                "resource": "https://api.example.com/premium-data",
                "payTo": "0x...",
                "description": "Premium data feed",
                "scheme": "exact"
            })
        ),
        (status = 404, description = "Stream disabled by the operator (X402_EVENTS_ENABLED=false)"),
        (status = 503, description = "Concurrent-subscriber cap reached; retry after the `Retry-After` delay")
    )
)]
async fn path_events() {}

#[utoipa::path(
    get,
    path = "/transactions",
    tag = "Discovery",
    summary = "Recent operations the facilitator recorded",
    description = "Recent verify/settle operations, newest first.\n\n**This is an index, not a ledger.** The record is written best-effort AFTER the operation resolved, so an unreachable store loses rows and never blocks a payment. The chain is authoritative; a row missing here does not mean the payment did not happen.\n\nCounting starts when the store was enabled — earlier operations are absent, not zero. `limit` is capped at 200.",
    params(
        ("limit" = Option<usize>, Query, description = "Rows to return (1-200, default 50)"),
        ("network" = Option<String>, Query, description = "Canonical slug, e.g. `base`")
    ),
    responses(
        (status = 200, description = "Recent operations", body = Object),
        (status = 503, description = "Transaction store unavailable or not configured")
    )
)]
async fn path_transactions() {}

#[utoipa::path(
    get,
    path = "/api/stats",
    tag = "Discovery",
    summary = "Pre-aggregated totals per network and asset",
    description = "Totals maintained on write, so the cost of this call does not grow with history — it never scans.\n\nTwo caveats travel in the response body because they change how the numbers should be read. **Operations that ERROR are not recorded at all**, so a 100% success rate means 'no failures were recorded', not 'no failures occurred'. And **counting began when the store was enabled**, so anything settled before that is unknown rather than zero.\n\n`volumeAtomic` is a STRING: these are u256-shaped values and a JSON number silently loses precision above 2^53.",
    responses(
        (status = 200, description = "Aggregated totals", body = Object),
        (status = 503, description = "Store unavailable or not configured")
    )
)]
async fn path_api_stats() {}

// ============================================================================
// DX402 durable-evidence
// ============================================================================

#[utoipa::path(
    post,
    path = "/dx402/anchor",
    tag = "DX402",
    summary = "Register sealed evidence for a settled payment",
    description = "A resource server reports that it sealed a response body and wrote the ciphertext somewhere durable. The facilitator notarises the claim with an EIP-712 `EvidenceReceipt` and indexes it.\n\n**This request carries metadata only.** The plaintext never reaches the facilitator, and in `direct` mode neither does anything that could decrypt it — the content key is wrapped to the payer's own public key, recovered from the payment signature. A leak of this facilitator's storage reveals pointers and hashes, never payloads.\n\n**Every anchor is judged against the chain.** Send `proofOfPayment` (from `/settle`) and `sellerSignature` (EIP-712 `DX402 Anchor` by the payee; raw ed25519 for Solana/Stellar payees). The record carries `verified` (the chain confirmed the payee and the payer) and `signed` (the signature matched the payee you declared — a diagnostic, not proof). Authority is a ladder: provisional < signed < verified; a weaker claim never locks out a stronger one, and only `verified` is final. `DX402_REQUIRE_PROOF=false` (phase 1, default) records failing anchors as provisional with `notVerifiedReason`; phase 2 rejects them with 402.\n\n**Payments released from an x402r escrow** must add `escrowRelease` (the escrow authorization plus the funder): on that rail the ERC-20 `from` is the operator's TokenStore, so the facilitator asks the escrow to `getHash` the authorization and requires a `paymentInfoHash` this very transaction captured. A transaction that settled more than one escrow payment is refused (`dx402_escrow_release_ambiguous`). The authorization's `token` must be the one the verified `Transfer` was emitted by and its `operator` must be a PaymentOperator this facilitator knows for the network (`dx402_escrow_operator_unknown`); and on every rail the proof's `token` must be in the facilitator's own deployment table for that network (`proof_token_not_allowed`) -- a `Transfer` from an unknown contract proves nothing about who paid.\n\nAvailable only when `ENABLE_DX402=true`; otherwise the route does not exist.",
    responses(
        (status = 201, description = "Evidence recorded; body carries the signed receipt plus `verified`/`signed`/`notVerifiedReason`", body = Object),
        (status = 402, description = "`dx402_proof_rejected` — phase 2 only; the verdict names the rung that failed"),
        (status = 409, description = "`dx402_already_anchored` — an existing record outranks this one"),
        (status = 413, description = "Body over 64 KiB — emitted by the request-body limit layer, not by DX402"),
        (status = 422, description = "`dx402_signature_not_verified` (a signature that could not supersede) or `dx402_backend_unavailable` (a backend this deployment does not serve)"),
        (status = 503, description = "Store or index unavailable — RETRYABLE, do not record as 'no evidence'")
    )
)]
async fn path_dx402_anchor() {}

#[utoipa::path(
    get,
    path = "/dx402/evidence/{paymentId}",
    tag = "DX402",
    summary = "Look up the evidence anchored for a payment",
    description = "Returns the pointer, the plaintext content hash, the mode, the signed receipt, and the trust level: `verified` (the chain confirmed authorship), `signed` (the declared payee signed), and `notVerifiedReason` when it is not verified. An absent `verified` reads as not proven — a pointer alone is a claim, not evidence.\n\n`contentHash` is over the **plaintext**, deliberately. Hashing the ciphertext would only prove the blob was not corrupted in storage; hashing the plaintext lets a buyer prove the anchored blob decrypts to exactly the bytes they were served — the check that catches a seller anchoring something other than what it delivered.\n\n**404 and 410 are different answers.** 404 means no evidence was ever recorded; 410 means the retention window lapsed. In a dispute those are not interchangeable.",
    params(("paymentId" = String, Path, description = "keccak256(caip2Network || txHash), or the `payment-identifier` value")),
    responses(
        (status = 200, description = "Evidence record", body = Object),
        (status = 404, description = "No evidence recorded for this payment"),
        (status = 410, description = "Past the retention window"),
        (status = 503, description = "Index unavailable — RETRYABLE")
    )
)]
async fn path_dx402_evidence() {}

#[utoipa::path(
    get,
    path = "/dx402/receipt/{paymentId}",
    tag = "DX402",
    summary = "The signed evidence receipt, verifiable offline",
    description = "The EIP-712 receipt alone, plus the domain and the signer address.\n\nAnyone can verify this without calling the facilitator again — which is precisely the property the IETF x402 receipt drafts identify as missing from a bare `PAYMENT-RESPONSE`, where an auditor cannot validate a retained receipt without contacting the facilitator.\n\nDomain: `{name: \"DX402 Evidence\", version: \"1\", chainId}`. The receipt records `mode`, because a `direct` receipt and an `escrowed` receipt make materially different claims about who can read the payload.",
    params(("paymentId" = String, Path, description = "Payment identifier")),
    responses(
        (status = 200, description = "Signed receipt with its domain and signer", body = Object),
        (status = 404, description = "No evidence recorded"),
        (status = 410, description = "Past the retention window")
    )
)]
async fn path_dx402_receipt() {}

#[utoipa::path(
    get,
    path = "/dx402/stats",
    tag = "DX402",
    summary = "How much evidence this facilitator has notarised",
    description = "Anchor count, the default backend and retention, the address that signs receipts, and `backends[]` — every store this deployment can name, each with `retention`, `revocable`, `public`, `enabled` and a `disabledReason`. Derived from configuration, so it cannot promise a backend that has never held a byte; clients and the landing page read this instead of a hardcoded list.\n\n`anchored` is a **floor**, not a ledger. Evidence whose index write failed is real and is not counted here, in the same way `/api/stats` undercounts operations.",
    responses((status = 200, description = "DX402 status and counters", body = Object))
)]
async fn path_dx402_stats() {}

#[utoipa::path(
    get,
    path = "/dx402/blob/{paymentId}",
    tag = "DX402",
    summary = "The sealed ciphertext for a payment",
    description = "Streams the sealed evidence blob. **Unauthenticated on purpose.**\n\nIn `direct` mode the bytes are sealed to the payer's own public key, so handing them to anyone who asks reveals nothing — the access control lives in the cryptography rather than in an ACL that could be misconfigured. This is also why the evidence bucket is private and never exposed: this route is the only way in, and it can only ever serve ciphertext.\n\nA DX402 pointer (`s3+https://…/dx402/blob/{paymentId}`) resolves here. Pointers address the *payment*, not the storage layout, so one a buyer is holding a year from now keeps working even if the backing keys are reorganised.\n\nResponses are cacheable for the same reason they are public: an intermediary that caches this stores something unreadable. Attack III of *Five Attacks on x402* measured 100% leakage of paid responses through an nginx cache; DX402 makes that leak worthless.",
    params(("paymentId" = String, Path, description = "Payment identifier")),
    responses(
        (status = 200, description = "Sealed ciphertext (application/octet-stream)", body = String),
        (status = 404, description = "No evidence recorded"),
        (status = 410, description = "Past the retention window"),
        (status = 503, description = "Store unavailable — RETRYABLE")
    )
)]
async fn path_dx402_blob() {}

#[utoipa::path(
    post,
    path = "/dx402/recover",
    tag = "DX402",
    summary = "Release a wrapped content key (escrowed mode)",
    description = "**Returns 501 — `escrowed` recovery is out of scope in spec v0.2 (§17).**\n\n`direct` mode — the default and the whole point of DX402 — needs no recovery endpoint at all: the buyer already holds the only key that opens the payload, so retrieval is arithmetic rather than an authorization decision anyone could refuse or misconfigure.\n\nThis returns an honest 501 rather than a stub that appears to work, so no integrator builds an escrowed flow against a signature check that does not exist yet.",
    responses((status = 501, description = "Escrowed recovery is not served; a declared read key is the recommended pattern for custody"))
)]
async fn path_dx402_recover() {}

#[utoipa::path(
    post,
    path = "/dx402/repair/{paymentId}",
    tag = "DX402",
    summary = "Audit one anchor, and optionally correct a pointer that names nothing",
    description = "**Admin only.** `Authorization: Bearer <DX402_ADMIN_TOKEN>`, and **404 when no token is configured** — fail-closed, so the route is indistinguishable from absent. Its own token, deliberately not shared with the bazaar or ERC-8004 admin surfaces: this one re-signs a facilitator attestation.\n\nExists for the anchors written while the evidence pointer was a *prediction* nobody reconciled. On the `ipfs` backend a Pinata failure put the bytes in the S3 fallback while the record — and the signed receipt — went on naming an IPFS object that never existed. Reading it fails silently: the fallback store treats the primary's `NotFound` as a verdict and never retries, so the anchor returned 201, the receipt carries our signature, and the evidence is unreachable with no error anywhere.\n\n`write` defaults to **false**. An audit reports `repairable` and changes nothing; only `?write=true` rewrites. Auditing is safe and rewriting a signed attestation is not, so the dangerous half has to be asked for by name — otherwise the safe-looking call would be the dangerous one.\n\nA repair re-signs, because `pointer` is part of the EIP-712 type hash and a corrected pointer under the old signature is a receipt that does not verify. That is why this lives here rather than in a script: the signing key must not leave the service. It can only ever change *where the bytes are* — `verified` and `signed` are carried structurally from the record it read, so a repair cannot escalate authority.\n\n`lost` is never papered over. A record pointing at a real absence is telling the truth, and rewriting it would only hide that the evidence is gone.",
    params(
        ("paymentId" = String, Path, description = "keccak256(caip2Network || txHash)"),
        ("write" = Option<bool>, Query, description = "false (default) audits; true rewrites the record and re-signs")
    ),
    responses(
        (status = 200, description = "Verdict: healthy | repairable | repaired | lost"),
        (status = 401, description = "Missing or invalid admin credentials"),
        (status = 404, description = "No admin token configured, or the payment has no evidence"),
        (status = 409, description = "The row changed between the audit and the write; nothing was touched")
    )
)]
async fn path_dx402_repair() {}

// ============================================================================
// ERC-8004 Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/register",
    tag = "ERC-8004",
    summary = "Get agent registration schema",
    description = "Returns the JSON schema for ERC-8004 agent registration requests, including supported networks and body format.",
    responses(
        (status = 200, description = "Registration schema", body = Object)
    )
)]
async fn path_register_get() {}

#[utoipa::path(
    post,
    path = "/register",
    tag = "ERC-8004",
    summary = "Register a new agent",
    description = r#"
Registers a new ERC-8004 agent on-chain. The facilitator pays all gas fees.

**`recipient` and `agentUri` are required (v2.44.0).** The facilitator does not keep the
identities it mints: a request without `recipient`, or naming the facilitator itself, is
refused. `agentUri` must be `https://` on a public DNS name, or `ipfs://<cid>`. Refused,
each with its own `errorCode`, before anything is sent:

| `errorCode` | Status | Why |
|---|---|---|
| `agent_uri_missing`, `agent_uri_too_long` (over 2048 bytes), `agent_uri_malformed` (spaces, control characters or a `\`) | 400 | No usable URI |
| `agent_uri_scheme` | 400 | Not `https://` or `ipfs://` (`http://`, `data:` ...) |
| `agent_uri_credentials` | 400 | A user or password before the host |
| `agent_uri_ip_literal` | 400 | The host is an IP address, in any form a URL parser reads as one |
| `agent_uri_non_public_host` | 400 | `localhost`, `.local`, `.internal`, a single label |
| `agent_uri_embedded_ip` | 400 | A host that embeds an IP (`198-51-100-7.example.com`) or a wildcard-DNS service (`sslip.io`, `nip.io`, ...) |
| `agent_uri_tunnel` | 400 | A tunnelling service (`ngrok`, `trycloudflare`, ...) |
| `recipient_required`, `recipient_is_facilitator`, `recipient_invalid` (the zero address) | 400 | See above |
| `recipient_cannot_receive` | 400 | EVM: a contract that does not answer `onERC721Received`; the transfer would revert and leave the identity with the facilitator |
| `erc8004_gas_over_limit` | 400 | `robinhood`, `robinhood-testnet`: the mint's gas estimate is above the network's ceiling for one transaction; nothing is sent |
| `recipient_blocked` | 403 | The recipient is on a compliance list; nothing is minted or handed over |
| `recipient_screening_unavailable`, `recipient_check_unavailable` | 503 | The lists, or the recipient's code, could not be read; retryable |
| `mint_not_atomic` (in `mint.errorCode`) | 400 | Solana: the mint would not fit one transaction: more than 4 `metadata` entries, or over 1232 bytes with long values |
| `metadata_duplicate_key` (in `mint.errorCode`) | 400 | Solana: a `metadata` key appears twice |
| `held_identity_not_resumable` (in `mint.errorCode`) | 409 | Solana: an identity with this `agentUri` is held by the facilitator and this is not a retry of the request that minted it (see below); nothing is sent |

The domain lists are `config/erc8004_agent_uri_rules.json` in the repository.

**EVM: a transfer that fails after the mint (v2.45.0).** The identity is minted to the
facilitator and then transferred. If the delivery fails (the transfer reverts, or `ownerOf` is
not the recipient afterwards), the identity is retired on the spot (its `agentURI` is set to
`https://facilitator.ultravioletadao.xyz/erc8004/retired`) and the response is a `500` whose
`error` says so. Repeating the same request (same `agentUri` and
`recipient`) within 24 hours puts the `agentURI` back and retries the delivery of that same
identity.

**Supported networks:** 24 networks (EVM + Solana). EVM chains use ERC-721 NFTs, Solana uses Metaplex Core NFTs.

**EVM request:**
```json
{
  "x402Version": 1,
  "network": "base",
  "agentUri": "ipfs://Qm.../agent.json",
  "metadata": [{"key": "description", "value": "0x..."}],
  "recipient": "0x..."
}
```

**Solana request:** `recipient` is a base58 Solana address.
```json
{
  "x402Version": 1,
  "network": "solana",
  "agentUri": "ipfs://Qm.../agent.json",
  "metadata": [{"key": "x402Support", "value": "true"}],
  "recipient": "6xNPewUdKRbEZDReQdpyfNUdgNg8QRc8Mt263T5GZSRv"
}
```

On Solana the facilitator mints, initializes the agent's ATOM stats account, then
transfers the Metaplex Core asset to `recipient`, paying every fee. The ordering is
required: only the owner can initialize the stats, so it happens before the transfer.
Without that account the ATOM Engine records feedback but scores none of it.

`agentWallet` does not survive the transfer and must be re-set by the new owner,
the same as on EVM.

**Solana mints are atomic (v2.17.0).** All three instructions ride in a single
transaction, so no prefix of the mint can land on its own. A mint that would not fit one
transaction is refused before the chain (`400 mint_not_atomic`, v2.45.0): at most 4
`metadata` entries, each key once. The three used to be
three transactions, and a fee payer that ran dry mid-batch left identities created
but never transferred, reported as a plain success.

Solana responses therefore carry a `mint` object. **Read `mint.status`, not
`success`, to decide whether to retry:**

| `mint.status` | Meaning |
|---|---|
| `complete` | Everything the request asked for confirmed. |
| `pending_stats` | The identity exists without its ATOM stats and the facilitator still holds it. Repeat the same request to finish it. |
| `pending_transfer` | The identity exists and is initialized but the facilitator still holds it. Repeat the same request to finish it. |
| `not_minted` | No identity exists and nothing was left behind. Safe to retry. |

`mint.resumed` is true when the call finished an identity an earlier call had left
half minted, rather than creating a new one. A half-minted identity is resumed only by
a retry of the request that minted it (same `agentUri` and `recipient`, within 24
hours): the facilitator finds it among the agents it still holds and runs only the
missing steps. Any other match is `409`, `mint.errorCode =
"held_identity_not_resumable"`, `mint.status = "not_minted"`, nothing sent; it is left
for manual recovery.

`mint.atomic` is true when one transaction carried every step, in which case
`transaction`, `mint.statsTransaction` and `transferTransaction` are the same
signature.

A mint whose fee payer cannot cover it is refused **before** anything is sent:
`503` with `mint.errorCode = "fee_payer_insufficient_balance"` and
`mint.feePayer` carrying `availableLamports`, `requiredLamports` and
`mintsRemaining`. Nothing is written, so there is no partial identity to clean up.
A mint costs about 0.0134 SOL, almost all of it rent for the accounts it creates.

**EVM response:** `agentId` is a numeric string (ERC-721 tokenId). No `mint` object.
**Solana response:** `agentId` is a base58 Pubkey (Metaplex Core NFT mint address).

```json
{
  "success": true,
  "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
  "transaction": "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d6...",
  "transferTransaction": "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d6...",
  "owner": "6xNPewUdKRbEZDReQdpyfNUdgNg8QRc8Mt263T5GZSRv",
  "network": "solana",
  "mint": {
    "status": "complete",
    "resumed": false,
    "atomic": true,
    "metadataSkipped": false,
    "statsTransaction": "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d6...",
    "feePayer": {
      "address": "F742C4VfFLQ9zRQyithoj5229ZgtX2WqKCSFKgH2EThq",
      "availableLamports": 1000000000,
      "requiredLamports": 13402400,
      "mintsRemaining": 74
    }
  }
}
```

**Async mode (EVM):** send header `Prefer: respond-async` (or `X-Async: true`) to
get an immediate `202 Accepted` with a `jobId` instead of blocking on the ~28s
on-chain confirmation. Poll `GET /register/status/{jobId}` until `status` is
`done` and `agentId` is populated. The `Location` header of the 202 points at the
status URL, keeping the facilitator's on-chain latency out of the caller's
timeout budget.

**Idempotency / in-flight lock:** a second registration for the same
`network|agentUri|recipient` while the first is still confirming is not
re-minted — the async path returns the existing job, the sync path returns
`409 Conflict`.
"#,
    request_body(content = Object, description = "Agent registration request"),
    responses(
        (status = 200, description = "Registration result (sync)", body = Object),
        (status = 202, description = "Async registration accepted; poll /register/status/{jobId}", body = Object),
        (status = 400, description = "Registration failed, or refused before the chain: `errorCode` says which rule (`agent_uri_*`, `recipient_required`, `recipient_is_facilitator`, `recipient_invalid`, `recipient_cannot_receive`, `erc8004_gas_over_limit`)", body = Object),
        (status = 403, description = "`recipient_blocked`: the recipient is on a compliance list", body = Object),
        (status = 409, description = "A registration for this agent is already in progress, or on Solana `held_identity_not_resumable`: an identity with this `agentUri` is held by the facilitator and this is not a retry of the request that minted it; nothing is sent", body = Object),
        (status = 500, description = "Solana: the identity exists but is still held by the facilitator (`mint.status` is `pending_stats` or `pending_transfer`). Repeat the request to finish it", body = Object),
        (status = 503, description = "Refused before minting: the recipient could not be screened (`recipient_screening_unavailable`), its code or its balance could not be read (`recipient_check_unavailable`), or on Solana the fee payer cannot cover the mint, or the facilitator could not tell whether this agent already has a half-minted identity", body = Object)
    )
)]
async fn path_register_post() {}

#[utoipa::path(
    get,
    path = "/register/status/{job_id}",
    tag = "ERC-8004",
    summary = "Poll async registration status",
    description = r#"
Returns the status of an asynchronous ERC-8004 registration started with
`Prefer: respond-async` on `POST /register`.

`status` progresses `pending -> mint_confirmed -> done` (or `failed`). Once
`mint_confirmed`/`done`, `agentId` is populated. Terminal jobs are retained for
one hour before they age out (then this returns `404`).

A job that cannot yet tell whether the recipient already holds an agent, or
where the agent went after a transfer that did not confirm, stays `pending` or
`mint_confirmed` while the facilitator asks again, for up to ten minutes per
question; only past that does it end `failed`, with a retryable error.

Any instance answers: one that does not run the job asks the one that does.
`503` with `Retry-After` means it could not ask; poll again. Only `404` means
the job is unknown or expired.

```json
{
  "jobId": "reg_3f2a9c0e5b7d4e1f8a6c2b9d0e4f7a13",
  "status": "done",
  "network": "base",
  "agentId": "17",
  "transaction": "0x...",
  "transferTransaction": "0x...",
  "owner": "0x..."
}
```
"#,
    params(("job_id" = String, Path, description = "Job id from the async POST /register")),
    responses(
        (status = 200, description = "Current job status", body = Object),
        (status = 404, description = "Job not found or expired", body = Object),
        (status = 503, description = "This instance could not ask the one running the job (`retryable: true`, `Retry-After`); poll again", body = Object)
    )
)]
async fn path_register_status() {}

#[utoipa::path(
    get,
    path = "/feedback",
    tag = "ERC-8004",
    summary = "Get feedback submission schema",
    description = "Returns the JSON schema for ERC-8004 feedback submission requests, including all supported networks and related endpoints.",
    responses(
        (status = 200, description = "Feedback schema with supported networks", body = Object)
    )
)]
async fn path_feedback_get() {}

#[utoipa::path(
    post,
    path = "/feedback",
    tag = "ERC-8004",
    summary = "Submit reputation feedback",
    description = r#"
Submits on-chain reputation feedback for an AI agent via the ERC-8004 Reputation Registry (EVM) or Agent Registry with ATOM Engine CPI (Solana).

**For the facilitator's own stack services only.** The registry records the facilitator's wallet as the author of feedback written here, so the route answers only a request carrying an `X-UVD-Stack-Key` the facilitator recognizes; any other request is a `403` (`feedback_stack_services_only`), refused before anything is sent. To rate as yourself, use `POST /feedback/evm/prepare` + `POST /feedback/evm/submit` or `POST /feedback/solana/prepare` + `POST /feedback/solana/submit`: you sign, and the registry records you as the author. On an EVM network without a FeedbackDelegate, call the Reputation Registry's `giveFeedback` from your own wallet.

**Supported networks:** 24 networks (EVM + Solana).

**agentId format:** Numeric (42) for EVM, base58 Pubkey string for Solana. Both JSON numbers and strings are accepted.

**EVM request:**
```json
{
  "x402Version": 1,
  "network": "base",
  "feedback": {
    "agentId": 42,
    "value": 87,
    "valueDecimals": 0,
    "tag1": "starred",
    "tag2": "quality",
    "endpoint": "https://agent.example/api",
    "feedbackUri": "ipfs://Qm..."
  }
}
```

**Solana request:**
```json
{
  "x402Version": 1,
  "network": "solana",
  "feedback": {
    "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
    "value": 87,
    "valueDecimals": 0,
    "tag1": "quality",
    "tag2": "api",
    "endpoint": "https://agent.example/api",
    "feedbackUri": "ipfs://Qm...",
    "score": 95
  }
}
```

**Proof of payment (anti-sybil gate).** The Reputation Registry lets any address rate any agent, so
a `proof` (the `ProofOfPayment` the settle response already returns) plus a `rater` address turn a
rating into something backed by a real payment. When both are present the facilitator checks, on-chain
and server-side: the transaction exists on that network and succeeded, sits in the block the proof
claims, contains an ERC-20 `Transfer` of exactly `amount` in `token` from `payer` to `payee`, the payer
is the `rater`, the payee is an address the Identity Registry ties to the agent (`getAgentWallet` when
set, otherwise `ownerOf`), the block timestamp is within `ERC8004_PROOF_MAX_AGE_SECS`, `paymentHash`
recomputes, and this (payment, agent) pair has not already been spent on a rating.

The verdict comes back in the response `proof` field with a bounded reason. While
`ERC8004_REQUIRE_PROOF` is off, a failing proof is reported but the feedback is still written; with it
on, the submission is rejected with 400. Two verdicts never block a write: `proof_rpc_unavailable`
(no verdict reached - our outage must not erase reputation) and `proof_unverifiable_chain` (a Solana
feedback, where the payment half of the gate has no EVM receipt to read).

If a `feedbackUri` + `feedbackHash` pair is supplied, the facilitator also fetches the document and
verifies `keccak256(document) == feedbackHash`, reporting whether the anchor is `auditable`,
`hash_only`, `unreachable` or a `mismatch`. A mismatch is refused: the hash would commit to something
other than what was shown.

Solana feedback triggers ATOM Engine CPI for trust scoring (trust tiers, HyperLogLog diversity, EMA quality).

**Send `score` (0-100) on Solana.** Without it the engine records the feedback on the
agent but scores nothing - the program reports `had_impact=false` and reputation stays
at zero no matter how much feedback accumulates.
"#,
    request_body(content = Object, description = "ERC-8004 feedback request"),
    responses(
        (status = 200, description = "Feedback submission result", body = Object),
        (status = 400, description = "Feedback submission failed", body = Object),
        (status = 403, description = "Not a stack service: no X-UVD-Stack-Key the facilitator recognizes (feedback_stack_services_only). Use the prepare/submit pairs", body = Object)
    )
)]
async fn path_feedback_post() {}

#[utoipa::path(
    post,
    path = "/feedback/evm/prepare",
    tag = "ERC-8004",
    summary = "Prepare a rater-authored feedback (EVM, EIP-7702)",
    description = r#"
Returns everything the **rater** must sign so that the chain records THEM as the author of the
rating while the facilitator pays the gas.

**Why this exists.** The Reputation Registry records `msg.sender` as the author and the deployed
implementation has no delegation path at all - no `giveFeedbackWithSignature`, no ERC-2771
forwarder. A rating the facilitator relays normally is a rating attributed to the *facilitator*:
87,2% of the feedback on Base, and the same address can revoke any of it.

EIP-7702 fixes it without touching the registry. The rater delegates their own EOA to Execution
Market's `FeedbackDelegate`, and the facilitator sends the transaction **to the rater's own
address**, so the registry observes the rater as `msg.sender`.

`rater` is REQUIRED (EVM address). The response carries:

- `delegate` - the FeedbackDelegate the account must be pointed at
- `data` - the registry calldata being authorised
- `digest` - the value the signature must recover against. **The EIP-191 envelope is already
  applied.** Sign it RAW, as a prehash (`unsafe_sign_hash`, `signHash`, `sign_hash_sync`)
- `typedData` - **present only on a v4 delegate**, and when it is there, sign IT. The full
  `eth_signTypedData_v4` payload: the wallet renders the agent, the score, the tags and the
  deadline as named fields, so the rater sees what they authorise instead of a hex blob. v4
  carries no `signingPayload` and needs none — `signTypedData` has no envelope to apply twice
- `signingPayload` - **v3 delegates only.** The same hash with the envelope still OFF, and what a
  wallet signs there.
  `personal_sign` / `eth_sign` / `signMessage` apply the envelope themselves, so handing them
  `digest` wraps it twice and recovers an address that is not the rater -- a well-formed signature
  that fails with `relay_bad_signature` and no other hint. `keccak256("\\x19Ethereum Signed
  Message:\\n32" || signingPayload) == digest`, so a client can check the two against each other
  instead of rebuilding the preimage from `data`
- `deadline`, `nonce` - the authorisation window and its single-use value
- `delegated` - whether the account already carries the delegation; when `false` the submission
  must include an EIP-7702 `authorization` signed by the rater, and `accountNonce` is the nonce
  to put in it

**Availability:** only where a `FeedbackDelegate` has actually been deployed and verified on-chain.
Today that is `base`, `ethereum`, `polygon`, `arbitrum`, `optimism`, `celo`, `bsc`, `monad`, `arc`
and `base-sepolia`; other networks answer 400. The delegate takes its registry address through an
immutable constructor argument, so its address differs per chain and each one is verified
(`eth_getCode`, a `REPUTATION_REGISTRY()` read back, and an ERC-165 probe) before it is served.

**Two protocol versions are served in parallel, chosen per chain per request.** The ERC-165 probe
reports v4 (`0x378a0c90` → EIP-712 `typedData`) or v3 (`0x150b7a02` → the EIP-191 `digest`), and a
delegate that answers neither is a superseded v1 and is refused. Nothing about this is pinned to a
release: a chain starts serving `typedData` the moment a v4 delegate is deployed there, with no
deploy of ours in between.

`POST /feedback/response/evm/prepare` + `/feedback/response/evm/submit` are the same rail for
`appendResponse`, and they are **v4 only**: the v3 delegate accepts exactly two selectors and this
is not one of them, so a v3 network answers 400 `relay_response_needs_v4` instead of falling back
to the route where the FACILITATOR is the author on record. `clientAddress` and `feedbackIndex`
are inside the signed struct — without them one signature would answer any client's rating, or any
rating at that index.

A rater still pointed at a SUPERSEDED version of the delegate is reported as `delegated: false`,
not as an error — they sign a fresh authorisation and move to the current version. An account
delegated to somebody ELSE's implementation stays a 400: re-pointing it would break whatever
wallet provider put it there.

The ERC-165 probe is a **version** check, not a feature check. The delegates are deployed with
CREATE rather than CREATE2, so an address is a function of (deployer, nonce) and the same address
can hold a different version on a different chain. A superseded delegate still has code and is
still pinned to the right registry, so without this probe a stale entry would relay silently
against a version that breaks the rater's wallet. Such a delegate is refused with
`relay_delegate_superseded_version`.

`avalanche` is not on that list and is not waiting to join it: the C-Chain rejects the transaction
type itself (`-32000 transaction type not supported`), so relayed feedback is unavailable there by
design. Anchor the rating on a chain that supports EIP-7702 instead; the payment stays where it
was made.

Deadlines are deliberately short (default 15 minutes, `ERC8004_RELAY_DEADLINE_SECS`): relaying is
permissionless by design, so a signed authorisation is live in the wild until it expires.
"#,
    request_body(content = Object, description = "ERC-8004 feedback request with a `rater`"),
    responses(
        (status = 200, description = "Digest and parameters for the rater to sign", body = Object),
        (status = 400, description = "Missing rater, no delegate on this network, or the account is delegated elsewhere", body = Object),
        (status = 503, description = "Could not reach the chain, or the delegate is not usable", body = Object)
    )
)]
async fn path_feedback_evm_prepare() {}

#[utoipa::path(
    post,
    path = "/feedback/evm/submit",
    tag = "ERC-8004",
    summary = "Relay a rater-authored feedback (EVM, EIP-7702)",
    description = r#"
Relays a rating the rater authorised, as an EIP-7702 type-4 transaction sent to the rater's own
address. The facilitator pays the gas and never becomes the author.

Send back the same feedback parameters used for `/feedback/evm/prepare`, plus `deadline`, `nonce`,
the rater's `signature` over the prepared digest, and - when the account is not delegated yet - the
EIP-7702 `authorization`:

```json
{
  "x402Version": 1,
  "network": "base-sepolia",
  "feedback": { "...": "exactly what you sent to /prepare" },
  "deadline": 1786400000,
  "nonce": "0x2222...",
  "signature": "0x...",
  "authorization": {
    "chainId": 84532,
    "address": "0x9551263b9B83b1A737D55fd5e67Fb6D60e4eF787",
    "nonce": 7,
    "yParity": 0,
    "r": "0x...",
    "s": "0x..."
  }
}
```

**The parameters are not redundant.** The facilitator rebuilds the registry calldata from them and
recomputes the digest; a signature that does not cover exactly that calldata is refused
(`relay_bad_signature`). It also refuses an authorization pointing at any delegate other than the
one it offered (`relay_authorization_wrong_delegate`) or signed by anyone other than the rater
(`relay_authorization_not_by_rater`) - otherwise a caller could have the facilitator pay to delegate
an account to a contract of their choosing.

The proof-of-payment gate applies here exactly as it does to `POST /feedback`: who authored a rating
and whether a payment backs it are separate questions.
"#,
    request_body(content = Object, description = "Feedback parameters, the rater's signature, and the EIP-7702 authorization"),
    responses(
        (status = 200, description = "Feedback relayed, authored by the rater", body = Object),
        (status = 400, description = "Signature, authorization, deadline or replay check failed", body = Object),
        (status = 500, description = "The relayed transaction failed", body = Object)
    )
)]
async fn path_feedback_evm_submit() {}

#[utoipa::path(
    post,
    path = "/feedback/solana/prepare",
    tag = "ERC-8004",
    summary = "Prepare a rater-signed feedback transaction (Solana)",
    description = r#"
Builds an UNSIGNED Solana transaction whose `client` account is the **rater**, for the rater to sign
in their own wallet. The facilitator remains the fee payer.

**Why this exists.** Account 0 of the program's `give_feedback` instruction is
`[signer, writable] client (feedback author / fee payer)`, and `POST /feedback` puts the
*facilitator's* keypair there - so the chain records the facilitator as the author of the rating,
not the person who made it. Solana supports several signers per transaction natively, so the rater
signs as `client` while the facilitator still pays. No delegation, no program change.

`rater` is REQUIRED here (base58 pubkey), and the returned transaction expects two signatures: the
fee payer's (added by `/feedback/solana/submit`) and the rater's.

```json
{
  "x402Version": 1,
  "network": "solana",
  "feedback": {
    "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
    "rater": "9oSLm8Rk1kQ9y8dFcqbAcTNqYqcrTUR6cQ4mL8mYNXpB",
    "value": 87, "valueDecimals": 0, "score": 95,
    "tag1": "quality", "tag2": "api"
  }
}
```

The response carries `transaction` (base64 of the bincode-serialised transaction), `blockhash` and
`lastValidBlockHeight`. Sign it and send it to `/feedback/solana/submit` before the blockhash expires.
"#,
    request_body(content = Object, description = "ERC-8004 feedback request with a `rater`"),
    responses(
        (status = 200, description = "Unsigned transaction for the rater to sign", body = Object),
        (status = 400, description = "Missing rater, unsupported network, or invalid parameters", body = Object),
        (status = 503, description = "Could not reach the network", body = Object)
    )
)]
async fn path_feedback_solana_prepare() {}

#[utoipa::path(
    post,
    path = "/feedback/solana/submit",
    tag = "ERC-8004",
    summary = "Submit a rater-signed feedback transaction (Solana)",
    description = r#"
Co-signs a rater-signed feedback transaction as fee payer and sends it.

Send back the SAME feedback parameters used for `/feedback/solana/prepare`, plus the transaction
with the rater's signature on it:

```json
{
  "x402Version": 1,
  "network": "solana",
  "feedback": { "...": "exactly what you sent to /prepare" },
  "transaction": "<base64 of the rater-signed transaction>"
}
```

**The parameters are not redundant.** The facilitator does not sign what it is given: it re-derives
the message from those parameters plus the blockhash carried by your submission, and refuses to
co-sign anything that is not byte-for-byte what it would have offered (`400`, error
`submitted transaction does not match the one this facilitator built`). Signing arbitrary blobs
would turn the fee-payer keypair into a public signing oracle - a single `system_program::transfer`
would empty the wallet with the facilitator's signature on it.

The rater's signature is verified *before* the facilitator adds its own, so a transaction the
network would reject never costs a fee.
"#,
    request_body(content = Object, description = "Feedback parameters plus the rater-signed transaction"),
    responses(
        (status = 200, description = "Feedback submitted, authored by the rater", body = Object),
        (status = 400, description = "Transaction does not match, or the rater's signature is missing or invalid", body = Object),
        (status = 500, description = "Submission failed", body = Object)
    )
)]
async fn path_feedback_solana_submit() {}

#[utoipa::path(
    post,
    path = "/feedback/revoke",
    tag = "ERC-8004",
    summary = "Revoke feedback (admin only)",
    description = r#"
Revokes previously submitted reputation feedback.

**Requires an `Authorization: Bearer <ERC8004_ADMIN_TOKEN>` header. When the server has no
ERC-8004 admin token configured this route answers 404, so it is indistinguishable from a
route that does not exist.**

The credential is deliberately NOT `BAZAAR_ADMIN_TOKEN`: the registry authorises
`revokeFeedback` by `msg.sender`, which is the facilitator, so this endpoint can erase any
feedback the registry attributes to the facilitator wallet - permanently, and for third
parties. It is gated separately from the catalog admin surface for that reason.

**EVM request:**
```json
{
  "x402Version": 1,
  "network": "base",
  "agentId": 42,
  "feedbackIndex": 1
}
```

**Solana request** needs the SEAL v1 hash of the feedback being revoked. Send the
content under `originalFeedback` and the facilitator derives it; the values must match
the original submission exactly.
```json
{
  "x402Version": 1,
  "network": "solana",
  "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
  "feedbackIndex": 1,
  "originalFeedback": {
    "value": 95, "valueDecimals": 0,
    "tag1": "uptime", "tag2": "verify",
    "endpoint": "https://api.example.com",
    "feedbackUri": "https://example.com/feedback.json"
  }
}
```
`sealHash: "0x..."` is still accepted if you computed it yourself (keccak256 over the
program's SEAL v1 layout) and takes precedence over `originalFeedback`.
"#,
    request_body(content = Object, description = "Revoke feedback request"),
    params(
        ("Authorization" = String, Header, description = "Bearer <ERC8004_ADMIN_TOKEN>")
    ),
    responses(
        (status = 200, description = "Revocation result", body = Object),
        (status = 400, description = "Revocation failed", body = Object),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Revoke surface disabled (no ERC8004_ADMIN_TOKEN configured)", body = Object)
    )
)]
async fn path_feedback_revoke() {}

#[utoipa::path(
    post,
    path = "/erc8004/admin/retire-identity",
    tag = "ERC-8004",
    summary = "Retire an identity the facilitator holds (admin only)",
    description = r#"
Points the `agentURI` of an EVM identity the facilitator's wallet holds at
`https://facilitator.ultravioletadao.xyz/erc8004/retired`, a registration file that says
the identity represents no agent. A maintenance call for identities minted before v2.44.0,
when `POST /register` without a `recipient` left them in the facilitator's wallet with
whatever URI the caller chose.

**Requires `Authorization: Bearer <ERC8004_ADMIN_TOKEN>`; 404 when no token is configured.**
It sends from inside the service, behind the writer lease, so the transaction takes its
nonce from the same nonce manager as every other write from that wallet.

```json
{ "network": "base", "agentId": "42", "dryRun": true }
```

`dryRun` reads the owner and the current URI and sends nothing. The answer carries
`status` (`would_retire`, `already_retired`, `retired`), `previousUri`,
`previousUriViolations` (the `POST /register` rules the old URI breaks), `retiredUri` and,
once sent, `transaction`. Repeating a call that already landed answers `already_retired`
and sends nothing.
"#,
    request_body(content = Object, description = "{network, agentId, dryRun?}"),
    params(
        ("Authorization" = String, Header, description = "Bearer <ERC8004_ADMIN_TOKEN>")
    ),
    responses(
        (status = 200, description = "Retired, already retired, or (dry run) would retire", body = Object),
        (status = 400, description = "`invalid_request`, `invalid_agent_id`, or `unsupported_network` (EVM only)", body = Object),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Admin surface disabled (no ERC8004_ADMIN_TOKEN configured)", body = Object),
        (status = 409, description = "`not_held_by_facilitator`: only the owner can change an identity", body = Object),
        (status = 502, description = "`not_sent`: refused at estimation or by the node; nothing landed", body = Object),
        (status = 503, description = "`read_failed` or `no_provider`; nothing was sent. Retryable", body = Object),
        (status = 504, description = "`unconfirmed`: sent, receipt not back yet. Repeating is safe", body = Object)
    )
)]
async fn path_erc8004_retire_identity() {}

#[utoipa::path(
    get,
    path = "/erc8004/retired",
    tag = "ERC-8004",
    summary = "Registration file of a retired identity",
    description = "What the `agentURI` of every identity retired by `POST /erc8004/admin/retire-identity` points at: an ERC-8004 registration file with `active: false` that says the identity represents no agent.",
    responses(
        (status = 200, description = "The retirement document", body = Object)
    )
)]
async fn path_erc8004_retired() {}

#[utoipa::path(
    post,
    path = "/feedback/response",
    tag = "ERC-8004",
    summary = "Append response to feedback",
    description = r#"
Appends a response to existing feedback.

**This is NOT restricted to the agent, and the responder recorded on-chain is the facilitator.**
Verified against Base mainnet on 2026-08-18 by simulating `appendResponse` on a real feedback
entry: the call succeeds from an unrelated address, from the agent owner and from the facilitator
alike (with a negative control — the same call on a non-existent index reverts `index out of
bounds` — so the probe does distinguish success from failure).

Two consequences worth stating plainly rather than discovering later:

- the **registry** applies no access control, so anyone can attach a response to anyone's feedback;
- the facilitator signs the transaction on this **endpoint**, so the `ResponseAppended` event
  records the FACILITATOR as `responder`.

**For the facilitator's own stack services only.** Because the facilitator is the responder, the
route answers only a request carrying an `X-UVD-Stack-Key` the facilitator recognizes; any other
request is a `403` (`feedback_stack_services_only`), refused before anything is sent. To respond as
yourself, use `POST /feedback/response/evm/prepare` + `POST /feedback/response/evm/submit` on an EVM
network with a FeedbackDelegate; anywhere else, Solana included, call the registry's
`appendResponse` from your own wallet.

Do not read a response written here as coming from the agent.

**EVM request:**
```json
{
  "x402Version": 1,
  "network": "base",
  "agentId": 42,
  "clientAddress": "0x...",
  "feedbackIndex": 1,
  "responseUri": "ipfs://Qm...",
  "responseHash": "0x..."
}
```

**Solana request** (requires `sealHash` for SEAL v1 integrity, `clientAddress` as Solana Pubkey):
```json
{
  "x402Version": 1,
  "network": "solana",
  "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
  "clientAddress": "Bz5K7...",
  "feedbackIndex": 1,
  "responseUri": "ipfs://Qm...",
  "responseHash": "0x...",
  "sealHash": "0xabc123..."
}
```
"#,
    request_body(content = Object, description = "Append response request"),
    responses(
        (status = 200, description = "Response appended", body = Object),
        (status = 400, description = "Failed to append response", body = Object),
        (status = 403, description = "Not a stack service: no X-UVD-Stack-Key the facilitator recognizes (feedback_stack_services_only). Use the /feedback/response/evm prepare/submit pair", body = Object)
    )
)]
async fn path_feedback_response() {}

#[utoipa::path(
    get,
    path = "/reputation/{network}/{agent_id}",
    tag = "ERC-8004",
    summary = "Get agent reputation",
    description = r#"
Queries the reputation summary for an AI agent from the ERC-8004 Reputation Registry.

**EVM networks:** ethereum, base, polygon, arbitrum, optimism, celo, bsc, monad, avalanche, scroll, skale-base, arc, robinhood + testnets

**Solana networks:** solana, solana-devnet (reads from ATOM Engine for enriched reputation data)

**Client address filtering (EVM only):** The `clientAddresses` query parameter accepts comma-separated Ethereum addresses to filter reputation data by specific clients. If omitted, the endpoint auto-discovers all clients who have given feedback via the on-chain `getClients()` function.

**When one read cannot cover every client (EVM):** the registry walks every feedback entry of every client inside one `getSummary` call, so one client with enough entries makes that call revert (Arc testnet agent 1, measured 2026-09-23: one of its 1,315 clients has 77,447 entries). The route then reads groups of 100 clients, at most 32 calls and 4 at a time, splits a refused group until the refusal is pinned to single clients, and adds a `coverage` object: `complete`, `clientsTotal`, `clientsRead`, `clientsUnreadable`, `clientsNotRead`, up to 20 `unreadableClients`, `calls` and the two limits. The summary is then combined from the groups' averages weighted by their counts, and can differ from a single read in its last digit. `feedback` is not returned in that case. That answer is cached for 60 s per agent and query, one such read runs per network at a time, and `coverage.readAtUnix` says when the registry was read. A node that cannot be reached still answers 500.

**Examples:**
- `/reputation/base/42` - EVM agent (all clients, auto-discovered)
- `/reputation/solana/7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv` - Solana agent (with ATOM stats)
- `/reputation/base/42?includeFeedback=true&tag1=quality` - with feedback entries filtered by tag

**EVM Response:**
```json
{
  "agentId": 42,
  "summary": { "count": 15, "summaryValue": 87, "summaryValueDecimals": 0 },
  "feedback": [...],
  "atomStats": null,
  "network": "base"
}
```

**Solana Response (includes ATOM Engine bonus data):**
```json
{
  "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
  "summary": { "count": 47, "summaryValue": 78, "summaryValueDecimals": 0 },
  "atomStats": {
    "trustTier": 3, "trustTierName": "Trusted",
    "qualityScore": 78, "loyaltyScore": 64, "confidence": 85, "riskScore": 12,
    "diversityRatio": 67, "minScore": 40, "maxScore": 99, "lastScore": 95,
    "feedbackCount": 47, "lastFeedbackSlot": 301118422
  },
  "network": "solana"
}
```
"#,
    params(
        ("network" = String, Path, description = "Network name (e.g., ethereum, base, solana, solana-devnet)"),
        ("agent_id" = String, Path, description = "Agent ID: numeric for EVM (e.g., 42), base58 Pubkey for Solana"),
        ("include_feedback" = Option<bool>, Query, description = "Include individual feedback entries"),
        ("client_addresses" = Option<String>, Query, description = "Comma-separated client addresses to filter by. If omitted, auto-discovers all clients via getClients()")
    ),
    responses(
        (status = 200, description = "Reputation data", body = Object),
        (status = 400, description = "Invalid network or agent", body = Object),
        (status = 404, description = "Agent not found", body = Object)
    )
)]
async fn path_reputation() {}

#[utoipa::path(
    get,
    path = "/identity/{network}/{agent_id}",
    tag = "ERC-8004",
    summary = "Get agent identity",
    description = r#"
Retrieves agent identity information from the ERC-8004 Identity Registry.

**EVM networks:** ethereum, base, polygon, arbitrum, optimism, celo, bsc, monad, avalanche, scroll, skale-base, arc, robinhood + testnets

**Solana networks:** solana, solana-devnet (reads AgentAccount PDA from 8004-solana program)

**EVM Response:**
```json
{
  "agentId": 42,
  "owner": "0x...",
  "agentUri": "ipfs://Qm...",
  "agentWallet": "0x...",
  "network": "base"
}
```

**Solana Response:**
```json
{
  "agentId": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgHkv",
  "owner": "5FHwkrdxPMsgAJBDkWmcoLiN9m1K95VCGw7qr4eXfjsP",
  "agentUri": "https://example.com/agent.json",
  "nftName": "My AI Agent",
  "feedbackCount": 47,
  "network": "solana"
}
```
"#,
    params(
        ("network" = String, Path, description = "Network name (e.g., ethereum, base, solana, solana-devnet)"),
        ("agent_id" = String, Path, description = "Agent ID: numeric for EVM (e.g., 42), base58 Pubkey for Solana")
    ),
    responses(
        (status = 200, description = "Agent identity", body = Object),
        (status = 400, description = "Invalid network or agent", body = Object),
        (status = 404, description = "Agent not found", body = Object)
    )
)]
async fn path_identity() {}

#[utoipa::path(
    get,
    path = "/identity/{network}/owner/{address}",
    tag = "ERC-8004",
    summary = "Resolve an agent by its owner",
    description = r#"
Returns the first agent held by an address, for callers that need to know whether
an owner already has one before minting another.

**EVM networks:** `balanceOf` then batched `ownerOf` via Multicall3.

**Solana networks:** a `getProgramAccounts` scan filtered by the AgentAccount
discriminator and the `owner` field. `balance` is the number of agents matched.
The value read is `AgentAccount.owner`, which the registry caches from the Core
asset: an asset moved outside the registry's own transfer leaves it stale until
someone calls `sync_owner`.

```json
{
  "agentId": "247Y4QLwz9ZbcuHR2nX2EQLZHCsMs1GTqvgd6fpdn85Q",
  "owner": "6xNPewUdKRbEZDReQdpyfNUdgNg8QRc8Mt263T5GZSRv",
  "agentUri": "https://example.com/agent.json",
  "network": "solana",
  "balance": "1"
}
```

**404 means the owner holds nothing; 503 means the lookup could not reach a
verdict.** Treat them differently: persisting "not registered" from a 503 is how
a transient RPC failure becomes a permanent wrong answer, and on a mint path it
leads to minting a duplicate agent. A 503 carries `"retryable": true`.
"#,
    params(
        ("network" = String, Path, description = "Network name (e.g., base, solana, solana-devnet)"),
        ("address" = String, Path, description = "Owner address: 0x-hex for EVM, base58 for Solana")
    ),
    responses(
        (status = 200, description = "Agent found", body = Object),
        (status = 400, description = "Invalid network or address", body = Object),
        (status = 404, description = "Address owns no agent on this network", body = Object),
        (status = 503, description = "Lookup inconclusive, retry", body = Object)
    )
)]
async fn path_identity_by_owner() {}

#[utoipa::path(
    get,
    path = "/identity/{network}/{agent_id}/metadata/{key}",
    tag = "ERC-8004",
    summary = "Read agent metadata",
    description = r#"
Reads a specific metadata key from an agent's Identity Registry entry.

Supports both EVM and Solana networks. On Solana, metadata is stored in MetadataEntryPda accounts derived from the agent's NFT address and metadata key hash.

**Response:**
```json
{
  "agentId": 42,
  "key": "description",
  "value": "0x48656c6c6f",
  "valueUtf8": "Hello",
  "network": "base"
}
```
"#,
    params(
        ("network" = String, Path, description = "Network name (e.g., ethereum, base, solana)"),
        ("agent_id" = String, Path, description = "Agent ID: numeric for EVM, base58 Pubkey for Solana"),
        ("key" = String, Path, description = "Metadata key (e.g., description, website, version)")
    ),
    responses(
        (status = 200, description = "Metadata value", body = Object),
        (status = 400, description = "Invalid network or agent", body = Object),
        (status = 404, description = "Agent or metadata key not found", body = Object)
    )
)]
async fn path_identity_metadata() {}

#[utoipa::path(
    get,
    path = "/identity/{network}/total-supply",
    tag = "ERC-8004",
    summary = "Get total registered agents",
    description = r#"
Returns the total number of registered agents on a specific network.

**EVM networks** return the ERC-721 totalSupply from the AgentRegistry contract.
The ATOM Engine tracks quality through EMA scores, not positive/negative tallies, so
there are no such counters.

**Solana networks** read the Metaplex Core collection referenced by the RootConfig PDA:
`totalSupply` is its `current_size` (net of burns) and `numMinted` its all-time mint count.
The registry itself keeps no agent counter on-chain.

**EVM Response:**
```json
{
  "network": "base",
  "totalSupply": 156
}
```

**Solana Response:**
```json
{
  "network": "solana",
  "totalSupply": 42
}
```
"#,
    params(
        ("network" = String, Path, description = "Network name (e.g., ethereum, base, solana)")
    ),
    responses(
        (status = 200, description = "Total supply", body = Object),
        (status = 400, description = "Invalid or unsupported network", body = Object)
    )
)]
async fn path_identity_total_supply() {}

// ============================================================================
// Bazaar Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/discovery/resources",
    tag = "Bazaar",
    summary = "List curated bazaar resources",
    description = r#"
Lists x402-enabled resources known to the curated Bazaar catalog.

**Ordering:** without `q`, and with a one-word `q`, results are sorted by curated tier first
(`first_party` > `vip` > `verified` > `listed`), then by liveness (`alive` resources first), then
by `lastUpdated` descending, then by `url`, so a page walked by `offset` is the same page on every
replica. A settlement does not reorder the listing: it moves `lastSettledAt`, never `lastUpdated`.
A `q` in plain words is ordered by relevance (below).

**Search (`q`, `sort`).** `q` takes a keyword or a whole request as an agent would phrase it,
up to 400 characters: `q=find a person's work email`. Up to 2.46.1 the limit was 128, and
`uvd-x402-sdk` for Python still checks `q` against 128 before sending; a longer request through
that SDK needs a release of it that lifts the check. How `q` matches depends on `sort`:

- `sort=relevance` ranks by BM25 over the listing's host and path, description, provider,
  category, tags and the field names and descriptions it declares in `extensions.bazaar`. Case,
  accents and plurals do not matter, English and Spanish function words are ignored, and a small
  fixed vocabulary joins words that mean the same thing to a buyer (`weather` / `forecast` /
  `clima`, `price` / `quote` / `precio`, `scrape` / `read` / `extract`, ...). Nothing is sent
  anywhere to rank: no model, no embedding service. The curated tier **multiplies** relevance
  (`first_party` x1.3, `vip` x1.2, `verified` x1.1); it never outranks a listing that matches the
  request better. Relevance is scaled by **how much of the request** the listing covers (each
  word weighted by how rare it is in the catalog), so one shared word repeated everywhere does
  not beat a listing that does the task: a CSS scraper that says "selector" does not outrank a
  keccak selector tool for `keccak selector`. A word written with digits after it is also
  read without them, at half weight (`keccak256` finds `keccak`, `gpt4o` finds `gpt`).
- Under `relevance`, a listing **about something else** does not answer, however many words it
  shares. A request that names a chain (`solana`, `base`, `ethereum`, ...) never gets a listing
  that names only other chains: `solana rpc getLatestBlockhash` against a catalog with no
  Solana RPC returns nothing rather than a HyperEVM one. A listing's chains are the ones its
  host or path names, and the ones its description or schema names in a word that is nothing
  else (`solana`, `ethereum`; never `base`, `polygon`, `optimism` or `linea`); the networks it is
  paid on are never read. A chain name inside an ordinary phrase (`base de datos`,
  `knowledge base`, `en línea`) names no chain, in a request or a listing. A request whose words
  fall in categories (the inference rules of
  `categories`, below, applied to `q`: `stock quote` is `finance`, `trending meme coins` is
  `crypto`) is answered by a listing in the best of them; a listing in a runner-up, or in no
  category (or only `data`), has to cover at least half of the request, and a listing only in
  other categories has to cover all of it. Paid content (`kind: content`) stays in such a
  result at a quarter of its relevance, behind the tools. A listing that contains `q` word for
  word and was excluded is still kept when `q` is at most 128 characters -- every listing the
  substring match below would have kept stays -- ranked after every listing a word scored.
- At the top of a relevance result no host keeps more than two places, no set of recipients
  (every `payTo` a listing's options pay, as one group, so naming a competitor's address in one
  option does not spend the competitor's places) more than two, and no templated family
  (`/stock-history/{ticker}`) more than one: their
  further results follow every other one's, still in relevance order, so a seller with a
  hundred templated endpoints, or one seller on many hosts, cannot fill a page. This is the
  order only: nothing is dropped, `total` is unchanged, and no listing is ever refused or
  evicted from the catalog for it.
- `sort=tier` is the search this endpoint had through 2.46.1, unchanged: listings whose url,
  description, provider, category or a tag **contain** `q` (ASCII case ignored), in the catalog
  order above. It takes `q` of at most 128 characters.
- Without `sort`, a `q` of two or more words, or longer than 128 characters, gets `relevance`, and
  a one-word `q` gets `tier` -- so a caller that looks up a word and re-sorts the page keeps
  getting exactly the page it got before. `total` counts every match either way.

**Router filters.** Each one narrows the result and can be combined with any other parameter.
A value that cannot mean anything is a 400 naming the parameter, never a filter quietly applied
to nothing.

- `maxPriceUsd` -- at least one payment option in a **dollar stablecoin** we have registered
  costs at most this many US dollars (`0.01`). The comparison is in the token's atomic units at
  that deployment's decimals; digits past them round the limit down. An option in an asset we
  cannot value in dollars -- an unknown token, EURC -- does not count toward it.
- `method` -- `GET`, `POST`, `PUT` or `PATCH`, as the listing declares it, read the way the
  health prober reads a declaration: `extensions.bazaar.info.input.method`, else the method its
  `bazaar` JSON Schema input names, else `POST` when it declares a body (a declared `HEAD` or
  `DELETE` reads as `GET`). An HTTP listing that declares none is `GET`; MCP, A2A and
  facilitator listings have no method and never match.
- `hasInputSchema` -- `true` keeps listings that say what to send: a non-empty
  `extensions.bazaar.info.input`, or a non-empty `input` property in `extensions.bazaar.schema`.
  `false`, the rest.
- `kind` -- `api` or `content`: the listing's own `kind` field (below).
- `excludeHost` -- comma-separated host names, at most 20, each removing that host and its
  subdomains (`excludeHost=example.com` removes `api.example.com`, not `notexample.com`). A
  scheme, path, port or credentials in a value is a 400.

**Exposure:** only resources **verified alive** are listed: the last probe, made with the request
the listing declares, read a valid x402 challenge in a 402 -- or, for an MCP endpoint, completed
its handshake (`initialize`, then `tools/list`) and listed at least one tool -- no longer ago than
the observed-terms freshness window, and the resource is not quarantined. The 402, and each
handshake answer, has to be the listing's own answer to that request (not one another host gave
after a redirect, nor one a 301/302/303 reached by turning the request into a GET); the 402 has
to offer at least one payment option we can read. `health.verifiedAt` says when and `health.verifiedBy` how (`x402_challenge` |
`mcp_handshake`). A listing that came in on a route taking a URL from anyone (`POST
/discovery/register`, or a settlement asking to be discoverable) also carries `health.ownership`
(`origin-attested` | `unattested` | `unknown`): whether its own origin's `/.well-known/x402`
declares the same terms for its URL (see `POST /discovery/register`). It narrows nothing unless
the operator turns on `DISCOVERY_REQUIRE_ORIGIN_PROOF` (`GET /discovery/config` `ownership`). A handshake shows the MCP server is up and reads no payment terms, so an MCP
listing on a curated product's host -- whatever the scheme or path of its URL -- is listed only
when every option it declares pays one of that product's own recipients. Auth-gated,
degraded, quarantined, unprobeable and never-probed resources are not listed, and no parameter
lists them: they stay in the catalog and keep being probed until a verification promotes them.
So every listed resource has `health.status` `alive`, and `health` can only narrow what is
exposed. A full offset walk returns exactly `GET /discovery/stats` `visible`.
Each resource is probed, unpaid, with the method its `bazaar` extension declares (a body
method is sent `{}`, and the listing's own example only when `{}` is refused with a 400 or
422); one that declares none is probed with GET, and with one POST `{}` when that GET answers
405, 400 or 404. An MCP endpoint is probed by its handshake: `initialize`, the `initialized`
notification and `tools/list`, with the session the server assigns sent back to it.
`health.probeMethod` is the method of the last probe of an HTTP listing. `health.uptimeBps` is
the share of the `health.probeCount` probes recorded for the resource that found it up, in basis
points. (`health.quarantineReason` -- `fail_streak` or `pay_to_drift` -- is only ever set on a
quarantined resource, so it shows in the admin view of the pending queue, not here.)

**Response:**
```json
{
  "x402Version": 2,
  "items": [
    {
      "url": "https://api.meshrelay.xyz/payments/access/alpha-test",
      "type": "http",
      "x402Version": 2,
      "description": "MeshRelay premium IRC channel access",
      "accepts": [
        {
          "scheme": "exact",
          "network": "eip155:8453",
          "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
          "amount": "100000",
          "payTo": "0xe4dc963c56979E0260fc146b87eE24F18220e545",
          "maxTimeoutSeconds": 300
        }
      ],
      "lastUpdated": 1784818083,
      "sourceUpdatedAt": 1784818083,
      "lastSettledAt": 1784899100,
      "recordVersion": 2,
      "contentHash": "9f2c1d…",
      "priceFreshness": "fresh",
      "termsObservedAt": 1784900000,
      "observationExpiresAt": 1785504800,
      "priceRevalidation": "idle",
      "observedTerms": {
        "accepts": [
          {
            "scheme": "exact",
            "network": "eip155:8453",
            "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "amount": "100000",
            "payTo": "0xe4dc963c56979E0260fc146b87eE24F18220e545",
            "maxTimeoutSeconds": 300
          }
        ],
        "observedAt": 1784900000,
        "context": { "method": "GET", "resourceType": "http", "authenticated": false },
        "phase": "verification",
        "provenance": "origin_response",
        "transport": "header",
        "x402Version": 2,
        "httpStatus": 402
      },
      "metadata": {
        "provider": "MeshRelay",
        "category": "communication",
        "tags": ["irc"]
      },
      "source": "self_registered",
      "sourceFacilitator": null,
      "firstSeen": 1784818112,
      "health": {
        "status": "alive",
        "lastChecked": 1784900000,
        "httpStatus": 402,
        "latencyMs": 240,
        "uptimeBps": 9977,
        "probeCount": 1312,
        "probeMethod": "POST",
        "verifiedAt": 1784900000,
        "verifiedBy": "x402_challenge"
      },
      "curation": {
        "tier": "first_party",
        "label": "MeshRelay",
        "firstParty": true,
        "verification": {
          "protocol": "erc8004",
          "network": "base",
          "agentId": 2106,
          "feedbackCount": 0,
          "uptime": 99.77
        }
      },
      "kind": "api",
      "categories": ["communication"],
      "categorySource": "declared",
      "hasInputSchema": false
    }
  ],
  "pagination": { "limit": 10, "offset": 0, "total": 1951 }
}
```

**Optional fields:** `metadata`, `sourceFacilitator`, `firstSeen`, `sourceUpdatedAt`,
`lastSettledAt`, `extensions`, `health`, `curation` and `observedTerms` are omitted when
unknown. Only `url`, `type`, `x402Version`, `accepts`, `lastUpdated`, `recordVersion` and
`source` are always present.

**Timestamps** (`firstSeen`, `lastUpdated`, `sourceUpdatedAt`, `lastSettledAt`,
`termsObservedAt`, `health.lastChecked`) are Unix epoch **seconds**, serialized as JSON numbers
-- not ISO-8601 strings and not milliseconds.

**Four dates, four different questions.** None of them is interchangeable with another, and
none of them is evidence on its own that a price is current:

| Field | Answers | Whose clock |
| --- | --- | --- |
| `lastUpdated` | when this registry last wrote the record | ours |
| `sourceUpdatedAt` | the date the source itself claimed for the content | theirs |
| `lastSettledAt` | when a payment for this resource last settled through us | ours, observed |
| `termsObservedAt` | when we last read the origin's live payment challenge | ours, observed |

`sourceUpdatedAt` is **absent when the source published none**; it is not filled in with the
time of the fetch, because an undated re-download of stale content is not news.
`lastSettledAt` is commercial **activity**: somebody paid, which says nothing about whether
these terms are still on offer, and for `upto` the amount that settled is legitimately below
the ceiling that was authorized. Only `termsObservedAt` is about the price, and only for the
request context recorded next to it.

**`priceFreshness`** is `fresh`, `stale`, `unknown` or `conflict`, and it is **independent of
`health`**. An endpoint can answer 402 perfectly while nothing has ever read what it charges
(`unknown`), and a quarantined one can carry a price read an hour ago.

- `fresh` -- the origin's challenge was read inside the freshness window and agrees with
  `accepts`. It is a statement about a past reading, not a quote: get the 402 for your own
  request before you sign.
- `stale` -- read, but the reading has aged out of the window or the listing has been revised
  since. Revalidation is due.
- `unknown` -- never read. The listing may be perfectly right; nothing has checked.
- `conflict` -- a current reading disagrees with `accepts` on a comparable option, or the
  origin advertises nothing comparable to what is listed. Both sides are returned; neither is
  deleted in favour of the other.

Two options are **comparable** only when scheme, network, asset and `payTo` all match. The
same number in a different currency, on a different chain, or to a different recipient is not
the same commercial offer, so it is never reported as a price change.

**`observedTerms`** is that reading in full: `accepts` as the origin declared them,
`observedAt`, the `context` it was read in (`method`, `resourceType`, `authenticated` -- the
prober issues an unauthenticated `GET`, so a variant behind a login or a parameterized `POST`
stays unverified rather than being reported as free or dead), the `phase`
(`verification` for a challenge, where an `upto` amount is the ceiling; `settlement` for a
completed payment, where it can be the charge), the `provenance`, and the `transport` the
challenge arrived on. When the `PAYMENT-REQUIRED` header and the response body declare
different terms, the higher protocol version wins, the header wins a tie, and the losing
reading is kept whole under `conflict` -- the two are never blended into an offer nobody made.
`observedTerms.accepts` carries no `extra`: the declared listing is where a scheme's
parameters live.

**`contentHash`** fingerprints what is being sold and for how much -- url, type, description,
metadata, extensions and every declared payment option -- and nothing else. Two records with
the same hash are the same offer, however many times either was downloaded. It detects change;
it does not prove origin and it does not prove currency.

**`recordVersion`** is the shape the stored record was written in. `1` predates the date model
above: on such a record an absent `lastSettledAt` or `sourceUpdatedAt` means *never recorded*,
not *never happened*. Records are rewritten to the current version only when something touches
them, so the field is also how a consumer tells "the new format is deployed" from "the catalog
has been rewritten in it".

**`priceRevalidation`** is `idle`, `pending` or `not_verifiable`, and it answers a different
question from `priceFreshness`. Freshness says how old the reading is; this says what is being
done about it:

- `pending` -- a refresh is queued or running. **The amounts beside it are the previous
  reading**, not a current one. A caller that needs current terms should get the `402` from the
  origin for its own request rather than treat this listing as a quote.
- `not_verifiable` -- this resource's price cannot be established by observation, and
  `notVerifiableReason` says why: `not-a-get-resource` (an MCP or A2A endpoint answers a
  handshake, not a payment challenge), `auth-gated` (the origin wants credentials before it will
  quote, and the prober has none), `unprobeable` (a URL template or an address the SSRF
  connector refuses). None of these means the resource is broken and none means it is free.
- `idle` -- nothing is pending; what you see is what was last read.

The prober issues exactly one kind of request: an **unauthenticated GET** of the listing URL.
It never sends a POST, never attaches credentials, and never fires a resource's real commercial
operation to discover what it charges. A purchase that is a POST, or that is parameterised, is
a different request that may legitimately cost something else, and it is reported as
`not_verifiable` rather than guessed at.

**`observationExpiresAt`** is when the current reading stops counting as fresh, so a consumer
holding its own cache can revalidate on the same clock this service uses instead of inventing
one.

**Reading a stale listing is what schedules its refresh.** No caller has to ask. The refresh is
never awaited: the response is composed from what is known now, marked `pending`, and the work
is done by whichever replica owns the periodic jobs, inside the probe budget it already had.
Many reads of one stale record produce **one** job.

`contentHash`, `priceFreshness`, `termsObservedAt`, `observationExpiresAt`, `priceRevalidation`,
`notVerifiableReason` and `observedTerms` are response-only, like `health` and `curation`:
resolved when the listing is composed and never stored, so a registrant cannot assert that its
own price is fresh and a stored record cannot keep claiming a freshness nobody rechecked.

**Price semantics on each `accepts` entry:**

- `scheme` is the scheme the source declared, verbatim. It is **not** normalized to `exact`.
  A scheme this facilitator does not implement (`batch-settlement`, say) appears under its own
  name; treat any value outside `exact | upto | escrow | commerce | fhe-transfer` as one whose
  meaning you must not assume.
- `amount` is an integer in the asset's **atomic units**, as a decimal string. It can exceed
  2^53, so parse it as a big integer. `maxAmountRequired` is accepted on input as the x402 v1
  spelling of the same field; it is not a range and it does not change the scheme. For `exact`
  the number is the price; for `upto` it is the ceiling the buyer authorizes, and the effective
  charge is settled separately and may be lower.
- An option whose amount could not be read is **dropped at import**, with a counted reason. It
  is never published as `"0"`. An `"0"` you do see was declared as zero by the source.
- `settleable` (bool) and `unsupportedReason` say whether **this facilitator** can settle the
  option, which is a narrower question than whether the offer is real. `false` with
  `unknown-scheme`, `network-not-served`, `upto-proxy-not-deployed` or `scheme-not-served`
  still describes a genuine listing that some other facilitator may serve. `network-not-served`
  means the network is not in this facilitator's `/supported`, even when its name is a known
  chain; `scheme-not-served` means this build implements the scheme but this deployment has
  it switched off, so it is not in `/supported` either.
- `assetSymbol` and `assetDecimals` are resolved per **deployment**, and are absent when the
  asset is not one we have registered -- absent means unknown, which is not the same as six
  decimals and a dollar sign. USDC is 6 decimals on Base, 18 on BSC and 7 on Stellar.

`settleable`, `unsupportedReason`, `assetSymbol` and `assetDecimals` are response-only: they are
computed when the listing is composed and are never stored, so they cannot go stale.

**`extensions`** carries the resource-level x402 extensions the source published (chiefly the
`bazaar` extension's declared input and output schema). Two prices are not comparable without
knowing what each one buys.

**What a listing sells is kept from every source.** A source that speaks x402 v1 publishes the
description and the `outputSchema` (the declared input and output) on each payment option; they
are carried to `description` and `extensions.bazaar.info` (`input`, `output`) verbatim, per the
bazaar spec's v1 mapping, and only when the resource declares none of its own. When two sources
publish the same listing, the terms follow authority and date as before, but a copy with an empty
description, no `bazaar` extension or no tags never erases another copy's: descriptive fields are
only ever filled, never blanked, and only from a source at least as authoritative (a feed's copy
never completes the owner's own registration). Nothing is written that no source published.

**`kind`** is `api` (a paid call to a tool) or `content` (a paid piece of content, the same for
every buyer, such as an essay). Content never holds the `first_party` or `vip` tier: it is
`verified` when alive and `listed` otherwise, and keeps its `curation.label`.

**`categories`** lists ids from one closed list: `people`, `company`, `web-search`, `page-read`,
`social/x`, `social/reddit`, `finance`, `crypto`, `rpc`, `weather`, `image`, `human-work`, `ai`,
`data`, `developer-tools`, `security`, `research`, `reputation`, `communication`, `compliance`,
`advertising`, `infrastructure`. They come from what the seller declared (`metadata.category`,
then `extensions.bazaar.category`, then a `bazaar.category` inside an option's `extra`), each one
once, with known spellings of the same thing mapped to one id (`Data` and `data_processing` are
`data`, `twitter` is `social/x`, `json-rpc` is `rpc`); a declared spelling the list does not know
adds nothing rather than a guess. A listing that declares **no** category at all, and is not
content, is placed by deterministic rules over what it says about itself -- its host, its path,
its description and the field names of its declared schema, never its tags -- at most two
categories, best first (`config/bazaar_taxonomy.json`, `inference`). `categories` is absent when
nothing places it. A `people` listing returns personal data about a person.
**`categorySource`** says how they were obtained: `declared` (the seller's own value, spelled as
the id), `normalized` (the seller's value in another spelling) or `inferred` (nobody declared it:
the operator's curation or the inference rules placed it). **`metadata.category` is never
rewritten**: it is what the seller declared, and the ids travel beside it.

**`upstream`** names the service a listing resells or wraps, from a second closed list (`exa`,
`tavily`, `firecrawl`, `serpapi`, `brave-search`, `jina`, `perplexity`, `hunter`, `apollo`,
`fullenrich`, `coingecko`, `coinmarketcap`, `openai`, `anthropic`), so ten resellers of one search
API can be told from ten search APIs. **`upstreamSource`** is `declared` when the seller names it
at registration (`metadata.upstream` or `extensions.bazaar.upstream`: an id or a name of the list,
any case; any other value is kept in `metadata` and not published) and `inferred` when the
listing's host is the vendor's own domain, a path segment or host label names it
(`/api/hunter/...`; never for `perplexity` or `apollo`, which are also a common word and another
company's name), or its description names it in a form that is not a common word (`Hunter.io`,
`Perplexity AI`). Absent when nothing names one; never inferred for content.

**`usage`** says how much the listing was paid for **through this facilitator**:
`lastSettledAt` (the latest settlement counted for it in the window -- never the listing's own
top-level `lastSettledAt`), `calls30d` (successful settlements in the last 30 days) and
`uniquePayers30d` (distinct payers among them), read from the settlements this facilitator
records, as of `asOf`, refreshed every five minutes. A settlement counts for a listing only when
it settled on a **mainnet** and matches one of the listing's own payment options -- the same
network, recipient, asset and scheme, and for `exact` at least the option's price -- by a payer
other than that recipient, for the listing's own URL (any query string, for a listing whose URL
has none): the URL, recipient and amount of a settle are whatever its caller sent, and a testnet
settle, or one atomic unit to the right address, would let anyone write counts onto any listing
for faucet gas. The amount compared is the one the payment requirements named, which `exact`
verification never settles for less than; under another scheme (`upto`) it is a declared
maximum and is not compared. A seller paying its own listing at its price from fresh wallets on
a mainnet is still counted: the numbers say how much was paid, not by whom. **A floor, never a ledger:** a record is written after
a payment settles and is lost if the store is unreachable, and settlements through other
facilitators are not seen. `usage` is absent
on a deployment that records no settlements -- zero there would be a claim nobody measured -- and
on a listing whose URL is a template (`{id}`), which no paid URL equals.

**`hasInputSchema`** is `true` when `extensions.bazaar` declares the input (`info.input`, or an
`input` property in `schema`); the declaration itself stays in `extensions.bazaar`, with the input
and the output apart. A self-registered listing that declares no input, whose own 402 declares one
in its `extensions.bazaar`, takes it from there -- only into what its registration left out -- and
reports **`extensionsProvenance: origin_response`**, with the parts it filled in as JSON Pointers in
**`extensionsAdopted`** (everything else in `extensions` is the registration). `kind`, `categories`, `categorySource`,
`hasInputSchema`, `upstream`, `upstreamSource` and `usage` are response-only, like `health` and
`curation`.

**Unknown parameters are rejected with a 400**, listing the ones supported. A parameter the
server accepted and ignored would be indistinguishable from a filter that matched everything,
so `?search=logs` fails loudly and points at `q` instead of quietly returning the whole catalog.
"#,
    params(
        ("limit" = Option<u32>, Query, description = "Maximum number of resources to return (default: 10, max: 100)"),
        ("offset" = Option<u32>, Query, description = "Number of resources to skip (default: 0)"),
        ("category" = Option<String>, Query, description = "Filter by category: the seller's own metadata.category (case-insensitive), or any spelling of a closed-list id, which matches every listing that resolves to it (e.g., finance, social/x, twitter)"),
        ("provider" = Option<String>, Query, description = "Filter by metadata provider name"),
        ("tag" = Option<String>, Query, description = "Filter by metadata tag"),
        ("network" = Option<String>, Query, description = "Exact CAIP-2 network match (e.g., eip155:8453, solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp)"),
        ("source" = Option<String>, Query, description = "Discovery source: self_registered | settlement | crawled | aggregated"),
        ("sourceFacilitator" = Option<String>, Query, description = "Facilitator the entry was aggregated from (e.g., coinbase, payai, thirdweb)"),
        ("q" = Option<String>, Query, description = "Search: a keyword or a whole request in plain words. Max 400 characters (128 with sort=tier); longer returns 400. See Search above"),
        ("sort" = Option<String>, Query, description = "relevance | tier. How results with q are ordered. Default: relevance for a q of two or more words or over 128 characters, tier (the substring match and order of 2.46.1) for one word"),
        ("health" = Option<String>, Query, description = "Liveness filter: alive | degraded | auth_gated | quarantined | unknown | unprobeable | any. It narrows what is exposed and never widens it: only verified-alive resources are listed, so 'alive' and 'any' return them and every other value returns none"),
        ("tier" = Option<String>, Query, description = "Curated tier filter: first_party | vip | verified | listed"),
        ("maxPriceUsd" = Option<String>, Query, description = "Highest price in US dollars (e.g. 0.01) of at least one dollar-stablecoin payment option"),
        ("method" = Option<String>, Query, description = "GET | POST | PUT | PATCH, as the listing declares it and the health prober reads it (extensions.bazaar.info.input.method, else the method of its JSON Schema input, else POST when it declares a body); an HTTP listing that declares none is GET"),
        ("hasInputSchema" = Option<bool>, Query, description = "true: only listings that declare their request (a non-empty extensions.bazaar.info.input, or an input property in extensions.bazaar.schema); false: only those that do not"),
        ("kind" = Option<String>, Query, description = "api | content"),
        ("excludeHost" = Option<String>, Query, description = "Comma-separated host names to leave out, each with its subdomains (max 20)")
    ),
    responses(
        (status = 200, description = "Curated resource listing", body = Object,
            example = json!({
                "x402Version": 2,
                "items": [{
                    "url": "https://api.meshrelay.xyz/payments/access/alpha-test",
                    "type": "http",
                    "x402Version": 2,
                    "description": "MeshRelay premium IRC channel access",
                    "accepts": [{
                        "scheme": "exact",
                        "network": "eip155:8453",
                        "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                        "amount": "100000",
                        "payTo": "0xe4dc963c56979E0260fc146b87eE24F18220e545",
                        "maxTimeoutSeconds": 300
                    }],
                    "lastUpdated": 1784818083,
                    "sourceUpdatedAt": 1784818083,
                    "lastSettledAt": 1784899100,
                    "recordVersion": 2,
                    "priceFreshness": "fresh",
                    "termsObservedAt": 1784900000,
                    "observationExpiresAt": 1785504800,
                    "priceRevalidation": "idle",
                    "metadata": {
                        "provider": "MeshRelay",
                        "category": "communication",
                        "tags": ["irc"]
                    },
                    "source": "self_registered",
                    "sourceFacilitator": null,
                    "firstSeen": 1784818112,
                    "health": {
                        "status": "alive",
                        "lastChecked": 1784900000,
                        "httpStatus": 402,
                        "latencyMs": 240,
                        "uptimeBps": 9977,
                        "probeCount": 1312,
                        "probeMethod": "GET"
                    },
                    "curation": {
                        "tier": "first_party",
                        "label": "MeshRelay",
                        "firstParty": true,
                        "verification": {
                            "protocol": "erc8004",
                            "network": "base",
                            "agentId": 2106,
                            "feedbackCount": 0,
                            "uptime": 99.77
                        }
                    },
                    "kind": "api",
                    "categories": ["communication"],
                    "categorySource": "declared",
                    "hasInputSchema": false
                }],
                "pagination": { "limit": 10, "offset": 0, "total": 21195 }
            })
        ),
        (status = 400, description = "Invalid query: an unsupported parameter (body lists `supported`), or a value that cannot be applied (body names the `parameter`): `q` too long, an unknown `sort`, `method` or `kind`, a `maxPriceUsd` that is not a plain decimal, a `hasInputSchema` that is not true/false, an `excludeHost` that is not a list of host names", body = Object,
            example = json!({
                "error": "unknown query parameter: search",
                "hint": "did you mean q?",
                "supported": [
                    "limit", "offset", "category", "network", "provider", "tag",
                    "source", "sourceFacilitator", "health", "tier", "q", "sort",
                    "maxPriceUsd", "method", "hasInputSchema", "kind", "excludeHost"
                ]
            })
        )
    )
)]
async fn path_bazaar_list() {}

#[utoipa::path(
    get,
    path = "/discovery/config",
    tag = "Bazaar",
    summary = "The tuning this task actually resolved",
    description = r#"
Every parameter that governs how much background work the Bazaar does, with the value **this
running task resolved**, plus a few live counters.

It exists because during the 2026-09-10 incident nobody could ask a running task what it had
resolved: the numbers were reasoned about from what people believed was configured. Each
parameter is defined once, in one module, and this endpoint publishes that same resolution.

Public and unauthenticated: it is a list of tuning numbers and switches, it holds nothing that
could not be read from the source, and the whole point is that it can be read during an
incident. **No credential, endpoint or key is defined in this registry**, so none can appear
here.

Groups follow what each one costs: `catalog` (how many aggregated records are held,
`maxRegistered` -- how many listings in all before `POST /discovery/register` takes no new URL
(`409`, `catalog_full`; `0` is no limit) --, how many are taken from one source per cycle, and
`maxPerHost` -- `maxHostSharePercent` of `maxResources`, never
fewer than 50, null when the share is off: when a full catalog has to make room, copies that are
not verified alive go before any that are, and within each a host's aggregated copies beyond that
number go right after the duplicates of a templated family; a catalog with room is never trimmed
for it, and a first-hand listing never; and `scanPastCap` -- the `sources` read past
`maxItemsPerSource`, `pagesPerCycle` pages of `pageSize` a cycle, resuming where the last cycle
stopped, keeping only copies of listings already held, so nothing new enters that way),
`healthProber` (the probe budget -- `budgetPerTick` is
`maxRps * tickSeconds` and is the number the revalidation queue spends from, never adds to; a
read of an origin's `/.well-known/x402` is one request of it, and of its host's),
`revalidation`, `observedTerms`, `ownership` (the origin proof of listings from open routes:
`requireOriginProof`, off unless phase 2 is on, `cacheSeconds` and `retrySeconds` between reads
of one origin's `/.well-known/x402` -- `retrySeconds` never above `cacheSeconds`, and both the
values in force -- and `maxFileBytes` read of it), `search` (`maxQueryChars`, the longest `q` that
`GET /discovery/resources` accepts, which the `/bazaar` page reads instead of typing it), and
`runtime` (whether this replica owns the periodic jobs, the queue depth, and the catalog size
right now).

A diagnostic, not a contract: names and groups follow the code.
"#,
    responses(
        (status = 200, description = "Resolved configuration", body = Object,
            example = json!({
                "catalog": {"maxResources": 2000, "maxRegistered": 10000, "maxItemsPerSource": 1000, "maxHostSharePercent": 5, "maxPerHost": 100},
                "healthProber": {
                    "tickSeconds": 60, "maxRps": 2, "concurrency": 8,
                    "budgetPerTick": 120, "overlayPersistSeconds": 300
                },
                "revalidation": {
                    "enabled": true, "longTailSharePercent": 40,
                    "coalesceWindowSeconds": 300, "queueCap": 500,
                    "perHostPerTick": 2, "backoffBaseSeconds": 60, "backoffMaxSeconds": 3600
                },
                "observedTerms": {"freshnessWindowSeconds": 604800, "maxRecords": 2000},
                "search": {"maxQueryChars": 400},
                "runtime": {"ownsPeriodicJobs": true, "revalidationQueueDepth": 12, "catalogHeld": 2000}
            })
        )
    )
)]
async fn path_bazaar_config() {}

#[utoipa::path(
    post,
    path = "/discovery/refresh",
    tag = "Bazaar",
    summary = "Tell the catalog a resource's price moved",
    description = r#"
Invalidates what we last read for a resource and puts it at the front of the revalidation queue.

**It never accepts terms.** The body names a resource; it does not carry a price, and if it did
that price would not be stored. The server goes back to the origin and reads the challenge
itself before believing anything. A notification that could write a price would be a way to
publish a price for somebody else's endpoint by sending us JSON.

The resource has to be one already in the catalog. A refresh request for an arbitrary URL would
otherwise be a way to make this service fetch an address on demand.

`202` with `"queued": false` is **not** a failure: it means an identical request is already in
flight for this window, which is the coalescing working as intended.

Requires `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>`. Opening this to resource owners needs
per-owner credentials, which is a key-management design rather than a change to this handler.
"#,
    request_body(content = Object, description = "Resource to revalidate",
        example = json!({"url": "https://api.example.com/premium-data"})),
    responses(
        (status = 202, description = "Queued (or already queued for this window)", body = Object,
            example = json!({"success": true, "url": "https://api.example.com/premium-data", "queued": true})),
        (status = 401, description = "Missing or wrong admin token"),
        (status = 404, description = "The resource is not in the catalog")
    ),
    security(("bearer_auth" = []))
)]
async fn path_bazaar_refresh() {}

#[utoipa::path(
    get,
    path = "/discovery/stats",
    tag = "Bazaar",
    summary = "Bazaar catalog statistics",
    description = r#"
Aggregate metrics for the curated Bazaar catalog. Served from a 60-second in-process cache,
so counters can lag recent registrations or health probes by up to a minute.

Every count is over what the Bazaar EXPOSES -- resources verified alive, the same set
`GET /discovery/resources` lists -- like every other public surface; what is not verified alive
is not counted here either.

- `verifiedAlive` is the number of exposed resources.
- `visible` and `total` are the same number, kept for the clients that read them: `visible` is
  exactly what a full offset walk of the default `GET /discovery/resources` returns.
- The `by*` breakdowns split that same set, so `byHealth` holds only `alive`.
- `byTier` counts the tier each listing shows, so content is never counted as `vip`.
- Over exactly the listings `visible` counts (what the default listing exposes): `byKind` and
  `byCategory` count their `kind` and closed-list `categories` (a listing in two categories counts
  under both; `none` when it resolves to none; see `GET /discovery/resources`), and
  `noDescription` and `noInputSchema` count those with an empty description, and with no declared
  input (`extensions.bazaar.info.input`, or an `input` property in `extensions.bazaar.schema`):
  what a router cannot use without guessing. `byCategorySource` counts each listing once by how
  its categories were obtained (`declared`, `normalized`, `inferred`, `none`), and `byUpstream`
  the listings that name each `upstream`.
- `topHosts` lists the ten hosts holding the most of what the listing shows, largest first: how
  the public listing spreads over hosts, on a running task. Like every count here, it counts
  only listings the default listing returns -- the per-host share of `/discovery/config`
  (`catalog.maxPerHost`) applies to every listing held, exposed or not, so this is not a reading
  of it.

**Response:**
```json
{
  "total": 1951,
  "visible": 1951,
  "verifiedAlive": 1951,
  "topHosts": [{ "host": "market.datapackvibe.com", "count": 100 }, { "host": "tenjin.blog", "count": 100 }],
  "bySource": { "aggregated": 1823, "self_registered": 128 },
  "bySourceFacilitator": { "payai": 1700, "thirdweb": 75, "coinbase": 48 },
  "byNetwork": { "eip155:8453": 1930, "eip155:1": 21 },
  "byTier": { "first_party": 10, "vip": 127, "verified": 1814 },
  "byHealth": { "alive": 1951 },
  "byKind": { "api": 1830, "content": 121 },
  "byCategory": { "none": 640, "data": 246, "finance": 180 },
  "byCategorySource": { "declared": 120, "normalized": 90, "inferred": 1101, "none": 640 },
  "byUpstream": { "exa": 4, "tavily": 2 },
  "noDescription": 412,
  "noInputSchema": 1120,
  "generatedAt": 1784900000
}
```
"#,
    responses(
        (status = 200, description = "Metrics of the exposed catalog", body = Object,
            example = json!({
                "total": 1951,
                "visible": 1951,
                "verifiedAlive": 1951,
                "topHosts": [
                    { "host": "market.datapackvibe.com", "count": 100 },
                    { "host": "tenjin.blog", "count": 100 }
                ],
                "bySource": { "aggregated": 1823, "self_registered": 128 },
                "bySourceFacilitator": { "payai": 1700, "thirdweb": 75, "coinbase": 48 },
                "byNetwork": { "eip155:8453": 1930, "eip155:1": 21 },
                "byTier": { "first_party": 10, "verified": 1941 },
                "byHealth": { "alive": 1951 },
                "byKind": { "api": 1830, "content": 121 },
                "byCategory": { "none": 640, "data": 246, "finance": 180 },
                "byCategorySource": { "declared": 120, "normalized": 90, "inferred": 1101, "none": 640 },
                "byUpstream": { "exa": 4, "tavily": 2 },
                "noDescription": 412,
                "noInputSchema": 1120,
                "generatedAt": 1784900000
            })
        )
    )
)]
async fn path_bazaar_stats() {}

#[utoipa::path(
    get,
    path = "/bazaar",
    tag = "Bazaar",
    summary = "Bazaar explorer UI",
    description = r#"
Serves the HTML Bazaar explorer: a browsable view of the curated catalog backed by
`GET /discovery/resources` and `GET /discovery/stats`.

Returns `text/html`, not JSON. Use the discovery endpoints for programmatic access.
"#,
    responses(
        (status = 200, description = "Bazaar explorer HTML page", content_type = "text/html", body = String)
    )
)]
async fn path_bazaar_ui() {}

#[utoipa::path(
    get,
    path = "/discovery/attestation/{hash}",
    tag = "Bazaar",
    summary = "Get attestation evidence",
    description = r#"
Serves the hosted ERC-8004 attestation evidence body referenced by an on-chain curation
attestation. The path key is a lowercase sha256 hex digest of the attested resource URL:
exactly 64 characters matching `[0-9a-f]{64}`. Any other shape is rejected with 400 so a URL
path segment can never be mapped to arbitrary content.

**Response (application/json):**
```json
{
  "type": "uptime",
  "endpoint": "https://mcp.execution.market/mcp",
  "network": "base",
  "agentId": 2106,
  "uptime": 99.77,
  "window": { "probes": 100, "ok": 99 },
  "prober": "uvd-bazaar-health/1.0"
}
```
"#,
    params(
        ("hash" = String, Path, description = "Lowercase sha256 hex digest of the resource URL (64 chars, [0-9a-f]{64})")
    ),
    responses(
        (status = 200, description = "Attestation evidence body", content_type = "application/json", body = Object,
            example = json!({
                "type": "uptime",
                "endpoint": "https://mcp.execution.market/mcp",
                "network": "base",
                "agentId": 2106,
                "uptime": 99.77,
                "window": { "probes": 100, "ok": 99 },
                "prober": "uvd-bazaar-health/1.0"
            })
        ),
        (status = 400, description = "Invalid evidence key format (not a 64-char lowercase hex digest)", body = String),
        (status = 404, description = "No evidence stored for that key", body = String)
    )
)]
async fn path_bazaar_attestation() {}

#[utoipa::path(
    post,
    path = "/discovery/register",
    tag = "Bazaar",
    summary = "Register a resource",
    description = r#"
Registers a paid resource in the Bazaar catalog so clients can discover it via
`GET /discovery/resources`.

**Rate limited** to roughly 5 requests per minute per IP. Registration itself fetches nothing:
the health prober reads the URL afterwards, in the background.

**Request body:**
```json
{
  "url": "https://api.example.com/paid",
  "type": "http",
  "description": "Premium market data API",
  "accepts": [
    {
      "scheme": "exact",
      "network": "eip155:8453",
      "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
      "amount": "10000",
      "payTo": "0x...",
      "maxTimeoutSeconds": 300
    }
  ],
  "metadata": {
    "provider": "Example",
    "category": "data",
    "tags": ["api"]
  },
  "extensions": {
    "bazaar": {
      "info": {
        "input": { "type": "http", "method": "POST", "bodyType": "json", "body": { "symbol": "AAPL" } },
        "output": { "type": "json", "example": { "price": 189.5 } }
      }
    }
  }
}
```

**Fields:**
- `type` (required): one of `http`, `mcp`, `a2a`, `facilitator`.
- `accepts` (required, except for `facilitator` entries): payment options. `network` accepts
  CAIP-2 (`eip155:8453`) or the x402 v1 name (`base`); `amount` accepts `maxAmountRequired` as
  its v1 spelling.
- `metadata` (optional): `provider`, `category`, `tags`, and `upstream` -- the service the
  listing resells or wraps (`exa`, `tavily`, `firecrawl`...; an id or name of the closed list in
  `GET /discovery/resources`, any case). Each is stored as declared; a listing that declares no
  `category` has one inferred from what it says about itself.
- `extensions` (optional): resource-level x402 extensions, stored as registered (within a size
  and depth bound). `extensions.bazaar` is
  where you declare what to send and what comes back -- `info.input` / `info.output`, and
  optionally a JSON Schema in `schema` -- exactly as the x402 bazaar extension publishes it in a
  402. A listing that declares its input reports `hasInputSchema: true`, and the health prober
  calls it with the method it declares (with `{}`, and with your example body only when `{}` is
  refused with a 400 or 422) instead of a bare GET. Register no input and the prober takes the
  one your own 402 declares in `extensions.bazaar` (`extensionsProvenance: origin_response`, the
  parts it filled in listed in `extensionsAdopted`), unless that 402's `resource.url` names
  another resource (another host or path); what you register is never replaced or removed. A
  method taken that way is where the prober starts, not one it is held to: it keeps the one-retry
  fallback of a listing that declares none.

**Schemes you cannot settle here are still registrable.** `scheme` is stored as published, so a
listing for a scheme this facilitator does not implement is catalogued under its own name rather
than rewritten to `exact`. The listing then reports `settleable: false` with a reason.

**Validation (400):** an `amount` that is not a non-negative integer in the asset's atomic units
(a decimal such as `"0.002"`, a negative, a hex literal, or a value beyond 2^256-1); `amount` and
`maxAmountRequired` both present and disagreeing; an unrecognized `network`; userinfo embedded in
the URL (`https://user:pass@host`); a host that is, or whose name spells, a private / loopback /
link-local / cloud metadata address, IPv4 or IPv6 (`[::1]`, `10.11.12.13.nip.io`); a host
under a DNS-rebinding service; or an empty `accepts` array on a non-`facilitator` type.

**Hosts not listed (400, `listing_host_tunnel` / `listing_host_wildcard_dns`):** a host under a
tunnelling service (`*.trycloudflare.com`, `*.ngrok-free.app`, `*.serveousercontent.com`, ...) or
a wildcard-DNS service (`*.sslip.io`, `*.nip.io`, ...), the lists `POST /register` applies to an
ERC-8004 `agentUri`. A new URL and a re-registration alike; the body names the `host`. List the
service on a domain you hold. A settlement asking to be discoverable lists nothing these rules
refuse, and the settlement itself is unaffected.

**Catalog full (409, `catalog_full`):** the catalog holds `GET /discovery/config`
`catalog.maxRegistered` listings and takes no new URL until it holds fewer. A URL already in it is
still re-registered as below.

An unreadable amount is a `400`. It is never accepted and stored as zero, which would publish
your endpoint as free.

**Ownership.** Registration takes the URL and the description from anyone, so the listing reports
whether its own origin vouches for what it says. `health.ownership` is `origin-attested` when
`/.well-known/x402` on the URL's host has an entry for the URL, in the same format as the request
body above, that declares every `payTo` your `accepts` declare (with its network), the same
`description`, and the same `category`, `provider` and `tags` wherever your `metadata` names
them; `unattested` when there is no such file or entry, a JSON document that lists no resources
(emptying the file to `{}` takes your word back), or an entry that says something else -- an
entry that only lists the URL vouches for nothing -- and `unknown` when the file could not be
read, including a 401/403 or a body that is not JSON (what a WAF or a CDN answers a bot). An
`unknown` read leaves an earlier verdict on the same listing standing for
`observedTerms.freshnessWindowSeconds` of `GET /discovery/config`, and no longer. The verdict is
about the listing it judged: the same URL registered again with other content does not carry
it. The entry's `url` is matched exactly as written, apart from the host's case, a trailing dot
and the default port, and your listing's URL has to be in its plain spelling
(`https://host./path` is never attested). The health prober reads that file at the root of your
URL's origin, never during this request and never inside a probe: once your listing verifies
alive, on a later tick, as one request of the few it makes to your host per tick, and not while
your host has asked it to back off (a 429 or 503 to the file, with its `Retry-After`, counts like
one to a probe). That is normally once per origin per `ownership.cacheSeconds`, sooner after a
read that failed (`ownership.retrySeconds`), and at most `ownership.maxFileBytes` of it. A file
served from another host after a redirect counts as none. With `DISCOVERY_REQUIRE_ORIGIN_PROOF`
on, a self-registered listing that is not `origin-attested` is not listed.

**The listed price follows your 402.** The health prober reads the 402 of each listing that is
alive again about every `healthProber.priceSweepSeconds` of `GET /discovery/config` (a listing
that is failing or held is read on its own, slower schedule), and when it quotes
another amount for an offer the listing declares -- same `scheme`, `network`, `asset` and
`payTo` -- a self-registered listing takes that amount (`priceAdoptedAt` dates it). A recipient,
a network or an asset is never taken from the 402. Repricing needs no request here.

**Re-registering a URL already listed** updates its payment terms -- and only them -- when the
facilitator verifies them against the URL's live 402. This request then reads the URL once, with
the request the listing declares, through the prober's own connector, and applies the submitted
`accepts` only if that 402 is the URL's own answer, offers a payment, quotes no offer at two
amounts in its header and its body (a body repeating some of the header's offers at the same
amounts, in another x402 version, is one price), makes every submitted offer at the submitted amount, and makes no offer
the listing declares that the submission leaves out. That covers a new amount, an option the 402
no longer makes (leave it out) and an offer moved to another network for the same `payTo`; a
network the listing declares can be left out only once the 402 pays no recipient there. Each
offer is stored as the 402 makes it, its `extra` and `maxTimeoutSeconds` included. Every `payTo`
submitted must be one the listing already declares, and the 402 must pay no recipient that the
listing, or the submission, does not declare on a network it declares: a re-registration never
changes who is paid. A listing the health prober holds, and a listing copied from a feed
(`source` `aggregated` or `crawled`, whose terms follow that source), are not re-registered. The
description, `metadata` and `extensions` of a re-registration are not read; the listing keeps its
own. One re-registration per URL per `registration.reregisterCooldownSeconds`, refused or not
(a listing already held, or already a feed copy, when the request arrives is refused before that,
and spends none). Answers:

- `200` `{"success": true, "updated": true}` -- the listing now carries the submitted offers as the
  402 makes them (`updated: false` when it already did);
- `409` `reregistration_does_not_match_live_402` -- `mismatches` lists each submitted offer the 402
  does not make as submitted, with the `liveAmount` it quotes when it makes that offer;
- `409` `reregistration_omits_live_offer` -- `omitted` lists each offer the listing declares that
  the submission leaves out while the 402 still makes it (with its `liveAmount`) or still pays a
  recipient on its network;
- `409` `reregistration_recipient_change` (a `payTo` the listing does not declare) or
  `reregistration_live_recipient_undeclared` (the 402 pays a recipient that the listing, or the
  submission, does not declare, on a network it declares);
- `409` `reregistration_listing_held` -- the health prober holds the listing; only two clean probes
  in a row lift a hold;
- `409` `reregistration_feed_copy` -- the listing is a copy from a feed (`source`); change the terms
  at that source;
- `422` `reregistration_no_live_402` -- the URL did not answer with a readable 402 offering a
  payment (`httpStatus` is what it answered);
- `422` `reregistration_live_402_conflict` -- the 402's `PAYMENT-REQUIRED` header and its body quote
  the same offer at different amounts;
- `429` `reregistration_too_soon` with `Retry-After`.

A first registration reads nothing. There is no public route to remove a listing; the operator
does that.
"#,
    request_body(content = Object, description = "Resource registration request"),
    responses(
        (status = 201, description = "Resource registered", body = Object,
            example = json!({
                "success": true,
                "message": "Resource registered successfully",
                "url": "https://api.example.com/paid"
            })
        ),
        (status = 200, description = "Re-registration of a listed URL, verified against its live 402", body = Object,
            example = json!({
                "success": true,
                "updated": true,
                "message": "Payment terms updated: the live 402 makes every offer submitted, and the listing now carries them as the 402 makes them. A re-registration changes the payment terms only; the listing keeps its description, metadata and extensions.",
                "url": "https://api.example.com/paid"
            })
        ),
        (status = 400, description = "Validation failure (bad scheme, URL userinfo, a host that is or spells a private/metadata address, a DNS-rebinding host, empty accepts), or a host under a tunnelling or wildcard-DNS service (listing_host_tunnel, listing_host_wildcard_dns)", body = Object),
        (status = 409, description = "Already registered, and this re-registration does not match the URL's live 402, leaves out an offer it still makes, would change who is paid, or is of a listing the prober holds or copied from a feed (errorCode); or a new URL while the catalog holds catalog.maxRegistered listings (catalog_full, GET /discovery/config)", body = Object),
        (status = 422, description = "Already registered, and the URL did not answer with a readable 402 (reregistration_no_live_402), or its header and body quote the same offer at different amounts (reregistration_live_402_conflict)", body = Object),
        (status = 429, description = "Rate limited (roughly 5 requests per minute per IP), or the URL was re-registered inside its cooldown (reregistration_too_soon)", body = Object)
    )
)]
async fn path_bazaar_register() {}

#[utoipa::path(
    delete,
    path = "/discovery/resources",
    tag = "Bazaar",
    summary = "Unregister a resource (admin)",
    description = r#"
**Admin only.** Permanently removes a resource from the Bazaar catalog.

Requires an `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>` header. When the server has no admin
token configured the whole admin surface is absent and this route returns **404**.

Rate limited to roughly 5 requests per minute per IP.

**Response:**
```json
{ "success": true, "url": "https://api.example.com/paid", "removed": true }
```
"#,
    params(
        ("url" = String, Query, description = "Exact resource URL to unregister"),
        ("Authorization" = String, Header, description = "Bearer <BAZAAR_ADMIN_TOKEN>")
    ),
    responses(
        (status = 200, description = "Resource removed", body = Object,
            example = json!({
                "success": true,
                "url": "https://api.example.com/paid",
                "removed": true
            })
        ),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Unknown URL, or admin surface disabled (no admin token configured)", body = Object)
    )
)]
async fn path_bazaar_admin_delete() {}

#[utoipa::path(
    post,
    path = "/discovery/admin/suppress",
    tag = "Bazaar",
    summary = "Suppress a resource (admin)",
    description = r#"
**Admin only.** Hides a resource from every listing without deleting it, so the entry can be
released later.

Requires an `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>` header. When the server has no admin
token configured the whole admin surface is absent and this route returns **404**.

Rate limited to roughly 5 requests per minute per IP.

**Request body:**
```json
{ "url": "https://api.example.com/paid", "reason": "spam" }
```

**Response:**
```json
{ "success": true, "url": "https://api.example.com/paid", "suppressed": true }
```
"#,
    params(
        ("Authorization" = String, Header, description = "Bearer <BAZAAR_ADMIN_TOKEN>")
    ),
    request_body(content = Object, description = "Suppression request: url plus a reason string"),
    responses(
        (status = 200, description = "Resource suppressed", body = Object,
            example = json!({
                "success": true,
                "url": "https://api.example.com/paid",
                "suppressed": true
            })
        ),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Admin surface disabled (no admin token configured)", body = Object)
    )
)]
async fn path_bazaar_admin_suppress() {}

#[utoipa::path(
    post,
    path = "/discovery/admin/release",
    tag = "Bazaar",
    summary = "Release a suppressed resource (admin)",
    description = r#"
**Admin only.** Reverses `POST /discovery/admin/suppress`, making the resource visible in
listings again.

Requires an `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>` header. When the server has no admin
token configured the whole admin surface is absent and this route returns **404**.

Rate limited to roughly 5 requests per minute per IP.

**Request body:**
```json
{ "url": "https://api.example.com/paid" }
```

**Response:**
```json
{ "success": true, "url": "https://api.example.com/paid", "suppressed": false }
```
"#,
    params(
        ("Authorization" = String, Header, description = "Bearer <BAZAAR_ADMIN_TOKEN>")
    ),
    request_body(content = Object, description = "Release request: url of the suppressed resource"),
    responses(
        (status = 200, description = "Resource released", body = Object,
            example = json!({
                "success": true,
                "url": "https://api.example.com/paid",
                "suppressed": false
            })
        ),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Admin surface disabled (no admin token configured)", body = Object)
    )
)]
async fn path_bazaar_admin_release() {}

#[utoipa::path(
    get,
    path = "/discovery/admin/pending",
    tag = "Bazaar",
    summary = "Resources not exposed (admin)",
    description = r#"
**Admin only.** Every resource the Bazaar does NOT expose -- not verified alive -- with its
`health`, ordered by URL so an offset walk is stable. The public routes serve verified alive
only and no parameter widens them; this is the one way to see the rest while the prober works
on it.

Requires an `Authorization: Bearer <BAZAAR_ADMIN_TOKEN>` header. When the server has no admin
token configured the whole admin surface is absent and this route returns **404**.

Rate limited like the other admin routes. `limit` is capped at 100.

**Response:** the same shape as `GET /discovery/resources`.
"#,
    params(
        ("limit" = Option<u32>, Query, description = "Page size (default 100, at most 100)"),
        ("offset" = Option<u32>, Query, description = "Records to skip (default 0)"),
        ("Authorization" = String, Header, description = "Bearer <BAZAAR_ADMIN_TOKEN>")
    ),
    responses(
        (status = 200, description = "A page of the resources not exposed", body = Object),
        (status = 401, description = "Missing or invalid bearer token", body = Object),
        (status = 404, description = "Admin surface disabled (no admin token configured)", body = Object)
    )
)]
async fn path_bazaar_admin_pending() {}

// ============================================================================
// Compliance Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/blacklist",
    tag = "Compliance",
    summary = "Get OFAC sanctioned addresses",
    description = r#"
Returns the list of OFAC sanctioned blockchain addresses. Payments involving these addresses are blocked.

**Response:**
```json
{
  "addresses": ["0x...", "0x..."],
  "lastUpdated": "2026-01-15T00:00:00Z",
  "source": "OFAC SDN List"
}
```
"#,
    responses(
        (status = 200, description = "Sanctioned addresses list", body = Object)
    )
)]
async fn path_blacklist() {}

// ============================================================================
// Health Endpoints
// ============================================================================

#[utoipa::path(
    get,
    path = "/health",
    tag = "Health",
    summary = "Health check",
    description = "Returns the health status of the facilitator service.",
    responses(
        (status = 200, description = "Service is healthy", body = Object,
            example = json!({
                "status": "healthy"
            })
        )
    )
)]
async fn path_health() {}

#[utoipa::path(
    get,
    path = "/health/ready",
    tag = "Health",
    summary = "Can this facilitator settle, chain by chain",
    description = "`/health` only proves the process answers HTTP; it is what the load balancer \
probes, and it never reports a chain problem (a load-balancer check that did would have ECS cycle \
healthy tasks during a chain outage). This route is the operator's view.

For every configured EVM chain it asks the RPC for its chain id, reads the fee cap the settle \
path would set and each signer's native balance, and grades the signer by how many settles that \
balance still admits (`balance / (130000 gas * fee cap)`): below `minSettles` is `down`, at the \
row's own `warnSettles` or fewer is `degraded`.

**Each chain is warned by what its gas costs.** A row's `warnSettles` is as many settles as \
`thresholds.warnBudgetUsd` dollars of that chain's gas pay for, at the fee cap just read and a \
table of reference prices for each gas currency declared in the code (dated \
`thresholds.warnPricesAsOf`; no price is fetched while probing), held between \
`thresholds.warnSettlesFloor` and `thresholds.warnSettles`. So a chain whose settle costs \
dollars (Ethereum, at its 5 gwei floor fee cap) is warned fewer settles ahead than one whose \
settle costs a fraction of a cent; when a chain's fee cap rises its warning falls toward the \
floor, and when it falls the warning rises toward the ceiling. A testnet, a chain whose gas \
currency is not priced, and a chain that prices gas at zero get the ceiling. \
`thresholds.warnOverrides` lists the chains whose warning is set explicitly instead. \
`warnSettles` is absent from a row whose chain could not be read.

A chain whose RPC does not answer within the probe timeout is `down` \
with reason `rpc_unreachable` or `rpc_timeout`; one whose RPC answers for another chain is `down` \
with `rpc_chain_id_mismatch`. Native Hedera is graded from its sponsor account (one settle per max \
transaction fee of HBAR) and can also read `signer_key_mismatch` or `store_unavailable`. Other \
chains are listed under `unchecked`, never counted as green.

**Every configured chain is listed, whatever its state**, under its v1 name (`network`) and its \
CAIP-2 id (`caip2`). A chain's health never takes it out of `/supported`: this route is where the \
health is reported.

**`sanctionsList` grades the OFAC list** every payer and payee is screened against, by its own \
`generatedAtUnix`: `ageDays` since then, `maxAgeDays`, `records`. Past `maxAgeDays` it is \
`degraded` with reason `sanctions_list_stale`; `sanctions_list_age_unknown` when the list carries \
no parseable date or one in the future, `sanctions_list_not_loaded` when there is no list. It is \
never `down`: an old list still blocks every address it holds, and the task can still settle.

**Cached**: one probe per `ttlSecs` (default 60) per task, however often the route is called \
and however its callers disconnect: the refresh runs in its own task, so a caller that hangs up \
does not cancel it. `checkedAtUnix` and `ageSecs` say when it was measured, and `probeTimeoutMs` \
bounds each chain's read. Rate limited per IP like the other on-chain reads (429 past the burst). **No secrets**: no RPC URL, key, signer \
address or balance appears in the body.

Overall `status` is `down` (HTTP 503) when any MAINNET chain is down, `degraded` when anything \
else is short of green (the sanctions list included) or nothing was probed, `ok` otherwise. With \
`?network=` the status and the code are that chain's alone.

Tunables: `HEALTH_READY_TTL_SECS` (5-3600, default 60), `HEALTH_READY_PROBE_TIMEOUT_MS` \
(250-30000, default 5000), `HEALTH_READY_MIN_SETTLES` (1-100000, default 10), \
`HEALTH_READY_WARN_SETTLES` (the ceiling, default 100, never below the minimum), \
`HEALTH_READY_WARN_SETTLES_FLOOR` (default 20, between the minimum and the ceiling), and \
`HEALTH_READY_WARN_SETTLES_<NETWORK>` (one chain's warning instead of the rule's: the v1 name in \
upper case with `-` as `_`, e.g. `HEALTH_READY_WARN_SETTLES_ETHEREUM`; raised to the minimum when \
below it), and `HEALTH_READY_SANCTIONS_MAX_AGE_DAYS` (1-365, default 7). An out-of-range value \
logs a warning and keeps the default.",
    params(
        ("network" = Option<String>, Query, description = "Scope to one chain: `base` or `eip155:8453`")
    ),
    responses(
        (status = 200, description = "`ok` or `degraded`", body = Object,
            example = json!({
                "status": "ok",
                "checkedAtUnix": 1789416000,
                "ageSecs": 12,
                "ttlSecs": 60,
                "probeTimeoutMs": 5000,
                "thresholds": {
                    "minSettles": 10, "warnSettles": 100, "warnSettlesFloor": 20, "warnBudgetUsd": 20,
                    "warnPricesAsOf": "2026-09-27", "warnOverrides": {}, "settleGasBudget": 130000
                },
                "summary": { "ok": 2, "degraded": 0, "down": 0 },
                "networks": [{
                    "network": "base", "caip2": "eip155:8453", "mainnet": true, "status": "ok", "rpc": "ok",
                    "warnSettles": 100,
                    "signers": [{ "index": 0, "status": "ok", "gasOk": true, "settlesRemaining": 380 }]
                }, {
                    "network": "ethereum", "caip2": "eip155:1", "mainnet": true, "status": "ok", "rpc": "ok",
                    "warnSettles": 20,
                    "signers": [{ "index": 0, "status": "ok", "gasOk": true, "settlesRemaining": 24 }]
                }],
                "unchecked": ["solana"],
                "sanctionsList": {
                    "list": "OFAC_SDN", "status": "ok", "generatedAtUnix": 1789329600,
                    "ageDays": 1, "maxAgeDays": 7, "records": 1035
                }
            })
        ),
        (status = 503, description = "`down`: a mainnet (or the chain named in `?network=`) cannot settle; or `probe_failed` if the refresh task died without an answer", body = Object,
            example = json!({
                "status": "down",
                "networks": [{
                    "network": "base", "caip2": "eip155:8453", "mainnet": true, "status": "down",
                    "reason": "signer_gas_critical", "rpc": "ok", "warnSettles": 100,
                    "signers": [{ "index": 0, "status": "down", "gasOk": false, "settlesRemaining": 0 }]
                }]
            })
        ),
        (status = 400, description = "`unknown_network`"),
        (status = 429, description = "Rate limited: same per-IP governor as the other on-chain reads"),
        (status = 404, description = "`network_not_probed`: the chain is not configured, or is neither EVM nor native Hedera")
    )
)]
async fn path_health_ready() {}

#[utoipa::path(
    get,
    path = "/config",
    tag = "Health",
    summary = "The rate policy in force",
    description = "What this task enforces, as it was configured at startup: every per-IP \
budget (`rateLimits.budgets`: its routes, the period of one token, the burst, the defaults and \
the two variables that override them; `name` is the one its `RateLimit-Policy` header carries, and \
the same budgets are `rate_limits` of `/.well-known/uvd-stack.json`), the stack identities that skip \
those budgets (by service \
name, with how many credentials each holds -- never a key or a digest), the IP allowlist that skips \
them too (`ipAllowlist`: how many entries are in force and how its last read went -- `ok`, \
`unreadable`, `missing`, `failing`, `stale` or `never` -- as it stands at this request; never an \
address), admission (the per-address \
ceiling behind `429 too_many_concurrent_requests`, the body deadline behind `408 request_timeout`, \
the task's ceiling behind `503 overloaded`), the ERC-8004 daily write limit per network, and the \
gas ceiling of every EVM transaction the facilitator pays for, per network and per call \
(`evmGasCeilings`: an estimate above it is refused before anything is sent, `400 gas_over_limit`).

**What skips what.** A request carrying a recognized `X-UVD-Stack-Key` is not charged to its \
address by any budget nor by the per-address ceiling, and is answered with \
`x-ratelimit-exempt: <service>` and no `RateLimit-Policy` or `RateLimit`; an absent, malformed, \
unknown or revoked key is charged like any \
other caller. A request whose client address (the last `X-Forwarded-For` entry, the one the load \
balancer appends) is on the IP allowlist skips the same, answered with `x-ratelimit-exempt: \
ip-allowlist`. Neither the body deadline, nor the task's ceiling of concurrent requests (`503`, every \
caller), nor the daily write limit (`429 erc8004_daily_write_limit`, how many writes the \
facilitator pays gas for), nor the gas ceiling of each write's transactions where a network has one \
(`400 erc8004_gas_over_limit`) is skipped.

Rate limited per IP like the other cheap reads.",
    responses(
        (status = 200, description = "The effective policy", body = Object,
            example = json!({
                "rateLimits": {
                    "keyedOn": "client IP: the last X-Forwarded-For entry, else the TCP peer",
                    "refusal": { "status": 429, "code": "rate_limited" },
                    "budgets": [{
                        "name": "verify-settle",
                        "routes": "/verify, /settle, /receipts/*, /.well-known/receipt-keys.json, POST /mcp",
                        "periodMs": 2000, "burst": 30,
                        "default": { "periodMs": 2000, "burst": 30 },
                        "env": ["VERIFY_SETTLE_RATE_PER_MS", "VERIFY_SETTLE_RATE_BURST"]
                    }]
                },
                "stackIdentities": {
                    "header": "X-UVD-Stack-Key", "active": 1,
                    "services": [
                        { "name": "execution-market", "active": true, "credentials": 1 },
                        { "name": "karmakadabra", "active": false, "credentials": 0 }
                    ],
                    "exemptFrom": ["every budget under rateLimits", "overload.perClient"],
                    "notExemptFrom": ["overload (the global ceiling)", "overload.bodyDeadlineMs", "erc8004DailyWriteCap", "the RPC provider throttle"],
                    "requiredBy": ["POST /feedback", "POST /feedback/response"]
                },
                "ipAllowlist": {
                    "enabled": true, "entries": 1, "lastRead": "ok",
                    "refreshSecs": 300, "exemptHeader": "x-ratelimit-exempt: ip-allowlist",
                    "exemptFrom": ["every budget under rateLimits", "overload.perClient"],
                    "notExemptFrom": ["overload (the global ceiling)", "overload.bodyDeadlineMs", "erc8004DailyWriteCap", "the RPC provider throttle"]
                },
                "overload": {
                    "maxInflightRequests": 512, "env": "MAX_INFLIGHT_REQUESTS",
                    "refusal": { "status": 503, "code": "overloaded", "retryAfterSecs": 1 },
                    "slotTakenAfterTheBody": true,
                    "neverShed": ["/health"],
                    "perClient": {
                        "maxInflightRequests": 32, "env": "MAX_INFLIGHT_PER_CLIENT",
                        "refusal": { "status": 429, "code": "too_many_concurrent_requests", "retryAfterSecs": 1 }
                    },
                    "bodyDeadlineMs": 5000, "bodyDeadlineEnv": "REQUEST_BODY_DEADLINE_MS",
                    "bodyRefusal": { "status": 408, "code": "request_timeout" }
                },
                "erc8004DailyWriteCap": {
                    "mounted": true, "defaultPerNetwork": 1000,
                    "perNetwork": { "ethereum": 100, "solana": 150 },
                    "maxGasPerWrite": {
                        "perNetwork": { "robinhood": 1000000, "robinhood-testnet": 1000000 },
                        "otherNetworks": "no ERC-8004 ceiling; each write is still held to its call's ceiling in evmGasCeilings",
                        "env": "ERC8004_MAX_GAS_<NETWORK>",
                        "refusal": { "status": 400, "errorCode": "erc8004_gas_over_limit" }
                    }
                },
                "evmGasCeilings": {
                    "perNetwork": {
                        "base": {
                            "exact": 500000, "exact-deploy": 1000000, "upto": 500000,
                            "operator": 800000, "erc8004-relay": 1000000,
                            "erc8004-register": 1000000, "erc8004-transfer": 300000, "erc8004-write": 1000000
                        }
                    },
                    "env": "EVM_MAX_GAS_<CALL>_<NETWORK>",
                    "refusal": { "status": 400, "error": "gas_over_limit", "erc8004ErrorCode": "erc8004_gas_over_limit" },
                    "withoutAnEstimate": "sent with the ceiling as its gas limit"
                }
            })
        ),
        (status = 429, description = "Rate limited: same per-IP governor as the other cheap reads")
    )
)]
async fn path_config() {}

// ============================================================================
// Agentic Discovery Surfaces
//
// The static documents an agent or a scanner fetches BEFORE it knows how to
// call anything. Served by `handlers::agentic_routes()`; documented here because
// a route that is not in this file is invisible in /docs and to every client
// generated from the spec.
// ============================================================================

#[utoipa::path(
    get,
    path = "/llms.txt",
    tag = "Agentic",
    summary = "llms.txt site map for LLMs",
    description = "The llmstxt.org map of this service: what it is, what it costs (nothing), which networks and schemes it settles, and where every other machine-readable document lives.",
    responses(
        (status = 200, description = "Plain-text map", content_type = "text/plain", body = String)
    )
)]
async fn path_llms_txt() {}

#[utoipa::path(
    get,
    path = "/llms-full.txt",
    tag = "Agentic",
    summary = "llms.txt, index.md, skill.md and auth.md in one file",
    description = "The whole agent-facing documentation set concatenated, for pasting into one context window. Generated by `scripts/build_llms_full.sh`; a test fails the build when it drifts from its sources.",
    responses(
        (status = 200, description = "Plain-text bundle", content_type = "text/plain", body = String)
    )
)]
async fn path_llms_full_txt() {}

#[utoipa::path(
    get,
    path = "/robots.txt",
    tag = "Agentic",
    summary = "Crawler policy",
    description = "RFC 9309 policy with every AI crawler allowed explicitly, Content-Signal set to yes on all three signals, and no Disallow: this service is public payment infrastructure with no paid routes to hide.",
    responses(
        (status = 200, description = "Crawler policy", content_type = "text/plain", body = String)
    )
)]
async fn path_robots_txt() {}

#[utoipa::path(
    get,
    path = "/sitemap.xml",
    tag = "Agentic",
    summary = "Sitemap",
    description = "The pages a reader can land on: the HTML pages and the agent-facing Markdown documents.",
    responses(
        (status = 200, description = "Sitemap", content_type = "application/xml", body = String)
    )
)]
async fn path_sitemap_xml() {}

#[utoipa::path(
    get,
    path = "/index.md",
    tag = "Agentic",
    summary = "Landing page in Markdown",
    description = "The landing page as text, for an agent that would rather not render a 240 KB HTML monolith to learn what this service is.",
    responses(
        (status = 200, description = "Markdown overview", content_type = "text/markdown", body = String)
    )
)]
async fn path_index_md() {}

#[utoipa::path(
    get,
    path = "/skill.md",
    tag = "Agentic",
    summary = "Agent operating manual",
    description = "How to call verify and settle: the request and response shapes, the five schemes, the per-chain EIP-712 domain-name trap, and which failures mean retry rather than stop.",
    responses(
        (status = 200, description = "Markdown manual", content_type = "text/markdown", body = String)
    )
)]
async fn path_skill_md() {}

#[utoipa::path(
    get,
    path = "/auth.md",
    tag = "Agentic",
    summary = "Authentication guide",
    description = "How to authenticate against this facilitator, which is: you do not. No accounts, no API keys, no OAuth. Documents the per-IP rate limits and the operator-only admin routes instead.",
    responses(
        (status = 200, description = "Markdown auth guide", content_type = "text/markdown", body = String)
    )
)]
async fn path_auth_md() {}

#[utoipa::path(
    get,
    path = "/workflows.json",
    tag = "Agentic",
    summary = "Workflow manifest",
    description = "The four state machines this facilitator drives (one-shot payment, two-phase escrow, asynchronous ERC-8004 registration, feedback prepare/submit), with the operation that triggers each transition.",
    responses(
        (status = 200, description = "Workflow manifest", body = Object)
    )
)]
async fn path_workflows_json() {}

#[utoipa::path(
    get,
    path = "/openapi.json",
    tag = "Agentic",
    summary = "This document",
    description = "The OpenAPI specification, at the root path scanners and RFC 9727 catalogs look for. Identical to `/api-docs/openapi.json`, which is where Swagger UI reads it.",
    responses(
        (status = 200, description = "OpenAPI 3.1 document", body = Object),
        (status = 500, description = "The document could not be serialised", body = Object)
    )
)]
async fn path_openapi_json() {}

#[utoipa::path(
    get,
    path = "/.well-known/ard.json",
    tag = "Agentic",
    summary = "Agentic Resource Discovery catalog",
    description = "The ARD v0.91 catalog (<https://agenticresourcediscovery.org/spec>): one document naming every agentic resource this host offers -- the MCP server card, the A2A card, the skill, the OpenAPI and the llms.txt index. Each entry carries a domain-anchored `urn:air:` identifier, a media type, a `url`, and the representative queries a registry indexes on. The predecessor path `/.well-known/ai-catalog.json` is not served: the spec makes consulting it optional for consumers and tells publishers to move here.",
    responses(
        (status = 200, description = "ARD manifest: an object with an `entries` array", body = Object)
    )
)]
async fn path_ard_json() {}

#[utoipa::path(
    get,
    path = "/.well-known/agent-card.json",
    tag = "Agentic",
    summary = "A2A agent card",
    description = "The agent-to-agent card: identity, transport, capabilities and skills (verify, settle, supported, accepts).",
    responses(
        (status = 200, description = "A2A agent card", body = Object)
    )
)]
async fn path_agent_card() {}

#[utoipa::path(
    get,
    path = "/.well-known/agent.json",
    tag = "Agentic",
    summary = "A2A agent card (legacy path)",
    description = "Byte-identical to `/.well-known/agent-card.json`. Several clients still look here first, and two cards that could disagree is worse than one served twice.",
    responses(
        (status = 200, description = "A2A agent card", body = Object)
    )
)]
async fn path_agent_json_legacy() {}

#[utoipa::path(
    get,
    path = "/.well-known/x402",
    tag = "Agentic",
    summary = "x402 discovery document",
    description = "Declares `role: \"facilitator\"`, the verify/settle/supported endpoints, the five schemes and the networks. `paidRoutes` is empty because this service charges nothing and none of its routes answer 402. Token contract addresses are deliberately absent so the document cannot drift from the code; read them from `POST /accepts`.",
    responses(
        (status = 200, description = "x402 discovery document", body = Object)
    )
)]
async fn path_x402_discovery() {}

#[utoipa::path(
    get,
    path = "/.well-known/api-catalog",
    tag = "Agentic",
    summary = "API catalog (RFC 9727)",
    description = "The linkset: service-desc to the OpenAPI document, service-doc to the Swagger UI, service-meta to the agent manual, status to the health endpoint.",
    responses(
        (status = 200, description = "RFC 9727 linkset", content_type = "application/linkset+json", body = Object)
    )
)]
async fn path_api_catalog() {}

#[utoipa::path(
    get,
    path = "/.well-known/oauth-protected-resource",
    tag = "Agentic",
    summary = "Protected resource metadata (RFC 9728)",
    description = "Published with an empty `authorization_servers` on purpose: it exists so an OAuth-capable agent can discover in one GET that this resource is NOT OAuth-protected, instead of trying and failing.",
    responses(
        (status = 200, description = "RFC 9728 metadata", body = Object)
    )
)]
async fn path_oauth_protected_resource() {}

#[utoipa::path(
    get,
    path = "/.well-known/agent-skills/index.json",
    tag = "Agentic",
    summary = "Agent skills index",
    description = "One entry, pointing at `/skill.md` with its real sha256 digest. A test fails the build if the digest stops matching the file.",
    responses(
        (status = 200, description = "Skills index", body = Object)
    )
)]
async fn path_agent_skills_index() {}

#[utoipa::path(
    get,
    path = "/.well-known/mcp/server-card.json",
    tag = "Agentic",
    summary = "MCP server card",
    description = "Where the MCP server lives and what it can do: `transport.endpoint` is `POST /mcp`, and the `tools` array names every tool `tools/list` returns. `serverInfo.version` is stamped at runtime from the running release, so it cannot go stale.",
    responses(
        (status = 200, description = "MCP server card", body = Object)
    )
)]
async fn path_mcp_server_card() {}

#[utoipa::path(
    get,
    path = "/.well-known/uvd-stack.json",
    tag = "Agentic",
    summary = "Stack interop manifest (uvd.stack/1)",
    description = "Who this service is (`app: \"facilitator\"`, the running `version` and `git_sha`), its two doors (`endpoints.api` and `endpoints.mcp`, both `auth: [\"none\"]`), that it charges nothing (`payments.charges: false`), where liveness (`/health`) and readiness (`/health/ready`) answer, links to the other agent documents, and `rate_limits`: every per-IP limit the router mounts, as `limit` requests per `window_s` seconds on the door it guards. Generated at runtime from the mounted limiters and the build, never written by hand, so it cannot disagree with the `RateLimit-Policy` header those same limiters send. The format is the `uvd.stack/1` manifest of the Ultravioleta DAO stack's interop specification.",
    responses(
        (status = 200, description = "uvd.stack/1 manifest", body = Object)
    )
)]
async fn path_uvd_stack() {}

#[utoipa::path(
    post,
    path = "/mcp",
    tag = "MCP",
    summary = "MCP endpoint (JSON-RPC 2.0 over Streamable HTTP)",
    description = r#"
The facilitator as an MCP server. Stateless Streamable HTTP: every request is a
JSON-RPC 2.0 document, there is no session id, and `GET /mcp` answers 405 because
there is no server-initiated stream to open.

**Tools** (each one is dispatched through the REST handler it names, so an MCP call
and the HTTP call it stands for cannot answer differently):

| Tool | Is | Moves money |
|---|---|---|
| `x402_supported` | `GET /supported` | no |
| `x402_accepts` | `POST /accepts` | no |
| `x402_verify` | `POST /verify` | no |
| `x402_settle` | `POST /settle` | yes, irreversibly |
| `x402_networks` | `GET /networks.json` | no |
| `x402_chain_health` | `GET /health/ready` | no |
| `x402_escrow_onchain_state` | `POST /escrow/state` | no |
| `x402_durable_evidence` | `GET /dx402/evidence/{paymentId}` or `/dx402/receipt/{paymentId}` | no |

A tool's `arguments` are the JSON body of the request it stands for (for the GET
reads, its path and query, percent-encoded); its result is that request's response
body verbatim in one text content block. A non-2xx answer comes back as
`isError: true` carrying the facilitator's own message, not as a JSON-RPC error --
except a `GET /health/ready` reading of a chain that is down, which is
`x402_chain_health`'s result. The reads (`x402_supported` and the last four) move
and sign nothing and also answer in `structuredContent`.

The body is the only channel: a tool call cannot set headers. The one exception is
`x402_settle`, which takes an optional `idempotencyKey` argument that is lifted out
of the body and sent as the `Idempotency-Key` header, so an MCP client can ask for
exactly-once the same way an HTTP client does. The v2 `PAYMENT-SIGNATURE` header
transport has no equivalent here; send the payload in the body.

**`Accept` must name BOTH `application/json` and `text/event-stream`.** The MCP
Streamable HTTP transport requires it and answers `406` otherwise, even though this
server is stateless and always replies with JSON. Use
`accept: application/json, text/event-stream`.

**Authentication:** none, same as every other route (`/auth.md`).
**Rate limit:** shared with `POST /verify` and `POST /settle` -- one per-IP bucket,
not two.

Handshake (note the two Accept types):

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{
  "protocolVersion":"2025-06-18","capabilities":{},
  "clientInfo":{"name":"my-agent","version":"1.0"}}}
```

Tool call:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
  "name":"x402_supported","arguments":{}}}
```
"#,
    request_body(content = Object, description = "A JSON-RPC 2.0 request: initialize, tools/list, tools/call, ping"),
    responses(
        (status = 200, description = "JSON-RPC 2.0 response", body = Object,
            example = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "x402-facilitator", "version": "0.0.0" }
                }
            })
        ),
        (status = 400, description = "Not a JSON-RPC document", body = Object),
        (status = 403, description = "Host header not on the MCP allowlist (MCP_ALLOWED_HOSTS)", body = Object),
        (status = 406, description = "Accept did not name both application/json and text/event-stream", body = Object,
            example = json!({
                "error": "Not Acceptable",
                "status": 406,
                "hint": "Accept must name BOTH application/json and text/event-stream, e.g. `accept: application/json, text/event-stream`."
            })
        ),
        (status = 415, description = "Content-Type is not application/json", body = Object),
        (status = 429, description = "Per-IP rate limit, shared with /verify and /settle", body = Object)
    )
)]
async fn path_mcp_post() {}

#[utoipa::path(
    get,
    path = "/mcp",
    tag = "MCP",
    summary = "No SSE stream here",
    description = "Always 405 with `Allow: POST`. This MCP server is stateless, so there is no server-initiated event stream to subscribe to. The body is JSON, not text, so a scanner grading content types does not read it as a broken surface.",
    responses(
        (status = 405, description = "Use POST", body = Object,
            example = json!({
                "error": "GET is not supported on /mcp",
                "transport": "streamable-http",
                "method": "POST"
            })
        )
    )
)]
async fn path_mcp_get() {}

/// Create the Swagger UI router.
///
/// The OpenAPI version is patched at runtime from the `FACILITATOR_VERSION` env (see `src/version.rs`),
/// so it always stays in sync without manual updates.
pub fn swagger_routes() -> Router {
    let mut api_doc = ApiDoc::openapi();
    api_doc.info.version = crate::version::facilitator_version().to_string();
    crate::receipts::document_api(&mut api_doc);
    gate_zama_prose(&mut api_doc);

    // `/openapi.json` is an ALIAS for the document Swagger UI already serves at
    // `/api-docs/openapi.json`. Two reasons it exists, and neither is cosmetic:
    //
    //   1. Every agentic scanner and every RFC 9727 catalog looks for the spec
    //      at the well-known root path. Served only under `/api-docs/`, a
    //      complete OpenAPI document is invisible to all of them.
    //   2. `.well-known/api-catalog` declares `service-desc` -> `/openapi.json`.
    //      A catalog that points at a 404 is worse than no catalog.
    //
    // Serialised ONCE here rather than per request: the document is large and
    // does not change while the process runs. `Bytes` so the per-request clone is
    // a refcount bump and not a copy of the whole spec. If serialisation ever
    // failed the route answers 500 rather than a truncated body -- a half-spec is
    // harder to debug than an honest error.
    let spec_json: Option<Bytes> = match serde_json::to_string(&api_doc) {
        Ok(body) => Some(Bytes::from(body)),
        Err(e) => {
            tracing::error!(error = %e, "failed to serialise the OpenAPI document");
            None
        }
    };

    Router::new()
        .route(
            "/openapi.json",
            get(move || {
                let spec = spec_json.clone();
                async move {
                    match spec {
                        Some(body) => (
                            StatusCode::OK,
                            [("content-type", "application/json; charset=utf-8")],
                            body,
                        )
                            .into_response(),
                        None => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            [("content-type", "application/json; charset=utf-8")],
                            Bytes::from_static(b"{\"error\":\"openapi document unavailable\"}"),
                        )
                            .into_response(),
                    }
                }
            }),
        )
        .merge(SwaggerUi::new("/docs").url("/api-docs/openapi.json", api_doc))
}

/// While `ENABLE_ZAMA` is off, take `fhe-transfer` out of the prose of every
/// operation -- the `/supported` scheme list, the `/settle` failure notes, the
/// `/discovery` scheme vocabulary -- through the same cuts as every other
/// surface ([`crate::zama::text`]). On, the document is left exactly as built.
///
/// Every operation means every slot a path item has: the eight HTTP methods,
/// and the OpenAPI 3.2 `query` and `additionalOperations` slots utoipa 6 added.
/// Neither carries an operation today; a cut that skipped them would let the
/// first one documented there through ungated.
fn gate_zama_prose(doc: &mut utoipa::openapi::OpenApi) {
    if crate::zama::is_enabled() {
        return;
    }
    for item in doc.paths.paths.values_mut() {
        let operations = [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.options,
            &mut item.head,
            &mut item.patch,
            &mut item.trace,
            &mut item.query,
        ];
        let additional = item.additional_operations.values_mut();
        for operation in operations.into_iter().flatten().chain(additional) {
            for prose in [&mut operation.summary, &mut operation.description]
                .into_iter()
                .flatten()
            {
                let gated = match crate::zama::text(prose) {
                    std::borrow::Cow::Owned(gated) => Some(gated),
                    std::borrow::Cow::Borrowed(_) => None,
                };
                if let Some(gated) = gated {
                    *prose = gated;
                }
            }
        }
    }
}

/// Pull the first fenced ```json block that follows `heading` out of a Markdown
/// document.
///
/// Used by the tests below to parse the examples we PUBLISH rather than a copy
/// of them kept next to the assertion. A test written against its own copy is
/// the failure this whole change is about: the published example was wrong for
/// months while everything around it was green.
#[cfg(test)]
pub(crate) fn json_block_after(markdown: &str, heading: &str) -> String {
    let after = markdown
        .split_once(heading)
        .unwrap_or_else(|| panic!("no heading `{heading}` in the document"))
        .1;
    let body = after
        .split_once("```json")
        .unwrap_or_else(|| panic!("no json block after `{heading}`"))
        .1;
    body.split_once("```")
        .expect("unterminated json block")
        .0
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `POST /verify` example in `/docs` is a body `/verify` accepts.
    ///
    /// It was not. The published example put `scheme`/`network`/`asset` inside
    /// `payload`, wrote `amount` for `value`, omitted the `authorization`
    /// wrapper and four required `paymentRequirements` fields, and passed the
    /// timestamps as numbers where `UnixTimestamp` only deserialises strings.
    /// Every one of those alone produces `400 data did not match any variant of
    /// untagged enum VerifyRequestEnvelope` -- the error whose `hint` sends the
    /// integrator back to this same document.
    ///
    /// Parsed out of `ApiDoc::openapi()` and not out of the source literal, so
    /// what is asserted is the artifact a client actually reads.
    #[test]
    fn the_documented_verify_example_is_a_body_verify_accepts() {
        let spec = ApiDoc::openapi();
        let description = spec.paths.paths["/verify"]
            .post
            .as_ref()
            .expect("POST /verify must be documented")
            .description
            .as_deref()
            .expect("POST /verify must carry a description");

        let example = json_block_after(description, "**Request body:**");
        let parsed: Result<crate::types_v2::VerifyRequestEnvelope, _> =
            serde_json::from_str(&example);
        assert!(
            parsed.is_ok(),
            "the /verify example published in /docs does not deserialise: {}",
            parsed.unwrap_err()
        );
    }

    /// `/docs` and `/skill.md` publish the SAME body, byte for byte after JSON
    /// normalisation.
    ///
    /// Two hand-maintained copies of one contract drift, and the cheaper half
    /// of that drift is the half nobody notices: an agent reads one, an
    /// integrator reads the other, and only one of them works.
    #[test]
    fn the_two_published_verify_examples_are_the_same_body() {
        let spec = ApiDoc::openapi();
        let from_docs: serde_json::Value = serde_json::from_str(&json_block_after(
            spec.paths.paths["/verify"]
                .post
                .as_ref()
                .unwrap()
                .description
                .as_deref()
                .unwrap(),
            "**Request body:**",
        ))
        .expect("the /docs example must be JSON");

        let from_skill: serde_json::Value = serde_json::from_str(&json_block_after(
            include_str!("../static/skill.md"),
            "## 3. `POST /verify`",
        ))
        .expect("the skill.md example must be JSON");

        assert_eq!(
            from_docs, from_skill,
            "the /verify example in src/openapi.rs and the one in \
             static/skill.md have drifted apart"
        );
    }

    /// The `extensions.bazaar` the register example publishes is one this
    /// build reads as a declared input: the listing reports `hasInputSchema`
    /// and is probed with the method the example declares. Docs that showed a
    /// shape the code ignores would teach sellers to declare nothing.
    #[test]
    fn the_register_example_declares_an_input_this_build_reads() {
        let spec = ApiDoc::openapi();
        let example: serde_json::Value = serde_json::from_str(&json_block_after(
            spec.paths.paths["/discovery/register"]
                .post
                .as_ref()
                .unwrap()
                .description
                .as_deref()
                .unwrap(),
            "**Request body:**",
        ))
        .expect("the /docs register example must be JSON");
        let extensions = example.get("extensions").cloned();
        assert_eq!(
            crate::discovery_health::declared_request(extensions.as_ref()),
            crate::discovery_health::ProbeRequest::Declared {
                method: crate::discovery_health::ProbeMethod::Post,
                example: Some(r#"{"symbol":"AAPL"}"#.to_string()),
            }
        );
        let mut resource = crate::types_v2::DiscoveryResource::new(
            url::Url::parse("https://api.example.com/paid").unwrap(),
            "http".to_string(),
            String::new(),
            Vec::new(),
        );
        resource.extensions = crate::discovery_price::sanitize_extensions(extensions);
        assert!(resource.has_input_schema());
    }

    /// `/docs` and `/skill.md` publish the same **v2** body too.
    ///
    /// The v1 pair already had this guard. The v2 example is newer and has the
    /// same failure mode -- two hand-maintained copies of one contract, and the
    /// half that drifts is the half nobody reads.
    #[test]
    fn the_two_published_v2_examples_are_the_same_body() {
        let spec = ApiDoc::openapi();
        let from_docs: serde_json::Value = serde_json::from_str(&json_block_after(
            spec.paths.paths["/verify"]
                .post
                .as_ref()
                .unwrap()
                .description
                .as_deref()
                .unwrap(),
            "**The x402 v2 request body:**",
        ))
        .expect("the /docs v2 example must be JSON");

        let from_skill: serde_json::Value = serde_json::from_str(&json_block_after(
            include_str!("../static/skill.md"),
            "### The same payment in the x402 v2 shape",
        ))
        .expect("the skill.md v2 example must be JSON");

        assert_eq!(
            from_docs, from_skill,
            "the v2 /verify example in src/openapi.rs and the one in \
             static/skill.md have drifted apart"
        );

        // And it is a body the parser accepts -- the same binding the v1
        // example carries. A matching pair of wrong examples is still wrong.
        let parsed: Result<crate::types_v2::VerifyRequestEnvelope, _> =
            serde_json::from_value(from_docs);
        assert!(
            parsed.is_ok(),
            "the v2 example published in /docs does not deserialise: {}",
            parsed.unwrap_err()
        );
    }

    /// Every DX402 route the router serves must appear in the spec.
    ///
    /// CLAUDE.md says every new endpoint needs `src/openapi.rs` edited, and a
    /// rule that only lives in prose gets skipped. A `utoipa::path` that is
    /// written but never added to the `paths(...)` list compiles, runs, and is
    /// simply absent from `/api-docs/openapi.json` -- there is nothing to
    /// notice, which is why this is a test and not a convention.
    ///
    /// Listed literally rather than derived from `dx402_routes()`: axum's
    /// `Router` does not expose its own paths, so the honest options are a
    /// hand-kept list that fails loudly or no check at all.
    #[test]
    fn every_dx402_route_is_documented() {
        let spec = ApiDoc::openapi();
        for route in [
            "/dx402/anchor",
            "/dx402/evidence/{paymentId}",
            "/dx402/receipt/{paymentId}",
            "/dx402/blob/{paymentId}",
            "/dx402/stats",
            "/dx402/recover",
            "/dx402/repair/{paymentId}",
        ] {
            assert!(
                spec.paths.paths.contains_key(route),
                "{route} is served but missing from the OpenAPI spec, so it is \
                 invisible in /docs and to every client generated from it"
            );
        }
    }

    /// `/networks.json` is in the spec, next to the `/supported` it is built from.
    #[test]
    fn the_networks_document_is_documented() {
        let spec = ApiDoc::openapi();
        let get = spec.paths.paths["/networks.json"]
            .get
            .as_ref()
            .expect("/networks.json is served but missing from the OpenAPI spec");
        let description = get.description.as_deref().unwrap_or_default();
        assert!(description.contains("`/supported`"), "{description}");
    }

    /// The version in the spec is the release, resolved at runtime.
    ///
    /// The `#[openapi(version = ...)]` attribute is a placeholder that
    /// `swagger_routes` overwrites; asserting they differ would pin the
    /// placeholder, so assert the override instead.
    #[test]
    fn the_spec_reports_the_running_release() {
        let mut spec = ApiDoc::openapi();
        spec.info.version = crate::version::facilitator_version().to_string();
        assert_eq!(spec.info.version, crate::version::facilitator_version());
        assert!(!spec.info.version.is_empty());
    }

    /// `/openapi.json` serves the spec, as JSON, at the path scanners look at.
    ///
    /// The document already existed at `/api-docs/openapi.json`, which is where
    /// Swagger UI wants it and nowhere an agentic scanner or an RFC 9727 catalog
    /// looks. `.well-known/api-catalog` declares `service-desc` -> `/openapi.json`,
    /// so this route is what keeps that declaration from pointing at a 404.
    #[tokio::test]
    async fn the_openapi_document_is_also_served_at_the_root_path() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let response = swagger_routes()
            .oneshot(
                Request::builder()
                    .uri("/openapi.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), 200);
        let ctype = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            ctype.starts_with("application/json"),
            "/openapi.json answered content-type {ctype:?}"
        );

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("must be valid JSON");
        assert!(doc.get("openapi").is_some(), "missing the `openapi` field");
        assert!(doc.get("paths").is_some(), "missing the `paths` field");
        assert_eq!(
            doc["info"]["version"],
            crate::version::facilitator_version()
        );
    }

    /// `/docs` serves Swagger UI, and that Swagger UI loads this document.
    ///
    /// utoipa-swagger-ui embeds a Swagger UI release at build time and writes
    /// its configuration into that release's `swagger-initializer.js` by a
    /// pattern over the file. CI builds against the release the crate names by
    /// default, local builds often against another (`SWAGGER_UI_DOWNLOAD_URL`).
    /// A release whose initializer no longer matched the pattern would still
    /// answer 200 at `/docs` and show the Swagger petstore instead of this API.
    #[tokio::test]
    async fn the_swagger_ui_at_docs_loads_this_document() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        async fn get(path: &str) -> (StatusCode, String, String, String) {
            let response = swagger_routes()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let header = |name: &str| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            };
            let (ctype, location) = (header("content-type"), header("location"));
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&bytes).into_owned();
            (status, ctype, location, body)
        }

        let (status, _, location, _) = get("/docs").await;
        assert!(status.is_redirection(), "/docs answered {status}");
        assert_eq!(location, "/docs/");

        let (status, ctype, _, page) = get("/docs/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            ctype.starts_with("text/html"),
            "/docs/ answered content-type {ctype:?}"
        );
        for asset in [
            "swagger-ui.css",
            "swagger-ui-bundle.js",
            "swagger-ui-standalone-preset.js",
            "swagger-initializer.js",
        ] {
            assert!(page.contains(asset), "/docs/ does not load {asset}");
            let (status, _, _, body) = get(&format!("/docs/{asset}")).await;
            assert_eq!(status, StatusCode::OK, "/docs/{asset}");
            assert!(!body.is_empty(), "/docs/{asset} is empty");
        }

        let (_, _, _, initializer) = get("/docs/swagger-initializer.js").await;
        assert!(
            initializer.contains("\"/api-docs/openapi.json\""),
            "Swagger UI does not load /api-docs/openapi.json: {initializer}"
        );
        assert!(
            !initializer.contains("petstore"),
            "Swagger UI still loads its sample document: {initializer}"
        );
    }

    #[test]
    #[cfg(feature = "hedera")]
    fn documented_native_hedera_request_matches_manual_and_native_wire() {
        let spec = ApiDoc::openapi();
        let description = spec.paths.paths["/verify"].post.as_ref().unwrap()
            .description.as_deref().unwrap();
        let api: serde_json::Value = serde_json::from_str(&json_block_after(
            description, "**Native Hedera v2 request:**")).unwrap();
        let manual: serde_json::Value = serde_json::from_str(&json_block_after(
            include_str!("../static/skill.md"), "**Native Hedera v2 request:**")).unwrap();
        assert_eq!(api, manual);
        let request: crate::types_v2::VerifyRequestEnvelope = serde_json::from_value(api).unwrap();
        assert!(matches!(request, crate::types_v2::VerifyRequestEnvelope::Hedera(_)));
    }

    /// Every agentic-discovery surface the router serves is in the spec.
    ///
    /// Same reasoning as `every_dx402_route_is_documented`: a `utoipa::path`
    /// that is written but never added to `paths(...)` compiles, runs, and is
    /// simply absent from the document. Listed literally because axum's `Router`
    /// will not enumerate its own paths.
    #[test]
    fn every_agentic_surface_is_documented() {
        let spec = ApiDoc::openapi();
        for route in [
            "/llms.txt",
            "/llms-full.txt",
            "/robots.txt",
            "/sitemap.xml",
            "/index.md",
            "/skill.md",
            "/auth.md",
            "/workflows.json",
            "/openapi.json",
            "/.well-known/agent-card.json",
            "/.well-known/agent.json",
            "/.well-known/x402",
            "/.well-known/api-catalog",
            "/.well-known/oauth-protected-resource",
            "/.well-known/agent-skills/index.json",
            "/.well-known/uvd-stack.json",
        ] {
            assert!(
                spec.paths.paths.contains_key(route),
                "{route} is served but missing from the OpenAPI spec, so it is \
                 invisible in /docs and to every client generated from it"
            );
        }
    }

    /// The ERC-8004 prose in `/docs` names every network ERC-8004 is served
    /// on, and states the real counts.
    ///
    /// All of it is typed by hand, and all of it had drifted: the count once
    /// read 18 while the set held 20, and the EVM list stopped at `avalanche`
    /// while `scroll`, `skale-base` and `skale-base-sepolia` were served.
    /// Derived from `supported_networks()`, so a network added there without
    /// touching this prose fails here.
    /// The escrow network list under `GET /supported` is the one the code
    /// serves. It read "9 total" while 11 were served, and named neither
    /// Optimism nor SKALE Base; derived from `ESCROW_NETWORKS`, so a network
    /// added there without touching the prose fails here -- where production
    /// builds the provider that settles it (`exactServed`), which is where
    /// `/supported` announces it. And the description may not deny escrow on
    /// Arc again.
    #[test]
    fn the_escrow_prose_names_every_escrow_network() {
        let catalog = crate::networks_json::CATALOG
            .as_ref()
            .expect("config/supported_tokens.json parses");
        let escrow_networks: Vec<crate::network::Network> =
            crate::payment_operator::addresses::ESCROW_NETWORKS
                .iter()
                .copied()
                .filter(|n| catalog.network(*n).is_some_and(|meta| meta.exact_served))
                .collect();
        let escrow_networks = escrow_networks.as_slice();
        let spec = ApiDoc::openapi();
        let supported = spec.paths.paths["/supported"]
            .get
            .as_ref()
            .unwrap()
            .description
            .as_deref()
            .unwrap();
        let line = supported
            .lines()
            .find(|l| l.starts_with("**Escrow networks ("))
            .expect("the /supported description lists the escrow networks");
        assert!(
            line.starts_with(&format!("**Escrow networks ({}):**", escrow_networks.len())),
            "{line}"
        );
        for network in escrow_networks {
            assert!(
                line.contains(&format!("`{network}`")),
                "`{network}` serves escrow but the /supported prose does not name it"
            );
        }
        assert_eq!(
            line.matches('`').count(),
            2 * escrow_networks.len(),
            "{line}"
        );

        // Until 2.40.0 the Arc paragraph said the Arc additions "do not add
        // escrow". It has to say the opposite now, and the denial must be gone.
        let description = spec.info.description.as_deref().unwrap();
        assert!(description.contains("Arc also serves the x402r `escrow` and `commerce` schemes"));
        assert!(!description.contains("do not add escrow"));
    }

    #[test]
    fn the_erc8004_prose_names_every_supported_network() {
        let spec = ApiDoc::openapi();
        let description = spec
            .info
            .description
            .as_deref()
            .expect("the spec must carry a description");
        let section = description
            .split("## ERC-8004 Reputation")
            .nth(1)
            .and_then(|rest| rest.split("### Endpoints").next())
            .expect("the description must carry the ERC-8004 section");

        let networks = crate::erc8004::supported_networks();
        for network in &networks {
            assert!(
                section.contains(&format!("`{network}`")),
                "`{network}` is served for ERC-8004 but the /docs prose does not name it"
            );
        }

        let total = networks.len();
        let mainnets = networks.iter().filter(|n| n.is_mainnet()).count();
        let summary = format!(
            "**{total} networks** ({mainnets} mainnets + {} testnets)",
            total - mainnets
        );
        assert!(
            section.contains(&summary),
            "the ERC-8004 section must state {summary}"
        );

        // The rest of the description must not deny what this section states.
        // One sentence did until 2.37.0: the Arc/Hedera paragraph listed
        // ERC-8004 among what those additions do not add.
        for sentence in description.split(". ") {
            let denies = ["do not", "does not", "nor ", "not on Arc"]
                .iter()
                .any(|negation| sentence.contains(negation));
            assert!(
                !(denies && sentence.contains("ERC-8004") && sentence.contains("Arc")),
                "the /docs description denies ERC-8004 on Arc: {sentence}"
            );
        }

        // The same total, repeated in the tag and in endpoint descriptions.
        let json = serde_json::to_string(&spec).expect("the spec serialises");
        let stated = " networks (EVM + Solana)";
        let mut seen = 0;
        for (at, _) in json.match_indices(stated) {
            let digits: String = json[..at]
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            assert_eq!(
                digits,
                total.to_string(),
                "/docs states {digits}{stated}, but ERC-8004 is served on {total}"
            );
            seen += 1;
        }
        assert!(seen > 0, "no `N{stated}` left to check; update this test");
    }

    /// The two ERC-8004 read endpoints name every EVM mainnet ERC-8004 is
    /// served on. Typed by hand like the section above, and they had drifted
    /// the same way: until 2.37.0 they stopped at `scroll` while SKALE Base was
    /// served. Derived from `supported_networks()`, so a mainnet added there
    /// without touching these lines fails here.
    #[test]
    fn the_erc8004_read_endpoints_name_every_evm_mainnet() {
        let spec = ApiDoc::openapi();
        for path in [
            "/reputation/{network}/{agent_id}",
            "/identity/{network}/{agent_id}",
        ] {
            let description = spec.paths.paths[path]
                .get
                .as_ref()
                .and_then(|operation| operation.description.as_deref())
                .unwrap_or_else(|| panic!("GET {path} must carry a description"));
            let line = description
                .lines()
                .find(|l| l.starts_with("**EVM networks:**"))
                .unwrap_or_else(|| panic!("GET {path} must list its EVM networks"));
            let named: Vec<&str> = line["**EVM networks:**".len()..]
                .trim()
                .trim_end_matches("+ testnets")
                .split(',')
                .map(str::trim)
                .collect();
            for network in crate::erc8004::supported_networks() {
                if !network.is_mainnet() || crate::erc8004::get_contracts(&network).is_none() {
                    continue;
                }
                let name = network.to_string();
                assert!(
                    named.contains(&name.as_str()),
                    "GET {path} does not name `{name}`, which serves ERC-8004: {line}"
                );
            }
        }
    }

    /// The networks `/docs` and `GET /register` say hold each ERC-8004
    /// transaction to a gas ceiling are exactly the ones with a built-in
    /// ceiling (`erc8004::max_gas`). Typed by hand in three places; a network
    /// added to the table, or dropped from it, without them fails here.
    #[tokio::test]
    async fn the_networks_named_with_a_gas_ceiling_are_the_built_in_ones() {
        use axum::response::IntoResponse;
        let names: Vec<String> = crate::erc8004::max_gas::GasCeilings::from_lookup(|_| None)
            .configured()
            .into_iter()
            .map(|(network, _)| network.to_string())
            .collect();
        assert!(!names.is_empty());
        let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        let listed = match quoted.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => unreachable!(),
        };

        fn strings(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::String(s) => {
                    out.push(s.split_whitespace().collect::<Vec<_>>().join(" "))
                }
                serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
                serde_json::Value::Object(map) => map.values().for_each(|v| strings(v, out)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        strings(
            &serde_json::to_value(ApiDoc::openapi()).unwrap(),
            &mut texts,
        );
        for phrase in [
            format!("On {listed} each transaction those writes send is also held to a gas ceiling"),
            format!("| `erc8004_gas_over_limit` | 400 | {}: ", quoted.join(", ")),
        ] {
            assert!(
                texts.iter().any(|t| t.contains(&phrase)),
                "/docs does not say: {phrase}"
            );
        }

        let response = crate::handlers::get_register_info().await.into_response();
        let info: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let refusals = info["refusals"]["400"].as_str().unwrap_or_default();
        let phrase = format!("erc8004_gas_over_limit ({}: ", names.join(", "));
        assert!(refusals.contains(&phrase), "GET /register: {refusals}");
    }

    /// The relayed-feedback availability list in `/docs` is exactly the set of
    /// networks with a `FeedbackDelegate`, and the `/submit` example authorises
    /// the delegate that network is actually served.
    ///
    /// Both are typed by hand and both had drifted: the list was missing a
    /// network the day its delegate landed, and the example still carried a
    /// base-sepolia delegate two deploys old, which `/submit` refuses with
    /// `relay_authorization_wrong_delegate`.
    #[test]
    fn the_relay_prose_names_exactly_the_networks_with_a_delegate() {
        use crate::network::Network;

        let spec = ApiDoc::openapi();
        let description = |path: &str| {
            spec.paths.paths[path]
                .post
                .as_ref()
                .unwrap_or_else(|| panic!("POST {path} must be documented"))
                .description
                .clone()
                .unwrap_or_else(|| panic!("POST {path} must carry a description"))
        };

        let prepare = description("/feedback/evm/prepare");
        let availability = prepare
            .split_once("**Availability:**")
            .map(|(_, rest)| rest.split("\n\n").next().unwrap_or(rest))
            .expect("the prepare description must state its availability");
        for network in Network::variants() {
            let named = availability.contains(&format!("`{network}`"));
            let served = crate::erc8004::relay::feedback_delegate(network).is_some();
            assert_eq!(
                named, served,
                "`{network}`: relayed feedback served = {served}, named in /docs = {named}"
            );
        }

        let submit = description("/feedback/evm/submit");
        let example: serde_json::Value =
            serde_json::from_str(&json_block_after(&submit, "EIP-7702 `authorization`"))
                .expect("the submit example is JSON");
        let network: Network = serde_json::from_value(example["network"].clone())
            .expect("the submit example names a network");
        let delegate = crate::erc8004::relay::feedback_delegate(&network)
            .unwrap_or_else(|| panic!("the submit example uses {network}, which has no delegate"));
        let documented: alloy::primitives::Address = example["authorization"]["address"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .expect("the submit example carries an authorization address");
        assert_eq!(
            documented, delegate,
            "the /submit example authorises a delegate {network} does not serve"
        );
        let chain_id = crate::chain::evm::EvmChain::try_from(network)
            .expect("the submit example is an EVM network")
            .chain_id;
        assert_eq!(example["authorization"]["chainId"], chain_id);
    }

    /// `/docs` names `fhe-transfer` only while ENABLE_ZAMA is on
    /// ([`crate::zama`]): the `/supported` scheme list, the `/settle` failure
    /// notes and the `/discovery` scheme vocabulary. Off is the default, and
    /// off nothing in the served spec names the scheme or Zama.
    #[test]
    fn the_spec_names_fhe_transfer_only_while_zama_is_on() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let served = |flag| {
            crate::zama::with_flag(flag, || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async {
                        let response = swagger_routes()
                            .oneshot(
                                Request::builder()
                                    .uri("/openapi.json")
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                            .await
                            .unwrap();
                        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                        doc.to_string()
                    })
            })
        };

        let off = served(None).to_ascii_lowercase();
        for name in ["fhe-transfer", "fhe_transfer", "zama"] {
            assert!(
                !off.contains(name),
                "the spec names {name} with ENABLE_ZAMA off"
            );
        }
        assert!(
            off.contains("scheme-not-served"),
            "the discovery reason is documented"
        );

        let on = served(Some("true"));
        for passage in [
            "- `fhe_transfer` - FHE encrypted transfer via Zama",
            "`fhe-transfer` settles on the FHE facilitator's side",
            "`exact | upto | escrow | commerce | fhe-transfer`",
        ] {
            assert!(on.contains(passage), "on, the spec lost {passage:?}");
        }
    }
}
