//! Every tunable the Bazaar has, defined once.
//!
//! # Why this module exists
//!
//! By 2.23.0 the discovery subsystem read seventeen environment variables from
//! eleven places. Each one was a `std::env::var` inline at its point of use,
//! with its default written next to it, which has three consequences that only
//! look small until an incident:
//!
//! * the same parameter can be read with two different defaults in two files,
//!   and nothing says so;
//! * there is no way to ask a *running* task what it actually resolved, so an
//!   incident is diagnosed against the values someone believes are set;
//! * a reader looking for "what governs background load" has to grep.
//!
//! So a parameter is declared here, once, with its default and a sentence about
//! what it costs. Call sites ask this module. `GET /discovery/config` publishes
//! the resolved values, which is what makes the second bullet false.
//!
//! # What may live here
//!
//! Numbers and switches. **No secrets, no endpoints carrying credentials**: this
//! module's whole purpose is that its contents can be served to anyone who asks,
//! so anything that could not be published must not be defined here.

use serde_json::json;

/// The values already warned about, by variable: a value read on every tick
/// or every probe costs one log line per process, not one per read. A
/// different value of the same variable is warned about again.
static WARNED_VALUES: std::sync::Mutex<std::collections::BTreeSet<(&'static str, String)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Read a `u64` from the environment, or fall back. A value that is set but is
/// not one -- or is zero where `refuse_zero` -- is the default plus a warning,
/// never a failure: a typo must not take the task down, and it must not pass
/// for the default unseen either.
fn parsed(name: &'static str, default: u64, refuse_zero: bool) -> u64 {
    let Ok(raw) = std::env::var(name) else {
        return default;
    };
    match raw.parse::<u64>() {
        Ok(n) if n > 0 || !refuse_zero => n,
        _ => {
            let first = WARNED_VALUES
                .lock()
                .map(|mut warned| warned.insert((name, raw.clone())))
                .unwrap_or(true);
            if first {
                tracing::warn!(var = name, value = %raw, default, "not a usable number; using the default");
            }
            default
        }
    }
}

/// Read a `u64` from the environment, or fall back.
fn num(name: &'static str, default: u64) -> u64 {
    parsed(name, default, false)
}

/// The same, refusing zero — for parameters where zero means "never" and that
/// would be a footgun rather than a setting.
fn positive(name: &'static str, default: u64) -> u64 {
    parsed(name, default, true)
}

fn flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(v) => !(v.eq_ignore_ascii_case("false") || v == "0"),
        Err(_) => default,
    }
}

/// A switch that only `true`/`1` or `false`/`0` move. Anything else is the
/// default plus a warning, never the opposite of what was meant: [`flag`]
/// reads `"flase"` as ON, which is fine for a kill-switch that defaults ON and
/// wrong for one that hides listings when it flips.
///
/// The warning goes out once per process (`warned`): the value is read on
/// every listing of every request, and one log line per read would bury
/// CloudWatch under a typo.
fn strict_flag(name: &str, default: bool, warned: &std::sync::atomic::AtomicBool) -> bool {
    match std::env::var(name) {
        Ok(v) if v.eq_ignore_ascii_case("true") || v == "1" => true,
        Ok(v) if v.eq_ignore_ascii_case("false") || v == "0" => false,
        Ok(v) => {
            if !warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(var = name, value = %v, default, "not true/false/1/0; using the default");
            }
            default
        }
        Err(_) => default,
    }
}

// ============================================================================
// Catalog size. Set by the 2026-09-10 incident; see `discovery::enforce_capacity`.
// ============================================================================

/// Records the in-memory catalog will hold. ~22 KB of RSS each, measured.
pub fn max_resources() -> usize {
    num("DISCOVERY_MAX_RESOURCES", 2_000) as usize
}

