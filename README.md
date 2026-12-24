# x402-rs

**Gasless multi-chain payment facilitator with ERC-8004 reputation**

```
 _  _  _  _  ___  ____      ____  ____
( \/ )/ )( \(__ \(  _ \ ___(  _ \/ ___)
 )  ( ) __ ( / _/ )   /(___))   /\___ \
(_/\_)\_)(_/(____)(__\_)   (__\_)(____/
```

[![Live](https://img.shields.io/badge/live-facilitator.ultravioletadao.xyz-00d4aa)](https://facilitator.ultravioletadao.xyz)
[![Version](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Ffacilitator.ultravioletadao.xyz%2Fversion&query=%24.version&label=version&color=blue)](https://facilitator.ultravioletadao.xyz/version)
[![Python SDK](https://img.shields.io/pypi/v/uvd-x402-sdk?label=python%20sdk)](https://pypi.org/project/uvd-x402-sdk/)
[![TypeScript SDK](https://img.shields.io/npm/v/uvd-x402-sdk?label=typescript%20sdk)](https://www.npmjs.com/package/uvd-x402-sdk)
[![Swagger](https://img.shields.io/badge/docs-Swagger_UI-85ea2d)](https://facilitator.ultravioletadao.xyz/docs/)
[![Rust](https://img.shields.io/badge/rust-2021-orange)](https://www.rust-lang.org/)

---

## What is this?

A payment settlement service implementing the [HTTP 402](https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/402) protocol. Users sign payment authorizations off-chain, the facilitator submits them on-chain and pays gas fees.

Includes [ERC-8004](https://eips.ethereum.org/EIPS/eip-8004) on-chain reputation for AI agents across 24 networks (14 mainnets + 10 testnets).

**No custody. No trust. Just payments.**

---

## Supported Networks

> **Live availability**: [`/supported`](https://facilitator.ultravioletadao.xyz/supported) is the source of truth, and this README types no network count of its own: a count written here goes stale with the next release. `/supported` names most networks twice, under a v1 name (`base`) and a CAIP-2 id (`eip155:8453`), and one network can carry several schemes, so count v1 names, not identifier strings. Native Hedera has CAIP-2 ids only (`hedera:mainnet`, `hedera:testnet`): add it to either count by hand.
>
> ```bash
> # mainnets with a v1 name, under any scheme (plus hedera:mainnet)
> curl -s https://facilitator.ultravioletadao.xyz/supported | jq -r '[.kinds[].network] | unique | .[]' | grep -v ':' | grep -vcE 'testnet|sepolia|devnet|fuji|amoy'
> # testnets with a v1 name, under any scheme (plus hedera:testnet)
> curl -s https://facilitator.ultravioletadao.xyz/supported | jq -r '[.kinds[].network] | unique | .[]' | grep -v ':' | grep -cE 'testnet|sepolia|devnet|fuji|amoy'
> # the canonical map the landing page is held to: payment, escrow and ERC-8004 networks
> python scripts/verify_landing_canonical.py
> ```
>
> The two tables below were last checked against `/supported` on 2026-11-08, HashKey Chain included ([docs/HASHKEY_CHAIN.md](docs/HASHKEY_CHAIN.md)). That day Ethereum Sepolia was listed under `escrow` and `commerce` only, not `exact`; since 2.60.3 it is not listed at all, because production builds no provider there.

### Arc (independently enabled)

| Network | Chain ID / CAIP-2 | Payment token | Explorer |
|---------|------------------|---------------|----------|
| Arc mainnet | 5042 / `eip155:5042` | USDC/EURC, direct `exact`, EOA | [explorer.arc.io](https://explorer.arc.io) |
| Arc testnet | 5042002 / `eip155:5042002` | USDC/EURC, direct `exact`, EOA | [explorer.testnet.arc.io](https://explorer.testnet.arc.io) |

Arc has separate RPC and deployment switches. A running instance serves a network
only when it appears in [`/supported`](https://facilitator.ultravioletadao.xyz/supported).
Integrators start at [Arc: getting paid in USDC and EURC](docs/networks/arc.md); operators want
[Arc operations, canaries and activation](docs/networks/arc-operations.md).
The Python and TypeScript SDKs (`uvd-x402-sdk`; current versions on the badges above)
include both Arc networks. USDC is also the gas token: native and ERC-20 amounts are
two precisions of the same balance.
Integrators start at [Hedera: getting paid in native USDC](docs/networks/hedera.md);
operators want [native Hedera operations and public receipts](docs/guides/hedera-native.md).
Both network tables include Arc and native Hedera; runtime availability remains `/supported`.

### Arc and Hedera payment identifiers

| Network | Payment identifier | Asset | Facilitator fee payer |
| --- | --- | --- | --- |
| Arc mainnet | `arc` / `eip155:5042` | USDC/EURC (6 decimals) | `0x103040545AC5031A11E8C03dd11324C7333a13C7` |
| Arc testnet | `arc-testnet` / `eip155:5042002` | USDC/EURC (6 decimals) | `0x34033041a5944B8F10f8E4D8496Bfb84f1A293A8` |
| Hedera mainnet | `hedera:mainnet` | USDC `0.0.456858` (6) | `0.0.10868300` |
| Hedera testnet | `hedera:testnet` | USDC `0.0.429274` (6) | `0.0.10576385` |

Discover availability and the current network-specific `extra.feePayer` from
`/supported`. These are facilitator accounts, not merchant destinations. Set
`payTo` to the seller's own account. Arc supports direct EOA `exact` payments in
x402 v1/v2; its ERC-20 USDC address is `0x3600000000000000000000000000000000000000`,
with EIP-712 domain `USDC` / `2`. Its 18-decimal gas view is the same balance;
payment amounts use 6 decimals.

Hedera supports native `CryptoTransfer`, `exact`, **x402 v2 only**. It uses numeric
accounts and native token IDs, not EVM chain IDs 295/296. Buyer and recipient must
be associated with USDC. The sponsor pays HBAR fees without contributing payment
principal. HBAR is used only for network fees; payments accept native USDC only. Neither addition enables
escrow, `upto` or Gateway on that network; ERC-8004 is served on both Arc networks,
not on Hedera. Native Hedera also rejects
durable-evidence and other unsupported extensions.

### Mainnets

| Network | Chain ID | Token | Explorer |
|---------|----------|-------|----------|
| **Arc** | 5042 | USDC, EURC | [explorer.arc.io](https://explorer.arc.io) |
| **Hedera** | `hedera:mainnet` (native) | USDC | [hashscan.io/mainnet](https://hashscan.io/mainnet) |
| **Ethereum** | 1 | USDC | [etherscan.io](https://etherscan.io) |
| **Base** | 8453 | USDC | [basescan.org](https://basescan.org) |
| **Arbitrum** | 42161 | USDC | [arbiscan.io](https://arbiscan.io) |
| **Optimism** | 10 | USDC | [optimistic.etherscan.io](https://optimistic.etherscan.io) |
| **Polygon** | 137 | USDC | [polygonscan.com](https://polygonscan.com) |
| **Avalanche** | 43114 | USDC | [snowtrace.io](https://snowtrace.io) |
| **Celo** | 42220 | USDC, USDT | [celoscan.io](https://celoscan.io) |
| **HyperEVM** | 999 | USDC | [hyperliquid.xyz](https://hyperliquid.xyz) |
| **Unichain** | 130 | USDC | [uniscan.xyz](https://uniscan.xyz) |
| **Monad** | 143 | USDC, AUSD, USDT | [monad.xyz](https://monad.xyz) |
| **BSC** | 56 | AUSD | [bscscan.com](https://bscscan.com) |
| **SKALE Base** | 1187947933 | USDC.e | [skale-base-explorer](https://skale-base-explorer.skalenodes.com) |
| **Scroll** | 534352 | USDC | [scrollscan.com](https://scrollscan.com) |
| **Robinhood Chain** | 4663 | USDG | [robinhoodchain.blockscout.com](https://robinhoodchain.blockscout.com) |
| **HashKey Chain** | 177 | USDC (Bridged USDC) | [hsk.blockscout.com](https://hsk.blockscout.com) |
| **Sui** | - | USDC | [suiscan.xyz](https://suiscan.xyz) |
| **Solana** | - | USDC, AUSD, PYUSD | [solscan.io](https://solscan.io) |
| **Fogo** | - | USDC | [fogoscan.com](https://fogoscan.com) |
| **NEAR** | - | USDC | [nearblocks.io](https://nearblocks.io) |
| **Stellar** | - | USDC | [stellarchain.io](https://stellarchain.io) |
| **Algorand** | - | USDC | [allo.info](https://allo.info) |
| **XRPL** | - | XRP, USDC, RLUSD | [livenet.xrpl.org](https://livenet.xrpl.org) |

### Testnets

| Network | Chain ID | Faucet |
|---------|----------|--------|
| Arc Testnet | 5042002 | [faucet.circle.com](https://faucet.circle.com) |
| Hedera Testnet | `hedera:testnet` (native) | [faucet.circle.com](https://faucet.circle.com) (USDC) |
| Base Sepolia | 84532 | [faucet.circle.com](https://faucet.circle.com) |
| Arbitrum Sepolia | 421614 | [faucet.circle.com](https://faucet.circle.com) |
| Optimism Sepolia | 11155420 | [faucet.circle.com](https://faucet.circle.com) |
| Polygon Amoy | 80002 | [faucet.polygon.technology](https://faucet.polygon.technology) |
| Avalanche Fuji | 43113 | [faucet.avax.network](https://faucet.avax.network) |
| Celo Sepolia | 11142220 (`celo-sepolia`) | [faucet.celo.org](https://faucet.celo.org) |
| HyperEVM Testnet | 998 (`hyperevm-testnet`) | - |
| Unichain Sepolia | 1301 | - |
| SKALE Base Sepolia | 324705682 | [base-sepolia-faucet.skale.space](http://base-sepolia-faucet.skale.space) |
| Solana Devnet | - | [solfaucet.com](https://solfaucet.com) |
| Fogo Testnet | - | [fogoscan.com](https://fogoscan.com/?cluster=testnet) |
| NEAR Testnet | - | [near-faucet.io](https://near-faucet.io) |
| Stellar Testnet | - | [friendbot](https://friendbot.stellar.org) |
| Algorand Testnet | - | [dispenser.testnet.aws.algodev.network](https://dispenser.testnet.aws.algodev.network) |
| Sui Testnet | - | [suifaucet.com](https://suifaucet.com) |
| XRPL Testnet | `xrpl-testnet` / `xrpl:1` | - |
| Robinhood Chain Testnet | 46630 | [faucet.testnet.chain.robinhood.com](https://faucet.testnet.chain.robinhood.com) |
| HashKey Chain Testnet | 133 (`hashkey-testnet`) | [faucet.hsk.xyz](https://faucet.hsk.xyz/faucet) (test HSK) |

### Supported Stablecoins

> **Note**: Use `GET /supported` for payment capabilities on the running facilitator. `python scripts/stablecoin_matrix.py` inventories registered deployments, including assets that a payment provider cannot process.

| Token | Networks |
|-------|----------|
| **USDC** | All payment networks except Robinhood Chain and BSC (BSC USDC lacks ERC-3009) |
| **AUSD** | Ethereum, Polygon, Arbitrum, Avalanche, Monad, BSC, Solana |
| **EURC** | Ethereum, Base, Avalanche, Arc mainnet/testnet |
| **USDT** | Arbitrum, Celo, Optimism, Monad |
| **PYUSD** | Ethereum, Solana (Token-2022) |
| **USDG** | Robinhood Chain (Paxos Global Dollar, EIP-712 domain "Global Dollar" v1) |
| **CAUD** | Polygon (Cloud AUD, 1 CAUD = 1 AUD, 8 decimals; no ERC-3009: Permit2 only, see below) |
| **RLUSD** | XRPL |
| **XRP** | XRPL (native) |

**Exact payment stablecoins:**

| Network | USDC | AUSD | EURC | USDT | PYUSD | CAUD | USDG | RLUSD |
|---------|:----:|:----:|:----:|:----:|:-----:|:----:|:----:|:-----:|
| Ethereum | Y | Y | Y | - | Y | - | - | - |
| Base | Y | - | Y | - | - | - | - | - |
| Arbitrum | Y | Y | - | Y | - | - | - | - |
| Optimism | Y | - | - | Y | - | - | - | - |
| Polygon | Y | Y | - | - | - | Y | - | - |
| Avalanche | Y | Y | Y | - | - | - | - | - |
| Celo | Y | - | - | Y | - | - | - | - |
| BSC | - | Y | - | - | - | - | - | - |
| Monad | Y | Y | - | Y | - | - | - | - |
| HyperEVM | Y | - | - | - | - | - | - | - |
| Unichain | Y | - | - | - | - | - | - | - |
| Scroll | Y | - | - | - | - | - | - | - |
| Robinhood Chain | - | - | - | - | - | - | Y | - |
| HashKey Chain (mainnet + testnet) | Y | - | - | - | - | - | - | - |
| Arc (mainnet + testnet) | Y | - | Y | - | - | - | - | - |
| Hedera (mainnet + testnet) | Y | - | - | - | - | - | - | - |
| SKALE Base | Y | - | - | - | - | - | - | - |
| Solana | Y | Y | - | - | Y | - | - | - |
| Sui | Y | - | - | - | - | - | - | - |
| Fogo | Y | - | - | - | - | - | - | - |
| NEAR | Y | - | - | - | - | - | - | - |
| Stellar | Y | - | - | - | - | - | - | - |
| Algorand | Y | - | - | - | - | - | - | - |
| XRPL | Y | - | - | - | - | - | - | Y |

> **Arc and Hedera note**: both are served on mainnet *and* testnet as of
> 2026-09-17 03:08Z. Each network still has its own independent activation
> switch, so a self-hosted instance may serve neither — `/supported` is what
> decides. Hedera accepts native USDC; HBAR pays sponsor network fees only.
>
> **CAUD note**: CAUD has neither ERC-3009 nor EIP-2612, so it is paid with
> `exact` and `extra.assetTransferMethod: "permit2"` (x402 v2 only): the payer
> approves Permit2 once, signs a `PermitWitnessTransferFrom` with the
> `x402ExactPermit2Proxy` as spender, and the facilitator calls the proxy's
> `settle`, which moves exactly the signed amount to the signed recipient.
> `/supported` lists it with `"assetTransferMethod": "permit2"` on Polygon's
> CAIP-2 entry (`eip155:137`, x402 v2), not on the v1 `polygon` one. `upto`
> takes it on Polygon as well (spender the `x402UptoPermit2Proxy`, the
> witness naming `/supported`'s `facilitatorAddress`), in its 8-decimal
> atomic units.
>
> **XRPL note**: In addition to USDC (issued token), XRPL also supports **RLUSD** (issued token) and **native XRP**. These are not EIP-3009 tokens, so they are not tracked by `scripts/stablecoin_matrix.py` (which only enumerates EIP-3009 stablecoins). See `docs/plans/xrpl-native-x402-integration-plan.md`.

---

## Quick Start

```bash
# Clone
git clone https://github.com/UltravioletaDAO/x402-rs.git
cd x402-rs

# Configure
cp .env.example .env
# Add your private keys (use testnet keys for development)

# Run
cargo run --release --features solana,near,stellar,algorand

# Test
curl http://localhost:8080/health
curl http://localhost:8080/supported | jq '.kinds | length'
# Output is live; aliases and multiple schemes are not distinct networks.
```

### Docker

```bash
docker-compose up -d
curl http://localhost:8080/
```

---

## API

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/` | GET | Landing page |
| `/health` | GET | Health check |
| `/version` | GET | Current version |
| `/supported` | GET | List all networks |
| `/verify` | POST | Verify payment authorization |
| `/settle` | POST | Submit payment on-chain (also the `escrow` / `commerce` schemes) |
| `/blacklist` | GET | OFAC sanctioned addresses |
| `/feedback` | GET/POST | ERC-8004 reputation: GET the schema; POST is for the facilitator's own stack services (raters use `/feedback/{evm,solana}/prepare` + `/submit`) |
| `/identity/:network/:agentId` | GET | Agent identity lookup |
| `/reputation/:network/:agentId` | GET | Agent reputation summary |
| `/discovery/resources` | GET | Browse the curated Bazaar (filter by `q`, `network`, `tier`, `health`, …) |
| `/discovery/stats` | GET | Bazaar totals by source, network, tier and health |
| `/discovery/register` | POST | Register a paid endpoint |
| `/bazaar` | GET | Visual Bazaar explorer (HTML) |
| `/events` | GET | Live traffic stream (SSE), one message per verify/settle |
| `/events/live` | GET | Watch the stream in a browser (HTML) |
| `/stats` | GET | Aggregated metrics (HTML) |
| `/api/stats` | GET | Totals per network and asset (JSON) |
| `/transactions` | GET | Recent recorded operations (JSON) |
| `/docs` | GET | Interactive Swagger UI |

### Live traffic and metrics

Watch payments as they settle:

```bash
curl -N https://facilitator.ultravioletadao.xyz/events
```

Or open **[/events/live](https://facilitator.ultravioletadao.xyz/events/live)** in a
browser. Each message names the network, the endpoint being bought, the seller,
the amount and — on a settle — the transaction hash.

Totals live at **[/stats](https://facilitator.ultravioletadao.xyz/stats)**
(`/api/stats` for JSON).

> **Neither of these is a ledger — the chain is.** The stream is *lossy by
> design*: it will never slow down or fail a payment to keep an observer in
> sync, so an event you were not connected for does not exist anywhere, and
> **absence is not evidence that nothing happened**. The stored records are
> written best-effort *after* settlement, so an outage loses rows without
> affecting payments. Verify anything that matters against the transaction hash.
>
> By default, operations that **error** are published nowhere, so a 100% success
> rate means "no failures were recorded" rather than "no failures occurred".
> Operators can turn that on with `X402_EVENTS_PUBLISH_FAILURES=true`.

### Example: Check supported networks

```bash
curl -s https://facilitator.ultravioletadao.xyz/supported | jq '.kinds[].network'
```

### Example: Settle a payment

```bash
curl -X POST https://facilitator.ultravioletadao.xyz/settle \
  -H "Content-Type: application/json" \
  -d '{"payload": "...", "network": "base"}'
```

---

## The Curated Bazaar

The facilitator runs a **meta-bazaar**: it aggregates discoverable x402 resources
from a dozen external facilitators (Coinbase CDP, PayAI, Thirdweb, QuestFlow,
AnySpend, Heurist, Polymer, Meridian, …) into one catalog at
`GET /discovery/resources`, with a visual explorer at
[`/bazaar`](https://facilitator.ultravioletadao.xyz/bazaar).

Aggregating a firehose means inheriting its junk, so the catalog is **curated**
rather than merely mirrored:

**1. Ingestion filter.** Nothing enters the registry unless it is actually
payable. Rejected at import: non-`http(s)` schemes (the ecosystem is full of
`monopoly://`-style entries), private/metadata/encoded-IP hosts, URLs carrying
userinfo, resources whose `accepts` declares no network or a zero amount, and
oversized fields. Spec-legal `routeTemplate` URLs (`/users/:id`) are kept but
flagged unprobeable. A retention GC applies the same rules to already-stored
entries — the first pass removed ~5,000 junk listings.

**2. Liveness probing ("pre-ping").** A background prober checks every listed
URL with an SSRF-hardened connector and never attaches payment. For an x402
resource **HTTP 402 is the healthy signal**; `401/403/405` is auth-gated (healthy
by design), `404/410`/dead/5xx counts toward quarantine. MCP endpoints are probed
with a JSON-RPC `initialize` handshake instead. A resource is quarantined after 3
consecutive failures (backoff 1h → 6h → 24h → 72h) and recovers automatically
after 2 consecutive successes. Only what is verified alive is listed: the last
probe got the listing's own 402, with a payment option, to the request it
declares (an MCP endpoint: its handshake listed a tool). Everything else is
retained and re-probed, and no parameter lists it -- `?health=any` included.

**3. Curated tiers.** Listings are ordered `first_party` > `vip` > `verified`
(probe-confirmed 402) > `listed`, then by liveness, then recency. Tiers come from
`config/bazaar_curation.json` and are matched host-exact with a path boundary on
the parsed URL, so a lookalike host can never inherit a curated tier.

**4. On-chain verification (ERC-8004).** Curated entries can carry a
`curation.verification` object resolved from the ERC-8004 registries, so a
consumer can check an agent's identity and reputation on-chain instead of
trusting this API. Writing probe-derived uptime attestations on-chain is
implemented behind `ENABLE_BAZAAR_ATTESTATIONS` (default off).

**5. Security.** The prober resolves DNS and refuses the request if *any*
resolved address is private/metadata (a mixed answer is treated as an attack),
pins the socket to the checked address, follows redirects manually re-checking
each hop, and restricts ports. If a live 402 ever advertises a `payTo` the
listing never declared on a network the listing declares (or on one the
prober cannot name), the resource is quarantined immediately and a `paytoswap`
alarm is logged — that is a hijack signal, not a health signal. An extra option
on a network the listing does not declare is tolerated only while the same
challenge still offers a payable option to a declared recipient on its declared
network: it is logged at WARN with its network and recipient, never adopted
into the listing, and does not quarantine it. Without that declared offer, it
is a drift too.

```bash
# Search the whole catalog
curl -s '.../discovery/resources?q=weather&limit=5' | jq '.items[].url'

# Only endpoints confirmed to answer 402 right now
curl -s '.../discovery/resources?health=alive&limit=5' | jq '.items[].url'

# Catalog composition
curl -s '.../discovery/stats' | jq '{total, visible, byTier, byHealth}'
```

Design docs: [`docs/plans/bazaar/`](docs/plans/bazaar/).

---

## Chain-Specific Features

### EVM Chains (EIP-3009)
Standard `transferWithAuthorization` for gasless USDC transfers.

### Solana (SPL Token + Token2022)
Supports both SPL Token (USDC) and Token2022 (AUSD, PYUSD) programs. Both
Token-2022 mints carry a `transferFeeConfig` extension that is 0 today; the
facilitator reads the mint on every verify and settle and refuses the payment if
a fee is in force or scheduled, since the payee would then receive less than the
signed amount.

### NEAR (NEP-366)
Meta-transactions with delegate actions for gasless payments: the payer signs a NEP-366 delegate action, and the
facilitator relays it and pays the gas. `exact` works this way, and so does the `escrow` scheme toward the Arras
contracts ([NEAR escrow (Arras)](#near-escrow-arras)).

### Stellar (Soroban)
Smart contract-based authorization on Stellar's Soroban VM.

### Algorand (Atomic Groups)
Fee pooling via atomic transaction groups. Facilitator signs transaction 0 (fee tx), user signs transaction 1 (payment tx). Based on [GoPlausible x402-avm spec](https://github.com/GoPlausible/x402-avm).

---

## DX402 — Durable Evidence (`durable-evidence` extension)

x402 settles payment on-chain **permanently**, then delivers the purchased
resource **exactly once**, in the body of a `200 OK`, and keeps nothing. If the
buyer did not capture it at that instant, it is gone — and neither party can
later prove *what* was delivered, only *that* payment happened.

DX402 seals a copy of the response to the payer's own public key and anchors it.

**The idea:** a payment authorization is a digital signature, and a signature
yields the signer's **public key**, not merely their address. So the seller can
encrypt to the buyer using key material the payment already produced.

> **Paying is publishing your encryption key.**

No registration, no key exchange, no extra round trip.

| Property | What it means |
|---|---|
| **Durable** | the delivered body survives the session |
| **Private** | encrypted to the payer — not the facilitator, not the storage backend, not us |
| **Coupled** | derived from the payment itself |

Payer-key availability for the network families with durable-evidence support (native Hedera rejects this extension):

| Family | Curve | Source |
|---|---|---|
| EVM | secp256k1 | ECDSA recovery over the EIP-712 digest |
| Solana / Fogo | ed25519 | the address **is** the key |
| NEAR | ed25519 | access key (`ed25519:…`) |
| Stellar | ed25519 | the `G…` address is the encoded key |
| Algorand | ed25519 | address is key + checksum |
| Sui | either | the signature carries the key |
| XRPL | either | `SigningPubKey` of the signed transaction |

### Seller integration

```rust
use x402_axum::durable::{DurableConfig, DurableEvidenceHook, HttpPutSink};

let hook = DurableEvidenceHook::new(
    DurableConfig::from_env(),   // 32 MiB per body, 160 MiB across concurrent captures
    Arc::new(HttpPutSink::new("https://evidence.example.com")),
    "https://facilitator.ultravioletadao.xyz",
);
let hook = hook.with_anchor_signer(seller_key);   // without this every anchor stays provisional
let layer = x402
    .with_price_tag(usdc.amount(0.010)?)                              // plain
    .with_durable_offer(usdc.amount(0.012)?, DurableEvidenceConfig::default()) // + evidence, buyer's choice
    .with_durable_evidence(hook);
```

The buyer opts in from the client side with `X402Payments::with_wallet(w).prefer_durable_evidence()`;
a client that never asks keeps paying for the plain offer, whatever order the seller listed them in.

Every anchor is judged against the chain (`verified` / `signed` on the record), and a payment
released from an x402r escrow carries `escrowRelease` so the facilitator can resolve the real
buyer through the escrow's own `getHash`. See docs/DX402.md — "The anchor gate", "Letting the
buyer choose", "Payments released from an x402r escrow".

**DX402 can never fail a payment.** An oversized body, a full memory budget, an
unreachable sink, a smart-contract wallet with no recoverable key, or a buyer who
paid for the plain offer (`not_selected`) all downgrade to a skip notice in the `X-Durable-Evidence` header; the response is
delivered exactly as before.

`DX402_MAX_BODY_BYTES` (default 32 MiB) is the largest body that gets evidence,
and `DX402_MAX_INFLIGHT_BYTES` (default 160 MiB) bounds the memory all concurrent
captures may hold. They are one setting in two halves: sealing buffers the
plaintext and the ciphertext together, so a generous body limit with unbounded
concurrency is an OOM, and an OOM drops responses that were already paid for.
The budget is not memory taken, only memory refused — a 4 KB response reserves a
few KB whatever the ceiling.

Neither is a storage ceiling, and in pointer mode neither touches the
facilitator's storage: the object goes to the seller's own sink. For objects
genuinely too large to hold in memory the answer is streaming, which is not
implemented yet (`docs/plans/dx402/04-STREAMING-EVIDENCE-HANDOFF.md`).

### Endpoints

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/dx402/anchor` | a resource server reports an anchor (metadata only) |
| `GET` | `/dx402/evidence/{paymentId}` | pointer, content hash, mode, receipt |
| `GET` | `/dx402/receipt/{paymentId}` | signed receipt, verifiable offline |
| `GET` | `/dx402/blob/{paymentId}` | the ciphertext, when the facilitator hosts it (private bucket) |
| `GET` | `/dx402/stats` | anchor count **and the backends this deployment actually offers** |
| `POST` | `/dx402/repair/{paymentId}` | rewrite a pointer that names nothing — **admin only** (`DX402_ADMIN_TOKEN`, 404 without it) |
| `POST` | `/dx402/recover` | `escrowed` mode — **501**, out of scope (spec v0.2 §17) |

Present only when `ENABLE_DX402=true`. Full documentation: **[docs/DX402.md](docs/DX402.md)**;
normative spec: **[docs/plans/dx402/08-SPEC-v0.2.md](docs/plans/dx402/08-SPEC-v0.2.md)** (v0.1 is kept for history).

---

## ERC-8004 Trustless Agents (On-Chain Reputation)

The facilitator integrates [ERC-8004](https://eips.ethereum.org/EIPS/eip-8004) for AI agent identity and reputation across 24 networks.

### What is ERC-8004?

Three on-chain registries enabling trust in the agentic economy:

- **Identity Registry** - ERC-721 based agent handles with verifiable metadata
- **Reputation Registry** - Standardized feedback posting with proof-of-payment
- **Validation Registry** - Third-party attestation of agent capabilities

### Supported ERC-8004 Networks (24)

Addresses come from the canonical [erc-8004 reference deployment](https://github.com/erc-8004/erc-8004-contracts)
and are identical on every EVM chain (CREATE2) -- there is no chain-specific fork:

| Registry | Mainnet | Testnet |
|----------|---------|---------|
| Identity | `0x8004A169FB4a3325136EB29fA0ceB6D2e539a432` | `0x8004A818BFB912233c491871b3d84c89A494BD9e` |
| Reputation | `0x8004BAa17C55a88189AE136b182e5fdA19dE9b63` | `0x8004B663056A597Dffe9eCcC1965A193B7388713` |
| Validation | `0x8004Cc8439f36fd5F9F049D9fF86523Df6dAAB58` (not on SKALE Base) | `0x8004Cb1BF31DAf7788923b405b754f57acEB4272` |

| Network | Type | Identity Registry | Reputation Registry |
|---------|------|-------------------|---------------------|
| Ethereum | Mainnet | `0x8004A169...9a432` | `0x8004BAa1...dE9b63` |
| Base | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Polygon | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Arbitrum | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Optimism | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Celo | Mainnet | Same (CREATE2) | Same (CREATE2) |
| BSC | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Monad | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Avalanche | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Scroll | Mainnet | Same (CREATE2) | Same (CREATE2) |
| SKALE Base | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Arc | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Robinhood Chain | Mainnet | Same (CREATE2) | Same (CREATE2) |
| Solana | Mainnet | Anchor program | Anchor program |
| Base Sepolia | Testnet | `0x8004A818...4BD9e` | `0x8004B663...8713` |
| Polygon Amoy | Testnet | Same | Same |
| Arbitrum Sepolia | Testnet | Same | Same |
| Optimism Sepolia | Testnet | Same | Same |
| Celo Sepolia | Testnet | Same | Same |
| Avalanche Fuji | Testnet | Same | Same |
| SKALE Base Sepolia | Testnet | Same | Same |
| Arc Testnet | Testnet | Same | Same |
| Robinhood Chain Testnet | Testnet | Same | Same |
| Solana Devnet | Testnet | Anchor program | Anchor program |

All EVM mainnet contracts use CREATE2 deterministic deployment (same addresses on every chain). Solana uses a dedicated Anchor program.

### ERC-8004 API Endpoints

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/feedback` | GET | List ERC-8004 supported networks |
| `/feedback` | POST | Feedback the facilitator signs as itself: its own stack services only (`X-UVD-Stack-Key`); anyone else gets `403 feedback_stack_services_only` |
| `/feedback/evm/prepare` + `/feedback/evm/submit` | POST | Rate as yourself on EVM (EIP-7702 relay, where a `FeedbackDelegate` is deployed) |
| `/feedback/solana/prepare` + `/feedback/solana/submit` | POST | Rate as yourself on Solana |
| `/feedback/response` | POST | A response the facilitator signs as itself: stack services only, same `403` |
| `/feedback/response/evm/prepare` + `/feedback/response/evm/submit` | POST | Respond as yourself on EVM |
| `/identity/:network/:agentId` | GET | Query agent identity |
| `/reputation/:network/:agentId` | GET | Query reputation summary |

### Rating an agent as yourself

The registry records the sender of a rating as its author, so `POST /feedback`, which the
facilitator sends, answers only the facilitator's own stack services. To rate as yourself,
build the rating with `POST /feedback/evm/prepare` (or `/feedback/solana/prepare`), sign what
it returns with your own wallet, and send it to the matching `/submit`: the facilitator pays
the gas and the registry records you. The request bodies are in the interactive docs at
[`/docs`](https://facilitator.ultravioletadao.xyz/docs). On an EVM network without a
`FeedbackDelegate`, call the Reputation Registry's `giveFeedback` from your own wallet.

---

## x402r Escrow Extension (Trustless Refunds)

The facilitator supports x402r escrow for trustless refunds: the funds of a payment are held by an escrow contract
until they are released to the merchant or refunded to the buyer.

It runs two escrow rails, each with its own table below: the `escrow` scheme on EVM networks, through a declared
PaymentOperator, and the `escrow` scheme on NEAR, into the Arras contracts. The older `refund` extension (DepositRelay)
was retired in 2.59.0 (see below).

### Architecture Overview

```
                           STANDARD PAYMENT FLOW
  ┌──────────┐    ┌───────────────┐    ┌────────────┐    ┌──────────┐
  │  Buyer   │───>│  Facilitator  │───>│   USDC     │───>│ Merchant │
  │ (signs)  │    │  (pays gas)   │    │ (on-chain) │    │(receives)│
  └──────────┘    └───────────────┘    └────────────┘    └──────────┘
       │                 │
       │  EIP-3009       │  transferWithAuthorization()
       │  signature      │
```

On the `escrow` scheme the transfer above becomes an `authorize` into the network's `AuthCaptureEscrow`, through a
PaymentOperator; the funds are released or refunded later through the same operator.

### Supported Networks

**`escrow` scheme (PaymentOperator).** A payment with `scheme: "escrow"` (or its alias `commerce`) is authorized into
the network's `AuthCaptureEscrow` through a PaymentOperator the facilitator declares for that network, and released or
refunded later through the same operator. The networks are `ESCROW_NETWORKS` and the operators
`OperatorAddresses::for_network`, both in [`src/payment_operator/addresses.rs`](src/payment_operator/addresses.rs); the
rail is on while `ENABLE_PAYMENT_OPERATOR` is true, as it is in production. `/supported` publishes one `escrow` entry per
declared operator, with the addresses to use in `extra.escrowAddress`, `extra.operatorAddress` and
`extra.tokenCollector`; read them there rather than from a copy.

| Network | `network` (v1 / CAIP-2) | Contract set | Notes |
|---------|-------------------------|--------------|-------|
| **Ethereum** | `ethereum` / `eip155:1` | per-chain | |
| **Base** | `base` / `eip155:8453` | per-chain | |
| **Arbitrum** | `arbitrum` / `eip155:42161` | per-chain | |
| **Optimism** | `optimism` / `eip155:10` | per-chain | |
| **Polygon** | `polygon` / `eip155:137` | per-chain | |
| **Avalanche** | `avalanche` / `eip155:43114` | per-chain | |
| **Celo** | `celo` / `eip155:42220` | per-chain | |
| **Monad** | `monad` / `eip155:143` | per-chain | |
| **SKALE Base** | `skale-base` / `eip155:1187947933` | CREATE3 | |
| **Arc** | `arc` / `eip155:5042` | canonical commerce-payments v1 | operator announced while it passes the on-chain self-check |
| **Robinhood Chain** | `robinhood` / `eip155:4663` | canonical commerce-payments v1 | on-chain self-check; USDG only (`400 escrow_token_not_served`) |
| Base Sepolia | `base-sepolia` / `eip155:84532` | per-chain | testnet |

Every network in this table had an `escrow` entry in `/supported` on 2026-11-08. Ethereum Sepolia carries the per-chain
contracts too, but production builds no provider there (no RPC configured), so nothing could settle an escrow payment;
since 2.60.3 `/supported` announces escrow and commerce only where the provider that settles them exists, and Sepolia
is not among them. Arc testnet is declared as well, on the
canonical set, but its operator is announced only once it passes the self-check, and it was not announced that day.
Robinhood Chain Testnet carries the canonical set but no declared operator, so it has no `escrow` entry. The `commerce`
entries name the contract set a merchant deploys its own operator against; `POST /settle` relays only to declared
operators (see [Escrow PaymentOperators](#escrow-paymentoperators)).

**`refund` extension (DepositRelay): retired in 2.59.0.** A payment that carried `extensions.refund` was settled to
the merchant's DepositRelay proxy, which deposited it into an escrow, on Base and Base Sepolia. Its authors withdrew
the DepositRelay contracts and moved refundable payments to PaymentOperator, the `escrow` scheme above. `/verify` and
`/settle` now answer such a payment `400` with `invalidReason` / `errorReason` `refund_extension_retired`, before
any chain read and without verifying or settling it as `exact`. `ENABLE_ESCROW` no longer exists.

### NEAR escrow (Arras)

On NEAR the `escrow` scheme pays into the [Arras](https://github.com/UltravioletaDAO/arras) escrow contract. The payer
signs a NEP-366 delegate action that calls `ft_transfer_call` on the network's USDC, with the escrow contract as the
receiver and the canonical `msg` the 402 carries in `extra.nearEscrow`. The facilitator relays it and pays the gas, as
it does for `exact` on NEAR: the payer pays none. Code in [`src/chain/near/escrow.rs`](src/chain/near/escrow.rs).

What this facilitator serves today (`/supported`, `extra.nearEscrow`, carries the live values):

| Network | `network` (v1 / CAIP-2) | Escrow contract | Operators |
|---------|-------------------------|-----------------|-----------|
| **NEAR** | `near` / `near:mainnet` | `v1.arras-escrow.near`, `v2.arras-escrow.near` | `em` |
| NEAR Testnet | `near-testnet` / `near:testnet` | `arras-v1b-1101.testnet` | `em` |

- **Off in the code** unless `ENABLE_NEAR_ESCROW` is true; production turns it on. The facilitator relays only to the
  contracts listed in `NEAR_ESCROW_CONTRACTS_MAINNET` / `NEAR_ESCROW_CONTRACTS_TESTNET`, never to one a request names
  on its own (`near_escrow_contract_not_served`), and only for the operators in `NEAR_ESCROW_OPERATOR_IDS`
  (`near_escrow_operator_not_served`).
- **Verify** holds the delegate action to one `ft_transfer_call` on USDC with 1 yoctoNEAR, gas between
  `extra.nearEscrow.minGasTgas` and `maxGasTgas`, a non-zero amount and a `msg` equal byte for byte to the 402's. Before
  relaying, it judges the authorization on the escrow's own views (`get_config`, `get_operator`, `get_payment`, the
  payer's storage balance), so what the escrow would refuse is refused first, each with a `near_escrow_*` reason.
- **Settle** confirms that the escrow holds the payment from the receipts (the token's transfer to the escrow and the
  escrow's `authorized` event), never from the transaction status, and returns `extensions.nearEscrow` (`action`,
  `contract`, `paymentId`).
- **The lifecycle** (`release`, `refund`, `reclaim`, `withdraw`, `withdraw_for`) is relayed the same way, each call
  gated by the escrow's own state: the operator's capturers, the payment's payer, its deadlines, a claimable balance.
- **Arras v2** (`v2.arras-escrow.near`) takes v1's `msg` with the same `paymentId` (the id does not name the contract:
  key a payment by contract and id), and each contract has its own capturers. The facilitator relays only that `msg`,
  without v2's `dispute_deadline` or `operator_ticket`: an operator with a `ticket_pubkey` on v2 refuses every payment
  relayed this way (E53). The payer's storage (E14) is judged before relaying on v1 alone: on v2, a payer whose NEP-145
  balance and the operator's sponsorship both fall short is relayed and refused on chain. v2's own methods
  (`open_dispute`, `resolve_dispute`, `authorize_from_budget`, ...) are not relayed; a `Disputed` or `Resolved`
  payment passes no `release`, `refund` or `reclaim` (`near_escrow_payment_not_open`, once the call's other guards
  pass), and once a dispute is resolved its balances are withdrawn as usual.
- Every relay counts against its sender's `extra.nearEscrow.senderPerHour` per UTC hour.

History: [CHANGELOG 2.53.0](CHANGELOG.md#2530---2026-11-01) (the scheme), [2.54.1](CHANGELOG.md#2541---2026-11-03)
(served on NEAR mainnet), [2.55.0](CHANGELOG.md#2550---2026-11-03) (refusing before relaying what the escrow would
refuse) and [2.57.2](CHANGELOG.md#2572---2026-11-11) (Arras v2 on NEAR mainnet).

### Documentation

- **Technical Deep-Dive:** [`docs/X402R_ESCROW.md`](docs/X402R_ESCROW.md)
- **Testing Guide:** [`docs/X402R_ESCROW_TESTING.md`](docs/X402R_ESCROW_TESTING.md)
- **x402r Proposal:** https://github.com/coinbase/x402/issues/864
- **x402r Contracts:** https://github.com/BackTrackCo/x402r-contracts

### Escrow PaymentOperators

On `POST /settle`, the `escrow` and `commerce` schemes (`authorize`, `release`, `refundInEscrow`) are relayed only to
the PaymentOperators this facilitator declares for each network; `GET /supported` lists them under `escrow`. A request
naming any other operator answers `400 escrow_operator_not_served`, and nothing is read or sent. On Robinhood Chain
the escrow rail also moves USDG only (`400 escrow_token_not_served`).

To have an operator added, open a pull request that adds its address to the `payment_operators` list of its network
in `OperatorAddresses::for_network` (`src/payment_operator/addresses.rs`). In the description, include:

- the network and the operator address;
- a block-explorer link, on that network, where the operator contract's source is verified;
- a contact (GitHub handle or email) for whoever runs the operator.

On Arc, Arc testnet and Robinhood Chain a declared operator also has to pass the facilitator's on-chain self-check
before it takes new authorizations.

A declared operator may also have one **lifecycle signer**: a key whose EIP-712 lifecycle order the facilitator
admits for `release` and `refundInEscrow` on any escrow of that operator, on that network only (role
`declared_signer`; the destinations stay those of the `paymentInfo`). Declaring, rotating or revoking it is a pull
request to the `lifecycle_signers` list of the network in `OperatorAddresses::for_network` -- one row per operator,
the operator one of that network's `payment_operators`, a rotation removing the old row, never the same key on a
testnet and a mainnet. `GET /supported` announces the result on every x402r `escrow` entry as
`extra.lifecycleSigners` (`{}` when none) with `extra.lifecycleSignersVersion`. Execution Market's operator has one,
`EXECUTION_MARKET_LIFECYCLE_SIGNER`, on each network where Execution Market signs its own lifecycle orders; no other
operator has one. The policy vector for the role is `tests/fixtures/escrow/lifecycle-declared-signer-vector.json`.

An operator can also be **enforced**: listed in the `lifecycle_enforced` column of its network in
`OperatorAddresses::for_network`, its `release` and `refundInEscrow` need an accepted lifecycle order even while
`ESCROW_LIFECYCLE_AUTH` is `log` (`off` turns every check off). Only an operator of the network's
`payment_operators` counts. No operator is enforced yet. `GET /supported` says it on each x402r `escrow` entry
(`extra.lifecycleEnforced`, `extra.lifecycleEnforcedVersion`), `GET /settle` lists the enforced operators per
network (`escrowLifecycleEnforced`), and the vector's `enforce` section holds the decisions.

---

## Configuration

```bash
# Wallet keys (leave empty for AWS Secrets Manager)
EVM_PRIVATE_KEY_MAINNET=
EVM_PRIVATE_KEY_TESTNET=
SOLANA_PRIVATE_KEY_MAINNET=
SOLANA_PRIVATE_KEY_TESTNET=
NEAR_PRIVATE_KEY_MAINNET=
NEAR_ACCOUNT_ID_MAINNET=
STELLAR_SECRET_KEY_MAINNET=
STELLAR_SECRET_KEY_TESTNET=
ALGORAND_MNEMONIC_MAINNET=
ALGORAND_MNEMONIC_TESTNET=

# RPC URLs (premium recommended for production)
RPC_URL_BASE=https://mainnet.base.org
RPC_URL_NEAR_MAINNET=https://rpc.mainnet.near.org
RPC_URL_ALGORAND_MAINNET=https://mainnet-api.algonode.cloud
# ... see .env.example for all networks
```

---

## Architecture

```
┌─────────────┐     ┌─────────────────┐     ┌──────────────┐
│   Client    │────▶│   Facilitator   │────▶│  Blockchain  │
│  (signs)    │     │  (pays gas)     │     │  (settles)   │
└─────────────┘     └─────────────────┘     └──────────────┘
```

**Payment Flow:**
1. User signs EIP-3009 (EVM), NEP-366 (NEAR), or atomic group (Algorand)
2. User sends signed payload to facilitator
3. Facilitator verifies signature and submits on-chain
4. Facilitator pays gas, user pays nothing

---

## Deployment

### AWS ECS (Production)

```bash
# Build & push
docker build -t facilitator:v1.46.0 .
docker push <AWS_ACCOUNT_ID>.dkr.ecr.us-east-2.amazonaws.com/facilitator:v1.46.0

# Deploy
aws ecs update-service --cluster facilitator-production \
  --service facilitator-production --force-new-deployment
```

**Infrastructure:** Terraform configs in `terraform/environments/production/`

**Cost:** ~$45/month (Fargate 1vCPU/2GB + ALB)

---

## Development

```bash
# Format
cargo fmt

# Lint
cargo clippy --features solana,near,stellar,algorand

# Test
cd tests/integration && python test_facilitator.py
```

### Claude Code Skills

This project includes Claude Code skills for automated development workflows:

| Skill | Command | Description |
|-------|---------|-------------|
| **add-network** | `/add-network scroll` | Add new blockchain network with automated research, EIP-3009 verification, and deployment |
| **add-erc8004-network** | `/add-erc8004-network polygon` | Add ERC-8004 reputation support to a network |
| **stablecoin-addition** | `/stablecoin-addition` | Add new EIP-3009 compatible stablecoins (USDT, EURC, AUSD, etc.) |
| **ship** | `/ship` | Full automated deployment: commit → build → ECR push → ECS deploy → verify |
| **deploy-prod** | `/deploy-prod` | Build and deploy Docker image to production ECS |
| **test-prod** | `/test-prod` | Test production facilitator endpoints |

**Example: Add a new network**
```
> add facilitator scroll

Claude will:
1. Research chain IDs, RPCs, USDC contracts
2. Verify EIP-3009 support
3. Check wallet balances and logo
4. Request any missing prerequisites
5. Implement all code changes
6. Deploy if all prerequisites met
```

### Adding New Networks

See [`guides/ADDING_NEW_CHAINS.md`](guides/ADDING_NEW_CHAINS.md) for the complete manual checklist.

**Quick automated path:** Use `/add-network {network-name}` skill.

### Version & Docs Maintenance Checklist

When bumping the version, adding endpoints, or adding networks, update **all** of these:

| File | What to update |
|------|---------------|
| `VERSION` | the release version — never `Cargo.toml`, which holds a frozen `0.0.0` placeholder |
| `src/openapi.rs` | endpoint docs, network lists (the version is patched at runtime from `VERSION`) |
| `README.md` | Version badge, network tables, API endpoint table, ERC-8004 network count |
| `docs/networks/<network>.md` | The integrator's usage guide: identifiers, asset and decimals, what the buyer signs, what does not work. Same sections as [`docs/networks/arc.md`](docs/networks/arc.md). Operator runbooks go beside it as `<network>-operations.md` or under `docs/guides/` |
| `static/index.html` | Network cards, stats, ERC-8004 showcase badges, i18n strings (EN/ES) |
| `docs/CHANGELOG.md` | New version entry |
| `src/erc8004/mod.rs` | `supported_networks()` when adding ERC-8004 networks |

**Swagger UI**: https://facilitator.ultravioletadao.xyz/docs/ (auto-generated from `src/openapi.rs`)

---

## Acknowledgments

Special thanks to:
- **[GoPlausible](https://github.com/GoPlausible)** - For the [x402-avm specification](https://github.com/GoPlausible/x402-avm) and documentation that made Algorand integration possible
- **[x402-rs](https://github.com/x402-rs/x402-rs)** - The upstream project this facilitator is forked from

---

## Links

- **Live:** https://facilitator.ultravioletadao.xyz
- **Upstream:** https://github.com/x402-rs/x402-rs
- **x402 Protocol:** https://www.x402.org

---

## License

Apache 2.0

---

**Built by [Ultravioleta DAO](https://ultravioletadao.xyz)**

## Native Hedera

Native Hedera `exact` payments use x402 v2 and native USDC only. HBAR is reserved for sponsor network fees. Networks are enabled independently and reported by `/supported`; mainnet requires its own funded signer and release canaries. Hedera is **v2-only** and has no v1 network name, accounts are numeric entity ids (`0.0.1234`, never a `0x` address or an alias), and the EVM chain ids 295/296 are not this payment rail.

Integrators start at [Hedera: getting paid in native USDC](docs/networks/hedera.md); operators want [configuration, merchant requirements, recovery and validation status](docs/guides/hedera-native.md). The `extra.feePayer` differs per network — read it from `/supported`, never carry one across.

## Portable facilitator receipts

Exact payments on the networks `GET /receipts` lists support additive facilitator
receipts: on every EVM network where `/supported` serves `exact`, in its ERC-3009
tokens, and native Hedera USDC over v2. A receipt carries network, asset, atomic
amount, payTo, request hash,
settlement ID, status and refusal reason. Persist purchase context before sending
the authorization and reuse it after uncertainty. Payment confirmation does not
prove merchant delivery. See [the receipt guide](docs/facilitator-receipts.md).
Live EURC acceptance was proven on Arc mainnet on 2026-09-22 (tx `0xd9de3864e11698cf730664147ac383acb763279056ac091bab57cfd3bf536128`); Arc testnet is still pending.
