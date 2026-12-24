//! The service's rate policy, in one place.
//!
//! Four limits live on this host and they protect different things, so they
//! answer differently and exempt differently:
//!
//! | Limit | Protects | Answer | Applies to |
//! |---|---|---|---|
//! | the per-IP budgets ([`BUDGETS`]) | a rule we chose: how much one third party may ask | `429` | third parties only |
//! | the per-address in-flight ceiling ([`Admission`]) | a rule we chose: one address cannot fill the machine's ceiling | `429` | third parties only |
//! | the global in-flight ceiling ([`Admission`]) | the machine: requests this task is handling at once | `503` | every caller |
//! | the ERC-8004 daily write cap (`erc8004::daily_cap`) | the gas the facilitator wallet pays | `429` | every caller |
//!
//! A request takes its global slot only once its body has arrived, and a body
//! has [`DEFAULT_BODY_DEADLINE_MS`] in total to arrive (`408` past it): an
//! upload that never finishes holds no slot, so it cannot turn the machine's
//! ceiling into a refusal for everybody while the CPU sits idle.
//!
//! The RPC provider throttle (`RPC_MAX_CU_PER_SECOND`, `chain::evm`) is a
//! fourth, client-side one: it paces our calls to the provider and answers
//! nobody. Nothing here touches it.
//!
//! # Stack identities
//!
//! Our own services -- Execution Market, KarmaKadabra, describe.net, meshrelay
//! -- are not third parties, and a budget sized against one anonymous client
//! must not throttle them: Execution Market relays every agent's rating from a
//! handful of egress addresses, so a per-IP bucket put the whole ecosystem in
//! one bucket (73 of 141 ratings refused on 2026-09-25). An address cannot say
//! who is calling -- KarmaKadabra's tasks leave from an ephemeral public IP --
//! so the exemption is by credential: a caller that presents a recognized
//! `X-UVD-Stack-Key` skips every per-IP budget. The same key is the only
//! caller the two ERC-8004 writes the facilitator signs as itself answer
//! (`handlers::STACK_ONLY_WRITES`: `POST /feedback`, `POST /feedback/response`,
//! published as `requiredBy`); it opens nothing else.
//!
//! # Allowlisted addresses
//!
//! The operator's own tests carry no key (decision 144). A request whose
//! client address is on the IP allowlist (`crate::ip_allowlist`, re-read from
//! its secret while the task runs) skips exactly what a recognized key skips.
//! The address is the one every budget keys on, so writing a listed address
//! into `X-Forwarded-For` ahead of one's own buys nothing. The exemption is
//! for the operator's own tools, not for pages a browser loads: a request
//! carrying `Origin` or `Sec-Fetch-Site` is charged like anybody's, from any
//! address ([`sent_by_a_browser`]). Neither exemption ever covers the body
//! deadline, the machine's ceiling or the gas cap.
//!
//! The same [`PolicyLayer`] wraps every governor on the service; no route has
//! an exemption of its own. The types hold it: [`config`] returns a [`Bucket`]
//! that only [`RatePolicy::layer`] can mount, and outside this module a
//! [`RatePolicy`] only comes from the environment ([`RatePolicy::from_env`]),
//! so a second policy that exempts nobody does not compile.
//! `every_governor_goes_through_the_policy` covers what a type cannot: a
//! budget built in `main.rs` and never mounted.
//!
//! # The credential
//!
//! A key is `uvdsk_` followed by at least 43 base64url characters (32 random
//! bytes). The facilitator never holds one: it is configured with the SHA-256
//! of each key, per service, and compares the digest of what a caller presents
//! against all of them in constant time. So there is no key in its
//! environment, its memory or `GET /config` to leak, and a digest that does
//! leak does not authenticate anybody. One variable per service,
//! `UVD_STACK_KEY_SHA256_<SERVICE>`, holding one digest or several separated by
//! commas -- two during a rotation. Emptying one service's variable revokes that
//! service alone. The service list defaults to [`DEFAULT_STACK_SERVICES`] and
//! `UVD_STACK_SERVICES` replaces it.
//!
//! A key that is absent, malformed, unknown or revoked makes the caller a third
//! party: charged to its address like anybody else, never a `500`. A rejected
//! key is logged with the caller's address and path, never its value.
//!
//! # The limits a third party is told
//!
//! A limit a client can only learn by hitting it is the failure the headers
//! exist to remove. Every budget is announced three ways, from the numbers of
//! [`BUDGETS`] and never from a copy of them: the headers and the manifest from
//! the [`Limit`] the bucket itself was built with, `/config` from the budget:
//!
//! - `RateLimit-Policy` on every response [`PolicyLayer`] charges to a budget,
//!   `200` included, and `RateLimit` next to it with what is left in the
//!   caller's bucket;
//! - `rate_limits` in `/.well-known/uvd-stack.json` (`crate::interop`), built
//!   from the buckets [`RatePolicy::layer`] actually mounted ([`mounted`]);
//! - `GET /config` ([`document`]), which publishes every budget under the same
//!   name the header carries.
//!
//! A recognized stack identity is charged to no budget, so it is told none: its
//! response carries `x-ratelimit-exempt` and no `RateLimit` header.
//!
//! The header format is `draft-ietf-httpapi-ratelimit-headers-11` (Structured
//! Fields, RFC 9651), the one the stack's interop specification names for R7.3:
//!
//! ```text
//! RateLimit-Policy: "verify-settle";q=30;w=60
//! RateLimit: "verify-settle";r=29;t=2
//! ```
//!
//! tower_governor's GCRA refills ONE token every `period` and holds at most
//! `burst`. That is published as `q = burst` per `w = burst * period`, and the
//! translation is exact, not an approximation: a caller that never sends more
//! than `q` requests inside ANY window of `w` seconds is never refused, because
//! a GCRA bucket admits every sequence with at most `burst + t / period`
//! requests in any interval of `t` seconds. The same pair is the sustained rate
//! (`q / w = 1 / period`) and the burst (`q` at once).
//!
//! `t` on `RateLimit` is one `period`, rounded up: within that many seconds the
//! caller can spend no more than the `r` it was told, because at most one
//! token arrives in the meantime and it arrives at the end. It is deliberately
//! not "seconds until the bucket is full", which on the registration bucket
//! would tell a client to wait fifty minutes for a token that is twelve seconds
//! away.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Response, StatusCode};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use governor::middleware::StateInformationMiddleware;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use tower::{Layer, Service, ServiceExt};
use tower_governor::governor::{Governor, GovernorConfig, GovernorConfigBuilder};
use tower_governor::key_extractor::KeyExtractor;
use tower_governor::GovernorLayer;
use tracing::{info, warn};

use crate::client_ip::ClientIpKeyExtractor;
use crate::ip_allowlist::{self, IpAllowlist};

// ============================================================================
// Budgets
// ============================================================================

/// A per-IP budget as `tower_governor` applies it: ONE token every `period`,
/// at most `burst` banked. `period` is a replenish period, not a rate.
///
/// It carries the name of the [`Budget`] it came from, which is what
/// `RateLimit-Policy` calls it. Every field is private, and outside tests a
/// `Limit` only comes from a budget ([`Budget::limit`],
/// [`Budget::default_limit`]) and cannot be changed after: every bucket the
/// service mounts is named after one of [`BUDGETS`] and sized by it, and the
/// headers and the manifest publish the numbers of the bucket itself, never a
/// copy (`every_governor_goes_through_the_policy` checks that `main.rs` sizes
/// each bucket with its budget's `limit()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limit {
    period: Duration,
    burst: u32,
    /// The name `RateLimit-Policy` and `RateLimit` give this budget. Two routes
    /// that share a bucket share the name, which is how a client learns that
    /// draining one drains the other (`/mcp` and `/settle`).
    name: &'static str,
}

impl Limit {
    const fn of(name: &'static str, period_ms: u64, burst: u32) -> Self {
        Self {
            period: Duration::from_millis(period_ms),
            burst,
            name,
        }
    }

    /// One token comes back every `period`: a replenish period, not a rate.
    pub fn period(&self) -> Duration {
        self.period
    }

    /// The most tokens the bucket holds.
    pub fn burst(&self) -> u32 {
        self.burst
    }

    /// A limit no budget sized, for tests; its headers call it `test`.
    #[cfg(test)]
    pub const fn every_ms(period_ms: u64, burst: u32) -> Self {
        Self::of("test", period_ms, burst)
    }

    /// A limit no budget sized, under `name`, for tests of the headers.
    #[cfg(test)]
    pub const fn named(name: &'static str, period_ms: u64, burst: u32) -> Self {
        Self::of(name, period_ms, burst)
    }

    /// `q`: the quota of one window, which is the burst.
    pub fn quota(&self) -> u64 {
        u64::from(self.burst)
    }

    /// `w`: the window over which `q` holds, `burst * period` rounded UP to a
    /// whole second (a longer window with the same quota is stricter, so the
    /// rounding never promises more than the bucket grants). At least 1.
    pub fn window_s(&self) -> u64 {
        ceil_secs(self.period.saturating_mul(self.burst))
    }

    /// `t`: one period, rounded up. See the module docs for why.
    pub fn reset_s(&self) -> u64 {
        ceil_secs(self.period)
    }

    /// The `RateLimit-Policy` value: `"<name>";q=<burst>;w=<window>`.
    pub fn policy_field(&self) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "\"{}\";q={};w={}",
            self.name,
            self.quota(),
            self.window_s()
        ))
        .expect("budget names are plain ASCII")
    }

    /// The `RateLimit` value for a caller with `remaining` tokens:
    /// `"<name>";r=<remaining>;t=<period>`.
    pub fn limit_field(&self, remaining: u64) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "\"{}\";r={};t={}",
            self.name,
            remaining,
            self.reset_s()
        ))
        .expect("budget names are plain ASCII")
    }

    /// Add `RateLimit-Policy`, and `RateLimit` when the bucket reported what is
    /// left (`x-ratelimit-remaining`, on the `200` and the `429` alike). A
    /// response the bucket could not key (no client address) carries only the
    /// policy: there is no bucket to report on.
    fn stamp(&self, headers: &mut HeaderMap) {
        let remaining = headers
            .get(GOVERNOR_REMAINING)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        headers.insert(RATELIMIT_POLICY, self.policy_field());
        if let Some(remaining) = remaining {
            headers.insert(RATELIMIT, self.limit_field(remaining));
        }
    }
}

/// Seconds, rounded up, never zero: `w` and `t` are non-zero integers in the
/// draft, and a sub-second period still means "wait before the next one".
fn ceil_secs(duration: Duration) -> u64 {
    let nanos = duration.as_nanos();
    let secs = nanos.div_ceil(1_000_000_000);
    u64::try_from(secs).unwrap_or(u64::MAX).max(1)
}

/// `RateLimit-Policy`: the quota a response is governed by.
pub const RATELIMIT_POLICY: HeaderName = HeaderName::from_static("ratelimit-policy");

/// `RateLimit`: what is left of that quota for this caller.
pub const RATELIMIT: HeaderName = HeaderName::from_static("ratelimit");

/// What tower_governor reports the caller's remaining tokens under, on the
/// `200` and on the `429` alike (`use_headers()`).
const GOVERNOR_REMAINING: &str = "x-ratelimit-remaining";

/// One per-IP budget: its default, and the two variables that override it.
#[derive(Debug)]
pub struct Budget {
    /// The name `GET /config` publishes it under, and `RateLimit-Policy` and
    /// `RateLimit` name it by: lowercase ASCII, digits and `-`, written
    /// unescaped into a Structured Field string.
    pub name: &'static str,
    /// What draws on it, in words, for `GET /config`.
    pub routes: &'static str,
    default_period_ms: u64,
    default_burst: u32,
    env_period_ms: &'static str,
    env_burst: &'static str,
}

impl Budget {
    pub const fn default_limit(&self) -> Limit {
        Limit::of(self.name, self.default_period_ms, self.default_burst)
    }

    /// The effective limit: each override that parses to a positive integer
    /// replaces its half of the default, anything else is ignored.
    pub fn limit(&self) -> Limit {
        self.limit_from(|var| std::env::var(var).ok())
    }

    fn limit_from(&self, lookup: impl Fn(&str) -> Option<String>) -> Limit {
        let period_ms = lookup(self.env_period_ms)
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(self.default_period_ms);
        let burst = lookup(self.env_burst)
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(self.default_burst);
        Limit::of(self.name, period_ms, burst)
    }
}

/// `/verify`, `/settle` and `POST /mcp`: 1 token every 2s, burst 30 (~30/min).
///
/// Each call burns RPC quota against the configured chain providers, which is
/// why this one stays tight. `/mcp` shares the SAME bucket (one config, cloned
/// `Arc`), because an `x402_settle` tool call costs the chain what
/// `POST /settle` does.
pub const VERIFY_SETTLE: Budget = Budget {
    name: "verify-settle",
    routes: "/verify, /settle, /receipts/*, /.well-known/receipt-keys.json, POST /mcp",
    default_period_ms: 2_000,
    default_burst: 30,
    env_period_ms: "VERIFY_SETTLE_RATE_PER_MS",
    env_burst: "VERIFY_SETTLE_RATE_BURST",
};

/// `POST /discovery/register` and the bazaar admin routes: 1 token every 12s,
/// burst 250.
///
/// The burst was 5, sized against a threat this endpoint does not pose:
/// `DiscoveryRegistry::register` parses the URL, runs the syntactic SSRF checks
/// and writes to the store -- `validate_resource` contains no `.await` at all,
/// and the only outbound fetching lives in the aggregator's own background
/// interval. The cost of the wrong number was measured: three days running, a
/// batch of ~200 registrations arrived at 06:00 UTC and 97% of it was rejected.
///
/// Raising the burst does NOT loosen the abuse ceiling: the sustained rate is
/// unchanged at one token every 12s, so a spammer could already push ~7200/day
/// with burst 5. The burst only decides whether a legitimate batch survives its
/// first minute. If outbound validation is ever added to the register path,
/// this number must come back down.
pub const DISCOVERY_REGISTER: Budget = Budget {
    name: "discovery-register",
    routes: "POST /discovery/register, /discovery/admin/*, POST /discovery/refresh",
    default_period_ms: 12_000,
    default_burst: 250,
    env_period_ms: "DISCOVERY_REGISTER_RATE_PER_MS",
    env_burst: "DISCOVERY_REGISTER_RATE_BURST",
};

/// Bazaar reads (`/discovery/resources`, `/discovery/stats`), `/transactions`,
/// `/api/stats` and the DX402 routes: 1 token every 200ms (~300/min), burst 120.
///
/// Cheap in-memory reads, and the point of a bazaar is that consumers page
/// through it: a 21k-item catalog is ~212 requests at the 100/page cap. An
/// earlier 30/min throttled exactly that (every 429 observed in production was
/// a paginating client), so the budget covers a full-catalog walk while still
/// cutting off a hammering loop.
pub const DISCOVERY_READ: Budget = Budget {
    name: "discovery-read",
    routes: "/discovery/resources, /discovery/stats, /discovery/attestation/*, /discovery/config, /transactions, /api/stats/*, /dx402/*",
    default_period_ms: 200,
    default_burst: 120,
    env_period_ms: "DISCOVERY_READ_RATE_PER_MS",
    env_burst: "DISCOVERY_READ_RATE_BURST",
};

/// `GET /events`: 1 token every 2s, burst 10.
///
/// A public, long-lived connection on the task that settles payments. The
/// subscriber cap (`X402_EVENTS_MAX_SUBSCRIBERS`) bounds how many are held at
/// once; this bounds how fast they can be opened, so a reconnect loop cannot
/// churn through admission slots. A browser `EventSource` reconnects rarely.
pub const EVENTS: Budget = Budget {
    name: "events",
    routes: "GET /events",
    default_period_ms: 2_000,
    default_burst: 10,
    env_period_ms: "EVENTS_RATE_PER_MS",
    env_burst: "EVENTS_RATE_BURST",
};

/// ERC-8004 identity reads: 1 token every 500ms (~120/min), burst 60.
///
/// Every cold `/identity/{network}/owner/{address}` costs a `balanceOf`, a
/// `totalSupply` and a Multicall3 scan against the shared RPC budget; one
/// client sweeping nine networks in parallel dragged the whole service's p99
/// from 0.4s to 11.6s (2026-08-29). Deliberately GENEROUS all the same: that
/// sweep ran ~21 req/min aggregated, so 120/min does not touch legitimate
/// traffic and only cuts off a runaway loop.
pub const IDENTITY_READ: Budget = Budget {
    name: "identity-read",
    routes: "/identity/*",
    default_period_ms: 500,
    default_burst: 60,
    env_period_ms: "IDENTITY_READ_RATE_PER_MS",
    env_burst: "IDENTITY_READ_RATE_BURST",
};

/// `/reputation`, `/blacklist`, `POST /escrow/state`, `/health/ready`,
/// `GET /config` and the 404 fallback: 1 token every 300ms (~200/min), burst
/// 100.
///
/// Each of the first three costs at least one RPC or contract read; none was
/// implicated in the 2026-08-29 incident, so this is preventive and argues for
/// staying generous. Deliberately its OWN bucket, not a share of
/// [`DISCOVERY_READ`]: that one is sized against bazaar pagination, and a
/// paginating bazaar client and a reputation caller from one IP should not
/// draw down the same budget.
pub const SECONDARY_READ: Budget = Budget {
    name: "secondary-read",
    routes:
        "/reputation/*, /blacklist, POST /escrow/state, /health/ready, /config, unknown paths (404)",
    default_period_ms: 300,
    default_burst: 100,
    env_period_ms: "SECONDARY_READS_RATE_PER_MS",
    env_burst: "SECONDARY_READS_RATE_BURST",
};

