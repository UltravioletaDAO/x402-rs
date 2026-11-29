# Bazaar Discovery API

The x402 v2 Bazaar Discovery system allows clients to discover paid API endpoints and services registered with the facilitator.

## Overview

Bazaar is an in-memory discovery registry that enables:

- **Resource Discovery**: Clients can query for available paid endpoints
- **Self-Registration**: The facilitator registers itself as a discoverable resource
- **Provider Registration**: Third-party services can register their x402-enabled endpoints

## API Endpoints

### GET /discovery/resources

List all discoverable resources with optional filtering and pagination.

**Query Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `limit` | u32 | Max items to return (default: 10, max: 100) |
| `offset` | u32 | Number of items to skip (default: 0) |
| `category` | string | Filter by category (e.g., "finance", "ai") |
| `network` | string | Filter by network (e.g., "eip155:8453") |

**Example Request:**
```bash
curl https://facilitator.ultravioletadao.xyz/discovery/resources
```

**Example Response:**
```json
{
  "x402Version": 2,
  "items": [
    {
      "url": "https://facilitator.ultravioletadao.xyz/",
      "type": "facilitator",
      "x402Version": 2,
      "description": "Ultravioleta DAO x402 Payment Facilitator - supports 28 networks for gasless micropayments",
      "accepts": [],
      "lastUpdated": 1766458335,
      "metadata": {
        "category": "payment-facilitator",
        "provider": "Ultravioleta DAO",
        "tags": ["x402", "facilitator", "gasless", "micropayments", "evm", "solana"]
      }
    }
  ],
  "pagination": {
    "limit": 10,
    "offset": 0,
    "total": 1
  }
}
```

### POST /discovery/register

Register a new resource in the discovery registry.

**Request Body:**
```json
{
  "url": "https://api.example.com/premium-data",
  "type": "http",
  "description": "Premium market data API with real-time updates",
  "accepts": [
    {
      "scheme": "exact",
      "network": "eip155:8453",
      "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
      "amount": "10000",
      "payTo": "0x1234567890123456789012345678901234567890",
      "maxTimeoutSeconds": 60
    }
  ],
  "metadata": {
    "category": "finance",
    "provider": "Example Corp",
    "tags": ["market-data", "real-time"]
  }
}
```

**Response:** `201 Created` or `400 Bad Request`. The URL is stored and compared in its canonical
spelling (lowercase host, no trailing dot, no default port).

**Re-registration.** Posting a URL the catalog already holds (listed or waiting for its first
verification) re-registers its payment terms: the facilitator probes that URL once -- through the
prober's connector, with the request the listing declares: one request, or two when the first is
refused as the wrong method or body -- and applies the submitted `accepts` only when that 402 is the URL's own answer, offers a payment, quotes no
offer at two amounts in its header and its body (a body repeating some of the header's offers, in another
x402 version, at the same amounts, is one price), makes every submitted offer (`scheme`, `network`, `asset`,
`payTo`) at the submitted amount, and makes no offer the listing declares that the submission
leaves out: a new amount, an option the 402 no longer makes (left out), an offer moved to another
network for the same `payTo`. A network the listing declares can be left out only once the 402
pays no recipient there. Each offer is stored as the 402 makes it, `extra` and
`maxTimeoutSeconds` included. Every `payTo` submitted must be one the listing already declares,
and the 402 must pay no recipient that the listing, or the submission, does not declare on a
network it declares: a re-registration never changes who is paid. Two listings are not
re-registered (and, held as such when the request arrives, nothing is read for them): one the
health prober holds (only two clean probes in a row lift a hold), and a copy from a feed
(`source` `aggregated` or `crawled`), whose terms follow its source on every import. The description, `metadata` and `extensions` of a
re-registration are not read; the listing keeps its own. `200` with `updated` true (or false when
nothing changed); otherwise `409` `reregistration_does_not_match_live_402` (with `mismatches` and
each `liveAmount`), `reregistration_omits_live_offer` (with `omitted`),
`reregistration_recipient_change`, `reregistration_live_recipient_undeclared`,
`reregistration_listing_held` or `reregistration_feed_copy`, `422` `reregistration_no_live_402`
or `reregistration_live_402_conflict`, or `429` `reregistration_too_soon` (one per URL per
`registration.reregisterCooldownSeconds`). A listing removed while its 402 was being read answers
the plain `404` of a URL that is not held. There is no public route to remove a listing; the
operator does that.