/// Listings the catalog may hold before `POST /discovery/register` takes no
/// NEW URL (`409`, `catalog_full`); a URL already held is still re-registered.
/// `0` disables. Nothing held is ever removed for it.
///
/// [`max_resources`] bounds aggregated copies only: a first-hand listing is
/// never evicted (`discovery::enforce_capacity`), so registrations were the
/// one way the catalog grew without a bound -- 3 200 listings in mid-November
/// 2026, 7 806 on 2026-12-10, every one of them read in full on each catalog
/// write. The limit counts everything held, whatever its state.
///
/// How long 10 000 lasts depends on the rate: about ten days at the ~210 new
/// listings a day from mid-November to 2026-12-10, a burst included; about a
/// month at the ~75 a day of the two weeks before 2026-12-10. So it is watched
/// before it is reached: [`near_registration_limit`], and the alarm that
/// counts [`CATALOG_NEAR_LIMIT`]. The production task sets the same value
/// (`DISCOVERY_MAX_REGISTERED` in terraform/environments/production/main.tf).
pub fn max_registered() -> usize {
    num("DISCOVERY_MAX_REGISTERED", DEFAULT_MAX_REGISTERED) as usize
}

/// [`max_registered`] when nothing sets it.
pub const DEFAULT_MAX_REGISTERED: u64 = 10_000;

/// Listings one host may hold before `POST /discovery/register`, or a
/// discoverable settlement, takes no NEW URL on it (`409`,
/// `host_listing_limit`); a URL already held is still re-registered. `0`
/// disables. Nothing held is ever removed for it: a host already past it keeps
/// every listing and adds none until it holds fewer.
///
/// [`max_registered`] bounds the catalog; this bounds what one host takes of
/// it. Counted over everything held, whatever its source or state, with the
/// host lowercased and without a trailing dot, its port ignored.
pub fn max_registered_per_host() -> usize {
    num(
        "DISCOVERY_MAX_REGISTERED_PER_HOST",
        DEFAULT_MAX_REGISTERED_PER_HOST,
    ) as usize
}

/// [`max_registered_per_host`] when nothing sets it.
pub const DEFAULT_MAX_REGISTERED_PER_HOST: u64 = 200;

/// Listings that may pay one recipient before a NEW URL paying it is taken no
/// more (`409`, `payto_listing_limit`); otherwise as
/// [`max_registered_per_host`]. A listing counts once for each recipient its
/// offers name; recipients compare as parsed addresses, so one EVM address in
/// two spellings is one recipient.
pub fn max_registered_per_pay_to() -> usize {
    num(
        "DISCOVERY_MAX_REGISTERED_PER_PAYTO",
        DEFAULT_MAX_REGISTERED_PER_PAYTO,
    ) as usize
}

/// [`max_registered_per_pay_to`] when nothing sets it.
pub const DEFAULT_MAX_REGISTERED_PER_PAYTO: u64 = 200;

/// The message the catalog-limit alarm counts
/// (`terraform/environments/production/alerts-bazaar-catalog.tf`). Written by
/// every registration that leaves the catalog at or past 80 percent of
/// [`max_registered`], and by every new URL refused because it is full.
///
/// It carries a TAB. The request paths `handlers`' request-log tests cover
/// write the text a caller sends escaped.
pub const CATALOG_NEAR_LIMIT: &str = "discovery_catalog_near_limit\tcatalog";

/// Whether `held` listings are at or past 80 percent of `limit` (`0`: no limit).
pub fn near_registration_limit(held: usize, limit: usize) -> bool {
    limit > 0 && held.saturating_mul(10) >= limit.saturating_mul(8)
}

/// Items pulled from ONE source in one aggregation cycle.
pub fn max_items_per_source() -> usize {
    positive("DISCOVERY_MAX_ITEMS_PER_SOURCE", 1_000) as usize
}