/// The HTML pages a person reads: 1 token every 500ms (~120 pages/min), burst
/// 60, one bucket for all of them.
///
/// Metered because `/` alone is ~245 KB served from the task that settles
/// payments. Generous because a reader fetches one document per navigation --
/// logos, sheet and fonts are separate, unmetered routes -- and what does get
/// near 60 is an office or a carrier NAT putting many readers behind one
/// address. The ceiling is sized against a loop, not against a reader.
pub const HUMAN_PAGES: Budget = Budget {
    name: "human-pages",
    routes: "/, /bazaar, /networks, /x402, /dx402, /erc8004, /integrar, /events/live, /stats",
    default_period_ms: 500,
    default_burst: 60,
    env_period_ms: "HUMAN_PAGES_RATE_PER_MS",
    env_burst: "HUMAN_PAGES_RATE_BURST",
};

/// The ERC-8004 writes (`/register`, `/feedback`, `/feedback/*`): 1 token every
/// 12s, burst 30.
///
/// Sized against thirty days of production write traffic counted as if every
/// write came from one address: at this burst the batches that succeeded are
/// served in full save a single request, which its 429's `retry-after` covers.
/// The writes that send a transaction are ALSO under the per-network daily cap
/// (`erc8004::daily_cap`), which no identity skips. The cap bounds how many
/// writes a network serves in a day, not what they cost: where a network has
/// a gas ceiling per transaction (`erc8004::max_gas`) that bounds each one,
/// and the worst day there is the cap x the transactions one write sends (a
/// registration sends more than one) x the ceiling x the gas price.
pub const ERC8004_WRITES: Budget = Budget {
    name: "erc8004-writes",
    routes: "POST /register, POST /feedback, POST /feedback/*",
    default_period_ms: 12_000,
    default_burst: 30,
    env_period_ms: "ERC8004_WRITES_RATE_PER_MS",
    env_burst: "ERC8004_WRITES_RATE_BURST",
};

/// Every per-IP budget on the service. `GET /config` publishes these, and a
/// governor in `main.rs` sized by anything else fails
/// `every_governor_goes_through_the_policy`.
pub const BUDGETS: [&Budget; 8] = [
    &VERIFY_SETTLE,
    &DISCOVERY_REGISTER,
    &DISCOVERY_READ,
    &EVENTS,
    &IDENTITY_READ,
    &SECONDARY_READ,
    &HUMAN_PAGES,
    &ERC8004_WRITES,
];

/// The one governor configuration type on the service. Private: nothing
/// outside this module can name it, so nothing outside can mount one.
type PolicyConfig = GovernorConfig<ClientIpKeyExtractor, StateInformationMiddleware>;

/// A per-address bucket, sized by a budget, that only [`RatePolicy::layer`] can
/// mount. Opaque on purpose: it is not a `GovernorConfig`, so a
/// `GovernorLayer` built from it -- a governor the stack does not skip -- does
/// not compile. Clone it to share the bucket between routers.
///
/// It keeps the [`Limit`] it was built with, so the headers a response carries
/// are the numbers that bucket enforces, never a restatement of them.
#[derive(Clone)]
pub struct Bucket {
    config: Arc<PolicyConfig>,
    limit: Limit,
}

/// A bucket per client address for `limit`. The only `GovernorConfigBuilder`
/// on the service.
///
/// Keyed on [`ClientIpKeyExtractor`], so a third party is the address the load
/// balancer appended. `use_headers()` makes the budget legible: a `200` carries
/// `x-ratelimit-limit` and `x-ratelimit-remaining`, not just the `429`.
pub fn config(limit: Limit) -> Bucket {
    Bucket {
        config: Arc::new(
            GovernorConfigBuilder::default()
                .period(limit.period)
                .burst_size(limit.burst)
                .key_extractor(ClientIpKeyExtractor)
                .use_headers()
                .finish()
                .expect("a policy budget has a non-zero period and burst"),
        ),
        limit,
    }
}

/// Which public door of the service a bucket guards: the two doors the
/// interop manifest names for this service (`endpoints.api`, `endpoints.mcp`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Door {
    /// Every HTTP route of the facilitator.
    Api,
    /// `POST /mcp`.
    Mcp,
}

impl Door {
    /// The manifest's name for this door (`rate_limits[].applies_to`).
    pub fn as_str(self) -> &'static str {
        match self {
            Door::Api => "api",
            Door::Mcp => "mcp",
        }
    }
}

/// A bucket mounted on one door. What the interop manifest publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mount {
    pub limit: Limit,
    pub door: Door,
}

/// Every bucket [`RatePolicy::layer_on`] mounted in this process, in mount
/// order.
///
/// Written while `main` assembles the router, before the first request is
/// served, and read by the manifest. A process-wide list rather than a value
/// threaded through `main`, because two of the buckets are mounted inside
/// `handlers` (`human_page_routes_governed`, `erc8004_write_governed`) and a
/// list `main` kept would have to be told about them by hand.
static MOUNTED: Mutex<Vec<Mount>> = Mutex::new(Vec::new());

/// The buckets mounted so far, each (limit, door) once, in mount order.
pub fn mounted() -> Vec<Mount> {
    MOUNTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn record(mount: Mount) {
    let mut all = MOUNTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !all.contains(&mount) {
        all.push(mount);
    }
}

// ============================================================================
// Stack identities
// ============================================================================

/// The header a stack service presents its key in.
pub const STACK_KEY_HEADER: &str = "x-uvd-stack-key";

/// Set on a response the policy served without charging a budget, naming the
/// service it recognized. What the read-only probe looks for.
pub const EXEMPT_HEADER: &str = "x-ratelimit-exempt";

/// Every key starts with this, so a leaked one is recognizable to a secret
/// scanner and a stray value is not mistaken for one.
pub const STACK_KEY_PREFIX: &str = "uvdsk_";

/// 32 random bytes in base64url without padding.
const STACK_KEY_MIN_SECRET_CHARS: usize = 43;
const STACK_KEY_MAX_SECRET_CHARS: usize = 128;

pub const ENV_STACK_SERVICES: &str = "UVD_STACK_SERVICES";
pub const ENV_STACK_KEY_SHA256_PREFIX: &str = "UVD_STACK_KEY_SHA256_";

/// The services a key may be configured for unless `UVD_STACK_SERVICES` says
/// otherwise. A name with no digest is listed as inactive and exempts nobody.
/// Emporium reads the bazaar with its own key (decision 144).
pub const DEFAULT_STACK_SERVICES: [&str; 5] = [
    "execution-market",
    "karmakadabra",
    "describe-net",
    "meshrelay",
    "emporium",
];

/// What a recognized stack identity and an allowlisted address skip: the
/// limits that are a rule we chose.
const EXEMPT_FROM: [&str; 2] = ["every budget under rateLimits", "overload.perClient"];

/// What nobody skips: the machine, the body deadline, the gas, the provider.
const NOT_EXEMPT_FROM: [&str; 4] = [
    "overload (the global ceiling)",
    "overload.bodyDeadlineMs",
    "erc8004DailyWriteCap",
    "the RPC provider throttle",
];

/// A rejected key is logged on the first rejection and then once every this
/// many, never with the value: a caller looping on a bad key must not become a
/// log line per request.
pub(crate) const REJECTED_LOG_EVERY: u64 = 100;

/// `UVD_STACK_KEY_SHA256_<SERVICE>`: the name upper-cased, `-` as `_`.
pub fn env_var_for(service: &str) -> String {
    format!(
        "{ENV_STACK_KEY_SHA256_PREFIX}{}",
        service.to_ascii_uppercase().replace('-', "_")
    )
}

struct StackService {
    name: Arc<str>,
    digests: Vec<[u8; 32]>,
}

/// The stack services and the digests of the keys each may present.
///
/// `Debug` prints names and counts, never a digest.
pub struct StackIdentities {
    services: Vec<StackService>,
    rejected: AtomicU64,
}

impl std::fmt::Debug for StackIdentities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_map();
        for service in &self.services {
            list.entry(&&*service.name, &service.digests.len());
        }
        list.finish()
    }
}

impl StackIdentities {
    /// Nobody is exempt.
    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            services: Vec::new(),
            rejected: AtomicU64::new(0),
        }
    }

    pub fn from_env() -> Self {
        Self::from_lookup(|var| std::env::var(var).ok())
    }

    /// Read the service list and each service's digests through `lookup`.
    ///
    /// Private: production reads the environment ([`Self::from_env`]), and a
    /// second set of identities built elsewhere is how a governor ends up
    /// exempting nobody. Tests in this module call it directly.
    ///
    /// Every problem is logged by service and variable name, never by value: a
    /// digest is not a key, but a raw key pasted into the wrong variable is,
    /// and it must not reach a log line on its way to being rejected.
    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let names: Vec<String> = match lookup(ENV_STACK_SERVICES) {
            Some(raw) => raw
                .split(',')
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .collect(),
            None => DEFAULT_STACK_SERVICES
                .iter()
                .map(|n| n.to_string())
                .collect(),
        };
        let mut services: Vec<StackService> = Vec::new();
        for name in names {
            if !valid_service_name(&name) {
                warn!(
                    variable = ENV_STACK_SERVICES,
                    "stack service name skipped: use 1-40 characters of a-z, 0-9 and '-'"
                );
                continue;
            }
            if services.iter().any(|s| *s.name == *name) {
                continue;
            }
            let var = env_var_for(&name);
            let mut digests: Vec<[u8; 32]> = Vec::new();
            for (position, entry) in lookup(&var)
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|e| !e.is_empty())
                .enumerate()
            {
                let Some(digest) = parse_digest(entry) else {
                    warn!(
                        service = %name,
                        variable = %var,
                        position,
                        "stack key digest skipped: not 64 hex characters (a SHA-256)"
                    );
                    continue;
                };
                let claimed = services
                    .iter()
                    .any(|s| s.digests.iter().any(|d| bool::from(d.ct_eq(&digest))));
                if claimed || digests.contains(&digest) {
                    warn!(
                        service = %name,
                        variable = %var,
                        position,
                        "stack key digest skipped: already configured"
                    );
                    continue;
                }
                digests.push(digest);
            }
            services.push(StackService {
                name: Arc::from(name.as_str()),
                digests,
            });
        }
        let identities = Self {
            services,
            rejected: AtomicU64::new(0),
        };
        info!(
            active = identities.active(),
            services = ?identities,
            "stack identities configured (digest count per service)"
        );
        identities
    }

    /// How many services have at least one key configured.
    pub fn active(&self) -> usize {
        self.services
            .iter()
            .filter(|s| !s.digests.is_empty())
            .count()
    }

    /// The service a request's `X-UVD-Stack-Key` belongs to, or `None`.
    ///
    /// `None` -- a third party -- unless there is exactly one header line, it
    /// is a well-formed key, and the SHA-256 of its exact bytes equals a
    /// configured digest. Every configured digest is compared, in constant
    /// time, whatever matches first. Logs nothing: [`admit`] logs rejections,
    /// once per request, with the caller's address.
    pub fn authenticate(&self, headers: &HeaderMap) -> Option<Arc<str>> {
        match self.presented(headers) {
            Presented::Recognized(service) => Some(service),
            Presented::Absent | Presented::Rejected => None,
        }
    }

    fn presented(&self, headers: &HeaderMap) -> Presented {
        let mut lines = headers.get_all(STACK_KEY_HEADER).iter();
        let Some(presented) = lines.next() else {
            return Presented::Absent;
        };
        if self.active() == 0 {
            return Presented::Absent;
        }
        let one_line = lines.next().is_none();
        let key = presented.as_bytes();
        let found = if one_line && well_formed(key) {
            let digest: [u8; 32] = Sha256::digest(key).into();
            let mut found: Option<&StackService> = None;
            for service in &self.services {
                for configured in &service.digests {
                    if bool::from(configured.ct_eq(&digest)) {
                        found = Some(service);
                    }
                }
            }
            found
        } else {
            None
        };
        match found {
            Some(service) => Presented::Recognized(Arc::clone(&service.name)),
            None => Presented::Rejected,
        }
    }

    /// Log a rejected key by who sent it and where -- the first one, then one in
    /// every [`REJECTED_LOG_EVERY`] -- never by its value. An allowlisted
    /// address is not named either: a listed address never reaches a log.
    fn note_rejected(&self, client: Option<IpAddr>, allowlisted: bool, path: &str) {
        let rejected = self.rejected.fetch_add(1, Ordering::Relaxed) + 1;
        if rejected == 1 || rejected.is_multiple_of(REJECTED_LOG_EVERY) {
            let client = match client {
                Some(_) if allowlisted => "allowlisted (withheld)".to_string(),
                Some(ip) => ip.to_string(),
                None => "unknown".to_string(),
            };
            warn!(
                rejected,
                client_ip = %client,
                path = %path,
                "X-UVD-Stack-Key presented but not recognized: the caller is \
                 charged as a third party"
            );
        }
    }

    /// What `GET /config` says about the identities: names, whether each is
    /// active and how many digests it holds. Never a digest.
    pub fn summary(&self) -> Value {
        json!({
            "header": "X-UVD-Stack-Key",
            "active": self.active(),
            "services": self
                .services
                .iter()
                .map(|s| json!({
                    "name": &*s.name,
                    "active": !s.digests.is_empty(),
                    "credentials": s.digests.len(),
                }))
                .collect::<Vec<_>>(),
            "exemptFrom": EXEMPT_FROM,
            "notExemptFrom": NOT_EXEMPT_FROM,
            // Without its key a stack service is refused on these, not only throttled.
            "requiredBy": crate::handlers::STACK_ONLY_WRITES
                .iter()
                .map(|(route, _)| format!("POST {route}"))
                .collect::<Vec<_>>(),
            "configuration": format!(
                "{ENV_STACK_SERVICES} (service names, default {}) and \
                 {ENV_STACK_KEY_SHA256_PREFIX}<SERVICE> (comma-separated SHA-256 hex digests \
                 of the keys; empty revokes the service)",
                DEFAULT_STACK_SERVICES.join(",")
            ),
        })
    }
}

/// What a request's `X-UVD-Stack-Key` turned out to be.
enum Presented {
    /// No header, or no identity configured: an ordinary caller.
    Absent,
    Recognized(Arc<str>),
    /// A header that authenticates nobody: charged as a third party, and logged.
    Rejected,
}

fn valid_service_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn parse_digest(entry: &str) -> Option<[u8; 32]> {
    if entry.len() != 64 {
        return None;
    }
    let mut digest = [0u8; 32];
    hex::decode_to_slice(entry, &mut digest).ok()?;
    Some(digest)
}

/// `uvdsk_` and 43 to 128 base64url characters. Checked before hashing so a
/// short or improvised value can never authenticate, whatever its digest.
fn well_formed(key: &[u8]) -> bool {
    let Some(secret) = key.strip_prefix(STACK_KEY_PREFIX.as_bytes()) else {
        return false;
    };
    (STACK_KEY_MIN_SECRET_CHARS..=STACK_KEY_MAX_SECRET_CHARS).contains(&secret.len())
        && secret
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

// ============================================================================
// The layer every governor is mounted through
// ============================================================================

/// The policy: which callers skip the per-IP budgets -- a recognized stack
/// identity, or a client address on the IP allowlist.
#[derive(Clone)]
pub struct RatePolicy {
    stack: Arc<StackIdentities>,
    allowlist: Arc<IpAllowlist>,
}

impl RatePolicy {
    /// Private for the same reason as [`StackIdentities::from_lookup`]: outside
    /// this module the only policy is the one read from the environment, so a
    /// governor mounted with a second, empty one does not compile. The
    /// allowlist starts disabled; [`Self::from_env`] is what turns it on.
    fn new(stack: StackIdentities) -> Self {
        Self {
            stack: Arc::new(stack),
            allowlist: Arc::new(IpAllowlist::disabled()),
        }
    }

    /// Nobody is exempt: every caller is charged to its address.
    #[cfg(test)]
    pub fn none() -> Self {
        Self::new(StackIdentities::none())
    }

    /// This policy with an allowlist read once from `raw`, for tests.
    #[cfg(test)]
    pub fn with_allowlist(self, raw: &str) -> Self {
        Self {
            allowlist: Arc::new(IpAllowlist::for_tests(raw)),
            ..self
        }
    }

    /// A policy whose `(service, key)` pairs are recognized, for tests outside
    /// this module that need the stack on a production router.
    #[cfg(test)]
    pub fn for_tests(keys: &[(&str, &str)]) -> Self {
        let vars: HashMap<String, String> = keys
            .iter()
            .map(|(service, key)| {
                let digest = hex::encode(Sha256::digest(key.as_bytes()));
                (env_var_for(service), digest)
            })
            .collect();
        Self::new(StackIdentities::from_lookup(|var| vars.get(var).cloned()))
    }

    /// The identities and the allowlist the environment configures. The
    /// allowlist stays empty until `main` spawns its refresher.
    pub fn from_env() -> Self {
        Self {
            allowlist: Arc::new(IpAllowlist::from_env()),
            ..Self::new(StackIdentities::from_env())
        }
    }

    pub fn stack(&self) -> &StackIdentities {
        &self.stack
    }

    /// The same identities, shared: for a layer that outlives this value.
    pub fn stack_shared(&self) -> Arc<StackIdentities> {
        Arc::clone(&self.stack)
    }

    pub fn allowlist(&self) -> &Arc<IpAllowlist> {
        &self.allowlist
    }

    /// The governor for `bucket` on the API door, which a recognized stack
    /// identity skips. Built with the service's JSON `429`
    /// (`handlers::rate_limit_error`).
    pub fn layer(&self, bucket: &Bucket) -> PolicyLayer {
        self.layer_on(bucket, Door::Api)
    }

    /// The governor for `bucket` on `door`. Records the mount for the interop
    /// manifest; every response it charges to the bucket names it in
    /// `RateLimit-Policy`.
    pub fn layer_on(&self, bucket: &Bucket, door: Door) -> PolicyLayer {
        record(Mount {
            limit: bucket.limit,
            door,
        });
        PolicyLayer {
            governor: GovernorLayer::new(Arc::clone(&bucket.config))
                .error_handler(crate::handlers::rate_limit_error),
            stack: Arc::clone(&self.stack),
            allowlist: Arc::clone(&self.allowlist),
            limit: bucket.limit,
        }
    }

    /// `routes` under a bucket of their own sized `limit`.
    pub fn govern<S>(&self, routes: Router<S>, limit: Limit) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        routes.layer(self.layer(&config(limit)))
    }
}