**The listed price follows the 402.** The prober reads the 402 of each listing that is alive
again about every `healthProber.priceSweepSeconds` (a listing that is failing or held is read on
its own, slower schedule); when it quotes another amount for an offer the listing declares
(same scheme, network, asset and recipient), a self-registered listing takes that amount, dated by
`priceAdoptedAt` -- unless the header and the body of that 402 quote one of its offers at two
different amounts. A body that repeats some of the header's offers at the same amounts, in x402 v1
beside a v2 header for instance, is one price and does not stop it. Recipients, networks and assets are never taken from a 402. `DISCOVERY_ADOPT_LIVE_PRICE=false`
turns it off; all of these are published by `GET /discovery/config`.

**Ownership.** A first registration takes the URL and its description from anyone and makes no
outbound fetch; so does a settlement that asks to be discoverable. Once such a listing verifies alive, the
health prober reads `/.well-known/x402` on the URL's host and publishes the verdict as
`health.ownership` on the listing in `GET /discovery/resources`:

- `origin-attested`: the file has an entry for the URL, in the request body's format, declaring
  every `network` + `payTo` the listing's `accepts` declares, the same `description`, the same
  `category`, `provider` and `tags` wherever the listing names them, and every key of the
  `extensions` the listing registered with the same value -- all but the input's `type` and
  `method`, which the probe's own 402 already answered, and what was adopted from that 402
  (`extensionsAdopted`). An entry that only lists the URL vouches for nothing: the URL is not what
  an impostor fakes.
- `unattested`: no such file (404, 410...) or entry, a JSON document that lists no resources (an
  emptied file, `{}`, takes the word back), an entry that says something else, a file served from
  another host after a redirect, one over 512 KB, or a URL in a non-plain spelling
  (`https://host./path`). The entry's `url` is matched exactly as written, apart from the host's
  case, a trailing dot and the default port.
- `unknown`: the file could not be read -- network error, 401/403, 429, 5xx, or a body that is not
  JSON, which is what a WAF or a CDN answers a bot -- and no fresh read decided it. A verdict the
  origin gave stands, through failed reads, for the observed-terms freshness window
  (`observedTerms.freshnessWindowSeconds`) after the read that reached it; past that it is
  `unknown`.

The verdict belongs to the listing it judged (its content as registered, without what was adopted
from its 402): the same URL registered again with other content does not carry it.

