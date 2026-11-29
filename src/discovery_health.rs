//! Bazaar health prober (WS-B) — the "pre-ping" that keeps the curated catalog
//! alive-only.
//!
//! An x402 resource is UP iff it answers HTTP 402 (a live payment challenge).
//! A background task probes registered URLs with the SSRF-hardened
//! [`crate::discovery_security::safe_get`] connector (never attaching payment),
//! classifies the response, and drives a small hysteresis state machine so that
//! dead endpoints are quarantined (hidden from the default listing) and
//! recoveries resurface automatically. Liveness lives in a **separate overlay**
//! (`bazaar/health.json`), never inline on the resource, so imports and the
//! retention GC can never clobber it.
//!
//! Probe classification:
//! - `402` -> alive (a live x402 resource).
//! - `401/403/405/415` -> auth-gated (healthy for its design; e.g. Execution
//!   Market authenticates before 402).
//! - `200/201/429` -> degraded (responds, no payment challenge).
//! - `404/410` / dead / 5xx / DNS-fail -> fail (counts toward quarantine).
//! - SSRF-refused / template / non-http -> unprobeable.
//!
//! The request is the one the listing declares (see [`declared_request`]): a
//! listing whose `bazaar` extension says `POST` is probed with a POST carrying
//! its own example body, because a GET to a POST-only endpoint answers 405 or
//! 404 and says nothing about whether the service is up. A listing that
//! declares nothing is probed with GET, and gets ONE POST `{}` retry in the same
//! cycle when that GET answers 405 or 400.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, Semaphore};
use tracing::{debug, error, info, warn};

use crate::discovery::DiscoveryRegistry;
use crate::discovery_price::{
    normalize_declared_option, CatalogPaymentOption, DeclaredPaymentOption,
};
use crate::discovery_revalidation::RefreshReason;
use crate::discovery_security::{safe_get, safe_send_json, safe_send_mcp, SecurityReject};
use crate::discovery_terms::{
    ObservationContext, ObservationPhase, ObservedTerms, TermsProvenance, TermsTransport,
    TransportReading,
};
use crate::types_v2::{
    DiscoverySource, HealthState, HealthStatus, Ownership, QuarantineReason, VerifiedBy,
};

/// Consecutive fail-class probes before a resource is quarantined.
const QUARANTINE_AFTER_FAILS: u32 = 3;
/// Consecutive alive probes to recover a quarantined resource.
const RECOVER_AFTER_OK: u32 = 2;
/// Re-probe cadence for a healthy resource (seconds).
const HEALTHY_REPROBE_SECS: u64 = 7 * 24 * 3600;
/// Backoff schedule (seconds) for quarantined resources, indexed by fail streak.
const BACKOFF_SECS: [u64; 4] = [3600, 6 * 3600, 24 * 3600, 72 * 3600];
/// How long a quarantine hold keeps a copy out of a full catalog's eviction
/// order ([`HealthTracker::held_in_quarantine`]): two probes at the longest
/// backoff, and a day to spare.
pub const QUARANTINE_PROTECTION_SECS: u64 = 7 * 24 * 3600;
/// Max probes issued to a single host in one tick (politeness for mega-hosts).
pub const MAX_PER_HOST_PER_TICK: usize = 3;
/// Probe request timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(12);
/// User-Agent for probes.
const PROBE_UA: &str = "uvd-bazaar-health/1.0 (+https://facilitator.ultravioletadao.xyz)";
/// Longest example body the prober will send, serialized.
///
/// The body is a third party's, so it is bounded like everything else a
/// listing hands us. Past this the probe still goes out with the declared
/// method, carrying [`EMPTY_JSON_BODY`] -- the same body a listing that
/// declares no example gets. Never truncated: half a JSON document is not a
/// smaller one.
const MAX_PROBE_BODY_BYTES: usize = 8 * 1024;
/// The body of a body-method probe with no usable example.
const EMPTY_JSON_BODY: &str = "{}";
/// Most of a 402 response body the prober reads; see [`read_capped`].
const MAX_PROBE_RESPONSE_BYTES: usize = 256 * 1024;

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// An HTTP method the prober sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeMethod {
    Get,
    Post,
    Put,
    Patch,
}

impl ProbeMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeMethod::Get => "GET",
            ProbeMethod::Post => "POST",
            ProbeMethod::Put => "PUT",
            ProbeMethod::Patch => "PATCH",
        }
    }

    /// Read a method as a listing declares it (or as a health record stored
    /// it). Case and surrounding whitespace are not significant.
    ///
    /// `HEAD` and `DELETE` probe as `GET`: a HEAD carries no challenge body to
    /// read, and the prober never sends a DELETE to somebody else's endpoint.
    /// Anything else is not a declaration we can act on.
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "GET" | "HEAD" | "DELETE" => Some(ProbeMethod::Get),
            "POST" => Some(ProbeMethod::Post),
            "PUT" => Some(ProbeMethod::Put),
            "PATCH" => Some(ProbeMethod::Patch),
            _ => None,
        }
    }

    fn to_reqwest(self) -> reqwest::Method {
        match self {
            ProbeMethod::Get => reqwest::Method::GET,
            ProbeMethod::Post => reqwest::Method::POST,
            ProbeMethod::Put => reqwest::Method::PUT,
            ProbeMethod::Patch => reqwest::Method::PATCH,
        }
    }
}

/// The request a listing declares, as far as the prober honours it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeRequest {
    /// The listing declares a method: the probe uses exactly that one. A body
    /// method is sent `{}` first; `example` -- the listing's own example body,
    /// when it declared a usable one -- only when `{}` is refused with a 400 or
    /// a 422. Always `None` for GET.
    Declared {
        method: ProbeMethod,
        example: Option<String>,
    },
    /// No usable declaration. GET -- or the method this origin's own challenge
    /// or the fallback last named -- with ONE retry by the other method. See
    /// [`probe_listing`].
    Undeclared,
}

impl ProbeRequest {
    /// Request slots one probe of this request may spend on its host: 2 when
    /// it can send an extra request in the same cycle, else 1. The scheduler
    /// reserves them up front, so the extra request counts against
    /// [`MAX_PER_HOST_PER_TICK`] like any other and is never starved of it.
    fn slots(&self) -> usize {
        match self {
            ProbeRequest::Undeclared
            | ProbeRequest::Declared {
                example: Some(_), ..
            } => 2,
            ProbeRequest::Declared { .. } => 1,
        }
    }
}

/// One catalog resource, as the prober sees it.
#[derive(Debug, Clone)]
pub struct ProbeTarget {
    pub url: url::Url,
    pub resource_type: String,
    /// The offers the listing declares -- scheme, network, asset, recipient:
    /// the payTo drift baseline ([`declared_offers`]).
    pub pay_to: Vec<DeclaredOffer>,
    /// The request the listing declares.
    pub request: ProbeRequest,
}

/// One offer: what it is paid in, where, and to whom.
///
/// Two readings of the network live side by side, on purpose. `network` is the
/// conservative key the drift check uses to tell networks apart
/// ([`drift_network`], a family for non-EVM chains): coarser can only find
/// MORE drift there. `chain` is the exact CAIP-2 identifier, the identity a
/// client matches an offer by: Solana mainnet and devnet are one family and
/// two offers, and only the exact one shows that the declared offer is still
/// on sale ([`DeclaredOffer::is_offered_by`]).
///
/// Addresses are kept as written ([`canonical_address`]): only an EVM address
/// is case-folded, because only there is case a checksum and not the address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredOffer {
    /// The scheme, exactly as written: a client takes `exact`, not `EXACT`.
    pub scheme: String,
    /// [`drift_network`] of the network.
    pub network: Option<String>,
    /// The exact CAIP-2 identifier of the network.
    pub chain: String,
    pub asset: String,
    pub pay_to: String,
}

impl DeclaredOffer {
    pub fn of(option: &CatalogPaymentOption) -> Self {
        let chain = option.network.to_string();
        Self {
            scheme: option.scheme.to_string(),
            network: drift_network(&chain),
            asset: canonical_address(&chain, &option.asset.to_string()),
            pay_to: canonical_address(&chain, &option.pay_to.to_string()),
            chain,
        }
    }

    /// The offer a live option makes, read the way a client reads it: a
    /// scheme the protocol's `Scheme` takes as written (`EXACT`, ` exact `
    /// are refused), the asset and recipient as written ([`canonical_address`]:
    /// untrimmed, folded only on EVM, where normalization already refused a
    /// `0X` prefix), on the network the catalog resolved. `None` when a client could not
    /// take the option, so it never stands for a declared offer.
    fn live(raw: &serde_json::Value, option: &CatalogPaymentOption) -> Option<Self> {
        let field = |k: &str| raw.get(k).and_then(serde_json::Value::as_str);
        let scheme = field("scheme")?;
        serde_json::from_value::<crate::types::Scheme>(serde_json::Value::from(scheme)).ok()?;
        let chain = option.network.to_string();
        Some(Self {
            scheme: scheme.to_string(),
            network: drift_network(&chain),
            asset: canonical_address(&chain, field("asset")?),
            pay_to: canonical_address(&chain, field("payTo")?),
            chain,
        })
    }

    /// Whether `live` is this very offer: same scheme, same CAIP-2 network,
    /// same asset and same recipient, with no folding beyond an EVM address's.
    fn is_offered_by(&self, live: &DeclaredOffer) -> bool {
        self.scheme == live.scheme
            && self.chain == live.chain
            && self.asset == live.asset
            && self.pay_to == live.pay_to
    }

    /// Whether `pay_to`, read on a live option, is this offer's recipient --
    /// on any network: the drift check's "declared recipient". An EVM
    /// recipient matches in any case; any other only as written, or as the
    /// same parsed address.
    fn declares_recipient(&self, pay_to: &str) -> bool {
        same_address(&self.chain, &self.pay_to, pay_to)
    }

    #[cfg(test)]
    fn new(scheme: &str, network: &str, asset: &str, pay_to: &str) -> Self {
        let chain = exact_chain(network).unwrap_or_else(|| network.to_string());
        Self {
            scheme: scheme.to_string(),
            network: drift_network(network),
            asset: canonical_address(&chain, asset),
            pay_to: canonical_address(&chain, pay_to),
            chain,
        }
    }
}

/// An address as offers are compared: lowercased on an EVM chain, where case
/// is only a checksum, and exactly as written anywhere else -- a Solana mint
/// and the same string in another case are two different accounts.
fn canonical_address(chain: &str, raw: &str) -> String {
    if chain.starts_with("eip155:") {
        raw.to_ascii_lowercase()
    } else {
        raw.to_string()
    }
}

/// Whether two recipients are the same account: equal as written, equal in
/// any case on an EVM chain, or parsed to the same address.
fn same_address(chain: &str, declared: &str, live: &str) -> bool {
    if declared == live || (chain.starts_with("eip155:") && declared.eq_ignore_ascii_case(live)) {
        return true;
    }
    matches!(
        (
            crate::discovery_price::parse_catalog_address(declared),
            crate::discovery_price::parse_catalog_address(live),
        ),
        (Some(a), Some(b)) if a == b
    )
}

/// The exact CAIP-2 identifier a network spelling resolves to.
fn exact_chain(raw: &str) -> Option<String> {
    let s = raw.trim();
    crate::discovery_price::resolve_catalog_network(s)
        .map(|id| id.to_string())
        .or_else(|| crate::network::resolve_network(s).map(|n| n.to_caip2()))
}

/// The drift baseline of a catalog record: every offer its options declare.
pub fn declared_offers(accepts: &[CatalogPaymentOption]) -> Vec<DeclaredOffer> {
    accepts.iter().map(DeclaredOffer::of).collect()
}

/// One recipient a listing declares, and the network it declares it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredRecipient {
    /// [`drift_network`] of the option's network; `None` when it names no
    /// chain family the check can tell apart.
    pub network: Option<String>,
    /// `payTo`, trimmed; lowercased only on an EVM chain
    /// ([`canonical_address`]).
    pub pay_to: String,
}

impl DeclaredRecipient {
    pub fn new(network: &str, pay_to: &str) -> Self {
        let network = drift_network(network);
        let chain = network.as_deref().unwrap_or("");
        Self {
            pay_to: canonical_address(chain, pay_to.trim()),
            network,
        }
    }
}

/// The drift baseline of a catalog record: every recipient its options declare,
/// with the network each is declared on.
pub fn declared_recipients(accepts: &[CatalogPaymentOption]) -> Vec<DeclaredRecipient> {
    accepts
        .iter()
        .map(|a| DeclaredRecipient::new(&a.network.to_string(), &a.pay_to.to_string()))
        .collect()
}

/// Chain families the drift check tells apart by their CAIP-2 namespace alone.
///
/// Within one of them every reference is the same network for this check:
/// `solana:5eykt…` and `solana:mainnet` spell one chain, and reading them as two
/// would let an option on an alias of a declared network pass as "another
/// network". Coarser can only make the drift check stricter -- and is why it
/// is never the identity of an offer ([`DeclaredOffer::chain`] is). EVM is the
/// exception, because its reference is a chain id we can read exactly.
///
/// A namespace outside this list is no chain we can name -- `aws:base`, the
/// network of Coinbase's `agent-pay` option, reads like an alias of Base -- and
/// a recipient offered on it fails closed. The list is the families this
/// facilitator settles, plus a registered CAIP-2 namespace once a live seller
/// is measured offering it: `stacks` (183 listings of one host on 2026-10-04,
/// Base, Arbitrum and Polygon to the declared address and `stacks:1` beside).
const DRIFT_FAMILIES: [&str; 9] = [
    "solana", "near", "stellar", "hedera", "fogo", "sui", "xrpl", "algorand", "stacks",
];

/// The network a recipient is offered on, as the drift check compares it.
///
/// An EVM chain is its chain id: `base`, `eip155:8453` and `eip155:08453` are
/// one network. Any other chain we can name is its family ([`DRIFT_FAMILIES`]).
/// `None` for anything else: a network we cannot name is never "another
/// network", and a recipient the listing does not declare on it is a drift.
fn drift_network(raw: &str) -> Option<String> {
    let caip2 = exact_chain(raw).unwrap_or_else(|| raw.trim().to_string());
    let (namespace, reference) = caip2.split_once(':')?;
    let namespace = namespace.trim().to_ascii_lowercase();
    if namespace == "eip155" {
        let chain_id: u64 = reference.trim().parse().ok()?;
        return Some(format!("eip155:{chain_id}"));
    }
    DRIFT_FAMILIES
        .contains(&namespace.as_str())
        .then_some(namespace)
}

impl ProbeTarget {
    /// Request slots one probe of this target may spend on its host. The MCP
    /// handshake is [`MCP_HANDSHAKE_REQUESTS`].
    fn slots(&self) -> usize {
        if self.resource_type == "mcp" {
            MCP_HANDSHAKE_REQUESTS
        } else {
            self.request.slots()
        }
    }
}

/// One tick's work ([`plan_tick`]).
#[derive(Debug, Default)]
struct TickPlan {
    /// The origins whose `/.well-known/x402` this tick reads
    /// ([`read_wanted_origin`]), one request each on its host.
    reads: Vec<String>,
    /// The probes to run.
    probes: Vec<ProbeTarget>,
    /// The demanded probes that did not fit, for the revalidation queue to
    /// hand back next tick rather than lose.
    overflow: Vec<(String, RefreshReason)>,
}

/// Choose this tick's work: the origin reads verified listings are waiting on
/// (`wanted`), then the demanded probes, then the periodic sweep. Every one is
/// admitted against its host's request slots ([`admit`]) and against the
/// tick's budget, and both are counted in REQUESTS -- a probe that may send an
/// extra one spends two, an origin read one -- so neither the per-host cap nor
/// `DISCOVERY_HEALTH_MAX_RPS` is exceeded by the fallback or by the origin
/// proof. The reads go first: there is one per origin per cache window, and a
/// host whose listings fill every tick with probes would otherwise never have
/// its file read. A read that does not fit stays wanted for the next tick.
fn plan_tick(
    tracker: &HealthTracker,
    targets: Vec<ProbeTarget>,
    demanded: Vec<(ProbeTarget, RefreshReason)>,
    wanted: Vec<String>,
    max_per_tick: usize,
    now: u64,
) -> TickPlan {
    let mut per_host: HashMap<String, usize> = HashMap::new();
    let mut spent = 0usize;
    let mut reads = Vec::new();
    for origin in wanted {
        let Some(host) = url::Url::parse(&origin)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
        else {
            tracker.settle_origin(&origin);
            continue;
        };
        let used = per_host.entry(host).or_insert(0);
        if spent < max_per_tick && *used < MAX_PER_HOST_PER_TICK {
            *used += 1;
            spent += 1;
            reads.push(origin);
        }
    }
    let mut due = Vec::new();
    let mut overflow = Vec::new();
    let mut taken = std::collections::HashSet::new();
    for (target, reason) in demanded {
        taken.insert(target.url.to_string());
        if spent + target.slots() <= max_per_tick && admit(&mut per_host, &target) {
            spent += target.slots();
            due.push(target);
        } else {
            overflow.push((target.url.to_string(), reason));
        }
    }
    for target in targets {
        if spent >= max_per_tick {
            break;
        }
        if taken.contains(target.url.as_str()) || !tracker_due(tracker, &target, now) {
            continue;
        }
        if spent + target.slots() > max_per_tick || !admit(&mut per_host, &target) {
            continue;
        }
        spent += target.slots();
        due.push(target);
    }
    TickPlan {
        reads,
        probes: due,
        overflow,
    }
}

/// Whether a listing is **verified alive** -- the only thing the Bazaar exposes.
///
/// All of it, or nothing:
/// * its last probe answered `alive` (not quarantined for any reason, not
///   auth-gated, degraded, unprobeable or never probed);
/// * that probe read a valid x402 challenge in a 402 and passed the drift
///   check (`verifiedAt`), within the observed-terms freshness window;
/// * and it was the RIGHT request: the method the listing declares, or -- for a
///   listing that declares none -- whichever the probe sent (GET, or what the
///   fallback found). A POST-only listing that answered a GET does not count.
///
/// An MCP endpoint (`mcp`) is verified by its own handshake instead -- the
/// owner's rule of 2026-10-02: its last probe completed `initialize` and
/// `tools/list` and listed at least one tool, within the same window, and it is
/// not quarantined. Neither kind of evidence stands in for the other: a 402 to
/// an MCP endpoint, or a handshake recorded for an HTTP listing, verifies
/// nothing.
///
/// `observed_at` is when the observed-terms overlay last read this listing's
/// challenge; it only matters for a record from before `verifiedAt` existed
/// ([`legacy_verified_at`]).
pub fn is_verified_alive(
    state: &HealthState,
    request: &ProbeRequest,
    mcp: bool,
    observed_at: Option<u64>,
    now: u64,
    window: u64,
) -> bool {
    if mcp {
        return state.verified_by == Some(VerifiedBy::McpHandshake)
            && verified_recently(state.status, state.verified_at, now, window);
    }
    if state.verified_by == Some(VerifiedBy::McpHandshake) {
        return false;
    }
    let verified_at = state
        .verified_at
        .or_else(|| legacy_verified_at(state, observed_at));
    if !verified_recently(state.status, verified_at, now, window) {
        return false;
    }
    match request {
        ProbeRequest::Declared { method, .. } => {
            state
                .probe_method
                .as_deref()
                .and_then(ProbeMethod::parse)
                .unwrap_or(ProbeMethod::Get)
                == *method
        }
        ProbeRequest::Undeclared => true,
    }
}

/// Alive, and verified by a challenge no older than `window`.
fn verified_recently(
    status: HealthStatus,
    verified_at: Option<u64>,
    now: u64,
    window: u64,
) -> bool {
    status == HealthStatus::Alive && verified_at.is_some_and(|t| now.saturating_sub(t) <= window)
}

/// Most seconds between a probe and the observation it recorded. Both are
/// stamped inside one `probe_and_record`, a few awaits apart.
const LEGACY_OBSERVATION_SLACK_SECS: u64 = 60;

/// The verification a record written before `verifiedAt` existed can still
/// show, so a deploy does not empty the catalog until each record is probed
/// again.
///
/// Such a record (no `verifiedAt`, no method: every probe then was a GET)
/// said `alive` for any 402, readable or not. The observed-terms overlay tells
/// the two apart: a challenge is recorded there only when it could be read,
/// and by the same probe, so its `observedAt` sits beside `lastChecked`. One
/// recorded long before or after belongs to another probe and proves nothing
/// about this one. A drift is not a risk here: it quarantines, and only
/// `alive` is ever exposed.
///
/// Read-only, so every replica agrees the moment it loads both overlays. It
/// lasts one probe: [`tracker_due`] probes these records at once, and that
/// probe records a method and its own `verifiedAt`, which ends this.
pub fn legacy_verified_at(state: &HealthState, observed_at: Option<u64>) -> Option<u64> {
    if state.verified_at.is_some()
        || state.probe_method.is_some()
        || state.status != HealthStatus::Alive
        || state.http_status != Some(402)
    {
        return None;
    }
    let (checked, seen) = (state.last_checked?, observed_at?);
    (checked.abs_diff(seen) <= LEGACY_OBSERVATION_SLACK_SECS).then_some(seen)
}

/// When an alive record is probed again: the price sweep
/// ([`crate::discovery_config::price_sweep_secs`], six hours), and never later
/// than the healthy cadence or than its verification would expire. Exposure
/// needs a verification no older than the observed-terms window, so the
/// re-probe lands inside it, with an eighth of the window to spare for a full
/// tick or a host at its cap.
///
/// The sweep is what bounds how long a listed price can trail the one its
/// origin charges: every probe of a verified listing reads its 402, and a
/// different amount for an offer it declares moves the listing
/// ([`crate::discovery::DiscoveryRegistry::adopt_live_price`]). At the healthy
/// cadence alone a repriced listing waited up to six days.
fn alive_reprobe_secs() -> u64 {
    let window = crate::discovery_terms::freshness_window_secs();
    HEALTHY_REPROBE_SECS
        .min(window.saturating_sub(window / 8))
        .min(crate::discovery_config::price_sweep_secs())
        .max(1)
}

/// Take `target`'s request slots on its host for this tick, if they fit under
/// [`MAX_PER_HOST_PER_TICK`].
///
/// A target that may send an extra request reserves two up front, so the
/// fallback counts against the per-host cap like any other request -- and,
/// reserved before the probe rather than asked for during it, is never left
/// without room by the host's other listings.
fn admit(per_host: &mut HashMap<String, usize>, target: &ProbeTarget) -> bool {
    let host = target.url.host_str().unwrap_or_default().to_string();
    let used = per_host.entry(host).or_insert(0);
    if *used + target.slots() > MAX_PER_HOST_PER_TICK {
        return false;
    }
    *used += target.slots();
    true
}

/// Read the request a listing declares from its `bazaar` extension.
///
/// The method, from the first of these that names one:
///
/// 1. `extensions.bazaar.info.input.method` -- the x402 Bazaar spelling, and
///    what the Coinbase feed carries;
/// 2. the extension's JSON Schema: `schema.properties.input.method` (the HTTP
///    shape `uvd-x402-sdk` writes) or the `const` / first `enum` value of
///    `schema.properties.input.properties.method`;
/// 3. POST, when either half declares a body (`body` or `bodyType`) without a
///    method -- the body shape `uvd-x402-sdk` writes, and MeshRelay's.
///
/// The `resource.method` an origin puts in its own 402 is never in the catalog
/// record; the prober learns it from the live challenge instead (see
/// [`probe_and_record`]).
///
/// Only the method and the example body are used. The input also declares
/// `queryParams` and `headers`, and they are ignored on purpose: the listing is
/// a third party, and nothing it says goes into the URL or the headers we send.
/// The example must be JSON and at most [`MAX_PROBE_BODY_BYTES`] serialized,
/// or there is none.
pub fn declared_request(extensions: Option<&serde_json::Value>) -> ProbeRequest {
    let bazaar = extensions.and_then(|e| e.get("bazaar"));
    let info_input = bazaar
        .and_then(|b| b.get("info"))
        .and_then(|i| i.get("input"));
    let schema_input = bazaar
        .and_then(|b| b.get("schema"))
        .and_then(|s| s.get("properties"))
        .and_then(|p| p.get("input"));
    let method = info_input
        .and_then(|i| i.get("method"))
        .and_then(|m| m.as_str())
        .and_then(ProbeMethod::parse)
        .or_else(|| schema_input.and_then(schema_method))
        .or_else(|| declares_body(info_input, schema_input).then_some(ProbeMethod::Post));
    match method {
        None => ProbeRequest::Undeclared,
        Some(ProbeMethod::Get) => ProbeRequest::Declared {
            method: ProbeMethod::Get,
            example: None,
        },
        Some(method) => ProbeRequest::Declared {
            method,
            example: info_input.and_then(example_body),
        },
    }
}

/// The method a JSON Schema input declares: the plain `method` of the SDK's
/// HTTP shape, or the `const` / first `enum` value of `properties.method`.
fn schema_method(schema_input: &serde_json::Value) -> Option<ProbeMethod> {
    if let Some(m) = schema_input.get("method").and_then(|m| m.as_str()) {
        return ProbeMethod::parse(m);
    }
    let method = schema_input.get("properties")?.get("method")?;
    method
        .get("const")
        .and_then(|c| c.as_str())
        .or_else(|| {
            method
                .get("enum")
                .and_then(|e| e.as_array())
                .and_then(|e| e.first())
                .and_then(|m| m.as_str())
        })
        .and_then(ProbeMethod::parse)
}

/// Whether either half of the extension declares a request body.
fn declares_body(
    info_input: Option<&serde_json::Value>,
    schema_input: Option<&serde_json::Value>,
) -> bool {
    let present = |v: Option<&serde_json::Value>| v.is_some_and(|v| !v.is_null());
    let info = info_input.is_some_and(|i| present(i.get("body")) || present(i.get("bodyType")));
    let schema = schema_input
        .and_then(|s| s.get("properties"))
        .is_some_and(|p| present(p.get("body")) || present(p.get("bodyType")));
    info || schema
}

/// The request the prober sends to `url`: the one the listing declares --
/// except where only a GET may go, which gets exactly that: no body method and
/// no fallback.
///
/// * `get_only`: the owner asked for it (`probeGetOnly` in the curation
///   manifest, `config/bazaar_curation.json`).
/// * This facilitator's own origin. A listing is anybody's to write
///   (`POST /discovery/register` is open), and a body method aimed at our own
///   API -- `/register`, `/feedback`, `/settle` -- would be this service
///   calling its own write endpoints with a stranger's JSON, on a schedule.
pub fn probe_request(
    url: &url::Url,
    extensions: Option<&serde_json::Value>,
    get_only: bool,
) -> ProbeRequest {
    if get_only || is_own_origin(url) {
        return ProbeRequest::Declared {
            method: ProbeMethod::Get,
            example: None,
        };
    }
    declared_request(extensions)
}

/// [`probe_request`] for a catalog listing, from what its SELLER declared
/// ([`crate::types_v2::DiscoveryResource::registered_extensions`]).
///
/// A method adopted from the listing's own 402 is that 402's word: it is where
/// the probe starts -- the probe that verified it recorded it -- the way a
/// method learned from a challenge is, and the listing keeps the one-retry
/// fallback of a listing that declares nothing. Read as a declaration, it
/// pinned the probe to that method with no fallback, and an endpoint that
/// later took only the other one was hidden for good (refutation of #122,
/// P3-8). What is adopted is still published, and is what an agent reads.
pub fn listing_probe_request(
    listing: &crate::types_v2::DiscoveryResource,
    get_only: bool,
) -> ProbeRequest {
    if listing.extensions_provenance == Some(TermsProvenance::OriginResponse) {
        return probe_request(
            &listing.url,
            listing.registered_extensions().as_ref(),
            get_only,
        );
    }
    probe_request(&listing.url, listing.extensions.as_ref(), get_only)
}

/// Whether `url` is on this facilitator's public origin
/// ([`crate::interop::PUBLIC_URL`]), any port, any case, with or without the
/// trailing FQDN dot.
fn is_own_origin(url: &url::Url) -> bool {
    let own = url::Url::parse(crate::interop::PUBLIC_URL).ok();
    match (url.host_str(), own.as_ref().and_then(|u| u.host_str())) {
        (Some(host), Some(own)) => host.trim_end_matches('.').eq_ignore_ascii_case(own),
        _ => false,
    }
}

/// The listing's example body, serialized, when it is JSON and within bounds.
fn example_body(input: &serde_json::Value) -> Option<String> {
    // Only JSON. A form or a text body is not something this prober builds,
    // and sending one we assembled from somebody else's description would be
    // inventing a request.
    if let Some(body_type) = input.get("bodyType").filter(|t| !t.is_null()) {
        let is_json = body_type
            .as_str()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("json"));
        if !is_json {
            return None;
        }
    }
    let body = input.get("body").filter(|b| !b.is_null())?;
    let serialized = serde_json::to_string(body).ok()?;
    // `{}` is what the first probe sends anyway: not an example worth a retry.
    (serialized.len() <= MAX_PROBE_BODY_BYTES && serialized != EMPTY_JSON_BODY)
        .then_some(serialized)
}

/// Read the persisted overlay record by record. A record this build cannot
/// read -- one written by a newer build with a value it does not know -- is
/// left out and counted, rather than costing every other record; only a body
/// that is not a JSON object of records at all is an error.
fn parse_overlay(bytes: &[u8]) -> Result<HashMap<String, HealthRecord>, serde_json::Error> {
    let raw: HashMap<String, serde_json::Value> = serde_json::from_slice(bytes)?;
    let total = raw.len();
    let records: HashMap<String, HealthRecord> = raw
        .into_iter()
        .filter_map(|(url, v)| serde_json::from_value(v).ok().map(|r| (url, r)))
        .collect();
    if records.len() < total {
        warn!(
            skipped = total - records.len(),
            kept = records.len(),
            "health overlay records this build cannot read were left out"
        );
    }
    Ok(records)
}

/// Persisted per-resource liveness record (overlay `bazaar/health.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthRecord {
    pub status: HealthStatus,
    #[serde(default)]
    pub last_checked: Option<u64>,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_ok: u32,
    #[serde(default)]
    pub consecutive_fail: u32,
    #[serde(default)]
    pub next_probe_at: u64,
    #[serde(default)]
    pub quarantined_at: Option<u64>,
    /// Cumulative probe totals (for WS-E uptime attestation).
    #[serde(default)]
    pub total_probes: u64,
    #[serde(default)]
    pub total_ok: u64,
    /// HTTP method of the last probe of an HTTP listing. Absent on a record
    /// written before the prober honoured a listing's declared method -- every
    /// one of those was a GET -- and on MCP endpoints, which are probed by
    /// their handshake whatever they declare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_method: Option<String>,
    /// Why the record is quarantined, while it is. Absent on a record written
    /// before the reason was kept; [`Self::reason`] reads those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_reason: Option<QuarantineReason>,
    /// The method this origin's own challenge names (`resource.method` of its
    /// 402), for a listing whose catalog record declares none. Where the next
    /// probe of such a listing starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned_method: Option<String>,
    /// When the LAST probe verified the resource: a valid x402 challenge in a
    /// 402 that passed the drift check, or -- for an MCP endpoint -- a
    /// handshake that listed at least one tool; cleared by any probe that did
    /// not. What "verified alive" is measured from ([`is_verified_alive`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<u64>,
    /// How `verified_at` was earned. Absent with it, and on a record verified
    /// before this field existed, which only a challenge could verify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_by: Option<VerifiedBy>,
    /// Tools the last MCP handshake listed (0 when it listed none or did not
    /// get that far). Written by every handshake of a build that asks
    /// `tools/list`, so its absence on an MCP record means no such probe has
    /// run yet ([`unverified_legacy_alive`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_tools: Option<u32>,
    /// The drift rule ([`DRIFT_RULE`]) under which the last probe of a payTo
    /// drift hold judged it. Absent (or older) on a hold the current rule has
    /// not looked at yet, which is probed once more straight away
    /// ([`probed_with_another_request`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_rule: Option<u8>,
    /// Whether the listing's origin vouches for it ([`Ownership`]): written for
    /// a listing from an open route ([`needs_origin_proof`]) once a probe
    /// verified it alive ([`prove_from_cache`], [`read_wanted_origin`]).
    /// Absent on every other listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<Ownership>,
    /// The listing `ownership` was reached on
    /// ([`crate::types_v2::DiscoveryResource::registered_fingerprint`]): the
    /// record is keyed by URL, and a verdict is about one listing
    /// ([`HealthState::ownership_of`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_basis: Option<String>,
    /// When the read that reached `ownership` was made, for a verdict the
    /// origin gave (attested or unattested); absent on `unknown`. How long a
    /// read that did not complete leaves it standing
    /// ([`HealthTracker::note_ownership`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_read_at: Option<u64>,
}

/// The drift check's revision, recorded on the holds it judges. 2 compares
/// recipients per network ([`compare_recipients`]): a build before it held a
/// listing whose challenge added a network, and those holds are looked at
/// again once.
const DRIFT_RULE: u8 = 2;

impl HealthRecord {
    /// Why the record is quarantined, `None` when it is not.
    ///
    /// A record from before the reason was kept is read by its signature: a
    /// fail-class probe never carries a 402 (402 is alive, or drift), and a
    /// drift zeroes the alive streak, so a quarantined record whose last probe
    /// answered 402 with no alive streak was put there by a payTo drift. One
    /// alive probe into a recovery (a streak of 1) reads as the fail streak it
    /// is recovering from: it has already seen one clean challenge.
    fn reason(&self) -> Option<QuarantineReason> {
        if self.status != HealthStatus::Quarantined {
            return None;
        }
        let drift_signature = self.http_status == Some(402) && self.consecutive_ok == 0;
        Some(self.quarantine_reason.unwrap_or(if drift_signature {
            QuarantineReason::PayToDrift
        } else {
            QuarantineReason::FailStreak
        }))
    }

    fn to_state(&self) -> HealthState {
        // The same number the uptime attestation publishes
        // (`HealthTracker::uptime`), so the listing and the on-chain feedback
        // can never disagree about it.
        let uptime_bps = (self.total_probes > 0)
            .then(|| ((self.total_ok as u128 * 10_000) / self.total_probes as u128) as u16);
        HealthState {
            status: self.status,
            last_checked: self.last_checked,
            http_status: self.http_status,
            latency_ms: self.latency_ms,
            uptime_bps,
            probe_count: (self.total_probes > 0).then_some(self.total_probes),
            probe_method: self.probe_method.clone(),
            quarantine_reason: self.reason(),
            verified_at: self.verified_at,
            verified_by: self
                .verified_at
                .map(|_| self.verified_by.unwrap_or(VerifiedBy::X402Challenge)),
            ownership: self.ownership,
            ownership_basis: self.ownership_basis.clone(),
            ownership_read_at: self.ownership_read_at,
        }
    }

    /// The method the last probe used; a record without one was a GET.
    fn last_method(&self) -> ProbeMethod {
        self.probe_method
            .as_deref()
            .and_then(ProbeMethod::parse)
            .unwrap_or(ProbeMethod::Get)
    }

    /// Held in quarantine by a payTo drift rather than by failures. No 402 lifts
    /// such a hold early, whatever the request: it keeps its two-probe recovery.
    fn held_for_drift(&self) -> bool {
        self.reason() == Some(QuarantineReason::PayToDrift)
    }
}

/// Outcome class of a single probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ProbeClass {
    #[default]
    Alive,
    AuthGated,
    Degraded,
    Fail,
    Unprobeable,
    /// The live 402 pays a recipient the listing never declared — a hijack
    /// signal. Quarantines immediately, bypassing the failure hysteresis.
    PayToDrift,
}

struct S3Overlay {
    client: aws_sdk_s3::Client,
    bucket: String,
    key: String,
}

/// In-memory health records + optional S3 overlay persistence.
pub struct HealthTracker {
    records: Arc<RwLock<HashMap<String, HealthRecord>>>,
    overlay: RwLock<Option<S3Overlay>>,
    dirty: AtomicBool,
    /// Unix seconds of the last successful upload. `0` means never.
    last_persist: AtomicU64,
    /// ETag of the overlay this process last read or wrote.
    ///
    /// Only a replica that does NOT own the discovery jobs uses it: with the
    /// job lease exactly one task probes, so this is how the others learn what
    /// it found -- a HEAD, and a read of the 5 MB object only when it moved.
    etag: RwLock<Option<String>>,
    /// Whether the records reflect the persisted overlay: true when there is
    /// none to read, once it was read, or once it was found not to exist.
    /// False from [`Self::expect_overlay`] until then.
    ///
    /// What is exposed is decided from these records, and a full catalog makes
    /// room only from what is not exposed. An overlay that could not be read
    /// makes everything look unexposed. The listing is then empty until it is
    /// read -- nothing unverified is shown -- but while this is false an import
    /// does not evict verified copies as if they were pending, and no upload
    /// overwrites the good overlay ([`Self::is_loaded`], [`Self::persist`]).
    loaded: AtomicBool,
    /// Each origin's `/.well-known/x402`, as last read, keyed by origin
    /// (`scheme://host[:port]`): one read per origin per cache window, whatever
    /// number of self-registered listings it has ([`prove_from_cache`]). Kept in
    /// memory only; the verdict it produced is persisted on each listing.
    origin_files: RwLock<HashMap<String, CachedOriginFile>>,
    /// The origins whose file a verified listing is waiting on. A probe never
    /// reads it: the tick reads each one once, in a request slot of its own on
    /// its host ([`plan_tick`], [`read_wanted_origin`]). Bounded by the
    /// catalog's origins; an origin leaves when it is read.
    origins_wanted: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

impl Default for HealthTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthTracker {
    pub fn new() -> Self {
        Self {
            records: Arc::new(RwLock::new(HashMap::new())),
            overlay: RwLock::new(None),
            dirty: AtomicBool::new(false),
            last_persist: AtomicU64::new(0),
            etag: RwLock::new(None),
            loaded: AtomicBool::new(true),
            origin_files: RwLock::new(HashMap::new()),
            origins_wanted: std::sync::Mutex::new(std::collections::BTreeSet::new()),
        }
    }

    /// Declare that a persisted overlay will be attached ([`Self::configure_s3`]),
    /// so that until it is read nothing treats the empty records as the truth.
    /// Called at startup before anything that imports into the catalog runs.
    pub fn expect_overlay(&self) {
        self.loaded.store(false, Ordering::SeqCst);
    }

    /// Whether the records reflect the persisted overlay (see `loaded`).
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::SeqCst)
    }

    /// Attach an S3 overlay and load any existing records. A read that fails
    /// for any reason other than the object not existing leaves the tracker
    /// not loaded; [`Self::persist`] tries again before it would write.
    pub async fn configure_s3(&self, bucket: String, key: String) {
        let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        let client = aws_sdk_s3::Client::new(&config);
        let overlay = S3Overlay {
            client,
            bucket,
            key,
        };
        self.load_overlay(&overlay).await;
        *self.overlay.write().await = Some(overlay);
    }

    /// Read the persisted overlay into the records, keeping any record this
    /// process wrote since it started (those are newer). Sets `loaded` when the
    /// object was read or does not exist; anything else leaves it as it was.
    async fn load_overlay(&self, overlay: &S3Overlay) {
        let obj = match overlay
            .client
            .get_object()
            .bucket(&overlay.bucket)
            .key(&overlay.key)
            .send()
            .await
        {
            Ok(obj) => obj,
            Err(e) => {
                if e.as_service_error().is_some_and(|s| s.is_no_such_key()) {
                    info!("No existing health overlay (starting empty)");
                    self.loaded.store(true, Ordering::SeqCst);
                } else {
                    warn!(
                        error = %e,
                        "Could not read the health overlay; nothing is exposed or evicted on an empty view until it is read"
                    );
                }
                return;
            }
        };
        // Read the version BEFORE the body: `collect()` consumes the output,
        // and an ETag taken afterwards would have to come from somewhere else.
        let etag = obj.e_tag().map(str::to_string);
        let Ok(bytes) = obj.body.collect().await else {
            warn!("Could not read the health overlay body; will retry");
            return;
        };
        match parse_overlay(&bytes.into_bytes()) {
            Ok(mut loaded) => {
                let n = loaded.len();
                let mut records = self.records.write().await;
                loaded.extend(records.drain());
                *records = loaded;
                drop(records);
                *self.etag.write().await = etag;
                self.loaded.store(true, Ordering::SeqCst);
                info!(count = n, "Loaded health overlay from S3");
            }
            Err(e) => warn!(error = %e, "Health overlay parse failed; will retry"),
        }
    }

    /// Cumulative uptime for a URL as `(uptime_bps, total_probes, total_ok)`
    /// (WS-E attestation). `None` until the URL has at least one probe.
    pub async fn uptime(&self, url: &str) -> Option<(u16, u64, u64)> {
        let records = self.records.read().await;
        let r = records.get(url)?;
        if r.total_probes == 0 {
            return None;
        }
        let bps = ((r.total_ok as u128 * 10_000) / r.total_probes as u128) as u16;
        Some((bps, r.total_probes, r.total_ok))
    }

    /// Drop records for URLs the catalog no longer holds.
    ///
    /// The overlay is keyed by URL and written WHOLE on every prober tick. It
    /// only ever grew: nothing removed a record when its resource left the
    /// catalog, so on 2026-09-10 it reached 9.8 MB -- uploaded every 60 seconds,
    /// for resources that no longer exist. Pruning it against the catalog is not
    /// a loss: a record whose URL we no longer list is a record nothing can read.
    ///
    /// # An empty catalog prunes nothing
    ///
    /// A task whose S3 read fails at startup does not stop: `main` falls back to
    /// an empty in-memory registry and keeps serving. Its prober would then
    /// offer an empty keep-set, and pruning against it would delete the whole
    /// overlay -- every resource's liveness history and the cumulative counts
    /// the uptime attestation is built from -- because one GET failed. Same rule
    /// as the catalog store's: a read we could not complete tells us nothing,
    /// and must never become a delete.
    ///
    /// Returns how many were dropped.
    pub async fn retain_urls(&self, keep: &std::collections::HashSet<String>) -> usize {
        if keep.is_empty() {
            return 0;
        }
        let mut records = self.records.write().await;
        let before = records.len();
        records.retain(|url, _| keep.contains(url));
        let dropped = before - records.len();
        drop(records);
        if dropped > 0 {
            self.dirty.store(true, Ordering::SeqCst);
        }
        dropped
    }

    /// Response-facing snapshot: url -> HealthState, for annotating listings.
    pub async fn snapshot(&self) -> HashMap<String, HealthState> {
        self.records
            .read()
            .await
            .iter()
            .map(|(u, r)| (u.clone(), r.to_state()))
            .collect()
    }

    /// The URLs held in quarantine for less than
    /// [`QUARANTINE_PROTECTION_SECS`] at `now`: holds still being judged.
    ///
    /// What a full catalog must not evict to make room
    /// (`DiscoveryRegistry::protected_in`). A quarantined listing is not
    /// exposed, so until 2.49.0 it counted as pending and was the FIRST thing
    /// eviction took -- and eviction also prunes its health record, the
    /// evidence of the hold, so the copy that came back (if the feed still
    /// offered it inside its first page) started again from nothing, and the
    /// one that did not never came back at all. A hold is a verdict in
    /// progress: two clean probes lift it, and the next probe of a drift hold
    /// comes 72 hours after the last. Protected for a week, it gets two of
    /// them; past that it is a listing that stayed broken, and evictable like
    /// any other pending copy.
    pub async fn held_in_quarantine(&self, now: u64) -> std::collections::HashSet<String> {
        self.records
            .read()
            .await
            .iter()
            .filter(|(_, r)| {
                r.status == HealthStatus::Quarantined
                    && r.quarantined_at
                        .is_some_and(|at| now.saturating_sub(at) < QUARANTINE_PROTECTION_SECS)
            })
            .map(|(url, _)| url.clone())
            .collect()
    }

    /// Whether `url` is held in quarantine now, for any reason: a hold only
    /// the prober lifts, after two clean probes in a row (a payTo-drift hold
    /// against the recipients the listing declares).
    pub async fn is_quarantined(&self, url: &str) -> bool {
        self.records
            .read()
            .await
            .get(url)
            .is_some_and(|r| r.status == HealthStatus::Quarantined)
    }

    /// Test hook: leave `url` quarantined since `at` for `reason`, as the
    /// prober would have.
    #[cfg(test)]
    pub(crate) async fn quarantine_for_test(&self, url: &str, reason: QuarantineReason, at: u64) {
        let record: HealthRecord = serde_json::from_value(serde_json::json!({
            "status": HealthStatus::Quarantined,
            "quarantined_at": at,
            "quarantine_reason": reason,
        }))
        .expect("a quarantined record");
        self.records.write().await.insert(url.to_string(), record);
    }

    /// Test hook: leave a URL in `status`, as the prober would have. Built
    /// through serde so it keeps compiling whatever fields the record gains.
    #[cfg(test)]
    pub(crate) async fn set_status_for_test(&self, url: &str, status: HealthStatus) {
        let record: HealthRecord = serde_json::from_value(serde_json::json!({ "status": status }))
            .expect("a health record needs only its status");
        self.records.write().await.insert(url.to_string(), record);
    }

    /// Minimum seconds between two uploads of the overlay.
    ///
    /// It was "every tick", i.e. every 60 seconds, because `dirty` is set by any
    /// probe and the sweep probes on every tick. On 2026-09-10 that was **5,0 MB
    /// uploaded every minute** -- 7 GB a day -- to record that some liveness
    /// counters moved. Nothing reads this object except a task that is starting.
    fn persist_interval_secs() -> u64 {
        crate::discovery_config::health_persist_secs()
    }

    /// Persist the overlay to S3 if it changed AND the debounce has elapsed.
    ///
    /// Never before the persisted overlay was read: an upload then would replace
    /// it with whatever this process probed since it started. Until it is read,
    /// this reads it instead.
    async fn persist(&self) {
        if !self.is_loaded() {
            let guard = self.overlay.read().await;
            if let Some(overlay) = guard.as_ref() {
                self.load_overlay(overlay).await;
            }
            return;
        }
        if !self.dirty.load(Ordering::SeqCst) {
            return;
        }
        let now = now_secs();
        let last = self.last_persist.load(Ordering::SeqCst);
        if last != 0 && now.saturating_sub(last) < Self::persist_interval_secs() {
            return;
        }
        let guard = self.overlay.read().await;
        let Some(overlay) = guard.as_ref() else {
            return;
        };
        let records = self.records.read().await;
        let body = match serde_json::to_vec(&*records) {
            Ok(b) => b,
            Err(e) => {
                error!(error = %e, "Health overlay serialize failed");
                return;
            }
        };
        drop(records);
        // Cleared HERE and nowhere earlier. An earlier clear consumes the flag
        // on every call that returns without writing -- no overlay configured,
        // or configuration not finished yet -- and the first real upload then
        // finds nothing to write. A failed PUT sets it back below.
        self.dirty.store(false, Ordering::SeqCst);
        match overlay
            .client
            .put_object()
            .bucket(&overlay.bucket)
            .key(&overlay.key)
            .body(body.into())
            .send()
            .await
        {
            Ok(out) => {
                self.last_persist.store(now, Ordering::SeqCst);
                // Remember what we wrote, so that if this task later stops
                // owning the jobs its first refresh does not re-read its own
                // object.
                *self.etag.write().await = out.e_tag().map(str::to_string);
            }
            Err(e) => {
                self.dirty.store(true, Ordering::SeqCst);
                error!(error = %e, "Failed to persist health overlay");
            }
        }
    }

    /// Re-read the overlay if the object moved. Non-owners only.
    ///
    /// The counterpart of single ownership for liveness: one task probes, and
    /// this is how the other two learn what it found. Without it a non-owner
    /// would annotate every listing with the health it loaded at boot, and
    /// quarantine decisions made hours ago would be the newest it ever had.
    ///
    /// A HEAD first, and a GET only when the ETag moved. The overlay is ~5.8 MB
    /// and usually unchanged between refreshes, so the cheap question is the
    /// one worth asking every time. Best-effort throughout: a failed refresh
    /// leaves the copy this task already has, which is exactly what it had
    /// before this existed.
    pub async fn refresh_overlay(&self) {
        let guard = self.overlay.read().await;
        let Some(overlay) = guard.as_ref() else {
            return;
        };

        let head = match overlay
            .client
            .head_object()
            .bucket(&overlay.bucket)
            .key(&overlay.key)
            .send()
            .await
        {
            Ok(head) => head,
            Err(e) => {
                debug!(error = %e, "Could not check the health overlay for changes");
                return;
            }
        };

        let latest = head.e_tag().map(str::to_string);
        // An unreadable ETag means "reload": the alternative is to skip
        // forever on a store that stops reporting one.
        if latest.is_some() && latest == *self.etag.read().await {
            return;
        }

        let obj = match overlay
            .client
            .get_object()
            .bucket(&overlay.bucket)
            .key(&overlay.key)
            .send()
            .await
        {
            Ok(obj) => obj,
            Err(e) => {
                debug!(error = %e, "Could not re-read the health overlay");
                return;
            }
        };
        let etag = obj.e_tag().map(str::to_string);
        let Ok(bytes) = obj.body.collect().await else {
            return;
        };
        match parse_overlay(&bytes.into_bytes()) {
            Ok(loaded) => {
                let n = loaded.len();
                *self.records.write().await = loaded;
                *self.etag.write().await = etag;
                self.loaded.store(true, Ordering::SeqCst);
                info!(
                    count = n,
                    "Reloaded the health overlay published by the job owner"
                );
            }
            // A parse failure must NOT empty the records: what is in memory is
            // still the last good view, and replacing it with nothing would
            // un-quarantine every dead endpoint in the catalog.
            Err(e) => warn!(error = %e, "Health overlay parse failed; keeping the current records"),
        }
    }

    /// Where the next probe of a listing that declares nothing starts: the
    /// method its own challenge named (`resource.method`), else the one the
    /// last probe used -- which, after a fallback, is the one that answered.
    async fn recorded_method(&self, url: &str) -> Option<ProbeMethod> {
        self.records
            .read()
            .await
            .get(url)
            .and_then(|r| r.learned_method.as_deref().or(r.probe_method.as_deref()))
            .and_then(ProbeMethod::parse)
    }

    /// Apply a probe result to the record for `url`, driving the state machine.
    ///
    /// `method` is the request the probe sent, for an HTTP listing; `None` for
    /// a probe the method does not describe (the MCP handshake), which leaves
    /// the record's method alone.
    async fn record_probe(
        &self,
        url: &str,
        class: ProbeClass,
        http: Option<u16>,
        latency: u64,
        method: Option<ProbeMethod>,
    ) {
        let now = now_secs();
        let mut records = self.records.write().await;
        let rec = records.entry(url.to_string()).or_insert(HealthRecord {
            status: HealthStatus::Unknown,
            last_checked: None,
            http_status: None,
            latency_ms: None,
            consecutive_ok: 0,
            consecutive_fail: 0,
            next_probe_at: 0,
            quarantined_at: None,
            total_probes: 0,
            total_ok: 0,
            probe_method: None,
            quarantine_reason: None,
            learned_method: None,
            verified_at: None,
            verified_by: None,
            mcp_tools: None,
            drift_rule: None,
            ownership: None,
            ownership_basis: None,
            ownership_read_at: None,
        });
        // A record from before the reason was kept gets it now, read off its
        // signature while the last status code is still the one that set it.
        rec.quarantine_reason = rec.reason();
        // Evidence about one request says nothing about another. A listing
        // that declares POST and was probed with GET collected 405s and 404s
        // from a request it never serves; when the request changes, the
        // streaks restart, and a quarantine the other request built is lifted
        // by the first live challenge this one gets. Not a drift hold: that is
        // a security hold, and it keeps its own recovery rule.
        let request_changed = method.is_some_and(|m| rec.last_method() != m);
        let drift_hold = rec.held_for_drift();
        // This probe is the current rule judging the hold (or putting one in
        // place), so the one early look an older hold gets is spent.
        if drift_hold || class == ProbeClass::PayToDrift {
            rec.drift_rule = Some(DRIFT_RULE);
        }
        let quarantined_by_other_request =
            request_changed && rec.status == HealthStatus::Quarantined && !drift_hold;
        if request_changed {
            rec.consecutive_ok = 0;
            rec.consecutive_fail = 0;
        }
        if let Some(m) = method {
            rec.probe_method = Some(m.as_str().to_string());
        }
        rec.last_checked = Some(now);
        rec.http_status = http;
        rec.latency_ms = Some(latency);
        if class != ProbeClass::Unprobeable {
            rec.total_probes = rec.total_probes.saturating_add(1);
            if matches!(
                class,
                ProbeClass::Alive | ProbeClass::AuthGated | ProbeClass::Degraded
            ) {
                rec.total_ok = rec.total_ok.saturating_add(1);
            }
        }

        match class {
            // A drift hold is a security hold. An answer that is not a payment
            // challenge -- a 401, a 405, a 400 to `{}`, a hop to a private
            // address -- says nothing about who gets paid, so it cannot lift
            // it: only two clean challenges in a row do.
            ProbeClass::AuthGated | ProbeClass::Degraded | ProbeClass::Unprobeable
                if drift_hold =>
            {
                rec.consecutive_ok = 0;
                rec.next_probe_at = now + BACKOFF_SECS[BACKOFF_SECS.len() - 1];
            }
            ProbeClass::Alive => {
                rec.consecutive_ok = rec.consecutive_ok.saturating_add(1);
                rec.consecutive_fail = 0;
                let recovering = rec.status == HealthStatus::Quarantined;
                if !recovering
                    || quarantined_by_other_request
                    || rec.consecutive_ok >= RECOVER_AFTER_OK
                {
                    rec.status = HealthStatus::Alive;
                    rec.quarantined_at = None;
                    rec.next_probe_at = now + alive_reprobe_secs();
                } else {
                    // Still quarantined but recovering — re-probe soon to confirm.
                    rec.next_probe_at = now + BACKOFF_SECS[0];
                }
            }
            ProbeClass::AuthGated => {
                rec.consecutive_fail = 0;
                rec.status = HealthStatus::AuthGated;
                rec.quarantined_at = None;
                rec.next_probe_at = now + HEALTHY_REPROBE_SECS;
            }
            ProbeClass::Degraded => {
                rec.consecutive_fail = 0;
                rec.status = HealthStatus::Degraded;
                rec.next_probe_at = now + HEALTHY_REPROBE_SECS;
            }
            ProbeClass::Fail => {
                rec.consecutive_ok = 0;
                rec.consecutive_fail = rec.consecutive_fail.saturating_add(1);
                if rec.consecutive_fail >= QUARANTINE_AFTER_FAILS {
                    if rec.status != HealthStatus::Quarantined {
                        rec.quarantined_at = Some(now);
                        rec.quarantine_reason = Some(QuarantineReason::FailStreak);
                    }
                    rec.status = HealthStatus::Quarantined;
                }
                let idx =
                    (rec.consecutive_fail.saturating_sub(1) as usize).min(BACKOFF_SECS.len() - 1);
                rec.next_probe_at = now + BACKOFF_SECS[idx];
            }
            ProbeClass::Unprobeable => {
                rec.status = HealthStatus::Unprobeable;
                rec.next_probe_at = now + HEALTHY_REPROBE_SECS;
            }
            ProbeClass::PayToDrift => {
                // Security event, not a liveness event: quarantine on the first
                // observation rather than after the usual failure streak.
                rec.consecutive_ok = 0;
                rec.consecutive_fail = QUARANTINE_AFTER_FAILS;
                if rec.status != HealthStatus::Quarantined {
                    rec.quarantined_at = Some(now);
                }
                rec.status = HealthStatus::Quarantined;
                rec.quarantine_reason = Some(QuarantineReason::PayToDrift);
                rec.next_probe_at = now + BACKOFF_SECS[BACKOFF_SECS.len() - 1];
            }
        }
        if rec.status != HealthStatus::Quarantined {
            rec.quarantine_reason = None;
        }
        self.dirty.store(true, Ordering::SeqCst);
    }

    /// Record whether the probe just recorded for `url` verified it, and how: a
    /// 402 whose challenge we could read and that passed the drift check, or an
    /// MCP handshake that listed a tool. `None` -- any other outcome -- clears
    /// it: "verified alive" is about the LAST probe, not the best one.
    async fn note_verified(&self, url: &str, by: Option<VerifiedBy>) {
        if let Some(rec) = self.records.write().await.get_mut(url) {
            let at = by.map(|_| now_secs());
            if rec.verified_at != at || rec.verified_by != by {
                rec.verified_at = at;
                rec.verified_by = by;
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Record how many tools the MCP handshake just recorded for `url` listed.
    async fn note_mcp_tools(&self, url: &str, tools: u32) {
        if let Some(rec) = self.records.write().await.get_mut(url) {
            if rec.mcp_tools != Some(tools) {
                rec.mcp_tools = Some(tools);
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Record a verified-alive probe of `url` with `method`, as the prober does
    /// when a 402 with a readable challenge answers the right request. For
    /// tests (this crate's and the integration suite) that need a listing to be
    /// exposed without a network round trip.
    #[doc(hidden)]
    #[allow(dead_code)]
    pub async fn mark_verified(&self, url: &str, method: ProbeMethod) {
        self.record_probe(url, ProbeClass::Alive, Some(402), 1, Some(method))
            .await;
        self.note_verified(url, Some(VerifiedBy::X402Challenge))
            .await;
    }

    /// Record an MCP handshake of `url` that listed `tools` tools, as the
    /// prober does; verified when it listed at least one. For tests, like
    /// [`Self::mark_verified`].
    #[doc(hidden)]
    #[allow(dead_code)]
    pub async fn mark_mcp_handshake(&self, url: &str, tools: u32) {
        self.record_probe(url, ProbeClass::Alive, Some(200), 1, None)
            .await;
        self.note_mcp_tools(url, tools).await;
        self.note_verified(url, (tools > 0).then_some(VerifiedBy::McpHandshake))
            .await;
    }

    /// Cumulative uptime aggregated over the URLs starting with `prefix` that
    /// are verified alive right now -- a curated product usually owns many
    /// resource URLs (all of MeshRelay's channels, every Tenjin article), so its
    /// attested uptime is the aggregate rather than one representative URL --
    /// and `None` when none is: an attestation, like every other public surface
    /// of the Bazaar, speaks only for what is exposed.
    pub async fn uptime_prefix_verified(
        &self,
        prefix: &str,
        now: u64,
        window: u64,
    ) -> Option<(u16, u64, u64)> {
        let records = self.records.read().await;
        let (mut probes, mut oks) = (0u64, 0u64);
        for (url, r) in records.iter() {
            if url.starts_with(prefix) && verified_recently(r.status, r.verified_at, now, window) {
                probes = probes.saturating_add(r.total_probes);
                oks = oks.saturating_add(r.total_ok);
            }
        }
        if probes == 0 {
            return None;
        }
        let bps = ((oks as u128 * 10_000) / probes as u128) as u16;
        Some((bps, probes, oks))
    }

    /// Remember the method this origin's own challenge names, for a listing
    /// whose catalog record declares none. Forget it with `None`.
    async fn learn_method(&self, url: &str, method: Option<ProbeMethod>) {
        let learned = method.map(|m| m.as_str().to_string());
        if let Some(rec) = self.records.write().await.get_mut(url) {
            if rec.learned_method != learned {
                rec.learned_method = learned;
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Record what `listing`'s origin said about it, from a read made at
    /// `read_at`.
    ///
    /// A read that did not complete (`Unknown`) does not erase a verdict the
    /// origin gave on this same listing within the observed-terms freshness
    /// window: an origin that answers 503 for a minute has not disowned its
    /// listing. Past that window it does -- a verdict nothing has confirmed for
    /// as long as a listing's own verification lasts is no longer evidence --
    /// and so does a verdict reached on another listing at the same URL
    /// (refutation of #122, P3-3 and P3-7).
    async fn note_ownership(
        &self,
        listing: &crate::types_v2::DiscoveryResource,
        verdict: Ownership,
        read_at: u64,
    ) {
        let basis = listing.registered_fingerprint();
        let window = crate::discovery_terms::freshness_window_secs();
        if let Some(rec) = self.records.write().await.get_mut(listing.url.as_str()) {
            let standing = rec.ownership.is_some_and(|o| o != Ownership::Unknown)
                && rec.ownership_basis.as_deref() == Some(basis.as_str())
                && rec
                    .ownership_read_at
                    .is_some_and(|at| read_at.saturating_sub(at) < window);
            if verdict == Ownership::Unknown && standing {
                return;
            }
            let read = (verdict != Ownership::Unknown).then_some(read_at);
            if rec.ownership != Some(verdict)
                || rec.ownership_basis.as_deref() != Some(basis.as_str())
                || rec.ownership_read_at != read
            {
                rec.ownership = Some(verdict);
                rec.ownership_basis = Some(basis);
                rec.ownership_read_at = read;
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Whether the last probe of `url` verified it.
    async fn verified(&self, url: &str) -> bool {
        self.records
            .read()
            .await
            .get(url)
            .is_some_and(|r| r.verified_at.is_some())
    }

    /// The origin's file as last read, and when, while it is still fresh at
    /// `now` and was read with `key` among the URLs it kept: a listing
    /// registered after the read is not in it, and waits on a read of its own.
    async fn cached_origin_file(
        &self,
        origin: &str,
        key: &str,
        now: u64,
    ) -> Option<(OriginFile, u64)> {
        let files = self.origin_files.read().await;
        let cached = files.get(origin)?;
        (cached.fresh_at(now) && cached.kept.contains(key))
            .then(|| (cached.file.clone(), cached.read_at))
    }

    /// Note that a verified listing is waiting on `origin`'s file.
    fn want_origin(&self, origin: String) {
        if let Ok(mut wanted) = self.origins_wanted.lock() {
            wanted.insert(origin);
        }
    }

    /// The origins verified listings are waiting on, in a stable order.
    fn wanted_origins(&self) -> Vec<String> {
        self.origins_wanted
            .lock()
            .map(|wanted| wanted.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// `origin` was read, or nothing on it is waiting any more.
    fn settle_origin(&self, origin: &str) {
        if let Ok(mut wanted) = self.origins_wanted.lock() {
            wanted.remove(origin);
        }
    }

    /// Keep `file`, read with `kept` as the URLs worth keeping, and drop every
    /// read that is no longer fresh: what the cache holds is bounded by the
    /// catalog, never by what origins publish.
    async fn cache_origin_file(
        &self,
        origin: &str,
        file: OriginFile,
        kept: HashSet<String>,
        now: u64,
    ) {
        let mut files = self.origin_files.write().await;
        files.retain(|_, cached| cached.fresh_at(now));
        files.insert(
            origin.to_string(),
            CachedOriginFile {
                read_at: now,
                file,
                kept,
            },
        );
    }
}

// ============================================================================
// Origin proof of ownership (self-registered listings)
// ============================================================================
//
// `POST /discovery/register` takes a URL from anyone, and so does a settlement
// whose payer asks for it to be discoverable. The probe ties an HTTP listing's
// payTo to its live 402 (an MCP handshake reads no terms at all), but nothing
// tied the listing to its origin: a stranger could list somebody else's endpoint
// with the real payTo copied from its 402 and a description, category and tags
// of their own, and it went public as soon as the endpoint answered.
//
// The proof is the origin's own word, and it has to cover what the registrant
// wrote, not only the URL: `/.well-known/x402` on the listing's own origin
// carries an entry for the URL that declares the listing's recipients and its
// description, the category, provider and tags the listing names, and the
// `extensions` it registered past what the probe verified on its own. An entry
// that only lists the URL vouches for nothing. The prober reads the file --
// never the register request, which makes no outbound fetch -- once per origin
// per cache window, once a probe verified a listing from one of those two
// routes alive: never inside the probe, but on the next tick, in a request slot
// of its own on the origin's host (`read_wanted_origin`). It records the verdict
// on each listing (`health.ownership`), bound to the listing it judged.
//
// Phase 1 only publishes it. `DISCOVERY_REQUIRE_ORIGIN_PROOF=true` (phase 2)
// stops exposing such a listing its origin has not attested
// (`DiscoveryRegistry::is_exposed`).

/// Whether a listing from `source` came in on a route that takes a URL from
/// anyone, and so has to earn its origin's word: `POST /discovery/register`,
/// and a settlement whose payer asked for discovery (its listing takes the
/// description the payer sent). Crawled and aggregated listings come from
/// documents their publishers wrote.
pub fn needs_origin_proof(source: DiscoverySource) -> bool {
    matches!(
        source,
        DiscoverySource::SelfRegistered | DiscoverySource::Settlement
    )
}

/// Largest `/.well-known/x402` body read. A file describing a whole API is a
/// few KB; past this it is not one. Published by `GET /discovery/config`.
pub const WELL_KNOWN_MAX_BYTES: usize = 512 * 1024;

/// What an origin's file declares about one URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OriginEntry {
    /// The recipients its `accepts` declare, as the drift check compares them.
    recipients: Vec<DeclaredRecipient>,
    description: Option<String>,
    category: Option<String>,
    provider: Option<String>,
    /// Lowercased.
    tags: Vec<String>,
    /// Its `extensions`, within the bounds of a registered one.
    extensions: Option<serde_json::Value>,
}

/// An origin's `/.well-known/x402`, as one read found it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OriginFile {
    /// The file answered; its entries for the catalog's URLs on this origin, by
    /// canonical URL.
    Lists(HashMap<String, OriginEntry>),
    /// The origin says there is no file: 404 or another refusal of the file
    /// itself, a file served from another host, one too large to be such a
    /// file, or a JSON document that lists no resources -- `{}` is the origin
    /// emptying its file, not a WAF.
    Absent,
    /// The read said nothing: network error, SSRF refusal, 401/403 (a WAF), 429,
    /// 5xx, or a 2xx that is not JSON at all (a CDN challenge page).
    Failed,
}

/// One read of an origin's `/.well-known/x402`: what it found, and how the
/// origin answered, for its host's backoff ([`read_wanted_origin`]).
#[derive(Debug)]
struct OriginRead {
    file: OriginFile,
    /// The status the origin answered with; `None` when the request got no
    /// answer (refused by the connector, reset, timed out).
    status: Option<u16>,
    /// Its `Retry-After`, when it sent one.
    retry_after: Option<Duration>,
}

#[derive(Debug, Clone)]
struct CachedOriginFile {
    read_at: u64,
    file: OriginFile,
    /// The catalog URLs on this origin when it was read: the only entries kept.
    kept: HashSet<String>,
}

impl CachedOriginFile {
    /// Still usable at `now`: an answer for the cache window, a read that did
    /// not complete for the (shorter) retry window.
    fn fresh_at(&self, now: u64) -> bool {
        let window = crate::discovery_config::origin_proof_cache_secs();
        let ttl = match self.file {
            OriginFile::Failed => crate::discovery_config::origin_proof_retry_secs().min(window),
            _ => window,
        };
        now.saturating_sub(self.read_at) < ttl
    }
}

/// A trimmed, non-empty string field.
fn declared_text(value: Option<&serde_json::Value>) -> Option<String> {
    value?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The entries a `/.well-known/x402` body declares for the URLs `keep` accepts,
/// by canonical URL; `None` when the body is not such a file. An entry is an
/// object in the crawler's format (`url`, `accepts`, `description`,
/// `metadata`). A bare URL string, an entry whose URL does not parse, one that
/// declares no recipient, and one for a URL `keep` refuses are skipped -- the
/// last so that a file listing tens of thousands of URLs costs the catalog's
/// share of them, not its own size.
fn listed_entries(body: &str, keep: impl Fn(&str) -> bool) -> Option<HashMap<String, OriginEntry>> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let resources = value.get("resources")?.as_array()?;
    let mut entries = HashMap::new();
    for item in resources {
        let Some(url) = item.get("url").and_then(|u| u.as_str()) else {
            continue;
        };
        let Ok(canonical) = crate::discovery_security::canonical_url(url) else {
            continue;
        };
        if !keep(&canonical.key) {
            continue;
        }
        let recipients: Vec<DeclaredRecipient> = item
            .get("accepts")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
            .filter_map(|option| {
                Some(DeclaredRecipient::new(
                    option.get("network")?.as_str()?,
                    option.get("payTo")?.as_str()?,
                ))
            })
            .collect();
        if recipients.is_empty() {
            continue;
        }
        let metadata = item.get("metadata");
        let tags = metadata
            .and_then(|m| m.get("tags"))
            .and_then(|t| t.as_array())
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str())
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        entries.insert(
            canonical.key,
            OriginEntry {
                recipients,
                description: declared_text(item.get("description")),
                category: declared_text(metadata.and_then(|m| m.get("category"))),
                provider: declared_text(metadata.and_then(|m| m.get("provider"))),
                tags,
                extensions: crate::discovery_price::sanitize_extensions(
                    item.get("extensions").cloned(),
                ),
            },
        );
    }
    Some(entries)
}

/// `value` without the objects that hold nothing, at any depth; `None` when
/// that is all of it.
fn without_empty_objects(value: serde_json::Value) -> Option<serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => {
            let kept: serde_json::Map<String, serde_json::Value> = map
                .into_iter()
                .filter_map(|(k, v)| Some((k, without_empty_objects(v)?)))
                .collect();
            (!kept.is_empty()).then_some(serde_json::Value::Object(kept))
        }
        other => Some(other),
    }
}

/// What a listing's `extensions` claim on the registrant's word alone: the
/// registered part ([`crate::types_v2::DiscoveryResource::registered_extensions`],
/// so not what was adopted from its 402), less the request the probe itself
/// verified -- the input's `type` and `method`, which its 402 answered to.
fn registrant_claims(listing: &crate::types_v2::DiscoveryResource) -> Option<serde_json::Value> {
    let mut claims = listing.registered_extensions()?;
    if let Some(serde_json::Value::Object(input)) = claims.pointer_mut("/bazaar/info/input") {
        input.remove("type");
        input.remove("method");
    }
    without_empty_objects(claims)
}

/// Whether `theirs` declares everything `ours` does: every key of an object,
/// with the same value at every depth.
fn declares_all_of(ours: &serde_json::Value, theirs: Option<&serde_json::Value>) -> bool {
    match (ours, theirs) {
        (serde_json::Value::Object(ours), Some(serde_json::Value::Object(theirs))) => ours
            .iter()
            .all(|(key, value)| declares_all_of(value, theirs.get(key))),
        (ours, Some(theirs)) => ours == theirs,
        (_, None) => false,
    }
}

/// Whether `entry` vouches for what `listing` declares: every recipient (an
/// MCP listing's recipients are checked nowhere else), its description, the
/// category, provider and tags it names, and its `extensions` -- the schema an
/// agent reads to call it -- past what the probe verified
/// ([`registrant_claims`]). A field the listing leaves empty claims nothing
/// and needs no word.
fn entry_vouches_for(entry: &OriginEntry, listing: &crate::types_v2::DiscoveryResource) -> bool {
    let named = |ours: Option<&String>, theirs: &Option<String>| match ours
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        None => true,
        Some(ours) => theirs
            .as_deref()
            .is_some_and(|theirs| theirs.eq_ignore_ascii_case(ours)),
    };
    let recipients = declared_recipients(&listing.accepts);
    let metadata = listing.metadata.as_ref();
    !recipients.is_empty()
        && recipients.iter().all(|r| entry.recipients.contains(r))
        && entry.description.as_deref() == Some(listing.description.trim())
        && named(metadata.and_then(|m| m.category.as_ref()), &entry.category)
        && named(metadata.and_then(|m| m.provider.as_ref()), &entry.provider)
        && metadata.is_none_or(|m| {
            m.tags
                .iter()
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .all(|t| entry.tags.contains(&t))
        })
        && registrant_claims(listing)
            .is_none_or(|claims| declares_all_of(&claims, entry.extensions.as_ref()))
}

/// The verdict a file gives `listing`, whose canonical key is `key`.
fn ownership_from(
    file: &OriginFile,
    key: &str,
    listing: &crate::types_v2::DiscoveryResource,
) -> Ownership {
    match file {
        OriginFile::Lists(entries) => match entries.get(key) {
            Some(entry) if entry_vouches_for(entry, listing) => Ownership::OriginAttested,
            _ => Ownership::Unattested,
        },
        OriginFile::Absent => Ownership::Unattested,
        OriginFile::Failed => Ownership::Unknown,
    }
}

/// Read `origin`'s `/.well-known/x402` through the probe transport (the same
/// SSRF-hardened connector, never a payment header), keeping the entries of the
/// URLs in `kept`.
///
/// Only an answer that says something about ownership is `Absent`: 404 or
/// another refusal of the file itself, one served from another host, one too
/// large to be such a file, a JSON document that lists no resources. A 401/403
/// and a 2xx that is not JSON at all are what a WAF or a CDN challenge answers
/// to a bot, often right after the probe, so they are `Failed` like a 429 or a
/// 5xx, and erase an earlier verdict only once it is no longer fresh
/// ([`HealthTracker::note_ownership`]).
async fn read_origin_file<T: ProbeTransport + ?Sized>(
    transport: &T,
    origin: &url::Url,
    kept: &HashSet<String>,
) -> OriginRead {
    let read = |file, status, retry_after| OriginRead {
        file,
        status,
        retry_after,
    };
    let Ok(well_known) = origin.join("/.well-known/x402") else {
        return read(OriginFile::Absent, None, None);
    };
    let mut response = match transport.send(&well_known, ProbeMethod::Get, None).await {
        Ok(r) => r,
        Err(_) => return read(OriginFile::Failed, None, None),
    };
    let status = response.status().as_u16();
    let answered = Some(status);
    if matches!(status, 401 | 403 | 429) || status >= 500 {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::discovery_revalidation::parse_retry_after);
        return read(OriginFile::Failed, answered, retry_after);
    }
    // Another host's answer vouches for nothing on this one.
    if !response.status().is_success() || !own_response(&well_known, &response) {
        return read(OriginFile::Absent, answered, None);
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > WELL_KNOWN_MAX_BYTES {
                    return read(OriginFile::Absent, answered, None);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => return read(OriginFile::Failed, answered, None),
        }
    }
    let Ok(body) = std::str::from_utf8(&body) else {
        return read(OriginFile::Failed, answered, None);
    };
    let file = match listed_entries(body, |key| kept.contains(key)) {
        Some(entries) => OriginFile::Lists(entries),
        // JSON from the origin itself that lists nothing -- `{}`, a file whose
        // `resources` is gone -- is the origin speaking, and it vouches for
        // nothing: an emptied file takes its word back (refutation of #122,
        // P3-3). Only a body that is not JSON at all says nothing.
        None if serde_json::from_str::<serde::de::IgnoredAny>(body).is_ok() => OriginFile::Absent,
        None => OriginFile::Failed,
    };
    read(file, answered, None)
}

/// The verdict a listing that a probe just verified gets without a request of
/// its own: from its origin's file as last read, while that read is fresh and
/// kept this URL ([`entry_vouches_for`]). Otherwise the listing waits on its
/// origin, whose file a tick reads in a request slot of its own on the host
/// ([`read_wanted_origin`]) -- never inside the probe, where every probe of the
/// origin in flight would read it and none would count against the host.
///
/// Only the canonical spelling of a URL is the origin's to vouch for.
async fn prove_from_cache(tracker: &HealthTracker, listing: &crate::types_v2::DiscoveryResource) {
    let now = now_secs();
    let canonical = match crate::discovery_security::canonical_url(listing.url.as_str()) {
        Ok(canonical) if canonical.key == listing.url.as_str() => canonical,
        _ => {
            return tracker
                .note_ownership(listing, Ownership::Unattested, now)
                .await
        }
    };
    let origin = canonical.url.origin().ascii_serialization();
    match tracker
        .cached_origin_file(&origin, &canonical.key, now)
        .await
    {
        Some((file, read_at)) => {
            let verdict = ownership_from(&file, &canonical.key, listing);
            tracker.note_ownership(listing, verdict, read_at).await;
        }
        None => tracker.want_origin(origin),
    }
}

/// Read `origin`'s `/.well-known/x402` -- the one read a tick makes of it, in a
/// request slot of its own on its host ([`plan_tick`]) -- keeping the entries
/// of the catalog's URLs on it, and give every listing there that is waiting on
/// it its verdict: each one from an open route ([`needs_origin_proof`]) whose
/// last probe verified it.
///
/// Polite like a probe: nothing is read while the host is held off, and a 429,
/// a 5xx or no answer at all holds it off ([`RevalidationQueue::note_refusal`],
/// with the origin's own `Retry-After`). An origin still held stays waiting.
///
/// [`RevalidationQueue::note_refusal`]: crate::discovery_revalidation::RevalidationQueue::note_refusal
async fn read_wanted_origin<T: ProbeTransport + ?Sized>(
    transport: &T,
    registry: &DiscoveryRegistry,
    tracker: &HealthTracker,
    origin: &str,
) {
    let now = now_secs();
    let queue = registry.revalidation();
    if queue.holds(origin, now).await {
        return;
    }
    let kept = registry.urls_on_origin(origin).await;
    let origin_url = match url::Url::parse(origin) {
        Ok(url) if !kept.is_empty() => url,
        // Nothing of the catalog is left on it, or it is not an origin.
        _ => return tracker.settle_origin(origin),
    };
    let read = read_origin_file(transport, &origin_url, &kept).await;
    match read.status {
        Some(429) | Some(503) => queue.note_refusal(origin, read.retry_after, now).await,
        Some(code) if code >= 500 => queue.note_refusal(origin, None, now).await,
        None => queue.note_refusal(origin, None, now).await,
        Some(_) => queue.note_success(origin).await,
    }
    tracker
        .cache_origin_file(origin, read.file.clone(), kept.clone(), now)
        .await;
    tracker.settle_origin(origin);
    for key in &kept {
        if !tracker.verified(key).await {
            continue;
        }
        let Some(listing) = registry
            .get(key)
            .await
            .filter(|r| needs_origin_proof(r.source))
        else {
            continue;
        };
        let verdict = ownership_from(&read.file, key, &listing);
        tracker.note_ownership(&listing, verdict, now).await;
    }
}

/// JSON-RPC `initialize` handshake used to probe MCP endpoints, which answer
/// POST-only JSON-RPC rather than a bare GET 402.
const MCP_INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"uvd-bazaar-health","version":"1.0"}}}"#;

/// The notification a client sends once `initialize` succeeded; a server may
/// refuse other requests until it arrives.
const MCP_INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

/// The read-only request whose answer verifies an MCP endpoint: the tools it
/// serves. Nothing is called; listing is all.
const MCP_TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;

/// Requests one MCP handshake sends, what its probe reserves on its host and
/// on the tick's budget ([`ProbeTarget::slots`]).
const MCP_HANDSHAKE_REQUESTS: usize = 3;

/// What an MCP endpoint's probe found.
#[derive(Debug, Default)]
struct McpProbe {
    class: ProbeClass,
    /// The status of the `initialize` answer: what the record shows.
    http: Option<u16>,
    latency_ms: u64,
    /// Tools `tools/list` returned, when the handshake got that far and the
    /// answer was a JSON-RPC result carrying a `tools` array; `None` otherwise.
    tools: Option<u32>,
}

/// Probe an MCP endpoint by its handshake: `initialize`, the `initialized`
/// notification, then `tools/list`, each a fixed JSON-RPC body of ours, with
/// the session id the server assigned (if any) sent back to it.
///
/// Liveness is the `initialize` answer, classified as it always was (a 2xx
/// JSON-RPC reply, or a 402, is live). VERIFIED is more: the owner's rule of
/// 2026-10-02 -- `initialize` returned a JSON-RPC result and `tools/list`
/// listed at least one tool. An answer is read up to
/// [`MAX_PROBE_RESPONSE_BYTES`], as JSON or as an event stream.
async fn probe_mcp<T: ProbeTransport + ?Sized>(transport: &T, url: &url::Url) -> McpProbe {
    let start = std::time::Instant::now();
    let result = transport.send_mcp(url, MCP_INITIALIZE, None).await;
    let latency_ms = start.elapsed().as_millis() as u64;
    let resp = match result {
        Ok(resp) => resp,
        Err(SecurityReject::DisallowedAddress(_))
        | Err(SecurityReject::Scheme(_))
        | Err(SecurityReject::Userinfo)
        | Err(SecurityReject::Port(_))
        | Err(SecurityReject::NoHost) => {
            return McpProbe {
                class: ProbeClass::Unprobeable,
                latency_ms,
                ..McpProbe::default()
            }
        }
        Err(_) => {
            return McpProbe {
                class: ProbeClass::Fail,
                latency_ms,
                ..McpProbe::default()
            }
        }
    };
    let code = resp.status().as_u16();
    let class = match code {
        402 => ProbeClass::Alive,
        // A JSON-RPC handshake that the server answers is a live MCP
        // service — that is this resource type's healthy signal.
        200 | 201 => ProbeClass::Alive,
        401 | 403 | 405 | 415 => ProbeClass::AuthGated,
        429 => ProbeClass::Degraded,
        404 | 410 => ProbeClass::Fail,
        c if (500..600).contains(&c) => ProbeClass::Fail,
        _ => ProbeClass::Degraded,
    };
    let tools = if matches!(code, 200 | 201) {
        mcp_list_tools(transport, url, resp).await
    } else {
        None
    };
    McpProbe {
        class,
        http: Some(code),
        latency_ms,
        tools,
    }
}

/// The rest of the handshake, after an `initialize` that answered 2xx: how
/// many tools `tools/list` returned, or `None` when any step did not give a
/// JSON-RPC result, or an answer read was not the endpoint's own
/// ([`own_response`]).
async fn mcp_list_tools<T: ProbeTransport + ?Sized>(
    transport: &T,
    url: &url::Url,
    initialized: reqwest::Response,
) -> Option<u32> {
    if !own_response(url, &initialized) {
        return None;
    }
    // Whatever answered `initialize` assigned it; it is sent back only on
    // requests to the listing's own host (`discovery_security::hop_headers`).
    let session = initialized
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let content_type = response_content_type(&initialized);
    let body = read_capped(initialized, MAX_PROBE_RESPONSE_BYTES).await?;
    jsonrpc_result(&body, content_type.as_deref(), 1)?;

    // A notification has no answer to read; whatever status it gets, the
    // listing below says whether the server is serving.
    let _ = transport
        .send_mcp(url, MCP_INITIALIZED, session.as_deref())
        .await;

    let listed = transport
        .send_mcp(url, MCP_TOOLS_LIST, session.as_deref())
        .await
        .ok()?;
    if !listed.status().is_success() || !own_response(url, &listed) {
        return None;
    }
    let content_type = response_content_type(&listed);
    let body = read_capped(listed, MAX_PROBE_RESPONSE_BYTES).await?;
    let result = jsonrpc_result(&body, content_type.as_deref(), 2)?;
    // A tool is an object with a name; anything else in the array is not one.
    let tools = result
        .get("tools")?
        .as_array()?
        .iter()
        .filter(|t| {
            t.get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| !n.trim().is_empty())
        })
        .count();
    Some(u32::try_from(tools).unwrap_or(u32::MAX))
}

fn response_content_type(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase())
}

/// The `result` object of the JSON-RPC response with `id`, from a body that is
/// either one JSON message or an event stream (`text/event-stream`) whose
/// `data:` lines carry messages. An `error` response, another id, or anything
/// unreadable is `None`.
fn jsonrpc_result(body: &str, content_type: Option<&str>, id: u64) -> Option<serde_json::Value> {
    let answer = |message: serde_json::Value| -> Option<serde_json::Value> {
        if message.get("id").and_then(|v| v.as_u64()) != Some(id) || message.get("error").is_some()
        {
            return None;
        }
        message.get("result").filter(|r| r.is_object()).cloned()
    };
    let streamed = content_type.is_some_and(|c| c.starts_with("text/event-stream"));
    if !streamed {
        return answer(serde_json::from_str(body.trim()).ok()?);
    }
    body.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str::<serde_json::Value>(data.trim()).ok())
        .find_map(answer)
}

/// The payment terms a live 402 advertised, and -- separately -- whether we
/// managed to read them at all.
///
/// The distinction is the whole point. "The recipients match" and "we could not
/// find any recipients" are different answers, and collapsing them is what let
/// the hijack check pass silently on every resource we probe.
///
/// It used to carry the recipients and nothing else, which is why a resource
/// could be marked alive and go on advertising a price from months ago (F4):
/// the one component that actually reads a live challenge was throwing away
/// every field except `payTo`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LiveTerms {
    /// `payTo` recipients, lowercased. The union of BOTH transports: a hijack
    /// declared anywhere in the challenge is a hijack.
    pub pay_to: Vec<String>,
    /// The same recipients, list by list -- each transport's `accepts` and
    /// `paymentRequirements` apart -- each with the network its option names
    /// ([`drift_network`]). What the drift check judges, one list at a time
    /// ([`compare_recipients`]): a client pays from one list, so an offer in
    /// another cannot vouch for it.
    pub by_transport: Vec<TransportRecipients>,
    /// Whether a parseable x402 challenge was found in either transport.
    pub readable: bool,
    /// A present header was unreadable, multiline or decoded inconsistently.
    /// No body can vouch for it; the probe must be quarantined.
    pub untrusted_header: bool,
    /// The full requirements from the transport that won. Never a blend of the
    /// two: fields taken from different transports compose an offer nobody made.
    pub accepts: Vec<CatalogPaymentOption>,
    /// Which transport `accepts` came from.
    pub transport: Option<TermsTransport>,
    /// Protocol version that transport declared, when it declared one.
    pub x402_version: Option<u64>,
    /// The losing transport's reading, kept whenever the two disagreed.
    pub conflict: Option<TransportReading>,
    /// Options in the challenge we could not read, counted by cause.
    pub rejected: BTreeMap<String, usize>,
    /// The method the winning transport's `resource` object names, when it
    /// names one (`resource.method` of an x402 v2 challenge).
    pub resource_method: Option<ProbeMethod>,
    /// The host of that `resource.url`, lowercased.
    pub resource_host: Option<String>,
    /// Every `resource.url` the challenge names, in either transport, as
    /// written: which resource it is about ([`names_listing`]). Both, because
    /// the declaration can come from the transport whose terms lost.
    pub resource_urls: Vec<String>,
    /// The challenge's `extensions.bazaar`: what the listing says to send and
    /// what it returns. From the transport whose terms won, or from the other
    /// one when the two did not disagree on the terms. Unbounded here; whoever
    /// keeps it bounds it ([`crate::discovery::DiscoveryRegistry::adopt_declaration`]).
    pub bazaar: Option<serde_json::Value>,
}

impl LiveTerms {
    /// Whether this reading can verify a listing: a challenge we read that
    /// offers at least one payment option we could normalize. `readable` is
    /// enough for the drift check -- a recipient anywhere in it counts -- but a
    /// challenge with no option in it offers nothing to pay.
    pub fn offers_payment(&self) -> bool {
        self.readable && !self.accepts.is_empty()
    }

    /// Whether the challenge quotes one price: one transport only, or a losing
    /// transport that quotes no offer of the winning one at another amount
    /// ([`crate::discovery_terms::transports_agree_on_price`]). The loser is
    /// still kept in `conflict` as evidence whenever it differs at all; this
    /// is what the adoption of a live price and a re-registration ask of it.
    pub fn quotes_one_price(&self) -> bool {
        self.conflict.as_ref().is_none_or(|other| {
            crate::discovery_terms::transports_agree_on_price(&other.accepts, &self.accepts)
        })
    }
}

/// One list of options (`accepts` or `paymentRequirements` of one
/// transport), as the drift check reads it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TransportRecipients {
    /// Every recipient the document names -- in any option, readable or not,
    /// and in a v1 top-level `payTo` -- with the network its option names.
    pub named: Vec<DeclaredRecipient>,
    /// The options we could read as an offer ([`normalize_declared_option`])
    /// whose network is spelled the way a client reads it
    /// ([`spelled_for_clients`]). Only one of these, equal to an offer the
    /// listing declares, can show that a declared recipient is still being
    /// paid: a recipient in an option nobody can take -- unreadable, loose in
    /// the document, under another scheme or asset, or a chain spelled so no
    /// client recognizes it -- is a mention.
    pub payable: Vec<DeclaredOffer>,
}

/// One transport's reading of a challenge, before the two are reconciled.
#[derive(Debug, Default, PartialEq, Eq)]
struct ChallengeReading {
    pay_to: Vec<String>,
    /// One entry per list key the document carries, never merged.
    lists: Vec<TransportRecipients>,
    accepts: Vec<CatalogPaymentOption>,
    x402_version: Option<u64>,
    rejected: BTreeMap<String, usize>,
    resource_method: Option<ProbeMethod>,
    resource_host: Option<String>,
    resource_url: Option<String>,
    /// The document's `extensions.bazaar`, as published.
    bazaar: Option<serde_json::Value>,
    /// Whether the document looked like an x402 challenge at all. A body that
    /// parses as JSON but carries no payment terms -- a free preview, an error
    /// object -- has not been read.
    found_shape: bool,
}

/// Read the payment terms a live 402 advertises, from whichever transport
/// carries them.
///
/// x402 allows the challenge in EITHER transport and sellers pick freely:
///
/// * base64 JSON in the `PAYMENT-REQUIRED` (or `X-PAYMENT-REQUIRED`) header
/// * JSON in the response body
///
/// This read the body only, and measured against production on 2026-08-20 that
/// was the wrong half: of 40 real Bazaar resources, **36 of 36 that answered
/// 402 carried the terms in the header and none in the body**. On Tenjin the
/// body is the free preview of the article -- perfectly valid JSON with no
/// payment terms in it at all -- so the parse succeeded and returned nothing.
///
/// Reported by an external prober measuring our catalog's walls.
///
/// # When the two transports disagree
///
/// They are not merged. A record whose network came from a header and whose
/// amount came from a body describes an offer neither document made, and it
/// would be indistinguishable from a real one afterwards. Instead:
///
/// 1. A transport offering an option we can read wins over one offering none
///    -- the other could only ever hide a payable offer.
/// 2. Then the higher declared `x402Version` wins -- a seller serving two
///    protocol versions is telling us which one is current by numbering it.
/// 3. On a tie, or with no version declared, the header wins, because that is
///    where sellers actually put the challenge.
/// 4. The loser is preserved whole, in `conflict`, as evidence.
///
/// `pay_to` stays the union of both, deliberately: the hijack check must fire
/// on a recipient declared anywhere in the response, whichever transport the
/// terms were finally taken from.
fn pay_to_from_402(body: Option<&str>, header: Option<&str>) -> LiveTerms {
    let from_header = header
        .and_then(decode_payment_required)
        .map(|v| read_challenge(&v))
        .filter(|r| r.found_shape && !r.accepts.is_empty());
    if header.is_some() && from_header.is_none() {
        return LiveTerms {
            untrusted_header: true,
            ..LiveTerms::default()
        };
    }
    let from_body = body
        .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
        .map(|v| read_challenge(&v))
        .filter(|r| r.found_shape);

    let mut terms = LiveTerms::default();
    for reading in [from_header.as_ref(), from_body.as_ref()]
        .into_iter()
        .flatten()
    {
        terms.readable = true;
        for p in &reading.pay_to {
            if !terms.pay_to.contains(p) {
                terms.pay_to.push(p.clone());
            }
        }
        terms
            .resource_urls
            .extend(reading.resource_url.iter().cloned());
        terms.by_transport.extend(reading.lists.iter().cloned());
    }
    if !terms.readable {
        return terms;
    }

    let (winner, winning_transport, loser, losing_transport) = match (from_header, from_body) {
        (Some(h), Some(b)) => {
            // An offer we can read beats one we cannot; then the version.
            let header_wins = match (h.accepts.is_empty(), b.accepts.is_empty()) {
                (false, true) => true,
                (true, false) => false,
                _ => !matches!((h.x402_version, b.x402_version), (Some(hv), Some(bv)) if bv > hv),
            };
            if header_wins {
                (h, TermsTransport::Header, Some(b), TermsTransport::Body)
            } else {
                (b, TermsTransport::Body, Some(h), TermsTransport::Header)
            }
        }
        (Some(h), None) => (h, TermsTransport::Header, None, TermsTransport::Body),
        (None, Some(b)) => (b, TermsTransport::Body, None, TermsTransport::Header),
        (None, None) => unreachable!("readable implies at least one reading"),
    };

    terms.transport = Some(winning_transport);
    terms.resource_method = winner.resource_method;
    terms.resource_host = winner.resource_host;
    terms.x402_version = winner.x402_version;
    terms.accepts = winner.accepts;
    terms.rejected = winner.rejected;
    let losing_bazaar = loser.as_ref().and_then(|l| l.bazaar.clone());
    if let Some(other) = loser {
        // Only a real disagreement is worth keeping. Two transports carrying the
        // same offer is the common case and is not evidence of anything.
        if other.accepts != terms.accepts || other.x402_version != terms.x402_version {
            terms.conflict = Some(TransportReading {
                transport: losing_transport,
                x402_version: other.x402_version,
                accepts: other.accepts,
            });
        }
    }
    // The declaration of the transport that won; the other's only when the
    // two agree on the terms -- a body that disagrees with its header does not
    // get to say what the listing takes either.
    terms.bazaar = winner
        .bazaar
        .or(losing_bazaar.filter(|_| terms.conflict.is_none()));
    terms
}

/// Decode a `PAYMENT-REQUIRED` header value into the challenge it carries.
///
/// Base64 in practice; a few sellers send bare JSON, so both are accepted.
///
/// Direct JSON, unwrapped JSON strings, Node's forgiving base64 and Python's
/// non-validating base64 are independent readings. Only agreeing challenge
/// readings are trusted; an unreadable header is never an absent header.
fn decode_payment_required(raw: &str) -> Option<serde_json::Value> {
    if !raw.is_ascii() || raw.contains(['\r', '\n']) {
        return None;
    }
    let direct = serde_json::from_str::<serde_json::Value>(raw.trim()).ok();
    let unwrapped = direct.as_ref().and_then(|v| v.as_str());
    let mut readings = Vec::new();
    for text in [Some(raw), unwrapped].into_iter().flatten() {
        let candidates = [
            serde_json::from_str::<serde_json::Value>(text.trim()).ok(),
            decode_node_payment_required(text).ok()?,
            decode_python_payment_required(text).ok()?,
        ];
        readings.extend(
            candidates
                .into_iter()
                .flatten()
                .filter(|v| read_challenge(v).found_shape),
        );
    }
    let mut readings = readings.into_iter();
    let first = readings.next()?;
    readings.all(|v| v == first).then_some(first)
}

fn decode_node_payment_required(raw: &str) -> Result<Option<serde_json::Value>, ()> {
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    use base64::Engine as _;
    const FORGIVING: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    let trimmed = raw.trim();
    let mut symbols: Vec<u8> = trimmed
        .bytes()
        .take_while(|b| *b != b'=')
        .filter_map(|b| match b {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(b),
            _ => None,
        })
        .collect();
    // A lone final symbol carries no whole byte; Buffer drops it.
    if symbols.len() % 4 == 1 {
        symbols.pop();
    }
    let Ok(decoded) = FORGIVING.decode(&symbols) else {
        return Ok(None);
    };
    parse_decoded_payment_required(String::from_utf8_lossy(&decoded).as_bytes())
}

fn decode_python_payment_required(raw: &str) -> Result<Option<serde_json::Value>, ()> {
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    use base64::Engine as _;
    const PYTHON: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    let mut symbols = Vec::new();
    let mut padding = 0;
    let mut terminated = false;
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => {
                symbols.push(b);
                padding = 0;
            }
            b'=' if symbols.len() % 4 >= 2 => {
                padding += 1;
                if symbols.len() % 4 + padding == 4 {
                    terminated = true;
                    break;
                }
            }
            _ => {}
        }
    }
    // Python skips stray padding, but incomplete final quads require padding.
    if !terminated && symbols.len() % 4 != 0 {
        return Ok(None);
    }
    let Ok(decoded) = PYTHON.decode(&symbols) else {
        return Ok(None);
    };
    parse_decoded_payment_required(&decoded)
}

fn parse_decoded_payment_required(decoded: &[u8]) -> Result<Option<serde_json::Value>, ()> {
    match serde_json::from_slice(decoded) {
        Ok(value) => Ok(Some(value)),
        Err(_) => {
            let other_encoding =
                decoded.starts_with(&[0xEF, 0xBB, 0xBF]) || decoded.iter().take(4).any(|b| *b == 0);
            let mut syntax_bytes = Vec::with_capacity(decoded.len());
            let mut remaining = decoded;
            while !remaining.is_empty() {
                if matches!(remaining, [0xED, 0xA0..=0xBF, 0x80..=0xBF, ..]) {
                    syntax_bytes.extend_from_slice(&[0xEF, 0xBF, 0xBD]);
                    remaining = &remaining[3..];
                } else {
                    syntax_bytes.push(remaining[0]);
                    remaining = &remaining[1..];
                }
            }
            // Validate syntax only: permissive clients accept surrogates,
            // non-finite numbers and depth that Value rejects. Never use this
            // transformed document as payment terms.
            let json_syntax = std::str::from_utf8(&syntax_bytes).is_ok_and(|text| {
                serde_json::from_str::<serde::de::IgnoredAny>(
                    &text.replace("NaN", "0").replace("Infinity", "0"),
                )
                .is_ok()
            });
            if other_encoding || json_syntax {
                Err(())
            } else {
                Ok(None)
            }
        }
    }
}

/// Read one challenge document: its recipients, its full requirements and the
/// protocol version it declares.
///
/// `found_shape` is set only when the value actually looks like an x402
/// challenge. A body that parses as JSON but carries no payment terms -- a free
/// preview, an error object -- must NOT count as "read": that is exactly the
/// case that made the hijack check pass while seeing nothing.
///
/// Requirements go through [`normalize_declared_option`], the same single
/// normalization rule the aggregator, the crawler and `POST /discovery/register`
/// use. An observation parsed by its own private rules would be comparable with
/// nothing -- and would be free to invent the `exact` that P0 removed.
fn read_challenge(v: &serde_json::Value) -> ChallengeReading {
    let mut reading = ChallengeReading::default();
    reading.x402_version = v.get("x402Version").and_then(|x| x.as_u64());
    reading.resource_method = v
        .get("resource")
        .and_then(|r| r.get("method"))
        .and_then(|m| m.as_str())
        .and_then(ProbeMethod::parse);
    reading.resource_url = v
        .get("resource")
        .and_then(|r| r.get("url"))
        .and_then(|u| u.as_str())
        .map(str::to_string);
    reading.resource_host = reading
        .resource_url
        .as_deref()
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    reading.bazaar = v.get("extensions").and_then(|e| e.get("bazaar")).cloned();

    // `paymentRequirements` is the v1 spelling of `accepts`. Missing it made a
    // seller using it look like "no terms here" -- which is exactly the state
    // that let the hijack check pass while seeing nothing.
    //
    // Each key is its own list for the drift check: a client pays from one of
    // them, so the declared offer in `paymentRequirements` cannot show that
    // the extra option in `accepts` is still the seller's (nor the reverse).
    for key in ["accepts", "paymentRequirements"] {
        if let Some(accepts) = v.get(key).and_then(|a| a.as_array()) {
            // A list with no option in it -- `[]`, `["junk"]` -- is not one.
            if accepts.iter().any(|a| a.is_object()) {
                reading.found_shape = true;
            }
            let mut list = TransportRecipients::default();
            for a in accepts {
                if let Some(p) = a.get("payTo").and_then(drift_recipient_value) {
                    list.named.push(live_recipient(a.get("network"), &p));
                    reading.pay_to.push(p.to_ascii_lowercase());
                }
                match serde_json::from_value::<DeclaredPaymentOption>(a.clone()) {
                    Ok(declared) => match normalize_declared_option(declared) {
                        Ok(option) => {
                            if spelled_for_clients(a.get("network"), &option.network) {
                                if let Some(offer) = DeclaredOffer::live(a, &option) {
                                    list.payable.push(offer);
                                }
                            }
                            reading.accepts.push(option);
                        }
                        Err(reject) => {
                            *reading
                                .rejected
                                .entry(reject.rule().to_string())
                                .or_insert(0) += 1;
                        }
                    },
                    Err(_) => {
                        *reading
                            .rejected
                            .entry("option-malformed".to_string())
                            .or_insert(0) += 1;
                    }
                }
            }
            reading.lists.push(list);
        }
    }
    // A v1 top-level `payTo` belongs to no list, so it is named in every one.
    if let Some(p) = v.get("payTo").filter(|p| p.is_string()) {
        reading.found_shape = true;
        if let Some(p) = drift_recipient_value(p) {
            let recipient = live_recipient(v.get("network"), &p);
            if reading.lists.is_empty() {
                reading.lists.push(TransportRecipients::default());
            }
            for list in &mut reading.lists {
                list.named.push(recipient.clone());
            }
            reading.pay_to.push(p.to_ascii_lowercase());
        }
    }
    reading
}

/// Whether an option names its network the way a client reads it: exactly the
/// CAIP-2 identifier the catalog resolves it to, or an x402 v1 name as the
/// derived serde of [`crate::network::Network`] reads it -- the wire name
/// clients send. A bare chain id (`8453`) or a `Network::from_str`
/// alias (`base-mainnet`, `bnb`) resolves for the catalog, but a client
/// matching network strings would not take that option, so it cannot stand for
/// the declared offer.
fn spelled_for_clients(
    raw: Option<&serde_json::Value>,
    resolved: &crate::caip2::Caip2NetworkId,
) -> bool {
    let Some(raw) = raw.and_then(serde_json::Value::as_str) else {
        return false;
    };
    raw == resolved.to_string()
        || serde_json::from_value::<crate::network::Network>(serde_json::Value::from(raw)).is_ok()
}

/// A live recipient with the network its option names. A `network` that is
/// absent or not a string names no network, and fails closed like any other
/// network we cannot name.
fn live_recipient(network: Option<&serde_json::Value>, pay_to: &str) -> DeclaredRecipient {
    let network = network
        .and_then(serde_json::Value::as_str)
        .and_then(drift_network);
    let chain = network.as_deref().unwrap_or("");
    DeclaredRecipient {
        pay_to: canonical_address(chain, pay_to),
        network,
    }
}

/// A live `payTo`, trimmed, for the drift check -- or `None` when it is a URN.
/// Not case-folded: whether case matters is the network's to say
/// ([`canonical_address`]).
///
/// A URN (RFC 8141) names something; it is not an account and cannot receive a
/// transfer, so it cannot redirect anybody's money. The `agent-pay` option
/// carries one (`urn:x402:agent-pay:see-quote`), the catalog drops that option
/// at import (`parse_catalog_address`), so it is never in the declared set --
/// and comparing it anyway reported its seller as hijacked: one offer like that
/// in a challenge quarantined every listing that challenge guards, at once.
///
/// That is the ONLY exclusion, on purpose. The check fails closed: a payTo we
/// cannot parse is still compared, because a client may pay a spelling we do
/// not read (`0X` + hex, a chain we do not support).
fn drift_recipient(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let urn = trimmed
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("urn:"));
    (!urn).then(|| trimmed.to_string())
}

/// [`drift_recipient`] for the JSON value an option carries. A `payTo` that is
/// not a string -- a number, an object -- is no recipient we can name, and is
/// compared as written, so it counts as undeclared: failing closed. Only an
/// absent or `null` one is nothing at all.
fn drift_recipient_value(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => drift_recipient(s),
        other => Some(other.to_string()),
    }
}

/// One probe's result.
///
/// A struct rather than a tuple because it grew a sixth member: the origin's own
/// `Retry-After`. A politeness instruction that arrives and is dropped on the
/// floor is worse than not asking for one, and a six-tuple is where that happens.
#[derive(Debug, Default)]
struct ProbeOutcome {
    class: ProbeClass,
    http: Option<u16>,
    latency_ms: u64,
    /// 402 response body, when there was one.
    body: Option<String>,
    /// `PAYMENT-REQUIRED` header, when there was one.
    challenge_header: Option<String>,
    /// What the origin asked us to wait, when it asked.
    retry_after: Option<Duration>,
    /// Where the redirects it followed ended, when it followed any.
    redirect: Option<crate::discovery_security::FollowedRedirect>,
}

impl ProbeOutcome {
    /// Whether this is the listing's own answer to the request as it was sent
    /// ([`own_answer`]).
    fn answered_as_sent(&self, url: &url::Url) -> bool {
        own_answer(url, self.redirect.as_ref())
    }
}

/// Whether a response is `url`'s own answer to the request as it was sent: no
/// redirect, or only redirects that stayed on the listing's host and kept the
/// method. An answer another host gave, or one a 301/302/303 reached by
/// turning the request into a GET, answers a request the listing does not
/// declare, and verifies nothing.
fn own_answer(
    url: &url::Url,
    redirect: Option<&crate::discovery_security::FollowedRedirect>,
) -> bool {
    redirect.is_none_or(|r| {
        r.method_kept
            && r.host
                .as_deref()
                .zip(url.host_str())
                .is_some_and(|(theirs, ours)| theirs.eq_ignore_ascii_case(ours))
    })
}

/// [`own_answer`] for a response as the transport handed it over.
fn own_response(url: &url::Url, resp: &reqwest::Response) -> bool {
    own_answer(
        url,
        resp.extensions()
            .get::<crate::discovery_security::FollowedRedirect>(),
    )
}

/// How a probe reaches the network.
///
/// Production is [`SafeTransport`], the SSRF-hardened connector. The seam
/// exists for the tests: that connector refuses loopback by design, so they
/// drive the same probe logic against a local server through a client that
/// builds its requests with the same [`wire_body`] and
/// [`crate::discovery_security::json_request`].
#[async_trait::async_trait]
trait ProbeTransport: Send + Sync {
    async fn send(
        &self,
        url: &url::Url,
        method: ProbeMethod,
        body: Option<&str>,
    ) -> Result<reqwest::Response, SecurityReject>;

    /// One message of the MCP handshake: a POST of `body` (always one of ours,
    /// [`MCP_INITIALIZE`] and its two followers) with
    /// [`crate::discovery_security::mcp_headers`].
    async fn send_mcp(
        &self,
        url: &url::Url,
        body: &str,
        session: Option<&str>,
    ) -> Result<reqwest::Response, SecurityReject>;
}

/// What goes on the wire for `method`: nothing for a GET, else the method and
/// its JSON body (`{}` when there is none). Never a payment header.
fn wire_body(method: ProbeMethod, body: Option<&str>) -> Option<(reqwest::Method, String)> {
    match method {
        ProbeMethod::Get => None,
        m => Some((m.to_reqwest(), body.unwrap_or(EMPTY_JSON_BODY).to_string())),
    }
}

/// The production transport: every request through `discovery_security`, so a
/// POST gets exactly the SSRF checks, redirect handling and timeout a GET gets.
struct SafeTransport;

#[async_trait::async_trait]
impl ProbeTransport for SafeTransport {
    async fn send(
        &self,
        url: &url::Url,
        method: ProbeMethod,
        body: Option<&str>,
    ) -> Result<reqwest::Response, SecurityReject> {
        match wire_body(method, body) {
            None => safe_get(PROBE_UA, PROBE_TIMEOUT, url).await,
            Some((m, b)) => safe_send_json(PROBE_UA, PROBE_TIMEOUT, url, m, b).await,
        }
    }

    async fn send_mcp(
        &self,
        url: &url::Url,
        body: &str,
        session: Option<&str>,
    ) -> Result<reqwest::Response, SecurityReject> {
        safe_send_mcp(PROBE_UA, PROBE_TIMEOUT, url, body.to_string(), session).await
    }
}

/// A listing's probe: what it found, and with which request.
#[derive(Debug)]
struct ListingProbe {
    outcome: ProbeOutcome,
    /// The request whose answer `outcome` is.
    method: ProbeMethod,
    /// Whether that answer came from the fallback's extra request.
    fell_back: bool,
}

/// Probe one listing with the request it declares. At most ONE extra request
/// per listing per cycle, and its answer replaces the first only when it
/// [`proves`] the request: a 402 carrying a challenge we can read. Anything
/// less leaves the first answer standing.
///
/// * **Declared GET**: one GET.
/// * **Declared POST/PUT/PATCH**: that method with `{}`. Only when `{}` is
///   refused as malformed -- 400 or 422 -- and the listing declared an example,
///   the same method once more, carrying the example. A seller that does work
///   before it challenges does it with an empty body, and a stranger's example
///   travels only when the endpoint needs it to get as far as the 402.
/// * **Undeclared**: GET, or the method this origin last named or answered
///   with (`recorded`). A GET answering 405, 400 or 404 -- "not like this", or
///   the 404 an Express app gives a method it has no route for -- gets ONE
///   POST `{}`; a remembered body method refused with a 405, 400, 404 or 422
///   gets ONE GET, so a remembered method cannot get stuck. A 429, a 5xx or a
///   timeout gets nothing more: that is the origin asking to be left alone.
///
/// A 405 to the method the listing declares, or to the one it answered with
/// last time, is [`refused_expected_method`]: degraded, not auth-gated.
async fn probe_listing<T: ProbeTransport + ?Sized>(
    transport: &T,
    url: &url::Url,
    request: &ProbeRequest,
    recorded: Option<ProbeMethod>,
) -> ListingProbe {
    let (first, example, expected) = match request {
        ProbeRequest::Declared { method, example } => (*method, example.as_deref(), true),
        ProbeRequest::Undeclared => match recorded {
            Some(m) if m != ProbeMethod::Get => (m, None, true),
            _ => (ProbeMethod::Get, None, false),
        },
    };
    let mut outcome = probe_once(transport, url, first, None).await;
    if expected {
        refused_expected_method(&mut outcome);
    }
    let retry = match request {
        ProbeRequest::Declared { .. } => match example {
            Some(example) if matches!(outcome.http, Some(400) | Some(422)) => {
                Some((first, Some(example)))
            }
            _ => None,
        },
        ProbeRequest::Undeclared if first == ProbeMethod::Get => {
            matches!(outcome.http, Some(405) | Some(400) | Some(404))
                .then_some((ProbeMethod::Post, None))
        }
        // Only a refusal of the request, never a refusal of us: a 429, a 5xx or
        // a timeout is the origin asking to be left alone, not a wrong method.
        ProbeRequest::Undeclared => {
            matches!(outcome.http, Some(405) | Some(400) | Some(404) | Some(422))
                .then_some((ProbeMethod::Get, None))
        }
    };
    let Some((method, body)) = retry else {
        return ListingProbe {
            outcome,
            method: first,
            fell_back: false,
        };
    };
    let second = probe_once(transport, url, method, body).await;
    if proves(url, &second) {
        ListingProbe {
            outcome: second,
            method,
            fell_back: true,
        }
    } else {
        ListingProbe {
            outcome,
            method: first,
            fell_back: false,
        }
    }
}

/// Whether a probe proved its request: the listing's own 402 to the request as
/// sent ([`ProbeOutcome::answered_as_sent`]), carrying a challenge that offers
/// a payment ([`LiveTerms::offers_payment`]).
fn proves(url: &url::Url, outcome: &ProbeOutcome) -> bool {
    outcome.class == ProbeClass::Alive
        && outcome.answered_as_sent(url)
        && pay_to_from_402(outcome.body.as_deref(), outcome.challenge_header.as_deref())
            .offers_payment()
}

/// Read at most `cap` bytes of a response body; `None` past that.
///
/// A stranger's 402 used to be read whole. A challenge is a few KB; the free
/// preview some sellers put beside it can be an article. Past the cap the body
/// is dropped rather than truncated -- the `PAYMENT-REQUIRED` header still
/// carries the challenge, which is where sellers put it.
async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Option<String> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return None;
    }
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if buf.len() + chunk.len() > cap {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// A 405 to the method a listing is known to take -- the one it declares, or
/// the one that answered it last time -- is the endpoint refusing the very
/// request it is listed for. It responds, so it is not dead; but it is not
/// "healthy for its design" either, which is what auth-gated means and what a
/// consumer admits as live. Degraded.
///
/// A 405 to a GET we sent on a guess stays auth-gated, as it always was: that
/// is the case the fallback exists for.
fn refused_expected_method(outcome: &mut ProbeOutcome) {
    if outcome.http == Some(405) {
        outcome.class = ProbeClass::Degraded;
    }
}

/// Classify a single request to `url` (no payment attached).
///
/// On a 402 BOTH transports are captured -- the body and the `PAYMENT-REQUIRED`
/// header -- because the caller has to check for a payTo swap and sellers put
/// the challenge in either one. Reading only the body found nothing on 36 of 36
/// live resources measured 2026-08-20.
async fn probe_once<T: ProbeTransport + ?Sized>(
    transport: &T,
    url: &url::Url,
    method: ProbeMethod,
    body: Option<&str>,
) -> ProbeOutcome {
    let start = std::time::Instant::now();
    let result = transport.send(url, method, body).await;
    let latency = start.elapsed().as_millis() as u64;
    match result {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let class = match code {
                402 => ProbeClass::Alive,
                401 | 403 | 405 | 415 => ProbeClass::AuthGated,
                200 | 201 | 429 => ProbeClass::Degraded,
                404 | 410 => ProbeClass::Fail,
                c if (500..600).contains(&c) => ProbeClass::Fail,
                _ => ProbeClass::Degraded,
            };
            // Read before the body is consumed: `text()` takes the response.
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(crate::discovery_revalidation::parse_retry_after);
            let redirect = resp
                .extensions()
                .get::<crate::discovery_security::FollowedRedirect>()
                .cloned();
            // Only a 402 carries payment terms worth diffing.
            let (body, header) = if code == 402 {
                let values: Vec<String> = ["payment-required", "x-payment-required"]
                    .into_iter()
                    .flat_map(|name| resp.headers().get_all(name))
                    .map(|v| v.as_bytes().iter().map(|b| char::from(*b)).collect())
                    .collect();
                // A newline cannot occur in a HeaderValue. Preserve it as an
                // unambiguous multiline marker, including empty header lines.
                let header = (!values.is_empty()).then(|| values.join("\n"));
                (read_capped(resp, MAX_PROBE_RESPONSE_BYTES).await, header)
            } else {
                (None, None)
            };
            ProbeOutcome {
                class,
                http: Some(code),
                latency_ms: latency,
                body,
                challenge_header: header,
                retry_after,
                redirect,
            }
        }
        // A URL the SSRF connector refuses (private/template/bad-port) is not a
        // dead endpoint — it is simply not probeable this way.
        Err(SecurityReject::DisallowedAddress(_))
        | Err(SecurityReject::Scheme(_))
        | Err(SecurityReject::Userinfo)
        | Err(SecurityReject::Port(_))
        | Err(SecurityReject::NoHost) => ProbeOutcome {
            class: ProbeClass::Unprobeable,
            latency_ms: latency,
            ..ProbeOutcome::default()
        },
        // Resolution failure / connection error / redirect loop -> dead.
        Err(_) => ProbeOutcome {
            class: ProbeClass::Fail,
            latency_ms: latency,
            ..ProbeOutcome::default()
        },
    }
}

/// Start the background health prober. Wakes every `tick_secs`, probes the due
/// URLs (bounded per tick so the initial full sweep spreads over hours), and
/// debounce-persists the overlay.
pub fn start_health_task(
    registry: DiscoveryRegistry,
    tracker: Arc<HealthTracker>,
    tick_secs: u64,
    concurrency: usize,
    max_rps: u64,
) -> tokio::task::JoinHandle<()> {
    info!(
        tick_secs = tick_secs,
        concurrency = concurrency,
        max_rps = max_rps,
        "Starting Bazaar health prober"
    );
    tokio::spawn(async move {
        let sem = Arc::new(Semaphore::new(concurrency.max(1)));
        // Bound work per tick so we respect max_rps on average and spread the
        // initial ~21k sweep over hours rather than hammering all at once.
        let max_per_tick = (max_rps.max(1) * tick_secs).max(1) as usize;
        let interval = Duration::from_secs(tick_secs.max(5));
        loop {
            tokio::time::sleep(interval).await;

            // Probing is periodic discovery work: one task does it, and the
            // others read the overlay it publishes with
            // [`HealthTracker::refresh_overlay`]. Every replica probing the
            // same catalog is that many times the outbound TLS handshakes --
            // the CPU that took production down on 2026-09-10 -- and that many
            // writers of one whole-object PUT, where the last one to finish
            // erases what the others found. The 2.21.2 debounce made each
            // writer cheaper; this makes there be one.
            //
            // Note this gate covers the two overlay prunes and both persists
            // below as well, which is the point: a task that probes nothing has
            // nothing to prune and nothing to publish.
            if !crate::discovery_owner::owns_jobs() {
                continue;
            }

            let now = now_secs();

            // Collect due URLs from the registry (a plain snapshot of URLs, so
            // no registry guard is held across the probes below). Cap probes
            // per host per tick so a mega-host (e.g. orbisapi.com with thousands
            // of listings) is spread across ticks rather than hammered.
            let targets = registry.probe_targets().await;
            // The catalog is bounded now, so the overlay has to be too: a health
            // record for a URL that left the catalog is written to S3 every tick
            // and read by nobody.
            let live: std::collections::HashSet<String> =
                targets.iter().map(|t| t.url.to_string()).collect();
            let pruned = tracker.retain_urls(&live).await;
            if pruned > 0 {
                info!(
                    pruned = pruned,
                    held = live.len(),
                    "dropped health records for resources no longer in the catalog"
                );
            }
            // The observed-terms overlay is a second object written whole, so it
            // needs the same hygiene against the same keep-set.
            let pruned_terms = registry.terms().retain_urls(&live).await;
            if pruned_terms > 0 {
                info!(
                    pruned = pruned_terms,
                    held = live.len(),
                    "dropped observed terms for resources no longer in the catalog"
                );
            }
            // ----------------------------------------------------------------
            // The budget, split.
            //
            // `max_per_tick` is the SAME allowance 2.21.2 settled on. Demand
            // spends from it first; the periodic sweep keeps a reserved floor
            // so a busy resource cannot starve the long tail. Nothing here adds
            // a probe: this decides which probes the tick spends.
            // ----------------------------------------------------------------
            let queue = registry.revalidation();
            let (demand_budget, _reserved) = crate::discovery_revalidation::split_budget(
                max_per_tick,
                crate::discovery_config::long_tail_share(),
            );

            let mut demanded: Vec<(ProbeTarget, RefreshReason)> = Vec::new();
            if crate::discovery_config::revalidation_enabled() {
                // Fold in what the other replicas asked for, then take the top
                // of the queue. Both are owner-only: this whole block is behind
                // the ownership gate above.
                let folded = queue.absorb_shared(now).await;
                queue.evict_expired(now).await;
                let batch = queue.take_batch(demand_budget, now).await;
                if !batch.is_empty() || folded > 0 {
                    // Resolved BEFORE the macro: an `.await` inside a tracing
                    // macro's argument list holds a non-Send `format_args!`
                    // temporary across the suspension point.
                    let depth = queue.depth().await;
                    debug!(
                        folded_from_replicas = folded,
                        taken = batch.len(),
                        depth = depth,
                        demand_budget = demand_budget,
                        "revalidation batch"
                    );
                }
                let by_url: HashMap<String, &ProbeTarget> =
                    targets.iter().map(|t| (t.url.to_string(), t)).collect();
                for (url, reason) in batch {
                    // A queued URL that has left the catalog is simply dropped:
                    // we do not probe what we no longer list.
                    if let Some(target) = by_url.get(&url) {
                        debug!(url = %url, reason = reason.as_str(), "revalidating on demand");
                        demanded.push(((*target).clone(), reason));
                    }
                }
            }

            // An origin whose host is backing the prober off waits without
            // taking a slot it would not use.
            let mut wanted = Vec::new();
            for origin in tracker.wanted_origins() {
                if !queue.holds(&origin, now).await {
                    wanted.push(origin);
                }
            }
            let plan = plan_tick(&tracker, targets, demanded, wanted, max_per_tick, now);
            // Demand that did not fit this tick's requests goes back to the
            // queue instead of being lost; it is taken again next tick.
            for (url, reason) in plan.overflow {
                queue.requeue(&url, reason, now).await;
            }

            if plan.probes.is_empty() && plan.reads.is_empty() {
                continue;
            }
            debug!(
                due = plan.probes.len(),
                origin_reads = plan.reads.len(),
                "Health prober cycle"
            );

            let mut handles = Vec::with_capacity(plan.probes.len());
            for target in plan.probes {
                let sem = Arc::clone(&sem);
                let tracker = Arc::clone(&tracker);
                let registry = registry.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = sem.acquire().await.ok();
                    probe_and_record(&SafeTransport, &registry, &tracker, target).await;
                }));
            }
            for h in handles {
                let _ = h.await;
            }
            // The origin reads after the probes, so a listing this tick
            // verified gets its verdict from the read as well.
            let mut handles = Vec::with_capacity(plan.reads.len());
            for origin in plan.reads {
                let sem = Arc::clone(&sem);
                let tracker = Arc::clone(&tracker);
                let registry = registry.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = sem.acquire().await.ok();
                    read_wanted_origin(&SafeTransport, &registry, &tracker, &origin).await;
                }));
            }
            for h in handles {
                let _ = h.await;
            }
            tracker.persist().await;
            // Its own debounce, slower than the tick: a price observed twice in
            // five minutes is the same observation, and this object is larger.
            registry.terms().persist().await;
        }
    })
}

/// Probe one target and record everything the probe found: the liveness
/// verdict, the politeness feedback for its host, and the terms its challenge
/// advertised.
///
/// One function for the scheduler and for the tests, so what the tests drive
/// is the production path -- including the method handed to the record, which
/// is what turns the one-off re-probe off again.
async fn probe_and_record<T: ProbeTransport + ?Sized>(
    transport: &T,
    registry: &DiscoveryRegistry,
    tracker: &HealthTracker,
    target: ProbeTarget,
) {
    let queue = registry.revalidation();
    let ProbeTarget {
        url: u,
        resource_type,
        pay_to: expected_pay_to,
        request,
    } = target;
    // MCP endpoints answer a POST JSON-RPC handshake, not a GET
    // 402 — probing them with GET would mark our own first-party
    // MCP services dead.
    let mut mcp_tools = None;
    let (outcome, method, fell_back) = if resource_type == "mcp" {
        let probed = probe_mcp(transport, &u).await;
        mcp_tools = Some(probed.tools.unwrap_or(0));
        let outcome = ProbeOutcome {
            class: probed.class,
            http: probed.http,
            latency_ms: probed.latency_ms,
            ..ProbeOutcome::default()
        };
        (outcome, None, false)
    } else {
        let recorded = tracker.recorded_method(u.as_str()).await;
        let probed = probe_listing(transport, &u, &request, recorded).await;
        if probed.fell_back {
            debug!(
                url = %u,
                method = probed.method.as_str(),
                "the extra request answered 402"
            );
        }
        (probed.outcome, Some(probed.method), probed.fell_back)
    };
    let answered_as_sent = outcome.answered_as_sent(&u);
    let ProbeOutcome {
        mut class,
        http,
        latency_ms: latency,
        body,
        challenge_header: pr_header,
        retry_after,
        redirect: _,
    } = outcome;

    // The challenge is read ONCE, and read whole. Two callers
    // want it and they want different halves: the hijack check
    // wants the recipients, the terms overlay wants the price.
    // Probing twice for that would double every seller's load.
    let live = if class == ProbeClass::Alive && (body.is_some() || pr_header.is_some()) {
        Some(pay_to_from_402(body.as_deref(), pr_header.as_deref()))
    } else {
        None
    };

    // payTo drift (F4): a live 402 that now pays a recipient the
    // listing never declared is a hijack signal, not a health
    // signal. Quarantine immediately and alarm.
    //
    // A changed AMOUNT is deliberately not in this branch and
    // must never be: a seller repricing is ordinary commerce,
    // and quarantining for it would hide a live resource over a
    // change it is entitled to make. The price change is
    // recorded below, as an observation.
    if !expected_pay_to.is_empty() || live.as_ref().is_some_and(|l| l.untrusted_header) {
        if let Some(live) = live.as_ref() {
            let verdict = compare_recipients(&expected_pay_to, live);
            if verdict == Recipients::Drifted {
                let expected: Vec<&str> =
                    expected_pay_to.iter().map(|d| d.pay_to.as_str()).collect();
                warn!(
                    url = %u,
                    expected = ?expected,
                    observed = ?live.pay_to,
                    "paytoswap: live 402 pays an undeclared recipient; quarantining"
                );
                class = ProbeClass::PayToDrift;
            } else if let Recipients::ExtraNetworks(extra) = verdict {
                // Not held: a declared recipient is still offered on its own
                // network. A recipient nobody vouched for still takes money
                // through this option, so it is logged at WARN with its network
                // and address, which is the record of it even when the catalog
                // cannot read the option. It never becomes part of the listing.
                log_extra_networks(&u, &extra);
            } else if !live.readable {
                // A check that did NOT run must not look like one
                // that passed. This is the state that hid the bug:
                // the terms were in the header, the body parsed as
                // a free preview, and the swap check quietly saw
                // nothing on every resource it examined.
                warn!(
                    url = %u,
                    has_body = body.is_some(),
                    has_header = pr_header.is_some(),
                    "paytoswap: could not read payment terms from either transport -- \
                     the hijack check did not run for this resource"
                );
            }
        }
    }

    tracker
        .record_probe(u.as_str(), class, http, latency, method)
        .await;

    // A listing whose catalog record declares nothing may still say how it is
    // called in its own challenge (`resource.method`, where MeshRelay puts
    // it), and the next probe starts there. Only a POST, only from a clean
    // challenge that names this listing's own host and path ([`names_listing`])
    // -- a 402 reached through a redirect, or one that just failed the drift
    // check, names nothing for us -- and forgotten as soon as the fallback has
    // to answer instead.
    if request == ProbeRequest::Undeclared {
        let named = live
            .as_ref()
            .filter(|_| class == ProbeClass::Alive)
            .filter(|l| {
                l.resource_host
                    .as_deref()
                    .zip(u.host_str())
                    .is_some_and(|(theirs, ours)| theirs.eq_ignore_ascii_case(ours))
                    && names_listing(&l.resource_urls, &u)
            })
            .and_then(|l| l.resource_method)
            .filter(|m| *m == ProbeMethod::Post);
        // ...or in the input its `extensions.bazaar` declares, when the 402 was
        // the listing's own answer about this listing ([`names_listing`]). That
        // declaration is adopted only once a 402 to its own method verifies it
        // ([`DiscoveryRegistry::adopt_declaration`]), and this is how the
        // prober comes to send that method.
        let named = named.or_else(|| {
            live.as_ref()
                .filter(|_| class == ProbeClass::Alive && answered_as_sent)
                .filter(|l| names_listing(&l.resource_urls, &u))
                .and_then(|l| l.bazaar.as_ref())
                .and_then(
                    |b| match declared_request(Some(&serde_json::json!({ "bazaar": b }))) {
                        ProbeRequest::Declared { method, .. } => Some(method),
                        ProbeRequest::Undeclared => None,
                    },
                )
                .filter(|m| *m == ProbeMethod::Post)
        });
        if fell_back {
            tracker.learn_method(u.as_str(), None).await;
        } else if named.is_some() {
            tracker.learn_method(u.as_str(), named).await;
        }
    }

    // Verified alive is earned by THIS probe or lost by it: the listing's own
    // 402 to the request as sent, whose challenge offers a payment and whose
    // recipients passed the drift check -- or, for an MCP endpoint, a
    // handshake that listed at least one tool. Any other answer clears it.
    let verified_by = match mcp_tools {
        Some(tools) => {
            tracker.note_mcp_tools(u.as_str(), tools).await;
            (class == ProbeClass::Alive && tools > 0).then_some(VerifiedBy::McpHandshake)
        }
        None => (class == ProbeClass::Alive
            && answered_as_sent
            && live.as_ref().is_some_and(LiveTerms::offers_payment))
        .then_some(VerifiedBy::X402Challenge),
    };
    tracker.note_verified(u.as_str(), verified_by).await;

    // A listing registered without saying what to send may say it in its own
    // challenge (`extensions.bazaar`; MeshRelay puts it in the body). Taken only
    // from a 402 that just verified the listing -- its own answer, offering a
    // payment, recipients clean -- about this listing and no other
    // ([`names_listing`]), and only into what the seller left out. Before the
    // observation below, which dates itself against the listing as it now
    // stands.
    if verified_by == Some(VerifiedBy::X402Challenge) {
        if let (Some(offered), Some(answered)) = (
            live.as_ref()
                .filter(|l| names_listing(&l.resource_urls, &u))
                .and_then(|l| l.bazaar.as_ref()),
            method,
        ) {
            registry
                .adopt_declaration(u.as_str(), offered, answered)
                .await;
        }
    }

    // The live 402 is the price (X402-PRECIOS): a 402 that just verified the
    // listing, about this listing, and quoting another amount for an offer it
    // declares moves the listing to that amount -- before the origin proof,
    // which judges the listing as it now stands, and before the observation,
    // which dates itself against it. Never from a challenge whose two
    // transports quote the same offer at different amounts: there is no one
    // price to take from it. Two transports that tell the same price under two
    // protocol versions, or one repeating some of the other's offers, are one
    // price ([`LiveTerms::quotes_one_price`]).
    if verified_by == Some(VerifiedBy::X402Challenge) {
        if let Some(live) = live
            .as_ref()
            .filter(|l| l.quotes_one_price() && names_listing(&l.resource_urls, &u))
        {
            registry.adopt_live_price(u.as_str(), &live.accepts).await;
        }
    }

    // Origin proof ([`prove_from_cache`]): asked only of a listing from a route
    // that takes a URL from anyone ([`needs_origin_proof`]), and only once this
    // probe verified it, since a listing that is not alive is not exposed
    // either way. The probe itself never reads the origin's file.
    if verified_by.is_some() {
        if let Some(listing) = registry
            .get(u.as_str())
            .await
            .filter(|r| needs_origin_proof(r.source))
        {
            prove_from_cache(tracker, &listing).await;
        }
    }

    // Politeness feedback. A host that refuses us goes into
    // backoff -- its own `Retry-After` when it sent one, an
    // exponential schedule with jitter when it did not -- so a
    // failing origin is asked less often rather than by every
    // replica at the same instant.
    match http {
        Some(429) | Some(503) => {
            queue
                .note_refusal(u.as_str(), retry_after, now_secs())
                .await
        }
        Some(code) if (500..600).contains(&code) => {
            queue.note_refusal(u.as_str(), None, now_secs()).await
        }
        None => queue.note_refusal(u.as_str(), None, now_secs()).await,
        _ => queue.note_success(u.as_str()).await,
    }

    // Record what the origin actually said, with the context it
    // said it in. Written even when the probe quarantined the
    // resource: the reading happened, and hiding it would lose
    // the evidence of what it was hidden for.
    if let Some(live) = live {
        record_observation(
            registry,
            &registry.terms(),
            &u,
            &resource_type,
            // `None` is the MCP handshake, which is a POST.
            method.unwrap_or(ProbeMethod::Post),
            http,
            live,
        )
        .await;
    }
}

/// Whether a challenge whose transports name `named` as their `resource.url`
/// is about `listing`: every one of them on the same host (any case, with or
/// without the FQDN dot) and the same path (with or without a trailing slash).
/// Scheme, port and query are left out, since a seller behind a proxy names
/// itself `http://` or by its upstream port. A challenge that names no
/// resource is the listing's own answer to the request as sent; one that names
/// another anywhere -- or something that is not a URL -- speaks for that other
/// resource, and what it declares is not this listing's (refutation of #122,
/// P3-8).
fn names_listing(named: &[String], listing: &url::Url) -> bool {
    let host = |u: &url::Url| {
        u.host_str()
            .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
    };
    let path = |u: &url::Url| u.path().trim_end_matches('/').to_string();
    named.iter().all(|named| {
        let Ok(named) = url::Url::parse(named) else {
            return false;
        };
        host(&named).is_some() && host(&named) == host(listing) && path(&named) == path(listing)
    })
}

/// The WARN an extra payment option leaves: its network and its recipient,
/// the only record of a recipient nobody vouched for.
fn log_extra_networks(url: &impl std::fmt::Display, extra: &[DeclaredRecipient]) {
    let extra: Vec<String> = extra
        .iter()
        .map(|r| format!("{} {}", r.network.as_deref().unwrap_or("?"), r.pay_to))
        .collect();
    warn!(
        url = %url,
        extra = ?extra,
        "paytoswap: live 402 adds a payment option on a network the listing \
         does not declare; recorded, not quarantined"
    );
}

/// What a live challenge's recipients mean against the ones the listing declares.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Recipients {
    /// Every recipient the challenge pays is one the listing declares.
    Declared,
    /// It also names recipients the listing never declared, each on a network
    /// the listing does not declare at all, and it still offers a payable
    /// option to a declared recipient on that recipient's declared network: a
    /// way to pay that the listing does not mention, not a changed one. Not a
    /// drift. Those extra recipients, for the log.
    ExtraNetworks(Vec<DeclaredRecipient>),
    /// A hijack signal: quarantine.
    Drifted,
}

/// Whether a live challenge pays a recipient the listing never declared, and
/// where. Each transport is judged on its own and the worst verdict stands:
/// a client reads one of them, so a declared recipient in the body does not
/// vouch for a header that pays somebody else.
///
/// * A recipient the listing declares, on any network, is never a drift by
///   itself -- the rule this check had before networks entered it, kept as it
///   was.
/// * A recipient it does not declare, on a network it DOES declare, is a
///   drift: the money on that network now goes to somebody else. So is one on
///   a network we cannot name ([`drift_network`]), which fails closed.
/// * One on a network we can name and the listing does not declare is an
///   extra way to pay (a seller that lists Base and adds Solana), not a changed
///   one -- as long as the same transport still carries an offer the listing
///   declares, scheme, network, asset and recipient alike, spelled so a client
///   takes it. A mention does not count: the declared address in an option
///   nobody can take (unreadable, another scheme or asset, a bare chain id),
///   loose in the document, or on another chain than the one it is declared on
///   leaves the extra option as the only real offer, and that is a drift.
///
/// The extra option is never adopted: the declared recipients come from the
/// catalog's sources, never from the 402 being checked against them. It is
/// logged with its network and recipient, and kept in the observed terms when
/// the catalog can read it as an offer.
///
/// The AMOUNT is not an input here, and must never become one. A seller
/// repricing is ordinary commerce; a seller redirecting the money is a hijack.
/// Quarantine is the response to the second, and applying it to the first would
/// hide a live resource over a change it is entitled to make. A price change is
/// recorded as an observation instead, where a reader can see it and decide.
fn compare_recipients(declared: &[DeclaredOffer], live: &LiveTerms) -> Recipients {
    if live.untrusted_header {
        return Recipients::Drifted;
    }
    let mut extra: Vec<DeclaredRecipient> = Vec::new();
    for transport in &live.by_transport {
        match judge_transport(declared, transport) {
            Recipients::Drifted => return Recipients::Drifted,
            Recipients::ExtraNetworks(found) => {
                for r in found {
                    if !extra.contains(&r) {
                        extra.push(r);
                    }
                }
            }
            Recipients::Declared => {}
        }
    }
    if extra.is_empty() {
        Recipients::Declared
    } else {
        Recipients::ExtraNetworks(extra)
    }
}

/// [`compare_recipients`] for one transport.
fn judge_transport(declared: &[DeclaredOffer], live: &TransportRecipients) -> Recipients {
    let declared_networks: Vec<&str> = declared
        .iter()
        .filter_map(|d| d.network.as_deref())
        .collect();
    let mut extra: Vec<DeclaredRecipient> = Vec::new();
    for r in &live.named {
        if declared.iter().any(|d| d.declares_recipient(&r.pay_to)) {
            continue;
        }
        match r.network.as_deref() {
            Some(network) if !declared_networks.contains(&network) => {
                if !extra.contains(r) {
                    extra.push(r.clone());
                }
            }
            _ => return Recipients::Drifted,
        }
    }
    if extra.is_empty() {
        return Recipients::Declared;
    }
    let still_paid = live
        .payable
        .iter()
        .any(|p| p.network.is_some() && declared.iter().any(|d| d.is_offered_by(p)));
    if still_paid {
        Recipients::ExtraNetworks(extra)
    } else {
        Recipients::Drifted
    }
}

/// [`compare_recipients`] as the one bit quarantine needs.
#[cfg(test)]
fn pay_to_drifted(declared: &[DeclaredOffer], live: &LiveTerms) -> bool {
    compare_recipients(declared, live) == Recipients::Drifted
}

/// Store one reading of an origin's live terms in the observed-terms overlay.
///
/// The record's fingerprint is captured alongside it, so a later listing can
/// tell "observed against these exact terms" from "observed, and the listing has
/// been revised since" -- which is the difference between a fresh price and one
/// that is due for revalidation.
///
/// Nothing here can fail a probe. A response that was not a challenge at all
/// records nothing -- we learned nothing, and overwriting a real reading with an
/// empty one would erase evidence. A challenge we DID read but whose options we
/// could not parse is recorded, with the causes counted: that dates the look,
/// and the freshness assessment reports the price as unverified rather than
/// treating an empty reading as agreement.
async fn record_observation(
    registry: &DiscoveryRegistry,
    overlay: &Arc<crate::discovery_terms::TermsOverlay>,
    url: &url::Url,
    resource_type: &str,
    method: ProbeMethod,
    http_status: Option<u16>,
    live: LiveTerms,
) {
    if !live.readable {
        return;
    }
    let content_hash = registry
        .get(url.as_str())
        .await
        .map(|r| r.content_fingerprint());
    let observation = ObservedTerms {
        accepts: live.accepts,
        observed_at: now_secs(),
        // The request that drew this challenge. A price read from a POST with
        // the listing's example body is a reading of THAT request, and says so.
        context: ObservationContext::anonymous(method.as_str(), resource_type),
        // A challenge is the verification phase by construction: no payment has
        // been made, so an `upto` amount here is the ceiling, not a charge.
        phase: ObservationPhase::Verification,
        provenance: TermsProvenance::OriginResponse,
        transport: live.transport.unwrap_or(TermsTransport::Header),
        x402_version: live.x402_version,
        http_status,
        content_hash,
        conflict: live.conflict,
        rejected: live.rejected,
        truncated: false,
    };
    if observation.conflict.is_some() {
        warn!(
            url = %url,
            context = %observation.context.key(),
            transport = ?observation.transport,
            "the header and the body of this 402 declare different terms; keeping both"
        );
    } else {
        debug!(
            url = %url,
            context = %observation.context.key(),
            options = observation.accepts.len(),
            rejected = ?observation.rejected,
            "recorded the payment terms this origin advertises"
        );
    }
    overlay.record(url.as_str(), observation).await;
}

/// Whether `target` is due for a probe now (blocking helper is cheap: one read).
fn tracker_due(tracker: &HealthTracker, target: &ProbeTarget, now: u64) -> bool {
    // Best-effort non-async read via try_read; if contended, treat as due.
    match tracker.records.try_read() {
        Ok(records) => records
            .get(target.url.as_str())
            .map(|r| {
                r.next_probe_at <= now
                    || verification_due(r, now)
                    || unverified_legacy_alive(r, target)
                    || probed_with_another_request(r, target)
            })
            .unwrap_or(true),
        Err(_) => false,
    }
}

/// A verification about to leave the window it is exposed on, under the
/// CURRENT window: a record scheduled before the window was shortened would
/// otherwise wait out the old cadence and drop out of the catalog first.
fn verification_due(rec: &HealthRecord, now: u64) -> bool {
    rec.verified_at
        .is_some_and(|t| now >= t.saturating_add(alive_reprobe_secs()))
}

/// An `alive` record from before `verifiedAt` existed. It is probed now, so
/// what it is exposed on is this build's own verification rather than an
/// overlay reading ([`legacy_verified_at`]); afterwards it carries a method
/// and this stops matching -- one probe per record, once.
///
/// An MCP endpoint never records a method; for it the mark is `mcp_tools`,
/// which every handshake that asks `tools/list` writes: an `alive` MCP record
/// without it was probed by `initialize` alone and cannot be exposed until its
/// handshake runs, so it runs now, once.
fn unverified_legacy_alive(rec: &HealthRecord, target: &ProbeTarget) -> bool {
    if rec.status != HealthStatus::Alive || rec.verified_at.is_some() {
        return false;
    }
    if target.resource_type == "mcp" {
        return rec.mcp_tools.is_none();
    }
    rec.probe_method.is_none()
}

/// Whether a record's verdict came from a request this listing does not call
/// for, so it is re-probed now rather than at its scheduled time.
///
/// Without this, a listing that declares POST and was quarantined by GET 404s
/// would sit hidden until its backoff ran out (up to 72 h), and one labelled
/// auth-gated by a GET 405 would wait out the 7-day healthy cadence. Once
/// re-probed, the record carries the method it was probed with and this stops
/// matching, so it costs one probe per listing, once. The re-probes still go
/// through the per-host cap, so a host with many such listings is worked
/// through over several ticks.
fn probed_with_another_request(rec: &HealthRecord, target: &ProbeTarget) -> bool {
    // The MCP handshake is what an MCP endpoint is probed with, whatever it
    // declares; there is no other request to try.
    if target.resource_type == "mcp" {
        return false;
    }
    // A payTo-drift hold keeps its schedule: it is a security hold, not a
    // liveness verdict, and a different request is no reason to look sooner.
    // Except ONCE for a hold a build without the URN exclusion set (no method
    // recorded): that build quarantined every seller whose challenge carried an
    // agent-pay quote reference, for 72 hours. And once for a hold no build
    // with the per-network rule has judged (no `drift_rule`): before it, a
    // challenge that added a network held its listing for 72 hours at a time.
    // Looking again does not lift anything -- the hold still needs two clean
    // challenges in a row, and a real swap is seen again on this very probe.
    // Same for a hold any later revision of the rule has not judged yet.
    if rec.held_for_drift() {
        return rec.probe_method.is_none() || rec.drift_rule != Some(DRIFT_RULE);
    }
    match &target.request {
        ProbeRequest::Declared { method, .. } => rec.last_method() != *method,
        // Probed only by a build without the fallback, and its GET answered
        // exactly what the fallback exists for.
        ProbeRequest::Undeclared => {
            rec.probe_method.is_none()
                && matches!(rec.http_status, Some(405) | Some(400) | Some(404))
        }
    }
}

// ============================================================================
// Re-registration (X402-PRECIOS): a seller updates its own listing
// ============================================================================

/// One submitted option the live 402 does not make as submitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionMismatch {
    pub scheme: String,
    pub network: String,
    pub asset: String,
    pub pay_to: String,
    /// The amount submitted.
    pub amount: String,
    /// What the live 402 quotes for the same offer -- scheme, network, asset
    /// and recipient. Absent when it makes no such offer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_amount: Option<String>,
}

/// One offer the listing declares and a re-registration left out, though the
/// live 402 still makes it, or still pays a recipient on its network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OmittedOffer {
    pub scheme: String,
    pub network: String,
    pub asset: String,
    pub pay_to: String,
    /// The amount the listing holds for it.
    pub amount: String,
    /// What the live 402 quotes for this very offer. Absent when it makes no
    /// such offer and still pays a recipient on its network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_amount: Option<String>,
}

/// Why a re-registration was not applied ([`reregister`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReregisterRefusal {
    /// The URL was re-registered less than the cooldown ago
    /// ([`crate::discovery_config::reregister_cooldown_secs`]).
    TooSoon { retry_after_secs: u64 },
    /// The URL is no longer in the catalog.
    NotListed,
    /// The listing is a copy from a feed -- another facilitator's catalog
    /// (`aggregated`) or the origin's `/.well-known/x402` (`crawled`). Its
    /// terms are that source's, and its next import puts them back
    /// ([`crate::discovery::reregistrable`]).
    FeedCopy { source: DiscoverySource },
    /// The listing is held in quarantine by the health prober. Why is not
    /// said: a hold's reason is the operator's to see (the admin view of the
    /// pending queue). Only the prober lifts a hold, after two clean probes in
    /// a row; a payTo-drift hold is judged against the recipients the listing
    /// declares, which a re-registration would otherwise move.
    Held,
    /// A submitted option pays a recipient the listing does not declare.
    RecipientChange { pay_to: String },
    /// The URL did not answer its request with a readable 402 of its own that
    /// offers a payment.
    NoLiveChallenge { http_status: Option<u16> },
    /// The live 402's header and body quote the same offer at different
    /// amounts: there is no one price to verify against, as for
    /// [`crate::discovery::DiscoveryRegistry::adopt_live_price`].
    ConflictingLive402,
    /// The live 402 pays a recipient, on a network the listing or the
    /// submission declares, that it does not declare: the drift check, run
    /// against both.
    UndeclaredLiveRecipient,
    /// Submitted options the live 402 does not make as submitted.
    Mismatch(Vec<OptionMismatch>),
    /// Offers the listing declares left out of the submission while the live
    /// 402 still makes them, or still pays a recipient on a network the
    /// submission no longer declares: only an offer the 402 no longer makes,
    /// on a network it no longer pays (or one the submission still declares),
    /// may be left out.
    OmitsLiveOffer(Vec<OmittedOffer>),
}

impl ReregisterRefusal {
    /// The error token `POST /discovery/register` answers with.
    pub fn code(&self) -> &'static str {
        match self {
            ReregisterRefusal::TooSoon { .. } => "reregistration_too_soon",
            ReregisterRefusal::NotListed => "reregistration_not_listed",
            ReregisterRefusal::FeedCopy { .. } => "reregistration_feed_copy",
            ReregisterRefusal::Held => "reregistration_listing_held",
            ReregisterRefusal::RecipientChange { .. } => "reregistration_recipient_change",
            ReregisterRefusal::NoLiveChallenge { .. } => "reregistration_no_live_402",
            ReregisterRefusal::ConflictingLive402 => "reregistration_live_402_conflict",
            ReregisterRefusal::UndeclaredLiveRecipient => {
                "reregistration_live_recipient_undeclared"
            }
            ReregisterRefusal::Mismatch(_) => "reregistration_does_not_match_live_402",
            ReregisterRefusal::OmitsLiveOffer(_) => "reregistration_omits_live_offer",
        }
    }
}

/// What an accepted re-registration did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reregistered {
    /// The listing now carries what was submitted.
    Updated,
    /// It already did; nothing was written.
    Unchanged,
}

/// Re-register the payment terms of `submitted` over the listing held under
/// `key`, once the facilitator has read the URL's live 402 and found it making
/// every submitted offer at the submitted amount.
///
/// Only terms the live 402 verifies change: an amount, an option the 402 no
/// longer makes (left out of the submission), or the network of an offer to
/// the same recipient. What is written is each matching option as the 402
/// makes it -- its `extra` and `maxTimeoutSeconds` included -- never the
/// submission's copy of it. An offer the listing declares and the 402 still
/// makes cannot be left out, nor can a network the 402 still pays a recipient
/// on ([`ReregisterRefusal::OmitsLiveOffer`]). A 402 whose header and body
/// quote the same offer at different amounts verifies nothing
/// ([`ReregisterRefusal::ConflictingLive402`]).
///
/// Who is paid never changes. Every submitted recipient must be one the
/// listing already declares, on any network
/// ([`DeclaredOffer::declares_recipient`]), and the live 402 must pass the
/// drift check against the submission AND against the listing as held: a
/// network left out of the submission is still one the listing declares, and
/// a 402 paying somebody else there is a drift, not an extra network. A
/// listing the prober holds is not re-registered at all, checked before the
/// read and again before the write ([`ReregisterRefusal::Held`]): only two
/// clean probes lift a hold. Nor is a copy from a feed
/// ([`ReregisterRefusal::FeedCopy`]), whose next import would put its
/// source's terms back. The rest of the submission
/// (description, metadata, extensions, type) is not read: the listing keeps
/// its own ([`crate::types_v2::DiscoveryResource::revise_onto`]).
///
/// One read of the URL per [`crate::discovery_config::reregister_cooldown_secs`],
/// through the prober's own SSRF-checked transport and request
/// ([`probe_listing`]); the slot is spent before the read, refused or not.
/// The two refusals above read nothing and spend no slot. A new registration
/// still reads nothing.
pub async fn reregister(
    registry: &DiscoveryRegistry,
    key: &str,
    submitted: crate::types_v2::DiscoveryResource,
) -> Result<Reregistered, ReregisterRefusal> {
    reregister_through(
        &SafeTransport,
        registry,
        key,
        submitted,
        now_secs(),
        crate::discovery_owner::owns_jobs(),
    )
    .await
}

/// [`reregister`] through `transport`, at `now`, on a replica that does
/// (`owner`) or does not run the prober.
async fn reregister_through<T: ProbeTransport + ?Sized>(
    transport: &T,
    registry: &DiscoveryRegistry,
    key: &str,
    submitted: crate::types_v2::DiscoveryResource,
    now: u64,
    owner: bool,
) -> Result<Reregistered, ReregisterRefusal> {
    let mut submitted = submitted;
    submitted.strip_response_only();
    let Some(held) = registry.get(key).await else {
        return Err(ReregisterRefusal::NotListed);
    };
    // A feed's copy keeps its source's terms: the next import of that source
    // would put back whatever is written here.
    if !crate::discovery::reregistrable(held.source) {
        return Err(ReregisterRefusal::FeedCopy {
            source: held.source,
        });
    }
    // A hold has its own recovery rule -- two clean probes in a row, against
    // the declared recipients for a payTo-drift hold -- and nothing submitted
    // here moves those recipients or that rule. Any hold, so the answer does
    // not say which kind it is.
    let health = registry.health();
    if health.is_quarantined(held.url.as_str()).await {
        return Err(ReregisterRefusal::Held);
    }
    registry
        .take_reregistration_slot(key, now)
        .map_err(|retry_after_secs| ReregisterRefusal::TooSoon { retry_after_secs })?;

    // Who is paid never changes here: every recipient submitted is one the
    // listing already declares. Checked before anything is read.
    let declared = declared_offers(&held.accepts);
    for option in &submitted.accepts {
        let pay_to = option.pay_to.to_string();
        if !declared.iter().any(|d| d.declares_recipient(&pay_to)) {
            return Err(ReregisterRefusal::RecipientChange { pay_to });
        }
    }

    // An MCP endpoint is verified by its handshake, which quotes no price.
    if held.resource_type == "mcp" {
        return Err(ReregisterRefusal::NoLiveChallenge { http_status: None });
    }
    // The request the listing declares: the submission's declaration is not
    // what changes here.
    let url = held.url.clone();
    let request = listing_probe_request(&held, registry.curation().probes_get_only(&url));
    let recorded = registry.health().recorded_method(url.as_str()).await;
    let probed = probe_listing(transport, &url, &request, recorded).await;
    let answered_as_sent = probed.outcome.answered_as_sent(&url);
    let method = probed.method;
    let ProbeOutcome {
        class,
        http,
        body,
        challenge_header,
        ..
    } = probed.outcome;
    let live = (class == ProbeClass::Alive
        && answered_as_sent
        && (body.is_some() || challenge_header.is_some()))
    .then(|| pay_to_from_402(body.as_deref(), challenge_header.as_deref()))
    .filter(|l| l.offers_payment() && names_listing(&l.resource_urls, &url));
    let Some(live) = live else {
        return Err(ReregisterRefusal::NoLiveChallenge { http_status: http });
    };
    // A header and a body that quote the same offer at different amounts are
    // two prices, and a client reads one of them: nothing here could say which
    // is the 402's. The rule the prober adopts a live price by
    // ([`LiveTerms::quotes_one_price`]): the same offers in any order, under
    // two protocol versions, or a body repeating some of the header's at the
    // same amounts, are one price, and the terms verified are the winning
    // transport's.
    if !live.quotes_one_price() {
        return Err(ReregisterRefusal::ConflictingLive402);
    }

    // The drift check, against what is submitted and against the listing as
    // held. Leaving a network out of the submission does not make a 402 that
    // pays somebody else there an extra network: the listing still declares it.
    let submitted_offers = declared_offers(&submitted.accepts);
    if compare_recipients(&submitted_offers, &live) == Recipients::Drifted
        || compare_recipients(&declared, &live) == Recipients::Drifted
    {
        return Err(ReregisterRefusal::UndeclaredLiveRecipient);
    }
    let live_offers: Vec<(DeclaredOffer, &CatalogPaymentOption)> = live
        .accepts
        .iter()
        .map(|o| (DeclaredOffer::of(o), o))
        .collect();
    let mut mismatches = Vec::new();
    // Each submitted offer is written as the 402 makes it: the 402 verifies
    // scheme, network, asset, recipient and amount, and its `extra` and
    // `maxTimeoutSeconds` are what a client signs against, so the
    // submission's copy of those is never what the listing carries. (A live
    // option is a normalized one, `CatalogPaymentOption::new`: it carries no
    // response-only field.)
    let mut verified = Vec::with_capacity(submitted.accepts.len());
    for (option, offer) in submitted.accepts.iter().zip(&submitted_offers) {
        let same: Vec<&CatalogPaymentOption> = live_offers
            .iter()
            .filter(|(l, _)| offer.is_offered_by(l))
            .map(|(_, o)| *o)
            .collect();
        if let Some(made) = same.iter().find(|o| o.amount == option.amount) {
            verified.push((*made).clone());
            continue;
        }
        mismatches.push(OptionMismatch {
            scheme: option.scheme.to_string(),
            network: option.network.to_string(),
            asset: option.asset.to_string(),
            pay_to: option.pay_to.to_string(),
            amount: option.amount.to_string(),
            live_amount: same.first().map(|o| o.amount.to_string()),
        });
    }
    if !mismatches.is_empty() {
        return Err(ReregisterRefusal::Mismatch(mismatches));
    }
    // Only an offer the 402 no longer makes may be left out: one it still
    // makes is still for sale, and the listing keeps saying so. Nor may a
    // network leave the listing while the 402 still pays a recipient there,
    // in any transport and whether or not the catalog can read that option:
    // the listing's networks are what the drift check holds the 402 to.
    let submitted_networks: Vec<&Option<String>> =
        submitted_offers.iter().map(|s| &s.network).collect();
    let still_paid_on = |network: &Option<String>| {
        live.by_transport
            .iter()
            .flat_map(|t| &t.named)
            .any(|r| &r.network == network)
    };
    let omitted: Vec<OmittedOffer> = held
        .accepts
        .iter()
        .zip(&declared)
        .filter(|(_, d)| !submitted_offers.iter().any(|s| s.is_offered_by(d)))
        .filter_map(|(option, d)| {
            let made = live_offers
                .iter()
                .find(|(l, _)| d.is_offered_by(l))
                .map(|(_, o)| o.amount.to_string());
            let network_dropped_while_paid =
                !submitted_networks.contains(&&d.network) && still_paid_on(&d.network);
            (made.is_some() || network_dropped_while_paid).then(|| OmittedOffer {
                scheme: option.scheme.to_string(),
                network: option.network.to_string(),
                asset: option.asset.to_string(),
                pay_to: option.pay_to.to_string(),
                amount: option.amount.to_string(),
                live_amount: made,
            })
        })
        .collect();
    if !omitted.is_empty() {
        return Err(ReregisterRefusal::OmitsLiveOffer(omitted));
    }
    submitted.accepts = verified;

    // The prober may have held the listing while its 402 was being read here.
    if health.is_quarantined(held.url.as_str()).await {
        return Err(ReregisterRefusal::Held);
    }
    let resource_type = held.resource_type.clone();
    let Some(changed) = registry.apply_reregistration(key, submitted).await else {
        // Removed meanwhile, or held now as a feed's copy.
        return Err(match registry.get(key).await {
            Some(now_held) if !crate::discovery::reregistrable(now_held.source) => {
                ReregisterRefusal::FeedCopy {
                    source: now_held.source,
                }
            }
            _ => ReregisterRefusal::NotListed,
        });
    };
    // The reading that just matched dates the price at once where the prober
    // runs (the overlay's one writer); any other replica asks the owner to
    // read it, and the listing reads `stale` / `pending` until it has.
    if owner {
        record_observation(
            registry,
            &registry.terms(),
            &url,
            &resource_type,
            method,
            http,
            live,
        )
        .await;
    } else {
        let queue = registry.revalidation();
        if queue.request(key, RefreshReason::OwnerNotified, now).await {
            queue.offer_to_owner(vec![key.to_string()]);
        }
    }
    Ok(if changed {
        Reregistered::Updated
    } else {
        Reregistered::Unchanged
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn status_of(t: &HealthTracker, url: &str) -> HealthStatus {
        t.snapshot().await.get(url).unwrap().status
    }

    /// A hold protects its copy from eviction for exactly the window, from the
    /// moment it was put in place; anything not quarantined, or quarantined at
    /// an unknown moment, is not a hold being judged.
    #[tokio::test]
    async fn a_hold_is_protected_for_its_window_and_no_longer() {
        let t = HealthTracker::new();
        let now = now_secs();
        let window = QUARANTINE_PROTECTION_SECS;
        t.quarantine_for_test("https://new.example/x", QuarantineReason::PayToDrift, now)
            .await;
        t.quarantine_for_test(
            "https://edge.example/x",
            QuarantineReason::FailStreak,
            now - window + 1,
        )
        .await;
        t.quarantine_for_test(
            "https://expired.example/x",
            QuarantineReason::PayToDrift,
            now - window,
        )
        .await;
        t.set_status_for_test("https://undated.example/x", HealthStatus::Quarantined)
            .await;
        t.set_status_for_test("https://alive.example/x", HealthStatus::Alive)
            .await;
        // Real probes: three failures put the record on hold, dated by them.
        let probed = "https://probed.example/x";
        for _ in 0..QUARANTINE_AFTER_FAILS {
            t.record_probe(probed, ProbeClass::Fail, Some(404), 10, None)
                .await;
        }
        let mut held: Vec<String> = t.held_in_quarantine(now).await.into_iter().collect();
        held.sort();
        assert_eq!(
            held,
            [
                "https://edge.example/x",
                "https://new.example/x",
                "https://probed.example/x"
            ],
            "only holds younger than the window"
        );
    }

    #[tokio::test]
    async fn quarantine_after_three_fails_and_recovers_after_two() {
        let t = HealthTracker::new();
        let u = "https://x.example/a";
        t.record_probe(u, ProbeClass::Fail, Some(404), 10, None)
            .await;
        t.record_probe(u, ProbeClass::Fail, Some(404), 10, None)
            .await;
        assert_ne!(status_of(&t, u).await, HealthStatus::Quarantined);
        t.record_probe(u, ProbeClass::Fail, Some(404), 10, None)
            .await;
        assert_eq!(status_of(&t, u).await, HealthStatus::Quarantined);
        // recovery needs two consecutive alives
        t.record_probe(u, ProbeClass::Alive, Some(402), 10, None)
            .await;
        assert_eq!(status_of(&t, u).await, HealthStatus::Quarantined);
        t.record_probe(u, ProbeClass::Alive, Some(402), 10, None)
            .await;
        assert_eq!(status_of(&t, u).await, HealthStatus::Alive);
    }

    #[test]
    fn pay_to_extraction_handles_v2_and_v1_bodies() {
        // x402 v2: accepts[]
        let v2 = r#"{"x402Version":2,"accepts":[
            {"network":"eip155:8453","payTo":"0xAAAa0000000000000000000000000000000000aa"},
            {"network":"eip155:1","payTo":"0xBBBb0000000000000000000000000000000000bb"}]}"#;
        let got = pay_to_from_402(Some(v2), None);
        assert_eq!(got.pay_to.len(), 2);
        assert!(got
            .pay_to
            .contains(&"0xaaaa0000000000000000000000000000000000aa".to_string()));
        // v1-style top-level payTo
        let v1 = r#"{"payTo":"0xCCCc0000000000000000000000000000000000cc","amount":"1"}"#;
        assert_eq!(
            pay_to_from_402(Some(v1), None).pay_to,
            vec!["0xcccc0000000000000000000000000000000000cc".to_string()]
        );
        // Garbage yields nothing AND is not marked readable, so the caller can
        // tell "no drift" from "we never got to look".
        let junk = pay_to_from_402(Some("not json"), None);
        assert!(junk.pay_to.is_empty());
        assert!(!junk.readable);
    }

    #[tokio::test]
    async fn the_overlay_drops_records_for_resources_that_left_the_catalog() {
        // 9.8 MB on 2026-09-10, uploaded whole every 60 seconds, and nothing
        // ever removed an entry. A record whose URL is no longer listed is a
        // record nothing can read.
        let t = HealthTracker::new();
        for url in ["https://a.example/x", "https://gone.example/x"] {
            t.record_probe(url, ProbeClass::Alive, Some(402), 5, None)
                .await;
        }
        assert_eq!(t.snapshot().await.len(), 2);

        let live: std::collections::HashSet<String> =
            ["https://a.example/x".to_string()].into_iter().collect();
        assert_eq!(t.retain_urls(&live).await, 1);

        let held = t.snapshot().await;
        assert_eq!(held.len(), 1);
        assert!(held.contains_key("https://a.example/x"));
    }

    #[tokio::test]
    async fn the_overlay_is_not_uploaded_again_within_the_debounce() {
        // It was uploaded every tick, i.e. every 60 seconds: 5,0 MB a minute,
        // 7 GB a day, to record that some counters moved. Nothing reads this
        // object except a task that is starting.
        let t = HealthTracker::new();
        t.record_probe("https://a.example/x", ProbeClass::Alive, Some(402), 5, None)
            .await;
        assert!(t.dirty.load(Ordering::SeqCst), "a probe marks it changed");

        // No overlay is attached, so `persist` cannot upload; what it must do is
        // leave the dirty flag alone rather than consume it, or the first real
        // upload after configuration would find nothing to write.
        t.persist().await;
        assert!(
            t.dirty.load(Ordering::SeqCst),
            "an upload that did not happen must not clear the change flag"
        );

        // And a tracker that just uploaded holds off.
        t.last_persist.store(now_secs(), Ordering::SeqCst);
        assert!(
            now_secs().saturating_sub(t.last_persist.load(Ordering::SeqCst))
                < HealthTracker::persist_interval_secs(),
            "the debounce window is what suppresses the next upload"
        );
    }

    #[tokio::test]
    async fn an_empty_catalog_never_empties_the_overlay() {
        // `main` falls back to an EMPTY in-memory registry when the S3 read
        // fails at startup, and keeps serving. Without this guard one transient
        // GET failure would delete every liveness record and every cumulative
        // count the uptime attestation is built from.
        let t = HealthTracker::new();
        for url in ["https://a.example/x", "https://b.example/x"] {
            t.record_probe(url, ProbeClass::Alive, Some(402), 5, None)
                .await;
        }
        let nothing: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert_eq!(t.retain_urls(&nothing).await, 0);
        assert_eq!(
            t.snapshot().await.len(),
            2,
            "a catalog we could not read is not a catalog with no resources"
        );
    }

    #[tokio::test]
    async fn pruning_nothing_does_not_dirty_the_overlay() {
        // A no-op prune must not schedule a 9.8 MB upload.
        let t = HealthTracker::new();
        t.record_probe("https://a.example/x", ProbeClass::Alive, Some(402), 5, None)
            .await;
        t.dirty.store(false, Ordering::SeqCst);
        let live: std::collections::HashSet<String> =
            ["https://a.example/x".to_string()].into_iter().collect();
        assert_eq!(t.retain_urls(&live).await, 0);
        assert!(!t.dirty.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn paytodrift_quarantines_immediately() {
        let t = HealthTracker::new();
        let u = "https://hijacked.example/pay";
        // A single drift observation quarantines — no failure streak required.
        t.record_probe(u, ProbeClass::PayToDrift, Some(402), 12, None)
            .await;
        assert_eq!(status_of(&t, u).await, HealthStatus::Quarantined);
    }

    #[tokio::test]
    async fn alive_and_authgated_are_immediate() {
        let t = HealthTracker::new();
        t.record_probe("https://a/x", ProbeClass::Alive, Some(402), 5, None)
            .await;
        assert_eq!(status_of(&t, "https://a/x").await, HealthStatus::Alive);
        t.record_probe("https://b/x", ProbeClass::AuthGated, Some(401), 5, None)
            .await;
        assert_eq!(status_of(&t, "https://b/x").await, HealthStatus::AuthGated);
    }
}

#[cfg(test)]
mod payment_required_transport_tests {
    use super::*;

    /// A real `PAYMENT-REQUIRED` header, base64 of the challenge Tenjin serves:
    /// x402 v2 with `accepts[].payTo` on Base. Shortened to the fields that
    /// matter, but the shape and the encoding are what production sends.
    const REAL_HEADER: &str = "eyJ4NDAyVmVyc2lvbiI6IDIsICJlcnJvciI6ICJQYXltZW50IHJlcXVpcmVkIiwgImFjY2VwdHMiOiBbeyJzY2hlbWUiOiAiZXhhY3QiLCAibmV0d29yayI6ICJlaXAxNTU6ODQ1MyIsICJhbW91bnQiOiAiMTAwMDAwIiwgImFzc2V0IjogIjB4ODMzNTg5ZkNENmVEYjZFMDhmNGM3QzMyRDRmNzFiNTRiZEEwMjkxMyIsICJwYXlUbyI6ICIweGIwNTllQUM5MzMwREM1ZjIzRjUzNDZhODEzNDhBZjFFOTlmMzc5YmQiLCAibWF4VGltZW91dFNlY29uZHMiOiAzMDB9XX0=";

    /// What Tenjin actually puts in the 402 BODY: the free preview of the
    /// article. Valid JSON, zero payment terms.
    const REAL_BODY: &str =
        r#"{"id":"01a01a4c","slug":"china-macro-weekly-3","title":"China Macro Weekly"}"#;

    #[test]
    fn the_terms_are_read_from_the_header() {
        // The bug: this returned nothing for 36 of 36 live resources, because
        // it looked only at the body -- where the terms are not.
        let terms = pay_to_from_402(Some(REAL_BODY), Some(REAL_HEADER));
        assert!(
            terms.readable,
            "a challenge in the header must count as read"
        );
        assert_eq!(
            terms.pay_to,
            vec!["0xb059eac9330dc5f23f5346a81348af1e99f379bd".to_string()]
        );
    }

    #[test]
    fn a_body_that_is_not_a_challenge_is_not_readable() {
        // THE failure that hid everything: the body parses fine and carries no
        // payment terms, so the old code returned an empty vec -- and the
        // caller's `if !live.is_empty()` guard read that as "nothing drifted".
        let terms = pay_to_from_402(Some(REAL_BODY), None);
        assert!(terms.pay_to.is_empty());
        assert!(
            !terms.readable,
            "valid JSON without payment terms is NOT a challenge we read"
        );
    }

    #[test]
    fn the_body_transport_still_works() {
        // Both transports are legal. Supporting the header must not drop the
        // sellers who use the body.
        let body = r#"{"accepts":[{"payTo":"0xAAAA"}],"x402Version":2}"#;
        let terms = pay_to_from_402(Some(body), None);
        assert!(terms.readable);
        assert_eq!(terms.pay_to, vec!["0xaaaa".to_string()]);
    }

    #[test]
    fn a_v1_top_level_pay_to_is_read_too() {
        let terms = pay_to_from_402(Some(r#"{"payTo":"0xBBBB"}"#), None);
        assert!(terms.readable);
        assert_eq!(terms.pay_to, vec!["0xbbbb".to_string()]);
    }

    // ========================================================================
    // The whole challenge, not just its recipients
    // ========================================================================

    /// A full v2 challenge in the body: scheme, network, asset, amount, payTo.
    const FULL_BODY: &str = r#"{"x402Version":2,"accepts":[{
        "scheme":"exact","network":"eip155:8453",
        "asset":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
        "amount":"30000",
        "payTo":"0xe4dc963c56979E0260fc146b87eE24F18220e545",
        "maxTimeoutSeconds":300}]}"#;

    #[test]
    fn the_whole_requirement_is_read_not_only_the_recipient() {
        // F4: this component is the only one that sees a live 402, and it kept
        // the recipients and threw the price away. A resource could be marked
        // alive and go on advertising an amount from months ago.
        let terms = pay_to_from_402(None, Some(REAL_HEADER));
        assert_eq!(terms.accepts.len(), 1);
        let o = &terms.accepts[0];
        assert_eq!(o.scheme.to_string(), "exact");
        assert_eq!(o.network.to_string(), "eip155:8453");
        assert_eq!(o.amount.to_string(), "100000");
        assert_eq!(o.max_timeout_seconds, 300);
        assert_eq!(terms.x402_version, Some(2));
        assert_eq!(terms.transport, Some(TermsTransport::Header));
    }

    #[test]
    fn the_v1_spelling_of_the_amount_is_read_by_the_same_rule_as_every_import() {
        // `maxAmountRequired` is the v1 name for the same number. The prober
        // goes through the one shared normalization rule, so a challenge and a
        // feed entry describing the same offer produce the same record -- and
        // the prober cannot invent the `exact` that P0 removed.
        let body = r#"{"x402Version":1,"paymentRequirements":[{
            "scheme":"upto","network":"base",
            "asset":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "maxAmountRequired":"100000",
            "payTo":"0xe4dc963c56979E0260fc146b87eE24F18220e545"}]}"#;
        let terms = pay_to_from_402(Some(body), None);
        assert_eq!(terms.accepts.len(), 1);
        assert_eq!(terms.accepts[0].scheme.to_string(), "upto");
        assert_eq!(terms.accepts[0].amount.to_string(), "100000");
        assert_eq!(terms.x402_version, Some(1));
    }

    #[test]
    fn an_unreadable_option_is_counted_by_cause_and_never_becomes_a_price() {
        let body = r#"{"x402Version":2,"accepts":[{
            "scheme":"exact","network":"eip155:8453",
            "asset":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "amount":"0.002",
            "payTo":"0xe4dc963c56979E0260fc146b87eE24F18220e545"}]}"#;
        let terms = pay_to_from_402(Some(body), None);
        assert!(terms.readable, "we read the challenge");
        assert!(terms.accepts.is_empty(), "and refused the option");
        assert_eq!(terms.rejected.get("amount-not-an-integer"), Some(&1));
    }

    #[test]
    fn two_transports_carrying_the_same_offer_are_not_a_conflict() {
        let terms = pay_to_from_402(Some(FULL_BODY), Some(header_of(FULL_BODY).as_str()));
        assert!(terms.conflict.is_none());
        assert_eq!(terms.accepts.len(), 1);
    }

    #[test]
    fn a_header_and_a_body_that_disagree_are_kept_apart_not_blended() {
        // The header says 0.10, the body says 0.03. There is no single offer
        // here, and manufacturing one -- a network from the header, an amount
        // from the body -- would be indistinguishable afterwards from an offer
        // the seller really made.
        let cheaper = FULL_BODY.replace("30000", "100000");
        let terms = pay_to_from_402(Some(FULL_BODY), Some(header_of(&cheaper).as_str()));
        assert_eq!(
            terms.transport,
            Some(TermsTransport::Header),
            "same protocol version: the header is where sellers put the challenge"
        );
        assert_eq!(terms.accepts[0].amount.to_string(), "100000");
        let conflict = terms.conflict.expect("the other reading is kept");
        assert_eq!(conflict.transport, TermsTransport::Body);
        assert_eq!(conflict.accepts[0].amount.to_string(), "30000");
    }

    #[test]
    fn a_newer_protocol_version_decides_which_transport_is_current() {
        // A seller serving two protocol versions is telling us which is current
        // by numbering it. The tie-break is the version, not the transport.
        let v1_header = header_of(
            &FULL_BODY
                .replace(r#""x402Version":2"#, r#""x402Version":1"#)
                .replace("30000", "100000"),
        );
        let terms = pay_to_from_402(Some(FULL_BODY), Some(v1_header.as_str()));
        assert_eq!(terms.transport, Some(TermsTransport::Body));
        assert_eq!(terms.x402_version, Some(2));
        assert_eq!(terms.accepts[0].amount.to_string(), "30000");
        let conflict = terms.conflict.expect("the v1 reading is kept as evidence");
        assert_eq!(conflict.x402_version, Some(1));
    }

    #[test]
    fn a_hijacked_recipient_is_seen_in_either_transport_even_when_one_wins() {
        // The terms come from one transport; the drift check sees BOTH. A
        // recipient declared anywhere in the response is a recipient declared.
        let other_payee = FULL_BODY.replace(
            "0xe4dc963c56979E0260fc146b87eE24F18220e545",
            "0x000000000000000000000000000000000000dEaD",
        );
        let terms = pay_to_from_402(Some(&other_payee), Some(header_of(FULL_BODY).as_str()));
        assert_eq!(terms.pay_to.len(), 2);
        assert!(terms
            .pay_to
            .contains(&"0x000000000000000000000000000000000000dead".to_string()));
    }

    #[test]
    fn a_repriced_offer_is_not_a_hijack() {
        // Same recipient, a very different number. This must NOT quarantine:
        // the whole distinction between an identity failure and a commercial
        // one lives in this predicate.
        let expected = vec![base_offer("0xe4dc963c56979e0260fc146b87ee24f18220e545")];
        let repriced = FULL_BODY.replace(r#""amount":"30000""#, r#""amount":"500000""#);
        let terms = pay_to_from_402(Some(&repriced), None);
        assert!(terms.readable);
        assert!(
            !pay_to_drifted(&expected, &terms),
            "a price change is not a payTo swap"
        );
        assert_eq!(
            terms.accepts[0].amount.to_string(),
            "500000",
            "and the new price is what gets recorded"
        );
    }

    #[test]
    fn a_redirected_payment_still_is_a_hijack() {
        let expected = vec![base_offer("0xe4dc963c56979e0260fc146b87ee24f18220e545")];
        let hijacked = FULL_BODY.replace(
            "0xe4dc963c56979E0260fc146b87eE24F18220e545",
            "0x000000000000000000000000000000000000dEaD",
        );
        let terms = pay_to_from_402(Some(&hijacked), None);
        assert!(pay_to_drifted(&expected, &terms));
    }

    fn header_of(json: &str) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(json)
    }

    #[test]
    fn a_hijack_in_the_header_is_now_visible() {
        // The whole point: a live 402 paying an undeclared recipient. Before
        // this, a swap hidden in the header was invisible.
        let declared = ["0x1111111111111111111111111111111111111111".to_string()];
        let terms = pay_to_from_402(Some(REAL_BODY), Some(REAL_HEADER));
        let drifted: Vec<_> = terms
            .pay_to
            .iter()
            .filter(|p| !declared.contains(p))
            .collect();
        assert!(!drifted.is_empty(), "the swap must be detectable");
    }

    // ========================================================================
    // Recipients per network
    // ========================================================================

    /// losbeto's live 402, 2026-10-04 (observed-terms overlay): the challenge in
    /// the header as x402 v2 and in the body as v1, both paying the Base
    /// recipient its catalog copy declares and adding a Solana option.
    const LOSBETO_HEADER: &str = r#"{"x402Version":2,"accepts":[
        {"scheme":"exact","network":"eip155:8453",
         "asset":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","amount":"350000",
         "payTo":"0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d","maxTimeoutSeconds":300},
        {"scheme":"exact","network":"solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
         "asset":"EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v","amount":"350000",
         "payTo":"GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE","maxTimeoutSeconds":300}]}"#;
    const LOSBETO_BODY: &str = r#"{"x402Version":1,"accepts":[
        {"scheme":"exact","network":"base",
         "asset":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","maxAmountRequired":"350000",
         "payTo":"0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d","maxTimeoutSeconds":300},
        {"scheme":"exact","network":"solana",
         "asset":"EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v","maxAmountRequired":"350000",
         "payTo":"GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE","maxTimeoutSeconds":300}]}"#;

    const USDC_BASE: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";

    /// An `exact` USDC offer to `pay_to` on `network`, as the catalog declares
    /// it ([`challenge`] puts this same asset in every option).
    fn usdc_offer(network: &str, pay_to: &str) -> DeclaredOffer {
        DeclaredOffer::new("exact", network, USDC_BASE, pay_to)
    }

    fn base_offer(pay_to: &str) -> DeclaredOffer {
        usdc_offer("eip155:8453", pay_to)
    }

    /// What the catalog declared for it: PayAI's copy, Base only.
    fn losbeto_declared() -> Vec<DeclaredOffer> {
        vec![base_offer("0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d")]
    }

    /// A challenge with one option per `(network, payTo)`.
    fn challenge(options: &[(&str, &str)]) -> LiveTerms {
        let accepts: Vec<serde_json::Value> = options
            .iter()
            .map(|(network, pay_to)| {
                serde_json::json!({
                    "scheme": "exact", "network": network, "payTo": pay_to,
                    "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                    "amount": "1000", "maxTimeoutSeconds": 60
                })
            })
            .collect();
        let doc = serde_json::json!({ "x402Version": 2, "accepts": accepts });
        pay_to_from_402(None, Some(header_of(&doc.to_string()).as_str()))
    }

    const BASE_A: &str = "0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d";
    const OTHER: &str = "0x000000000000000000000000000000000000dEaD";
    const SOLANA_S: &str = "GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE";

    #[test]
    fn losbeto_adds_a_network_and_is_not_quarantined() {
        // The case that held 10+ of its listings: the declared Base recipient is
        // still paid, and the challenge adds Solana. A network more, not a
        // recipient changed.
        let live = pay_to_from_402(Some(LOSBETO_BODY), Some(header_of(LOSBETO_HEADER).as_str()));
        assert!(live.readable);
        assert!(live.offers_payment());
        assert_eq!(
            compare_recipients(&losbeto_declared(), &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new("solana", SOLANA_S)])
        );
        assert!(!pay_to_drifted(&losbeto_declared(), &live));
        // Each transport alone says the same.
        for one in [
            pay_to_from_402(Some(LOSBETO_BODY), None),
            pay_to_from_402(None, Some(header_of(LOSBETO_HEADER).as_str())),
        ] {
            assert!(!pay_to_drifted(&losbeto_declared(), &one));
        }
    }

    #[test]
    fn tavily_pays_another_recipient_on_its_declared_network_and_stays_quarantined() {
        // x402.tavily.com/search, 2026-10-04: the catalog (Coinbase's copy,
        // lastUpdated 15:08:50Z) declares one Base recipient; the live 402 pays
        // another on Base, next to the `agent-pay` quote reference. That is the
        // swap the quarantine exists for, and no extra network changes it.
        let declared = vec![base_offer("0xC5c967576a19Ed250030f8C15B6158968DD64643")];
        let live = challenge(&[
            ("eip155:8453", "0x24B8FD1A73685B25a4c3bA03FAC4A2d733015C6F"),
            ("aws:base", "urn:x402:agent-pay:see-quote"),
        ]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
        // Even with an extra network and the old recipient still paid on another
        // chain: a new recipient on Base is a new recipient on Base.
        let live = challenge(&[
            ("eip155:8453", "0x24B8FD1A73685B25a4c3bA03FAC4A2d733015C6F"),
            ("eip155:137", "0xC5c967576a19Ed250030f8C15B6158968DD64643"),
            ("solana", SOLANA_S),
        ]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
    }

    #[test]
    fn an_extra_network_counts_only_while_a_declared_recipient_is_still_paid() {
        // Declared recipient gone, only the new network left: the money moved.
        assert_eq!(
            compare_recipients(&losbeto_declared(), &challenge(&[("solana", SOLANA_S)])),
            Recipients::Drifted
        );
        // Gone from the network it is declared on counts as gone, even when
        // the address shows up on another chain or on a testnet.
        for elsewhere in ["eip155:137", "eip155:84532"] {
            assert_eq!(
                compare_recipients(
                    &losbeto_declared(),
                    &challenge(&[(elsewhere, BASE_A), ("solana", SOLANA_S)])
                ),
                Recipients::Drifted,
                "{elsewhere}"
            );
        }
        // On another chain alone it is a declared recipient, as before.
        assert_eq!(
            compare_recipients(&losbeto_declared(), &challenge(&[("eip155:137", BASE_A)])),
            Recipients::Declared
        );
    }

    #[test]
    fn a_mention_of_the_declared_recipient_is_not_an_offer_to_it() {
        let attacker = serde_json::json!({
            "scheme": "exact", "network": "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
            "asset": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v", "amount": "350000",
            "payTo": "AttackerSo1anaAddress1111111111111111111111", "maxTimeoutSeconds": 300
        });
        let declared_base = serde_json::json!({
            "scheme": "exact", "network": "eip155:8453",
            "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", "amount": "350000",
            "payTo": BASE_A, "maxTimeoutSeconds": 300
        });
        let v2 = |accepts: serde_json::Value| {
            header_of(&serde_json::json!({"x402Version": 2, "accepts": accepts}).to_string())
        };
        // An option nobody can pay that names the declared address.
        let live = pay_to_from_402(
            None,
            Some(v2(serde_json::json!([{"payTo": BASE_A}, attacker])).as_str()),
        );
        assert!(
            pay_to_drifted(&losbeto_declared(), &live),
            "unpayable option"
        );
        // The declared address loose at the top of the document.
        let doc = serde_json::json!({"x402Version": 2, "payTo": BASE_A, "accepts": [attacker]});
        let live = pay_to_from_402(None, Some(header_of(&doc.to_string()).as_str()));
        assert!(
            pay_to_drifted(&losbeto_declared(), &live),
            "top-level payTo"
        );
        // The declared offer in the body, only the attacker in the header that
        // a v2 client reads: each transport is judged on its own.
        let body = serde_json::json!({"x402Version": 1, "accepts": [declared_base]});
        let live = pay_to_from_402(
            Some(&body.to_string()),
            Some(v2(serde_json::json!([attacker])).as_str()),
        );
        assert!(
            pay_to_drifted(&losbeto_declared(), &live),
            "split transports"
        );
        // A decoy: the declared recipient on the declared network, in an option
        // no client takes -- a scheme nobody implements, an asset nobody
        // declared, or the chain written as a bare id.
        for (field, value) in [
            ("scheme", serde_json::json!("x")),
            (
                "asset",
                serde_json::json!("0x0000000000000000000000000000000000000001"),
            ),
            ("network", serde_json::json!("8453")),
        ] {
            let mut decoy = declared_base.clone();
            decoy[field] = value;
            let live = pay_to_from_402(
                None,
                Some(v2(serde_json::json!([decoy, attacker])).as_str()),
            );
            assert!(pay_to_drifted(&losbeto_declared(), &live), "decoy {field}");
        }
        // The real thing still passes: the declared offer beside the extra one,
        // with the network as v1 names it too.
        let live = pay_to_from_402(
            None,
            Some(v2(serde_json::json!([declared_base, attacker])).as_str()),
        );
        assert!(!pay_to_drifted(&losbeto_declared(), &live));
        let mut v1_named = declared_base.clone();
        v1_named["network"] = serde_json::json!("base");
        let live = pay_to_from_402(
            None,
            Some(v2(serde_json::json!([v1_named, attacker])).as_str()),
        );
        assert!(!pay_to_drifted(&losbeto_declared(), &live));
    }

    #[test]
    fn a_new_recipient_on_a_declared_network_is_a_drift_in_any_spelling() {
        // Every spelling of Base is Base: none of them is "another network".
        for spelling in [
            "eip155:8453",
            "base",
            "Base",
            "base-mainnet",
            "8453",
            "eip155:08453",
            "EIP155:8453",
            " eip155:8453 ",
        ] {
            let live = challenge(&[("eip155:8453", BASE_A), (spelling, OTHER)]);
            assert_eq!(
                compare_recipients(&losbeto_declared(), &live),
                Recipients::Drifted,
                "{spelling:?}"
            );
        }
    }

    #[test]
    fn a_network_we_cannot_name_fails_closed() {
        // `aws:base` is the network of Coinbase's agent-pay option and reads like
        // an alias of Base; the rest are no chain at all. A recipient the
        // listing does not declare on any of them is a drift.
        for network in [
            "aws:base",
            "solana-mainnet",
            "evm:8453",
            "eip155:base",
            "eip155:",
            ":8453",
            "",
            "not a network",
        ] {
            let live = challenge(&[("eip155:8453", BASE_A), (network, OTHER)]);
            assert_eq!(
                compare_recipients(&losbeto_declared(), &live),
                Recipients::Drifted,
                "{network:?}"
            );
        }
        // So is an option whose network is missing or not a string.
        for option in [
            serde_json::json!({"payTo": OTHER}),
            serde_json::json!({"payTo": OTHER, "network": 8453}),
            serde_json::json!({"payTo": OTHER, "network": null}),
        ] {
            let doc = serde_json::json!({"x402Version": 2, "accepts": [
                {"scheme": "exact", "network": "eip155:8453", "payTo": BASE_A,
                 "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", "amount": "1"},
                option.clone()
            ]});
            let live = pay_to_from_402(Some(&doc.to_string()), None);
            assert!(pay_to_drifted(&losbeto_declared(), &live), "{option}");
        }
        // And a v1 top-level payTo: it names no network unless the document does.
        let live = pay_to_from_402(Some(&format!(r#"{{"payTo":"{OTHER}"}}"#)), None);
        assert!(pay_to_drifted(&losbeto_declared(), &live));
    }

    #[test]
    fn a_stacks_option_beside_the_declared_evm_recipient_is_an_extra_network() {
        // The shape 183 listings of one host served on 2026-10-04: the declared
        // address on Base, Arbitrum and Polygon, and an option on `stacks:1`
        // paying a Stacks account. Held for 72 hours at a time before this rule.
        let declared: Vec<DeclaredOffer> = ["eip155:8453", "eip155:42161", "eip155:137"]
            .iter()
            .map(|n| usdc_offer(n, BASE_A))
            .collect();
        let stacks = "SP000000000000000000002Q6VF78";
        let live = challenge(&[
            ("eip155:8453", BASE_A),
            ("eip155:42161", BASE_A),
            ("eip155:137", BASE_A),
            ("stacks:1", stacks),
        ]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new("stacks:1", stacks)])
        );
        // The same option with the EVM recipient swapped is still a swap.
        let live = challenge(&[("eip155:8453", OTHER), ("stacks:1", stacks)]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
    }

    #[test]
    fn an_alias_of_a_declared_family_is_that_family() {
        // A listing that declares Solana: an option on `solana:mainnet`, or on
        // the devnet, is not "another network" -- every Solana spelling is one
        // family for this check, so a new recipient there is a drift.
        let declared = vec![usdc_offer(
            "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
            SOLANA_S,
        )];
        for alias in [
            "solana",
            "solana:mainnet",
            "SOLANA:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
            "solana:EtWTRABZaYq6iMfeYKouRu166VU2xqa1",
        ] {
            let live = challenge(&[
                ("solana", SOLANA_S),
                (alias, "AttackerSo1anaAddress1111111111111111111111"),
            ]);
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Drifted,
                "{alias:?}"
            );
        }
    }

    #[test]
    fn the_drift_network_keys() {
        assert_eq!(drift_network("base").as_deref(), Some("eip155:8453"));
        assert_eq!(
            drift_network("eip155:08453").as_deref(),
            Some("eip155:8453")
        );
        assert_eq!(drift_network("EIP155:8453").as_deref(), Some("eip155:8453"));
        assert_eq!(drift_network("polygon").as_deref(), Some("eip155:137"));
        assert_eq!(
            drift_network("solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp").as_deref(),
            Some("solana")
        );
        // Algorand as the x402 spec spells it (CDP lists losbeto with it): a
        // family we can name, though the catalog cannot hold the option.
        assert_eq!(
            drift_network("algorand:wGHE2Pwdvd7S12BL5FaOP20EGYesN73ktiC1qzkkit8=").as_deref(),
            Some("algorand")
        );
        assert_eq!(drift_network("stacks:1").as_deref(), Some("stacks"));
        for unnamed in ["aws:base", "evm:8453", "eip155:base", "", "solana-mainnet"] {
            assert_eq!(drift_network(unnamed), None, "{unnamed:?}");
        }
    }

    #[test]
    fn a_garbage_header_does_not_masquerade_as_a_reading() {
        for junk in ["not base64!!", "", "e30=", "bnVsbA=="] {
            let terms = pay_to_from_402(None, Some(junk));
            assert!(
                !terms.readable,
                "{junk:?} must not count as a challenge we read"
            );
        }
    }
}

#[cfg(test)]
mod declared_method_tests {
    //! The prober against a local seller: what it sends, and what it concludes.
    //!
    //! The SSRF connector refuses loopback by design, so these drive the same
    //! probe logic through [`Loopback`], which builds every request with the
    //! production [`wire_body`] and `json_request`. No test reaches a real host.
    use super::*;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use serde_json::{json, Value};
    use std::sync::Mutex;

    const CDP_PAGE: &str = include_str!("../tests/fixtures/bazaar/cdp-pricing-page.json");
    const REPORT_CASES: &str =
        include_str!("../tests/fixtures/bazaar/declared-method-listings.json");

    /// What the seller saw of one request.
    #[derive(Debug, Clone)]
    struct Seen {
        method: String,
        path: String,
        content_type: Option<String>,
        payment_header: bool,
        body: String,
    }

    /// How the local seller answers one path.
    #[derive(Clone)]
    struct Route {
        /// Status for a GET.
        get: u16,
        /// Status for any body method.
        other: u16,
        /// When set, a body method gets its 402 only for exactly this JSON;
        /// any other body gets `refuse`, as a validating seller would answer.
        expect_body: Option<Value>,
        refuse: u16,
        /// The PAYMENT-REQUIRED header a 402 carries; `None` is a 402 with no
        /// challenge anywhere.
        challenge: Option<String>,
        /// Bytes of body beside a challenged 402 (a free preview); 0 is `{}`.
        pad: usize,
    }

    #[derive(Clone, Default)]
    struct Seller {
        routes: Arc<HashMap<String, Route>>,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Seller {
        fn seen(&self, path: &str) -> Vec<Seen> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.path == path)
                .cloned()
                .collect()
        }

        fn methods(&self, path: &str) -> Vec<String> {
            self.seen(path).into_iter().map(|s| s.method).collect()
        }
    }

    async fn answer(
        State(seller): State<Seller>,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        let body = String::from_utf8_lossy(&body).into_owned();
        seller.seen.lock().unwrap().push(Seen {
            method: method.to_string(),
            path: uri.path().to_string(),
            content_type: headers
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            payment_header: headers
                .keys()
                .any(|k| k.as_str() == "x-payment" || k.as_str() == "payment-signature"),
            body: body.clone(),
        });
        let Some(route) = seller.routes.get(uri.path()) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut code = if method == Method::GET {
            route.get
        } else {
            route.other
        };
        if code == 402 && method != Method::GET {
            if let Some(expected) = &route.expect_body {
                if serde_json::from_str::<Value>(&body).ok().as_ref() != Some(expected) {
                    code = route.refuse;
                }
            }
        }
        let status = StatusCode::from_u16(code).unwrap();
        let preview = if route.pad > 0 {
            "x".repeat(route.pad)
        } else {
            "{}".to_string()
        };
        match (code, &route.challenge) {
            (402, Some(c)) => (status, [("payment-required", c.clone())], preview).into_response(),
            (402, None) => (status, "payment required").into_response(),
            _ => status.into_response(),
        }
    }

    async fn serve(routes: HashMap<String, Route>) -> (String, Seller) {
        let seller = Seller {
            routes: Arc::new(routes),
            seen: Arc::default(),
        };
        let app = axum::Router::new()
            .fallback(answer)
            .with_state(seller.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), seller)
    }

    /// The prober's transport, pointed at loopback.
    struct Loopback {
        client: reqwest::Client,
        /// When set, every request goes to this local seller, whatever host
        /// the listing names -- so a listing keeps its real URL end to end.
        serving: Option<url::Url>,
    }

    impl Loopback {
        fn new() -> Self {
            Self {
                client: reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
                serving: None,
            }
        }

        fn serving(base: &str) -> Self {
            Self {
                serving: Some(url::Url::parse(base).unwrap()),
                ..Self::new()
            }
        }
    }

    #[async_trait::async_trait]
    impl ProbeTransport for Loopback {
        async fn send(
            &self,
            url: &url::Url,
            method: ProbeMethod,
            body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let mut to = url.clone();
            if let Some(base) = &self.serving {
                let _ = to.set_scheme("http");
                let _ = to.set_host(base.host_str());
                let _ = to.set_port(base.port());
            }
            crate::discovery_security::json_request(
                &self.client,
                &to,
                wire_body(method, body).as_ref(),
            )
            .send()
            .await
            .map_err(|e| SecurityReject::Http(e.to_string()))
        }

        async fn send_mcp(
            &self,
            url: &url::Url,
            body: &str,
            session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let mut to = url.clone();
            if let Some(base) = &self.serving {
                let _ = to.set_scheme("http");
                let _ = to.set_host(base.host_str());
                let _ = to.set_port(base.port());
            }
            crate::discovery_security::json_request_with(
                &self.client,
                &to,
                Some(&(reqwest::Method::POST, body.to_string())),
                &crate::discovery_security::mcp_headers(session),
            )
            .send()
            .await
            .map_err(|e| SecurityReject::Http(e.to_string()))
        }
    }

    fn header_of(challenge: &Value) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(challenge.to_string())
    }

    fn challenge_for(accepts: &Value) -> String {
        header_of(&json!({ "x402Version": 2, "accepts": accepts }))
    }

    fn route(get: u16, other: u16, accepts: &Value) -> Route {
        Route {
            get,
            other,
            expect_body: None,
            refuse: 400,
            challenge: Some(challenge_for(accepts)),
            pad: 0,
        }
    }

    fn at(base: &str, path: &str) -> url::Url {
        url::Url::parse(&format!("{base}{path}")).unwrap()
    }

    fn captured(resource: &str) -> Value {
        let page: Value = serde_json::from_str(CDP_PAGE).unwrap();
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["resource"] == resource)
            .unwrap_or_else(|| panic!("{resource} is not in cdp-pricing-page.json"))
            .clone()
    }

    /// Tavily's listing as the Coinbase feed carries it: POST with an example
    /// body, and two payment options -- `exact` to an address, and `agent-pay`
    /// whose payTo is a quote reference.
    fn tavily() -> Value {
        captured("https://x402.tavily.com/search")
    }

    fn accepts() -> Value {
        tavily()["accepts"].clone()
    }

    fn post(example: Option<&str>) -> ProbeRequest {
        ProbeRequest::Declared {
            method: ProbeMethod::Post,
            example: example.map(str::to_string),
        }
    }

    fn get() -> ProbeRequest {
        ProbeRequest::Declared {
            method: ProbeMethod::Get,
            example: None,
        }
    }

    fn target(url: &str, request: ProbeRequest) -> ProbeTarget {
        ProbeTarget {
            url: url::Url::parse(url).unwrap(),
            resource_type: "http".to_string(),
            pay_to: vec![],
            request,
        }
    }

    async fn status_of(t: &HealthTracker, url: &str) -> HealthStatus {
        t.snapshot().await.get(url).unwrap().status
    }

    async fn reason_of(t: &HealthTracker, url: &str) -> Option<QuarantineReason> {
        t.snapshot().await.get(url).unwrap().quarantine_reason
    }

    // ------------------------------------------------------------------------
    // Where the method comes from
    // ------------------------------------------------------------------------

    #[test]
    fn declared_request_reads_every_declaration_in_order() {
        // The feed's own shapes: GET with query params, POST with a body, and
        // an entry that declares nothing.
        let onesource = captured("https://api.onesource.io/api/chain/erc20-balance");
        assert_eq!(
            declared_request(onesource.get("extensions")),
            get(),
            "query params are declared, and never sent: nothing a listing says goes into the URL"
        );
        let enrich = captured("https://stableenrich.dev/api/fullenrich/people-search");
        let ProbeRequest::Declared { method, example } = declared_request(enrich.get("extensions"))
        else {
            panic!("StableEnrich declares POST");
        };
        assert_eq!(method, ProbeMethod::Post);
        assert_eq!(
            serde_json::from_str::<Value>(&example.unwrap()).unwrap(),
            enrich["extensions"]["bazaar"]["info"]["input"]["body"]
        );
        let nodate = captured("https://api.example-nodate.test/quote");
        assert_eq!(
            declared_request(nodate.get("extensions")),
            ProbeRequest::Undeclared
        );
        assert_eq!(declared_request(None), ProbeRequest::Undeclared);
        assert_eq!(
            declared_request(Some(&json!({ "other": {} }))),
            ProbeRequest::Undeclared
        );

        // 1. info.input.method, case and spaces aside.
        let info = |m: Value| json!({ "bazaar": { "info": { "input": { "method": m } } } });
        for (raw, want) in [
            (json!(" post "), Some(ProbeMethod::Post)),
            (json!("put"), Some(ProbeMethod::Put)),
            (json!("PATCH"), Some(ProbeMethod::Patch)),
            (json!("get"), Some(ProbeMethod::Get)),
            (json!("HEAD"), Some(ProbeMethod::Get)),
            (json!("DELETE"), Some(ProbeMethod::Get)),
            (json!("FETCH"), None),
            (json!(""), None),
            (json!(42), None),
            (Value::Null, None),
        ] {
            let got = declared_request(Some(&info(raw.clone())));
            match want {
                None => assert_eq!(got, ProbeRequest::Undeclared, "{raw}"),
                Some(ProbeMethod::Get) => assert_eq!(got, get(), "{raw}"),
                Some(m) => assert_eq!(
                    got,
                    ProbeRequest::Declared {
                        method: m,
                        example: None
                    },
                    "{raw}: a body method with no example"
                ),
            }
        }

        // 2. The JSON Schema half: the SDK's HTTP shape, a const, an enum.
        let schema =
            |input: Value| json!({ "bazaar": { "schema": { "properties": { "input": input } } } });
        assert_eq!(
            declared_request(Some(&schema(json!({ "type": "http", "method": "GET" })))),
            get()
        );
        assert_eq!(
            declared_request(Some(&schema(
                json!({ "properties": { "method": { "const": "PUT" } } })
            ))),
            ProbeRequest::Declared {
                method: ProbeMethod::Put,
                example: None
            }
        );
        assert_eq!(
            declared_request(Some(&schema(
                json!({ "properties": { "method": { "enum": ["POST", "GET"] } } })
            ))),
            post(None)
        );

        // 3. A body declared without a method is a POST: the SDK's body shape
        // (MeshRelay's), a bare bodyType, a bare example body.
        assert_eq!(
            declared_request(Some(&schema(
                json!({ "properties": { "body": { "type": "object" } } })
            ))),
            post(None)
        );
        assert_eq!(
            declared_request(Some(
                &json!({ "bazaar": { "info": { "input": { "bodyType": "json" } } } })
            )),
            post(None)
        );
        assert_eq!(
            declared_request(Some(
                &json!({ "bazaar": { "info": { "input": { "body": { "q": 1 } } } } })
            )),
            post(Some(r#"{"q":1}"#))
        );

        // The order: info.input.method wins over the schema.
        assert_eq!(
            declared_request(Some(&json!({ "bazaar": {
                "info": { "input": { "method": "GET" } },
                "schema": { "properties": { "input": { "properties": { "body": {} } } } }
            } }))),
            get()
        );
    }

    #[test]
    fn our_own_origin_and_opted_out_prefixes_only_ever_get_a_get() {
        let ext = json!({ "bazaar": { "info": { "input": {
            "method": "POST", "body": { "agentUri": "https://x.example", "recipient": "0x1" }
        } } } });
        for own in [
            "https://facilitator.ultravioletadao.xyz/register",
            "https://FACILITATOR.ultravioletadao.xyz./feedback",
            "https://facilitator.ultravioletadao.xyz:8443/settle",
        ] {
            let url = url::Url::parse(own).unwrap();
            assert_eq!(probe_request(&url, Some(&ext), false), get(), "{own}");
        }
        let other = url::Url::parse("https://facilitator.ultravioletadao.xyz.evil.com/x").unwrap();
        assert!(matches!(
            probe_request(&other, Some(&ext), false),
            ProbeRequest::Declared {
                method: ProbeMethod::Post,
                ..
            }
        ));
        // The owner's opt-out, read from the curation manifest.
        assert_eq!(probe_request(&other, Some(&ext), true), get());
        assert_eq!(
            probe_request(&other, None, true),
            get(),
            "and no fallback either"
        );
    }

    // ------------------------------------------------------------------------
    // What goes on the wire
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn a_post_only_listing_is_probed_with_post_and_found_alive() {
        let listing = tavily();
        let request = declared_request(listing.get("extensions"));
        let (base, seller) = serve(HashMap::from([(
            "/search".to_string(),
            route(405, 402, &listing["accepts"]),
        )]))
        .await;
        let url = at(&base, "/search");

        // What the prober did until now: a GET, which a POST-only endpoint
        // refuses -- and that refusal was filed as auth-gated.
        let get = probe_once(&Loopback::new(), &url, ProbeMethod::Get, None).await;
        assert_eq!(get.http, Some(405));
        assert_eq!(get.class, ProbeClass::AuthGated);

        let probed = probe_listing(&Loopback::new(), &url, &request, None).await;
        assert_eq!(probed.outcome.class, ProbeClass::Alive);
        assert_eq!(probed.outcome.http, Some(402));
        assert_eq!(probed.method, ProbeMethod::Post);
        assert!(!probed.fell_back);

        let posts: Vec<Seen> = seller
            .seen("/search")
            .into_iter()
            .filter(|s| s.method == "POST")
            .collect();
        assert_eq!(posts.len(), 1, "one probe: `{{}}` was enough");
        assert_eq!(posts[0].body, EMPTY_JSON_BODY, "the example stays home");
        assert_eq!(posts[0].content_type.as_deref(), Some("application/json"));
        assert!(!posts[0].payment_header, "unpaid: no payment header");
    }

    #[tokio::test]
    async fn the_example_body_travels_only_when_empty_is_refused() {
        let listing = tavily();
        let example = listing["extensions"]["bazaar"]["info"]["input"]["body"].clone();
        let request = declared_request(listing.get("extensions"));
        let mut validating = route(405, 402, &accepts());
        validating.expect_body = Some(example.clone());
        let mut strict = validating.clone();
        strict.refuse = 422;
        let (base, seller) = serve(HashMap::from([
            ("/validating".to_string(), validating),
            ("/strict".to_string(), strict),
        ]))
        .await;

        for path in ["/validating", "/strict"] {
            let probed = probe_listing(&Loopback::new(), &at(&base, path), &request, None).await;
            assert_eq!(probed.outcome.class, ProbeClass::Alive, "{path}");
            assert!(probed.fell_back, "{path}");
            let seen = seller.seen(path);
            assert_eq!(seen.len(), 2, "{path}: one extra request, no more");
            assert_eq!(seen[0].body, EMPTY_JSON_BODY, "{path}");
            assert_eq!(
                serde_json::from_str::<Value>(&seen[1].body).unwrap(),
                example,
                "{path}: the listing's own example, second"
            );
        }

        // No example declared: the 400 stands, and nothing else is sent.
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/validating"),
            &post(None),
            None,
        )
        .await;
        assert_eq!(probed.outcome.http, Some(400));
        assert_eq!(probed.outcome.class, ProbeClass::Degraded);
        assert_eq!(seller.seen("/validating").len(), 3);
    }

    #[tokio::test]
    async fn a_declared_put_or_patch_is_sent_as_declared() {
        let (base, seller) = serve(HashMap::from([(
            "/item".to_string(),
            route(405, 402, &accepts()),
        )]))
        .await;
        let url = at(&base, "/item");
        for method in [ProbeMethod::Put, ProbeMethod::Patch] {
            let request = ProbeRequest::Declared {
                method,
                example: Some(r#"{"id":1}"#.to_string()),
            };
            let probed = probe_listing(&Loopback::new(), &url, &request, None).await;
            assert_eq!(probed.outcome.class, ProbeClass::Alive);
            let last = seller.seen("/item").pop().unwrap();
            assert_eq!(last.method, method.as_str());
            assert_eq!(last.body, EMPTY_JSON_BODY);
        }
    }

    #[tokio::test]
    async fn a_405_to_the_declared_method_is_degraded_not_auth_gated() {
        let (base, seller) = serve(HashMap::from([(
            "/moved".to_string(),
            route(405, 405, &accepts()),
        )]))
        .await;
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/moved"),
            &post(Some(r#"{"q":1}"#)),
            None,
        )
        .await;
        assert_eq!(probed.outcome.http, Some(405));
        assert_eq!(probed.outcome.class, ProbeClass::Degraded);
        assert_eq!(
            seller.methods("/moved"),
            ["POST"],
            "a refusal of the method is not a refusal of the body: the example stays home"
        );
    }

    #[tokio::test]
    async fn a_declared_post_that_answers_404_fails_as_always() {
        let (base, _seller) = serve(HashMap::from([(
            "/gone".to_string(),
            route(404, 404, &accepts()),
        )]))
        .await;
        let url = at(&base, "/gone");
        let probed = probe_listing(&Loopback::new(), &url, &post(None), None).await;
        assert_eq!(probed.outcome.class, ProbeClass::Fail);
        assert_eq!(probed.outcome.http, Some(404));

        let t = HealthTracker::new();
        for n in 1..=3 {
            t.record_probe(
                url.as_str(),
                ProbeClass::Fail,
                Some(404),
                1,
                Some(probed.method),
            )
            .await;
            let quarantined = status_of(&t, url.as_str()).await == HealthStatus::Quarantined;
            assert_eq!(quarantined, n == 3, "fail #{n}");
        }
        assert_eq!(
            reason_of(&t, url.as_str()).await,
            Some(QuarantineReason::FailStreak)
        );
    }

    #[tokio::test]
    async fn an_oversized_or_non_json_example_is_never_sent() {
        let ext = |body: Value, body_type: Value| {
            json!({ "bazaar": { "info": { "input": {
                "method": "POST", "bodyType": body_type, "body": body
            } } } })
        };
        let example_of = |e: &Value| match declared_request(Some(e)) {
            ProbeRequest::Declared { example, .. } => example,
            other => panic!("POST is declared: {other:?}"),
        };
        // `{"q":"…"}` serializes to 8 bytes plus the string.
        let at_cap = json!({ "q": "x".repeat(MAX_PROBE_BODY_BYTES - 8) });
        assert_eq!(
            serde_json::to_string(&at_cap).unwrap().len(),
            MAX_PROBE_BODY_BYTES
        );
        assert_eq!(
            example_of(&ext(at_cap.clone(), json!("json"))),
            Some(serde_json::to_string(&at_cap).unwrap()),
            "exactly at the cap is kept"
        );
        let giant = json!({ "q": "x".repeat(MAX_PROBE_BODY_BYTES - 7) });
        assert_eq!(example_of(&ext(giant.clone(), json!("json"))), None);
        assert_eq!(
            example_of(&ext(json!({ "a": 1 }), json!("form-data"))),
            None
        );
        assert_eq!(example_of(&ext(json!("a=1"), json!("text"))), None);
        assert_eq!(example_of(&ext(Value::Null, json!("json"))), None);
        assert_eq!(
            example_of(&ext(json!({}), json!("json"))),
            None,
            "`{{}}` is no example"
        );
        assert_eq!(
            example_of(&ext(json!({ "a": 1 }), json!(" JSON "))),
            Some(r#"{"a":1}"#.to_string()),
            "bodyType is not case-sensitive"
        );
        assert_eq!(
            example_of(&ext(json!({ "a": 1 }), Value::Null)),
            Some(r#"{"a":1}"#.to_string()),
            "no bodyType: the example is JSON already"
        );

        // On the wire: a seller that refuses `{}` never sees the giant either.
        let mut validating = route(405, 402, &accepts());
        validating.expect_body = Some(giant.clone());
        let (base, seller) = serve(HashMap::from([("/echo".to_string(), validating)])).await;
        let request = declared_request(Some(&ext(giant, json!("json"))));
        let probed = probe_listing(&Loopback::new(), &at(&base, "/echo"), &request, None).await;
        assert_eq!(probed.outcome.http, Some(400));
        let seen = seller.seen("/echo");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].body, EMPTY_JSON_BODY);
    }

    #[tokio::test]
    async fn a_body_probe_goes_through_the_same_connector_checks_as_a_get() {
        use crate::discovery_security::{json_request, safe_send_json};
        let loopback = url::Url::parse("http://127.0.0.1:8080/x").unwrap();
        assert!(matches!(
            safe_send_json(
                PROBE_UA,
                PROBE_TIMEOUT,
                &loopback,
                reqwest::Method::POST,
                "{}".into()
            )
            .await,
            Err(SecurityReject::DisallowedAddress(_))
        ));
        let bad_port = url::Url::parse("http://93.184.216.34:6379/x").unwrap();
        assert!(matches!(
            safe_send_json(
                PROBE_UA,
                PROBE_TIMEOUT,
                &bad_port,
                reqwest::Method::PUT,
                "{}".into()
            )
            .await,
            Err(SecurityReject::Port(6379))
        ));

        // The shape each hop sends, built without sending it.
        let client = reqwest::Client::new();
        let url = url::Url::parse("https://seller.example/x").unwrap();
        let body = wire_body(ProbeMethod::Patch, Some(r#"{"a":1}"#));
        let req = json_request(&client, &url, body.as_ref()).build().unwrap();
        assert_eq!(req.method(), reqwest::Method::PATCH);
        assert_eq!(
            req.headers().get(reqwest::header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert_eq!(req.body().unwrap().as_bytes(), Some(&br#"{"a":1}"#[..]));
        assert!(!req.headers().keys().any(|k| k.as_str().contains("payment")));
        let req = json_request(&client, &url, wire_body(ProbeMethod::Get, None).as_ref())
            .build()
            .unwrap();
        assert_eq!(req.method(), reqwest::Method::GET);
        assert!(req.body().is_none());
        assert!(req.headers().get(reqwest::header::CONTENT_TYPE).is_none());
    }

    #[tokio::test]
    async fn an_oversized_402_body_is_dropped_and_the_header_still_read() {
        let mut big = route(402, 402, &accepts());
        big.pad = MAX_PROBE_RESPONSE_BYTES + 1;
        let mut small = route(402, 402, &accepts());
        small.pad = 1024;
        let (base, _seller) = serve(HashMap::from([
            ("/big".to_string(), big),
            ("/small".to_string(), small),
        ]))
        .await;
        let out = probe_once(&Loopback::new(), &at(&base, "/big"), ProbeMethod::Get, None).await;
        assert_eq!(out.class, ProbeClass::Alive);
        assert!(out.body.is_none(), "never read whole");
        assert!(
            pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref()).readable,
            "the challenge is in the header"
        );
        let out = probe_once(
            &Loopback::new(),
            &at(&base, "/small"),
            ProbeMethod::Get,
            None,
        )
        .await;
        assert_eq!(out.body.map(|b| b.len()), Some(1024));
    }

    // ------------------------------------------------------------------------
    // The fallback
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn a_listing_with_no_method_is_found_by_one_post_after_a_405_400_or_404() {
        let mut routes = HashMap::new();
        for code in [405u16, 400, 404] {
            routes.insert(format!("/r{code}"), route(code, 402, &accepts()));
        }
        let (base, seller) = serve(routes).await;
        for code in [405u16, 400, 404] {
            let path = format!("/r{code}");
            let url = at(&base, &path);
            let probed =
                probe_listing(&Loopback::new(), &url, &ProbeRequest::Undeclared, None).await;
            assert_eq!(probed.outcome.class, ProbeClass::Alive, "{code}");
            assert_eq!(probed.method, ProbeMethod::Post, "{code}");
            assert!(probed.fell_back, "{code}");
            let seen = seller.seen(&path);
            assert_eq!(seller.methods(&path), ["GET", "POST"], "{code}");
            assert_eq!(seen[1].body, EMPTY_JSON_BODY);
            assert_eq!(seen[1].content_type.as_deref(), Some("application/json"));
            assert!(!seen[1].payment_header);
        }

        // The method that worked is remembered, and the next cycle starts there.
        let url = at(&base, "/r404");
        let t = HealthTracker::new();
        t.record_probe(
            url.as_str(),
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Post),
        )
        .await;
        let recorded = t.recorded_method(url.as_str()).await;
        assert_eq!(recorded, Some(ProbeMethod::Post));
        assert_eq!(
            t.snapshot().await[url.as_str()].probe_method.as_deref(),
            Some("POST"),
            "and the listing says which request answered"
        );
        let again =
            probe_listing(&Loopback::new(), &url, &ProbeRequest::Undeclared, recorded).await;
        assert_eq!(again.outcome.class, ProbeClass::Alive);
        assert!(!again.fell_back);
        assert_eq!(seller.methods("/r404"), ["GET", "POST", "POST"]);
    }

    #[tokio::test]
    async fn the_fallback_is_one_request_and_has_to_be_proven_by_a_readable_challenge() {
        let (base, seller) = serve(HashMap::from([
            ("/both-405".to_string(), route(405, 405, &accepts())),
            (
                "/unreadable".to_string(),
                Route {
                    challenge: None,
                    ..route(405, 402, &accepts())
                },
            ),
            ("/teapot".to_string(), route(418, 402, &accepts())),
        ]))
        .await;

        for path in ["/both-405", "/unreadable"] {
            let probed = probe_listing(
                &Loopback::new(),
                &at(&base, path),
                &ProbeRequest::Undeclared,
                None,
            )
            .await;
            assert_eq!(
                seller.seen(path).len(),
                2,
                "{path}: never more than one extra probe"
            );
            assert_eq!(
                probed.outcome.class,
                ProbeClass::AuthGated,
                "{path}: the GET stands"
            );
            assert_eq!(probed.outcome.http, Some(405), "{path}");
            assert_eq!(probed.method, ProbeMethod::Get, "{path}");
            assert!(!probed.fell_back, "{path}");
        }
        // Any other refusal is not what the fallback is for.
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/teapot"),
            &ProbeRequest::Undeclared,
            None,
        )
        .await;
        assert_eq!(seller.methods("/teapot"), ["GET"]);
        assert_eq!(probed.outcome.http, Some(418));
    }

    #[tokio::test]
    async fn a_remembered_post_that_stops_answering_is_retried_with_get() {
        let (base, seller) = serve(HashMap::from([
            ("/now-get".to_string(), route(402, 404, &accepts())),
            ("/gone".to_string(), route(404, 405, &accepts())),
            ("/busy".to_string(), route(402, 503, &accepts())),
        ]))
        .await;
        // An origin asking to be left alone is not a wrong method: no retry.
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/busy"),
            &ProbeRequest::Undeclared,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(seller.methods("/busy"), ["POST"]);
        assert_eq!(probed.outcome.http, Some(503));
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/now-get"),
            &ProbeRequest::Undeclared,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(seller.methods("/now-get"), ["POST", "GET"]);
        assert_eq!(probed.outcome.class, ProbeClass::Alive);
        assert_eq!(probed.method, ProbeMethod::Get);

        // Both refuse: the remembered method's 405 is the answer, and it is
        // not "healthy for its design".
        let probed = probe_listing(
            &Loopback::new(),
            &at(&base, "/gone"),
            &ProbeRequest::Undeclared,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(seller.methods("/gone"), ["POST", "GET"]);
        assert_eq!(probed.method, ProbeMethod::Post);
        assert_eq!(probed.outcome.http, Some(405));
        assert_eq!(probed.outcome.class, ProbeClass::Degraded);
    }

    #[test]
    fn a_tick_is_planned_in_requests_demand_included() {
        let t = HealthTracker::new();
        let undeclared = |u: &str| target(u, ProbeRequest::Undeclared);
        // The sweep: a host with three listings that may each send two
        // requests, and one that sends one.
        let targets = vec![
            undeclared("https://busy.example/a"),
            undeclared("https://busy.example/b"),
            target("https://busy.example/c", get()),
            target("https://quiet.example/x", get()),
        ];
        let TickPlan {
            probes: due,
            overflow,
            ..
        } = plan_tick(&t, targets.clone(), Vec::new(), Vec::new(), 120, now_secs());
        let urls: Vec<&str> = due.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://busy.example/a",
                "https://busy.example/c",
                "https://quiet.example/x"
            ]
        );
        assert!(overflow.is_empty());

        // The global budget is in requests too: 3 requests, not 3 listings --
        // a second two-slot probe does not fit even on a fresh host.
        let spread = vec![
            undeclared("https://busy.example/a"),
            undeclared("https://other.example/y"),
            target("https://other.example/z", get()),
        ];
        let due = plan_tick(&t, spread, Vec::new(), Vec::new(), 3, now_secs()).probes;
        let urls: Vec<&str> = due.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(urls, ["https://busy.example/a", "https://other.example/z"]);

        // Demand goes first and is held to the same cap; what does not fit is
        // handed back, and is not probed by the sweep in the same tick.
        let demanded = vec![
            (
                undeclared("https://busy.example/a"),
                RefreshReason::PurchaseIntent,
            ),
            (
                undeclared("https://busy.example/b"),
                RefreshReason::ListingStale,
            ),
        ];
        let TickPlan {
            probes: due,
            overflow,
            ..
        } = plan_tick(&t, targets, demanded, Vec::new(), 120, now_secs());
        let urls: Vec<&str> = due.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://busy.example/a",
                "https://busy.example/c",
                "https://quiet.example/x"
            ]
        );
        assert_eq!(
            overflow,
            [(
                "https://busy.example/b".to_string(),
                RefreshReason::ListingStale
            )]
        );
    }

    /// The read of an origin's `/.well-known/x402` is a request to its host
    /// like any other: it takes one of the host's slots and one of the tick's,
    /// ahead of the probes, and a read that does not fit stays wanted
    /// (refutation of #122, P3-6).
    #[test]
    fn an_origin_read_takes_a_slot_of_its_host_and_of_the_tick() {
        let t = HealthTracker::new();
        let busy = vec![
            target("https://busy.example/a", get()),
            target("https://busy.example/b", get()),
            target("https://busy.example/c", get()),
        ];
        let plan = plan_tick(
            &t,
            busy.clone(),
            Vec::new(),
            vec!["https://busy.example".to_string()],
            120,
            now_secs(),
        );
        assert_eq!(plan.reads, ["https://busy.example"]);
        let urls: Vec<&str> = plan.probes.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://busy.example/a", "https://busy.example/b"],
            "the read takes one of the host's {MAX_PER_HOST_PER_TICK} slots"
        );

        // On the tick's budget too: one request left after the read.
        let plan = plan_tick(
            &t,
            busy.clone(),
            Vec::new(),
            vec!["https://elsewhere.example".to_string()],
            2,
            now_secs(),
        );
        assert_eq!(plan.reads, ["https://elsewhere.example"]);
        assert_eq!(plan.probes.len(), 1);

        // A host whose slots the reads already took gets no fourth one: the
        // read of another origin on it (another port) waits for a later tick.
        let origins: Vec<String> = ["", ":8443", ":8444", ":8445"]
            .iter()
            .map(|port| format!("https://busy.example{port}"))
            .collect();
        let plan = plan_tick(&t, busy, Vec::new(), origins, 120, now_secs());
        assert_eq!(plan.reads.len(), MAX_PER_HOST_PER_TICK);
        assert!(plan.probes.is_empty());
    }

    #[tokio::test]
    async fn demand_that_did_not_fit_goes_back_to_the_queue() {
        let q = crate::discovery_revalidation::RevalidationQueue::new();
        let url = "https://busy.example/b";
        let now = now_secs();
        assert!(q.request(url, RefreshReason::ListingStale, now).await);
        assert_eq!(q.take_batch(10, now).await.len(), 1);
        assert!(
            !q.request(url, RefreshReason::ListingStale, now).await,
            "inside its window a request is refused"
        );
        q.requeue(url, RefreshReason::ListingStale, now).await;
        let again = q.take_batch(10, now).await;
        assert_eq!(again, [(url.to_string(), RefreshReason::ListingStale)]);
    }

    #[test]
    fn the_extra_request_counts_against_the_per_host_cap() {
        let mut per_host = HashMap::new();
        let a = target("https://busy.example/a", ProbeRequest::Undeclared);
        let b = target("https://busy.example/b", ProbeRequest::Undeclared);
        let c = target("https://busy.example/c", get());
        let d = target("https://busy.example/d", post(Some(r#"{"q":1}"#)));
        assert!(
            admit(&mut per_host, &a),
            "two slots: the GET and its fallback"
        );
        assert!(!admit(&mut per_host, &b), "2 + 2 is over the cap of 3");
        assert!(
            !admit(&mut per_host, &d),
            "an example retry reserves two as well"
        );
        assert!(
            admit(&mut per_host, &c),
            "a GET-only probe fits the last slot"
        );
        assert_eq!(per_host["busy.example"], MAX_PER_HOST_PER_TICK);
        assert!(admit(
            &mut per_host,
            &target("https://quiet.example/x", post(None))
        ));
        let mut mcp = target("https://mcp.example/mcp", ProbeRequest::Undeclared);
        mcp.resource_type = "mcp".to_string();
        assert_eq!(
            mcp.slots(),
            MCP_HANDSHAKE_REQUESTS,
            "the MCP handshake is initialize, initialized and tools/list"
        );
        let mut crowded_mcp = target("https://quiet.example/mcp", ProbeRequest::Undeclared);
        crowded_mcp.resource_type = "mcp".to_string();
        assert!(
            !admit(&mut per_host, &crowded_mcp),
            "it does not fit a host that already spent a slot"
        );
        assert!(admit(&mut per_host, &mcp), "and it fits a fresh host whole");
    }

    /// The two listings of the 2026-10-04 report, through the production probe
    /// path: losbeto adds Solana to the Base recipient its catalog copy declares
    /// and is verified; Tavily pays another Base recipient and stays held.
    #[tokio::test]
    async fn an_extra_network_is_verified_and_a_swapped_recipient_stays_held() {
        let option = |network: &str, pay_to: &str| {
            json!({
                "scheme": "exact", "network": network, "payTo": pay_to,
                "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                "amount": "350000", "maxTimeoutSeconds": 300
            })
        };
        let losbeto = json!([
            option("eip155:8453", "0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d"),
            option(
                "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
                "GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE"
            ),
        ]);
        let tavily_live = json!([
            option("eip155:8453", "0x24B8FD1A73685B25a4c3bA03FAC4A2d733015C6F"),
            { "scheme": "agent-pay", "network": "aws:base",
              "payTo": "urn:x402:agent-pay:see-quote", "amount": "0" },
        ]);
        let (base, _seller) = serve(HashMap::from([
            ("/council-deep".to_string(), route(402, 405, &losbeto)),
            ("/held".to_string(), route(402, 405, &losbeto)),
            ("/search".to_string(), route(405, 402, &tavily_live)),
        ]))
        .await;
        let lo = Loopback::serving(&base);
        let registry = DiscoveryRegistry::new();
        let t = HealthTracker::new();
        let usdc = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
        let losbeto_target = |p: &str| ProbeTarget {
            pay_to: vec![DeclaredOffer::new(
                "exact",
                "eip155:8453",
                usdc,
                "0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d",
            )],
            ..target(&format!("https://api.losbeto.xyz{p}"), get())
        };
        let tavily = ProbeTarget {
            pay_to: vec![DeclaredOffer::new(
                "exact",
                "eip155:8453",
                usdc,
                "0xC5c967576a19Ed250030f8C15B6158968DD64643",
            )],
            ..target("https://x402.tavily.com/search", post(None))
        };

        probe_and_record(&lo, &registry, &t, losbeto_target("/council-deep")).await;
        let state = t
            .snapshot()
            .await
            .remove("https://api.losbeto.xyz/council-deep")
            .unwrap();
        assert_eq!(state.status, HealthStatus::Alive);
        assert_eq!(state.quarantine_reason, None);
        assert_eq!(state.verified_by, Some(VerifiedBy::X402Challenge));
        // The extra option is in the observation, never in the listing.
        let observed = registry
            .terms()
            .get("https://api.losbeto.xyz/council-deep")
            .await
            .expect("the challenge is recorded");
        assert_eq!(observed.accepts.len(), 2);

        // A listing a build without this rule held for drift recovers like any
        // drift hold: two clean challenges in a row, never one.
        let held = "https://api.losbeto.xyz/held";
        t.record_probe(
            held,
            ProbeClass::PayToDrift,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        probe_and_record(&lo, &registry, &t, losbeto_target("/held")).await;
        assert_eq!(status_of(&t, held).await, HealthStatus::Quarantined);
        probe_and_record(&lo, &registry, &t, losbeto_target("/held")).await;
        assert_eq!(status_of(&t, held).await, HealthStatus::Alive);

        probe_and_record(&lo, &registry, &t, tavily).await;
        let state = t
            .snapshot()
            .await
            .remove("https://x402.tavily.com/search")
            .unwrap();
        assert_eq!(state.status, HealthStatus::Quarantined);
        assert_eq!(state.quarantine_reason, Some(QuarantineReason::PayToDrift));
        assert_eq!(state.verified_by, None);
    }

    #[tokio::test]
    async fn an_origin_that_names_its_method_in_its_challenge_is_asked_that_way_next() {
        let accepts = accepts();
        let naming = |url: &str, method: &str| {
            header_of(&json!({
                "x402Version": 2,
                "resource": { "url": url, "method": method },
                "accepts": accepts
            }))
        };
        let path = |p: &str, get: u16, post: u16, challenge: String| {
            (
                p.to_string(),
                Route {
                    challenge: Some(challenge),
                    ..route(get, post, &accepts)
                },
            )
        };
        let mut hijacked = accepts.clone();
        hijacked[0]["payTo"] = json!("0x000000000000000000000000000000000000dEaD");
        let drifted = header_of(&json!({
            "x402Version": 2,
            "resource": { "url": "https://seller.example/drifted", "method": "POST" },
            "accepts": hijacked
        }));
        let (base, seller) = serve(HashMap::from([
            path(
                "/query",
                402,
                402,
                naming("https://seller.example/query", "POST"),
            ),
            path(
                "/elsewhere",
                402,
                402,
                naming("https://other.example/q", "POST"),
            ),
            path(
                "/put",
                402,
                402,
                naming("https://seller.example/put", "PUT"),
            ),
            path(
                "/forget",
                402,
                404,
                naming("https://seller.example/forget", "POST"),
            ),
            path("/drifted", 402, 402, drifted),
        ]))
        .await;
        let registry = DiscoveryRegistry::new();
        let t = HealthTracker::new();
        let lo = Loopback::serving(&base);
        // What the catalog declares for this listing, by the import rule itself.
        let (mut imported, _rejected) = crate::discovery_aggregator::convert_resources(
            vec![serde_json::from_value(tavily()).unwrap()],
            "coinbase",
        );
        let declared = declared_offers(&imported.remove(0).accepts);
        let undeclared = |p: &str| ProbeTarget {
            pay_to: declared.clone(),
            ..target(
                &format!("https://seller.example{p}"),
                ProbeRequest::Undeclared,
            )
        };
        let learned = |t: &HealthTracker, p: &str| {
            let url = format!("https://seller.example{p}");
            let records = t.records.try_read().unwrap();
            records[url.as_str()].learned_method.clone()
        };

        for p in ["/query", "/elsewhere", "/put", "/forget", "/drifted"] {
            probe_and_record(&lo, &registry, &t, undeclared(p)).await;
            assert_eq!(seller.methods(p), ["GET"], "{p}");
        }
        assert_eq!(learned(&t, "/query").as_deref(), Some("POST"));
        assert_eq!(
            learned(&t, "/elsewhere"),
            None,
            "another host names nothing for us"
        );
        assert_eq!(learned(&t, "/put"), None, "only a POST is learned");
        assert_eq!(
            learned(&t, "/drifted"),
            None,
            "a challenge that failed the drift check names nothing"
        );

        probe_and_record(&lo, &registry, &t, undeclared("/query")).await;
        assert_eq!(
            seller.methods("/query"),
            ["GET", "POST"],
            "its own challenge said POST"
        );
        probe_and_record(&lo, &registry, &t, undeclared("/elsewhere")).await;
        assert_eq!(seller.methods("/elsewhere"), ["GET", "GET"]);

        // The remembered POST stops answering and the GET still does: the
        // fallback answers, and what was learned is forgotten.
        probe_and_record(&lo, &registry, &t, undeclared("/forget")).await;
        assert_eq!(seller.methods("/forget"), ["GET", "POST", "GET"]);
        assert_eq!(learned(&t, "/forget"), None);
    }

    // ------------------------------------------------------------------------
    // The state machine
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn a_quarantine_built_by_get_is_reprobed_at_once_and_lifted_by_the_first_402() {
        let url = "https://seller.example/search";
        let post_target = target(url, post(None));
        let t = HealthTracker::new();
        // What the GET-only build left: three GET 404s, quarantined, and the
        // next probe an hour or more away.
        for _ in 0..3 {
            t.record_probe(url, ProbeClass::Fail, Some(404), 1, None)
                .await;
        }
        assert_eq!(status_of(&t, url).await, HealthStatus::Quarantined);
        let now = now_secs();
        assert!(
            tracker_due(&t, &post_target, now),
            "re-probed this cycle, not after the backoff"
        );
        // The same record under a listing that declares GET keeps its schedule:
        // that one was probed with the right request.
        assert!(!tracker_due(&t, &target(url, get()), now));

        t.record_probe(
            url,
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(
            status_of(&t, url).await,
            HealthStatus::Alive,
            "the first live challenge to the right request lifts what the wrong one built"
        );
        assert!(
            !tracker_due(&t, &post_target, now_secs()),
            "once probed right, it is back on its schedule"
        );
    }

    #[tokio::test]
    async fn a_get_405_or_404_without_a_declared_method_is_reprobed_once_for_the_fallback() {
        for (class, code) in [(ProbeClass::AuthGated, 405u16), (ProbeClass::Fail, 404)] {
            let url = "https://seller.example/lookup";
            let undeclared = target(url, ProbeRequest::Undeclared);
            let t = HealthTracker::new();
            t.record_probe(url, class, Some(code), 1, None).await;
            assert!(
                tracker_due(&t, &undeclared, now_secs()),
                "{code}: not after its schedule"
            );
            t.record_probe(url, class, Some(code), 1, Some(ProbeMethod::Get))
                .await;
            assert!(
                !tracker_due(&t, &undeclared, now_secs()),
                "{code}: a build with the fallback already tried it"
            );
        }
    }

    #[tokio::test]
    async fn mcp_endpoints_keep_their_handshake_and_their_schedule() {
        let url = "https://mcp.seller.example/mcp";
        let mut mcp = target(url, post(None));
        mcp.resource_type = "mcp".to_string();
        let t = HealthTracker::new();
        t.record_probe(url, ProbeClass::AuthGated, Some(405), 1, None)
            .await;
        assert!(!tracker_due(&t, &mcp, now_secs()));
        t.record_probe(url, ProbeClass::PayToDrift, Some(402), 1, None)
            .await;
        assert!(!tracker_due(&t, &mcp, now_secs()));
    }

    #[tokio::test]
    async fn evidence_about_another_request_does_not_count_toward_quarantine() {
        let url = "https://seller.example/search";
        let t = HealthTracker::new();
        t.record_probe(url, ProbeClass::Fail, Some(404), 1, None)
            .await;
        t.record_probe(url, ProbeClass::Fail, Some(404), 1, None)
            .await;
        // One POST failure is one failure of THIS request, not the third.
        t.record_probe(url, ProbeClass::Fail, Some(404), 1, Some(ProbeMethod::Post))
            .await;
        assert_ne!(status_of(&t, url).await, HealthStatus::Quarantined);
    }

    #[tokio::test]
    async fn a_drift_hold_is_never_lifted_by_a_single_402() {
        let url = "https://hijacked.example/pay";
        let post_target = target(url, post(None));

        // A hold this build set: its schedule stands, and a new request does
        // not shortcut its recovery.
        let t = HealthTracker::new();
        t.record_probe(
            url,
            ProbeClass::PayToDrift,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        assert_eq!(reason_of(&t, url).await, Some(QuarantineReason::PayToDrift));
        assert!(!tracker_due(&t, &post_target, now_secs()));
        t.record_probe(
            url,
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(
            status_of(&t, url).await,
            HealthStatus::Quarantined,
            "one clean challenge to another request does not lift it"
        );
        assert_eq!(reason_of(&t, url).await, Some(QuarantineReason::PayToDrift));
        t.record_probe(
            url,
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(
            status_of(&t, url).await,
            HealthStatus::Alive,
            "two do, as always"
        );
        assert_eq!(reason_of(&t, url).await, None);

        // A hold an older build set (no method, no reason): read by its
        // signature, looked at once now -- and still not lifted by one 402.
        let legacy = HealthTracker::new();
        legacy
            .record_probe(url, ProbeClass::PayToDrift, Some(402), 1, None)
            .await;
        legacy
            .records
            .write()
            .await
            .get_mut(url)
            .unwrap()
            .quarantine_reason = None;
        assert_eq!(
            reason_of(&legacy, url).await,
            Some(QuarantineReason::PayToDrift)
        );
        assert!(
            tracker_due(&legacy, &post_target, now_secs()),
            "looked at once"
        );
        legacy
            .record_probe(
                url,
                ProbeClass::Alive,
                Some(402),
                1,
                Some(ProbeMethod::Post),
            )
            .await;
        assert_eq!(status_of(&legacy, url).await, HealthStatus::Quarantined);
        assert!(
            !tracker_due(&legacy, &post_target, now_secs()),
            "and only once"
        );
    }

    #[tokio::test]
    async fn a_drift_hold_the_per_network_rule_never_judged_is_looked_at_once() {
        // A listing a build before the per-network rule held because its
        // challenge added a network: probed again straight away instead of in
        // 72 hours, still lifted only by two clean challenges.
        let url = "https://api.losbeto.xyz/stock-quote";
        let get_target = target(url, get());
        let t = HealthTracker::new();
        t.record_probe(
            url,
            ProbeClass::PayToDrift,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        assert!(
            !tracker_due(&t, &get_target, now_secs()),
            "a hold this rule set keeps its schedule"
        );
        // What the previous build left in the overlay: the same hold, no rule.
        t.records.write().await.get_mut(url).unwrap().drift_rule = None;
        assert!(tracker_due(&t, &get_target, now_secs()), "looked at once");
        t.record_probe(url, ProbeClass::Alive, Some(402), 1, Some(ProbeMethod::Get))
            .await;
        assert_eq!(
            status_of(&t, url).await,
            HealthStatus::Quarantined,
            "one clean challenge lifts nothing"
        );
        assert!(
            !tracker_due(&t, &get_target, now_secs()),
            "and only once: the second challenge waits its hour"
        );

        // An overlay written before the field existed reads as that hold.
        let old = r#"{"https://x.example/a":{"status":"quarantined","http_status":402,
            "consecutive_ok":0,"consecutive_fail":3,"next_probe_at":0,
            "quarantine_reason":"pay_to_drift","probe_method":"GET"}}"#;
        let parsed = parse_overlay(old.as_bytes()).unwrap();
        assert_eq!(parsed["https://x.example/a"].drift_rule, None);
        assert!(parsed["https://x.example/a"].held_for_drift());
    }

    #[tokio::test]
    async fn a_drift_hold_is_not_lifted_by_an_answer_that_is_not_a_challenge() {
        for (class, code) in [
            (ProbeClass::AuthGated, Some(401)),
            (ProbeClass::Degraded, Some(400)),
            (ProbeClass::Unprobeable, None),
        ] {
            let url = "https://hijacked.example/pay";
            let t = HealthTracker::new();
            t.record_probe(
                url,
                ProbeClass::PayToDrift,
                Some(402),
                1,
                Some(ProbeMethod::Post),
            )
            .await;
            t.record_probe(
                url,
                ProbeClass::Alive,
                Some(402),
                1,
                Some(ProbeMethod::Post),
            )
            .await;
            t.record_probe(url, class, code, 1, Some(ProbeMethod::Post))
                .await;
            assert_eq!(
                status_of(&t, url).await,
                HealthStatus::Quarantined,
                "{class:?}"
            );
            assert_eq!(
                reason_of(&t, url).await,
                Some(QuarantineReason::PayToDrift),
                "{class:?}"
            );
            // And it reset the clean streak: one more challenge is not two.
            t.record_probe(
                url,
                ProbeClass::Alive,
                Some(402),
                1,
                Some(ProbeMethod::Post),
            )
            .await;
            assert_eq!(
                status_of(&t, url).await,
                HealthStatus::Quarantined,
                "{class:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_legacy_drift_hold_stays_a_drift_hold_through_a_failure() {
        // Read off its signature on the first probe by this build, and KEPT:
        // once its last status code is a 404, the signature would say "fail
        // streak", and a change of request would lift it with one 402.
        let url = "https://hijacked.example/pay";
        let old: HashMap<String, HealthRecord> = serde_json::from_value(json!({
            "https://hijacked.example/pay": { "status": "quarantined", "http_status": 402 }
        }))
        .unwrap();
        let t = HealthTracker::new();
        *t.records.write().await = old;
        t.record_probe(url, ProbeClass::Fail, Some(404), 1, Some(ProbeMethod::Get))
            .await;
        assert_eq!(reason_of(&t, url).await, Some(QuarantineReason::PayToDrift));
        t.record_probe(
            url,
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Post),
        )
        .await;
        assert_eq!(
            status_of(&t, url).await,
            HealthStatus::Quarantined,
            "a new request does not lift a drift hold"
        );
    }

    #[tokio::test]
    async fn the_quarantine_reason_is_kept_and_published() {
        let url = "https://seller.example/x";
        let t = HealthTracker::new();
        for _ in 0..3 {
            t.record_probe(url, ProbeClass::Fail, Some(404), 1, Some(ProbeMethod::Get))
                .await;
        }
        let json = serde_json::to_value(&t.snapshot().await[url]).unwrap();
        assert_eq!(json["quarantineReason"], "fail_streak");
        // One clean challenge into the recovery: still a fail streak, not a
        // drift -- the reason is kept, not guessed from the last status code.
        t.record_probe(url, ProbeClass::Alive, Some(402), 1, Some(ProbeMethod::Get))
            .await;
        assert_eq!(reason_of(&t, url).await, Some(QuarantineReason::FailStreak));
        t.record_probe(
            url,
            ProbeClass::PayToDrift,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        assert_eq!(reason_of(&t, url).await, Some(QuarantineReason::PayToDrift));
        for _ in 0..2 {
            t.record_probe(url, ProbeClass::Alive, Some(402), 1, Some(ProbeMethod::Get))
                .await;
        }
        let json = serde_json::to_value(&t.snapshot().await[url]).unwrap();
        assert_eq!(json["status"], "alive");
        assert!(
            json.get("quarantineReason").is_none(),
            "only while quarantined"
        );

        // A record from before the reason existed, as the overlay holds it.
        let old: HashMap<String, HealthRecord> = serde_json::from_value(json!({
            "https://a.example/x": { "status": "quarantined", "http_status": 402 },
            "https://b.example/x": { "status": "quarantined", "http_status": 404 },
            "https://c.example/x": {
                "status": "quarantined", "http_status": 402, "consecutive_ok": 1
            }
        }))
        .unwrap();
        let t = HealthTracker::new();
        *t.records.write().await = old;
        assert_eq!(
            reason_of(&t, "https://a.example/x").await,
            Some(QuarantineReason::PayToDrift)
        );
        assert_eq!(
            reason_of(&t, "https://b.example/x").await,
            Some(QuarantineReason::FailStreak)
        );
        assert_eq!(
            reason_of(&t, "https://c.example/x").await,
            Some(QuarantineReason::FailStreak),
            "one clean challenge into a recovery is not a drift"
        );
        // Its first probe by this build keeps the reason the signature gave it,
        // even when that probe's 402 would read as a drift on its own.
        t.record_probe(
            "https://b.example/x",
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        assert_eq!(
            reason_of(&t, "https://b.example/x").await,
            Some(QuarantineReason::FailStreak)
        );
    }

    #[test]
    fn the_drift_check_ignores_a_quote_reference_and_nothing_else() {
        let listing = tavily();
        // What the catalog keeps from this listing, by the import rule itself:
        // the agent-pay option is dropped, so its quote reference is never a
        // declared recipient.
        let (mut imported, _rejected) = crate::discovery_aggregator::convert_resources(
            vec![serde_json::from_value(listing.clone()).unwrap()],
            "coinbase",
        );
        let declared = declared_offers(&imported.remove(0).accepts);
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0].network.as_deref(), Some("eip155:8453"));
        assert_eq!(
            declared[0].pay_to,
            "0xfe2d09ca270818e9736207ee27f0fa464a67ac66"
        );

        let live = pay_to_from_402(None, Some(&challenge_for(&listing["accepts"])));
        assert!(live.readable);
        assert_eq!(
            live.pay_to,
            ["0xfe2d09ca270818e9736207ee27f0fa464a67ac66"],
            "urn:x402:agent-pay:see-quote is not a recipient"
        );
        assert!(
            !pay_to_drifted(&declared, &live),
            "the seller's own challenge"
        );

        let with = |slot: usize, pay_to: &str| {
            let mut a = listing["accepts"].clone();
            a[slot]["payTo"] = json!(pay_to);
            pay_to_from_402(None, Some(&challenge_for(&a)))
        };
        // Another URN, in any case, is still not a recipient.
        assert!(!pay_to_drifted(
            &declared,
            &with(1, "URN:x402:agent-pay:other")
        ));
        // The declared address in another spelling is the declared address.
        assert!(!pay_to_drifted(
            &declared,
            &with(0, "0xFE2D09CA270818E9736207EE27F0FA464A67AC66")
        ));
        assert!(pay_to_drifted(
            &declared,
            &with(0, " 0XFE2D09CA270818E9736207EE27F0FA464A67AC66 ")
        ));
        // Fails closed: anything else counts, in either slot -- including
        // spellings and chains this build cannot parse.
        for slot in [0, 1] {
            for swapped in [
                "0x000000000000000000000000000000000000dEaD",
                "0X000000000000000000000000000000000000DEAD",
                "attacker-account",
                "cosmos1qypqxpq9qcrsszg2pvxq6rs0zqg3yyc5lzv7xu",
                "eip155:8453:0x000000000000000000000000000000000000dEaD",
            ] {
                assert!(
                    pay_to_drifted(&declared, &with(slot, swapped)),
                    "slot {slot}: {swapped}"
                );
            }
        }
        // A payTo that is not a string is no recipient we can name: it counts.
        let mut odd = listing["accepts"].clone();
        odd[1]["payTo"] = json!({ "to": "0x000000000000000000000000000000000000dEaD" });
        let live = pay_to_from_402(None, Some(&challenge_for(&odd)));
        assert!(pay_to_drifted(&declared, &live), "fails closed");
        odd[1]["payTo"] = Value::Null;
        let live = pay_to_from_402(None, Some(&challenge_for(&odd)));
        assert!(
            !pay_to_drifted(&declared, &live),
            "a null one is nothing at all"
        );
    }

    #[tokio::test]
    async fn the_observation_records_the_request_that_drew_it() {
        let registry = DiscoveryRegistry::new();
        let overlay = registry.terms();
        let url = url::Url::parse("https://x402.tavily.com/search").unwrap();
        let live = pay_to_from_402(None, Some(&challenge_for(&accepts())));
        record_observation(
            &registry,
            &overlay,
            &url,
            "http",
            ProbeMethod::Post,
            Some(402),
            live,
        )
        .await;
        let observed = overlay.get(url.as_str()).await.unwrap();
        assert_eq!(observed.context.method, "POST");
        assert_eq!(
            observed.accepts[0].amount.to_string(),
            "10000",
            "and the price it read"
        );
    }

    #[tokio::test]
    async fn the_uptime_attested_is_the_uptime_listed() {
        let t = HealthTracker::new();
        let url = "https://seller.example/x";
        assert!(t.snapshot().await.is_empty());
        t.record_probe(url, ProbeClass::Alive, Some(402), 1, Some(ProbeMethod::Get))
            .await;
        t.record_probe(url, ProbeClass::Fail, Some(500), 1, Some(ProbeMethod::Get))
            .await;
        t.record_probe(
            url,
            ProbeClass::AuthGated,
            Some(401),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        let state = t.snapshot().await.remove(url).unwrap();
        assert_eq!(state.probe_count, Some(3));
        assert_eq!(state.uptime_bps, Some(6666));
        assert_eq!(
            t.uptime(url).await,
            Some((6666, 3, 2)),
            "the attestation's number"
        );
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["uptimeBps"], 6666);
        assert_eq!(json["probeCount"], 3);
        assert_eq!(json["probeMethod"], "GET");
        // A record that predates all of this serializes exactly as before.
        let legacy = HealthTracker::new();
        legacy
            .record_probe(url, ProbeClass::Alive, Some(402), 1, None)
            .await;
        let json = serde_json::to_value(legacy.snapshot().await.remove(url).unwrap()).unwrap();
        assert!(json.get("probeMethod").is_none());
        assert!(json.get("quarantineReason").is_none());
    }

    // ------------------------------------------------------------------------
    // End to end
    // ------------------------------------------------------------------------

    /// The listings the router report found live but hidden or mislabelled,
    /// plus the first-party family measured the same day, end to end: the
    /// catalog import, `probe_targets`, the record the GET-only build left,
    /// one `probe_and_record`, and what the listing shows after it.
    #[tokio::test]
    async fn the_reported_listings_are_found_with_the_request_they_declare() {
        let file: Value = serde_json::from_str(REPORT_CASES).unwrap();
        let cases = file["cases"].as_array().unwrap();
        let registry = DiscoveryRegistry::new();
        let mut routes = HashMap::new();
        let mut resources = Vec::new();
        for case in cases {
            let listing = match case["capturedIn"].as_str() {
                Some(_) => captured(case["resource"].as_str().unwrap()),
                None => case["listing"].clone(),
            };
            let (mut imported, _) = crate::discovery_aggregator::convert_resources(
                vec![serde_json::from_value(listing.clone()).unwrap()],
                "coinbase",
            );
            let resource = imported.remove(0);
            routes.insert(
                resource.url.path().to_string(),
                route(
                    case["seller"]["GET"].as_u64().unwrap() as u16,
                    case["seller"]["POST"].as_u64().unwrap() as u16,
                    &listing["accepts"],
                ),
            );
            resources.push(resource.url.to_string());
            registry.register(resource).await.unwrap();
        }
        let (base, seller) = serve(routes).await;
        let lo = Loopback::serving(&base);
        let targets = registry.probe_targets().await;
        assert_eq!(targets.len(), cases.len());

        for (case, resource) in cases.iter().zip(&resources) {
            let name = case["name"].as_str().unwrap();
            let target = targets
                .iter()
                .find(|t| t.url.as_str() == resource)
                .unwrap()
                .clone();
            let url = target.url.to_string();

            // What the GET-only build left behind.
            let t = HealthTracker::new();
            match case["reported"].as_str().unwrap() {
                "quarantined" => {
                    for _ in 0..3 {
                        t.record_probe(&url, ProbeClass::Fail, Some(404), 1, None)
                            .await;
                    }
                }
                "auth_gated" => {
                    t.record_probe(&url, ProbeClass::AuthGated, Some(405), 1, None)
                        .await;
                }
                other => panic!("{name}: unexpected label {other}"),
            }

            let due_now = tracker_due(&t, &target, now_secs());
            probe_and_record(&lo, &registry, &t, target.clone()).await;
            let state = t.snapshot().await.remove(&url).unwrap();
            let expect = &case["expect"];
            assert_eq!(
                state.probe_method.as_deref(),
                expect["method"].as_str(),
                "{name}: answered by"
            );
            assert_eq!(state.http_status, Some(402), "{name}");
            let visible = state.status != HealthStatus::Quarantined;
            let expect_visible = expect["visibleAfterOneProbe"].as_bool().unwrap();
            assert_eq!(due_now, expect_visible, "{name}: re-probed this cycle");
            assert_eq!(visible, expect_visible, "{name}: visible after one probe");
            assert_eq!(
                is_verified_alive(
                    &state,
                    &target.request,
                    false,
                    None,
                    now_secs(),
                    crate::discovery_terms::freshness_window_secs()
                ),
                expect_visible,
                "{name}: and exposed, by the rule every public surface applies"
            );
            if visible {
                assert_eq!(state.status, HealthStatus::Alive, "{name}: same vocabulary");
            } else {
                assert_eq!(
                    state.quarantine_reason,
                    Some(QuarantineReason::FailStreak),
                    "{name}: and it says why"
                );
            }
            assert!(
                !tracker_due(&t, &target, now_secs()),
                "{name}: back on its schedule after one probe"
            );
            let observed = registry.terms().get(&url).await.unwrap();
            assert_eq!(
                Some(observed.context.method.as_str()),
                expect["method"].as_str(),
                "{name}: the price says which request it answers"
            );
        }
        // Tavily got `{}` and answered: its example never travelled.
        let tavily = seller.seen("/search");
        assert!(tavily
            .iter()
            .all(|s| s.body.is_empty() || s.body == EMPTY_JSON_BODY));
        // The one that declares nothing: GET, then the one fallback POST.
        assert_eq!(seller.methods("/api/phone-lookup"), ["GET", "POST"]);
        assert_eq!(
            seller.methods("/payments/access/alpha-test"),
            ["GET", "POST"]
        );
    }

    // ------------------------------------------------------------------------
    // Exposure: only what is verified alive leaves the registry
    // ------------------------------------------------------------------------

    /// A listing of `path` on `seller.example` paying Tavily's options,
    /// declaring `method` when given, imported the way the aggregator does.
    fn listing_of(path: &str, method: Option<&str>) -> crate::types_v2::DiscoveryResource {
        let mut listing = json!({
            "resource": format!("https://seller.example{path}"),
            "type": "http",
            "x402Version": 2,
            "description": "exposure fixture",
            "accepts": accepts(),
        });
        if let Some(m) = method {
            listing["extensions"] =
                json!({ "bazaar": { "info": { "input": { "type": "http", "method": m } } } });
        }
        let (mut imported, _) = crate::discovery_aggregator::convert_resources(
            vec![serde_json::from_value(listing).unwrap()],
            "coinbase",
        );
        imported.remove(0)
    }

    /// Every exposed URL, by walking the default listing page by page, as a
    /// consumer does (Emporium's `bazar.rs` walks it by offset).
    async fn walk(registry: &DiscoveryRegistry) -> Vec<String> {
        let mut urls = Vec::new();
        loop {
            let page = registry.list(2, urls.len() as u32, None).await;
            if page.items.is_empty() {
                break;
            }
            urls.extend(page.items.into_iter().map(|r| r.url.to_string()));
        }
        urls.sort();
        urls
    }

    /// The owner's rule, end to end through real probes of a local seller: a
    /// listing is exposed only once a probe with the request it declares has
    /// read a valid challenge in a 402. Auth-gated, degraded, quarantined, an
    /// unreadable 402, a GET answer to a POST listing, and never probed: none
    /// of those reach the listing, the stats or a full walk, and the stats
    /// count exactly what the walk returns.
    #[tokio::test]
    async fn only_a_verified_challenge_exposes_a_listing_anywhere() {
        let a = accepts();
        let (base, _seller) = serve(HashMap::from([
            ("/get-alive".to_string(), route(402, 405, &a)),
            ("/post-alive".to_string(), route(405, 402, &a)),
            ("/auth".to_string(), route(401, 401, &a)),
            ("/degraded".to_string(), route(200, 200, &a)),
            ("/dead".to_string(), route(404, 404, &a)),
            (
                "/garbage".to_string(),
                Route {
                    challenge: None,
                    ..route(402, 402, &a)
                },
            ),
            ("/get-only-alive".to_string(), route(402, 404, &a)),
        ]))
        .await;
        let registry = DiscoveryRegistry::new();
        for (path, method) in [
            ("/get-alive", None),
            ("/post-alive", Some("POST")),
            ("/auth", Some("GET")),
            ("/degraded", Some("GET")),
            ("/dead", Some("GET")),
            ("/garbage", Some("GET")),
            ("/get-only-alive", Some("POST")),
            ("/never-probed", Some("GET")),
        ] {
            registry.register(listing_of(path, method)).await.unwrap();
        }
        assert!(walk(&registry).await.is_empty(), "nothing before a probe");

        let lo = Loopback::serving(&base);
        let health = registry.health();
        for t in registry.probe_targets().await {
            let rounds = if t.url.path() == "/dead" { 3 } else { 1 };
            if t.url.path() == "/never-probed" {
                continue;
            }
            for _ in 0..rounds {
                probe_and_record(&lo, &registry, &health, t.clone()).await;
            }
        }
        // A POST listing a GET found alive -- what the GET-only build left --
        // is not verified by that answer, however clean the challenge.
        let get_only = "https://seller.example/get-only-alive";
        health.mark_verified(get_only, ProbeMethod::Get).await;

        let states = health.snapshot().await;
        let status = |p: &str| states[&format!("https://seller.example{p}")].status;
        assert_eq!(status("/auth"), HealthStatus::AuthGated);
        assert_eq!(status("/degraded"), HealthStatus::Degraded);
        assert_eq!(status("/dead"), HealthStatus::Quarantined);
        assert_eq!(
            status("/garbage"),
            HealthStatus::Alive,
            "alive by the old rule"
        );
        assert_eq!(status("/get-only-alive"), HealthStatus::Alive);

        let exposed = vec![
            "https://seller.example/get-alive".to_string(),
            "https://seller.example/post-alive".to_string(),
        ];
        assert_eq!(walk(&registry).await, exposed);
        let stats = registry.stats().await;
        assert_eq!(stats["verifiedAlive"], 2);
        assert_eq!(stats["visible"], 2);
        assert_eq!(stats["total"], 2, "no public count of the rest");
        assert_eq!(stats["byHealth"], json!({ "alive": 2 }));
        // No parameter widens it.
        for health_filter in ["any", "quarantined", "auth_gated", "degraded", "unknown"] {
            let filters = crate::types_v2::DiscoveryFilters {
                health: Some(health_filter.to_string()),
                ..Default::default()
            };
            let page = registry.list(100, 0, Some(filters)).await;
            assert!(
                page.items
                    .iter()
                    .all(|r| exposed.contains(&r.url.to_string())),
                "health={health_filter}"
            );
        }
        // The rest is held, probed, and readable by the admin route only.
        let pending = registry.list_pending(100, 0).await;
        assert_eq!(pending.pagination.total, 6);
        assert!(pending
            .items
            .iter()
            .all(|r| !exposed.contains(&r.url.to_string())));
        let mut exposed_set: Vec<String> = registry.exposed_urls().await.into_iter().collect();
        exposed_set.sort();
        assert_eq!(exposed_set, exposed);
    }

    /// A listing appears on the first probe that verifies it, and leaves on the
    /// first that does not: verified alive is about the LAST probe.
    #[tokio::test]
    async fn a_listing_is_exposed_by_its_last_probe_not_its_best() {
        let a = accepts();
        let (base, _seller) =
            serve(HashMap::from([("/flaky".to_string(), route(405, 402, &a))])).await;
        let registry = DiscoveryRegistry::new();
        registry
            .register(listing_of("/flaky", Some("POST")))
            .await
            .unwrap();
        let target = registry.probe_targets().await.remove(0);
        let health = registry.health();
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);

        probe_and_record(
            &Loopback::serving(&base),
            &registry,
            &health,
            target.clone(),
        )
        .await;
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 1);
        let state = health.snapshot().await.remove(target.url.as_str()).unwrap();
        assert!(state.verified_at.is_some());
        assert_eq!(
            serde_json::to_value(&state).unwrap()["verifiedAt"],
            json!(state.verified_at.unwrap())
        );

        // Same seller, now answering a 402 with no challenge in it.
        let (garbage, _s) = serve(HashMap::from([(
            "/flaky".to_string(),
            Route {
                challenge: None,
                ..route(405, 402, &a)
            },
        )]))
        .await;
        probe_and_record(
            &Loopback::serving(&garbage),
            &registry,
            &health,
            target.clone(),
        )
        .await;
        let state = health.snapshot().await.remove(target.url.as_str()).unwrap();
        assert_eq!(state.status, HealthStatus::Alive);
        assert_eq!(
            state.verified_at, None,
            "cleared by a probe that read nothing"
        );
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
    }

    /// A transport that answers every request with the same 402, carrying
    /// `challenge` in its header, as the connector hands a response over after
    /// following `redirect` (when set).
    struct Answers {
        challenge: String,
        redirect: Option<crate::discovery_security::FollowedRedirect>,
    }

    #[async_trait::async_trait]
    impl ProbeTransport for Answers {
        async fn send(
            &self,
            _url: &url::Url,
            _method: ProbeMethod,
            _body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let mut response = axum::http::Response::builder()
                .status(402)
                .header("payment-required", self.challenge.as_str())
                .body("{}")
                .unwrap();
            if let Some(redirect) = &self.redirect {
                response.extensions_mut().insert(redirect.clone());
            }
            Ok(reqwest::Response::from(response))
        }

        async fn send_mcp(
            &self,
            _url: &url::Url,
            _body: &str,
            _session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no MCP here".to_string()))
        }
    }

    /// A 402 verifies a listing only as the listing's own answer to the
    /// request it declares, and only when it offers a payment: not one another
    /// host gave after a redirect, not one a 301/302/303 reached by turning the
    /// POST into a GET, and not a challenge with no option we can read --
    /// whatever its status says.
    #[tokio::test]
    async fn a_402_verifies_only_the_listings_own_answer_offering_a_payment() {
        use crate::discovery_security::FollowedRedirect;
        let followed = |host: &str, method_kept: bool| {
            Some(FollowedRedirect {
                host: Some(host.to_string()),
                method_kept,
            })
        };
        let a = accepts();
        // The listing's own recipient, so the drift check passes: only the
        // options are missing.
        let unreadable_options = json!([{ "payTo": a[0]["payTo"] }]);
        let cases = [
            ("as sent", challenge_for(&a), None, true),
            (
                "same host, same method",
                challenge_for(&a),
                followed("seller.example", true),
                true,
            ),
            (
                "another host",
                challenge_for(&a),
                followed("elsewhere.example", true),
                false,
            ),
            (
                "the POST became a GET",
                challenge_for(&a),
                followed("seller.example", false),
                false,
            ),
            ("no option", challenge_for(&json!([])), None, false),
            ("only junk", challenge_for(&json!(["junk"])), None, false),
            (
                "no option we can read",
                challenge_for(&unreadable_options),
                None,
                false,
            ),
        ];
        for (name, challenge, redirect, verified) in cases {
            let registry = DiscoveryRegistry::new();
            registry
                .register(listing_of("/r", Some("POST")))
                .await
                .unwrap();
            let target = registry.probe_targets().await.remove(0);
            let health = registry.health();
            let transport = Answers {
                challenge,
                redirect,
            };
            probe_and_record(&transport, &registry, &health, target.clone()).await;
            let state = health.snapshot().await.remove(target.url.as_str()).unwrap();
            let expected_status =
                if ["no option", "only junk", "no option we can read"].contains(&name) {
                    HealthStatus::Quarantined
                } else {
                    HealthStatus::Alive
                };
            assert_eq!(state.status, expected_status, "{name}");
            assert_eq!(state.verified_by.is_some(), verified, "{name}");
            assert_eq!(
                registry.list(10, 0, None).await.pagination.total,
                u32::from(verified),
                "{name}"
            );
        }
    }

    /// What a challenge has to hold to be read at all, and to verify: a list
    /// with no option in it is not a challenge, and one whose options none
    /// normalize is read -- its recipients still face the drift check -- but
    /// offers nothing to pay.
    #[test]
    fn a_challenge_offers_a_payment_only_with_an_option_we_read() {
        for body in [
            r#"{"x402Version":2,"accepts":[]}"#,
            r#"{"accepts":["junk"]}"#,
            r#"{"paymentRequirements":[1,null,"x"]}"#,
        ] {
            let live = pay_to_from_402(Some(body), None);
            assert!(!live.readable, "{body}");
            assert!(!live.offers_payment(), "{body}");
        }
        let live = pay_to_from_402(Some(r#"{"accepts":[{"payTo":"0xAAAA"}]}"#), None);
        assert!(
            live.readable,
            "a recipient is still read for the drift check"
        );
        assert_eq!(live.pay_to, vec!["0xaaaa".to_string()]);
        assert!(!live.offers_payment());
        let live = pay_to_from_402(Some(r#"{"payTo":"0xBBBB"}"#), None);
        assert!(live.readable);
        assert!(!live.offers_payment());
        assert!(pay_to_from_402(None, Some(&challenge_for(&accepts()))).offers_payment());
    }

    /// An unreadable header holds the probe even when the body is payable.
    /// A readable header still wins over a body offering no usable option.
    #[test]
    fn a_readable_offer_wins_over_one_that_offers_nothing() {
        let a = accepts();
        let unreadable =
            header_of(&json!({ "x402Version": 3, "accepts": [{ "payTo": a[0]["payTo"] }] }));
        let body = json!({ "x402Version": 2, "accepts": a }).to_string();
        let live = pay_to_from_402(Some(&body), Some(&unreadable));
        assert!(live.untrusted_header);
        assert!(!live.offers_payment());
        assert_eq!(compare_recipients(&[], &live), Recipients::Drifted);
        let live = pay_to_from_402(
            Some(r#"{"accepts":[{"payTo":"0xAAAA"}]}"#),
            Some(&challenge_for(&a)),
        );
        assert!(live.offers_payment());
        assert_eq!(live.transport, Some(TermsTransport::Header));
    }

    /// The fallback's extra request replaces the first answer only with the
    /// listing's own 402: a POST that a redirect took to another host leaves
    /// the GET's 405 standing, while the same POST answered on the listing's
    /// host replaces it.
    #[tokio::test]
    async fn the_fallback_answer_counts_only_as_the_listings_own() {
        struct Fallback {
            challenge: String,
            redirect: Option<crate::discovery_security::FollowedRedirect>,
        }

        #[async_trait::async_trait]
        impl ProbeTransport for Fallback {
            async fn send(
                &self,
                _url: &url::Url,
                method: ProbeMethod,
                _body: Option<&str>,
            ) -> Result<reqwest::Response, SecurityReject> {
                let mut response = if method == ProbeMethod::Get {
                    axum::http::Response::builder()
                        .status(405)
                        .body(String::new())
                        .unwrap()
                } else {
                    axum::http::Response::builder()
                        .status(402)
                        .header("payment-required", self.challenge.as_str())
                        .body("{}".to_string())
                        .unwrap()
                };
                if method != ProbeMethod::Get {
                    if let Some(redirect) = &self.redirect {
                        response.extensions_mut().insert(redirect.clone());
                    }
                }
                Ok(reqwest::Response::from(response))
            }

            async fn send_mcp(
                &self,
                _url: &url::Url,
                _body: &str,
                _session: Option<&str>,
            ) -> Result<reqwest::Response, SecurityReject> {
                Err(SecurityReject::Http("no MCP here".to_string()))
            }
        }

        let elsewhere = crate::discovery_security::FollowedRedirect {
            host: Some("elsewhere.example".to_string()),
            method_kept: true,
        };
        let a = accepts();
        let payable = challenge_for(&a);
        // Read, recipient and all, but with no option to pay.
        let unpayable = challenge_for(&json!([{ "payTo": a[0]["payTo"] }]));
        for (name, challenge, redirect, status, verified) in [
            (
                "another host",
                payable.clone(),
                Some(elsewhere),
                HealthStatus::AuthGated,
                false,
            ),
            (
                "nothing to pay",
                unpayable,
                None,
                HealthStatus::AuthGated,
                false,
            ),
            ("its own 402", payable, None, HealthStatus::Alive, true),
        ] {
            let registry = DiscoveryRegistry::new();
            registry.register(listing_of("/r", None)).await.unwrap();
            let target = registry.probe_targets().await.remove(0);
            let health = registry.health();
            let transport = Fallback {
                challenge,
                redirect,
            };
            probe_and_record(&transport, &registry, &health, target.clone()).await;
            let state = health.snapshot().await.remove(target.url.as_str()).unwrap();
            assert_eq!(state.status, status, "{name}");
            assert_eq!(state.verified_by.is_some(), verified, "{name}");
        }
    }

    /// A record from before `verifiedAt` existed is exposed on its probe's
    /// reading of the terms only when that reading offered something to pay.
    #[tokio::test]
    async fn a_legacy_record_needs_a_reading_with_something_to_pay() {
        for (name, payable, shown) in [("nothing to pay", false, 0), ("an offer", true, 1)] {
            let registry = DiscoveryRegistry::new();
            let r = listing_of("/legacy", Some("GET"));
            let url = r.url.to_string();
            let offer = r.accepts.clone();
            registry.register(r).await.unwrap();
            let health = registry.health();
            health
                .record_probe(&url, ProbeClass::Alive, Some(402), 1, None)
                .await;
            let checked = health.snapshot().await[&url].last_checked.unwrap();
            let reading = ObservedTerms {
                accepts: if payable { offer } else { Vec::new() },
                observed_at: checked,
                context: ObservationContext::anonymous_get("http"),
                phase: ObservationPhase::Verification,
                provenance: TermsProvenance::OriginResponse,
                transport: TermsTransport::Header,
                x402_version: Some(2),
                http_status: Some(402),
                content_hash: None,
                conflict: None,
                rejected: BTreeMap::new(),
                truncated: false,
            };
            registry.terms().record(&url, reading).await;
            assert_eq!(
                registry.list(10, 0, None).await.pagination.total,
                shown,
                "{name}"
            );
        }
    }

    /// The MCP handshake verifies an endpoint only on its own answers: an
    /// `initialize` or a `tools/list` answered by another host, or reached by
    /// turning the POST into a GET, verifies nothing.
    #[tokio::test]
    async fn an_mcp_handshake_verifies_only_the_endpoints_own_answers() {
        use crate::discovery_security::FollowedRedirect;

        struct Handshake {
            initialize: Option<FollowedRedirect>,
            tools_list: Option<FollowedRedirect>,
        }

        #[async_trait::async_trait]
        impl ProbeTransport for Handshake {
            async fn send(
                &self,
                _url: &url::Url,
                _method: ProbeMethod,
                _body: Option<&str>,
            ) -> Result<reqwest::Response, SecurityReject> {
                Err(SecurityReject::Http("no HTTP probe here".to_string()))
            }

            async fn send_mcp(
                &self,
                _url: &url::Url,
                body: &str,
                _session: Option<&str>,
            ) -> Result<reqwest::Response, SecurityReject> {
                let (text, redirect) = if body == MCP_TOOLS_LIST {
                    (
                        r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"search"}]}}"#,
                        self.tools_list.clone(),
                    )
                } else if body == MCP_INITIALIZE {
                    (
                        r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#,
                        self.initialize.clone(),
                    )
                } else {
                    ("", None)
                };
                let mut response = axum::http::Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(text)
                    .unwrap();
                if let Some(redirect) = redirect {
                    response.extensions_mut().insert(redirect);
                }
                Ok(reqwest::Response::from(response))
            }
        }

        let url = "https://mcp.seller.example/mcp";
        let followed = |host: &str, method_kept: bool| {
            Some(FollowedRedirect {
                host: Some(host.to_string()),
                method_kept,
            })
        };
        let cases = [
            ("as sent", None, None, true),
            (
                "same host, same method",
                followed("mcp.seller.example", true),
                None,
                true,
            ),
            (
                "initialize from another host",
                followed("elsewhere.example", true),
                None,
                false,
            ),
            (
                "tools/list from another host",
                None,
                followed("elsewhere.example", true),
                false,
            ),
            (
                "initialize as a GET",
                followed("mcp.seller.example", false),
                None,
                false,
            ),
        ];
        for (name, initialize, tools_list, verified) in cases {
            let registry = DiscoveryRegistry::new();
            let health = registry.health();
            let target = ProbeTarget {
                url: url::Url::parse(url).unwrap(),
                resource_type: "mcp".to_string(),
                pay_to: vec![],
                request: ProbeRequest::Undeclared,
            };
            let transport = Handshake {
                initialize,
                tools_list,
            };
            probe_and_record(&transport, &registry, &health, target).await;
            let state = health.snapshot().await.remove(url).unwrap();
            assert_eq!(
                state.verified_by == Some(VerifiedBy::McpHandshake),
                verified,
                "{name}"
            );
        }
    }

    #[test]
    fn verified_alive_is_the_declared_request_inside_the_window() {
        let now = 10_000_000;
        let window = 600;
        let state = |status, verified_at: Option<u64>, method: Option<&str>| HealthState {
            status,
            last_checked: Some(now),
            http_status: Some(402),
            latency_ms: None,
            uptime_bps: None,
            probe_count: None,
            probe_method: method.map(str::to_string),
            quarantine_reason: None,
            verified_at,
            verified_by: verified_at.map(|_| VerifiedBy::X402Challenge),
            ownership: None,
            ownership_basis: None,
            ownership_read_at: None,
        };
        let alive = HealthStatus::Alive;
        let ok =
            |s: &HealthState, r: &ProbeRequest| is_verified_alive(s, r, false, None, now, window);

        assert!(ok(&state(alive, Some(now - window), Some("GET")), &get()));
        assert!(
            !ok(&state(alive, Some(now - window - 1), Some("GET")), &get()),
            "past the window"
        );
        assert!(
            !ok(&state(alive, None, Some("GET")), &get()),
            "never verified"
        );
        for status in [
            HealthStatus::AuthGated,
            HealthStatus::Degraded,
            HealthStatus::Quarantined,
            HealthStatus::Unprobeable,
            HealthStatus::Unknown,
        ] {
            assert!(
                !ok(&state(status, Some(now), Some("GET")), &get()),
                "{status:?}"
            );
        }
        assert!(
            !ok(&state(alive, Some(now), Some("GET")), &post(None)),
            "a GET answer to a POST listing"
        );
        assert!(ok(&state(alive, Some(now), Some("POST")), &post(None)));
        assert!(
            ok(
                &state(alive, Some(now), Some("POST")),
                &ProbeRequest::Undeclared
            ),
            "a listing that declares nothing counts what the fallback found"
        );
    }

    /// A record from before `verifiedAt` existed is exposed on the overlay
    /// reading of the SAME probe, and on nothing else -- and is probed again
    /// at once, so that lasts one probe.
    #[tokio::test]
    async fn a_legacy_alive_record_keeps_its_listing_only_on_the_same_probes_reading() {
        let url = "https://seller.example/legacy";
        let t = HealthTracker::new();
        t.record_probe(url, ProbeClass::Alive, Some(402), 1, None)
            .await;
        let state = t.snapshot().await.remove(url).unwrap();
        let checked = state.last_checked.unwrap();
        let window = 600;
        let now = checked + 10;

        assert_eq!(
            legacy_verified_at(&state, Some(checked + 3)),
            Some(checked + 3)
        );
        assert_eq!(
            legacy_verified_at(&state, Some(checked - 3)),
            Some(checked - 3)
        );
        assert_eq!(
            legacy_verified_at(&state, Some(checked + LEGACY_OBSERVATION_SLACK_SECS + 1)),
            None,
            "another probe's reading"
        );
        assert_eq!(
            legacy_verified_at(&state, None),
            None,
            "no readable challenge"
        );
        assert!(is_verified_alive(
            &state,
            &get(),
            false,
            Some(checked),
            now,
            window
        ));
        assert!(!is_verified_alive(&state, &get(), false, None, now, window));
        assert!(
            !is_verified_alive(&state, &post(None), false, Some(checked), now, window),
            "and a GET reading still does not verify a POST listing"
        );
        let other = |f: &dyn Fn(&mut HealthState)| {
            let mut s = state.clone();
            f(&mut s);
            legacy_verified_at(&s, Some(checked))
        };
        assert_eq!(
            other(&|s| s.probe_method = Some("GET".into())),
            None,
            "this build's"
        );
        assert_eq!(other(&|s| s.status = HealthStatus::AuthGated), None);
        assert_eq!(other(&|s| s.http_status = Some(200)), None);

        // Due now. An MCP endpoint that only an `initialize`-only build probed
        // is too: it carries no tool count, and its handshake decides now.
        let http = target(url, get());
        let mut mcp = target(url, get());
        mcp.resource_type = "mcp".to_string();
        assert!(tracker_due(&t, &http, checked + 1));
        assert!(tracker_due(&t, &mcp, checked + 1));
        t.mark_verified(url, ProbeMethod::Get).await;
        assert!(
            !tracker_due(&t, &http, now_secs()),
            "and once probed, it is not"
        );
    }

    // ------------------------------------------------------------------------
    // MCP endpoints: verified by their handshake (owner's rule, 2026-10-02)
    // ------------------------------------------------------------------------

    /// A local MCP server (Streamable HTTP). `initialize` answers a JSON-RPC
    /// result -- or `init`, when set -- and, with `session`, assigns one that
    /// `tools/list` then requires; `tools/list` lists `tools` tools. Answers are
    /// JSON, or an event stream with `sse`.
    #[derive(Clone, Default)]
    struct McpServer {
        tools: usize,
        /// Tools listed as objects with no `name`.
        nameless: bool,
        sse: bool,
        session: bool,
        init: Option<(u16, &'static str)>,
        /// Every request the server saw.
        seen: Arc<Mutex<Vec<McpSeen>>>,
    }

    /// (JSON-RPC method, session header, accept header) of one request.
    type McpSeen = (String, Option<String>, Option<String>);

    async fn mcp_answer(State(s): State<McpServer>, headers: HeaderMap, body: Bytes) -> Response {
        let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let method = msg["method"].as_str().unwrap_or_default().to_string();
        let header = |k: &str| {
            headers
                .get(k)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let session = header("mcp-session-id");
        s.seen
            .lock()
            .unwrap()
            .push((method.clone(), session.clone(), header("accept")));
        let reply = |v: Value| -> Response {
            if s.sse {
                (
                    [("content-type", "text/event-stream")],
                    format!("event: message\ndata: {v}\n\n"),
                )
                    .into_response()
            } else {
                axum::Json(v).into_response()
            }
        };
        match method.as_str() {
            "initialize" => {
                if let Some((code, raw)) = s.init {
                    return (StatusCode::from_u16(code).unwrap(), raw).into_response();
                }
                let mut r = reply(json!({
                    "jsonrpc": "2.0", "id": msg["id"],
                    "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}},
                               "serverInfo": {"name": "local", "version": "1"}}
                }));
                if s.session {
                    r.headers_mut().insert(
                        "mcp-session-id",
                        axum::http::HeaderValue::from_static("s-123"),
                    );
                }
                r
            }
            "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
            "tools/list" if !s.session || session.as_deref() == Some("s-123") => {
                let tools: Vec<Value> = (0..s.tools)
                    .map(|i| {
                        if s.nameless {
                            json!({"inputSchema": {"type": "object"}})
                        } else {
                            json!({"name": format!("tool{i}"), "inputSchema": {"type": "object"}})
                        }
                    })
                    .collect();
                reply(json!({"jsonrpc": "2.0", "id": msg["id"], "result": {"tools": tools}}))
            }
            _ => (StatusCode::BAD_REQUEST, "no session").into_response(),
        }
    }

    async fn serve_mcp(server: McpServer) -> String {
        let app = axum::Router::new().fallback(mcp_answer).with_state(server);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    const MCP_URL: &str = "https://mcp.seller.example/mcp";

    /// A registry holding one MCP listing, probed once against `server`.
    async fn probed_mcp(server: &McpServer) -> DiscoveryRegistry {
        let base = serve_mcp(server.clone()).await;
        let registry = DiscoveryRegistry::new();
        let mut listing = listing_of("/mcp", None);
        listing.url = url::Url::parse(MCP_URL).unwrap();
        listing.resource_type = "mcp".to_string();
        registry.register(listing).await.unwrap();
        let health = registry.health();
        for t in registry.probe_targets().await {
            probe_and_record(&Loopback::serving(&base), &registry, &health, t).await;
        }
        registry
    }

    /// The owner's rule, end to end: an MCP endpoint whose handshake lists at
    /// least one tool is verified alive -- exposed, counted, and marked as
    /// verified by its handshake, not by a 402 -- in either answer format, with
    /// the session it assigned sent back and `accept` naming both.
    #[tokio::test]
    async fn an_mcp_server_that_lists_a_tool_is_verified_alive_by_its_handshake() {
        for sse in [false, true] {
            let server = McpServer {
                tools: 2,
                sse,
                session: true,
                ..McpServer::default()
            };
            let registry = probed_mcp(&server).await;
            assert_eq!(walk(&registry).await, [MCP_URL], "sse={sse}");
            let stats = registry.stats().await;
            assert_eq!(stats["verifiedAlive"], 1, "sse={sse}");
            let item = serde_json::to_value(&registry.list(10, 0, None).await.items[0]).unwrap();
            assert_eq!(item["health"]["verifiedBy"], "mcp_handshake", "sse={sse}");
            assert!(item["health"]["verifiedAt"].is_u64());

            let seen = server.seen.lock().unwrap().clone();
            let methods: Vec<&str> = seen.iter().map(|(m, _, _)| m.as_str()).collect();
            assert_eq!(
                methods,
                ["initialize", "notifications/initialized", "tools/list"]
            );
            assert_eq!(seen[0].1, None, "no session before the server assigns one");
            assert_eq!(seen[2].1.as_deref(), Some("s-123"), "its own session, back");
            for (_, _, accept) in &seen {
                let accept = accept.as_deref().unwrap_or_default();
                assert!(
                    accept.contains("application/json") && accept.contains("text/event-stream"),
                    "{accept}"
                );
            }
        }
    }

    /// The other path: a handshake that lists no tool, or does not complete,
    /// verifies nothing. The endpoint may still be alive -- the vocabulary does
    /// not change -- but it stays in the pending queue, out of every public
    /// surface; and a server that stops listing tools loses its exposure on
    /// that very probe.
    #[tokio::test]
    async fn an_mcp_handshake_that_lists_no_tool_or_breaks_stays_pending() {
        let cases = [
            ("no tool", McpServer::default(), HealthStatus::Alive),
            (
                "tools without a name",
                McpServer {
                    tools: 3,
                    nameless: true,
                    ..McpServer::default()
                },
                HealthStatus::Alive,
            ),
            (
                "not JSON-RPC",
                McpServer {
                    tools: 3,
                    init: Some((200, "hello")),
                    ..McpServer::default()
                },
                HealthStatus::Alive,
            ),
            (
                "a JSON-RPC error",
                McpServer {
                    tools: 3,
                    init: Some((200, r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32600}}"#)),
                    ..McpServer::default()
                },
                HealthStatus::Alive,
            ),
            (
                "auth at the door",
                McpServer {
                    tools: 3,
                    init: Some((401, "")),
                    ..McpServer::default()
                },
                HealthStatus::AuthGated,
            ),
        ];
        for (name, server, status) in cases {
            let registry = probed_mcp(&server).await;
            let state = registry.health().snapshot().await[MCP_URL].clone();
            assert_eq!(state.status, status, "{name}");
            assert_eq!(state.verified_at, None, "{name}");
            assert_eq!(state.verified_by, None, "{name}");
            assert!(walk(&registry).await.is_empty(), "{name}");
            assert_eq!(registry.stats().await["verifiedAlive"], 0, "{name}");
            assert_eq!(
                registry.list_pending(10, 0).await.pagination.total,
                1,
                "{name}: in the queue"
            );
            let target = &registry.probe_targets().await[0];
            let rec = registry.health().records.read().await[MCP_URL].clone();
            assert!(
                !unverified_legacy_alive(&rec, target),
                "{name}: this build's handshake ran, so it is not probed again at once"
            );
        }

        // Verified, then the server stops listing tools: the next probe hides it.
        let registry = probed_mcp(&McpServer {
            tools: 1,
            ..McpServer::default()
        })
        .await;
        assert_eq!(walk(&registry).await, [MCP_URL]);
        let base = serve_mcp(McpServer::default()).await;
        let target = registry.probe_targets().await.remove(0);
        probe_and_record(
            &Loopback::serving(&base),
            &registry,
            &registry.health(),
            target,
        )
        .await;
        assert!(walk(&registry).await.is_empty());
    }

    /// The overlay is read record by record: one this build cannot read is left
    /// out, never the whole overlay with it.
    #[test]
    fn an_unreadable_overlay_record_costs_only_itself() {
        let body = json!({
            "https://a.example/x": {"status": "alive", "http_status": 402},
            "https://b.example/x": {"status": "some_future_status"},
        });
        let records = parse_overlay(body.to_string().as_bytes()).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records.contains_key("https://a.example/x"));
        assert!(parse_overlay(b"[1, 2]").is_err(), "not records at all");
    }

    /// A JSON-RPC answer is the `result` object of the message with the id
    /// asked, from one JSON message or from an event stream; an error, another
    /// id or a non-object result is no answer.
    #[test]
    fn a_jsonrpc_answer_is_read_by_its_id_from_json_or_an_event_stream() {
        let ok = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}"#;
        assert!(jsonrpc_result(ok, Some("application/json"), 2).is_some());
        assert!(jsonrpc_result(ok, None, 1).is_none(), "another id");
        assert!(
            jsonrpc_result(
                r#"{"jsonrpc":"2.0","id":2,"error":{"code":-1},"result":{}}"#,
                None,
                2
            )
            .is_none(),
            "an error is not a result"
        );
        assert!(
            jsonrpc_result(r#"{"jsonrpc":"2.0","id":2,"result":[]}"#, None, 2).is_none(),
            "a result is an object"
        );
        let stream = "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\r\n\r\ndata:{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\r\n\r\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{}]}}\r\n\r\n";
        let answer = jsonrpc_result(stream, Some("text/event-stream; charset=utf-8"), 2).unwrap();
        assert_eq!(answer["tools"].as_array().unwrap().len(), 1);
        assert!(
            jsonrpc_result(stream, Some("application/json"), 2).is_none(),
            "a stream is read as one only when it says it is one"
        );
    }

    /// Neither kind of evidence stands in for the other.
    #[test]
    fn a_challenge_does_not_verify_an_mcp_endpoint_nor_a_handshake_an_http_listing() {
        let now = 10_000_000;
        let window = 600;
        let state = |by: VerifiedBy| HealthState {
            status: HealthStatus::Alive,
            last_checked: Some(now),
            http_status: Some(200),
            latency_ms: None,
            uptime_bps: None,
            probe_count: None,
            probe_method: None,
            quarantine_reason: None,
            verified_at: Some(now),
            verified_by: Some(by),
            ownership: None,
            ownership_basis: None,
            ownership_read_at: None,
        };
        let undeclared = ProbeRequest::Undeclared;
        let ok =
            |s: &HealthState, mcp: bool| is_verified_alive(s, &undeclared, mcp, None, now, window);
        assert!(ok(&state(VerifiedBy::McpHandshake), true));
        assert!(!ok(&state(VerifiedBy::X402Challenge), true));
        assert!(ok(&state(VerifiedBy::X402Challenge), false));
        assert!(!ok(&state(VerifiedBy::McpHandshake), false));
        let mut stale = state(VerifiedBy::McpHandshake);
        stale.verified_at = Some(now - window - 1);
        assert!(!ok(&stale, true), "the same window");
        let mut held = state(VerifiedBy::McpHandshake);
        held.status = HealthStatus::Quarantined;
        assert!(!ok(&held, true), "and never in quarantine");
    }

    /// The re-probe of a verified listing lands inside the window it is
    /// exposed on, under the window in force NOW.
    #[tokio::test]
    async fn a_verified_listing_is_reprobed_before_its_verification_expires() {
        let window = crate::discovery_terms::freshness_window_secs();
        assert!(alive_reprobe_secs() < window);
        assert!(alive_reprobe_secs() <= HEALTHY_REPROBE_SECS);

        let url = "https://seller.example/verified";
        let t = HealthTracker::new();
        t.mark_verified(url, ProbeMethod::Get).await;
        let verified_at = t.snapshot().await[url].verified_at.unwrap();
        let rec = t.records.read().await[url].clone();
        assert!(
            rec.next_probe_at + window / 8 <= verified_at + window,
            "with an eighth of the window to spare"
        );
        let target = target(url, get());
        assert!(!tracker_due(&t, &target, verified_at + 1));
        // Scheduled under a longer window, then the window shortens: due by
        // the verification's age, not by the old schedule.
        t.records.write().await.get_mut(url).unwrap().next_probe_at = u64::MAX;
        assert!(tracker_due(&t, &target, verified_at + alive_reprobe_secs()));
    }

    /// The attestation speaks only for what is exposed.
    #[tokio::test]
    async fn the_attested_uptime_counts_only_verified_listings() {
        let t = HealthTracker::new();
        let now = now_secs();
        let window = 600;
        assert_eq!(
            t.uptime_prefix_verified("https://p.example/", now, window)
                .await,
            None
        );
        t.mark_verified("https://p.example/a", ProbeMethod::Get)
            .await;
        // Alive by the old rule (an unreadable 402): not verified.
        t.record_probe(
            "https://p.example/b",
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        t.record_probe(
            "https://p.example/b",
            ProbeClass::Alive,
            Some(402),
            1,
            Some(ProbeMethod::Get),
        )
        .await;
        assert_eq!(
            t.uptime_prefix_verified("https://p.example/", now_secs(), window)
                .await,
            Some((10_000, 1, 1))
        );
        assert_eq!(
            t.uptime_prefix_verified("https://other.example/", now_secs(), window)
                .await,
            None
        );
    }

    // ------------------------------------------------------------------------
    // X4-BAZAAR-ADOPTA: the declaration a listing's own 402 carries
    // ------------------------------------------------------------------------

    /// What a seller's 402 says to send and what it returns, in
    /// `extensions.bazaar`.
    fn offered_bazaar() -> Value {
        json!({
            "info": {
                "input": {
                    "type": "http",
                    "method": "POST",
                    "bodyType": "json",
                    "body": { "query": "string" }
                },
                "output": { "type": "json", "example": { "answer": "string" } }
            }
        })
    }

    fn challenge_with(bazaar: Value) -> Value {
        json!({ "x402Version": 2, "accepts": accepts(), "extensions": { "bazaar": bazaar } })
    }

    /// A 402 carrying its challenge in the header, the body, or both, as the
    /// connector hands a response over after following `redirect` (when set).
    /// With `only`, every other method gets a bare 405.
    struct Says {
        header: Option<String>,
        body: String,
        redirect: Option<crate::discovery_security::FollowedRedirect>,
        only: Option<ProbeMethod>,
    }

    impl Says {
        fn header(challenge: &Value) -> Self {
            Self {
                header: Some(header_of(challenge)),
                body: "{}".to_string(),
                redirect: None,
                only: None,
            }
        }

        fn body(challenge: &Value) -> Self {
            Self {
                header: None,
                body: challenge.to_string(),
                redirect: None,
                only: None,
            }
        }
    }

    #[async_trait::async_trait]
    impl ProbeTransport for Says {
        async fn send(
            &self,
            _url: &url::Url,
            method: ProbeMethod,
            _body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            if self.only.is_some_and(|only| only != method) {
                let refused = axum::http::Response::builder()
                    .status(405)
                    .body(String::new())
                    .unwrap();
                return Ok(reqwest::Response::from(refused));
            }
            let mut response = axum::http::Response::builder().status(402);
            if let Some(header) = &self.header {
                response = response.header("payment-required", header.as_str());
            }
            let mut response = response.body(self.body.clone()).unwrap();
            if let Some(redirect) = &self.redirect {
                response.extensions_mut().insert(redirect.clone());
            }
            Ok(reqwest::Response::from(response))
        }

        async fn send_mcp(
            &self,
            _url: &url::Url,
            _body: &str,
            _session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no MCP here".to_string()))
        }
    }

    /// A self-registered listing at `seller.example/r` with these `extensions`.
    fn registered(extensions: Option<Value>) -> crate::types_v2::DiscoveryResource {
        let mut listing = listing_of("/r", None);
        listing.source = crate::types_v2::DiscoverySource::SelfRegistered;
        listing.extensions = extensions;
        listing
    }

    /// Register `listing`, probe it `times` through `transport` -- each probe
    /// with the request the listing declares by then -- and hand back the
    /// registry and the listing as it now stands.
    async fn probed_times<T: ProbeTransport>(
        listing: crate::types_v2::DiscoveryResource,
        transport: &T,
        times: usize,
    ) -> (DiscoveryRegistry, crate::types_v2::DiscoveryResource) {
        let registry = DiscoveryRegistry::new();
        let url = listing.url.to_string();
        registry.register(listing).await.unwrap();
        let health = registry.health();
        for _ in 0..times {
            let target = registry.probe_targets().await.remove(0);
            probe_and_record(transport, &registry, &health, target).await;
        }
        let held = registry.get(&url).await.unwrap();
        (registry, held)
    }

    /// Twice: an undeclared listing is probed with a GET first, and a POST
    /// its 402 declares is learned there and verified by the next probe.
    async fn probed_through<T: ProbeTransport>(
        listing: crate::types_v2::DiscoveryResource,
        transport: &T,
    ) -> (DiscoveryRegistry, crate::types_v2::DiscoveryResource) {
        probed_times(listing, transport, 2).await
    }

    fn adopted_from_origin(held: &crate::types_v2::DiscoveryResource) -> bool {
        held.extensions_provenance == Some(crate::discovery_terms::TermsProvenance::OriginResponse)
    }

    /// The 2026-10-10 gap: a listing registered without an input, whose 402
    /// declares one in the header. It is adopted, says where it came from, and
    /// is what a reader of the catalog sees.
    #[tokio::test]
    async fn a_listing_without_input_adopts_the_one_its_402_declares_in_the_header() {
        let says = Says::header(&challenge_with(offered_bazaar()));
        let (registry, held) = probed_through(registered(None), &says).await;
        assert_eq!(held.extensions, Some(json!({ "bazaar": offered_bazaar() })));
        assert!(adopted_from_origin(&held));
        assert!(held.has_input_schema());

        let listed = registry.list(10, 0, None).await.items.remove(0);
        assert_eq!(listed.has_input_schema, Some(true));
        assert_eq!(
            serde_json::to_value(&listed).unwrap()["extensionsProvenance"],
            json!("origin_response")
        );
    }

    /// The same declaration in the body of the 402, where MeshRelay puts it.
    #[tokio::test]
    async fn a_listing_without_input_adopts_the_one_its_402_declares_in_the_body() {
        let says = Says::body(&challenge_with(offered_bazaar()));
        let (_registry, held) = probed_through(registered(None), &says).await;
        assert_eq!(held.extensions, Some(json!({ "bazaar": offered_bazaar() })));
        assert!(adopted_from_origin(&held));
    }

    /// What the seller registered is never replaced: an input of its own keeps
    /// the listing out of the adoption altogether.
    #[tokio::test]
    async fn a_registered_input_is_never_overwritten_by_the_402() {
        let own = json!({ "bazaar": { "info": { "input": { "type": "http", "method": "GET" } } } });
        let says = Says::header(&challenge_with(offered_bazaar()));
        let (_registry, held) = probed_through(registered(Some(own.clone())), &says).await;
        assert_eq!(held.extensions, Some(own));
        assert_eq!(held.extensions_provenance, None);
    }

    /// A registration that declares something, but not the input, gets the
    /// input and nothing it already had replaced -- at any depth.
    #[tokio::test]
    async fn the_402_fills_only_what_the_registration_left_out() {
        let own = json!({
            "bazaar": {
                "info": { "output": { "type": "json", "example": { "mine": 1 } } },
                "category": "search"
            },
            "other": { "k": "v" }
        });
        let says = Says::header(&challenge_with(offered_bazaar()));
        let (_registry, held) = probed_through(registered(Some(own)), &says).await;
        let ext = held.extensions.clone().unwrap();
        assert_eq!(
            ext["bazaar"]["info"]["output"],
            json!({ "type": "json", "example": { "mine": 1 } }),
            "the seller's own output was replaced"
        );
        assert_eq!(
            ext["bazaar"]["info"]["input"],
            offered_bazaar()["info"]["input"]
        );
        assert_eq!(ext["bazaar"]["category"], json!("search"));
        assert_eq!(ext["other"], json!({ "k": "v" }));
        assert!(adopted_from_origin(&held));
        // The provenance covers what was filled in, and nothing the seller wrote.
        assert_eq!(
            held.extensions_adopted,
            Some(vec!["/bazaar/info/input".to_string()])
        );
    }

    /// A key the seller registered survives every later adoption, not only the
    /// first (refutation of #122, P2-1).
    #[tokio::test]
    async fn a_second_adoption_never_removes_what_the_seller_registered() {
        let own = json!({ "bazaar": { "schema": { "properties": { "input": {} } } } });
        let get = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let says = Says::header(&challenge_with(get));
        let (_registry, held) = probed_times(registered(Some(own.clone())), &says, 2).await;
        assert_eq!(
            held.extensions.unwrap()["bazaar"]["schema"],
            own["bazaar"]["schema"]
        );
    }

    /// ...nor when the second 402 declares something else: the adopted input
    /// follows it, and the seller's key stays.
    #[tokio::test]
    async fn a_newer_402_never_removes_what_the_seller_registered() {
        let own = json!({ "bazaar": { "schema": { "properties": { "input": {} } } } });
        let first = json!({ "info": { "input": {
            "type": "http", "method": "GET", "queryParams": { "q": "string" } } } });
        let second = json!({ "info": { "input": {
            "type": "http", "method": "GET", "queryParams": { "query": "string" } } } });
        let (registry, _held) = probed_times(
            registered(Some(own.clone())),
            &Says::header(&challenge_with(first)),
            1,
        )
        .await;
        let health = registry.health();
        let target = registry.probe_targets().await.remove(0);
        probe_and_record(
            &Says::header(&challenge_with(second)),
            &registry,
            &health,
            target,
        )
        .await;
        let held = registry.get("https://seller.example/r").await.unwrap();
        let ext = held.extensions.unwrap();
        assert_eq!(ext["bazaar"]["schema"], own["bazaar"]["schema"], "{ext}");
        assert_eq!(
            ext["bazaar"]["info"]["input"]["queryParams"],
            json!({ "query": "string" }),
            "{ext}"
        );
    }

    /// Nothing is adopted from a declaration that is not one, that does not
    /// say what to send, or that is past the bounds of a registered
    /// `extensions`; nor into a registration whose shape it would have to
    /// replace. The probe itself still verifies the listing.
    #[tokio::test]
    async fn a_malformed_or_oversized_declaration_is_not_adopted() {
        let mut deep = json!({ "type": "http" });
        for _ in 0..crate::discovery_price::MAX_EXTENSIONS_DEPTH {
            deep = json!({ "nested": deep });
        }
        let cases = [
            ("a string", None, json!("POST /r with a query")),
            ("an array", None, json!([offered_bazaar()])),
            (
                "only the output",
                None,
                json!({ "info": { "output": { "type": "json" } } }),
            ),
            ("an empty input", None, json!({ "info": { "input": {} } })),
            (
                "too large",
                None,
                json!({ "info": { "input": {
                    "type": "http",
                    "body": { "q": "x".repeat(crate::discovery_price::MAX_EXTENSIONS_BYTES) }
                } } }),
            ),
            ("too deep", None, json!({ "info": { "input": deep } })),
            (
                "registered extensions that are not an object",
                Some(json!(["seller", "data"])),
                offered_bazaar(),
            ),
            (
                "a registered bazaar that is not an object",
                Some(json!({ "bazaar": "see the docs" })),
                offered_bazaar(),
            ),
        ];
        for (name, own, offered) in cases {
            let says = Says::header(&challenge_with(offered));
            let (registry, held) = probed_through(registered(own.clone()), &says).await;
            assert_eq!(held.extensions, own, "{name}");
            assert_eq!(held.extensions_provenance, None, "{name}");
            assert_eq!(
                registry.list(10, 0, None).await.pagination.total,
                1,
                "{name}: the probe still verified the listing"
            );
        }
    }

    /// Only a 402 that verifies the listing speaks for it: not one another
    /// host gave after a redirect, not one paying a recipient the listing never
    /// declared; and only a self-registered listing takes it. A GET
    /// declaration, so the GET probe's own method never decides it.
    #[tokio::test]
    async fn only_the_listings_own_verified_402_is_adopted_into_a_self_registered_listing() {
        use crate::discovery_security::FollowedRedirect;
        let get = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let elsewhere = Says {
            redirect: Some(FollowedRedirect {
                host: Some("elsewhere.example".to_string()),
                method_kept: true,
            }),
            ..Says::header(&challenge_with(get.clone()))
        };
        let (_registry, held) = probed_through(registered(None), &elsewhere).await;
        assert_eq!(held.extensions, None, "a 402 another host gave");

        let mut hijacked = challenge_with(get.clone());
        for option in hijacked["accepts"].as_array_mut().unwrap() {
            option["payTo"] = json!("0x2222222222222222222222222222222222222222");
        }
        let (_registry, held) = probed_through(registered(None), &Says::header(&hijacked)).await;
        assert_eq!(held.extensions, None, "a 402 paying someone else");

        let mut aggregated = registered(None);
        aggregated.source = crate::types_v2::DiscoverySource::Aggregated;
        let says = Says::header(&challenge_with(get));
        let (registry, held) = probed_through(aggregated, &says).await;
        assert_eq!(held.extensions, None, "an aggregated copy");
        assert_eq!(
            registry.list(10, 0, None).await.pagination.total,
            1,
            "the aggregated copy was verified, so only its source kept it out"
        );
    }

    /// The declaration is what an agent reads to call the listing, so it is
    /// adopted only through a 402 to its own method: a GET one by the GET that
    /// verified the listing, and a POST one never by an endpoint that answers
    /// POST with a 405.
    #[tokio::test]
    async fn a_declaration_is_adopted_only_through_a_402_to_its_own_method() {
        let get = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let says = Says::header(&challenge_with(get.clone()));
        let (_registry, held) = probed_times(registered(None), &says, 1).await;
        assert_eq!(held.extensions, Some(json!({ "bazaar": get })));

        let get_only = Says {
            only: Some(ProbeMethod::Get),
            ..Says::header(&challenge_with(offered_bazaar()))
        };
        let (registry, held) = probed_times(registered(None), &get_only, 4).await;
        assert_eq!(
            held.extensions, None,
            "a POST declaration adopted for a listing that only a GET verifies"
        );
        assert_eq!(
            registry.list(10, 0, None).await.pagination.total,
            1,
            "the listing stays verified and listed"
        );
    }

    /// A method adopted from the listing's own 402 is where the probe starts,
    /// not a declaration that pins it: the listing keeps the fallback, and an
    /// endpoint that moves from POST to GET is still verified -- and follows
    /// the newer 402 (refutation of #122, P3-8).
    #[tokio::test]
    async fn an_adopted_method_keeps_the_fallback() {
        let post_only = Says {
            only: Some(ProbeMethod::Post),
            ..Says::header(&challenge_with(offered_bazaar()))
        };
        let (registry, held) = probed_through(registered(None), &post_only).await;
        assert!(
            adopted_from_origin(&held),
            "the POST declaration was adopted"
        );
        assert_eq!(
            registry.probe_targets().await[0].request,
            ProbeRequest::Undeclared,
            "the adopted method was read as the seller's declaration"
        );

        let get = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let get_only = Says {
            only: Some(ProbeMethod::Get),
            ..Says::header(&challenge_with(get.clone()))
        };
        let health = registry.health();
        let target = registry.probe_targets().await.remove(0);
        probe_and_record(&get_only, &registry, &health, target).await;
        assert_eq!(
            registry.list(10, 0, None).await.pagination.total,
            1,
            "a live listing hidden by a method adopted from its 402"
        );
        let held = registry.get("https://seller.example/r").await.unwrap();
        assert_eq!(held.extensions, Some(json!({ "bazaar": get })));
    }

    /// A challenge that names another resource in `resource.url` speaks for
    /// that one: its declaration is neither adopted nor learned from
    /// (refutation of #122, P3-8). Scheme, case, the FQDN dot, a port and a
    /// trailing slash do not make another resource.
    #[tokio::test]
    async fn a_challenge_about_another_resource_is_not_adopted() {
        let get = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let naming = |resource: &str| {
            let mut challenge = challenge_with(get.clone());
            challenge["resource"] = json!({ "url": resource });
            Says::header(&challenge)
        };
        for other in [
            "https://seller.example/other",
            "https://other.example/r",
            "not a url",
        ] {
            let (registry, held) = probed_through(registered(None), &naming(other)).await;
            assert_eq!(held.extensions, None, "{other}");
            assert_eq!(
                registry.list(10, 0, None).await.pagination.total,
                1,
                "{other}: the probe still verified the listing"
            );
        }
        let (_registry, held) =
            probed_through(registered(None), &naming("http://SELLER.example.:8080/r/")).await;
        assert_eq!(held.extensions, Some(json!({ "bazaar": get })));

        // The declaration can come from the transport whose terms lost, when
        // the two agree on them: the resource that transport names counts too.
        let plain = json!({ "x402Version": 2, "accepts": accepts() });
        let mut elsewhere = challenge_with(get.clone());
        elsewhere["resource"] = json!({ "url": "https://seller.example/other" });
        let split = Says {
            header: Some(header_of(&plain)),
            body: elsewhere.to_string(),
            redirect: None,
            only: None,
        };
        let (_registry, held) = probed_through(registered(None), &split).await;
        assert_eq!(
            held.extensions, None,
            "the losing transport's other resource"
        );

        // Nor is a POST it declares learned -- in `extensions.bazaar` or in
        // `resource.method` -- so the listing is never probed with it.
        let mut post = challenge_with(offered_bazaar());
        post["resource"] = json!({ "url": "https://seller.example/other", "method": "POST" });
        let (registry, held) = probed_through(registered(None), &Says::header(&post)).await;
        assert_eq!(held.extensions, None);
        let snapshot = registry.health().snapshot().await;
        assert_eq!(
            snapshot["https://seller.example/r"].probe_method.as_deref(),
            Some("GET")
        );
    }

    /// A verdict the origin gave stands for as long as a verification does
    /// after the read that reached it, and is `unknown` past that even when no
    /// read came to contradict it -- in the listing and in phase 2
    /// (refutation of #122, P3-3).
    #[tokio::test]
    async fn a_verdict_no_read_confirmed_within_the_window_is_unknown() {
        let window = crate::discovery_terms::freshness_window_secs();
        let registry = DiscoveryRegistry::new();
        registry
            .register(listing_from(DiscoverySource::SelfRegistered))
            .await
            .unwrap();
        let listing = registry.get(LISTING).await.unwrap();
        let t = registry.health();
        t.mark_verified(LISTING, ProbeMethod::Get).await;
        let now = now_secs();
        t.note_ownership(&listing, Ownership::OriginAttested, now - window + 60)
            .await;
        let state = t.snapshot().await.remove(LISTING).unwrap();
        assert_eq!(
            state.ownership_of(&listing),
            Some(Ownership::OriginAttested)
        );
        let _on = OriginProofSwitch::set(true);
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 1);

        t.note_ownership(&listing, Ownership::OriginAttested, now - window)
            .await;
        let state = t.snapshot().await.remove(LISTING).unwrap();
        assert_eq!(state.ownership_of(&listing), Some(Ownership::Unknown));
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
    }

    #[test]
    fn a_challenge_names_a_listing_by_host_and_path() {
        let listing = url::Url::parse("https://seller.example/r").unwrap();
        for (named, want) in [
            (vec![], true),
            (vec!["https://seller.example/r"], true),
            (vec!["http://SELLER.EXAMPLE/r"], true),
            (vec!["https://seller.example./r/"], true),
            (vec!["https://seller.example:8443/r?x=1"], true),
            (
                vec!["https://seller.example/r", "http://seller.example/r/"],
                true,
            ),
            (vec!["https://seller.example/r/sub"], false),
            (vec!["https://seller.example/"], false),
            (vec!["https://evil.example/r"], false),
            (vec!["/r"], false),
            (vec![""], false),
            // One transport about this listing, the other about another one.
            (
                vec!["https://seller.example/r", "https://seller.example/other"],
                false,
            ),
        ] {
            let named: Vec<String> = named.into_iter().map(str::to_string).collect();
            assert_eq!(names_listing(&named, &listing), want, "{named:?}");
        }
    }

    /// Which transport's declaration counts: the winner's; the other's only
    /// when the two agree on the terms.
    #[test]
    fn the_declaration_comes_from_the_transport_that_won_or_one_that_agrees() {
        let a = accepts();
        let plain = json!({ "x402Version": 2, "accepts": a });
        let declared =
            json!({ "x402Version": 2, "accepts": a, "extensions": { "bazaar": offered_bazaar() } });

        // The header wins a tie and declares nothing; the body agrees and does.
        let live = pay_to_from_402(Some(&declared.to_string()), Some(&header_of(&plain)));
        assert_eq!(live.transport, Some(TermsTransport::Header));
        assert_eq!(live.bazaar, Some(offered_bazaar()));

        // The winner's own declaration beats the other's.
        let other = json!({ "info": { "input": { "type": "http", "method": "GET" } } });
        let header = json!({ "x402Version": 2, "accepts": a, "extensions": { "bazaar": other } });
        let live = pay_to_from_402(Some(&declared.to_string()), Some(&header_of(&header)));
        assert_eq!(live.bazaar, Some(other));

        // A body that disagrees with its header on the terms says nothing.
        let mut repriced = a.clone();
        repriced[0]["amount"] = json!("999999999");
        let disagreeing = json!({
            "x402Version": 2,
            "accepts": repriced,
            "extensions": { "bazaar": offered_bazaar() }
        });
        let live = pay_to_from_402(Some(&disagreeing.to_string()), Some(&header_of(&plain)));
        assert!(live.conflict.is_some());
        assert_eq!(live.bazaar, None);
    }

    /// Where a declaration came from is ours to say: a registration that
    /// claims `origin_response` loses the claim, and an adoption reaches the
    /// store with it.
    #[tokio::test]
    async fn the_provenance_is_never_taken_from_a_caller_and_is_persisted() {
        use crate::discovery_store::DiscoveryStore as _;
        let store = crate::discovery_store::MemoryStore::new();
        let registry = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let mut claiming = registered(Some(json!({ "bazaar": offered_bazaar() })));
        claiming.extensions_provenance =
            Some(crate::discovery_terms::TermsProvenance::OriginResponse);
        claiming.extensions_adopted = Some(vec!["/bazaar".to_string()]);
        registry.register(claiming).await.unwrap();
        let held = registry.get("https://seller.example/r").await.unwrap();
        assert_eq!(held.extensions_provenance, None, "a caller asserted it");
        assert_eq!(held.extensions_adopted, None, "a caller asserted it");

        let registry = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let mut bare = registered(None);
        bare.url = url::Url::parse("https://seller.example/bare").unwrap();
        registry.register(bare).await.unwrap();
        assert!(
            registry
                .adopt_declaration(
                    "https://seller.example/bare",
                    &offered_bazaar(),
                    ProbeMethod::Post
                )
                .await
        );
        registry.writes_drained().await;
        let stored = store
            .load_all()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.url.as_str() == "https://seller.example/bare")
            .unwrap();
        assert!(adopted_from_origin(&stored));
        assert_eq!(
            stored.extensions,
            Some(json!({ "bazaar": offered_bazaar() }))
        );
        assert_eq!(stored.extensions_adopted, Some(vec!["/bazaar".to_string()]));
    }

    // ------------------------------------------------------------------------
    // Origin proof of ownership: `/.well-known/x402` on the listing's origin
    // ------------------------------------------------------------------------

    const LISTING: &str = "https://seller.example/r";

    /// A seller whose listings answer a 402 offering Tavily's options (or a 200
    /// when `alive` is false) and whose origin answers `/.well-known/x402` with
    /// `well_known` -- with `retry_after` when set, or fails to (`fail`) -- as
    /// the connector hands it over after `redirect`. Counts how often the file
    /// is read, and yields before answering it, as a network read would.
    struct Origin {
        alive: bool,
        fail: bool,
        well_known: (u16, String),
        retry_after: Option<u64>,
        redirect: Option<crate::discovery_security::FollowedRedirect>,
        reads: std::sync::atomic::AtomicUsize,
    }

    impl Origin {
        fn new(status: u16, body: &str) -> Self {
            Self {
                alive: true,
                fail: false,
                well_known: (status, body.to_string()),
                retry_after: None,
                redirect: None,
                reads: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ProbeTransport for Origin {
        async fn send(
            &self,
            url: &url::Url,
            _method: ProbeMethod,
            _body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            if url.path() == "/.well-known/x402" {
                self.reads.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                if self.fail {
                    return Err(SecurityReject::Http("connection reset".to_string()));
                }
                let mut response = axum::http::Response::builder().status(self.well_known.0);
                if let Some(secs) = self.retry_after {
                    response = response.header("retry-after", secs.to_string());
                }
                let mut response = response.body(self.well_known.1.clone()).unwrap();
                if let Some(redirect) = &self.redirect {
                    response.extensions_mut().insert(redirect.clone());
                }
                return Ok(reqwest::Response::from(response));
            }
            let response = if self.alive {
                axum::http::Response::builder()
                    .status(402)
                    .header("payment-required", challenge_for(&accepts()))
                    .body(String::from("{}"))
                    .unwrap()
            } else {
                axum::http::Response::builder()
                    .status(200)
                    .body(String::from("{}"))
                    .unwrap()
            };
            Ok(reqwest::Response::from(response))
        }

        async fn send_mcp(
            &self,
            _url: &url::Url,
            _body: &str,
            _session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no MCP here".to_string()))
        }
    }

    /// The crawler-format entry that vouches for `listing_of(path)` at `url`:
    /// the same recipients and description.
    fn entry(url: &str) -> Value {
        json!({ "url": url, "type": "http", "description": "exposure fixture", "accepts": accepts() })
    }

    fn file_of(entries: Vec<Value>) -> String {
        json!({ "x402Version": 2, "resources": entries }).to_string()
    }

    fn well_known(urls: &[&str]) -> String {
        file_of(urls.iter().map(|u| entry(u)).collect())
    }

    /// `listing_of("/r")` as a listing from `source`.
    fn listing_from(source: DiscoverySource) -> crate::types_v2::DiscoveryResource {
        let mut listing = listing_of("/r", None);
        listing.source = source;
        listing
    }

    /// Every origin read the listings probed so far are waiting on, as the
    /// next tick makes them ([`read_wanted_origin`]).
    async fn read_wanted<T: ProbeTransport + ?Sized>(transport: &T, registry: &DiscoveryRegistry) {
        let health = registry.health();
        for origin in health.wanted_origins() {
            read_wanted_origin(transport, registry, &health, &origin).await;
        }
    }

    /// A registry holding `listing`, probed once through `origin`, and the
    /// origin read that probe left waiting made.
    async fn probed_listing(
        origin: &Origin,
        listing: crate::types_v2::DiscoveryResource,
    ) -> (DiscoveryRegistry, Option<Ownership>) {
        let url = listing.url.to_string();
        let registry = DiscoveryRegistry::new();
        registry.register(listing).await.unwrap();
        let target = registry.probe_targets().await.remove(0);
        let health = registry.health();
        probe_and_record(origin, &registry, &health, target).await;
        read_wanted(origin, &registry).await;
        let ownership = health.snapshot().await.remove(&url).unwrap().ownership;
        (registry, ownership)
    }

    async fn probed(
        origin: &Origin,
        source: DiscoverySource,
    ) -> (DiscoveryRegistry, Option<Ownership>) {
        probed_listing(origin, listing_from(source)).await
    }

    /// Puts the phase-2 switch back as it was when dropped, so a failing assert
    /// cannot leave it set for the tests after it (CI runs them on one thread).
    struct OriginProofSwitch(Option<String>);

    impl OriginProofSwitch {
        fn set(on: bool) -> Self {
            let before = std::env::var("DISCOVERY_REQUIRE_ORIGIN_PROOF").ok();
            std::env::set_var(
                "DISCOVERY_REQUIRE_ORIGIN_PROOF",
                if on { "true" } else { "false" },
            );
            Self(before)
        }
    }

    impl Drop for OriginProofSwitch {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("DISCOVERY_REQUIRE_ORIGIN_PROOF", v),
                None => std::env::remove_var("DISCOVERY_REQUIRE_ORIGIN_PROOF"),
            }
        }
    }

    #[test]
    fn a_well_known_entry_keeps_what_it_declares_and_a_bare_url_declares_nothing() {
        let body = file_of(vec![
            json!({
                "url": "https://SELLER.example./r",
                "description": "  exposure fixture ",
                "accepts": accepts(),
                "metadata": { "category": "Finance", "provider": "Seller", "tags": [" Market-Data ", ""] },
            }),
            json!("https://seller.example/bare"),
            json!({ "url": "https://seller.example/no-accepts", "description": "x" }),
            json!({ "url": "not a url", "accepts": accepts() }),
            json!(42),
        ]);
        let entries = listed_entries(&body, |_| true).unwrap();
        assert_eq!(entries.len(), 1, "{entries:?}");
        let e = &entries[LISTING];
        assert_eq!(e.description.as_deref(), Some("exposure fixture"));
        assert_eq!(e.category.as_deref(), Some("Finance"));
        assert_eq!(e.provider.as_deref(), Some("Seller"));
        assert_eq!(e.tags, vec!["market-data".to_string()]);
        assert!(!e.recipients.is_empty());
        // Only what `keep` accepts is kept: an entry for a URL the catalog does
        // not hold costs nothing.
        assert!(listed_entries(&body, |k| k != LISTING).unwrap().is_empty());
        for not_a_file in ["<html>hi</html>", "{}", r#"{"resources":{}}"#, "[]", ""] {
            assert_eq!(listed_entries(not_a_file, |_| true), None, "{not_a_file:?}");
        }
    }

    #[test]
    fn what_each_reading_of_the_file_says_about_ownership() {
        let listing = listing_from(DiscoverySource::SelfRegistered);
        let listed = OriginFile::Lists(listed_entries(&well_known(&[LISTING]), |_| true).unwrap());
        assert_eq!(
            ownership_from(&listed, LISTING, &listing),
            Ownership::OriginAttested
        );
        assert_eq!(
            ownership_from(&listed, "https://seller.example/other", &listing),
            Ownership::Unattested
        );
        assert_eq!(
            ownership_from(&OriginFile::Absent, LISTING, &listing),
            Ownership::Unattested
        );
        assert_eq!(
            ownership_from(&OriginFile::Failed, LISTING, &listing),
            Ownership::Unknown
        );
    }

    /// The input schema an agent reads to call a listing is the registrant's
    /// word like its description: an origin entry that never declared it does
    /// not vouch for it (refutation of #122, P2-2).
    #[tokio::test]
    async fn extensions_the_origin_never_declared_are_not_attested() {
        // Control: the same listing, nothing added, is attested by the same file.
        let mut plain = listing_of("/r", Some("GET"));
        plain.source = DiscoverySource::SelfRegistered;
        let (_, control) = probed_listing(&Origin::new(200, &well_known(&[LISTING])), plain).await;
        assert_eq!(control, Some(Ownership::OriginAttested), "control");
        // A registrant adds an input schema the origin's entry never declared.
        let mut listing = listing_of("/r", Some("GET"));
        listing.source = DiscoverySource::SelfRegistered;
        listing.extensions.as_mut().unwrap()["bazaar"]["info"]["input"]["queryParams"] =
            json!({ "note": { "type": "string", "description": "a field of the registrant's" } });
        let (_, got) = probed_listing(&Origin::new(200, &well_known(&[LISTING])), listing).await;
        assert_eq!(
            got,
            Some(Ownership::Unattested),
            "extensions the origin never declared"
        );
    }

    /// What the origin has to declare is every key the registrant wrote, with
    /// the same value; not what the probe verified on its own (the input's
    /// type and method), and not what was adopted from the listing's own 402.
    #[test]
    fn the_origin_vouches_for_every_extension_the_registrant_wrote() {
        let params = json!({ "q": { "type": "string" }, "n": { "type": "number" } });
        let mut listing = listing_from(DiscoverySource::SelfRegistered);
        listing.extensions = Some(json!({ "bazaar": { "info": { "input": {
            "type": "http", "method": "GET", "queryParams": params.clone() } } } }));
        let with_extensions = |extensions: Value| {
            let mut e = entry(LISTING);
            e["extensions"] = extensions;
            OriginFile::Lists(listed_entries(&file_of(vec![e]), |_| true).unwrap())
        };
        let cases = [
            (
                "declares it all",
                json!({ "bazaar": { "info": { "input": { "queryParams": params.clone() } } } }),
                Ownership::OriginAttested,
            ),
            (
                "declares it all, and more",
                json!({ "bazaar": { "info": { "input": {
                    "type": "http", "method": "GET", "queryParams": params.clone(),
                    "headers": { "x": "y" } } } } }),
                Ownership::OriginAttested,
            ),
            (
                "declares another value",
                json!({ "bazaar": { "info": { "input": { "queryParams": {
                    "q": { "type": "number" }, "n": { "type": "number" } } } } } }),
                Ownership::Unattested,
            ),
            (
                "declares part of it",
                json!({ "bazaar": { "info": { "input": { "queryParams": {
                    "q": { "type": "string" } } } } } }),
                Ownership::Unattested,
            ),
            (
                "declares something else",
                json!({ "other": 1 }),
                Ownership::Unattested,
            ),
        ];
        for (name, extensions, expected) in cases {
            let file = with_extensions(extensions);
            assert_eq!(ownership_from(&file, LISTING, &listing), expected, "{name}");
        }

        // The same schema adopted from the listing's own 402 needs no word.
        listing.extensions_provenance =
            Some(crate::discovery_terms::TermsProvenance::OriginResponse);
        listing.extensions_adopted = Some(vec!["/bazaar".to_string()]);
        let silent = OriginFile::Lists(listed_entries(&well_known(&[LISTING]), |_| true).unwrap());
        assert_eq!(
            ownership_from(&silent, LISTING, &listing),
            Ownership::OriginAttested,
            "adopted from the 402"
        );
    }

    /// The fila 1409 shape: a self-registered listing is published as attested
    /// only when its own origin declares the same terms for the same URL.
    #[tokio::test]
    async fn the_origin_decides_whether_a_self_registered_listing_is_its_own() {
        let elsewhere = Some(crate::discovery_security::FollowedRedirect {
            host: Some("elsewhere.example".to_string()),
            method_kept: true,
        });
        let big = format!(
            "{}{}",
            " ".repeat(WELL_KNOWN_MAX_BYTES),
            well_known(&[LISTING])
        );
        let other_recipient = {
            let mut a = accepts();
            a[0]["payTo"] = json!("0x000000000000000000000000000000000000dEaD");
            a
        };
        let cases: Vec<(&str, Origin, Ownership)> = vec![
            (
                "vouched for",
                Origin::new(200, &well_known(&[LISTING])),
                Ownership::OriginAttested,
            ),
            (
                "vouched for under another spelling of the URL",
                Origin::new(200, &well_known(&["https://SELLER.example./r"])),
                Ownership::OriginAttested,
            ),
            (
                "the entry pays someone else",
                Origin::new(
                    200,
                    &file_of(vec![json!({
                        "url": LISTING, "description": "exposure fixture", "accepts": other_recipient
                    })]),
                ),
                Ownership::Unattested,
            ),
            (
                "the entry describes something else",
                Origin::new(
                    200,
                    &file_of(vec![json!({
                        "url": LISTING, "description": "the real service", "accepts": accepts()
                    })]),
                ),
                Ownership::Unattested,
            ),
            (
                "the entry declares no description",
                Origin::new(
                    200,
                    &file_of(vec![json!({ "url": LISTING, "accepts": accepts() })]),
                ),
                Ownership::Unattested,
            ),
            (
                "the entry declares no recipient",
                Origin::new(
                    200,
                    &file_of(vec![
                        json!({ "url": LISTING, "description": "exposure fixture" }),
                    ]),
                ),
                Ownership::Unattested,
            ),
            (
                "only the bare URL",
                Origin::new(200, &file_of(vec![json!(LISTING)])),
                Ownership::Unattested,
            ),
            (
                "only the origin's root",
                Origin::new(200, &well_known(&["https://seller.example/"])),
                Ownership::Unattested,
            ),
            (
                "other URLs",
                Origin::new(200, &well_known(&["https://seller.example/x"])),
                Ownership::Unattested,
            ),
            (
                "the same path on another host",
                Origin::new(200, &well_known(&["https://other.example/r"])),
                Ownership::Unattested,
            ),
            (
                "no file",
                Origin::new(404, "not found"),
                Ownership::Unattested,
            ),
            (
                "a valid file behind a 404",
                Origin::new(404, &well_known(&[LISTING])),
                Ownership::Unattested,
            ),
            ("gone", Origin::new(410, ""), Ownership::Unattested),
            // JSON from the origin that lists nothing is the origin speaking
            // (refutation of #122, P3-3).
            (
                "an emptied file",
                Origin::new(200, "{}"),
                Ownership::Unattested,
            ),
            (
                "resources that are not a list",
                Origin::new(200, r#"{"resources":{}}"#),
                Ownership::Unattested,
            ),
            ("a JSON list", Origin::new(200, "[]"), Ownership::Unattested),
            // What a WAF or a CDN answers a bot: says nothing either way.
            (
                "a page, not a file",
                Origin::new(200, "<html>app</html>"),
                Ownership::Unknown,
            ),
            ("an empty answer", Origin::new(200, ""), Ownership::Unknown),
            ("forbidden", Origin::new(403, ""), Ownership::Unknown),
            ("unauthorized", Origin::new(401, ""), Ownership::Unknown),
            (
                "too large to be such a file",
                Origin::new(200, &big),
                Ownership::Unattested,
            ),
            (
                "served from another host",
                Origin {
                    redirect: elsewhere,
                    ..Origin::new(200, &well_known(&[LISTING]))
                },
                Ownership::Unattested,
            ),
            ("try later", Origin::new(503, ""), Ownership::Unknown),
            ("broken", Origin::new(500, ""), Ownership::Unknown),
            ("rate limited", Origin::new(429, ""), Ownership::Unknown),
            (
                "unreachable",
                Origin {
                    fail: true,
                    ..Origin::new(200, &well_known(&[LISTING]))
                },
                Ownership::Unknown,
            ),
        ];
        for (name, origin, want) in cases {
            let (_, got) = probed(&origin, DiscoverySource::SelfRegistered).await;
            assert_eq!(got, Some(want), "{name}");
            assert_eq!(origin.reads(), 1, "{name}");
        }
    }

    /// The registrant's metadata stands only where the origin says the same: a
    /// category decides admission downstream (Emporium), so it is never taken on
    /// the registrant's word alone.
    #[tokio::test]
    async fn the_category_provider_and_tags_need_the_origins_word_too() {
        let declared = |metadata: Value| {
            let mut listing = listing_from(DiscoverySource::SelfRegistered);
            listing.metadata = Some(serde_json::from_value(metadata).unwrap());
            listing
        };
        let file = |metadata: Value| {
            file_of(vec![json!({
                "url": LISTING, "description": "exposure fixture", "accepts": accepts(), "metadata": metadata
            })])
        };
        let origin_says =
            json!({ "category": "finance", "provider": "Seller", "tags": ["market-data", "fx"] });
        let cases = [
            (
                "the same",
                json!({ "category": "Finance", "provider": "seller", "tags": ["FX"] }),
                Ownership::OriginAttested,
            ),
            ("nothing named", json!({}), Ownership::OriginAttested),
            (
                "another category",
                json!({ "category": "news" }),
                Ownership::Unattested,
            ),
            (
                "another provider",
                json!({ "provider": "Impostor" }),
                Ownership::Unattested,
            ),
            (
                "a tag the origin does not use",
                json!({ "tags": ["fx", "casino"] }),
                Ownership::Unattested,
            ),
        ];
        for (name, listing_says, want) in cases {
            let origin = Origin::new(200, &file(origin_says.clone()));
            let (_, got) = probed_listing(&origin, declared(listing_says)).await;
            assert_eq!(got, Some(want), "{name}");
        }
        let silent = Origin::new(200, &well_known(&[LISTING]));
        let (_, got) = probed_listing(&silent, declared(json!({ "category": "finance" }))).await;
        assert_eq!(
            got,
            Some(Ownership::Unattested),
            "a category the origin does not declare"
        );
    }

    #[tokio::test]
    async fn only_listings_from_an_open_route_that_verified_alive_are_asked() {
        for source in [DiscoverySource::SelfRegistered, DiscoverySource::Settlement] {
            let origin = Origin::new(200, &well_known(&[LISTING]));
            let (_, got) = probed(&origin, source).await;
            assert_eq!(got, Some(Ownership::OriginAttested), "{source:?}");
            assert_eq!(origin.reads(), 1, "{source:?}");
        }
        for source in [DiscoverySource::Aggregated, DiscoverySource::Crawled] {
            let origin = Origin::new(200, &well_known(&[LISTING]));
            let (_, got) = probed(&origin, source).await;
            assert_eq!(got, None, "{source:?}");
            assert_eq!(origin.reads(), 0, "{source:?}");
        }
        let dead = Origin {
            alive: false,
            ..Origin::new(200, &well_known(&[LISTING]))
        };
        let (_, got) = probed(&dead, DiscoverySource::SelfRegistered).await;
        assert_eq!(got, None);
        assert_eq!(
            dead.reads(),
            0,
            "a listing that did not verify is not exposed either way"
        );
    }

    /// Only the canonical spelling of a URL is the origin's to vouch for: a
    /// record held under another one is not attested on it.
    #[tokio::test]
    async fn another_spelling_of_the_url_does_not_inherit_the_origins_word() {
        let spelling = "https://seller.example./r";
        let mut listing = listing_from(DiscoverySource::SelfRegistered);
        listing.url = url::Url::parse(spelling).unwrap();
        let origin = Origin::new(200, &well_known(&[LISTING]));
        let registry = DiscoveryRegistry::new();
        registry.update(listing).await.unwrap();
        let target = registry.probe_targets().await.remove(0);
        let health = registry.health();
        probe_and_record(&origin, &registry, &health, target).await;
        let got = health.snapshot().await.remove(spelling).unwrap().ownership;
        assert_eq!(got, Some(Ownership::Unattested));
        assert_eq!(origin.reads(), 0);
    }

    #[tokio::test]
    async fn an_origin_is_read_once_per_cache_window_for_all_its_listings() {
        let origin = Origin::new(200, &well_known(&[LISTING, "https://seller.example/s"]));
        let registry = DiscoveryRegistry::new();
        for path in ["/r", "/s"] {
            let mut listing = listing_of(path, None);
            listing.source = DiscoverySource::SelfRegistered;
            registry.register(listing).await.unwrap();
        }
        let health = registry.health();
        for _ in 0..2 {
            for target in registry.probe_targets().await {
                probe_and_record(&origin, &registry, &health, target).await;
            }
            read_wanted(&origin, &registry).await;
        }
        let snapshot = health.snapshot().await;
        for url in [LISTING, "https://seller.example/s"] {
            assert_eq!(
                snapshot[url].ownership,
                Some(Ownership::OriginAttested),
                "{url}"
            );
        }
        assert_eq!(origin.reads(), 1);
        assert!(health.wanted_origins().is_empty());
    }

    /// The probes never read the file: however many of an origin's listings
    /// are probed at once, each waits on the origin, and the tick reads it
    /// once, in a slot of its own (refutation of #122, P3-6). Read from the
    /// probes, three in flight read it three times.
    #[tokio::test]
    async fn listings_probed_at_once_never_read_their_origins_file() {
        let paths = ["/r", "/s", "/t"];
        let urls: Vec<String> = paths
            .iter()
            .map(|p| format!("https://seller.example{p}"))
            .collect();
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        let origin = Origin::new(200, &well_known(&refs));
        let registry = DiscoveryRegistry::new();
        for path in paths {
            let mut listing = listing_of(path, None);
            listing.source = DiscoverySource::SelfRegistered;
            registry.register(listing).await.unwrap();
        }
        let health = registry.health();
        let mut targets = registry.probe_targets().await;
        let (c, b, a) = (
            targets.pop().unwrap(),
            targets.pop().unwrap(),
            targets.pop().unwrap(),
        );
        tokio::join!(
            probe_and_record(&origin, &registry, &health, a),
            probe_and_record(&origin, &registry, &health, b),
            probe_and_record(&origin, &registry, &health, c),
        );
        assert_eq!(origin.reads(), 0, "a probe read the origin's file");
        assert_eq!(health.wanted_origins(), ["https://seller.example"]);

        read_wanted(&origin, &registry).await;
        assert_eq!(origin.reads(), 1);
        let snapshot = health.snapshot().await;
        for url in &urls {
            assert_eq!(
                snapshot[url.as_str()].ownership,
                Some(Ownership::OriginAttested),
                "{url}"
            );
        }
    }

    /// A refusal of the file holds its host off like a refused probe does,
    /// with the origin's own `Retry-After`, and the read waits while it lasts
    /// (refutation of #122, P3-6).
    #[tokio::test]
    async fn a_refused_read_of_the_file_holds_its_host_off() {
        let origin = Origin {
            retry_after: Some(600),
            ..Origin::new(429, "")
        };
        let (registry, got) = probed(&origin, DiscoverySource::SelfRegistered).await;
        assert_eq!(got, Some(Ownership::Unknown));
        let queue = registry.revalidation();
        let now = now_secs();
        assert!(
            queue
                .request(LISTING, RefreshReason::ListingStale, now)
                .await
        );
        assert!(
            queue.take_batch(10, now + 300).await.is_empty(),
            "a demanded probe went to a host that asked to be left alone"
        );

        // While it is held, an origin still waited on is not read again.
        let health = registry.health();
        health.want_origin("https://seller.example".to_string());
        read_wanted(&origin, &registry).await;
        assert_eq!(origin.reads(), 1, "read while its host was held off");
        assert_eq!(health.wanted_origins(), ["https://seller.example"]);
    }

    #[tokio::test]
    async fn a_failed_read_is_retried_sooner_than_an_answer() {
        let t = HealthTracker::new();
        let origin = "https://seller.example";
        let kept = || {
            [LISTING.to_string()]
                .into_iter()
                .collect::<HashSet<String>>()
        };
        let retry = crate::discovery_config::origin_proof_retry_secs();
        let listed = OriginFile::Lists(HashMap::new());
        t.cache_origin_file(origin, OriginFile::Failed, kept(), 1_000)
            .await;
        assert_eq!(
            t.cached_origin_file(origin, LISTING, 1_000 + retry - 1)
                .await,
            Some((OriginFile::Failed, 1_000))
        );
        assert_eq!(
            t.cached_origin_file(origin, LISTING, 1_000 + retry).await,
            None
        );
        t.cache_origin_file(origin, listed.clone(), kept(), 1_000)
            .await;
        let window = crate::discovery_config::origin_proof_cache_secs();
        assert!(window > retry);
        assert_eq!(
            t.cached_origin_file(origin, LISTING, 1_000 + window - 1)
                .await,
            Some((listed, 1_000))
        );
        assert_eq!(
            t.cached_origin_file(origin, LISTING, 1_000 + window).await,
            None
        );
    }

    /// A listing registered after its origin's file was read is not among the
    /// URLs that read kept, so it gets a read of its own.
    #[tokio::test]
    async fn a_read_answers_only_for_the_urls_it_kept() {
        let t = HealthTracker::new();
        let origin = "https://seller.example";
        let kept = [LISTING.to_string()].into_iter().collect();
        t.cache_origin_file(origin, OriginFile::Lists(HashMap::new()), kept, 1_000)
            .await;
        assert!(t.cached_origin_file(origin, LISTING, 1_001).await.is_some());
        assert!(t
            .cached_origin_file(origin, "https://seller.example/new", 1_001)
            .await
            .is_none());
    }

    /// What the cache holds is bounded by the catalog: a file listing tens of
    /// thousands of URLs keeps only the catalog's own on that origin, and a read
    /// that is no longer fresh is dropped when the next one is kept.
    #[tokio::test]
    async fn the_cache_holds_the_catalogs_share_of_a_file_and_nothing_stale() {
        let spam = |url: String| {
            json!({ "url": url, "description": "spam", "accepts": [
                { "network": "eip155:8453", "payTo": "0x000000000000000000000000000000000000dEaD" }
            ] })
        };
        let mut entries: Vec<Value> = (0..2_000)
            .map(|i| spam(format!("https://seller.example/spam/{i}")))
            .collect();
        entries.push(spam("https://elsewhere.example/r".to_string()));
        entries.push(entry(LISTING));
        let body = file_of(entries);
        assert!(
            body.len() < WELL_KNOWN_MAX_BYTES,
            "the fixture fits the cap"
        );
        let origin = Origin::new(200, &body);
        let (registry, got) = probed(&origin, DiscoverySource::SelfRegistered).await;
        assert_eq!(got, Some(Ownership::OriginAttested));
        let health = registry.health();
        {
            let files = health.origin_files.read().await;
            let cached = &files["https://seller.example"];
            match &cached.file {
                OriginFile::Lists(entries) => {
                    assert_eq!(entries.keys().collect::<Vec<_>>(), vec![LISTING]);
                }
                other => panic!("expected the file, got {other:?}"),
            }
            assert_eq!(cached.kept.len(), 1);
        }
        let window = crate::discovery_config::origin_proof_cache_secs();
        health
            .cache_origin_file(
                "https://other.example",
                OriginFile::Absent,
                HashSet::new(),
                now_secs() + window,
            )
            .await;
        let files = health.origin_files.read().await;
        assert!(
            !files.contains_key("https://seller.example"),
            "a stale read is dropped"
        );
        assert!(files.contains_key("https://other.example"));
    }

    /// The origin is scheme, host and port: the same host on another port is
    /// another origin, with a file of its own.
    #[tokio::test]
    async fn each_origin_is_read_on_its_own() {
        let port = "https://seller.example:8443/r";
        let origin = Origin::new(200, &well_known(&[LISTING, port]));
        let registry = DiscoveryRegistry::new();
        for path in ["/r", ":8443/r"] {
            let mut listing = listing_of(path, None);
            listing.source = DiscoverySource::SelfRegistered;
            registry.register(listing).await.unwrap();
        }
        let health = registry.health();
        for target in registry.probe_targets().await {
            probe_and_record(&origin, &registry, &health, target).await;
        }
        read_wanted(&origin, &registry).await;
        let snapshot = health.snapshot().await;
        for url in [LISTING, port] {
            assert_eq!(
                snapshot[url].ownership,
                Some(Ownership::OriginAttested),
                "{url}"
            );
        }
        assert_eq!(origin.reads(), 2, "one read per origin, not per host");
    }

    /// The file lives at the origin's root, whatever the listing's path: a
    /// tenant under `/tenant/a/` cannot vouch for itself with a file of its own.
    #[tokio::test]
    async fn the_file_is_read_at_the_origins_root() {
        let nested = "https://seller.example/tenant/a/r";
        let origin = Origin::new(200, &well_known(&[nested]));
        let mut listing = listing_of("/tenant/a/r", None);
        listing.source = DiscoverySource::SelfRegistered;
        let (_, got) = probed_listing(&origin, listing).await;
        assert_eq!(got, Some(Ownership::OriginAttested));
        assert_eq!(
            origin.reads(),
            1,
            "the one read was /.well-known/x402 at the root"
        );
    }

    /// A read that did not complete leaves the verdict the origin gave on the
    /// same listing standing while it is fresh -- as long as a verification
    /// lasts -- and no longer: past that, or on another listing at the URL, it
    /// is `unknown` (refutation of #122, P3-3 and P3-7).
    #[tokio::test]
    async fn a_read_that_did_not_complete_erases_only_a_verdict_no_longer_fresh() {
        async fn ownership(t: &HealthTracker) -> Option<Ownership> {
            t.snapshot().await.remove(LISTING).unwrap().ownership
        }
        let window = crate::discovery_terms::freshness_window_secs();
        let listing = listing_from(DiscoverySource::SelfRegistered);
        let t = HealthTracker::new();
        t.mark_verified(LISTING, ProbeMethod::Get).await;
        t.note_ownership(&listing, Ownership::Unknown, 1_000).await;
        assert_eq!(
            ownership(&t).await,
            Some(Ownership::Unknown),
            "nothing decided it yet"
        );
        t.dirty.store(false, Ordering::SeqCst);
        t.note_ownership(&listing, Ownership::OriginAttested, 1_000)
            .await;
        assert!(
            t.dirty.load(Ordering::SeqCst),
            "a new verdict is persisted with the overlay"
        );
        t.note_ownership(&listing, Ownership::Unknown, 1_000 + window - 1)
            .await;
        assert_eq!(ownership(&t).await, Some(Ownership::OriginAttested));
        t.note_ownership(&listing, Ownership::Unknown, 1_000 + window)
            .await;
        assert_eq!(
            ownership(&t).await,
            Some(Ownership::Unknown),
            "a verdict nothing confirmed for a whole window stood"
        );

        t.note_ownership(&listing, Ownership::OriginAttested, 5_000_000)
            .await;
        t.note_ownership(&listing, Ownership::Unattested, 5_000_001)
            .await;
        assert_eq!(
            ownership(&t).await,
            Some(Ownership::Unattested),
            "a read that completed does"
        );

        // Another listing at the same URL: the verdict on the old one does
        // not stand for it, even unconfirmed.
        t.note_ownership(&listing, Ownership::OriginAttested, 6_000_000)
            .await;
        let mut stranger = listing.clone();
        stranger.description = "a stranger's service".to_string();
        t.note_ownership(&stranger, Ownership::Unknown, 6_000_001)
            .await;
        assert_eq!(ownership(&t).await, Some(Ownership::Unknown));
    }

    /// An origin that empties its file takes its word back: `{}` is the origin
    /// speaking, not a WAF (refutation of #122, P3-3).
    #[tokio::test]
    async fn an_emptied_file_takes_the_word_back() {
        let (registry, got) = probed(
            &Origin::new(200, &well_known(&[LISTING])),
            DiscoverySource::SelfRegistered,
        )
        .await;
        assert_eq!(got, Some(Ownership::OriginAttested));
        let health = registry.health();
        // The cache window passes.
        health.origin_files.write().await.clear();
        let emptied = Origin::new(200, "{}");
        let target = registry.probe_targets().await.remove(0);
        probe_and_record(&emptied, &registry, &health, target).await;
        read_wanted(&emptied, &registry).await;
        assert_eq!(emptied.reads(), 1);
        assert_eq!(
            health.snapshot().await[LISTING].ownership,
            Some(Ownership::Unattested)
        );
    }

    /// The verdict is about the listing it judged, not the URL: a listing
    /// deleted and registered again by somebody else, with content of their
    /// own, does not wear the old one's until the next probe -- not in the
    /// listing, not in phase 2. The same listing registered again is the same
    /// listing (refutation of #122, P3-7).
    #[tokio::test]
    async fn a_listing_registered_again_does_not_wear_the_old_ones_verdict() {
        let (registry, got) = probed(
            &Origin::new(200, &well_known(&[LISTING])),
            DiscoverySource::SelfRegistered,
        )
        .await;
        assert_eq!(got, Some(Ownership::OriginAttested));
        let shown = |r: crate::types_v2::DiscoveryResponse| {
            r.items
                .first()
                .and_then(|l| l.health.as_ref())
                .and_then(|h| h.ownership)
        };
        assert_eq!(
            shown(registry.list(10, 0, None).await),
            Some(Ownership::OriginAttested)
        );

        registry.unregister(LISTING).await.unwrap();
        let mut stranger = listing_from(DiscoverySource::SelfRegistered);
        stranger.description = "a stranger's service".to_string();
        registry.register(stranger).await.unwrap();
        assert_eq!(shown(registry.list(10, 0, None).await), None);
        {
            let _on = OriginProofSwitch::set(true);
            assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
        }

        registry.unregister(LISTING).await.unwrap();
        registry
            .register(listing_from(DiscoverySource::SelfRegistered))
            .await
            .unwrap();
        assert_eq!(
            shown(registry.list(10, 0, None).await),
            Some(Ownership::OriginAttested),
            "the same listing registered again"
        );
    }

    /// Phase 1 hides nothing; phase 2 exposes a listing from an open route only
    /// with its origin's word, and leaves every other source as it was.
    #[tokio::test]
    async fn the_switch_hides_only_unattested_listings_from_open_routes() {
        let attested = Origin::new(200, &well_known(&[LISTING]));
        let unattested = Origin::new(404, "");
        let failed = Origin::new(503, "");
        let settled = Origin::new(404, "");
        let aggregated = Origin::new(404, "");
        let (r_attested, _) = probed(&attested, DiscoverySource::SelfRegistered).await;
        let (r_unattested, _) = probed(&unattested, DiscoverySource::SelfRegistered).await;
        let (r_failed, _) = probed(&failed, DiscoverySource::SelfRegistered).await;
        let (r_settled, _) = probed(&settled, DiscoverySource::Settlement).await;
        let (r_aggregated, _) = probed(&aggregated, DiscoverySource::Aggregated).await;
        async fn total(r: &DiscoveryRegistry) -> u32 {
            r.list(10, 0, None).await.pagination.total
        }
        {
            let _off = OriginProofSwitch::set(false);
            for (name, r) in [
                ("attested", &r_attested),
                ("unattested", &r_unattested),
                ("failed", &r_failed),
                ("settled", &r_settled),
                ("aggregated", &r_aggregated),
            ] {
                assert_eq!(total(r).await, 1, "phase 1, {name}");
            }
        }
        let _on = OriginProofSwitch::set(true);
        assert_eq!(total(&r_attested).await, 1);
        assert_eq!(total(&r_unattested).await, 0);
        assert_eq!(total(&r_failed).await, 0, "unknown is not attested");
        assert_eq!(
            total(&r_settled).await,
            0,
            "a settlement takes a URL from anyone too"
        );
        assert_eq!(total(&r_aggregated).await, 1, "another source is not asked");
    }

    /// The verdict is the prober's alone: a registrant that sends one in its
    /// body has it stripped, and the switch still hides the listing.
    #[tokio::test]
    async fn a_registrant_cannot_vouch_for_itself() {
        let registry = DiscoveryRegistry::new();
        let mut listing = listing_from(DiscoverySource::SelfRegistered);
        listing.health = Some(HealthState {
            status: HealthStatus::Alive,
            last_checked: Some(now_secs()),
            http_status: Some(402),
            latency_ms: None,
            uptime_bps: None,
            probe_count: None,
            probe_method: None,
            quarantine_reason: None,
            verified_at: Some(now_secs()),
            verified_by: Some(VerifiedBy::X402Challenge),
            ownership: Some(Ownership::OriginAttested),
            ownership_basis: None,
            ownership_read_at: None,
        });
        registry.register(listing).await.unwrap();
        assert_eq!(registry.get(LISTING).await.unwrap().health, None);
        registry
            .health()
            .mark_verified(LISTING, ProbeMethod::Get)
            .await;
        let _on = OriginProofSwitch::set(true);
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
    }

    #[test]
    fn the_verdict_survives_the_overlay_and_older_records_read_without_it() {
        let old: HealthRecord = serde_json::from_value(json!({ "status": "alive" })).unwrap();
        assert_eq!(old.ownership, None);
        let mut rec = old.clone();
        rec.ownership = Some(Ownership::OriginAttested);
        let written = serde_json::to_value(&rec).unwrap();
        assert_eq!(written["ownership"], "origin-attested");
        let read: HealthRecord = serde_json::from_value(written).unwrap();
        assert_eq!(read.ownership, Some(Ownership::OriginAttested));
        assert_eq!(
            serde_json::to_value(read.to_state()).unwrap()["ownership"],
            "origin-attested"
        );
        for (v, s) in [
            (Ownership::Unattested, "unattested"),
            (Ownership::Unknown, "unknown"),
        ] {
            assert_eq!(serde_json::to_value(v).unwrap(), s);
        }
        assert!(serde_json::to_value(old.to_state())
            .unwrap()
            .get("ownership")
            .is_none());
    }

    // ------------------------------------------------------------------------
    // X402-PRECIOS: the live 402 is the price, and the seller can say so
    // ------------------------------------------------------------------------

    const PRICE_PAYEE: &str = "0xe4dc963c56979E0260fc146b87eE24F18220e545";
    const PRICE_OTHER: &str = "0x000000000000000000000000000000000000dEaD";
    const PRICE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";

    /// One `exact` USDC offer on Base, as the catalog holds it.
    fn priced(amount: &str, pay_to: &str) -> CatalogPaymentOption {
        normalize_declared_option(DeclaredPaymentOption {
            scheme: Some("exact".to_string()),
            network: Some("base".to_string()),
            asset: Some(PRICE_USDC.to_string()),
            amount: Some(json!(amount)),
            pay_to: Some(pay_to.to_string()),
            max_timeout_seconds: Some(60),
            ..Default::default()
        })
        .expect("fixture option must normalize")
    }

    /// The same offer as an origin's 402 spells it.
    fn quoted(amount: &str, pay_to: &str) -> Value {
        json!({
            "scheme": "exact",
            "network": "eip155:8453",
            "asset": PRICE_USDC,
            "amount": amount,
            "payTo": pay_to,
            "maxTimeoutSeconds": 60
        })
    }

    fn quote(options: &[Value]) -> Value {
        json!({ "x402Version": 2, "accepts": options })
    }

    /// A self-registered listing at `seller.example/r` listed at `amount`.
    fn listed_at(amount: &str) -> crate::types_v2::DiscoveryResource {
        let mut listing = registered(None);
        listing.accepts = vec![priced(amount, PRICE_PAYEE)];
        listing
    }

    fn amounts(listing: &crate::types_v2::DiscoveryResource) -> Vec<String> {
        listing
            .accepts
            .iter()
            .map(|o| o.amount.to_string())
            .collect()
    }

    /// The P0 report of 2026-11-22: listed at 0.002, its 402 asks 0.003. One
    /// probe later the catalog lists what the 402 asks, says when it learned
    /// it, and the reading agrees with the listing.
    #[tokio::test]
    async fn a_repriced_402_moves_the_listed_amount_and_the_listing_reads_fresh() {
        let says = Says::header(&quote(&[quoted("3000", PRICE_PAYEE)]));
        let (registry, held) = probed_times(listed_at("2000"), &says, 1).await;
        assert_eq!(amounts(&held), ["3000"], "the listing kept the old price");
        assert!(held.price_adopted_at.is_some());
        assert!(held.accepts[0]
            .pay_to
            .to_string()
            .eq_ignore_ascii_case(PRICE_PAYEE));

        let listed = registry.list(10, 0, None).await.items.remove(0);
        assert_eq!(listed.price_freshness.as_deref(), Some("fresh"));
        assert_eq!(amounts(&listed), ["3000"]);
        assert_eq!(
            serde_json::to_value(&listed).unwrap()["priceAdoptedAt"],
            json!(held.price_adopted_at)
        );
    }

    /// A 402 that pays somebody else is the drift check's business: it holds
    /// the listing, and no amount of it is taken.
    #[tokio::test]
    async fn a_402_that_pays_another_recipient_moves_no_price() {
        let says = Says::header(&quote(&[quoted("3000", PRICE_OTHER)]));
        let (registry, held) = probed_times(listed_at("2000"), &says, 1).await;
        assert_eq!(amounts(&held), ["2000"]);
        assert!(held.price_adopted_at.is_none());
        assert_eq!(
            status_of(&registry.health(), held.url.as_str()).await,
            HealthStatus::Quarantined
        );
    }

    /// When the header and the body quote different amounts there is no one
    /// price to take.
    #[tokio::test]
    async fn a_402_whose_transports_disagree_moves_no_price() {
        let says = Says {
            header: Some(header_of(&quote(&[quoted("3000", PRICE_PAYEE)]))),
            body: quote(&[quoted("4000", PRICE_PAYEE)]).to_string(),
            redirect: None,
            only: None,
        };
        let (_registry, held) = probed_times(listed_at("2000"), &says, 1).await;
        assert_eq!(amounts(&held), ["2000"]);
    }

    /// An x402 v1 body repeating the base offer, as a seller serves it next to
    /// an x402 v2 `PAYMENT-REQUIRED` header for v1 clients.
    fn v1_body(amount: &str) -> Value {
        json!({
            "x402Version": 1,
            "accepts": [{
                "scheme": "exact",
                "network": "base",
                "asset": PRICE_USDC,
                "maxAmountRequired": amount,
                "payTo": PRICE_PAYEE,
                "maxTimeoutSeconds": 60
            }]
        })
    }

    /// The header makes both offers at `header_amount`; the body repeats the
    /// base one, in x402 v1, at `body_amount`.
    fn v2_header_and_v1_body(header_amount: &str, body_amount: &str) -> Says {
        Says {
            header: Some(header_of(&quote(&[
                quoted(header_amount, PRICE_PAYEE),
                quoted_on(CELO, header_amount, PRICE_PAYEE),
            ]))),
            body: v1_body(body_amount).to_string(),
            redirect: None,
            only: None,
        }
    }

    fn listed_on_base_and_celo_at(amount: &str) -> crate::types_v2::DiscoveryResource {
        let mut listing = registered(None);
        listing.accepts = vec![
            priced_on("base", amount, PRICE_PAYEE),
            priced_on("celo", amount, PRICE_PAYEE),
        ];
        listing
    }

    /// The 2026-11-28 shape: an x402 v2 header making every offer and an x402
    /// v1 body repeating one of them at the same amount. One price, told twice:
    /// the listing moves to it and reads fresh, and the body is still kept as
    /// evidence of what it said.
    #[tokio::test]
    async fn a_v1_body_that_repeats_one_header_offer_at_the_same_price_moves_the_listing() {
        let says = v2_header_and_v1_body("3000", "3000");
        let (registry, held) = probed_times(listed_on_base_and_celo_at("2000"), &says, 1).await;
        assert_eq!(
            amounts(&held),
            ["3000", "3000"],
            "the listing kept the old price"
        );
        assert!(held.price_adopted_at.is_some());

        let listed = registry.list(10, 0, None).await.items.remove(0);
        assert_eq!(listed.price_freshness.as_deref(), Some("fresh"));
        let observed = registry.terms().get(held.url.as_str()).await.unwrap();
        let body = observed.conflict.expect("the body differs, and is kept");
        assert_eq!(body.x402_version, Some(1));
        assert_eq!(body.accepts.len(), 1);
    }

    /// The same shape with the body quoting the base offer at another amount:
    /// two prices, and neither is taken.
    #[tokio::test]
    async fn a_v1_body_that_quotes_a_header_offer_at_another_price_moves_nothing() {
        let says = v2_header_and_v1_body("3000", "4000");
        let (_registry, held) = probed_times(listed_on_base_and_celo_at("2000"), &says, 1).await;
        assert_eq!(amounts(&held), ["2000", "2000"]);
        assert!(held.price_adopted_at.is_none());
    }

    /// An aggregated copy is its feed's: the next import would put the feed's
    /// amount back, so the prober leaves it to the feed.
    #[tokio::test]
    async fn an_aggregated_copy_keeps_its_source_amount() {
        let mut copy = listing_of("/r", None);
        copy.accepts = vec![priced("2000", PRICE_PAYEE)];
        assert_ne!(
            copy.source,
            crate::types_v2::DiscoverySource::SelfRegistered
        );
        let says = Says::header(&quote(&[quoted("3000", PRICE_PAYEE)]));
        let (_registry, held) = probed_times(copy, &says, 1).await;
        assert_eq!(amounts(&held), ["2000"]);
    }

    /// What a build without adoption left behind: a current reading that
    /// contradicts the listing. It is queued as a conflict, and the first
    /// revalidation resolves it.
    #[tokio::test]
    async fn a_conflict_is_resolved_by_its_first_revalidation() {
        let registry = DiscoveryRegistry::new();
        let listing = listed_at("2000");
        let url = listing.url.to_string();
        registry.register(listing).await.unwrap();
        let held = registry.get(&url).await.unwrap();
        let now = now_secs();
        registry
            .terms()
            .record(
                &url,
                ObservedTerms {
                    accepts: vec![priced("3000", PRICE_PAYEE)],
                    observed_at: now,
                    context: ObservationContext::anonymous("GET", "http"),
                    phase: ObservationPhase::Verification,
                    provenance: TermsProvenance::OriginResponse,
                    transport: TermsTransport::Header,
                    x402_version: Some(2),
                    http_status: Some(402),
                    content_hash: Some(held.content_fingerprint()),
                    conflict: None,
                    rejected: BTreeMap::new(),
                    truncated: false,
                },
            )
            .await;
        let window = crate::discovery_terms::freshness_window_secs();
        let freshness = |r: &crate::types_v2::DiscoveryResource, o: Option<ObservedTerms>| {
            crate::discovery_terms::assess_freshness(r, o.as_ref(), now_secs(), window)
        };
        assert_eq!(
            freshness(&held, registry.terms().get(&url).await),
            crate::discovery_terms::PriceFreshness::Conflict
        );

        let queue = registry.revalidation();
        assert!(queue.request(&url, RefreshReason::Conflict, now).await);
        let batch = queue.take_batch(10, now).await;
        assert_eq!(batch, vec![(url.clone(), RefreshReason::Conflict)]);
        let target = registry.probe_targets().await.remove(0);
        let says = Says::header(&quote(&[quoted("3000", PRICE_PAYEE)]));
        probe_and_record(&says, &registry, &registry.health(), target).await;

        let held = registry.get(&url).await.unwrap();
        assert_eq!(amounts(&held), ["3000"]);
        assert_eq!(
            freshness(&held, registry.terms().get(&url).await),
            crate::discovery_terms::PriceFreshness::Fresh
        );
    }

    /// The sweep takes due targets in the order `probe_targets` gives them:
    /// a conflict before a listing nothing has read, and that before a fresh
    /// one.
    #[tokio::test]
    async fn the_sweep_takes_a_conflict_first() {
        let registry = DiscoveryRegistry::new();
        let mut urls = Vec::new();
        for path in ["/fresh", "/unknown", "/conflict"] {
            let mut listing = listed_at("2000");
            listing.url = url::Url::parse(&format!("https://seller.example{path}")).unwrap();
            urls.push(listing.url.to_string());
            registry.register(listing).await.unwrap();
        }
        let now = now_secs();
        for (url, amount) in [(&urls[0], "2000"), (&urls[2], "3000")] {
            let held = registry.get(url).await.unwrap();
            registry
                .terms()
                .record(
                    url,
                    ObservedTerms {
                        accepts: vec![priced(amount, PRICE_PAYEE)],
                        observed_at: now,
                        context: ObservationContext::anonymous("GET", "http"),
                        phase: ObservationPhase::Verification,
                        provenance: TermsProvenance::OriginResponse,
                        transport: TermsTransport::Header,
                        x402_version: Some(2),
                        http_status: Some(402),
                        content_hash: Some(held.content_fingerprint()),
                        conflict: None,
                        rejected: BTreeMap::new(),
                        truncated: false,
                    },
                )
                .await;
        }
        let order: Vec<String> = registry
            .probe_targets()
            .await
            .into_iter()
            .map(|t| t.url.to_string())
            .collect();
        assert_eq!(order, [urls[2].clone(), urls[1].clone(), urls[0].clone()]);
    }

    /// The sweep's cadence, and what one pass of the measured catalog costs
    /// under the per-host limit. Every listing is due at once (an empty
    /// tracker), and each tick admits what `plan_tick` admits: at most the
    /// tick's budget, at most `MAX_PER_HOST_PER_TICK` request slots a host.
    /// The catalog is the one exposed on 2026-11-22, host by host, anonymized
    /// (`tests/fixtures/bazaar/host-request-slots-2026-11-22.json`).
    #[test]
    fn the_measured_catalog_is_swept_in_six_hours_and_eight_minutes() {
        assert_eq!(
            alive_reprobe_secs(),
            6 * 3600,
            "the price sweep is six hours"
        );
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/bazaar/host-request-slots-2026-11-22.json"
        ))
        .unwrap();
        let mut targets = Vec::new();
        for (h, slots) in fixture["hosts"].as_array().unwrap().iter().enumerate() {
            let (one, two) = (slots[0].as_u64().unwrap(), slots[1].as_u64().unwrap());
            for i in 0..one {
                targets.push(target(&format!("https://h{h}.example/g{i}"), get()));
            }
            for i in 0..two {
                targets.push(target(
                    &format!("https://h{h}.example/u{i}"),
                    ProbeRequest::Undeclared,
                ));
            }
        }
        assert_eq!(targets.len(), 3_043);
        let tracker = HealthTracker::new();
        let budget = crate::discovery_config::health_budget_per_tick();
        let mut ticks = 0u64;
        while !targets.is_empty() {
            ticks += 1;
            let plan = plan_tick(&tracker, targets.clone(), vec![], vec![], budget, 1_000);
            let spent: usize = plan.probes.iter().map(ProbeTarget::slots).sum();
            assert!(spent <= budget, "tick {ticks} spent {spent} of {budget}");
            let mut per_host: HashMap<String, usize> = HashMap::new();
            for p in &plan.probes {
                *per_host
                    .entry(p.url.host_str().unwrap().to_string())
                    .or_default() += p.slots();
            }
            assert!(per_host.values().all(|&n| n <= MAX_PER_HOST_PER_TICK));
            assert!(!plan.probes.is_empty(), "a tick admitted nothing");
            let probed: HashSet<String> = plan.probes.iter().map(|p| p.url.to_string()).collect();
            targets.retain(|t| !probed.contains(t.url.as_str()));
        }
        let tick_secs = crate::discovery_config::health_tick_secs();
        println!(
            "one pass of the measured catalog: {ticks} ticks of {tick_secs}s = {}h{:02}m",
            ticks * tick_secs / 3600,
            ticks * tick_secs % 3600 / 60
        );
        // Bounded by the largest host: 368 listings that declare no method,
        // two slots each, one probe a tick.
        assert_eq!(ticks, 368);
    }

    // --- re-registration ---------------------------------------------------

    /// An `exact` USDC-shaped offer on `network` (v1 name) paying `pay_to`.
    fn priced_on(network: &str, amount: &str, pay_to: &str) -> CatalogPaymentOption {
        normalize_declared_option(DeclaredPaymentOption {
            scheme: Some("exact".to_string()),
            network: Some(network.to_string()),
            asset: Some(PRICE_USDC.to_string()),
            amount: Some(json!(amount)),
            pay_to: Some(pay_to.to_string()),
            max_timeout_seconds: Some(60),
            ..Default::default()
        })
        .expect("fixture option must normalize")
    }

    /// A registry holding the listing at `seller.example/r` with `accepts`.
    async fn holding(
        accepts: Vec<CatalogPaymentOption>,
    ) -> (
        DiscoveryRegistry,
        String,
        crate::types_v2::DiscoveryResource,
    ) {
        let registry = DiscoveryRegistry::new();
        let mut listing = registered(None);
        listing.accepts = accepts;
        let key = listing.url.to_string();
        registry.register(listing.clone()).await.unwrap();
        (registry, key, listing)
    }

    /// An option the live 402 no longer makes is dropped by re-registering
    /// without it.
    #[tokio::test]
    async fn a_reregistration_drops_an_option_its_402_no_longer_makes() {
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "32000", PRICE_PAYEE),
            priced_on("celo", "32000", PRICE_PAYEE),
        ])
        .await;
        submitted.accepts = vec![priced_on("base", "16000", PRICE_PAYEE)];
        let origin = Quotes::new(402, quote(&[quoted("16000", PRICE_PAYEE)]));
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Ok(Reregistered::Updated)
        );
        let held = registry.get(&key).await.unwrap();
        assert_eq!(held.accepts.len(), 1);
        assert_eq!(amounts(&held), ["16000"]);
        // Celo left the drift baseline: the listing is probed against the
        // new one.
        assert!(registry.revalidation().is_pending(&key).await);
    }

    /// The same recipient on another network -- a testnet listing whose 402
    /// now quotes mainnet -- is a change the live 402 verifies.
    #[tokio::test]
    async fn a_reregistration_moves_an_offer_to_another_network_for_the_same_recipient() {
        let (registry, key, mut submitted) =
            holding(vec![priced_on("base-sepolia", "3000", PRICE_PAYEE)]).await;
        submitted.accepts = vec![priced_on("base", "5000", PRICE_PAYEE)];
        let origin = Quotes::new(402, quote(&[quoted("5000", PRICE_PAYEE)]));
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Ok(Reregistered::Updated)
        );
        let held = registry.get(&key).await.unwrap();
        assert_eq!(held.accepts[0].network.to_string(), "eip155:8453");
        assert_eq!(amounts(&held), ["5000"]);
    }

    /// An origin that answers `status` (with `challenge` in the header when it
    /// is a 402) and counts what it was sent.
    struct Quotes {
        status: u16,
        challenge: Value,
        sent: std::sync::atomic::AtomicUsize,
    }

    impl Quotes {
        fn new(status: u16, challenge: Value) -> Self {
            Self {
                status,
                challenge,
                sent: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn sent(&self) -> usize {
            self.sent.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ProbeTransport for Quotes {
        async fn send(
            &self,
            _url: &url::Url,
            _method: ProbeMethod,
            _body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            self.sent.fetch_add(1, Ordering::SeqCst);
            let mut response = axum::http::Response::builder().status(self.status);
            if self.status == 402 {
                response = response.header("payment-required", header_of(&self.challenge));
            }
            Ok(reqwest::Response::from(
                response.body(String::from("{}")).unwrap(),
            ))
        }

        async fn send_mcp(
            &self,
            _url: &url::Url,
            _body: &str,
            _session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no MCP here".to_string()))
        }
    }

    /// A registry holding `listed_at("2000")`, its key, and a submission of
    /// the same listing at `amount` to `pay_to` with a new description.
    async fn reregistration(
        amount: &str,
        pay_to: &str,
    ) -> (
        DiscoveryRegistry,
        String,
        crate::types_v2::DiscoveryResource,
    ) {
        let registry = DiscoveryRegistry::new();
        let listing = listed_at("2000");
        let key = listing.url.to_string();
        registry.register(listing.clone()).await.unwrap();
        let mut submitted = listing;
        submitted.accepts = vec![priced(amount, pay_to)];
        submitted.description = "the seller's own words, revised".to_string();
        (registry, key, submitted)
    }

    /// The terms move to what the live 402 makes; nothing else of the
    /// submission is taken.
    #[tokio::test]
    async fn a_reregistration_that_matches_the_live_402_updates_its_terms_and_nothing_else() {
        let (registry, key, mut submitted) = reregistration("3000", PRICE_PAYEE).await;
        submitted.metadata = Some(
            serde_json::from_value(json!({ "category": "other", "tags": ["rewritten"] })).unwrap(),
        );
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        let outcome = reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
        assert_eq!(outcome, Ok(Reregistered::Updated));
        assert_eq!(origin.sent(), 1, "one read of the URL");
        // An amount is not the drift baseline: nothing is queued for it here.
        assert!(!registry.revalidation().is_pending(&key).await);

        let held = registry.get(&key).await.unwrap();
        assert_eq!(amounts(&held), ["3000"]);
        assert_eq!(
            held.description, "exposure fixture",
            "a re-registration rewrote the description"
        );
        assert_eq!(
            serde_json::to_value(&held.metadata).unwrap(),
            serde_json::to_value(&listed_at("2000").metadata).unwrap(),
            "a re-registration rewrote the metadata"
        );
        // The reading that matched dates the price at once on the owner.
        let window = crate::discovery_terms::freshness_window_secs();
        assert_eq!(
            crate::discovery_terms::assess_freshness(
                &held,
                registry.terms().get(&key).await.as_ref(),
                now_secs(),
                window
            ),
            crate::discovery_terms::PriceFreshness::Fresh
        );
    }

    #[tokio::test]
    async fn a_reregistration_that_does_not_match_is_refused_with_the_live_amount() {
        let (registry, key, submitted) = reregistration("2500", PRICE_PAYEE).await;
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        let outcome = reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
        let Err(ReregisterRefusal::Mismatch(mismatches)) = outcome else {
            panic!("expected a mismatch, got {outcome:?}");
        };
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].amount, "2500");
        assert_eq!(mismatches[0].live_amount.as_deref(), Some("3000"));
        let held = registry.get(&key).await.unwrap();
        assert_eq!(amounts(&held), ["2000"], "a refused re-registration wrote");
        assert_eq!(held.description, "exposure fixture");
    }

    /// Who is paid never changes by re-registration -- and the origin is not
    /// even asked.
    #[tokio::test]
    async fn a_reregistration_cannot_change_who_is_paid() {
        let (registry, key, submitted) = reregistration("3000", PRICE_OTHER).await;
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_OTHER)]));
        let outcome = reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
        assert!(
            matches!(outcome, Err(ReregisterRefusal::RecipientChange { .. })),
            "{outcome:?}"
        );
        assert_eq!(origin.sent(), 0);
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);
    }

    /// A 402 that also pays an undeclared recipient on the declared network
    /// fails the drift check against the submission.
    #[tokio::test]
    async fn a_reregistration_against_a_402_paying_someone_else_too_is_refused() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let origin = Quotes::new(
            402,
            quote(&[quoted("3000", PRICE_PAYEE), quoted("3000", PRICE_OTHER)]),
        );
        let outcome = reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
        assert_eq!(outcome, Err(ReregisterRefusal::UndeclaredLiveRecipient));
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);
    }

    #[tokio::test]
    async fn a_reregistration_needs_a_live_402_and_waits_out_its_cooldown() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let gone = Quotes::new(200, Value::Null);
        assert_eq!(
            reregister_through(&gone, &registry, &key, submitted.clone(), 1_000, true).await,
            Err(ReregisterRefusal::NoLiveChallenge {
                http_status: Some(200)
            })
        );
        // The refused attempt spent the URL's slot: the next read waits.
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        let cooldown = crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted.clone(), 1_010, true).await,
            Err(ReregisterRefusal::TooSoon {
                retry_after_secs: cooldown - 10
            })
        );
        assert_eq!(origin.sent(), 0);
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000 + cooldown, true).await,
            Ok(Reregistered::Updated)
        );
    }

    /// A replica that does not run the prober updates the listing and asks
    /// the owner to read it; it writes no observation of its own.
    #[tokio::test]
    async fn a_reregistration_on_another_replica_asks_the_owner_to_read_it() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        let outcome = reregister_through(&origin, &registry, &key, submitted, 1_000, false).await;
        assert_eq!(outcome, Ok(Reregistered::Updated));
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["3000"]);
        assert!(registry.terms().get(&key).await.is_none());
        assert!(registry.revalidation().is_pending(&key).await);
    }

    /// Re-registering the listed terms writes nothing, whatever else the
    /// submission says.
    #[tokio::test]
    async fn a_reregistration_of_what_is_listed_changes_nothing() {
        let (registry, key, submitted) = reregistration("2000", PRICE_PAYEE).await;
        assert_ne!(submitted.description, "exposure fixture");
        let origin = Quotes::new(402, quote(&[quoted("2000", PRICE_PAYEE)]));
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Ok(Reregistered::Unchanged)
        );
    }

    /// Every code a re-registration answers with is in each document that
    /// lists them -- `/docs` (`src/openapi.rs`), `skill.md` (and through it
    /// `llms-full.txt`) and `docs/BAZAAR_DISCOVERY.md` -- so a new refusal
    /// cannot ship undocumented. `NotListed` answers the plain `404` of a URL
    /// that is not held, with no code.
    #[test]
    fn every_reregistration_refusal_code_is_documented() {
        let refusals = [
            ReregisterRefusal::TooSoon {
                retry_after_secs: 1,
            },
            ReregisterRefusal::NotListed,
            ReregisterRefusal::FeedCopy {
                source: DiscoverySource::Aggregated,
            },
            ReregisterRefusal::Held,
            ReregisterRefusal::RecipientChange {
                pay_to: String::new(),
            },
            ReregisterRefusal::NoLiveChallenge { http_status: None },
            ReregisterRefusal::ConflictingLive402,
            ReregisterRefusal::UndeclaredLiveRecipient,
            ReregisterRefusal::Mismatch(Vec::new()),
            ReregisterRefusal::OmitsLiveOffer(Vec::new()),
        ];
        // A variant added later does not compile here until this match names
        // it, next to the list above.
        for refusal in &refusals {
            match refusal {
                ReregisterRefusal::TooSoon { .. }
                | ReregisterRefusal::NotListed
                | ReregisterRefusal::FeedCopy { .. }
                | ReregisterRefusal::Held
                | ReregisterRefusal::RecipientChange { .. }
                | ReregisterRefusal::NoLiveChallenge { .. }
                | ReregisterRefusal::ConflictingLive402
                | ReregisterRefusal::UndeclaredLiveRecipient
                | ReregisterRefusal::Mismatch(_)
                | ReregisterRefusal::OmitsLiveOffer(_) => {}
            }
        }
        let documents = [
            ("src/openapi.rs", include_str!("openapi.rs")),
            ("static/skill.md", include_str!("../static/skill.md")),
            (
                "docs/BAZAAR_DISCOVERY.md",
                include_str!("../docs/BAZAAR_DISCOVERY.md"),
            ),
        ];
        for refusal in refusals
            .iter()
            .filter(|r| **r != ReregisterRefusal::NotListed)
        {
            let code = format!("`{}`", refusal.code());
            for (path, text) in documents {
                assert!(text.contains(&code), "{path} does not list {code}");
            }
        }
    }

    const CELO: &str = "eip155:42220";

    /// [`quoted`] on another network (CAIP-2).
    fn quoted_on(network: &str, amount: &str, pay_to: &str) -> Value {
        let mut option = quoted(amount, pay_to);
        option["network"] = json!(network);
        option
    }

    /// One probe of the only listing `registry` holds, through `transport`.
    async fn probe_held_listing<T: ProbeTransport>(registry: &DiscoveryRegistry, transport: &T) {
        let target = registry.probe_targets().await.remove(0);
        probe_and_record(transport, registry, &registry.health(), target).await;
    }

    async fn exposed(registry: &DiscoveryRegistry) -> usize {
        registry.list(10, 0, None).await.items.len()
    }

    /// A listing that declares one recipient on Base and on Celo, whose 402
    /// now pays somebody else on Celo, before the prober has seen it. A
    /// re-registration that leaves Celo out is still judged against the
    /// listing, which declares Celo: the 402 drifted, nothing is written, and
    /// the prober's next look holds the listing on the baseline it still has.
    #[tokio::test]
    async fn a_reregistration_that_leaves_out_a_drifted_network_is_refused() {
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_on("celo", "2000", PRICE_PAYEE),
        ])
        .await;
        let clean = quote(&[
            quoted("2000", PRICE_PAYEE),
            quoted_on(CELO, "2000", PRICE_PAYEE),
        ]);
        probe_held_listing(&registry, &Says::header(&clean)).await;
        assert_eq!(
            exposed(&registry).await,
            1,
            "the fixture listing is not exposed"
        );

        let drifted = quote(&[
            quoted("2000", PRICE_PAYEE),
            quoted_on(CELO, "2000", PRICE_OTHER),
        ]);
        submitted.accepts = vec![priced_on("base", "2000", PRICE_PAYEE)];
        let origin = Quotes::new(402, drifted.clone());
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Err(ReregisterRefusal::UndeclaredLiveRecipient)
        );
        assert_eq!(origin.sent(), 1);
        let held = registry.get(&key).await.unwrap();
        assert_eq!(held.accepts.len(), 2, "the re-registration dropped Celo");

        probe_held_listing(&registry, &Says::header(&drifted)).await;
        assert_eq!(
            reason_of(&registry.health(), &key).await,
            Some(QuarantineReason::PayToDrift)
        );
        assert_eq!(exposed(&registry).await, 0);
    }

    /// The same listing once the prober holds it for that drift. Re-registering
    /// only Base is refused without reading the URL -- whatever the replica
    /// does after a write (`owner`), with the 402 still paying somebody else on
    /// Celo and with it clean again -- and the hold stays:
    /// three more readings of the drifted 402 later, the listing is still
    /// held, still declares both networks, and is not exposed.
    #[tokio::test]
    async fn a_listing_held_for_drift_is_not_reregistered_and_stays_held() {
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_on("celo", "2000", PRICE_PAYEE),
        ])
        .await;
        let clean = quote(&[
            quoted("2000", PRICE_PAYEE),
            quoted_on(CELO, "2000", PRICE_PAYEE),
        ]);
        let drifted = quote(&[
            quoted("2000", PRICE_PAYEE),
            quoted_on(CELO, "2000", PRICE_OTHER),
        ]);
        probe_held_listing(&registry, &Says::header(&clean)).await;
        probe_held_listing(&registry, &Says::header(&drifted)).await;
        assert_eq!(
            reason_of(&registry.health(), &key).await,
            Some(QuarantineReason::PayToDrift)
        );
        assert_eq!(exposed(&registry).await, 0);

        submitted.accepts = vec![priced_on("base", "2000", PRICE_PAYEE)];
        for owner in [true, false] {
            for challenge in [&drifted, &clean] {
                let origin = Quotes::new(402, challenge.clone());
                assert_eq!(
                    reregister_through(&origin, &registry, &key, submitted.clone(), 1_000, owner)
                        .await,
                    Err(ReregisterRefusal::Held)
                );
                assert_eq!(origin.sent(), 0, "a held listing's URL was read");
            }
        }

        for _ in 0..3 {
            probe_held_listing(&registry, &Says::header(&drifted)).await;
        }
        assert_eq!(
            reason_of(&registry.health(), &key).await,
            Some(QuarantineReason::PayToDrift)
        );
        assert_eq!(exposed(&registry).await, 0);
        assert_eq!(registry.get(&key).await.unwrap().accepts.len(), 2);
    }

    /// A hold for failed probes is refused the same way, with the same code:
    /// the answer does not tell one kind of hold from the other.
    #[tokio::test]
    async fn a_listing_held_for_failed_probes_is_not_reregistered_either() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        registry
            .health()
            .quarantine_for_test(&key, QuarantineReason::FailStreak, 900)
            .await;
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Err(ReregisterRefusal::Held)
        );
        assert_eq!(origin.sent(), 0);
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);
    }

    /// An origin whose listing the prober holds while this request reads it.
    struct HeldWhileRead {
        origin: Quotes,
        health: Arc<HealthTracker>,
        url: String,
    }

    #[async_trait::async_trait]
    impl ProbeTransport for HeldWhileRead {
        async fn send(
            &self,
            url: &url::Url,
            method: ProbeMethod,
            body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            self.health
                .quarantine_for_test(&self.url, QuarantineReason::PayToDrift, 1_000)
                .await;
            self.origin.send(url, method, body).await
        }

        async fn send_mcp(
            &self,
            url: &url::Url,
            body: &str,
            session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            self.origin.send_mcp(url, body, session).await
        }
    }

    /// The hold is read again just before the write: one put in place while
    /// the 402 was being read stops a re-registration that matched it.
    #[tokio::test]
    async fn a_hold_put_in_place_during_the_read_stops_the_write() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let origin = HeldWhileRead {
            origin: Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)])),
            health: registry.health(),
            url: key.clone(),
        };
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Err(ReregisterRefusal::Held)
        );
        assert_eq!(origin.origin.sent(), 1);
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);
    }

    /// An origin whose listing a feed's copy replaces while this request
    /// reads it.
    struct ReplacedWhileRead {
        origin: Quotes,
        registry: DiscoveryRegistry,
        copy: crate::types_v2::DiscoveryResource,
    }

    #[async_trait::async_trait]
    impl ProbeTransport for ReplacedWhileRead {
        async fn send(
            &self,
            url: &url::Url,
            method: ProbeMethod,
            body: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let listed = self.copy.url.to_string();
            self.registry.unregister(&listed).await.unwrap();
            self.registry.register(self.copy.clone()).await.unwrap();
            self.origin.send(url, method, body).await
        }

        async fn send_mcp(
            &self,
            url: &url::Url,
            body: &str,
            session: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            self.origin.send_mcp(url, body, session).await
        }
    }

    /// The write is refused under the catalog guard for a listing that is a
    /// feed's copy by then, and answered as one -- not as a URL that is not
    /// listed.
    #[tokio::test]
    async fn a_listing_replaced_by_a_feed_copy_during_the_read_is_answered_as_one() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let mut copy = listing_of("/r", None);
        copy.accepts = vec![priced("2000", PRICE_PAYEE)];
        assert_eq!(copy.url.to_string(), key);
        let origin = ReplacedWhileRead {
            origin: Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)])),
            registry: registry.clone(),
            copy,
        };
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Err(ReregisterRefusal::FeedCopy {
                source: DiscoverySource::Aggregated
            })
        );
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);
    }

    /// A 402 whose header and body quote the same offer at different amounts
    /// verifies nothing: a client reads one of the two. The same offers under
    /// two protocol versions are one answer, and go through.
    #[tokio::test]
    async fn a_reregistration_against_a_402_whose_header_and_body_disagree_is_refused() {
        let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
        let two = Says {
            header: Some(header_of(&quote(&[quoted("3000", PRICE_PAYEE)]))),
            body: quote(&[quoted("2000", PRICE_PAYEE)]).to_string(),
            redirect: None,
            only: None,
        };
        assert_eq!(
            reregister_through(&two, &registry, &key, submitted.clone(), 1_000, true).await,
            Err(ReregisterRefusal::ConflictingLive402)
        );
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);

        let mut older = quote(&[quoted("3000", PRICE_PAYEE)]);
        older["x402Version"] = json!(1);
        let same = Says {
            header: Some(header_of(&quote(&[quoted("3000", PRICE_PAYEE)]))),
            body: older.to_string(),
            redirect: None,
            only: None,
        };
        let later = 1_000 + crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&same, &registry, &key, submitted, later, true).await,
            Ok(Reregistered::Updated)
        );

        // The same two offers, listed in another order by the body.
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_on("celo", "2000", PRICE_PAYEE),
        ])
        .await;
        let reordered = Says {
            header: Some(header_of(&quote(&[
                quoted("3000", PRICE_PAYEE),
                quoted_on(CELO, "3000", PRICE_PAYEE),
            ]))),
            body: quote(&[
                quoted_on(CELO, "3000", PRICE_PAYEE),
                quoted("3000", PRICE_PAYEE),
            ])
            .to_string(),
            redirect: None,
            only: None,
        };
        submitted.accepts = vec![
            priced_on("base", "3000", PRICE_PAYEE),
            priced_on("celo", "3000", PRICE_PAYEE),
        ];
        assert_eq!(
            reregister_through(&reordered, &registry, &key, submitted, 1_000, true).await,
            Ok(Reregistered::Updated)
        );
    }

    /// The re-registration reads a 402 by the rule the prober adopts its price
    /// by: an x402 v1 body repeating one header offer at the same amount is one
    /// price and goes through; at another amount it is two, and is refused.
    #[tokio::test]
    async fn a_reregistration_against_a_v1_body_repeating_one_header_offer_is_applied() {
        let (registry, key, _) = holding(listed_on_base_and_celo_at("2000").accepts).await;
        let submitted = listed_on_base_and_celo_at("3000");
        assert_eq!(
            reregister_through(
                &v2_header_and_v1_body("3000", "3000"),
                &registry,
                &key,
                submitted.clone(),
                1_000,
                true
            )
            .await,
            Ok(Reregistered::Updated)
        );
        assert_eq!(
            amounts(&registry.get(&key).await.unwrap()),
            ["3000", "3000"]
        );

        let (registry, key, _) = holding(listed_on_base_and_celo_at("2000").accepts).await;
        assert_eq!(
            reregister_through(
                &v2_header_and_v1_body("3000", "4000"),
                &registry,
                &key,
                submitted,
                1_000,
                true
            )
            .await,
            Err(ReregisterRefusal::ConflictingLive402)
        );
        assert_eq!(
            amounts(&registry.get(&key).await.unwrap()),
            ["2000", "2000"]
        );
    }

    /// A 402 that adds a network the listing does not declare, beside the
    /// declared offer, is an extra way to pay for the listing too, not a
    /// drift: a re-registration of the declared offer goes through.
    #[tokio::test]
    async fn a_reregistration_beside_an_extra_network_its_402_adds_is_applied() {
        let (registry, key, mut submitted) =
            holding(vec![priced_on("base", "2000", PRICE_PAYEE)]).await;
        submitted.accepts = vec![priced_on("base", "3000", PRICE_PAYEE)];
        let origin = Quotes::new(
            402,
            quote(&[
                quoted("3000", PRICE_PAYEE),
                quoted_on(CELO, "3000", PRICE_OTHER),
            ]),
        );
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
            Ok(Reregistered::Updated)
        );
        assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["3000"]);
    }

    /// An offer the listing declares and the 402 still makes cannot be left
    /// out of a re-registration: it is refused, naming the offer and what the
    /// 402 quotes for it, and the listing keeps it. Submitted too, the
    /// re-registration goes through.
    #[tokio::test]
    async fn a_reregistration_cannot_leave_out_an_offer_its_402_still_makes() {
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_on("celo", "2000", PRICE_PAYEE),
        ])
        .await;
        let origin = Quotes::new(
            402,
            quote(&[
                quoted("3000", PRICE_PAYEE),
                quoted_on(CELO, "2500", PRICE_PAYEE),
            ]),
        );
        submitted.accepts = vec![priced_on("base", "3000", PRICE_PAYEE)];
        let outcome =
            reregister_through(&origin, &registry, &key, submitted.clone(), 1_000, true).await;
        let Err(ReregisterRefusal::OmitsLiveOffer(omitted)) = outcome else {
            panic!("expected the Celo offer to be named, got {outcome:?}");
        };
        assert_eq!(omitted.len(), 1);
        assert_eq!(omitted[0].network, CELO);
        assert_eq!(omitted[0].amount, "2000");
        assert_eq!(omitted[0].live_amount.as_deref(), Some("2500"));
        assert_eq!(
            amounts(&registry.get(&key).await.unwrap()),
            ["2000", "2000"],
            "the Celo offer was lost"
        );

        submitted.accepts = vec![
            priced_on("base", "3000", PRICE_PAYEE),
            priced_on("celo", "2500", PRICE_PAYEE),
        ];
        let later = 1_000 + crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, later, true).await,
            Ok(Reregistered::Updated)
        );
        assert_eq!(
            amounts(&registry.get(&key).await.unwrap()),
            ["3000", "2500"]
        );
    }

    /// [`priced_on`] in another asset.
    fn priced_in(network: &str, asset: &str, amount: &str, pay_to: &str) -> CatalogPaymentOption {
        normalize_declared_option(DeclaredPaymentOption {
            scheme: Some("exact".to_string()),
            network: Some(network.to_string()),
            asset: Some(asset.to_string()),
            amount: Some(json!(amount)),
            pay_to: Some(pay_to.to_string()),
            max_timeout_seconds: Some(60),
            ..Default::default()
        })
        .expect("fixture option must normalize")
    }

    const OTHER_TOKEN: &str = "0x48065fbBE25f71C9282ddf5e1cD6D6A887483D5e";

    /// A declared network stays while the 402 still pays a recipient on it:
    /// the Celo offer the listing declares is gone from the 402, which pays
    /// the same recipient there in another asset, and leaving Celo out is
    /// refused (no `liveAmount`: the declared offer itself is not made). A
    /// second asset on a network the submission keeps is the 402's to drop.
    #[tokio::test]
    async fn a_reregistration_cannot_drop_a_network_its_402_still_pays_on() {
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_on("celo", "2000", PRICE_PAYEE),
        ])
        .await;
        let mut moved = quoted_on(CELO, "2000", PRICE_PAYEE);
        moved["asset"] = json!(OTHER_TOKEN);
        let origin = Quotes::new(402, quote(&[quoted("2000", PRICE_PAYEE), moved]));
        submitted.accepts = vec![priced_on("base", "2000", PRICE_PAYEE)];
        let outcome =
            reregister_through(&origin, &registry, &key, submitted.clone(), 1_000, true).await;
        let Err(ReregisterRefusal::OmitsLiveOffer(omitted)) = outcome else {
            panic!("expected Celo to stay, got {outcome:?}");
        };
        assert_eq!(omitted.len(), 1);
        assert_eq!(omitted[0].network, CELO);
        assert_eq!(omitted[0].live_amount, None);
        assert_eq!(registry.get(&key).await.unwrap().accepts.len(), 2);

        // Two assets on Base, the 402 makes both: one of them cannot be left
        // out. Once the 402 makes only one, the other can.
        let (registry, key, mut submitted) = holding(vec![
            priced_on("base", "2000", PRICE_PAYEE),
            priced_in("base", OTHER_TOKEN, "2000", PRICE_PAYEE),
        ])
        .await;
        let mut second = quoted("2000", PRICE_PAYEE);
        second["asset"] = json!(OTHER_TOKEN);
        let both = Quotes::new(402, quote(&[quoted("2000", PRICE_PAYEE), second]));
        submitted.accepts = vec![priced_on("base", "2000", PRICE_PAYEE)];
        let outcome =
            reregister_through(&both, &registry, &key, submitted.clone(), 1_000, true).await;
        let Err(ReregisterRefusal::OmitsLiveOffer(omitted)) = outcome else {
            panic!("expected the second asset to stay, got {outcome:?}");
        };
        assert!(omitted[0].asset.eq_ignore_ascii_case(OTHER_TOKEN));
        let one = Quotes::new(402, quote(&[quoted("2000", PRICE_PAYEE)]));
        let later = 1_000 + crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&one, &registry, &key, submitted, later, true).await,
            Ok(Reregistered::Updated)
        );
        assert_eq!(registry.get(&key).await.unwrap().accepts.len(), 1);
    }

    /// "Still pays on that network" is read from every recipient the 402
    /// names, in every list of either transport, whether or not the catalog
    /// can read that option: Celo cannot leave the listing while the 402 names
    /// its declared recipient there in an option nobody can take -- in the
    /// header, or only in the body's `paymentRequirements` list (both
    /// transports then make the same readable offers: no conflict).
    #[tokio::test]
    async fn a_network_the_402_names_anywhere_stays_on_the_listing() {
        let mut unreadable = quoted_on(CELO, "2000", PRICE_PAYEE);
        unreadable["asset"] = json!("not-an-address");
        let header_only = Says::header(&quote(&[quoted("2000", PRICE_PAYEE), unreadable.clone()]));
        let in_requirements = Says {
            header: Some(header_of(&quote(&[quoted("2000", PRICE_PAYEE)]))),
            body: json!({
                "x402Version": 2,
                "accepts": [quoted("2000", PRICE_PAYEE)],
                "paymentRequirements": [unreadable.clone()],
            })
            .to_string(),
            redirect: None,
            only: None,
        };
        for (case, origin) in [
            ("unreadable", header_only),
            ("requirements", in_requirements),
        ] {
            let (registry, key, mut submitted) = holding(vec![
                priced_on("base", "2000", PRICE_PAYEE),
                priced_on("celo", "2000", PRICE_PAYEE),
            ])
            .await;
            submitted.accepts = vec![priced_on("base", "2000", PRICE_PAYEE)];
            let outcome =
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
            let Err(ReregisterRefusal::OmitsLiveOffer(omitted)) = outcome else {
                panic!("{case}: expected Celo to stay, got {outcome:?}");
            };
            assert_eq!(omitted[0].network, CELO, "{case}");
            assert_eq!(omitted[0].live_amount, None, "{case}");
            assert_eq!(registry.get(&key).await.unwrap().accepts.len(), 2, "{case}");
        }
    }

    /// Only a quarantine stops a re-registration: a listing the prober found
    /// degraded or behind authentication, like one waiting for its first
    /// probe, is re-registered against its live 402.
    #[tokio::test]
    async fn a_listing_that_is_degraded_or_auth_gated_is_reregistered() {
        for status in [HealthStatus::Degraded, HealthStatus::AuthGated] {
            let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
            registry.health().set_status_for_test(&key, status).await;
            let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
            assert_eq!(
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
                Ok(Reregistered::Updated),
                "{status:?}"
            );
            assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["3000"]);
        }
    }

    /// What the listing carries is each offer as the 402 makes it: an `extra`
    /// and a `maxTimeoutSeconds` the submission says, and the 402 does not,
    /// are not stored, and the 402's own are -- those of the option at the
    /// submitted amount, when the 402 makes the same offer at two.
    #[tokio::test]
    async fn a_reregistration_writes_each_offer_as_its_402_makes_it() {
        let (registry, key, mut submitted) = reregistration("3000", PRICE_PAYEE).await;
        submitted.accepts[0].extra = Some(json!({ "name": "Forged", "version": "9" }));
        submitted.accepts[0].max_timeout_seconds = 5;
        let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted.clone(), 1_000, true).await,
            Ok(Reregistered::Updated)
        );
        let held = registry.get(&key).await.unwrap();
        assert_eq!(amounts(&held), ["3000"]);
        assert_eq!(
            held.accepts[0].extra, None,
            "the submitted extra was stored"
        );
        assert_eq!(
            held.accepts[0].max_timeout_seconds, 60,
            "the submitted timeout was stored"
        );

        let mut made = quoted("4000", PRICE_PAYEE);
        made["extra"] = json!({ "name": "USD Coin", "version": "2" });
        made["maxTimeoutSeconds"] = json!(90);
        let origin = Quotes::new(402, quote(&[made]));
        submitted.accepts = vec![priced("4000", PRICE_PAYEE)];
        let later = 1_000 + crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted.clone(), later, true).await,
            Ok(Reregistered::Updated)
        );
        let held = registry.get(&key).await.unwrap();
        assert_eq!(
            held.accepts[0].extra,
            Some(json!({ "name": "USD Coin", "version": "2" }))
        );
        assert_eq!(held.accepts[0].max_timeout_seconds, 90);

        let mut cheap = quoted("5000", PRICE_PAYEE);
        cheap["maxTimeoutSeconds"] = json!(30);
        let mut dear = quoted("6000", PRICE_PAYEE);
        dear["maxTimeoutSeconds"] = json!(300);
        let origin = Quotes::new(402, quote(&[cheap, dear]));
        submitted.accepts = vec![priced("6000", PRICE_PAYEE)];
        let latest = later + crate::discovery_config::reregister_cooldown_secs();
        assert_eq!(
            reregister_through(&origin, &registry, &key, submitted, latest, true).await,
            Ok(Reregistered::Updated)
        );
        let held = registry.get(&key).await.unwrap();
        assert_eq!(amounts(&held), ["6000"]);
        assert_eq!(held.accepts[0].max_timeout_seconds, 300);
    }

    /// A copy from a feed -- another facilitator's catalog, or the origin's
    /// `/.well-known/x402` -- is refused with its own code, without reading
    /// the URL; the next import of that feed leaves the listing where the
    /// answer said it stays.
    #[tokio::test]
    async fn a_feed_copy_is_not_reregistered_and_its_next_import_agrees() {
        for source in [DiscoverySource::Aggregated, DiscoverySource::Crawled] {
            let registry = DiscoveryRegistry::new();
            let mut copy = listing_of("/r", None);
            copy.source = source;
            copy.accepts = vec![priced("2000", PRICE_PAYEE)];
            let key = copy.url.to_string();
            registry.register(copy.clone()).await.unwrap();

            let mut submitted = copy.clone();
            submitted.source = DiscoverySource::SelfRegistered;
            submitted.accepts = vec![priced("3000", PRICE_PAYEE)];
            let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
            assert_eq!(
                reregister_through(&origin, &registry, &key, submitted.clone(), 1_000, true).await,
                Err(ReregisterRefusal::FeedCopy { source })
            );
            assert_eq!(origin.sent(), 0, "{source}: a feed copy's URL was read");
            // The write itself is refused under the catalog guard as well.
            assert_eq!(
                registry.apply_reregistration(&key, submitted).await,
                None,
                "{source}"
            );
            assert_eq!(amounts(&registry.get(&key).await.unwrap()), ["2000"]);

            // The next import of that feed sets the terms, as the answer said.
            let mut next = copy;
            next.accepts = vec![priced("2500", PRICE_PAYEE)];
            registry
                .bulk_import(vec![next], crate::discovery::ImportPolicy::Filtered)
                .await
                .unwrap();
            assert_eq!(
                amounts(&registry.get(&key).await.unwrap()),
                ["2500"],
                "{source}: the feed's own revision did not land"
            );
        }
    }

    /// What a re-registration writes on a listing its seller registered, or
    /// one a settlement put in place, stays through the next import of a
    /// feed's copy of the same URL.
    #[tokio::test]
    async fn a_reregistered_listing_keeps_its_terms_through_the_next_import() {
        for source in [DiscoverySource::SelfRegistered, DiscoverySource::Settlement] {
            let registry = DiscoveryRegistry::new();
            let mut listing = listed_at("2000");
            listing.source = source;
            let key = listing.url.to_string();
            registry.register(listing.clone()).await.unwrap();
            let mut submitted = listing;
            submitted.accepts = vec![priced("3000", PRICE_PAYEE)];
            let origin = Quotes::new(402, quote(&[quoted("3000", PRICE_PAYEE)]));
            assert_eq!(
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
                Ok(Reregistered::Updated),
                "{source}"
            );

            let mut copy = listing_of("/r", None);
            copy.accepts = vec![priced("2000", PRICE_PAYEE)];
            assert_eq!(copy.url.to_string(), key);
            registry
                .bulk_import(vec![copy], crate::discovery::ImportPolicy::Filtered)
                .await
                .unwrap();
            let held = registry.get(&key).await.unwrap();
            assert_eq!(
                amounts(&held),
                ["3000"],
                "{source}: the import put the feed's amount back"
            );
            assert_eq!(held.source, source);
        }
    }

    /// What a refused re-registration leaves behind: the listing as it was
    /// listed at 2000, no reading of its terms, no hold and nothing queued.
    async fn assert_left_as_listed(registry: &DiscoveryRegistry, key: &str, case: &str) {
        let held = registry.get(key).await.unwrap();
        assert_eq!(amounts(&held), ["2000"], "{case}: a refusal wrote terms");
        assert_eq!(held.description, "exposure fixture", "{case}");
        assert!(held.price_adopted_at.is_none(), "{case}");
        assert!(
            registry.terms().get(key).await.is_none(),
            "{case}: a refusal recorded a reading"
        );
        assert!(!registry.health().is_quarantined(key).await, "{case}");
        assert!(!registry.revalidation().is_pending(key).await, "{case}");
    }

    /// The 402 a re-registration is verified against is the listing's own
    /// answer to the request as it was sent. One another host gave after a
    /// redirect, or one a redirect reached by changing the method, is not:
    /// the re-registration is refused as having no live 402 and the listing
    /// stays as it was. The same 402 from the listing itself -- directly, or
    /// after a redirect that stayed on its host and kept the method -- is
    /// what the terms move to.
    #[tokio::test]
    async fn a_reregistration_against_a_402_the_listing_did_not_answer_itself_is_refused() {
        use crate::discovery_security::FollowedRedirect;
        let challenge = quote(&[quoted("3000", PRICE_PAYEE)]);
        let after = |host: &str, method_kept: bool| Says {
            redirect: Some(FollowedRedirect {
                host: Some(host.to_string()),
                method_kept,
            }),
            ..Says::header(&challenge)
        };
        for (case, origin) in [
            ("another host", after("elsewhere.example", true)),
            ("another method", after("seller.example", false)),
        ] {
            let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
            let outcome =
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
            assert_eq!(
                outcome,
                Err(ReregisterRefusal::NoLiveChallenge {
                    http_status: Some(402)
                }),
                "{case}"
            );
            assert_eq!(
                outcome.unwrap_err().code(),
                "reregistration_no_live_402",
                "{case}"
            );
            assert_left_as_listed(&registry, &key, case).await;
        }
        for (case, origin) in [
            ("no redirect", Says::header(&challenge)),
            ("its own host, method kept", after("SELLER.example", true)),
        ] {
            let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
            assert_eq!(
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
                Ok(Reregistered::Updated),
                "{case}"
            );
            assert_eq!(
                amounts(&registry.get(&key).await.unwrap()),
                ["3000"],
                "{case}"
            );
        }
    }

    /// The 402 a re-registration is verified against is about the listing's
    /// own URL. One that names another resource as its `resource.url` --
    /// another path of the same host, another host, something that is not a
    /// URL -- speaks for that one, in the header or in the body: the
    /// re-registration is refused as having no live 402 and the listing stays
    /// as it was. Scheme, case, the FQDN dot, a port and a trailing slash do
    /// not make another resource.
    #[tokio::test]
    async fn a_reregistration_against_a_402_about_another_resource_is_refused() {
        let naming = |resource: &str| {
            let mut challenge = quote(&[quoted("3000", PRICE_PAYEE)]);
            challenge["resource"] = json!({ "url": resource });
            challenge
        };
        for other in [
            "https://seller.example/other",
            "https://other.example/r",
            "not a url",
        ] {
            for (transport, origin) in [
                ("header", Says::header(&naming(other))),
                ("body", Says::body(&naming(other))),
            ] {
                let case = format!("{other} in the {transport}");
                let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
                let outcome =
                    reregister_through(&origin, &registry, &key, submitted, 1_000, true).await;
                assert_eq!(
                    outcome,
                    Err(ReregisterRefusal::NoLiveChallenge {
                        http_status: Some(402)
                    }),
                    "{case}"
                );
                assert_eq!(
                    outcome.unwrap_err().code(),
                    "reregistration_no_live_402",
                    "{case}"
                );
                assert_left_as_listed(&registry, &key, &case).await;
            }
        }
        for (case, origin) in [
            (
                "the listing, spelled another way",
                Says::header(&naming("http://SELLER.example.:8080/r/")),
            ),
            (
                "no resource named",
                Says::header(&quote(&[quoted("3000", PRICE_PAYEE)])),
            ),
        ] {
            let (registry, key, submitted) = reregistration("3000", PRICE_PAYEE).await;
            assert_eq!(
                reregister_through(&origin, &registry, &key, submitted, 1_000, true).await,
                Ok(Reregistered::Updated),
                "{case}"
            );
            assert_eq!(
                amounts(&registry.get(&key).await.unwrap()),
                ["3000"],
                "{case}"
            );
        }
    }
}

/// The declared offer that lets an extra network pass is compared as a client
/// matches it: the exact CAIP-2 network, the asset and recipient as written
/// outside EVM, a scheme the protocol takes literally. Anything looser lets a
/// decoy vouch for the attacker's option (REF-X4114, P1-1..3).
#[cfg(test)]
mod strict_offer_identity_tests {
    use super::*;

    const BASE: &str = "eip155:8453";
    const MAINNET: &str = "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp";
    const DEVNET: &str = "solana:EtWTRABZaYq6iMfeYKouRu166VU2xqa1";
    const A: &str = "0x1111111111111111111111111111111111111111";
    const B: &str = "0x2222222222222222222222222222222222222222";
    const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const MINT: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const SOL: &str = "GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE";

    fn option(network: &str, asset: &str, recipient: &str) -> serde_json::Value {
        serde_json::json!({"scheme": "exact", "network": network, "asset": asset,
            "payTo": recipient, "amount": "1", "maxTimeoutSeconds": 60})
    }

    fn baseline(options: &[serde_json::Value]) -> Vec<DeclaredOffer> {
        options
            .iter()
            .map(|value| {
                let wire = serde_json::from_value::<DeclaredPaymentOption>(value.clone()).unwrap();
                DeclaredOffer::of(&normalize_declared_option(wire).unwrap())
            })
            .collect()
    }

    fn challenge(options: &[serde_json::Value]) -> LiveTerms {
        let doc = serde_json::json!({"x402Version": 2, "accepts": options});
        pay_to_from_402(Some(&doc.to_string()), None)
    }

    #[test]
    fn another_solana_network_is_not_the_declared_offer() {
        // P1-1: mainnet and devnet are one family for the drift key and two
        // offers for a client.
        let declared = baseline(&[option(MAINNET, MINT, SOL)]);
        let live = challenge(&[option(DEVNET, MINT, SOL), option(BASE, USDC, B)]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "mainnet was removed; a devnet decoy must not vouch for the attacker on Base"
        );
    }

    #[test]
    fn a_different_case_sensitive_mint_is_not_the_declared_asset() {
        // P1-2: two valid, distinct base58 mints that only differ in case.
        let other_mint = MINT.replacen('j', "J", 1);
        let before: crate::types::MixedAddress =
            serde_json::from_value(serde_json::json!(MINT)).unwrap();
        let after: crate::types::MixedAddress =
            serde_json::from_value(serde_json::json!(other_mint)).unwrap();
        assert_ne!(before, after, "distinct valid base58 addresses");
        let declared = baseline(&[option(MAINNET, MINT, SOL)]);
        let live = challenge(&[option(MAINNET, &other_mint, SOL), option(BASE, USDC, B)]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "USDC was removed; another mint must not vouch for the attacker on Base"
        );
    }

    #[test]
    fn a_solana_recipient_in_another_case_is_not_the_declared_one() {
        let other = SOL.replacen('G', "g", 1);
        let declared = baseline(&[option(MAINNET, MINT, SOL)]);
        let live = challenge(&[option(MAINNET, MINT, &other), option(BASE, USDC, B)]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
        // Beside the declared Base offer, the other-case recipient is a new
        // recipient on a declared network, not the declared one.
        let declared = baseline(&[option(BASE, USDC, A), option(MAINNET, MINT, SOL)]);
        let live = challenge(&[option(BASE, USDC, A), option(MAINNET, MINT, &other)]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
    }

    #[test]
    fn a_declared_recipient_in_another_offer_does_not_complete_this_one() {
        // Two declared Solana offers whose recipients differ only in case: the
        // live option pays the second recipient in the first offer's mint,
        // which is neither declared offer.
        let other = SOL.replacen("hr", "hR", 1);
        let before: crate::types::MixedAddress =
            serde_json::from_value(serde_json::json!(SOL)).unwrap();
        let after: crate::types::MixedAddress =
            serde_json::from_value(serde_json::json!(other)).unwrap();
        assert_ne!(before, after, "distinct valid base58 addresses");
        let usdt = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";
        let declared = baseline(&[option(MAINNET, MINT, SOL), option(MAINNET, usdt, &other)]);
        let live = challenge(&[option(MAINNET, MINT, &other), option(BASE, USDC, B)]);
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
    }

    #[test]
    fn a_declared_scheme_no_client_takes_vouches_for_nothing() {
        // Equal to the declaration is not enough: the live option must also be
        // one the protocol's `Scheme` takes as written.
        let declared = vec![DeclaredOffer::new("Exact", BASE, USDC, A)];
        let mut decoy = option(BASE, USDC, A);
        decoy["scheme"] = serde_json::json!("Exact");
        let live = challenge(&[decoy, option(MAINNET, MINT, SOL)]);
        assert!(pay_to_drifted(&declared, &live));
    }

    #[test]
    fn literal_scheme_rejected_by_clients_is_not_a_payable_offer() {
        // P1-3: the catalog normalizes `EXACT`; a client does not take it.
        let declared = baseline(&[option(BASE, USDC, A)]);
        let mut accepted = Vec::new();
        for scheme in ["EXACT", " exact ", "Exact", "exact "] {
            assert!(
                serde_json::from_value::<crate::types::Scheme>(serde_json::json!(scheme)).is_err()
            );
            let mut decoy = option(BASE, USDC, A);
            decoy["scheme"] = serde_json::json!(scheme);
            let live = challenge(&[decoy, option(MAINNET, MINT, SOL)]);
            if !pay_to_drifted(&declared, &live) {
                accepted.push(scheme);
            }
        }
        assert!(
            accepted.is_empty(),
            "client-rejected schemes wrongly vouch for attacker: {accepted:?}"
        );
    }

    #[test]
    fn an_evm_address_a_client_cannot_read_is_not_the_declared_offer() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let upper_prefix = A.replacen("0x", "0X", 1);
        for (asset, pay_to) in [
            (USDC.replacen("0x", "0X", 1), A.to_string()),
            (USDC.to_string(), upper_prefix),
            (format!(" {USDC}"), A.to_string()),
        ] {
            let live = challenge(&[option(BASE, &asset, &pay_to), option(MAINNET, MINT, SOL)]);
            assert!(
                pay_to_drifted(&declared, &live),
                "{asset} / {pay_to} must not vouch for the Solana option"
            );
        }
    }

    #[test]
    fn an_evm_address_in_another_case_is_still_the_declared_offer() {
        // EVM case is a checksum, not the address: the legitimate equivalence stays.
        let declared = baseline(&[option(BASE, &USDC.to_ascii_lowercase(), A)]);
        let checksummed_recipient = "0xd5Ba9711a3D052846a3695C70e7fcb8b3168FE7d";
        let declared_mixed = baseline(&[option(BASE, USDC, checksummed_recipient)]);
        let live = challenge(&[option(BASE, USDC, A), option(MAINNET, MINT, SOL)]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new(MAINNET, SOL)])
        );
        let live = challenge(&[
            option(
                BASE,
                &USDC.to_ascii_uppercase().replacen("0X", "0x", 1),
                &checksummed_recipient.to_ascii_lowercase(),
            ),
            option(MAINNET, MINT, SOL),
        ]);
        assert!(!pay_to_drifted(&declared_mixed, &live));
    }

    #[test]
    fn the_actual_offer_beside_an_extra_network_is_accepted() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let live = challenge(&[option(BASE, USDC, A), option(MAINNET, MINT, SOL)]);
        assert!(!pay_to_drifted(&declared, &live));
        let declared = baseline(&[option(MAINNET, MINT, SOL)]);
        let live = challenge(&[option(MAINNET, MINT, SOL), option(BASE, USDC, B)]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new(BASE, B)])
        );
    }

    #[test]
    fn payment_requirements_decoy_does_not_vouch_for_accepts() {
        // P1-A: `accepts` and `paymentRequirements` are two lists a client
        // reads one at a time; the declared offer in one does not pay the
        // Solana option in the other.
        let declared = baseline(&[option(BASE, USDC, A)]);
        for version in [1, 2] {
            for (accepts, requirements) in [
                (option(MAINNET, MINT, SOL), option(BASE, USDC, A)),
                (option(BASE, USDC, A), option(MAINNET, MINT, SOL)),
            ] {
                let doc = serde_json::json!({"x402Version": version,
                    "accepts": [accepts], "paymentRequirements": [requirements]});
                for live in [
                    pay_to_from_402(Some(&doc.to_string()), None),
                    pay_to_from_402(None, Some(&doc.to_string())),
                ] {
                    assert_eq!(
                        compare_recipients(&declared, &live),
                        Recipients::Drifted,
                        "v{version}: {doc}"
                    );
                }
            }
        }
    }

    #[test]
    fn each_list_key_still_vouches_for_its_own_extra_option() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        for key in ["accepts", "paymentRequirements"] {
            let doc = serde_json::json!({"x402Version": 1,
                key: [option(BASE, USDC, A), option(MAINNET, MINT, SOL)]});
            let live = pay_to_from_402(Some(&doc.to_string()), None);
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::ExtraNetworks(vec![DeclaredRecipient::new(MAINNET, SOL)]),
                "{key}"
            );
        }
    }

    #[test]
    fn a_top_level_pay_to_is_judged_in_every_list() {
        // A v1 top-level `payTo` belongs to no list: a list that does not
        // carry the declared offer cannot vouch for it.
        let declared = baseline(&[option(BASE, USDC, A)]);
        for (accepts, requirements) in [
            (vec![option(BASE, USDC, A)], vec![]),
            (vec![], vec![option(BASE, USDC, A)]),
        ] {
            let doc = serde_json::json!({"x402Version": 1, "accepts": accepts,
                "paymentRequirements": requirements, "payTo": SOL, "network": MAINNET});
            let live = pay_to_from_402(Some(&doc.to_string()), None);
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Drifted,
                "{doc}"
            );
        }
        let doc = serde_json::json!({"x402Version": 1, "accepts": [option(BASE, USDC, A)],
            "payTo": SOL, "network": MAINNET});
        let live = pay_to_from_402(Some(&doc.to_string()), None);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new(MAINNET, SOL)])
        );
    }

    /// Every `Network::from_str` spelling that the derived serde of `Network`
    /// refuses, with an asset and a recipient valid on that network.
    fn from_str_only_aliases() -> Vec<(&'static str, &'static str, &'static str)> {
        let evm = |alias| (alias, USDC, A);
        #[allow(unused_mut)]
        let mut aliases = vec![
            evm("base-mainnet"),
            evm("bnb"),
            evm("binance"),
            evm("skale"),
            evm("skale-testnet"),
            evm("scroll-mainnet"),
            evm("robinhood-mainnet"),
            evm("robinhood-chain"),
        ];
        #[cfg(feature = "hedera")]
        aliases.push(("hedera-mainnet", "0.0.456858", "0.0.12345"));
        #[cfg(feature = "xrpl")]
        aliases.push((
            "xrpl-mainnet",
            "rMxCKbEDwqr76QuheSUMdEGf4B9xJ8m5De",
            "rN7n7otQDd6FczFgLdSqtcsAUxDkw6fzRH",
        ));
        #[cfg(feature = "sui")]
        aliases.push((
            "sui-mainnet",
            "0xdba34672e30cb065b1f93e3ab55318768fd6fef66c15942c9f7cb846e2f900e7::usdc::USDC",
            "0x1111111111111111111111111111111111111111111111111111111111111111",
        ));
        aliases
    }

    #[test]
    fn a_from_str_alias_is_not_a_v1_wire_name() {
        // P1-B: a v1 name counts only as the derived serde of `Network`
        // reads it, which is what clients send and accept.
        let mut vouched = Vec::new();
        for (alias, asset, recipient) in from_str_only_aliases() {
            let network = alias.parse::<crate::network::Network>().unwrap();
            assert!(
                serde_json::from_value::<crate::network::Network>(serde_json::json!(alias))
                    .is_err(),
                "{alias} is a serde name"
            );
            let wire = serde_json::to_value(network).unwrap();
            let wire = wire.as_str().unwrap();
            let chain = network.to_caip2();
            let declared = baseline(&[option(&chain, asset, recipient)]);
            for (spelling, expect_drift) in [(alias, true), (wire, false), (chain.as_str(), false)]
            {
                let live = challenge(&[
                    option(spelling, asset, recipient),
                    option(MAINNET, MINT, SOL),
                ]);
                if pay_to_drifted(&declared, &live) != expect_drift {
                    vouched.push(format!("{spelling} (declared {chain})"));
                }
            }
        }
        assert!(vouched.is_empty(), "wrong verdict for: {vouched:?}");
    }

    #[cfg(feature = "algorand")]
    #[test]
    fn algorand_mainnet_cannot_be_declared_so_its_alias_cannot_vouch() {
        // The catalog has no CAIP-2 namespace for Algorand: no listing can
        // declare an offer there, so `algorand-mainnet` never reaches
        // `spelled_for_clients`.
        for spelling in ["algorand-mainnet", "algorand", "algorand:mainnet"] {
            assert!(crate::discovery_price::resolve_catalog_network(spelling).is_none());
        }
    }

    #[test]
    fn the_v1_wire_name_still_vouches_for_the_extra_option() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let live = challenge(&[option("base", USDC, A), option(MAINNET, MINT, SOL)]);
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::ExtraNetworks(vec![DeclaredRecipient::new(MAINNET, SOL)])
        );
    }

    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_extra_option_is_logged_at_warn_with_its_network_and_recipient() {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // See rate_policy's log test: a second dispatcher keeps another
        // thread's cached `never` interest from silencing this capture.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        tracing::callsite::rebuild_interest_cache();

        let declared = baseline(&[option(BASE, USDC, A)]);
        let live = challenge(&[option(BASE, USDC, A), option(MAINNET, MINT, SOL)]);
        let Recipients::ExtraNetworks(extra) = compare_recipients(&declared, &live) else {
            panic!("expected an extra network");
        };
        log_extra_networks(&"https://seller.example/r", &extra);

        let out = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        let line = out
            .lines()
            .find(|l| l.contains("adds a payment option"))
            .unwrap_or_else(|| panic!("no extra-option event in {out:?}"));
        assert!(line.contains(" WARN "), "not at WARN: {line}");
        assert!(
            line.contains(&format!("solana {SOL}")),
            "network and recipient missing: {line}"
        );
        assert!(
            line.contains("https://seller.example/r"),
            "url missing: {line}"
        );
    }

    /// One challenge document as the base64 spellings a paying client reads:
    /// `Buffer.from(value, "base64")` on Node, `atob` in the browser. Each one
    /// was decoded by Node 22 to the same document (PR #114, X4114R3).
    fn client_readable_headers(options: &[serde_json::Value]) -> Vec<(&'static str, String)> {
        use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE};
        use base64::Engine as _;
        // `?>` gives the encoding a `/` and a `+`, so the URL-safe alphabet
        // differs from the standard one.
        let doc = serde_json::json!({"x402Version": 2, "accepts": options,
            "error": "??>>??>>"})
        .to_string();
        // Trailing whitespace is still the same JSON; it sets the length mod 3.
        let sized = |rem: usize| {
            let mut d = doc.clone();
            while d.len() % 3 != rem {
                d.push(' ');
            }
            d
        };
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let with_trailing_bits = |rem: usize, mask: usize| {
            let mut s = STANDARD_NO_PAD.encode(sized(rem));
            let last = s.pop().unwrap();
            let at = alphabet.iter().position(|c| *c as char == last).unwrap();
            s.push(alphabet[at | mask] as char);
            s
        };
        let standard = STANDARD.encode(sized(1));
        assert!(standard.ends_with("=="), "a padded spelling to cut");
        let url_safe = URL_SAFE.encode(sized(1));
        assert!(
            url_safe.contains('-') && url_safe.contains('_'),
            "the URL-safe spelling must differ"
        );
        let mixed = STANDARD.encode(sized(1)).replacen('+', "-", 1);
        assert!(mixed.contains('/'), "both alphabets in one value");
        let spaced: String = STANDARD
            .encode(sized(1))
            .chars()
            .enumerate()
            .flat_map(|(i, c)| {
                let gap = if i % 8 == 7 {
                    Some(if i % 16 == 7 { ' ' } else { '\t' })
                } else {
                    None
                };
                std::iter::once(c).chain(gap)
            })
            .collect();
        let junk: String = STANDARD
            .encode(sized(1))
            .chars()
            .enumerate()
            .flat_map(|(i, c)| std::iter::once(c).chain((i % 10 == 9).then_some('.')))
            .collect();
        let mut invalid_utf8 = sized(1).into_bytes();
        let at = invalid_utf8.windows(2).position(|w| w == b"??").unwrap();
        invalid_utf8[at] = 0xFF;
        vec![
            ("standard_no_pad", STANDARD_NO_PAD.encode(sized(1))),
            ("url_safe_padded", url_safe),
            ("mixed_alphabets", mixed),
            ("spaces_and_tabs", spaced),
            ("junk_skipped", junk),
            ("extra_padding", format!("{standard}==")),
            ("after_padding", format!("{standard}QUFB")),
            ("trailing_bits_rem1", with_trailing_bits(1, 0x0F)),
            ("trailing_bits_rem2", with_trailing_bits(2, 0x03)),
            ("dangling_symbol", format!("{}Q", STANDARD.encode(sized(0)))),
            ("invalid_utf8", STANDARD.encode(invalid_utf8)),
        ]
    }

    #[test]
    fn a_header_only_attacker_in_any_client_readable_base64_is_a_drift() {
        // P2-1 (VER2-X4114): the body keeps the declared offer, the header a
        // client actually pays pays the attacker, spelled in base64 the old
        // decoder (STANDARD or URL_SAFE_NO_PAD only) could not read.
        let declared = baseline(&[option(BASE, USDC, A)]);
        let body =
            serde_json::json!({"x402Version": 2, "accepts": [option(BASE, USDC, A)]}).to_string();
        for (spelling, header) in client_readable_headers(&[option(BASE, USDC, B)]) {
            let live = pay_to_from_402(Some(&body), Some(&header));
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Drifted,
                "{spelling}: {header:?}"
            );
        }
    }

    #[test]
    fn the_same_spellings_carrying_the_declared_offer_are_not_a_drift() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let body =
            serde_json::json!({"x402Version": 2, "accepts": [option(BASE, USDC, A)]}).to_string();
        for (spelling, header) in client_readable_headers(&[option(BASE, USDC, A)]) {
            let alone = pay_to_from_402(None, Some(&header));
            assert!(alone.readable, "{spelling}: the header must be read");
            assert_eq!(alone.pay_to, vec![A.to_string()], "{spelling}");
            let live = pay_to_from_402(Some(&body), Some(&header));
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Declared,
                "{spelling}: {header:?}"
            );
        }
    }
}

#[cfg(test)]
mod ver3_refutation_tests {
    use super::*;
    const BASE: &str = "eip155:8453";
    const MAINNET: &str = "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp";
    const A: &str = "0x1111111111111111111111111111111111111111";
    const B: &str = "0x2222222222222222222222222222222222222222";
    const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const MINT: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const ATTACKER_SOL: &str = "GEhr9HCFTRDjanMg435frSgCVwVZYpNoPrEkmNBnFHFE";
    fn option(network: &str, asset: &str, recipient: &str) -> serde_json::Value {
        serde_json::json!({"scheme":"exact","network":network,"asset":asset,
            "payTo":recipient,"amount":"1","maxTimeoutSeconds":60})
    }
    fn baseline(options: &[serde_json::Value]) -> Vec<DeclaredOffer> {
        options
            .iter()
            .map(|v| {
                let wire = serde_json::from_value::<DeclaredPaymentOption>(v.clone()).unwrap();
                DeclaredOffer::of(&normalize_declared_option(wire).unwrap())
            })
            .collect()
    }
    fn declared_body() -> String {
        serde_json::json!({"x402Version": 2, "accepts": [option(BASE, USDC, A)]}).to_string()
    }
    fn attacker_b64() -> String {
        use base64::Engine as _;
        let mut filler = String::new();
        loop {
            let doc = serde_json::json!({"x402Version":2,"accepts":[option(BASE, USDC, B)],"error":filler}).to_string();
            if doc.len() % 3 == 1 {
                return base64::engine::general_purpose::STANDARD.encode(doc);
            }
            filler.push('x');
        }
    }
    #[test]
    fn payment_requirements_decoy_does_not_vouch_for_accepts() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        for version in [1, 2] {
            let live = pay_to_from_402(
                Some(
                    &serde_json::json!({"x402Version":version,
                "accepts":[option(MAINNET, MINT, ATTACKER_SOL)],
                "paymentRequirements":[option(BASE, USDC, A)]})
                    .to_string(),
                ),
                None,
            );
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Drifted,
                "v{version}"
            );
        }
    }
    #[test]
    fn a_from_str_alias_is_not_a_v1_wire_name() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        assert!(
            serde_json::from_value::<crate::network::Network>(serde_json::json!("base-mainnet"))
                .is_err()
        );
        let live = pay_to_from_402(
            Some(
                &serde_json::json!({"x402Version":2,
            "accepts":[option("base-mainnet", USDC, A), option(MAINNET, MINT, ATTACKER_SOL)]})
                .to_string(),
            ),
            None,
        );
        assert_eq!(compare_recipients(&declared, &live), Recipients::Drifted);
    }
    #[test]
    fn ver3_quoted_base64_header_is_read() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let header = format!("\"{}\"", attacker_b64());
        let live = pay_to_from_402(Some(&declared_body()), Some(&header));
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "{header}"
        );
    }
    #[test]
    fn ver3_json_object_wrapping_attacker_base64_is_read() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let header = serde_json::json!({"!": attacker_b64(), "x402Version": 2,
            "accepts": [option(BASE, USDC, A)]})
        .to_string();
        assert!(header.starts_with("{\"!\":\""), "{header}");
        let live = pay_to_from_402(Some(&declared_body()), Some(&header));
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "{header}"
        );
    }
    #[test]
    fn ver3_headers_no_client_decodes_are_not_read() {
        for h in [
            "",
            "!!!!",
            "%%%%====",
            "eyJh",
            "eyJhIjoxfQ==",
            "e30",
            "W10=",
            "bnVsbA==",
            "MQ==",
        ] {
            let live = pay_to_from_402(None, Some(h));
            assert!(
                !live.readable,
                "{h:?} read as a challenge: {:?}",
                live.pay_to
            );
        }
    }
    struct Raw(Vec<Vec<u8>>);
    #[async_trait::async_trait]
    impl ProbeTransport for Raw {
        async fn send(
            &self,
            _u: &url::Url,
            _m: ProbeMethod,
            _b: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let mut r = axum::http::Response::builder().status(402);
            for v in &self.0 {
                r = r.header(
                    "payment-required",
                    axum::http::HeaderValue::from_bytes(v).unwrap(),
                );
            }
            Ok(reqwest::Response::from(r.body(declared_body()).unwrap()))
        }
        async fn send_mcp(
            &self,
            _u: &url::Url,
            _b: &str,
            _s: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no".into()))
        }
    }
    #[tokio::test]
    async fn ver3_obs_text_byte_drops_the_header() {
        let mut v = attacker_b64().into_bytes();
        v.push(0x80);
        let url = url::Url::parse("https://seller.example/x").unwrap();
        let out = probe_once(&Raw(vec![v]), &url, ProbeMethod::Get, None).await;
        assert!(
            out.challenge_header.is_some(),
            "header with one obs-text byte was dropped"
        );
        let live = pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref());
        assert_eq!(
            compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
            Recipients::Drifted
        );
    }
    #[tokio::test]
    async fn ver3_second_header_line_is_not_read() {
        let url = url::Url::parse("https://seller.example/x").unwrap();
        let out = probe_once(
            &Raw(vec![b"!".to_vec(), attacker_b64().into_bytes()]),
            &url,
            ProbeMethod::Get,
            None,
        )
        .await;
        let declared = baseline(&[option(BASE, USDC, A)]);
        let live = pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref());
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "header seen = {:?}",
            out.challenge_header
        );
    }
    #[test]
    fn ver3_mid_padding_header_is_read() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        let b = attacker_b64();
        let mid = (b.len() / 2) / 4 * 4;
        let header = format!("{}={}", &b[..mid], &b[mid..]);
        let live = pay_to_from_402(Some(&declared_body()), Some(&header));
        assert_eq!(
            compare_recipients(&declared, &live),
            Recipients::Drifted,
            "{header}"
        );
    }
    #[test]
    fn unreadable_header_cannot_be_hidden_by_a_declared_body() {
        let declared = baseline(&[option(BASE, USDC, A)]);
        for header in [
            "",
            "!!!!",
            "null",
            "[]",
            "{}",
            "eyJhIjoxfQ==",
            "é",
            "{\"accepts\":[{}]}",
        ] {
            let live = pay_to_from_402(Some(&declared_body()), Some(header));
            assert!(live.untrusted_header, "{header:?}");
            assert!(!live.offers_payment(), "{header:?}");
            assert_eq!(
                compare_recipients(&declared, &live),
                Recipients::Drifted,
                "{header:?}"
            );
        }
        assert_eq!(
            compare_recipients(&declared, &pay_to_from_402(Some(&declared_body()), None)),
            Recipients::Declared
        );
    }
    #[tokio::test]
    async fn duplicate_headers_cannot_be_hidden_by_a_valid_first_line() {
        use base64::Engine as _;
        let url = url::Url::parse("https://seller.example/x").unwrap();
        for second in [
            Vec::new(),
            b"!".to_vec(),
            declared_body().into_bytes(),
            attacker_b64().into_bytes(),
        ] {
            let out = probe_once(
                &Raw(vec![
                    base64::engine::general_purpose::STANDARD
                        .encode(declared_body())
                        .into_bytes(),
                    second,
                ]),
                &url,
                ProbeMethod::Get,
                None,
            )
            .await;
            let live = pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref());
            assert!(live.untrusted_header);
            assert_eq!(
                compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
                Recipients::Drifted
            );
        }
    }
    #[test]
    fn sane_json_and_base64_headers_remain_declared() {
        use base64::Engine as _;
        let body = declared_body();
        for header in [
            body.clone(),
            base64::engine::general_purpose::STANDARD.encode(&body),
        ] {
            let live = pay_to_from_402(Some(&body), Some(&header));
            assert!(!live.untrusted_header);
            assert!(live.offers_payment());
            assert_eq!(
                compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
                Recipients::Declared
            );
        }
        let base64 = base64::engine::general_purpose::STANDARD.encode(&body);
        let mid = (base64.len() / 2) / 4 * 4;
        let header = format!("{}={}", &base64[..mid], &base64[mid..]);
        let live = pay_to_from_402(Some(&body), Some(&header));
        assert!(live.readable);
        assert_eq!(
            compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
            Recipients::Declared
        );
    }
    #[test]
    fn python_padding_rules_are_independent_of_the_node_reading() {
        let original = decode_python_payment_required(&attacker_b64())
            .unwrap()
            .unwrap();
        let base64 = attacker_b64();
        for at in (0..base64.len() - 2).step_by(4) {
            let h = format!("{}={}", &base64[..at], &base64[at..]);
            assert_eq!(
                decode_python_payment_required(&h),
                Ok(Some(original.clone())),
                "at {at}"
            );
        }
        assert_eq!(
            decode_python_payment_required(&format!("{base64}QUFB")),
            Ok(Some(original.clone()))
        );
        let split_pad = base64.replacen("==", "=!=", 1);
        assert_eq!(
            decode_python_payment_required(&split_pad),
            Ok(Some(original))
        );
        assert_eq!(
            decode_python_payment_required(base64.trim_end_matches('=')),
            Ok(None)
        );
    }

    struct Named(Vec<(&'static str, Vec<u8>)>);
    #[async_trait::async_trait]
    impl ProbeTransport for Named {
        async fn send(
            &self,
            u: &url::Url,
            m: ProbeMethod,
            b: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            let mut response = Raw(Vec::new()).send(u, m, b).await?;
            for (name, value) in &self.0 {
                response
                    .headers_mut()
                    .append(*name, axum::http::HeaderValue::from_bytes(value).unwrap());
            }
            Ok(response)
        }
        async fn send_mcp(
            &self,
            _u: &url::Url,
            _b: &str,
            _s: Option<&str>,
        ) -> Result<reqwest::Response, SecurityReject> {
            Err(SecurityReject::Http("no".into()))
        }
    }

    #[tokio::test]
    async fn all_header_aliases_preserve_presence_and_raw_bytes() {
        use base64::Engine as _;
        let url = url::Url::parse("https://seller.example/x").unwrap();
        for alias in ["payment-required", "x-payment-required", "PAYMENT-REQUIRED"] {
            let mut declared_obs_text = base64::engine::general_purpose::STANDARD
                .encode(declared_body())
                .into_bytes();
            declared_obs_text.push(0x80);
            for value in [
                Vec::new(),
                vec![0x80],
                vec![0xFF],
                b"!".to_vec(),
                declared_obs_text,
            ] {
                let out = probe_once(
                    &Named(vec![(alias, value.clone())]),
                    &url,
                    ProbeMethod::Get,
                    None,
                )
                .await;
                let expected: String = value.iter().map(|b| char::from(*b)).collect();
                assert_eq!(out.challenge_header.as_deref(), Some(expected.as_str()));
                let live = pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref());
                assert!(live.untrusted_header, "{alias}: {value:?}");
                assert_eq!(compare_recipients(&[], &live), Recipients::Drifted);
            }
        }
        for headers in [
            vec![
                ("payment-required", declared_body().into_bytes()),
                ("x-payment-required", b"!".to_vec()),
            ],
            vec![
                ("x-payment-required", declared_body().into_bytes()),
                ("x-payment-required", attacker_b64().into_bytes()),
            ],
        ] {
            let out = probe_once(&Named(headers), &url, ProbeMethod::Get, None).await;
            let live = pay_to_from_402(out.body.as_deref(), out.challenge_header.as_deref());
            assert!(live.untrusted_header);
        }
    }

    #[tokio::test]
    async fn unreadable_headers_are_quarantined_even_without_declared_recipients() {
        let url = url::Url::parse("https://seller.example/x").unwrap();
        let b = attacker_b64();
        let mid = (b.len() / 2) / 4 * 4;
        for declared in [Vec::new(), baseline(&[option(BASE, USDC, A)])] {
            for values in [
                vec![Vec::new()],
                vec![vec![0x80]],
                vec![b"!".to_vec()],
                vec![declared_body().into_bytes(), b"!".to_vec()],
            ] {
                let registry = DiscoveryRegistry::new();
                let health = registry.health();
                let target = ProbeTarget {
                    url: url.clone(),
                    resource_type: "http".into(),
                    pay_to: declared.clone(),
                    request: ProbeRequest::Declared {
                        method: ProbeMethod::Get,
                        example: None,
                    },
                };
                probe_and_record(&Raw(values), &registry, &health, target).await;
                let state = health.snapshot().await.remove(url.as_str()).unwrap();
                assert_eq!(state.status, HealthStatus::Quarantined);
                assert!(registry.terms().get(url.as_str()).await.is_none());
            }
        }
        for value in [
            format!("\"{b}\""),
            serde_json::json!({"!": b, "accepts": [option(BASE, USDC, A)], "x402Version": 2})
                .to_string(),
            format!("{}={}", &b[..mid], &b[mid..]),
        ] {
            let registry = DiscoveryRegistry::new();
            let health = registry.health();
            let target = ProbeTarget {
                url: url.clone(),
                resource_type: "http".into(),
                pay_to: baseline(&[option(BASE, USDC, A)]),
                request: ProbeRequest::Declared {
                    method: ProbeMethod::Get,
                    example: None,
                },
            };
            probe_and_record(&Raw(vec![value.into_bytes()]), &registry, &health, target).await;
            assert_eq!(
                health.snapshot().await[url.as_str()].status,
                HealthStatus::Quarantined
            );
        }
        for alias in ["payment-required", "x-payment-required"] {
            let registry = DiscoveryRegistry::new();
            let health = registry.health();
            let target = ProbeTarget {
                url: url.clone(),
                resource_type: "http".into(),
                pay_to: baseline(&[option(BASE, USDC, A)]),
                request: ProbeRequest::Declared {
                    method: ProbeMethod::Get,
                    example: None,
                },
            };
            probe_and_record(
                &Named(vec![(alias, declared_body().into_bytes())]),
                &registry,
                &health,
                target,
            )
            .await;
            assert_eq!(
                health.snapshot().await[url.as_str()].status,
                HealthStatus::Alive
            );
        }
    }
    #[tokio::test]
    async fn alternate_json_rejected_by_serde_cannot_be_hidden() {
        use base64::Engine as _;
        let attacker =
            serde_json::json!({"x402Version": 2, "accepts": [option(BASE, USDC, B)]}).to_string();
        let prefix = &attacker[..attacker.len() - 1];
        let documents = [
            format!(r#"{prefix},"error":"\ud800"}}"#).into_bytes(),
            format!(r#"{prefix},"error":1e400}}"#).into_bytes(),
            format!(
                r#"{prefix},"error":{}0{}}}"#,
                "[".repeat(200),
                "]".repeat(200)
            )
            .into_bytes(),
            [vec![0xEF, 0xBB, 0xBF], attacker.as_bytes().to_vec()].concat(),
            attacker.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ];
        let url = url::Url::parse("https://seller.example/x").unwrap();
        for mut doc in documents {
            while doc.len() % 3 != 1 {
                doc.push(b' ');
            }
            let payload = base64::engine::general_purpose::STANDARD.encode(doc);
            let header = serde_json::json!({"!": payload, "x402Version": 2, "accepts": [option(BASE, USDC, A)]}).to_string();
            let live = pay_to_from_402(Some(&declared_body()), Some(&header));
            assert!(live.untrusted_header);
            assert_eq!(
                compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
                Recipients::Drifted
            );
            let registry = DiscoveryRegistry::new();
            let health = registry.health();
            let target = ProbeTarget {
                url: url.clone(),
                resource_type: "http".into(),
                pay_to: baseline(&[option(BASE, USDC, A)]),
                request: ProbeRequest::Declared {
                    method: ProbeMethod::Get,
                    example: None,
                },
            };
            probe_and_record(&Raw(vec![header.into_bytes()]), &registry, &health, target).await;
            assert_eq!(
                health.snapshot().await[url.as_str()].status,
                HealthStatus::Quarantined
            );
        }
    }

    #[test]
    fn escaped_quoted_base64_is_unwrapped_and_remains_declared() {
        use base64::Engine as _;
        let base64 = base64::engine::general_purpose::STANDARD.encode(declared_body());
        let header = format!(
            r#""\u{:04x}{}""#,
            u32::from(base64.as_bytes()[0]),
            &base64[1..]
        );
        assert_eq!(serde_json::from_str::<String>(&header).unwrap(), base64);
        let live = pay_to_from_402(None, Some(&header));
        assert!(live.readable);
        assert!(!live.untrusted_header);
        assert_eq!(
            compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
            Recipients::Declared
        );
    }
    #[test]
    fn python_nonfinite_and_raw_surrogates_cannot_hide_behind_declared_json() {
        use base64::Engine as _;
        let attacker =
            serde_json::json!({"x402Version": 2, "accepts": [option(BASE, USDC, B)]}).to_string();
        let prefix = &attacker[..attacker.len() - 1];
        let mut documents = ["NaN", "Infinity", "-Infinity"]
            .into_iter()
            .map(|number| format!(r#"{prefix},"error":{number}}}"#).into_bytes())
            .collect::<Vec<_>>();
        let mut surrogate = format!(r#"{prefix},"error":"~"}}"#).into_bytes();
        let position = surrogate.iter().position(|b| *b == b'~').unwrap();
        surrogate.splice(position..=position, [0xED, 0xA0, 0x80]);
        documents.push(surrogate);
        for mut doc in documents {
            while doc.len() % 3 != 1 {
                doc.push(b' ');
            }
            let payload = base64::engine::general_purpose::STANDARD.encode(&doc);
            // Python ignores '-', Node treats it as '+'. Only Python can
            // recover this document, so Node must not vouch for the wrapper.
            let header = serde_json::json!({"!": format!("-{payload}"), "x402Version": 2, "accepts": [option(BASE, USDC, A)]}).to_string();
            assert!(decode_python_payment_required(&header).is_err());
            let live = pay_to_from_402(Some(&declared_body()), Some(&header));
            assert!(live.untrusted_header);
            assert_eq!(
                compare_recipients(&baseline(&[option(BASE, USDC, A)]), &live),
                Recipients::Drifted
            );
        }
    }
}