/// A `GovernorLayer` that a recognized stack identity, or an allowlisted
/// address, goes around.
///
/// Built around the governor rather than inside it: a key extractor can only
/// choose a bucket, and a bucket of its own would still refuse the stack past
/// its burst. This keeps both services -- the governed one and the bare one it
/// wraps -- and picks per request.
///
/// A response charged to the bucket is stamped with `RateLimit-Policy` and
/// `RateLimit` here, OUTSIDE the governor, so the governor's own `429` carries
/// them too. An exempt response is charged to nothing and is stamped
/// `x-ratelimit-exempt` instead: the service's name, or
/// [`ip_allowlist::EXEMPT_AS`].
#[derive(Clone)]
pub struct PolicyLayer {
    governor: GovernorLayer<ClientIpKeyExtractor, StateInformationMiddleware, Body>,
    stack: Arc<StackIdentities>,
    allowlist: Arc<IpAllowlist>,
    limit: Limit,
}

impl<S: Clone> Layer<S> for PolicyLayer {
    type Service = PolicyService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        PolicyService {
            governed: self.governor.layer(inner.clone()),
            bare: inner,
            stack: Arc::clone(&self.stack),
            allowlist: Arc::clone(&self.allowlist),
            limit: self.limit,
        }
    }
}

#[derive(Clone)]
pub struct PolicyService<S> {
    governed: Governor<ClientIpKeyExtractor, StateInformationMiddleware, S, Body>,
    bare: S,
    stack: Arc<StackIdentities>,
    allowlist: Arc<IpAllowlist>,
    limit: Limit,
}

/// Whether `headers` are a browser's: a cross-origin request always carries
/// `Origin`, and a current browser sends `Sec-Fetch-Site` on every request.
/// The operator's tools (`curl`, scripts, tests) send neither. An address on
/// the allowlist is exempt only for those tools, so the exemption is never
/// spent nor seen by a web page its owner happens to open.
fn sent_by_a_browser(headers: &HeaderMap) -> bool {
    headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site")
}

/// Whether `request` comes from an address on `allowlist`: the address the
/// budgets key on, so only the entry the load balancer appended counts --
/// and never when a browser sent it ([`sent_by_a_browser`]).
fn allowlisted(allowlist: &IpAllowlist, request: &Request) -> bool {
    !allowlist.is_empty()
        && !sent_by_a_browser(request.headers())
        && ClientIpKeyExtractor
            .extract(request)
            .is_ok_and(|ip| allowlist.contains(ip))
}

impl<S> Service<Request> for PolicyService<S>
where
    S: Service<Request, Response = Response<Body>, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

    /// Always ready: `oneshot` polls whichever clone serves the call.
    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut request: Request) -> Self::Future {
        charge(&mut request, self.limit.name);
        let exempt = self.stack.authenticate(request.headers()).or_else(|| {
            allowlisted(&self.allowlist, &request).then(|| Arc::from(ip_allowlist::EXEMPT_AS))
        });
        match exempt {
            Some(service) => {
                let bare = self.bare.clone();
                Box::pin(async move {
                    let mut response = bare.oneshot(request).await?;
                    if let Ok(value) = HeaderValue::from_str(&service) {
                        response
                            .headers_mut()
                            .insert(HeaderName::from_static(EXEMPT_HEADER), value);
                    }
                    Ok(response)
                })
            }
            None => {
                let governed = self.governed.clone();
                let limit = self.limit;
                Box::pin(async move {
                    let mut response = governed.oneshot(request).await?;
                    limit.stamp(response.headers_mut());
                    Ok(response)
                })
            }
        }
    }
}

/// The budget whose layer a request went through, set on the request by
/// [`PolicyService`] -- whether it charged the caller or exempted it.
///
/// A route answers to ONE bucket. Under two [`PolicyLayer`]s a request would
/// be charged twice, and since the outer layer stamps last, a refusal by the
/// inner bucket would go out with the outer bucket's `RateLimit-Policy` and a
/// `RateLimit` that says tokens are left. Nothing in the types stops a second
/// `.layer(policy.layer(..))` over a route, so the second layer to see a
/// request says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charged(pub &'static str);

/// Mark `request` as charged to `name`. A request already marked went through
/// another rate-limit layer first: that is logged as an error with both names,
/// and in a debug build it panics, so a test or a local run finds it. A release
/// build carries on: a guard never takes the facilitator down.
fn charge(request: &mut Request, name: &'static str) {
    if let Some(Charged(first)) = request.extensions_mut().insert(Charged(name)) {
        tracing::error!(
            first,
            second = name,
            "a request went through two rate-limit layers: a governor is mounted twice on this route"
        );
        if cfg!(debug_assertions) {
            panic!("a request went through two rate-limit layers: `{first}` and then `{name}`");
        }
    }
}

// ============================================================================
// Admission: the per-address ceiling, the body deadline, the machine's ceiling
// ============================================================================

pub const ENV_MAX_INFLIGHT_REQUESTS: &str = "MAX_INFLIGHT_REQUESTS";

/// Requests one task handles at once before it sheds with `503`.
///
/// Sized against the task, not against traffic: 1 vCPU and 2 GB (tfvars), a
/// body capped at 64 KiB, and a measured load two orders of magnitude below
/// this (216 settles in four hours, 2026-08-20). At 512 the bodies alone fit
/// in 32 MiB, so the ceiling is reached by a flood, never by a busy day.
pub const DEFAULT_MAX_INFLIGHT_REQUESTS: usize = 512;

pub const ENV_MAX_INFLIGHT_PER_CLIENT: &str = "MAX_INFLIGHT_PER_CLIENT";

/// Requests one client address may have in flight at once before it is
/// answered `429`.
///
/// So that one address cannot fill the machine's ceiling for everybody: at 32,
/// sixteen addresses are needed to reach 512. A person, an integrator or a NAT
/// with this many requests open at once is already past every budget's burst
/// save the bazaar's. A recognized stack identity skips it: Execution Market
/// relays the whole stack from a handful of addresses, and a per-address limit
/// is a rule we chose, not the machine's capacity.
pub const DEFAULT_MAX_INFLIGHT_PER_CLIENT: usize = 32;

pub const ENV_REQUEST_BODY_DEADLINE_MS: &str = "REQUEST_BODY_DEADLINE_MS";

/// The time a request body has, in total, to arrive once its headers have.
///
/// A TOTAL deadline, not an idle timeout between frames: one reset on every
/// frame is held open indefinitely by a body sent one byte at a time. Every
/// body this service accepts is a JSON document under 64 KiB that a client
/// writes in one go, so five seconds is generous; past it the request is
/// answered `408` and its connection closed.
pub const DEFAULT_BODY_DEADLINE_MS: u64 = 5_000;

/// What a shed or throttled request is told to wait. One second: slots clear
/// as fast as the requests in flight finish.
pub const OVERLOAD_RETRY_AFTER_SECS: u64 = 1;

/// Paths admission never refuses. `/health` is the load balancer's liveness
/// probe: failing it on a busy task would have ECS replace a task that is
/// working, and take its capacity with it.
const ADMISSION_EXEMPT_PATHS: [&str; 1] = ["/health"];

/// Admission to the task, before any route runs, in this order:
///
/// 1. **Per address** ([`DEFAULT_MAX_INFLIGHT_PER_CLIENT`], `429
///    too_many_concurrent_requests`): third parties only; a recognized stack
///    identity and an allowlisted address skip it.
/// 2. **The body**, read whole within [`DEFAULT_BODY_DEADLINE_MS`] (`408
///    request_timeout`), for every caller. Nothing global is held meanwhile.
/// 3. **The machine** ([`DEFAULT_MAX_INFLIGHT_REQUESTS`], `503 overloaded`): one
///    counter for every caller, stack included. The slot is taken only now, so
///    an upload that never finishes holds none, and it is held until the
///    response is produced -- not while a streamed body is written, so an open
///    `/events` stream holds none either (its own cap is
///    `X402_EVENTS_MAX_SUBSCRIBERS`).
#[derive(Clone)]
pub struct Admission {
    permits: Arc<Semaphore>,
    max: usize,
    per_client: Arc<Mutex<HashMap<IpAddr, usize>>>,
    max_per_client: usize,
    body_deadline: Duration,
    stack: Arc<StackIdentities>,
    allowlist: Arc<IpAllowlist>,
}

impl Admission {
    /// Every limit is at least 1 and the deadline at least 1 ms.
    pub fn new(
        policy: &RatePolicy,
        max: usize,
        max_per_client: usize,
        body_deadline: Duration,
    ) -> Self {
        let max = max.max(1);
        Self {
            permits: Arc::new(Semaphore::new(max)),
            max,
            per_client: Arc::new(Mutex::new(HashMap::new())),
            max_per_client: max_per_client.max(1),
            body_deadline: body_deadline.max(Duration::from_millis(1)),
            stack: Arc::clone(&policy.stack),
            allowlist: Arc::clone(&policy.allowlist),
        }
    }

    pub fn from_env(policy: &RatePolicy) -> Self {
        let max = positive_env(ENV_MAX_INFLIGHT_REQUESTS, DEFAULT_MAX_INFLIGHT_REQUESTS);
        let max_per_client =
            positive_env(ENV_MAX_INFLIGHT_PER_CLIENT, DEFAULT_MAX_INFLIGHT_PER_CLIENT);
        let body_deadline_ms = positive_env(ENV_REQUEST_BODY_DEADLINE_MS, DEFAULT_BODY_DEADLINE_MS);
        info!(
            max_inflight_requests = max,
            max_inflight_per_client = max_per_client,
            body_deadline_ms,
            "admission configured: per-address ceiling, body deadline, global ceiling"
        );
        Self::new(
            policy,
            max,
            max_per_client,
            Duration::from_millis(body_deadline_ms),
        )
    }

    pub fn max(&self) -> usize {
        self.max
    }

    pub fn max_per_client(&self) -> usize {
        self.max_per_client
    }

    pub fn body_deadline(&self) -> Duration {
        self.body_deadline
    }

    /// A slot for `client`, or `None` when it already has its maximum in flight.
    fn enter(&self, client: IpAddr) -> Option<ClientSlot> {
        let mut counts = self.per_client.lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.entry(client).or_insert(0);
        if *count >= self.max_per_client {
            return None;
        }
        *count += 1;
        Some(ClientSlot {
            counts: Arc::clone(&self.per_client),
            client,
        })
    }
}

/// One request in flight for one address; given back when dropped, however
/// the request ends (answered, refused, or its connection gone).
struct ClientSlot {
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    client: IpAddr,
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = counts.get_mut(&self.client) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.client);
            }
        }
    }
}

/// A positive integer from `var`, or `default` (with a warning if it was set).
fn positive_env<T>(var: &str, default: T) -> T
where
    T: std::str::FromStr + PartialOrd + Default + std::fmt::Display + Copy,
{
    match std::env::var(var) {
        Ok(raw) => match raw.trim().parse::<T>() {
            Ok(n) if n > T::default() => n,
            _ => {
                warn!(variable = var, default = %default, "not a positive integer; the default applies");
                default
            }
        },
        Err(_) => default,
    }
}

/// The outermost policy middleware; see [`Admission`] for what it enforces and
/// in which order. Mounted inside the tracing layer so a refusal is logged with
/// its status.
///
/// It also marks `X-UVD-Stack-Key` sensitive before anything else sees the
/// request, so a `Debug` of the headers anywhere below prints `Sensitive`
/// instead of the key, and it is where a rejected key is logged -- once per
/// request, with the caller's address and path, never the value.
pub async fn admit(
    State(admission): State<Admission>,
    mut request: Request,
    next: Next,
) -> axum::response::Response {
    mark_stack_key_sensitive(request.headers_mut());
    if ADMISSION_EXEMPT_PATHS.contains(&request.uri().path()) {
        return next.run(request).await;
    }

    let client = ClientIpKeyExtractor.extract(&request).ok();
    // On the list decides what a log may name; exempt, also who sent it.
    let listed = client.is_some_and(|ip| admission.allowlist.contains(ip));
    let allowlisted = listed && !sent_by_a_browser(request.headers());
    let presented = admission.stack.presented(request.headers());
    if matches!(presented, Presented::Rejected) {
        admission
            .stack
            .note_rejected(client, listed, request.uri().path());
    }
    let _client_slot = match (&presented, client) {
        (Presented::Recognized(_), _) | (_, None) => None,
        (_, Some(_)) if allowlisted => None,
        (_, Some(ip)) => match admission.enter(ip) {
            Some(slot) => Some(slot),
            None => return too_many_concurrent(),
        },
    };

    let (parts, body) = request.into_parts();
    let whole = axum::body::to_bytes(body, usize::MAX);
    let bytes = match tokio::time::timeout(admission.body_deadline, whole).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => return unreadable_body(&error),
        Err(_) => return body_timeout(admission.body_deadline),
    };
    let request = Request::from_parts(parts, Body::from(bytes));

    let Ok(_slot) = Arc::clone(&admission.permits).try_acquire_owned() else {
        return overloaded();
    };
    next.run(request).await
}

fn mark_stack_key_sensitive(headers: &mut HeaderMap) {
    if let header::Entry::Occupied(mut entry) = headers.entry(STACK_KEY_HEADER) {
        for value in entry.iter_mut() {
            value.set_sensitive(true);
        }
    }
}

fn refusal(status: StatusCode, body: Value) -> axum::response::Response {
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(OVERLOAD_RETRY_AFTER_SECS),
    );
    response
}

fn overloaded() -> axum::response::Response {
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "The facilitator is at its ceiling of concurrent requests",
            "code": "overloaded",
            "hint": "Retry after the number of seconds in the `retry-after` header. This \
                     ceiling is the machine's capacity, shared by every caller; no \
                     credential exempts it.",
        }),
    )
}

fn too_many_concurrent() -> axum::response::Response {
    refusal(
        StatusCode::TOO_MANY_REQUESTS,
        json!({
            "error": "Too many requests in flight from this address",
            "code": "too_many_concurrent_requests",
            "hint": "Wait for a response before sending more, or retry after the number of \
                     seconds in the `retry-after` header. The limit is per client IP; \
                     GET /config publishes it.",
        }),
    )
}