The file is never read inside a probe. A probe that verifies such a listing takes the verdict from
the origin's last read while it is fresh; otherwise the listing waits on its origin, and a later
tick reads the file as one of the requests it allows itself per host and per tick (ahead of that
host's probes), not while the host is backing the prober off. A 429 or 503 to the file, with its
`Retry-After`, holds the host off like one to a probe. Normally one read per origin per
`DISCOVERY_ORIGIN_PROOF_CACHE_SECS` (6 h); a failed read is reused for at most
`DISCOVERY_ORIGIN_PROOF_RETRY_SECS` (15 min, never longer than the cache window), so the next
verified probe after that asks again.
`DISCOVERY_REQUIRE_ORIGIN_PROOF` (default off, phase 2) stops listing such a resource unless it is
`origin-attested`. All three are published by `GET /discovery/config` (`ownership`), as the
values in force.

### GET /supported

Returns supported payment kinds with Bazaar extension declaration.

**Example Response:**
```json
{
  "x402Version": 2,
  "kinds": [...],
  "extensions": ["bazaar"],
  "signers": {}
}
```

## Resource Types

| Type | Description |
|------|-------------|
| `http` | Standard HTTP API endpoints |
| `mcp` | Model Context Protocol servers |
| `a2a` | Agent-to-Agent protocol endpoints |
| `facilitator` | x402 payment facilitator services |

## Self-Registration

The facilitator automatically registers itself on startup when `FACILITATOR_URL` is configured:

```bash
# In .env or ECS task definition
FACILITATOR_URL=https://facilitator.ultravioletadao.xyz
```

When set, the facilitator:
1. Reads its own `/supported` endpoint to count available networks
2. Creates a `DiscoveryResource` with type `facilitator`
3. Registers itself in the discovery registry
4. Logs: `Self-registered facilitator at https://...`

## Architecture

### Storage

The registry uses a hybrid approach: in-memory cache for fast reads with optional persistent storage:

```rust
pub struct DiscoveryRegistry {
    resources: Arc<RwLock<HashMap<String, DiscoveryResource>>>,  // Fast cache
    store: Arc<dyn DiscoveryStore>,                              // Persistence
}
```

**Storage Backends:**

| Backend | Use Case | Configuration |
|---------|----------|---------------|
| In-Memory (NoOp) | Development, testing | Default (no config) |
| S3 | Production MVP | `DISCOVERY_S3_BUCKET` |
| DynamoDB | Future (high scale) | Not yet implemented |
| PostgreSQL | Future (complex queries) | Not yet implemented |

**How it works:**
1. **Startup**: Load all resources from persistent store into memory
2. **Reads**: Always from in-memory cache (~1ms)
3. **Writes**: Update cache immediately, persist async in background
4. **Restart**: Reload from persistent store (no data loss)

### Data Types

```rust
pub struct DiscoveryResource {
    pub url: Url,
    pub resource_type: String,
    pub x402_version: u8,
    pub description: String,
    pub accepts: Vec<PaymentRequirementsV2>,
    pub last_updated: u64,
    pub metadata: Option<DiscoveryMetadata>,
}

pub struct DiscoveryMetadata {
    pub category: Option<String>,
    pub provider: Option<String>,
    pub tags: Vec<String>,
}

pub struct DiscoveryResponse {
    pub x402_version: u8,
    pub items: Vec<DiscoveryResource>,
    pub pagination: Pagination,
}
```

## Configuration

### Environment Variables

| Variable | Required | Description |
|----------|----------|-------------|
| `FACILITATOR_URL` | No | Public URL for self-registration |
| `DISCOVERY_S3_BUCKET` | No | S3 bucket for persistent storage |
| `DISCOVERY_S3_KEY` | No | S3 object key (default: `bazaar/resources.json`) |

### ECS Task Definition

Add to the `environment` section:
```json
{
  "name": "FACILITATOR_URL",
  "value": "https://facilitator.ultravioletadao.xyz"
},
{
  "name": "DISCOVERY_S3_BUCKET",
  "value": "facilitator-discovery-prod"
},
{
  "name": "DISCOVERY_S3_KEY",
  "value": "bazaar/resources.json"
}
```

### IAM Permissions

The ECS task role needs S3 permissions:
```json
{
  "Effect": "Allow",
  "Action": [
    "s3:GetObject",
    "s3:PutObject",
    "s3:HeadBucket"
  ],
  "Resource": [
    "arn:aws:s3:::facilitator-discovery-prod",
    "arn:aws:s3:::facilitator-discovery-prod/*"
  ]
}
```

## Validation Rules

Resources must pass validation before registration:

1. **URL**: Must be valid HTTPS (or HTTP for localhost)
2. **Type**: Must be one of: `http`, `mcp`, `a2a`, `facilitator`
3. **Accepts**: Must have at least one payment method (except `facilitator` type)
4. **Duplicates**: A URL the catalog already holds is not registered twice: posting it again is a
   re-registration of its payment terms (above), applied only when its live 402 verifies them

## Example Use Cases

### 1. Discovering AI Services

```bash
curl "https://facilitator.ultravioletadao.xyz/discovery/resources?category=ai"
```

### 2. Finding Services on Base Network

```bash
curl "https://facilitator.ultravioletadao.xyz/discovery/resources?network=eip155:8453"
```

### 3. Registering a Paid API

```bash
curl -X POST https://facilitator.ultravioletadao.xyz/discovery/register \
  -H "Content-Type: application/json" \
  -d '{
    "url": "https://myapi.com/v1/data",
    "type": "http",
    "description": "My premium data API",
    "accepts": [{
      "scheme": "exact",
      "network": "eip155:8453",
      "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
      "amount": "100000",
      "payTo": "0xYourWalletAddress",
      "maxTimeoutSeconds": 60
    }],
    "metadata": {
      "category": "data",
      "provider": "My Company",
      "tags": ["api", "data"]
    }
  }'
```

## Security Considerations

1. **Open Registration**: Currently no authentication required. Add rate limiting if abuse occurs.
2. **URL Validation**: Only HTTPS URLs accepted (HTTP allowed for localhost development).
3. **No Persistence**: In-memory storage means attackers cannot permanently pollute the registry.

## Future Enhancements

- Persistent storage (PostgreSQL/Redis)
- API key authentication for registration
- Resource expiry/TTL
- Webhook notifications for new registrations
- Search by payment amount range

## Related Files

| File | Purpose |
|------|---------|
| `src/discovery.rs` | DiscoveryRegistry implementation |
| `src/discovery_store.rs` | Storage trait and S3 implementation |
| `src/types_v2.rs` | Discovery types and serialization |
| `src/handlers.rs` | HTTP endpoint handlers |
| `src/main.rs` | Self-registration and store initialization |

## Version History

| Version | Changes |
|---------|---------|
| v1.12.0 | Initial Bazaar Discovery implementation |
| v1.13.0 | Added S3 persistent storage support |