/// Sources the aggregator reads PAST `max_items_per_source`, keeping only the
/// copies of listings the catalog already holds (comma-separated ids; empty
/// disables). Nothing new enters this way: it is how a listing held from one
/// feed is completed and kept current from another feed that carries the same
/// URL further down its pages.
///
/// Coinbase alone by default, measured 2026-10-04: its feed publishes 32 701
/// resources, every one of the 144 listings held from thirdweb is in it --
/// none in the first 1 000 -- and its copies carry the description for 139 of
/// them and the input schema for all 144, which the thirdweb copies do not.
pub fn scan_sources() -> Vec<String> {
    let raw = std::env::var("DISCOVERY_SCAN_SOURCES").unwrap_or_else(|_| "coinbase".to_string());
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Pages one scanned source is read past the cap in one cycle, resuming where
/// the last cycle stopped and wrapping at the end of the feed. `0` disables the
/// scan. Bounded at 16 -- half of Coinbase's feed, ~54 MB -- so a typo cannot
/// turn one cycle into a crawl of the whole feed.
///
/// 8 pages of 1 000 cover Coinbase's 31 700 resources past the cap in four
/// hourly cycles, for ~27 MB of transfer a cycle.
pub fn scan_pages_per_cycle() -> usize {
    num("DISCOVERY_SCAN_PAGES_PER_CYCLE", 8).min(16) as usize
}

/// Items asked for per scanned page. At most 1 000, the largest page measured
/// to be honoured (3.4 MB from Coinbase): one page is held in memory at a time,
/// and nothing of it but the copies of held listings outlives it.
pub fn scan_page_size() -> usize {
    positive("DISCOVERY_SCAN_PAGE_SIZE", 1_000).min(1_000) as usize
}

/// Share of the catalog a host may hold before its copies are the ones a FULL
/// catalog evicts first, in percent. `0` or `100` disables the rule.
///
/// An order of eviction, not a second cap: a catalog with room keeps whatever
/// it is given, and a first-hand record is never evicted for it
/// (`discovery::eviction_order`). Four hosts held 1 043 of the 2 000 slots on
/// 2026-10-01, most of them templated families and paid essays, while whole
/// kinds of service had no listing at all. 5 % is 100 listings per host at the
/// default cap: room for every API we know of to list all of its endpoints,
/// and twenty hosts before anyone is crowded out. On a copy of that catalog
/// every host above 100 had registered first-hand, so the share frees nothing
/// there yet -- collapsing templated families does -- and it stays as the rung
/// for an aggregated host that crowds without a template
/// (`docs/plans/bazaar/10-search-ranking-and-host-share.md`; fixture:
/// `a_full_catalog_makes_room_from_families_and_crowded_hosts_first`).
pub fn max_host_share_percent() -> u64 {
    num("DISCOVERY_MAX_HOST_SHARE_PCT", 5).min(100)
}

/// No host is held to fewer listings than this, whatever the share works out
/// to. A share of a small catalog rounds to a handful of records, and cutting
/// one API's endpoint set in half is not what the rule is for.
pub const MIN_PER_HOST: usize = 50;

/// Records one host may hold in a full catalog of `cap` before its copies go
/// first, or `None` when the rule is off (`cap` of 0, or a share of 0 or 100).
pub fn max_per_host(cap: usize) -> Option<usize> {
    let pct = max_host_share_percent();
    if cap == 0 || pct == 0 || pct >= 100 {
        return None;
    }
    let share = (cap as u64).saturating_mul(pct).div_ceil(100) as usize;
    Some(share.max(MIN_PER_HOST))
}

// ============================================================================
// Health prober. Every probe is a TLS handshake, so these are CPU.
// ============================================================================

/// Seconds between prober wake-ups.
pub fn health_tick_secs() -> u64 {
    positive("DISCOVERY_HEALTH_TICK", 60)
}

/// Probes issued per second, averaged over a tick. The per-tick budget is this
/// times the tick, and it is the number this phase must not raise.
pub fn health_max_rps() -> u64 {
    positive("DISCOVERY_HEALTH_MAX_RPS", 2)
}

/// Probes in flight at once.
pub fn health_concurrency() -> usize {
    positive("DISCOVERY_HEALTH_CONCURRENCY", 8) as usize
}

/// The whole per-tick probe allowance, demand and periodic together.
pub fn health_budget_per_tick() -> usize {
    (health_max_rps().saturating_mul(health_tick_secs())).max(1) as usize
}

/// Minimum seconds between uploads of the liveness overlay.
pub fn health_persist_secs() -> u64 {
    num("DISCOVERY_HEALTH_PERSIST_SECS", 300)
}

// ============================================================================
// Revalidation (P2)
// ============================================================================

/// Share of the per-tick budget reserved for the periodic sweep.
///
/// Percent. The demand queue may spend the rest. Without a floor a permanently
/// busy resource would hold the whole allowance and the long tail would never be
/// probed again -- which is the starvation the annex names, and it is worse than
/// a slow refresh because nothing reports it.
pub fn long_tail_share() -> u64 {
    num("DISCOVERY_REVALIDATION_LONG_TAIL_PCT", 40).min(100)
}

/// Coalescing window. Repeat requests for the same resource inside it are folded
/// into the one job.
pub fn revalidation_window_secs() -> u64 {
    positive("DISCOVERY_REVALIDATION_WINDOW", 300)
}

/// Most resources the demand queue will hold.
pub fn revalidation_queue_cap() -> usize {
    positive("DISCOVERY_REVALIDATION_QUEUE_CAP", 500) as usize
}

/// Most demand counts one entry can accumulate before it stops mattering.
pub fn revalidation_demand_cap() -> u32 {
    positive("DISCOVERY_REVALIDATION_DEMAND_CAP", 50) as u32
}

/// Probes one host may receive from the demand queue in one tick.
pub fn revalidation_per_host_per_tick() -> usize {
    positive("DISCOVERY_REVALIDATION_PER_HOST", 2) as usize
}

/// First backoff step after an origin refuses. Doubles per strike.
pub fn revalidation_base_backoff_secs() -> u64 {
    positive("DISCOVERY_REVALIDATION_BACKOFF_BASE", 60)
}

/// Ceiling for any backoff, including one an origin asked for.
pub fn revalidation_max_backoff_secs() -> u64 {
    positive("DISCOVERY_REVALIDATION_BACKOFF_MAX", 3_600)
}

/// Entries the owner claims from the shared queue per tick.
pub fn revalidation_claim_max() -> usize {
    positive("DISCOVERY_REVALIDATION_CLAIM_MAX", 100) as usize
}

/// Most URLs the shared DynamoDB set will hold.
pub fn revalidation_shared_cap() -> usize {
    positive("DISCOVERY_REVALIDATION_SHARED_CAP", 500) as usize
}

/// TTL on the shared queue item, so a queue nobody drains disappears.
pub fn revalidation_shared_ttl_secs() -> u64 {
    positive("DISCOVERY_REVALIDATION_SHARED_TTL", 3_600)
}

/// Seconds between two probes of a listing that is alive: the periodic sweep
/// that revalidates the WHOLE catalog's prices. Six hours by default, never
/// under fifteen minutes, and never later than the healthy cadence and the
/// verification window already require (`discovery_health::alive_reprobe_secs`).
///
/// Budget, measured 2026-11-22: the 3 043 listings exposed reserve 4 209
/// request slots a pass, ~12 a minute at six hours, out of the 120 a tick
/// allows -- the sweep spends a share of the same allowance, never an extra
/// one. A whole pass is bounded by the host with the most slots, held to
/// `MAX_PER_HOST_PER_TICK` (3) a tick: 368 listings on one host that declare
/// no method take two slots each, one probe a tick, 368 ticks -- 6 h 8 min;
/// every other host is done within 254 (`discovery_health`'s
/// `the_measured_catalog_is_swept_in_six_hours_and_eight_minutes`).
pub fn price_sweep_secs() -> u64 {
    positive("DISCOVERY_PRICE_SWEEP_SECS", 6 * 3600).max(15 * 60)
}

/// Whether a probe that reads a different amount for an offer the listing
/// declares moves the listing to it (`DiscoveryRegistry::adopt_live_price`).
/// Kill-switch, default ON: the live 402 is the price a buyer signs.
pub fn adopt_live_price() -> bool {
    flag("DISCOVERY_ADOPT_LIVE_PRICE", true)
}

/// Seconds between two re-registrations of the same URL. A re-registration
/// probes the listing once (`discovery_health::reregister`), so this bounds
/// what a caller can make the facilitator send to an origin: one probe per URL
/// per window -- one request, or two when the first is refused as the wrong
/// method or body -- on top of the route's own per-IP limit. Never under a
/// minute.
pub fn reregister_cooldown_secs() -> u64 {
    positive("DISCOVERY_REREGISTER_COOLDOWN_SECS", 10 * 60).max(60)
}

/// Whether demand-driven revalidation runs at all. Kill-switch, default ON.
///
/// Off means the prober does only its periodic sweep, which is 2.21.2's
/// behaviour exactly. It is the remedy if this phase ever misbehaves in
/// production, and it does not need a deploy.
pub fn revalidation_enabled() -> bool {
    flag("DISCOVERY_ENABLE_REVALIDATION", true)
}

// ============================================================================
// Observed terms overlay (P1)
// ============================================================================

pub fn terms_fresh_secs() -> u64 {
    positive("DISCOVERY_TERMS_FRESH_SECS", 7 * 24 * 3600)
}

pub fn terms_persist_secs() -> u64 {
    num("DISCOVERY_TERMS_PERSIST_SECS", 300)
}

pub fn terms_max_records() -> usize {
    positive("DISCOVERY_TERMS_MAX_RECORDS", 2_000) as usize
}

// ============================================================================
// Origin proof of ownership (self-registered listings)
// ============================================================================

/// Whether a listing from a route that takes a URL from anyone (a
/// self-registration, a discoverable settlement) is exposed only when its own
/// origin vouches for it (`health.ownership` = `origin-attested`). Default OFF:
/// phase 1 publishes the verdict and hides nothing, so the listings whose
/// origins publish no matching `/.well-known/x402` yet are seen before anybody
/// is hidden for it.
pub fn require_origin_proof() -> bool {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    strict_flag("DISCOVERY_REQUIRE_ORIGIN_PROOF", false, &WARNED)
}

/// Seconds one origin's `/.well-known/x402` answer is reused before the prober
/// reads it again. One read per origin per window, outside the probe budget:
/// six hours is ~4 extra requests a day per origin. Never under five minutes,
/// which would read the file on every probe.
pub fn origin_proof_cache_secs() -> u64 {
    positive("DISCOVERY_ORIGIN_PROOF_CACHE_SECS", 6 * 3600).max(300)
}

/// Seconds a read that did not complete (network error, 429, 5xx) is kept
/// before the origin is asked again: shorter than the window, because it says
/// nothing about ownership. At least a minute, and never longer than
/// [`origin_proof_cache_secs`] -- this is the value in force, and the one
/// `GET /discovery/config` publishes.
pub fn origin_proof_retry_secs() -> u64 {
    positive("DISCOVERY_ORIGIN_PROOF_RETRY_SECS", 15 * 60)
        .max(60)
        .min(origin_proof_cache_secs())
}

// ============================================================================
// The published view
// ============================================================================

/// Every resolved value, as JSON.
///
/// Grouped by what each group costs, because that is the question somebody has
/// when they open it during an incident.
pub fn effective() -> serde_json::Value {
    json!({
        "catalog": {
            "maxResources": max_resources(),
            "maxRegistered": max_registered(),
            "maxRegisteredPerHost": max_registered_per_host(),
            "maxRegisteredPerPayTo": max_registered_per_pay_to(),
            "maxItemsPerSource": max_items_per_source(),
            "maxHostSharePercent": max_host_share_percent(),
            "maxPerHost": max_per_host(max_resources()),
            "scanPastCap": {
                "sources": scan_sources(),
                "pagesPerCycle": scan_pages_per_cycle(),
                "pageSize": scan_page_size(),
            },
        },
        "healthProber": {
            "tickSeconds": health_tick_secs(),
            "maxRps": health_max_rps(),
            "concurrency": health_concurrency(),
            "budgetPerTick": health_budget_per_tick(),
            "overlayPersistSeconds": health_persist_secs(),
            "maxRequestsPerHostPerTick": crate::discovery_health::MAX_PER_HOST_PER_TICK,
            "priceSweepSeconds": price_sweep_secs(),
        },
        "revalidation": {
            "enabled": revalidation_enabled(),
            "longTailSharePercent": long_tail_share(),
            "coalesceWindowSeconds": revalidation_window_secs(),
            "queueCap": revalidation_queue_cap(),
            "demandCap": revalidation_demand_cap(),
            "perHostPerTick": revalidation_per_host_per_tick(),
            "backoffBaseSeconds": revalidation_base_backoff_secs(),
            "backoffMaxSeconds": revalidation_max_backoff_secs(),
            "sharedClaimMax": revalidation_claim_max(),
            "sharedCap": revalidation_shared_cap(),
            "sharedTtlSeconds": revalidation_shared_ttl_secs(),
            "adoptLivePrice": adopt_live_price(),
        },
        "registration": {
            "reregisterCooldownSeconds": reregister_cooldown_secs(),
        },
        "observedTerms": {
            "freshnessWindowSeconds": terms_fresh_secs(),
            "overlayPersistSeconds": terms_persist_secs(),
            "maxRecords": terms_max_records(),
        },
        "ownership": {
            "requireOriginProof": require_origin_proof(),
            "cacheSeconds": origin_proof_cache_secs(),
            "retrySeconds": origin_proof_retry_secs(),
            "maxFileBytes": crate::discovery_health::WELL_KNOWN_MAX_BYTES,
        },
        // The `/bazaar` page reads its `q` cap here instead of typing one.
        "search": {
            "maxQueryChars": crate::discovery_search::MAX_QUERY_CHARS,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_published_view_lists_every_group() {
        let v = effective();
        for group in [
            "catalog",
            "healthProber",
            "revalidation",
            "observedTerms",
            "ownership",
            "search",
            "registration",
        ] {
            assert!(
                v.get(group).is_some(),
                "{group} missing from /discovery/config"
            );
        }
    }

    /// The per-host and per-recipient listing limits: their defaults, an
    /// override, `0` as "no limit", and both in the published view.
    #[test]
    fn the_listing_limits_read_their_variables() {
        for (var, read, default, key) in [
            (
                "DISCOVERY_MAX_REGISTERED_PER_HOST",
                max_registered_per_host as fn() -> usize,
                DEFAULT_MAX_REGISTERED_PER_HOST,
                "maxRegisteredPerHost",
            ),
            (
                "DISCOVERY_MAX_REGISTERED_PER_PAYTO",
                max_registered_per_pay_to as fn() -> usize,
                DEFAULT_MAX_REGISTERED_PER_PAYTO,
                "maxRegisteredPerPayTo",
            ),
        ] {
            std::env::remove_var(var);
            assert_eq!(read(), default as usize, "{var}");
            assert_eq!(effective()["catalog"][key], default, "{key}");
            std::env::set_var(var, "7");
            assert_eq!(read(), 7, "{var}");
            std::env::set_var(var, "0");
            assert_eq!(read(), 0, "{var}: 0 is no limit");
            std::env::remove_var(var);
        }
    }

    #[test]
    fn the_per_tick_budget_is_the_product_of_the_two_knobs() {
        // The invariant this phase rests on: demand refresh spends the SAME
        // allowance the periodic sweep had, never an extra one.
        assert_eq!(
            health_budget_per_tick(),
            (health_max_rps() * health_tick_secs()) as usize
        );
    }

    #[test]
    fn the_price_sweep_is_six_hours_and_published() {
        assert_eq!(price_sweep_secs(), 6 * 3600);
        assert!(adopt_live_price());
        assert_eq!(reregister_cooldown_secs(), 600);
        let published = effective();
        assert_eq!(
            published["healthProber"]["priceSweepSeconds"],
            json!(21_600)
        );
        assert_eq!(
            published["healthProber"]["maxRequestsPerHostPerTick"],
            json!(3)
        );
        assert_eq!(published["revalidation"]["adoptLivePrice"], json!(true));
        assert_eq!(
            published["registration"]["reregisterCooldownSeconds"],
            json!(600)
        );
    }

    #[test]
    fn the_long_tail_keeps_a_reserved_share() {
        let share = long_tail_share();
        assert!(
            share > 0,
            "a reserved share of zero is starvation by default"
        );
        assert!(share <= 100);
    }

    #[test]
    fn defaults_match_what_the_incident_settled_on() {
        // 2.21.2's numbers are load-bearing: they are what took production from
        // 57 % memory and 5 s reads back to 18 % and 0,03 s. A change here is a
        // change to the thing that ended the incident.
        assert_eq!(max_resources(), 2_000);
        assert_eq!(max_registered(), 10_000);
        assert_eq!(max_items_per_source(), 1_000);
        assert_eq!(health_max_rps(), 2);
        assert_eq!(health_concurrency(), 8);
    }

    #[test]
    fn the_scan_past_the_cap_is_coinbase_eight_pages_of_a_thousand() {
        assert_eq!(scan_sources(), ["coinbase"]);
        assert_eq!(scan_pages_per_cycle(), 8);
        assert_eq!(scan_page_size(), 1_000);
        let published = effective();
        assert_eq!(
            published["catalog"]["scanPastCap"],
            json!({"sources": ["coinbase"], "pagesPerCycle": 8, "pageSize": 1000})
        );
    }

    #[test]
    fn the_host_share_is_a_share_of_the_cap_with_a_floor() {
        assert_eq!(max_host_share_percent(), 5);
        assert_eq!(max_per_host(2_000), Some(100));
        assert_eq!(max_per_host(10_000), Some(500));
        // A share of a small catalog never cuts a host below the floor.
        assert_eq!(max_per_host(10), Some(MIN_PER_HOST));
        // No cap, no share of it.
        assert_eq!(max_per_host(0), None);
        let published = effective();
        assert_eq!(published["catalog"]["maxPerHost"], 100);
        assert_eq!(published["catalog"]["maxHostSharePercent"], 5);
    }

    /// Puts a variable back as it was when dropped, so a failing assert inside
    /// cannot leave it set for every test after it on the same thread.
    struct EnvRestore(&'static str, Option<String>);

    impl EnvRestore {
        fn new(name: &'static str) -> Self {
            Self(name, std::env::var(name).ok())
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.1 {
                Some(v) => std::env::set_var(self.0, v),
                None => std::env::remove_var(self.0),
            }
        }
    }

    #[test]
    fn the_origin_proof_windows_have_floors() {
        let _cache = EnvRestore::new("DISCOVERY_ORIGIN_PROOF_CACHE_SECS");
        let _retry = EnvRestore::new("DISCOVERY_ORIGIN_PROOF_RETRY_SECS");
        std::env::remove_var("DISCOVERY_ORIGIN_PROOF_CACHE_SECS");
        std::env::remove_var("DISCOVERY_ORIGIN_PROOF_RETRY_SECS");
        assert_eq!(origin_proof_cache_secs(), 6 * 3600);
        assert_eq!(origin_proof_retry_secs(), 15 * 60);
        assert_eq!(effective()["ownership"]["retrySeconds"], 15 * 60);
        std::env::set_var("DISCOVERY_ORIGIN_PROOF_CACHE_SECS", "1");
        std::env::set_var("DISCOVERY_ORIGIN_PROOF_RETRY_SECS", "1");
        assert_eq!(
            origin_proof_cache_secs(),
            300,
            "a window of 1 s reads the file on every probe"
        );
        assert_eq!(origin_proof_retry_secs(), 60);
    }

    /// What `f` logs, as plain text.
    fn logged(f: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
            type Writer = Buffer;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }
        let buffer = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buffer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buffer.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// The retry window published is the one in force: a failed read is never
    /// kept longer than an answer, so past the cache window the retry is the
    /// cache window, and `GET /discovery/config` says that and not the value
    /// set (refutation of #122, P3-5).
    #[test]
    fn the_published_retry_window_is_the_one_in_force() {
        let _cache = EnvRestore::new("DISCOVERY_ORIGIN_PROOF_CACHE_SECS");
        let _retry = EnvRestore::new("DISCOVERY_ORIGIN_PROOF_RETRY_SECS");
        std::env::set_var("DISCOVERY_ORIGIN_PROOF_CACHE_SECS", "300");
        std::env::set_var("DISCOVERY_ORIGIN_PROOF_RETRY_SECS", "900");
        assert_eq!(origin_proof_retry_secs(), 300);
        assert_eq!(effective()["ownership"]["retrySeconds"], 300);
        assert_eq!(effective()["ownership"]["cacheSeconds"], 300);
    }

    /// A value that is set and cannot be used is the default, and says so:
    /// once per value, not once per read (the owner's configuration rule 4).
    #[test]
    fn a_value_that_cannot_be_used_is_the_default_and_says_so() {
        let var = "DISCOVERY_ORIGIN_PROOF_RETRY_SECS";
        let _cache = EnvRestore::new("DISCOVERY_ORIGIN_PROOF_CACHE_SECS");
        let _retry = EnvRestore::new(var);
        std::env::remove_var("DISCOVERY_ORIGIN_PROOF_CACHE_SECS");
        for value in ["15 min (typo, P3-5)", "0"] {
            std::env::set_var(var, value);
            let log = logged(|| assert_eq!(origin_proof_retry_secs(), 15 * 60, "{value:?}"));
            assert!(
                log.contains(var) && log.contains("WARN"),
                "{value:?}: {log:?}"
            );
            let again = logged(|| assert_eq!(origin_proof_retry_secs(), 15 * 60));
            assert_eq!(again, "", "{value:?}: warned on every read");
        }
        // A number is a number: no warning, whatever it resolves to.
        std::env::set_var(var, "1200");
        let log = logged(|| assert_eq!(origin_proof_retry_secs(), 1200));
        assert_eq!(log, "");
        // Zero is a value for a parameter that takes it.
        let persist = "DISCOVERY_HEALTH_PERSIST_SECS";
        let _persist = EnvRestore::new(persist);
        std::env::set_var(persist, "0");
        let log = logged(|| assert_eq!(health_persist_secs(), 0));
        assert_eq!(log, "");
    }

    /// Phase 1 of the origin proof hides nothing, and a typo can never turn
    /// phase 2 on: only `true`/`1` do, anything else is the default.
    #[test]
    fn the_origin_proof_is_off_by_default_and_a_typo_cannot_turn_it_on() {
        let var = "DISCOVERY_REQUIRE_ORIGIN_PROOF";
        let _restore = EnvRestore::new(var);
        std::env::remove_var(var);
        assert!(!require_origin_proof());
        for (value, want) in [
            ("true", true),
            ("TRUE", true),
            ("1", true),
            ("false", false),
            ("0", false),
            ("flase", false),
            ("yes", false),
            ("", false),
        ] {
            std::env::set_var(var, value);
            assert_eq!(require_origin_proof(), want, "{value:?}");
        }
        std::env::set_var(var, "true");
        assert_eq!(effective()["ownership"]["requireOriginProof"], true);
    }

    /// The `q` cap is defined once (`MAX_QUERY_CHARS`, which the handler
    /// enforces); the `/bazaar` page reads it from here and types none of its
    /// own, so the page and the server cannot disagree about it again.
    #[test]
    fn the_bazaar_page_reads_the_query_cap_it_does_not_type_one() {
        assert_eq!(
            effective()["search"]["maxQueryChars"],
            crate::discovery_search::MAX_QUERY_CHARS
        );
        let page = include_str!("../static/bazaar.html");
        assert!(
            page.contains("search.maxQueryChars"),
            "the page must read the cap from /discovery/config"
        );
        assert!(
            !page.contains("slice(0, 128)") && !page.contains("slice(0, 400)"),
            "the page must not cut `q` at a number of its own"
        );
    }
}