fn body_timeout(deadline: Duration) -> axum::response::Response {
    let body = json!({
        "error": format!(
            "The request body did not arrive within {} ms",
            deadline.as_millis()
        ),
        "code": "request_timeout",
        "hint": "Send the whole body with the headers and resend the request; nothing was done.",
    });
    let mut response = (StatusCode::REQUEST_TIMEOUT, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

fn unreadable_body(error: &axum::Error) -> axum::response::Response {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.is::<http_body_util::LengthLimitError>() {
            let body = json!({
                "error": "The request body is larger than this service accepts",
                "code": "payload_too_large",
                "hint": "Request bodies are JSON documents of at most 64 KiB.",
            });
            return (StatusCode::PAYLOAD_TOO_LARGE, Json(body)).into_response();
        }
        source = current.source();
    }
    let body = json!({
        "error": "The request body could not be read",
        "code": "invalid_request_body",
        "hint": "Resend the request with the whole body.",
    });
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

// ============================================================================
// GET /config
// ============================================================================

/// The effective policy, as `GET /config` publishes it: every budget with its
/// default, its override variables and the value in force; the stack identities
/// by name; the in-flight ceiling; and the ERC-8004 daily write cap when the
/// writes are mounted, with the gas ceilings per write the process holds them
/// to (`erc8004::max_gas::global`); and the gas ceiling of every EVM
/// transaction per network and call (`chain::gas_ceiling::global`). Never a
/// key or a digest.
pub fn document(
    policy: &RatePolicy,
    admission: &Admission,
    daily_cap: Option<&crate::erc8004::daily_cap::DailyWriteCap>,
) -> Value {
    document_from(
        policy,
        admission,
        daily_cap,
        crate::erc8004::max_gas::global(),
        crate::chain::gas_ceiling::global(),
        |var| std::env::var(var).ok(),
    )
}

/// [`document`], reading each budget's overrides through `lookup` -- the same
/// lookup [`Budget::limit_from`] takes, so a test can put an override in force
/// and see `/config` publish it -- and publishing the gas ceilings of
/// `max_gas` and of `gas_ceilings`.
pub fn document_from(
    policy: &RatePolicy,
    admission: &Admission,
    daily_cap: Option<&crate::erc8004::daily_cap::DailyWriteCap>,
    max_gas: &crate::erc8004::max_gas::GasCeilings,
    gas_ceilings: &crate::chain::gas_ceiling::GasCeilings,
    lookup: impl Fn(&str) -> Option<String>,
) -> Value {
    let budgets: Vec<Value> = BUDGETS
        .iter()
        .map(|budget| {
            let effective = budget.limit_from(&lookup);
            let default = budget.default_limit();
            json!({
                "name": budget.name,
                "routes": budget.routes,
                "periodMs": effective.period.as_millis() as u64,
                "burst": effective.burst,
                "default": {
                    "periodMs": default.period.as_millis() as u64,
                    "burst": default.burst,
                },
                "env": [budget.env_period_ms, budget.env_burst],
            })
        })
        .collect();
    let daily = match daily_cap {
        Some(cap) => {
            let (default, per_network) = cap.configured();
            json!({
                "mounted": true,
                "defaultPerNetwork": default,
                "perNetwork": per_network
                    .into_iter()
                    .map(|(network, limit)| (network.to_string(), json!(limit)))
                    .collect::<serde_json::Map<String, Value>>(),
                "counts": "writes that sent a transaction, per network per UTC day (one write can send more than one: a registration's mint and its delivery count once)",
                "refusal": { "status": 429, "code": "erc8004_daily_write_limit" },
                "appliesTo": "every caller, stack identities included: it bounds how many writes the facilitator pays gas for, not what they cost (maxGasPerWrite bounds each transaction where it is set)",
                "maxGasPerWrite": max_gas_document(max_gas),
            })
        }
        None => json!({ "mounted": false }),
    };
    json!({
        "rateLimits": {
            "keyedOn": "client IP: the last X-Forwarded-For entry, else the TCP peer",
            "refusal": { "status": 429, "code": "rate_limited" },
            "appliesTo": "third parties; a recognized stack identity or an allowlisted address skips every budget (an allowlisted address not when a browser sends the request: Origin or Sec-Fetch-Site)",
            "budgets": budgets,
        },
        "stackIdentities": policy.stack().summary(),
        "ipAllowlist": allowlist_document(policy.allowlist()),
        "overload": {
            "maxInflightRequests": admission.max(),
            "env": ENV_MAX_INFLIGHT_REQUESTS,
            "refusal": { "status": 503, "code": "overloaded", "retryAfterSecs": OVERLOAD_RETRY_AFTER_SECS },
            "appliesTo": "every caller, stack identities included: it is the machine's capacity",
            "slotTakenAfterTheBody": true,
            "neverShed": ADMISSION_EXEMPT_PATHS,
            "perClient": {
                "maxInflightRequests": admission.max_per_client(),
                "env": ENV_MAX_INFLIGHT_PER_CLIENT,
                "keyedOn": "client IP: the last X-Forwarded-For entry, else the TCP peer",
                "refusal": { "status": 429, "code": "too_many_concurrent_requests", "retryAfterSecs": OVERLOAD_RETRY_AFTER_SECS },
                "appliesTo": "third parties; a recognized stack identity or an allowlisted address skips it (a per-address limit is policy, not hardware; an allowlisted address not when a browser sends the request)",
            },
            "bodyDeadlineMs": admission.body_deadline().as_millis() as u64,
            "bodyDeadlineEnv": ENV_REQUEST_BODY_DEADLINE_MS,
            "bodyRefusal": { "status": 408, "code": "request_timeout" },
            "bodyDeadlineAppliesTo": "every caller, stack identities included: the whole body, not the gap between two bytes",
        },
        "erc8004DailyWriteCap": daily,
        "evmGasCeilings": gas_ceilings_document(gas_ceilings),
        "eip6492Sponsorship": crate::chain::eip6492_sponsor::global().document(),
    })
}

/// What `GET /config` says about the gas ceiling of each ERC-8004 transaction
/// (`erc8004::max_gas`): the ceilings `max_gas` holds.
fn max_gas_document(max_gas: &crate::erc8004::max_gas::GasCeilings) -> Value {
    use crate::erc8004::max_gas::{ENV_MAX_GAS_PREFIX, GAS_OVER_LIMIT_CODE};
    json!({
        "perNetwork": max_gas
            .configured()
            .into_iter()
            .map(|(network, gas)| (network.to_string(), json!(gas)))
            .collect::<serde_json::Map<String, Value>>(),
        "otherNetworks": "no ERC-8004 ceiling; each write is still held to its call's ceiling in evmGasCeilings",
        "env": format!("{ENV_MAX_GAS_PREFIX}<NETWORK>"),
        "refusal": { "status": 400, "errorCode": GAS_OVER_LIMIT_CODE },
        "withoutAnEstimate": "sent with the ceiling as its gas limit",
    })
}

/// What `GET /config` says about the gas ceiling of every EVM transaction the
/// facilitator pays for (`chain::gas_ceiling`): the ceiling in force per
/// network and per call.
fn gas_ceilings_document(gas_ceilings: &crate::chain::gas_ceiling::GasCeilings) -> Value {
    use crate::chain::gas_ceiling::{ENV_PREFIX, GAS_OVER_LIMIT_CODE};
    json!({
        "perNetwork": gas_ceilings
            .configured()
            .into_iter()
            .map(|(network, kinds)| {
                let kinds: serde_json::Map<String, Value> = kinds
                    .into_iter()
                    .map(|(kind, gas)| (kind.as_str().to_string(), json!(gas)))
                    .collect();
                (network.to_string(), Value::Object(kinds))
            })
            .collect::<serde_json::Map<String, Value>>(),
        "env": format!("{ENV_PREFIX}<CALL>_<NETWORK>"),
        "refusal": {
            "status": 400,
            "error": GAS_OVER_LIMIT_CODE,
            "erc8004ErrorCode": crate::erc8004::max_gas::GAS_OVER_LIMIT_CODE,
        },
        "gasLimit": "the estimate (plus a quarter on payment and relay sends), never above the ceiling",
        "withoutAnEstimate": "sent with the ceiling as its gas limit",
        "erc8004": "a write the facilitator signs as itself is held to the lower of this and erc8004DailyWriteCap.maxGasPerWrite",
    })
}

/// What `GET /config` says about the IP allowlist: its state, by count, and
/// what it exempts from. Never an address.
fn allowlist_document(allowlist: &IpAllowlist) -> Value {
    let mut document = allowlist.summary();
    document["exemptFrom"] = json!(EXEMPT_FROM);
    document["notExemptFrom"] = json!(NOT_EXEMPT_FROM);
    document
}

/// `GET /config`, serving `document` as computed at startup, except for the
/// IP allowlist of `policy`, which is re-read from its secret while the task
/// runs and is published as it stands at each request.
pub fn config_routes(document: Value, policy: &RatePolicy) -> Router {
    let document = Arc::new(document);
    let allowlist = Arc::clone(&policy.allowlist);
    Router::new().route(
        "/config",
        get(move || {
            let document = Arc::clone(&document);
            let allowlist = Arc::clone(&allowlist);
            async move {
                let mut document = (*document).clone();
                document["ipAllowlist"] = allowlist_document(&allowlist);
                Json(document)
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;
    use axum::routing::any;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// A well-formed key: `uvdsk_` and `seed` repeated to 43 characters.
    fn key(seed: &str) -> String {
        let body: String = seed.chars().cycle().take(43).collect();
        format!("{STACK_KEY_PREFIX}{body}")
    }

    fn digest_hex(key: &str) -> String {
        hex::encode(Sha256::digest(key.as_bytes()))
    }

    fn em_key() -> String {
        key("ExecutionMarket")
    }

    fn kk_key() -> String {
        key("KarmaKadabra")
    }

    /// Identities read from `vars` as if they were the environment.
    fn identities(vars: &[(&str, String)]) -> StackIdentities {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        StackIdentities::from_lookup(|var| vars.get(var).cloned())
    }

    /// Execution Market and KarmaKadabra configured, the other two listed but
    /// inactive -- the shape production will have after the keys go in.
    fn stack_policy() -> RatePolicy {
        RatePolicy::new(identities(&[
            (
                "UVD_STACK_KEY_SHA256_EXECUTION_MARKET",
                digest_hex(&em_key()),
            ),
            ("UVD_STACK_KEY_SHA256_KARMAKADABRA", digest_hex(&kk_key())),
        ]))
    }

    /// One route under `policy`, mounted exactly as `main.rs` mounts a
    /// governor: `config(limit)` and `policy.layer(..)`.
    fn governed(policy: &RatePolicy, limit: Limit) -> Router {
        Router::new()
            .route("/probe", any(|| async { "ok" }))
            .layer(policy.layer(&config(limit)))
    }

    /// `router` behind admission, as `main.rs` mounts it.
    fn admitted(router: Router, admission: &Admission) -> Router {
        router.layer(axum::middleware::from_fn_with_state(
            admission.clone(),
            admit,
        ))
    }

    /// Production's burst, a period long enough that no token comes back
    /// while a test runs: the refusal lands on request `burst + 1`, exactly.
    fn frozen(budget: &Budget) -> Limit {
        Limit {
            period: Duration::from_secs(3600),
            ..budget.limit()
        }
    }

    async fn hit(router: &Router, ip: &str, stack_keys: &[&[u8]]) -> Response<Body> {
        let mut request = HttpRequest::builder()
            .uri("/probe")
            .header("x-forwarded-for", ip)
            .body(Body::empty())
            .unwrap();
        for key in stack_keys {
            request.headers_mut().append(
                STACK_KEY_HEADER,
                HeaderValue::from_bytes(key).expect("a header value"),
            );
        }
        router.clone().oneshot(request).await.unwrap()
    }

    async fn text(response: Response<Body>) -> (StatusCode, String, String) {
        let status = response.status();
        let headers = format!("{:?}", response.headers());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, String::from_utf8_lossy(&body).into_owned())
    }

    #[test]
    fn the_fixture_keys_are_well_formed() {
        for k in [em_key(), kk_key()] {
            assert!(well_formed(k.as_bytes()), "{k}");
        }
    }

    /// The digest the facilitator compares is the one the documented operator
    /// command prints: `printf %s "$KEY" | shasum -a 256`. Pinned from shasum,
    /// not from this crate, so the vector is not compared only to itself.
    #[test]
    fn the_digest_is_what_shasum_prints() {
        assert_eq!(
            em_key(),
            "uvdsk_ExecutionMarketExecutionMarketExecutionMark"
        );
        assert_eq!(
            digest_hex(&em_key()),
            "a88278cb7097f3f26c42010284b55784001ae91bfe595e187ec782e28af42b14"
        );
        let from_shasum = identities(&[(
            "UVD_STACK_KEY_SHA256_EXECUTION_MARKET",
            "A88278CB7097F3F26C42010284B55784001AE91BFE595E187EC782E28AF42B14".to_string(),
        )]);
        let mut headers = HeaderMap::new();
        headers.insert(STACK_KEY_HEADER, em_key().parse().unwrap());
        assert_eq!(
            from_shasum.authenticate(&headers).as_deref(),
            Some("execution-market")
        );
    }

    /// The owner's rule: a stack caller that goes past the burst of EVERY
    /// budget is never refused -- and the same cadence from a third party is.
    #[tokio::test]
    async fn a_stack_identity_is_never_refused_by_any_budget() {
        let policy = stack_policy();
        let kk = kk_key();
        for budget in BUDGETS {
            let limit = frozen(budget);
            let router = governed(&policy, limit);
            for n in 1..=limit.burst + 1 {
                let response = hit(&router, "203.0.113.10", &[kk.as_bytes()]).await;
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "{}: stack request {n} of {}",
                    budget.name,
                    limit.burst + 1
                );
                assert_eq!(
                    response.headers()[EXEMPT_HEADER],
                    "karmakadabra",
                    "{}",
                    budget.name
                );
            }
            // The stack spent nothing from its address's bucket: a third party
            // behind the same address still has the whole burst.
            for n in 1..=limit.burst {
                let response = hit(&router, "203.0.113.10", &[]).await;
                assert_eq!(response.status(), StatusCode::OK, "{} n={n}", budget.name);
                assert!(!response.headers().contains_key(EXEMPT_HEADER));
            }
            let refused = hit(&router, "203.0.113.10", &[]).await;
            assert_eq!(
                refused.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{}: a third party was served past the burst",
                budget.name
            );
            assert!(refused.headers().contains_key("retry-after"));
        }
    }

    /// The routers `handlers` builds for itself take the same policy.
    #[tokio::test]
    async fn the_human_pages_exempt_the_stack_too() {
        let router = crate::handlers::human_page_routes_governed(
            &stack_policy(),
            Limit::every_ms(3_600_000, 2),
        );
        let fetch = |ip: &'static str, key: Option<String>| {
            let router = router.clone();
            async move {
                let mut builder = HttpRequest::builder()
                    .uri("/stats")
                    .header("x-forwarded-for", ip);
                if let Some(key) = key {
                    builder = builder.header(STACK_KEY_HEADER, key);
                }
                router
                    .oneshot(builder.body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };
        for _ in 0..5 {
            assert_eq!(fetch("203.0.113.11", Some(em_key())).await, StatusCode::OK);
        }
        assert_eq!(fetch("203.0.113.12", None).await, StatusCode::OK);
        assert_eq!(fetch("203.0.113.12", None).await, StatusCode::OK);
        assert_eq!(
            fetch("203.0.113.12", None).await,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    /// Emptying one service's variable revokes that service, and only it.
    #[tokio::test]
    async fn a_revoked_key_is_a_third_party_again() {
        let revoked = RatePolicy::new(identities(&[
            (
                "UVD_STACK_KEY_SHA256_EXECUTION_MARKET",
                digest_hex(&em_key()),
            ),
            ("UVD_STACK_KEY_SHA256_KARMAKADABRA", String::new()),
        ]));
        let limit = Limit::every_ms(3_600_000, 3);
        let router = governed(&revoked, limit);
        let kk = kk_key();
        for n in 1..=3 {
            let response = hit(&router, "203.0.113.20", &[kk.as_bytes()]).await;
            assert_eq!(response.status(), StatusCode::OK, "request {n}");
            assert!(!response.headers().contains_key(EXEMPT_HEADER));
        }
        let refused = hit(&router, "203.0.113.20", &[kk.as_bytes()]).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);

        // Execution Market was not touched by KarmaKadabra's revocation.
        let em = em_key();
        for _ in 0..10 {
            let response = hit(&router, "203.0.113.21", &[em.as_bytes()]).await;
            assert_eq!(response.status(), StatusCode::OK);
        }
    }

    /// Two digests during a rotation, then the old one dropped.
    #[test]
    fn a_rotation_accepts_both_keys_then_only_the_new_one() {
        let old = kk_key();
        let new = key("KarmaKadabraRotated");
        let headers = |k: &str| {
            let mut h = HeaderMap::new();
            h.insert(STACK_KEY_HEADER, k.parse().unwrap());
            h
        };
        let during = identities(&[(
            "UVD_STACK_KEY_SHA256_KARMAKADABRA",
            format!("{} , {}", digest_hex(&new), digest_hex(&old)),
        )]);
        assert_eq!(
            during.authenticate(&headers(&old)).as_deref(),
            Some("karmakadabra")
        );
        assert_eq!(
            during.authenticate(&headers(&new)).as_deref(),
            Some("karmakadabra")
        );
        let after = identities(&[("UVD_STACK_KEY_SHA256_KARMAKADABRA", digest_hex(&new))]);
        assert_eq!(after.authenticate(&headers(&old)), None);
        assert_eq!(
            after.authenticate(&headers(&new)).as_deref(),
            Some("karmakadabra")
        );
    }

    /// Anything but the exact key is a third party: served until its
    /// address's burst, then 429 -- never a 500, never exempt.
    #[tokio::test]
    async fn a_malformed_or_false_key_is_a_third_party_not_a_500() {
        let kk = kk_key();
        let mut last_changed = kk.clone().into_bytes();
        *last_changed.last_mut().unwrap() = b'Z';
        let mut first_changed = kk.clone().into_bytes();
        first_changed[STACK_KEY_PREFIX.len()] = b'k';
        let variants: Vec<(&str, Vec<Vec<u8>>)> = vec![
            ("empty", vec![Vec::new()]),
            ("not a key", vec![b"not-a-key".to_vec()]),
            (
                "no prefix",
                vec![kk.as_bytes()[STACK_KEY_PREFIX.len()..].to_vec()],
            ),
            ("too short", vec![kk.as_bytes()[..kk.len() - 1].to_vec()]),
            ("a suffix", vec![format!("{kk}A").into_bytes()]),
            (
                "a prefix of it plus padding",
                vec![format!("{}AAAA", &kk[..kk.len() - 4]).into_bytes()],
            ),
            ("last character changed", vec![last_changed]),
            ("first character changed", vec![first_changed]),
            ("upper-cased", vec![kk.to_ascii_uppercase().into_bytes()]),
            ("trailing space", vec![format!("{kk} ").into_bytes()]),
            ("leading space", vec![format!(" {kk}").into_bytes()]),
            ("bearer-prefixed", vec![format!("Bearer {kk}").into_bytes()]),
            ("its digest instead", vec![digest_hex(&kk).into_bytes()]),
            (
                "non-UTF-8",
                vec![[b"uvdsk_".as_slice(), &[0xff; 43]].concat()],
            ),
            (
                "very long",
                vec![format!("{kk}{}", "A".repeat(10_000)).into_bytes()],
            ),
            (
                "the key twice on two lines",
                vec![kk.clone().into_bytes(), kk.clone().into_bytes()],
            ),
            (
                "a false key, then the real one",
                vec![key("Nobody").into_bytes(), kk.clone().into_bytes()],
            ),
            ("a false well-formed key", vec![key("Nobody").into_bytes()]),
        ];
        let policy = stack_policy();
        for (i, (what, lines)) in variants.iter().enumerate() {
            let router = governed(&policy, Limit::every_ms(3_600_000, 3));
            let ip = format!("198.51.100.{i}");
            let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
            for n in 1..=3 {
                let response = hit(&router, &ip, &lines).await;
                assert_eq!(response.status(), StatusCode::OK, "{what}: request {n}");
                assert!(
                    !response.headers().contains_key(EXEMPT_HEADER),
                    "{what} was recognized as a stack identity"
                );
            }
            let refused = hit(&router, &ip, &lines).await;
            assert_eq!(
                refused.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{what} was not charged as a third party"
            );
        }
    }

    /// With nothing configured -- the first deploy -- a key changes nothing.
    #[tokio::test]
    async fn with_no_identity_configured_everybody_is_a_third_party() {
        let router = governed(
            &RatePolicy::new(identities(&[])),
            Limit::every_ms(3_600_000, 2),
        );
        let kk = kk_key();
        assert_eq!(
            hit(&router, "203.0.113.30", &[kk.as_bytes()])
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            hit(&router, "203.0.113.30", &[kk.as_bytes()])
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            hit(&router, "203.0.113.30", &[kk.as_bytes()])
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[test]
    fn the_service_list_and_its_digests_are_read_defensively() {
        let defaults = identities(&[]);
        let names: Vec<&str> = defaults.services.iter().map(|s| &*s.name).collect();
        assert_eq!(names, DEFAULT_STACK_SERVICES);
        assert_eq!(defaults.active(), 0);

        let custom = identities(&[
            (
                "UVD_STACK_SERVICES",
                " karmakadabra, Bad_Name, photo2melee ,karmakadabra,".to_string(),
            ),
            (
                "UVD_STACK_KEY_SHA256_KARMAKADABRA",
                format!("nothex,{}", digest_hex(&kk_key())),
            ),
            // The same digest claimed by a second service is refused there.
            ("UVD_STACK_KEY_SHA256_PHOTO2MELEE", digest_hex(&kk_key())),
            // A service not in the list is not read at all.
            (
                "UVD_STACK_KEY_SHA256_EXECUTION_MARKET",
                digest_hex(&em_key()),
            ),
        ]);
        let listed: Vec<(&str, usize)> = custom
            .services
            .iter()
            .map(|s| (&*s.name, s.digests.len()))
            .collect();
        assert_eq!(listed, [("karmakadabra", 1), ("photo2melee", 0)]);
        assert_eq!(custom.active(), 1);
        assert_eq!(
            env_var_for("describe-net"),
            "UVD_STACK_KEY_SHA256_DESCRIBE_NET"
        );
    }

    #[test]
    fn a_budget_override_replaces_only_what_parses() {
        let vars: HashMap<&str, &str> = HashMap::from([
            ("VERIFY_SETTLE_RATE_PER_MS", " 500 "),
            ("VERIFY_SETTLE_RATE_BURST", "0"),
            ("EVENTS_RATE_PER_MS", "fast"),
            ("EVENTS_RATE_BURST", "40"),
        ]);
        let lookup = |var: &str| vars.get(var).map(|v| v.to_string());
        assert_eq!(
            VERIFY_SETTLE.limit_from(lookup),
            Limit::named("verify-settle", 500, 30)
        );
        assert_eq!(EVENTS.limit_from(lookup), Limit::named("events", 2_000, 40));
        assert_eq!(
            IDENTITY_READ.limit_from(lookup),
            IDENTITY_READ.default_limit()
        );
    }

    /// Every budget has its own override variables, and none is shared.
    #[test]
    fn every_budget_has_its_own_name_and_variables() {
        let mut seen = std::collections::HashSet::new();
        for budget in BUDGETS {
            assert!(seen.insert(budget.name), "{} twice", budget.name);
            assert!(
                seen.insert(budget.env_period_ms),
                "{} twice",
                budget.env_period_ms
            );
            assert!(seen.insert(budget.env_burst), "{} twice", budget.env_burst);
            let limit = budget.default_limit();
            assert!(
                limit.burst > 0 && !limit.period.is_zero(),
                "{}",
                budget.name
            );
        }
    }

    /// A slow request holding the only slot sheds the next one with a 503 and
    /// `Retry-After` -- a stack identity included -- while `/health` answers.
    #[tokio::test]
    async fn the_ceiling_sheds_the_stack_too() {
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (s, r) = (Arc::clone(&started), Arc::clone(&release));
        let policy = stack_policy();
        let router = Router::new()
            .route(
                "/slow",
                get(move || {
                    let (s, r) = (Arc::clone(&s), Arc::clone(&r));
                    async move {
                        s.notify_one();
                        r.notified().await;
                        "slow"
                    }
                }),
            )
            .route("/probe", get(|| async { "ok" }))
            .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100))))
            .route("/health", get(|| async { "healthy" }))
            .layer(axum::middleware::from_fn_with_state(
                Admission::new(&policy, 1, 100, Duration::from_secs(5)),
                admit,
            ));
        let send = |path: &'static str| {
            let router = router.clone();
            let key = em_key();
            async move {
                let request = HttpRequest::builder()
                    .uri(path)
                    .header("x-forwarded-for", "203.0.113.40")
                    .header(STACK_KEY_HEADER, key)
                    .body(Body::empty())
                    .unwrap();
                router.oneshot(request).await.unwrap()
            }
        };

        let slow = tokio::spawn(send("/slow"));
        started.notified().await;

        let shed = send("/probe").await;
        assert_eq!(shed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(shed.headers()[header::RETRY_AFTER], "1");
        assert!(!shed.headers().contains_key(EXEMPT_HEADER));
        assert_no_budget_headers(shed.headers(), "the stack's 503");
        // A third party on the same governed route is shed the same way, and
        // its 503 names no bucket either: admission refused it, not a budget.
        let third_party = get_as(&router, "/probe", "203.0.113.41", None).await;
        assert_eq!(third_party.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_no_budget_headers(third_party.headers(), "a third party's 503");
        let (_, _, body) = text(shed).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["code"], "overloaded");

        let health = send("/health").await;
        assert_eq!(
            health.status(),
            StatusCode::OK,
            "/health must never be shed"
        );

        release.notify_one();
        assert_eq!(slow.await.unwrap().status(), StatusCode::OK);
        let after = send("/probe").await;
        assert_eq!(
            after.status(),
            StatusCode::OK,
            "the slot was not given back"
        );
        assert_eq!(after.headers()[EXEMPT_HEADER], "execution-market");
        // ...while the same third party, served, is told its budget: the
        // absence above is not a route that stamps nothing.
        let served = get_as(&router, "/probe", "203.0.113.41", None).await;
        assert_eq!(served.status(), StatusCode::OK);
        assert!(served.headers().contains_key(RATELIMIT_POLICY));
    }

    #[test]
    fn the_ceiling_is_never_zero() {
        let none = RatePolicy::none();
        let floor = Admission::new(&none, 0, 0, Duration::ZERO);
        assert_eq!(
            (floor.max(), floor.max_per_client(), floor.body_deadline()),
            (1, 1, Duration::from_millis(1))
        );
        let set = Admission::new(&none, 7, 3, Duration::from_secs(2));
        assert_eq!(
            (set.max(), set.max_per_client(), set.body_deadline()),
            (7, 3, Duration::from_secs(2))
        );
    }

    fn config_document(policy: &RatePolicy) -> Value {
        let cap = crate::erc8004::daily_cap::DailyWriteCap::new(
            1000,
            HashMap::from([(crate::network::Network::Ethereum, 100)]),
            Box::new(|| 0),
        );
        let admission = Admission::new(policy, 512, 32, Duration::from_millis(5_000));
        document(policy, &admission, Some(&cap))
    }

    /// `GET /config` names the identities and every budget, and says what is
    /// NOT exempt.
    #[tokio::test]
    async fn the_config_document_publishes_the_policy_in_force() {
        let policy = stack_policy();
        let router = config_routes(config_document(&policy), &policy);
        let response = router
            .oneshot(
                HttpRequest::builder()
                    .uri("/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let (status, _, body) = text(response).await;
        assert_eq!(status, StatusCode::OK);
        let doc: Value = serde_json::from_str(&body).unwrap();

        let stack = &doc["stackIdentities"];
        assert_eq!(stack["active"], 2);
        assert_eq!(stack["header"], "X-UVD-Stack-Key");
        let services: Vec<(String, bool)> = stack["services"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["name"].as_str().unwrap().to_string(),
                    s["active"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            services,
            [
                ("execution-market".to_string(), true),
                ("karmakadabra".to_string(), true),
                ("describe-net".to_string(), false),
                ("meshrelay".to_string(), false),
                ("emporium".to_string(), false),
            ]
        );

        let budgets: Vec<&str> = doc["rateLimits"]["budgets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["name"].as_str().unwrap())
            .collect();
        let expected: Vec<&str> = BUDGETS.iter().map(|b| b.name).collect();
        assert_eq!(budgets, expected);
        let verify = &doc["rateLimits"]["budgets"][0];
        assert_eq!(verify["periodMs"], 2000);
        assert_eq!(verify["burst"], 30);

        assert_eq!(doc["overload"]["maxInflightRequests"], 512);
        assert_eq!(doc["overload"]["refusal"]["status"], 503);
        assert_eq!(doc["erc8004DailyWriteCap"]["defaultPerNetwork"], 1000);
        assert_eq!(doc["erc8004DailyWriteCap"]["perNetwork"]["ethereum"], 100);
        let not_exempt = stack["notExemptFrom"].to_string();
        assert!(not_exempt.contains("overload") && not_exempt.contains("erc8004DailyWriteCap"));
    }

    /// A buffer the log capture writes into.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Neither the key nor its digest reaches a log line, a response header or
    /// a response body -- on the exempt path, the refused path, the rejected
    /// path, `GET /config` asked WITH the key, or an operator who pasted a raw
    /// key where a digest belongs.
    #[tokio::test]
    async fn the_key_never_reaches_a_log_or_a_response() {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // With ONE dispatcher registered, tracing-core decides a callsite's
        // interest from the default of whichever thread registers it first --
        // another test thread, with no subscriber, caching `never`. A second
        // live dispatcher makes every registration ask all of them, this
        // capture included.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        tracing::callsite::rebuild_interest_cache();

        let kk = kk_key();
        let em = em_key();
        let misplaced = key("PastedRawKey");
        let policy = RatePolicy::new(identities(&[
            ("UVD_STACK_KEY_SHA256_EXECUTION_MARKET", digest_hex(&em)),
            ("UVD_STACK_KEY_SHA256_KARMAKADABRA", digest_hex(&kk)),
            ("UVD_STACK_KEY_SHA256_MESHRELAY", misplaced.clone()),
        ]));
        let secrets = [
            kk.clone(),
            em.clone(),
            misplaced.clone(),
            digest_hex(&kk),
            digest_hex(&em),
            digest_hex(&misplaced),
        ];

        let mut seen = Vec::new();
        let admission = Admission::new(&policy, 64, 64, Duration::from_secs(5));
        let router = admitted(governed(&policy, Limit::every_ms(3_600_000, 1)), &admission);
        seen.push(text(hit(&router, "203.0.113.50", &[kk.as_bytes()]).await).await);
        // A rejected key: logged as rejected, never by value.
        let false_key = key("RejectedKey");
        seen.push(text(hit(&router, "203.0.113.51", &[false_key.as_bytes()]).await).await);
        seen.push(text(hit(&router, "203.0.113.51", &[false_key.as_bytes()]).await).await);
        assert_eq!(seen[2].0, StatusCode::TOO_MANY_REQUESTS);

        let config_router = admitted(
            config_routes(config_document(&policy), &policy)
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 5)))),
            &admission,
        );
        let request = HttpRequest::builder()
            .uri("/config")
            .header("x-forwarded-for", "203.0.113.52")
            .header(STACK_KEY_HEADER, &kk)
            .body(Body::empty())
            .unwrap();
        seen.push(text(config_router.oneshot(request).await.unwrap()).await);
        assert_eq!(seen[3].0, StatusCode::OK);
        let debug = format!("{:?}", policy.stack());

        let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            logs.contains("not recognized") && logs.contains("digest skipped"),
            "the capture saw nothing, so it proves nothing: {logs}"
        );
        // A rejection says who and where, so a misconfigured client is
        // diagnosable from the log alone.
        assert!(
            logs.contains("client_ip=203.0.113.51") && logs.contains("path=/probe"),
            "the rejection does not name its caller: {logs}"
        );
        for secret in &secrets {
            assert!(
                !logs.contains(secret.as_str()),
                "a log line carries {secret}"
            );
            assert!(!debug.contains(secret.as_str()), "Debug prints {secret}");
            for (status, headers, body) in &seen {
                assert!(
                    !headers.contains(secret.as_str()),
                    "{status} header: {secret}"
                );
                assert!(!body.contains(secret.as_str()), "{status} body: {secret}");
            }
        }
        assert!(!false_key.is_empty() && !logs.contains(false_key.as_str()));
    }

    /// `admit` marks the header sensitive, so a `Debug` of the request's
    /// headers anywhere below it prints `Sensitive`, not the key.
    #[tokio::test]
    async fn below_admission_the_key_debugs_as_sensitive() {
        let router = Router::new()
            .route(
                "/echo",
                get(|request: Request| async move { format!("{:?}", request.headers()) }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Admission::new(&RatePolicy::none(), 4, 4, Duration::from_secs(5)),
                admit,
            ));
        let kk = kk_key();
        let request = HttpRequest::builder()
            .uri("/echo")
            .header(STACK_KEY_HEADER, &kk)
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = text(router.oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Sensitive"), "{body}");
        assert!(!body.contains(&kk), "{body}");
    }

    /// P1-1 of REF-X4-STACK-429, over a real socket: uploads that send their
    /// headers and never their body -- twice the machine's ceiling of them --
    /// hold no slot, so the stack is served while they hang; each is answered
    /// `408` at its deadline and closed; and the ceiling is whole afterwards.
    #[tokio::test]
    async fn over_real_tcp_an_upload_that_never_arrives_holds_no_slot() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let policy = stack_policy();
        let deadline = Duration::from_millis(400);
        let router = admitted(
            Router::new()
                .route(
                    "/upload",
                    axum::routing::post(
                        |body: axum::body::Bytes| async move { body.len().to_string() },
                    ),
                )
                .route("/probe", get(|| async { "ok" }))
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100)))),
            &Admission::new(&policy, 2, 100, deadline),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        });

        let mut stalled = Vec::new();
        for n in 0..4 {
            let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            let head = format!(
                "POST /upload HTTP/1.1\r\nHost: {addr}\r\nX-Forwarded-For: 198.51.100.{n}\r\n\
                 Content-Type: application/octet-stream\r\nContent-Length: 100\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            stalled.push(socket);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let probe = |ip: &'static str| {
            client
                .get(format!("http://{addr}/probe"))
                .header(STACK_KEY_HEADER, em_key())
                .header("x-forwarded-for", ip)
                .send()
        };
        let during = probe("203.0.113.60").await.unwrap();
        assert_eq!(
            during.status().as_u16(),
            200,
            "uploads with no body hold the ceiling: the stack was shed"
        );
        assert_eq!(during.headers()[EXEMPT_HEADER], "execution-market");

        for (n, mut socket) in stalled.into_iter().enumerate() {
            let mut answer = Vec::new();
            let read =
                tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut answer)).await;
            assert!(read.is_ok(), "upload {n} was never answered nor closed");
            let answer = String::from_utf8_lossy(&answer);
            assert!(
                answer.starts_with("HTTP/1.1 408"),
                "upload {n} was answered {answer}"
            );
            assert!(answer.contains("request_timeout"), "{answer}");
            let head = answer.split("\r\n\r\n").next().unwrap_or_default();
            let mut headers = HeaderMap::new();
            for line in head.lines().skip(1) {
                if let Some((name, value)) = line.split_once(':') {
                    headers.append(
                        HeaderName::from_bytes(name.trim().as_bytes()).unwrap(),
                        HeaderValue::from_str(value.trim()).unwrap(),
                    );
                }
            }
            assert_no_budget_headers(&headers, &format!("upload {n}'s 408"));
        }

        let after = probe("203.0.113.61").await.unwrap();
        assert_eq!(after.status().as_u16(), 200);
        let upload = client
            .post(format!("http://{addr}/upload"))
            .header("x-forwarded-for", "198.51.100.9")
            .body(vec![0u8; 100])
            .send()
            .await
            .unwrap();
        assert_eq!(upload.status().as_u16(), 200);
        assert!(
            upload.headers().contains_key("ratelimit-policy"),
            "the upload route is governed: its 200 names the bucket"
        );
        assert_eq!(upload.text().await.unwrap(), "100");
        server.abort();
    }

    /// An upload whose body never comes, held in flight from `ip`.
    fn stall(router: &Router, ip: &'static str) -> tokio::task::JoinHandle<()> {
        let router = router.clone();
        tokio::spawn(async move {
            let body = Body::from_stream(tokio_stream::pending::<
                Result<axum::body::Bytes, std::io::Error>,
            >());
            let request = HttpRequest::builder()
                .method("POST")
                .uri("/upload")
                .header("x-forwarded-for", ip)
                .body(body)
                .unwrap();
            let _ = router.oneshot(request).await;
        })
    }

    async fn in_flight(admission: &Admission, ip: &str, expected: usize) {
        let ip: IpAddr = ip.parse().unwrap();
        for _ in 0..100 {
            let now = admission
                .per_client
                .lock()
                .unwrap()
                .get(&ip)
                .copied()
                .unwrap_or(0);
            if now == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{ip} never reached {expected} in flight");
    }

    /// One address cannot fill the machine's ceiling: past its own ceiling a
    /// third party is answered `429`, another address is not, and a stack
    /// identity behind the same address skips it (c0der's decision: the
    /// per-address ceiling is policy). The slot comes back when a request ends.
    #[tokio::test]
    async fn one_address_cannot_fill_the_ceiling_and_the_stack_skips_its_limit() {
        let policy = stack_policy();
        let admission = Admission::new(&policy, 100, 2, Duration::from_secs(30));
        let router = admitted(
            Router::new()
                .route(
                    "/upload",
                    axum::routing::post(
                        |body: axum::body::Bytes| async move { body.len().to_string() },
                    ),
                )
                .route("/probe", get(|| async { "ok" }))
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100)))),
            &admission,
        );
        let probe = |ip: &'static str, key: Option<String>| {
            let router = router.clone();
            async move {
                let mut builder = HttpRequest::builder()
                    .uri("/probe")
                    .header("x-forwarded-for", ip);
                if let Some(key) = key {
                    builder = builder.header(STACK_KEY_HEADER, key);
                }
                router
                    .oneshot(builder.body(Body::empty()).unwrap())
                    .await
                    .unwrap()
            }
        };

        let first = stall(&router, "203.0.113.70");
        let _second = stall(&router, "203.0.113.70");
        in_flight(&admission, "203.0.113.70", 2).await;

        let refused = probe("203.0.113.70", None).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(refused.headers()[header::RETRY_AFTER], "1");
        assert_no_budget_headers(refused.headers(), "the per-address 429");
        let (_, _, body) = text(refused).await;
        assert!(body.contains("too_many_concurrent_requests"), "{body}");

        let other = probe("203.0.113.71", None).await;
        assert_eq!(other.status(), StatusCode::OK);
        assert!(
            other.headers().contains_key(RATELIMIT_POLICY),
            "the route is governed: a served third party is told its budget"
        );
        assert_eq!(
            probe("203.0.113.70", Some(em_key())).await.status(),
            StatusCode::OK,
            "the stack is held to a per-address limit"
        );

        first.abort();
        in_flight(&admission, "203.0.113.70", 1).await;
        assert_eq!(probe("203.0.113.70", None).await.status(), StatusCode::OK);
    }

    /// A body cut short by the service's body limit is a JSON `413`, not a
    /// generic `400`, now that admission is what reads it.
    #[tokio::test]
    async fn a_body_past_the_limit_is_a_json_413() {
        let router = admitted(
            Router::new().route(
                "/upload",
                axum::routing::post(
                    |body: axum::body::Bytes| async move { body.len().to_string() },
                ),
            ),
            &Admission::new(&RatePolicy::none(), 4, 4, Duration::from_secs(5)),
        )
        .layer(tower_http::limit::RequestBodyLimitLayer::new(16));
        let chunked = Body::from_stream(tokio_stream::iter(vec![Ok::<_, std::io::Error>(
            axum::body::Bytes::from(vec![b'a'; 32]),
        )]));
        let request = HttpRequest::builder()
            .method("POST")
            .uri("/upload")
            .header("x-forwarded-for", "203.0.113.72")
            .body(chunked)
            .unwrap();
        let (status, _, body) = text(router.oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
        assert!(body.contains("payload_too_large"), "{body}");
    }

    /// A short key never authenticates, even with its exact digest configured:
    /// the format is what makes a weak key useless, not the operator's care.
    #[test]
    fn a_short_key_never_authenticates_whatever_its_digest() {
        let short = format!("{STACK_KEY_PREFIX}abcdefghij");
        let identities = identities(&[("UVD_STACK_KEY_SHA256_KARMAKADABRA", digest_hex(&short))]);
        assert_eq!(identities.active(), 1);
        let mut headers = HeaderMap::new();
        headers.insert(STACK_KEY_HEADER, short.parse().unwrap());
        assert_eq!(identities.authenticate(&headers), None);
    }

    /// The gas cap cannot learn of the stack: `daily_cap` names neither the
    /// header, nor this module, nor the IP allowlist, so nothing in it can let
    /// an identity or an address past it. The behavior halves are
    /// `handlers::erc8004_write_rate_tests::a_stack_identity_still_spends_the_daily_gas_cap`
    /// and `an_allowlisted_address_still_spends_the_daily_gas_cap`.
    #[test]
    fn the_gas_cap_knows_nothing_of_the_stack() {
        let src = include_str!("erc8004/daily_cap.rs").to_ascii_lowercase();
        for needle in [
            "x-uvd-stack-key",
            "stack_key_header",
            "rate_policy",
            "stackidentit",
            "allowlist",
        ] {
            assert!(
                !src.contains(needle),
                "src/erc8004/daily_cap.rs mentions `{needle}`: the gas cap must not know the stack"
            );
        }
    }

    /// What the types do not hold, read from source because the buckets in
    /// `main()` are locals:
    ///
    /// * no code outside this module and `client_ip.rs` touches `tower_governor`
    ///   beyond `GovernorError` -- no `GovernorLayer`, no `GovernorConfig`, no
    ///   `use tower_governor` under another name. (A `GovernorLayer` over a
    ///   [`Bucket`] does not compile; this catches one over a config built some
    ///   other way.)
    /// * every budget is drawn on, and every bucket `main.rs` builds is sized by
    ///   one of [`BUDGETS`] and MOUNTED -- `policy.layer(&<bucket>)` at least
    ///   once. A bucket built and never mounted is a route with no limit.
    /// * admission sits inside the tracing layer, and `/config` is mounted.
    #[test]
    fn every_governor_goes_through_the_policy() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let forbidden = [
            concat!("Governor", "Layer"),
            concat!("Governor", "Config"),
            concat!("tower_governor", "::governor"),
            concat!("tower_governor", "::key_extractor"),
            concat!("extern crate ", "tower_governor"),
            concat!("tower_governor", " as "),
        ];
        let allowed_use = concat!("use tower_governor", "::GovernorError;");
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if path.extension().and_then(|e| e.to_str()) != Some("rs")
                    || name == "rate_policy.rs"
                    || name == "client_ip.rs"
                {
                    continue;
                }
                let src = std::fs::read_to_string(&path).unwrap();
                for (n, line) in src.lines().enumerate() {
                    let code = line.split("//").next().unwrap_or_default().trim();
                    let shown = format!("{}:{}", path.display(), n + 1);
                    for needle in forbidden {
                        assert!(
                            !code.contains(needle),
                            "{shown} builds or names a governor outside the rate policy: {code}"
                        );
                    }
                    assert!(
                        !code.starts_with("use tower_governor") || code == allowed_use,
                        "{shown} imports tower_governor outside the rate policy: {code}"
                    );
                }
            }
        }

        let main = include_str!("main.rs");
        let handlers = include_str!("handlers.rs");
        for budget in [
            "VERIFY_SETTLE",
            "DISCOVERY_REGISTER",
            "DISCOVERY_READ",
            "EVENTS",
            "IDENTITY_READ",
            "SECONDARY_READ",
            "HUMAN_PAGES",
            "ERC8004_WRITES",
        ] {
            let used = format!("rate_policy::{budget}.limit()");
            assert!(
                main.contains(&used) || handlers.contains(&used),
                "no governor draws on {budget}"
            );
        }
        assert_eq!(BUDGETS.len(), 8);
        // A config sized by a literal would be a budget `GET /config` does
        // not publish.
        let built = concat!("rate_policy::", "config(");
        for call in main.split(built).skip(1) {
            assert!(
                call.trim_start().starts_with("rate_policy::")
                    && call
                        .split(')')
                        .next()
                        .unwrap_or_default()
                        .ends_with(".limit("),
                "main.rs sizes a governor outside rate_policy::BUDGETS: {}",
                call.lines().next().unwrap_or_default()
            );
        }
        assert!(main.matches(built).count() >= 6);
        // Every bucket built is mounted through the policy at least once.
        let lets: Vec<&str> = main
            .split("let ")
            .skip(1)
            .filter_map(|rest| {
                let (name, value) = rest.split_once(" = ")?;
                value.trim_start().starts_with(built).then_some(name.trim())
            })
            .collect();
        assert_eq!(lets.len(), main.matches(built).count(), "{lets:?}");
        // No bucket is built twice under one name: a second
        // `let verify_settle_config = ..` would shadow the first, and whatever
        // is mounted after it would draw on a NEW bucket that answers with the
        // same `RateLimit-Policy` name -- two budgets passed off as one.
        let distinct: std::collections::BTreeSet<&str> = lets.iter().copied().collect();
        assert_eq!(
            distinct.len(),
            lets.len(),
            "main.rs builds a bucket twice under one name: {lets:?}"
        );
        for bucket in &lets {
            assert!(
                main.contains(&format!("policy.layer(&{bucket})"))
                    || main.contains(&format!("policy.layer_on(&{bucket},")),
                "main.rs builds `{bucket}` and never mounts it: its routes have no limit"
            );
        }

        let admit_at = main
            .find("rate_policy::admit")
            .expect("main.rs does not mount the in-flight ceiling");
        let tracing_at = main
            .find(".layer(telemetry.http_tracing())")
            .expect("main.rs has no tracing layer");
        assert!(
            admit_at < tracing_at,
            "the ceiling must sit inside the tracing layer so a shed request is logged"
        );
        assert!(main.contains("rate_policy::config_routes("));
    }

    // ------------------------------------------------------------------------
    // The RateLimit headers and the interop manifest
    // ------------------------------------------------------------------------

    /// No header of a per-IP budget: a refusal by admission comes from outside
    /// every [`PolicyLayer`], so it names no bucket and spends no token.
    fn assert_no_budget_headers(headers: &HeaderMap, what: &str) {
        for name in [
            "ratelimit-policy",
            "ratelimit",
            "x-ratelimit-limit",
            "x-ratelimit-remaining",
        ] {
            assert!(!headers.contains_key(name), "{what} carries {name}");
        }
    }

    /// `path` from `ip`, with `stack_key` if any, through `router`.
    async fn get_as(
        router: &Router,
        path: &'static str,
        ip: &str,
        stack_key: Option<&str>,
    ) -> Response<Body> {
        let mut request = HttpRequest::builder()
            .uri(path)
            .header("x-forwarded-for", ip)
            .body(Body::empty())
            .unwrap();
        if let Some(key) = stack_key {
            request
                .headers_mut()
                .insert(STACK_KEY_HEADER, HeaderValue::from_str(key).unwrap());
        }
        router.clone().oneshot(request).await.unwrap()
    }

    #[test]
    fn a_token_bucket_publishes_its_burst_over_the_time_it_takes_to_refill() {
        // /verify and /settle: one token every 2s, burst 30.
        let p = VERIFY_SETTLE.default_limit();
        assert_eq!((p.quota(), p.window_s(), p.reset_s()), (30, 60, 2));
        assert_eq!(p.policy_field(), "\"verify-settle\";q=30;w=60");
        assert_eq!(p.limit_field(7), "\"verify-settle\";r=7;t=2");
    }

    #[test]
    fn sub_second_periods_round_up_and_never_to_zero() {
        // The bazaar reads: one token every 200ms, burst 120 -> 120 per 24s.
        let p = DISCOVERY_READ.default_limit();
        assert_eq!((p.window_s(), p.reset_s()), (24, 1));
        // A window that is not a whole number of seconds rounds UP: 7 * 300ms
        // is 2.1s, and promising 7 per 2s would be more than the bucket gives.
        assert_eq!(Limit::every_ms(300, 7).window_s(), 3);
        assert_eq!(Limit::every_ms(1, 1).window_s(), 1);
        assert_eq!(Limit::every_ms(1, 1).reset_s(), 1);
    }

    /// The publication is only worth anything if it is a limit the bucket
    /// never breaks: a caller spending exactly `q` per `w` must never see a
    /// 429, and one request more inside the same window must.
    #[tokio::test]
    async fn a_caller_that_keeps_to_the_published_quota_is_never_refused() {
        let router = Router::new()
            .route("/probe", any(|| async { "ok" }))
            .layer(RatePolicy::none().layer(&config(Limit::named("probe", 1_000, 3))));
        for expected_remaining in (0..3).rev() {
            let response = get_as(&router, "/probe", "203.0.113.9", None).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[RATELIMIT_POLICY],
                "\"probe\";q=3;w=3",
                "the 200 must carry the policy"
            );
            assert_eq!(
                response.headers()[RATELIMIT],
                format!("\"probe\";r={expected_remaining};t=1").as_str()
            );
        }
        let refused = get_as(&router, "/probe", "203.0.113.9", None).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(refused.headers()[RATELIMIT_POLICY], "\"probe\";q=3;w=3");
        assert_eq!(refused.headers()[RATELIMIT], "\"probe\";r=0;t=1");
        assert!(
            refused.headers().contains_key("retry-after"),
            "a 429 carries Retry-After (R7.3)"
        );
        assert!(
            refused.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("application/json"),
            "the refusal is still the typed JSON one"
        );
    }

    /// Two routers under one bucket share the caller's tokens -- the `/mcp`
    /// and `/settle` arrangement -- and say so with one policy name.
    #[tokio::test]
    async fn one_bucket_on_two_doors_is_one_budget_under_one_name() {
        let policy = RatePolicy::none();
        let bucket = config(Limit::named("shared-probe", 60_000, 2));
        let a = Router::new()
            .route("/a", any(|| async { "a" }))
            .layer(policy.layer_on(&bucket, Door::Api));
        let b = Router::new()
            .route("/b", any(|| async { "b" }))
            .layer(policy.layer_on(&bucket, Door::Mcp));
        assert_eq!(
            get_as(&a, "/a", "198.51.100.4", None).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            get_as(&b, "/b", "198.51.100.4", None).await.status(),
            StatusCode::OK
        );
        let third = get_as(&a, "/a", "198.51.100.4", None).await;
        assert_eq!(third.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            third.headers()[RATELIMIT_POLICY],
            "\"shared-probe\";q=2;w=120"
        );

        let doors: Vec<Door> = mounted()
            .into_iter()
            .filter(|m| m.limit.name == "shared-probe")
            .map(|m| m.door)
            .collect();
        assert_eq!(doors, vec![Door::Api, Door::Mcp]);
    }

    /// A route the bucket cannot key (no X-Forwarded-For, no peer address)
    /// still names its policy, and does not invent a remaining count.
    #[tokio::test]
    async fn an_unkeyed_request_names_the_policy_and_reports_no_remaining() {
        let router = Router::new()
            .route("/u", any(|| async { "u" }))
            .layer(RatePolicy::none().layer(&config(Limit::named("unkeyed-probe", 1_000, 5))));
        let response = router
            .oneshot(
                HttpRequest::builder()
                    .uri("/u")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.headers()[RATELIMIT_POLICY],
            "\"unkeyed-probe\";q=5;w=5"
        );
        assert!(!response.headers().contains_key(RATELIMIT));
    }

    #[test]
    fn a_mount_is_recorded_once_however_often_it_is_governed() {
        let policy = RatePolicy::none();
        let bucket = config(Limit::named("recorded-once", 1_000, 1));
        for _ in 0..3 {
            let _ = Router::<()>::new().layer(policy.layer(&bucket));
        }
        let count = mounted()
            .iter()
            .filter(|m| m.limit.name == "recorded-once")
            .count();
        assert_eq!(count, 1);
    }

    /// Every budget's name goes into a Structured Field string unescaped, and
    /// is the name `GET /config` publishes it under.
    #[test]
    fn every_budget_name_is_a_plain_structured_field_string() {
        for budget in BUDGETS {
            assert!(
                !budget.name.is_empty()
                    && budget
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{:?} cannot be written unescaped into RateLimit-Policy",
                budget.name
            );
            assert_eq!(budget.limit().name, budget.name);
            assert_eq!(budget.default_limit().name, budget.name);
        }
    }

    /// A third party is told the budget it is charged to, with that budget's
    /// own numbers, on the `200` and on the `429`. A stack identity is charged
    /// to nothing and is told nothing but `x-ratelimit-exempt`: a `RateLimit`
    /// header on its response would describe a bucket it does not draw on.
    #[tokio::test]
    async fn a_stack_identity_is_told_no_budget_and_a_third_party_its_own() {
        let policy = stack_policy();
        for (n, budget) in BUDGETS.iter().enumerate() {
            let limit = frozen(budget);
            let router = governed(&policy, limit);
            let third_party = format!("192.0.2.{}", 10 + n);
            let stack_ip = format!("192.0.2.{}", 110 + n);

            let first = get_as(&router, "/probe", &third_party, None).await;
            assert_eq!(first.status(), StatusCode::OK, "{}", budget.name);
            let expected_policy = format!(
                "\"{}\";q={};w={}",
                budget.name,
                limit.burst,
                u64::from(limit.burst) * 3600
            );
            assert_eq!(first.headers()[RATELIMIT_POLICY], expected_policy.as_str());
            assert_eq!(
                first.headers()[RATELIMIT],
                format!("\"{}\";r={};t=3600", budget.name, limit.burst - 1).as_str()
            );
            assert!(!first.headers().contains_key(EXEMPT_HEADER));

            for _ in 1..limit.burst {
                get_as(&router, "/probe", &third_party, None).await;
            }
            let refused = get_as(&router, "/probe", &third_party, None).await;
            assert_eq!(
                refused.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{}",
                budget.name
            );
            assert_eq!(
                refused.headers()[RATELIMIT_POLICY],
                expected_policy.as_str()
            );

            for _ in 0..=limit.burst {
                let exempt = get_as(&router, "/probe", &stack_ip, Some(&em_key())).await;
                assert_eq!(exempt.status(), StatusCode::OK, "{}", budget.name);
                assert_eq!(exempt.headers()[EXEMPT_HEADER], "execution-market");
                for told in [
                    RATELIMIT_POLICY.as_str(),
                    RATELIMIT.as_str(),
                    "x-ratelimit-limit",
                    "x-ratelimit-remaining",
                ] {
                    assert!(
                        !exempt.headers().contains_key(told),
                        "{}: an exempt response carries {told}",
                        budget.name
                    );
                }
            }
        }
    }

    /// `GET /config` and `/.well-known/uvd-stack.json` publish the same
    /// budgets: every bucket `main.rs` mounts is one of `BUDGETS`, `/config`
    /// lists each under the name its `RateLimit-Policy` carries, and the
    /// manifest's `rate_limits` is exactly `/config`'s numbers as `q` per `w`,
    /// with `/mcp` on the verify/settle bucket. Neither carries a key or a
    /// digest.
    #[test]
    fn the_config_document_and_the_interop_manifest_publish_the_same_budgets() {
        let policy = stack_policy();
        let config = config_document(&policy);
        let mut mounts: Vec<Mount> = BUDGETS
            .iter()
            .map(|budget| Mount {
                limit: budget.limit(),
                door: Door::Api,
            })
            .collect();
        mounts.push(Mount {
            limit: VERIFY_SETTLE.limit(),
            door: Door::Mcp,
        });
        let manifest =
            crate::interop::manifest(&mounts, "0.0.0", "0000000", "2026-09-26T00:00:00Z");

        let window = |budget: &Value| {
            let burst = budget["burst"].as_u64().unwrap();
            (budget["periodMs"].as_u64().unwrap() * burst)
                .div_ceil(1000)
                .max(1)
        };
        let budgets = config["rateLimits"]["budgets"].as_array().unwrap();
        let mut from_config = std::collections::BTreeSet::new();
        for budget in budgets {
            let name = budget["name"].as_str().unwrap();
            let limit = BUDGETS
                .iter()
                .find(|b| b.name == name)
                .unwrap_or_else(|| panic!("/config publishes {name}, which is no budget"))
                .limit();
            assert_eq!(limit.name, name, "the header names it differently");
            assert_eq!(
                limit.policy_field(),
                format!("\"{name}\";q={};w={}", budget["burst"], window(budget)).as_str()
            );
            let entry = (
                "api".to_string(),
                budget["burst"].as_u64().unwrap(),
                window(budget),
            );
            from_config.insert(entry.clone());
            if name == VERIFY_SETTLE.name {
                from_config.insert(("mcp".to_string(), entry.1, entry.2));
            }
        }
        assert_eq!(budgets.len(), BUDGETS.len());
        let published: std::collections::BTreeSet<(String, u64, u64)> = manifest["rate_limits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["applies_to"].as_str().unwrap().to_string(),
                    l["limit"].as_u64().unwrap(),
                    l["window_s"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(published, from_config);

        for doc in [config.to_string(), manifest.to_string()] {
            for secret in [
                em_key(),
                kk_key(),
                digest_hex(&em_key()),
                digest_hex(&kk_key()),
            ] {
                assert!(!doc.contains(&secret), "a key or a digest was published");
            }
        }
    }

    /// The MCP door is mounted on the verify/settle bucket, and says so: the
    /// manifest publishes the limit on `mcp` because `main.rs` mounts it there.
    #[test]
    fn the_mcp_door_draws_on_the_verify_settle_bucket() {
        let main = include_str!("main.rs");
        let mcp = main
            .split(';')
            .find(|statement| statement.contains("let mcp = mcp::mcp_routes("))
            .expect("main.rs mounts the MCP server");
        assert!(
            mcp.contains("policy.layer_on(&verify_settle_config, rate_policy::Door::Mcp)"),
            "/mcp left the verify/settle bucket or the mcp door: {mcp}"
        );
        // The same idiom as the bazar's budget in `handlers`: exactly two
        // routers draw on verify/settle's bucket, `/verify`+`/settle` and `/mcp`.
        assert_eq!(
            main.matches("&verify_settle_config").count(),
            2,
            "something other than /verify, /settle and /mcp draws on their bucket, or one left it"
        );
    }

    /// Every governor `main.rs` mounts, counted: thirteen. A router under two
    /// governors would be charged twice and answer with the outer bucket's
    /// headers (see [`Charged`]); a second `.layer(policy.layer(..))` anywhere
    /// changes this number. Changing it is a decision, like the bazar's `== 2`
    /// in `handlers`: add the router, check it answers to ONE bucket, then
    /// update the count.
    #[test]
    fn main_mounts_thirteen_governors_and_no_more() {
        let main = include_str!("main.rs");
        let mounts = main.matches(".layer(policy.layer(").count()
            + main.matches(".layer(policy.layer_on(").count();
        assert_eq!(mounts, 13, "main.rs mounts {mounts} governors, not 13");
    }

    /// A browser client can only pace itself on what CORS lets it read.
    #[test]
    fn a_browser_can_read_the_ratelimit_headers() {
        let main = include_str!("main.rs");
        let exposed = main
            .split(".expose_headers(")
            .nth(1)
            .and_then(|rest| rest.split(".map(").next())
            .expect("main.rs exposes headers to browsers");
        for header in ["\"ratelimit-policy\"", "\"ratelimit\"", "\"retry-after\""] {
            assert!(exposed.contains(header), "CORS does not expose {header}");
        }
    }

    // ------------------------------------------------------------------------
    // Round 1 of REF-TANDA-C3: guards
    // ------------------------------------------------------------------------

    /// A route under two governors is a configuration error, and the second
    /// layer to see the request says so with both names. In a debug build
    /// (tests, local runs) that is a panic; a release build logs it and serves.
    #[tokio::test]
    #[should_panic(expected = "`outer-probe` and then `inner-probe`")]
    async fn a_governor_mounted_twice_is_caught_by_the_second_layer() {
        let policy = RatePolicy::none();
        let router = Router::new()
            .route("/probe", any(|| async { "ok" }))
            .layer(policy.layer(&config(Limit::named("inner-probe", 1_000, 5))))
            .layer(policy.layer(&config(Limit::named("outer-probe", 1_000, 5))));
        get_as(&router, "/probe", "192.0.2.77", None).await;
    }

    /// Under ONE layer nothing fires, and the handler sees which budget took
    /// the request -- for a third party and for an exempt caller alike.
    #[tokio::test]
    async fn one_layer_marks_the_request_with_its_budget() {
        let router = Router::new()
            .route(
                "/probe",
                any(|axum::Extension(Charged(name)): axum::Extension<Charged>| async move { name }),
            )
            .layer(stack_policy().layer(&config(Limit::named("marked-probe", 1_000, 5))));
        for key in [None, Some(em_key())] {
            let response = get_as(&router, "/probe", "192.0.2.78", key.as_deref()).await;
            let (status, _, body) = text(response).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, "marked-probe");
        }
    }

    /// `/config` publishes the gas ceiling of one ERC-8004 transaction in
    /// force on each network that has one, overrides included, next to the
    /// daily cap it complements; a network without one is not listed. What
    /// `document` publishes is the instance the send path reads.
    #[test]
    fn the_config_document_publishes_the_erc8004_gas_ceilings_in_force() {
        let vars: HashMap<&str, &str> = HashMap::from([("ERC8004_MAX_GAS_ROBINHOOD", "250000")]);
        let lookup = |var: &str| vars.get(var).map(|v| v.to_string());
        let policy = stack_policy();
        let admission = Admission::new(&policy, 512, 32, Duration::from_millis(5_000));
        let cap =
            crate::erc8004::daily_cap::DailyWriteCap::new(1000, HashMap::new(), Box::new(|| 0));
        let max_gas = crate::erc8004::max_gas::GasCeilings::from_lookup(lookup);
        let gas_ceilings = crate::chain::gas_ceiling::GasCeilings::from_lookup(lookup);
        let doc = document_from(
            &policy,
            &admission,
            Some(&cap),
            &max_gas,
            &gas_ceilings,
            lookup,
        );
        let ceilings = &doc["erc8004DailyWriteCap"]["maxGasPerWrite"];
        assert_eq!(ceilings["perNetwork"]["robinhood"], 250_000, "{ceilings}");
        assert_eq!(
            ceilings["perNetwork"]["robinhood-testnet"], 1_000_000,
            "{ceilings}"
        );
        assert!(ceilings["perNetwork"]["base"].is_null(), "{ceilings}");
        assert_eq!(ceilings["env"], "ERC8004_MAX_GAS_<NETWORK>");
        assert_eq!(ceilings["refusal"]["status"], 400);
        assert_eq!(ceilings["refusal"]["errorCode"], "erc8004_gas_over_limit");

        let served = config_document(&policy);
        let published = &served["erc8004DailyWriteCap"]["maxGasPerWrite"]["perNetwork"];
        let in_force: serde_json::Map<String, Value> = crate::erc8004::max_gas::global()
            .configured()
            .into_iter()
            .map(|(network, gas)| (network.to_string(), json!(gas)))
            .collect();
        assert_eq!(published, &Value::Object(in_force));
    }

    /// `/config` publishes the gas ceiling in force for every call on every
    /// EVM network, overrides included, and what the instance the send path
    /// reads holds.
    #[test]
    fn the_config_document_publishes_the_evm_gas_ceilings_in_force() {
        use crate::chain::gas_ceiling::{GasCeilings, GasKind};
        let vars: HashMap<&str, &str> = HashMap::from([("EVM_MAX_GAS_EXACT_BASE", "250000")]);
        let lookup = |var: &str| vars.get(var).map(|v| v.to_string());
        let policy = stack_policy();
        let admission = Admission::new(&policy, 512, 32, Duration::from_millis(5_000));
        let gas_ceilings = GasCeilings::from_lookup(lookup);
        let doc = document_from(
            &policy,
            &admission,
            None,
            &crate::erc8004::max_gas::GasCeilings::from_lookup(lookup),
            &gas_ceilings,
            lookup,
        );
        let ceilings = &doc["evmGasCeilings"];
        assert_eq!(
            ceilings["perNetwork"]["base"]["exact"], 250_000,
            "{ceilings}"
        );
        assert_eq!(
            ceilings["perNetwork"]["base"]["upto"], 500_000,
            "{ceilings}"
        );
        assert_eq!(
            ceilings["perNetwork"]["monad"]["exact"], 1_000_000,
            "{ceilings}"
        );
        assert_eq!(
            ceilings["perNetwork"]["base-sepolia"]["erc8004-relay"], 1_000_000,
            "{ceilings}"
        );
        assert!(ceilings["perNetwork"]["solana"].is_null(), "{ceilings}");
        assert_eq!(ceilings["env"], "EVM_MAX_GAS_<CALL>_<NETWORK>");
        assert_eq!(ceilings["refusal"]["status"], 400);
        assert_eq!(ceilings["refusal"]["error"], "gas_over_limit");
        for (network, kinds) in gas_ceilings.configured() {
            for (kind, gas) in kinds {
                assert_eq!(
                    ceilings["perNetwork"][network.to_string()][kind.as_str()],
                    gas,
                    "{network} {}",
                    kind.as_str()
                );
            }
        }

        let served = config_document(&policy);
        let base = &served["evmGasCeilings"]["perNetwork"]["base"];
        for kind in GasKind::ALL {
            assert_eq!(
                base[kind.as_str()],
                crate::chain::gas_ceiling::ceiling(crate::network::Network::Base, kind),
                "{}",
                kind.as_str()
            );
        }
    }

    /// `/config` publishes the override in force, not the default: the same
    /// numbers `Budget::limit_from` gives the bucket, and so the same
    /// `RateLimit-Policy` and the same manifest entry.
    #[test]
    fn the_config_document_publishes_an_override_in_force() {
        let vars: HashMap<&str, &str> = HashMap::from([("VERIFY_SETTLE_RATE_BURST", "45")]);
        let lookup = |var: &str| vars.get(var).map(|v| v.to_string());
        let policy = stack_policy();
        let admission = Admission::new(&policy, 512, 32, Duration::from_millis(5_000));
        let doc = document_from(
            &policy,
            &admission,
            None,
            &crate::erc8004::max_gas::GasCeilings::from_lookup(lookup),
            &crate::chain::gas_ceiling::GasCeilings::from_lookup(lookup),
            lookup,
        );
        let budgets = doc["rateLimits"]["budgets"].as_array().unwrap();
        let verify = budgets
            .iter()
            .find(|b| b["name"] == VERIFY_SETTLE.name)
            .unwrap();
        assert_eq!(verify["burst"], 45, "/config does not publish the override");
        assert_eq!(verify["default"]["burst"], 30);

        let in_force = VERIFY_SETTLE.limit_from(lookup);
        assert_eq!(in_force.burst(), 45);
        assert_eq!(verify["periodMs"], in_force.period().as_millis() as u64);
        let burst = verify["burst"].as_u64().unwrap();
        let window = (verify["periodMs"].as_u64().unwrap() * burst).div_ceil(1000);
        assert_eq!(
            in_force.policy_field(),
            format!("\"{}\";q={burst};w={window}", VERIFY_SETTLE.name).as_str()
        );
        assert_eq!(in_force.policy_field(), "\"verify-settle\";q=45;w=90");

        let manifest = crate::interop::manifest(
            &[Mount {
                limit: in_force,
                door: Door::Api,
            }],
            "0.0.0",
            "0000000",
            "2026-09-26T00:00:00Z",
        );
        assert_eq!(manifest["rate_limits"][0]["limit"], 45);
        assert_eq!(manifest["rate_limits"][0]["window_s"], 90);

        for (entry, budget) in budgets.iter().zip(BUDGETS).skip(1) {
            assert_eq!(
                entry["burst"],
                budget.default_limit().burst(),
                "{}",
                budget.name
            );
        }
    }

    // ------------------------------------------------------------------------
    // The IP allowlist (decision 144)
    // ------------------------------------------------------------------------

    /// The listed address in these tests: a documentation address (RFC 5737).
    /// No real address is ever written into this repository.
    const LISTED: &str = "198.51.100.77";

    /// The stack's two identities, and LISTED on the allowlist.
    fn listed_policy() -> RatePolicy {
        stack_policy().with_allowlist(LISTED)
    }

    /// `/probe` from the `X-Forwarded-For` lines `xff`, over a TCP peer that is
    /// a load balancer node, as production sees every request.
    async fn hit_through(router: &Router, xff: &[&str], peer: &str) -> Response<Body> {
        let mut builder = HttpRequest::builder().uri("/probe");
        for line in xff {
            builder = builder.header("x-forwarded-for", *line);
        }
        let mut request = builder.body(Body::empty()).unwrap();
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            peer.parse::<std::net::SocketAddr>().unwrap(),
        ));
        router.clone().oneshot(request).await.unwrap()
    }

    /// The rule for a listed address: past the burst of EVERY budget,
    /// never refused and told no budget -- while the address next to it, at the
    /// same cadence, is.
    #[tokio::test]
    async fn an_allowlisted_address_is_never_refused_by_any_budget() {
        let policy = listed_policy();
        for budget in BUDGETS {
            let limit = frozen(budget);
            let router = governed(&policy, limit);
            for n in 1..=limit.burst + 1 {
                let response = hit(&router, LISTED, &[]).await;
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "{}: listed request {n} of {}",
                    budget.name,
                    limit.burst + 1
                );
                assert_eq!(
                    response.headers()[EXEMPT_HEADER],
                    ip_allowlist::EXEMPT_AS,
                    "{}",
                    budget.name
                );
                assert_no_budget_headers(response.headers(), budget.name);
            }
            for n in 1..=limit.burst {
                let response = hit(&router, "198.51.100.78", &[]).await;
                assert_eq!(response.status(), StatusCode::OK, "{} n={n}", budget.name);
                assert!(!response.headers().contains_key(EXEMPT_HEADER));
            }
            assert_eq!(
                hit(&router, "198.51.100.78", &[]).await.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{}: the neighbour of the listed address was served past the burst",
                budget.name
            );
        }
        // A listed address that also presents a recognized key is named by
        // the key: the credential says who, the address only where from.
        let router = governed(&policy, frozen(&VERIFY_SETTLE));
        let em = em_key();
        let both = hit(&router, LISTED, &[em.as_bytes()]).await;
        assert_eq!(both.status(), StatusCode::OK);
        assert_eq!(both.headers()[EXEMPT_HEADER], "execution-market");
    }

    /// A browser on a listed address is charged like anybody: a request with
    /// `Origin` or `Sec-Fetch-Site` carries its budget's headers, is told no
    /// exemption and is refused past the burst -- and the per-address ceiling
    /// holds for it -- while the same address without them is still exempt.
    #[tokio::test]
    async fn a_browser_on_an_allowlisted_address_is_charged_like_anybody() {
        let policy = listed_policy();
        let browser_request =
            |path: &'static str, method: &str, body: Body, header: (&str, &str)| {
                HttpRequest::builder()
                    .method(method)
                    .uri(path)
                    .header("x-forwarded-for", LISTED)
                    .header(header.0, header.1)
                    .body(body)
                    .unwrap()
            };
        let headers = [
            ("origin", "https://site.example"),
            ("sec-fetch-site", "cross-site"),
            ("Sec-Fetch-Site", "none"),
        ];
        for header in headers {
            let router = governed(&policy, Limit::every_ms(3_600_000, 2));
            for n in 1..=2 {
                let response = router
                    .clone()
                    .oneshot(browser_request("/probe", "GET", Body::empty(), header))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{header:?}: request {n}");
                assert!(
                    !response.headers().contains_key(EXEMPT_HEADER),
                    "{header:?}: exempted"
                );
                assert!(
                    response.headers().contains_key("ratelimit-policy"),
                    "{header:?}: no budget named"
                );
            }
            let refused = router
                .clone()
                .oneshot(browser_request("/probe", "GET", Body::empty(), header))
                .await
                .unwrap();
            assert_eq!(
                refused.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{header:?}: served past the burst"
            );
            let tool = hit(&router, LISTED, &[]).await;
            assert_eq!(tool.status(), StatusCode::OK);
            assert_eq!(tool.headers()[EXEMPT_HEADER], ip_allowlist::EXEMPT_AS);
        }

        // The per-address ceiling, 1: an upload the browser holds open takes
        // the address's one slot, and its next request is refused.
        for header in headers {
            let admission = Admission::new(&policy, 100, 1, Duration::from_secs(30));
            let router = admitted(
                Router::new()
                    .route("/upload", axum::routing::post(|| async { "ok" }))
                    .route("/probe", get(|| async { "ok" }))
                    .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100)))),
                &admission,
            );
            let held = {
                let router = router.clone();
                let request = browser_request(
                    "/upload",
                    "POST",
                    Body::from_stream(tokio_stream::pending::<
                        Result<axum::body::Bytes, std::io::Error>,
                    >()),
                    header,
                );
                tokio::spawn(async move {
                    let _ = router.oneshot(request).await;
                })
            };
            in_flight(&admission, LISTED, 1).await;
            let refused = router
                .clone()
                .oneshot(browser_request("/probe", "GET", Body::empty(), header))
                .await
                .unwrap();
            assert_eq!(
                refused.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{header:?}: past the per-address ceiling"
            );
            held.abort();
        }
    }

    /// Production turns the list on: `RatePolicy::from_env` reads it from the
    /// environment, and `main` keeps it fresh with the SSM reader.
    /// Without either no address would ever be exempt -- failing closed, but
    /// failing the decision.
    #[test]
    fn production_reads_the_allowlist_and_keeps_it_fresh() {
        let policy_src = include_str!("rate_policy.rs");
        assert!(policy_src.contains(concat!("allowlist: Arc::new(IpAllowlist::", "from_env()),")));
        let main = include_str!("main.rs");
        assert!(main.contains("policy.allowlist().spawn_refresher("));
        assert!(main.contains("ip_allowlist::read_parameter(&client, &parameter)"));
        let refresher_at = main.find("policy.allowlist().spawn_refresher(").unwrap();
        let admission_at = main
            .find("rate_policy::Admission::from_env(&policy)")
            .unwrap();
        assert!(
            refresher_at < admission_at,
            "the refresher is spawned for the policy the governors are built from"
        );
    }

    /// Only the entry the load balancer appended counts. A third party that
    /// writes the listed address ahead of its own, sends it on a second header
    /// line, or is merely relayed by a peer with that address, is charged like
    /// anybody; a client the load balancer saw AS the listed address is not,
    /// whatever it wrote in front.
    #[tokio::test]
    async fn naming_an_allowlisted_address_in_forwarded_for_buys_nothing() {
        let policy = listed_policy();
        let alb = "10.0.1.23:41234";
        let spoofed = format!("{LISTED}, 203.0.113.80");
        let cases: Vec<(&str, Vec<&str>, String)> = vec![
            ("ahead of its own", vec![spoofed.as_str()], alb.to_string()),
            (
                "on a second line",
                vec![LISTED, "203.0.113.81"],
                alb.to_string(),
            ),
            ("twice on two lines", vec![LISTED, LISTED], alb.to_string()),
            (
                "as the peer only",
                vec!["203.0.113.82"],
                format!("{LISTED}:5555"),
            ),
        ];
        for (what, xff, peer) in cases {
            let router = governed(&policy, Limit::every_ms(3_600_000, 2));
            for n in 1..=2 {
                let response = hit_through(&router, &xff, &peer).await;
                assert_eq!(response.status(), StatusCode::OK, "{what}: request {n}");
                assert!(
                    !response.headers().contains_key(EXEMPT_HEADER),
                    "{what}: exempted"
                );
            }
            assert_eq!(
                hit_through(&router, &xff, &peer).await.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "{what}: a third party went past its budget on a listed address"
            );
        }

        let router = governed(&policy, Limit::every_ms(3_600_000, 2));
        let appended = format!("203.0.113.83, {LISTED}");
        for n in 1..=5 {
            let response = hit_through(&router, &[appended.as_str()], alb).await;
            assert_eq!(response.status(), StatusCode::OK, "listed request {n}");
            assert_eq!(response.headers()[EXEMPT_HEADER], ip_allowlist::EXEMPT_AS);
        }
    }

    /// A listed address skips the per-address ceiling -- a rule we chose -- and
    /// nothing that protects the task: the machine's ceiling, the body
    /// deadline and the body limit hold for it as for anybody.
    #[tokio::test]
    async fn an_allowlisted_address_skips_the_per_address_ceiling_but_no_protection() {
        let policy = listed_policy();
        let upload = || {
            Router::new()
                .route(
                    "/upload",
                    axum::routing::post(
                        |body: axum::body::Bytes| async move { body.len().to_string() },
                    ),
                )
                .route("/probe", get(|| async { "ok" }))
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100))))
        };

        // Per address, ceiling 1: a third party's second upload is refused, the
        // listed address holds two open and is still served.
        let admission = Admission::new(&policy, 100, 1, Duration::from_secs(30));
        let router = admitted(upload(), &admission);
        let third = stall(&router, "203.0.113.84");
        in_flight(&admission, "203.0.113.84", 1).await;
        assert_eq!(
            get_as(&router, "/probe", "203.0.113.84", None)
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        let first = stall(&router, LISTED);
        let second = stall(&router, LISTED);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !first.is_finished() && !second.is_finished(),
            "an upload from the listed address was refused by the per-address ceiling"
        );
        let served = get_as(&router, "/probe", LISTED, None).await;
        assert_eq!(served.status(), StatusCode::OK);
        assert_eq!(served.headers()[EXEMPT_HEADER], ip_allowlist::EXEMPT_AS);
        for task in [third, first, second] {
            task.abort();
        }

        // The machine's ceiling, 1: held by a third party, it sheds the listed
        // address too.
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (s, r) = (Arc::clone(&started), Arc::clone(&release));
        let router = admitted(
            Router::new()
                .route(
                    "/slow",
                    get(move || {
                        let (s, r) = (Arc::clone(&s), Arc::clone(&r));
                        async move {
                            s.notify_one();
                            r.notified().await;
                            "slow"
                        }
                    }),
                )
                .route("/probe", get(|| async { "ok" }))
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 100)))),
            &Admission::new(&policy, 1, 100, Duration::from_secs(5)),
        );
        let slow = {
            let router = router.clone();
            tokio::spawn(async move { get_as(&router, "/slow", "203.0.113.85", None).await })
        };
        started.notified().await;
        let shed = get_as(&router, "/probe", LISTED, None).await;
        assert_eq!(shed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!shed.headers().contains_key(EXEMPT_HEADER));
        let (_, _, body) = text(shed).await;
        assert!(body.contains("overloaded"), "{body}");
        release.notify_one();
        assert_eq!(slow.await.unwrap().status(), StatusCode::OK);

        // The body deadline: a body that never arrives is a 408 for it too.
        let router = admitted(
            upload(),
            &Admission::new(&policy, 100, 100, Duration::from_millis(200)),
        );
        let pending = Body::from_stream(tokio_stream::pending::<
            Result<axum::body::Bytes, std::io::Error>,
        >());
        let request = HttpRequest::builder()
            .method("POST")
            .uri("/upload")
            .header("x-forwarded-for", LISTED)
            .body(pending)
            .unwrap();
        let answered = tokio::time::timeout(Duration::from_secs(5), router.oneshot(request))
            .await
            .expect("the body deadline did not answer the listed address")
            .unwrap();
        assert_eq!(answered.status(), StatusCode::REQUEST_TIMEOUT);

        // The body limit: too large is too large, from it too.
        let router = admitted(
            upload(),
            &Admission::new(&policy, 100, 100, Duration::from_secs(5)),
        )
        .layer(tower_http::limit::RequestBodyLimitLayer::new(16));
        let request = HttpRequest::builder()
            .method("POST")
            .uri("/upload")
            .header("x-forwarded-for", LISTED)
            .body(Body::from_stream(tokio_stream::iter(vec![Ok::<
                _,
                std::io::Error,
            >(
                axum::body::Bytes::from(vec![b'a'; 32]),
            )])))
            .unwrap();
        let (status, _, body) = text(router.oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    }

    /// `/config` publishes the allowlist by count and state, live -- a list
    /// that changes after startup is published as it stands -- and says what
    /// it exempts from: the same as a stack identity. Never an address.
    #[tokio::test]
    async fn the_config_document_publishes_the_allowlist_by_count_only() {
        let policy = listed_policy();
        let router = config_routes(config_document(&policy), &policy);
        let fetch = || {
            let router = router.clone();
            async move {
                let request = HttpRequest::builder()
                    .uri("/config")
                    .body(Body::empty())
                    .unwrap();
                let (status, _, body) = text(router.oneshot(request).await.unwrap()).await;
                assert_eq!(status, StatusCode::OK);
                assert!(
                    !body.contains("198.51.100"),
                    "/config names an address: {body}"
                );
                serde_json::from_str::<Value>(&body).unwrap()
            }
        };

        let doc = fetch().await;
        let list = &doc["ipAllowlist"];
        assert_eq!(list["enabled"], true);
        assert_eq!(list["entries"], 1);
        assert_eq!(list["lastRead"], "ok");
        assert_eq!(list["exemptHeader"], "x-ratelimit-exempt: ip-allowlist");
        assert_eq!(list["exemptFrom"], doc["stackIdentities"]["exemptFrom"]);
        assert_eq!(
            list["notExemptFrom"],
            doc["stackIdentities"]["notExemptFrom"]
        );
        assert!(doc["rateLimits"]["appliesTo"]
            .as_str()
            .unwrap()
            .contains("allowlisted address"));

        policy.allowlist().apply(Ok(None));
        let doc = fetch().await;
        assert_eq!(doc["ipAllowlist"]["entries"], 0);
        assert_eq!(doc["ipAllowlist"]["lastRead"], "missing");

        let off = config_document(&stack_policy());
        assert_eq!(off["ipAllowlist"]["enabled"], false);
        assert_eq!(off["ipAllowlist"]["entries"], 0);
    }

    /// A listed address never reaches an application log line, a
    /// response or `/config` -- on the exempt path, when it presents a key that
    /// is rejected, nor when the list is re-read with an entry refused.
    #[tokio::test]
    async fn an_allowlisted_address_never_reaches_a_log_or_a_response() {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // See `the_key_never_reaches_a_log_or_a_response` for why.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        tracing::callsite::rebuild_interest_cache();

        let policy = listed_policy();
        let admission = Admission::new(&policy, 64, 64, Duration::from_secs(5));
        let router = admitted(governed(&policy, Limit::every_ms(3_600_000, 1)), &admission);
        let mut seen = Vec::new();
        seen.push(text(hit(&router, LISTED, &[]).await).await);
        let false_key = key("RejectedFromListed");
        seen.push(text(hit(&router, LISTED, &[false_key.as_bytes()]).await).await);
        assert!(seen.iter().all(|(status, _, _)| *status == StatusCode::OK));

        let config_router = admitted(
            config_routes(config_document(&policy), &policy)
                .layer(policy.layer(&config(Limit::every_ms(3_600_000, 5)))),
            &admission,
        );
        let request = HttpRequest::builder()
            .uri("/config")
            .header("x-forwarded-for", LISTED)
            .body(Body::empty())
            .unwrap();
        seen.push(text(config_router.oneshot(request).await.unwrap()).await);
        assert_eq!(seen[2].0, StatusCode::OK);

        policy
            .allowlist()
            .apply(Ok(Some(format!("{LISTED}, 10.0.0.1, 198.51.100.0/16"))));
        policy
            .allowlist()
            .apply(Err("AccessDeniedException".to_string()));
        let debug = format!("{:?}", policy.allowlist());

        let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            logs.contains("not recognized")
                && logs.contains("allowlisted (withheld)")
                && logs.contains("entry refused")
                && logs.contains("could not be read"),
            "the capture saw nothing, so it proves nothing: {logs}"
        );
        for shown in [&logs, &debug] {
            for address in [LISTED, "198.51.100", "10.0.0.1"] {
                assert!(!shown.contains(address), "{address} printed: {shown}");
            }
        }
        for (status, headers, body) in &seen {
            assert!(
                !headers.contains("198.51.100"),
                "{status} header: {headers}"
            );
            assert!(!body.contains("198.51.100"), "{status} body: {body}");
        }
    }

    /// The facilitator holds no stack key of its own, so no request it sends --
    /// a bazaar probe, a feedback-anchor fetch, the FHE proxy, a forward to the
    /// lease holder -- can carry one into a third party's traffic. Production
    /// code reads no `UVD_STACK_KEY` (the variable a CLIENT keeps its key in),
    /// and names the header only to check it (here) and to carry the CALLER's
    /// own key one hop further (`mcp.rs`, pinned by
    /// `mcp::a_third_partys_forwarded_settle_carries_no_stack_key`).
    #[test]
    fn the_facilitator_holds_no_stack_key_to_send() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let client_variable = concat!("\"UVD_STACK", "_KEY\"");
        let mut naming = std::collections::BTreeSet::new();
        let mut scanned_handlers = String::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                // `/docs` names the header in its prose and sends nothing.
                if name == "openapi.rs" {
                    continue;
                }
                let src = std::fs::read_to_string(&path).unwrap();
                // Production code: every line outside a `#[cfg(test)] mod`.
                // A test module ends at the first `}` with the indentation of
                // its `#[cfg(test)]` (rustfmt's layout); `mod x;` is one line.
                // Production code after a test module is read too.
                let lines: Vec<&str> = src.lines().collect();
                let mut n = 0;
                while n < lines.len() {
                    let line = lines[n];
                    let indent = &line[..line.len() - line.trim_start().len()];
                    let next = lines.get(n + 1).copied().unwrap_or_default();
                    let opens_test_module = line.trim() == "#[cfg(test)]"
                        && next.strip_prefix(indent).is_some_and(|rest| {
                            ["mod ", "pub mod ", "pub(crate) mod "]
                                .iter()
                                .any(|head| rest.starts_with(head))
                        });
                    if opens_test_module {
                        n += 2;
                        if !next.trim_end().ends_with(';') {
                            let close = format!("{indent}}}");
                            while n < lines.len() && lines[n].trim_end() != close {
                                n += 1;
                            }
                            n += 1;
                        }
                        continue;
                    }
                    let code = line.split("//").next().unwrap_or_default();
                    assert!(
                        !code.contains(client_variable),
                        "{}:{} reads a stack key of the facilitator's own: {code}",
                        path.display(),
                        n + 1
                    );
                    if code.contains(concat!("STACK_KEY", "_HEADER"))
                        || code.to_ascii_lowercase().contains("x-uvd-stack-key")
                    {
                        naming.insert(name.clone());
                    }
                    if name == "handlers.rs" {
                        scanned_handlers.push_str(line);
                        scanned_handlers.push('\n');
                    }
                    n += 1;
                }
            }
        }
        let naming: Vec<&str> = naming.iter().map(String::as_str).collect();
        assert_eq!(
            naming,
            ["mcp.rs", "rate_policy.rs"],
            "production code outside the policy and MCP's forward names the stack key header"
        );
        // The scan reads past a test module, and skips the test module itself:
        // `post_settle` comes after `handlers.rs`'s first test module, and the
        // write tests name the header.
        assert!(scanned_handlers.contains("pub async fn post_settle<A>("));
        assert!(!scanned_handlers.contains("WritesKeyForTheseTestsOnly"));
    }
}
