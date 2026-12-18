//! Bazaar Discovery Registry for x402 v2.
//!
//! This module implements a persistent registry for discoverable paid API endpoints.
//! Resource providers can register their endpoints, and clients can query the registry
//! to find available paid services.
//!
//! # Resource Types
//!
//! The registry supports the following resource types:
//! - `http`: Standard HTTP API endpoints that accept x402 payments
//! - `mcp`: Model Context Protocol endpoints
//! - `a2a`: Agent-to-Agent protocol endpoints
//! - `facilitator`: x402 payment facilitator services (do not require payments themselves)
//!
//! # Architecture
//!
//! The registry uses a hybrid approach for fast reads with persistent storage:
//!
//! ```text
//! Client Request
//!       |
//!       v
//! In-Memory Cache (Arc<RwLock<HashMap>>) <-- Fast reads (~1ms)
//!       |
//!       v (on writes, async)
//! DiscoveryStore (S3/DynamoDB/Postgres) <-- Persistent storage
//! ```
//!
//! - Reads: Always from in-memory cache (fast, concurrent)
//! - Writes: Update cache immediately, persist to store asynchronously
//! - Startup: Load all resources from store into cache
//!
//! # Example
//!
//! ```rust,ignore
//! use x402_rs::discovery::DiscoveryRegistry;
//! use x402_rs::discovery_store::S3Store;
//! use x402_rs::types_v2::{DiscoveryResource, RegisterResourceRequest};
//!
//! // Create with S3 persistence
//! let store = S3Store::from_env().await?;
//! let registry = DiscoveryRegistry::with_store(store).await?;
//!
//! // Or create without persistence (in-memory only)
//! let registry = DiscoveryRegistry::new();
//!
//! // Register a resource (persisted automatically)
//! registry.register(resource).await?;
//!
//! // Query resources (from memory, fast)
//! let response = registry.list(10, 0, None).await;
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

use crate::discovery_revalidation::{NotVerifiable, RefreshReason, RevalidationState};
use crate::discovery_search::{Constraints, SearchQuery, SortOrder};
use crate::discovery_store::{DiscoveryStore, NoOpStore, StoreError, Version};
use crate::types_v2::{
    CurationInfo, DiscoveryFilters, DiscoveryResource, DiscoveryResponse, DiscoverySource,
    HealthState, HealthStatus, Pagination, Tier,
};

// ============================================================================
// Error Types
// ============================================================================

/// Errors that can occur during discovery operations.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// Resource with this URL already exists
    #[error("Resource already registered: {0}")]
    AlreadyExists(String),

    /// Resource not found
    #[error("Resource not found: {0}")]
    NotFound(String),

    /// Invalid URL format
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    /// Invalid resource type. Debug-formatted: it is the caller's text, and
    /// this message is logged.
    #[error("Invalid resource type: {0:?}. Expected: http, mcp, or a2a")]
    InvalidResourceType(String),

    /// No payment methods specified
    #[error("At least one payment method must be specified in 'accepts'")]
    NoPaymentMethods,

    /// Storage error
    #[error("Storage error: {0}")]
    StorageError(#[from] StoreError),

    /// The catalog holds as many listings as it takes; a new URL waits until
    /// it holds fewer ([`crate::discovery_config::max_registered`]).
    #[error("The catalog is full: it holds {limit} listings and takes no new URL")]
    CatalogFull { limit: usize },

    /// The URL's host already holds as many listings as one host may
    /// ([`crate::discovery_config::max_registered_per_host`]).
    #[error("The host {host} holds {limit} listings and takes no new URL")]
    HostListingLimit { host: String, limit: usize },

    /// A recipient the listing pays is already paid by as many listings as one
    /// recipient may be ([`crate::discovery_config::max_registered_per_pay_to`]).
    #[error("The recipient {pay_to} is paid by {limit} listings and takes no new URL")]
    PayToListingLimit { pay_to: String, limit: usize },

    /// The URL's host is one the catalog does not list
    /// ([`crate::discovery_security::refuse_listing_host`]).
    #[error("URL host {host}: {}", refusal.explain())]
    ListingHostRefused {
        host: String,
        refusal: crate::discovery_security::ListingHostRefusal,
    },
}

/// Why a NEW listing would take its host or one of its recipients past its
/// limit, if it would ([`crate::discovery_config::max_registered_per_host`],
/// [`crate::discovery_config::max_registered_per_pay_to`]). Counts every
/// listing `held`, whatever its source or state, as the catalog limit does,
/// and hosts by [`host_key`], as the catalog's own per-host share does; one
/// pass over the catalog per limit, under the write guard the caller already
/// holds.
fn listing_quota_refusal(
    held: &HashMap<String, DiscoveryResource>,
    new: &DiscoveryResource,
) -> Option<DiscoveryError> {
    let per_host = crate::discovery_config::max_registered_per_host();
    if per_host > 0 {
        let host = host_key(&new.url);
        let on_host = held.values().filter(|r| host_key(&r.url) == host).count();
        if on_host >= per_host {
            return Some(DiscoveryError::HostListingLimit {
                host,
                limit: per_host,
            });
        }
    }
    let per_pay_to = crate::discovery_config::max_registered_per_pay_to();
    if per_pay_to > 0 {
        let recipients: std::collections::HashSet<&crate::types::MixedAddress> =
            new.accepts.iter().map(|a| &a.pay_to).collect();
        for pay_to in recipients {
            let paying = held
                .values()
                .filter(|r| r.accepts.iter().any(|a| &a.pay_to == pay_to))
                .count();
            if paying >= per_pay_to {
                return Some(DiscoveryError::PayToListingLimit {
                    pay_to: pay_to.to_string(),
                    limit: per_pay_to,
                });
            }
        }
    }
    None
}

/// How a bulk import treats incoming resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportPolicy {
    /// Full `validate_resource()` — used by `POST /discovery/register`.
    Strict,
    /// Apply the curation filter, silently dropping failures with per-rule
    /// counters — used by the aggregator and crawler.
    Filtered,
}

/// Clock skew allowed on feed-supplied `last_updated` before it is treated as
/// a future-timestamp poisoning attempt (F5).
const FUTURE_TIMESTAMP_SKEW_SECS: u64 = 300;

/// How many times a snapshot the store refused is computed again on top of the
/// published catalog before the cycle gives up
/// ([`DiscoveryRegistry::publish_snapshot`]).
///
/// Bounded, because every retry reads the whole catalog. A refusal takes a
/// write by another replica inside one import; two in a row are already rare.
/// Giving up overwrites nothing, and the next cycle starts from a fresh read.
const MAX_PUBLISH_ATTEMPTS: u32 = 3;

/// How many times [`DiscoveryRegistry::adopt_store`] reads the store when
/// writes of this task's own keep arriving while it does. Each round first
/// applies the writes queued until then.
const MAX_ADOPT_ROUNDS: u32 = 3;

/// What [`DiscoveryRegistry::adopt_store`] did with the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adopted {
    /// Replaced by the published catalog: the change is computed again on top.
    Replaced,
    /// Kept, and the store is where the cache was read from (S3's
    /// `ConditionalRequestConflict`): published again as is.
    Unmoved,
    /// Kept, behind the store: writes of this task's own kept arriving while
    /// it was read, so it could not be replaced, and a snapshot of it would be
    /// refused.
    Busy,
}

/// What one [`DiscoveryRegistry::import`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportOutcome {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    /// The import changed the catalog and its snapshot never reached the
    /// store: this task's cache holds it, the other replicas do not, and the
    /// next cycle computes it again from a fresh read.
    pub unpublished: bool,
}

/// What one pass of [`DiscoveryRegistry::bulk_import`] did to the cache.
struct ImportPass {
    added: usize,
    updated: usize,
    skipped: usize,
    reject_counts: HashMap<&'static str, usize>,
    /// Listings whose declared recipients this pass changed.
    recipients_changed: Vec<String>,
    /// The catalog to publish; `None` when there is nothing to publish.
    publish: Option<CatalogSnapshot>,
}

/// A copy of the cache taken to be published, read under one catalog guard
/// ([`DiscoveryRegistry::publish_snapshot`]).
struct CatalogSnapshot {
    resources: Vec<DiscoveryResource>,
    /// The store version the cache was a copy of.
    base: Version,
    /// The catalog generation it was taken at: any later change to the cache --
    /// a refresh replacing it, a local write -- moves it.
    generation: u64,
}

/// Most resources the in-memory catalog will hold.
///
/// # Why there is a number here at all
///
/// There was not one, and on 2026-09-10 that stopped being free. Fixing the
/// Coinbase feed parser (2.20.0) turned a source that had been failing entirely
/// into one that returns tens of thousands of resources: the aggregation cycle
/// went from `Total resources aggregated total=752` to `total=29133` inside the
/// same minute, and to 43 410 eighteen minutes later. The catalog followed --
/// 24 636 records and 14.5 MB in S3 at 16:48Z, **39 593 records and 98.5 MB at
/// 17:06Z** -- and every whole-catalog operation followed it: the resident
/// footprint, the snapshot the import clones, the scan `list()` does per
/// request, the URL set the health prober copies per tick.
///
/// Measured on that exact object, release build: **520 MB resident** for 39 593
/// records, 13.4 KB each. The task is provisioned with 2 GiB and one vCPU.
///
/// # The number, measured twice
///
/// 2.21.1 set this to 20 000 on an estimate of 13.4 KB resident per record. That
/// estimate was taken in a process that had also just parsed a 98 MB file, so it
/// mixed the live structures with the allocator arena the parse left behind, and
/// it was wrong in both directions at once. 20 000 did not restore the baseline:
/// production sat flat at **57 % of 2 GiB** and reads stayed at 2,7-5,3 s.
///
/// Measured properly -- one scenario per process, against objects that really
/// are that size, release build:
///
/// | records | object | resident |
/// |---:|---:|---:|
/// | 20 000 | 45 MB | 440 MB |
/// | 10 000 | 23 MB | 224 MB |
/// | 5 000 | 12 MB | 119 MB |
/// | **2 000** | **4,8 MB** | **54 MB** |
/// | 752 (the 2.19.0 baseline) | 1,8 MB | 25 MB |
///
/// Linear, at ~22 KB of process RSS per record. So 2 000 is ~54 MB, twice the
/// baseline this service ran on for months, and it leaves the whole 2 GiB for
/// everything else.
///
/// # Why trimming after the fact could not fix it
///
/// RSS is a high-water mark. Loading 20 000 records and then trimming to 2 000
/// measured 420 MB after the parse and **386 MB after the trim**: dropping 90 %
/// of the records returned 8 % of the memory, because the allocator keeps the
/// arena. Whatever peak a task reaches, it holds. That is why the memory was
/// FLAT at 57 % rather than settling, and why the fix has to be that the object
/// is small, not that we shrink it after reading it.
pub(crate) const DEFAULT_MAX_RESOURCES: usize = 2_000;

/// Hosts listed in `GET /discovery/stats` `topHosts`.
const TOP_HOSTS_IN_STATS: usize = 10;

/// [`DEFAULT_MAX_RESOURCES`], overridable. `0` disables the cap.
fn max_resources() -> usize {
    crate::discovery_config::max_resources()
}

/// Who goes first when a full catalog has to shed records, lowest first.
///
/// Only aggregated copies are ranked at all: a first-hand record is never
/// evicted (see [`enforce_capacity`]). Before 2.47.0 there was one class, the
/// oldest copy. Two go ahead of it now, because a catalog of 2 000 slots held
/// 1 043 of them for four hosts on 2026-10-01 -- most of them one templated
/// family each -- while whole kinds of service had no listing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EvictionClass {
    /// A copy in a templated family (`/packs/{id}`, `/token/{address}/whales`)
    /// another member of which stays: the family is collapsed to its newest
    /// member before anything else is touched.
    FamilyDuplicate = 0,
    /// A copy from a host holding more than its share of the catalog
    /// ([`crate::discovery_config::max_per_host`]), oldest first.
    OverHostShare = 1,
    /// Everything else: the oldest copy, as it always was.
    Oldest = 2,
}

/// Whether a path segment is a value rather than a name: it carries a digit
/// (`0042`, `0x8335...`, `v1`), is an all-capitals ticker (`AAPL`), or is a
/// template placeholder (`{id}`, `:id`, and their percent-encoded forms).
fn variable_segment(segment: &str) -> bool {
    segment.chars().any(|c| c.is_ascii_digit())
        || segment.starts_with(':')
        || segment.contains(['{', '}'])
        || segment.to_ascii_lowercase().contains("%7b")
        || ((2..=6).contains(&segment.len()) && segment.chars().all(|c| c.is_ascii_uppercase()))
}

/// A last path segment that reads as a generated slug -- four or more words
/// joined by `-` or `_`, like `demand-company-oracle-revenue` -- stands for its
/// first word and a wildcard. Measured on the catalog of 2026-10-01: one host's
/// 400 listings were all `/x402/demand-<four to seven words>`, with no digit to
/// give the template away. A short name (`get-price`, `stock-quote`) is an
/// endpoint, not an instance.
fn slug_template(segment: &str) -> Option<String> {
    let mut words = segment.split(['-', '_']).filter(|w| !w.is_empty());
    let first = words.next()?;
    (words.count() >= 3).then(|| format!("{first}-*"))
}

/// The templated family a listing belongs to: its host and its path with each
/// variable segment written `*` and a slug-like last segment written as its
/// first word and `*`. `None` when nothing is variable -- such a URL is an
/// endpoint of its own, not an instance of a template.
fn template_family(url: &url::Url) -> Option<String> {
    let segments: Vec<&str> = url.path().split('/').collect();
    let last = segments.len() - 1;
    let mut variable = false;
    let path: Vec<String> = segments
        .iter()
        .enumerate()
        .map(|(i, segment)| {
            if variable_segment(segment) {
                variable = true;
                "*".to_string()
            } else if let Some(template) = (i == last).then(|| slug_template(segment)).flatten() {
                variable = true;
                template
            } else {
                segment.to_string()
            }
        })
        .collect();
    variable.then(|| format!("{}{}", host_key(url), path.join("/")))
}

/// The host a record counts against: its URL's host, lowercased, without a
/// trailing dot. Exact, not the registrable domain -- telling `a.workers.dev`
/// from `b.workers.dev` would need the public suffix list, and two tenants of
/// one platform are two sellers.
fn host_key(url: &url::Url) -> String {
    url.host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// What a relevance result shares the top of the page with
/// ([`crate::discovery_search::diversify`]): its host, the set of recipients
/// its payment options pay, and its templated family when it has one.
/// Grouping by recipients is how one seller on many hosts, or a reseller
/// paying one address from all of them, keeps two places and not the page --
/// in the ranking only: a first-hand listing is never refused or evicted for
/// it.
///
/// The WHOLE set, as one group: grouped by each recipient it names, or by its
/// first, a listing could name a competitor's address in an option (first or
/// not, on a network nobody pays on) and spend that competitor's places with
/// it. A set that also holds its own address is not the competitor's set.
fn result_groups(r: &DiscoveryResource) -> Vec<crate::discovery_search::Group> {
    use crate::discovery_search::{pay_to_key, Group};
    let mut groups = vec![Group::Host(host_key(&r.url))];
    let recipients: std::collections::BTreeSet<String> = r
        .accepts
        .iter()
        .map(|a| pay_to_key(&a.pay_to.to_string()))
        .collect();
    if !recipients.is_empty() {
        groups.push(Group::PayTo(
            recipients.into_iter().collect::<Vec<_>>().join(" "),
        ));
    }
    groups.extend(template_family(&r.url).map(Group::Family));
    groups
}

/// How much a copy is worth keeping when a full catalog has to shed one,
/// lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    /// Not shown, not on hold: never probed, or not answering a valid 402.
    Pending = 0,
    /// Held in quarantine less than
    /// [`crate::discovery_health::QUARANTINE_PROTECTION_SECS`]: a verdict in
    /// progress. A newcomer never displaces it, and it goes before any copy
    /// the public surface shows.
    Held = 1,
    /// Shown by the public surface (verified alive).
    Exposed = 2,
}

/// One aggregated copy's place in the eviction order. Sorted ascending, the
/// first is the first to go.
///
/// [`Standing`] is the first key: a copy the public surface shows is evicted
/// only after every copy it does not, and a copy on hold only after every
/// pending one, whatever their class or age. A pending copy -- not yet
/// verified alive -- never displaces either.
///
/// Only aggregated copies are in this order, so that guarantee holds among
/// them: a first-hand record is never evicted, and counts against the cap
/// whatever its health.
type EvictionKey = (Standing, EvictionClass, u64, String);

/// Every aggregated copy in `cache`, in the order a full catalog evicts them:
/// pending before exposed, then by [`EvictionClass`], then oldest
/// `last_updated`, then URL.
///
/// The URL is the last key so that ties -- an undated feed stamps one fetch
/// time on its whole page -- are broken the same way on every replica and after
/// every restart, not in whatever order the map iterates.
///
/// The host share is counted AFTER the family duplicates are set aside: a host
/// whose 388 listings are one template is one family, and collapsing it is what
/// brings it under its share. A family keeps an exposed member over a pending
/// one, and a host over its share gives back its pending copies first.
fn eviction_order(
    cache: &HashMap<String, DiscoveryResource>,
    per_host: Option<usize>,
    exposed: &std::collections::HashSet<String>,
    held: &std::collections::HashSet<String>,
) -> Vec<EvictionKey> {
    let aggregated = |r: &DiscoveryResource| matches!(r.source, DiscoverySource::Aggregated);
    let shown = |url: &str| {
        if exposed.contains(url) {
            Standing::Exposed
        } else if held.contains(url) {
            Standing::Held
        } else {
            Standing::Pending
        }
    };

    // 1. Families: an exposed member stays over a pending one, then the newest
    //    (on a tie, the lowest URL); every other aggregated member is a
    //    duplicate.
    let mut families: HashMap<String, Vec<(&String, &DiscoveryResource)>> = HashMap::new();
    for (url, r) in cache {
        if let Some(family) = template_family(&r.url) {
            families.entry(family).or_default().push((url, r));
        }
    }
    let mut duplicates: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for members in families.values().filter(|m| m.len() > 1) {
        let keeper = members
            .iter()
            .max_by(|a, b| {
                shown(a.0)
                    .cmp(&shown(b.0))
                    .then_with(|| a.1.last_updated.cmp(&b.1.last_updated))
                    .then_with(|| b.0.cmp(a.0))
            })
            .map(|(url, _)| url.as_str());
        for (url, r) in members {
            if Some(url.as_str()) != keeper && aggregated(r) {
                duplicates.insert(url.as_str());
            }
        }
    }

    // 2. The host share, over what remains. First-hand records count toward
    //    their host's share and are never the ones marked; pending copies are
    //    marked before exposed ones.
    let mut over_share: std::collections::HashSet<&str> = std::collections::HashSet::new();
    if let Some(per_host) = per_host {
        // Records a host holds, and its aggregated copies as
        // `(standing, last_updated, url)`.
        type Held<'a> = (usize, Vec<(Standing, u64, &'a str)>);
        let mut by_host: HashMap<String, Held> = HashMap::new();
        for (url, r) in cache {
            if duplicates.contains(url.as_str()) {
                continue;
            }
            let entry = by_host.entry(host_key(&r.url)).or_default();
            entry.0 += 1;
            if aggregated(r) {
                entry.1.push((shown(url), r.last_updated, url.as_str()));
            }
        }
        for (held, mut copies) in by_host.into_values() {
            if held <= per_host {
                continue;
            }
            copies.sort_unstable();
            over_share.extend(
                copies
                    .into_iter()
                    .take(held - per_host)
                    .map(|(_, _, url)| url),
            );
        }
    }

    // 3. One order over every aggregated copy.
    let mut order: Vec<EvictionKey> = cache
        .iter()
        .filter(|(_, r)| aggregated(r))
        .map(|(url, r)| {
            let class = if duplicates.contains(url.as_str()) {
                EvictionClass::FamilyDuplicate
            } else if over_share.contains(url.as_str()) {
                EvictionClass::OverHostShare
            } else {
                EvictionClass::Oldest
            };
            (shown(url), class, r.last_updated, url.clone())
        })
        .collect();
    order.sort_unstable();
    order
}

/// What a new aggregated copy has to clear to get into a FULL catalog.
///
/// # Why admission has to be checked, and not just eviction
///
/// 2.21.1 admitted everything and evicted afterwards. That looks equivalent and
/// is not, because the feed republishes what we evicted. Measured over five
/// cycles of one unchanged page larger than the cap:
///
/// ```text
/// cycle 1: added=25 updated=0 skipped=0  held=10
/// cycle 2: added=15 updated=0 skipped=10 held=10
/// cycle 3: added=15 updated=0 skipped=10 held=10
/// ```
///
/// The catalog contents never change, and `added=15` forever -- the records the
/// cap dropped are no longer in the cache, so next cycle they arrive as new,
/// get inserted, and get dropped again. Three consequences, all paid every
/// cycle: the whole snapshot is serialized and uploaded although nothing
/// changed, `added` in the logs is permanently fiction, and -- the expensive one
/// -- a re-added record has no health record, so [`crate::discovery_health`]
/// treats it as never probed and probes it again. At ~9 000 re-added records per
/// cycle that is a self-inflicted probe storm, which is what the CPU bursts
/// every minute actually were.
///
/// # The rule, mirroring [`eviction_order`]
///
/// A newcomer has never been probed, so it is pending, and it may only take the
/// place of another pending copy. It is refused at the door when it would be the
/// first thing evicted:
///
/// - one of a templated family the catalog already holds (`template-family`);
/// - one from a host already at its share (`host-share`);
/// - otherwise, while the catalog holds pending family duplicates or pending
///   copies over a host's share, it gets in and one of those makes room for it;
///   once there are none, it has to be newer than the oldest pending copy, and
///   when every evictable copy is exposed it does not get in at all
///   (`over-capacity`).
///
/// A catalog with room takes everything; [`enforce_capacity`] then trims in
/// the same order, and the next cycle this refuses what that trimmed.
struct Admission {
    full: bool,
    per_host: Option<usize>,
    /// Families the catalog holds a member of.
    families: std::collections::HashSet<String>,
    /// Records per host, family duplicates aside.
    held_by_host: HashMap<String, usize>,
    /// Pending copies that would be evicted ahead of the oldest pending one.
    displaceable: usize,
    /// The oldest pending copy outside those: what a newcomer must beat once
    /// they are gone. `u64::MAX` when there is none -- only exposed copies, or
    /// nothing evictable at all -- which refuses every newcomer.
    oldest: u64,
}

impl Admission {
    fn new(
        cache: &HashMap<String, DiscoveryResource>,
        cap: usize,
        exposed: &std::collections::HashSet<String>,
        held: &std::collections::HashSet<String>,
    ) -> Self {
        let mut admission = Self {
            full: false,
            per_host: None,
            families: std::collections::HashSet::new(),
            held_by_host: HashMap::new(),
            displaceable: 0,
            oldest: u64::MAX,
        };
        if cap == 0 || cache.len() < cap {
            return admission;
        }
        let per_host = crate::discovery_config::max_per_host(cap);
        let order = eviction_order(cache, per_host, exposed, held);
        let duplicates: std::collections::HashSet<&str> = order
            .iter()
            .filter(|(_, class, _, _)| *class == EvictionClass::FamilyDuplicate)
            .map(|(_, _, _, url)| url.as_str())
            .collect();
        for (url, r) in cache {
            if let Some(family) = template_family(&r.url) {
                admission.families.insert(family);
            }
            if !duplicates.contains(url.as_str()) {
                *admission.held_by_host.entry(host_key(&r.url)).or_insert(0) += 1;
            }
        }
        admission.full = true;
        admission.per_host = per_host;
        let pending = || {
            order
                .iter()
                .filter(|(standing, _, _, _)| *standing == Standing::Pending)
        };
        admission.displaceable = pending()
            .filter(|(_, class, _, _)| *class != EvictionClass::Oldest)
            .count();
        admission.oldest = pending()
            .find(|(_, class, _, _)| *class == EvictionClass::Oldest)
            .map(|(_, _, last_updated, _)| *last_updated)
            .unwrap_or(u64::MAX);
        admission
    }

    /// `Err(rule)` when `r` -- an aggregated copy the catalog does not hold --
    /// would be the first thing evicted.
    fn admit(&mut self, r: &DiscoveryResource) -> Result<(), &'static str> {
        if !self.full {
            return Ok(());
        }
        let family = template_family(&r.url);
        if family.as_ref().is_some_and(|f| self.families.contains(f)) {
            return Err("template-family");
        }
        let host = host_key(&r.url);
        let held = self.held_by_host.get(&host).copied().unwrap_or(0);
        if self.per_host.is_some_and(|per_host| held >= per_host) {
            return Err("host-share");
        }
        if self.displaceable > 0 {
            self.displaceable -= 1;
        } else if r.last_updated <= self.oldest {
            return Err("over-capacity");
        }
        if let Some(family) = family {
            self.families.insert(family);
        }
        *self.held_by_host.entry(host).or_insert(0) += 1;
        Ok(())
    }
}

/// Trim `cache` to `cap`, dropping the least defensible records first.
///
/// Eviction is by PROVENANCE before recency, and that order is the whole point.
/// A resource somebody registered with us, or that we watched a payment settle
/// for, or that we read from the origin's own document, is first-hand and
/// irreplaceable: we cannot get it back by asking a third party. An aggregated
/// copy is, by construction, a copy of something still published elsewhere --
/// dropping it costs a re-fetch, and the next cycle will offer it again.
///
/// Within the aggregated tier, [`eviction_order`] decides: every copy the public
/// surface does not show goes before any copy it does; within each, a templated
/// family is collapsed first, then a host over its share gives back its oldest
/// copies, and only then does the oldest `last_updated` go -- the registry's
/// own write clock, so "least recently touched by us" is exactly the record
/// whose absence we are least likely to notice. A catalog under its cap is
/// never touched: the share is an order of eviction, not a second cap.
///
/// `exposed` is [`DiscoveryRegistry::exposed_in`]: the verified-alive rule every
/// public surface applies, so eviction and the listing never disagree about
/// what is shown. At boot the overlays have not been read yet and it is empty,
/// which protects nothing extra -- the snapshot being loaded was trimmed by a
/// task that did know.
///
/// # Why this names `Aggregated` instead of asking [`provenance_rank`]
///
/// They are the same ladder and they must stay in step, but they answer
/// different questions. `provenance_rank` orders authorities so a merge can pick
/// a winner; this one asks something narrower -- *is this record replaceable* --
/// and only the bottom rung is. Evicting "whatever ranks lowest" would start
/// deleting crawled records the moment a catalog held no aggregated ones, which
/// is precisely the first-hand data the rule exists to protect. If a rung is
/// ever added between them, this is the second place to look.
///
/// Returns how many were dropped.
fn enforce_capacity(
    cache: &mut HashMap<String, DiscoveryResource>,
    cap: usize,
    exposed: &std::collections::HashSet<String>,
    held: &std::collections::HashSet<String>,
) -> usize {
    if cap == 0 || cache.len() <= cap {
        return 0;
    }
    let order = eviction_order(
        cache,
        crate::discovery_config::max_per_host(cap),
        exposed,
        held,
    );

    let over = cache.len() - cap;
    let mut dropped = 0;
    let mut by_class = [0usize; 3];
    let mut by_standing = [0usize; 3];
    for (standing, class, _, url) in order.into_iter().take(over) {
        cache.remove(&url);
        dropped += 1;
        by_class[class as usize] += 1;
        by_standing[standing as usize] += 1;
    }
    if by_class[EvictionClass::FamilyDuplicate as usize]
        + by_class[EvictionClass::OverHostShare as usize]
        + by_standing[Standing::Held as usize]
        + by_standing[Standing::Exposed as usize]
        > 0
    {
        info!(
            family_duplicates = by_class[EvictionClass::FamilyDuplicate as usize],
            over_host_share = by_class[EvictionClass::OverHostShare as usize],
            oldest = by_class[EvictionClass::Oldest as usize],
            held = by_standing[Standing::Held as usize],
            exposed = by_standing[Standing::Exposed as usize],
            "evicted to capacity: pending copies first, then held ones, then templated families and crowded hosts"
        );
    }
    if dropped < over {
        // Every remaining record is first-hand. Refusing to evict those is
        // deliberate: going over the cap is a capacity problem with a known
        // answer (a bigger task), and silently deleting the only copy of
        // somebody's listing to stay under a number is not it.
        warn!(
            held = cache.len(),
            cap = cap,
            first_hand = cache.len() - cap,
            "catalog is over capacity and everything left is first-hand; not evicting further"
        );
    }
    dropped
}

/// What an import should do with a record it collides with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportVerdict {
    /// The incoming record wins; write it.
    Replace,
    /// Same offer, same claimed date. Not a change, so not a write.
    Unchanged,
    /// The held record wins; drop the incoming one.
    Keep,
}

/// Where a record's terms came from, as a rank. Higher wins.
///
/// The ladder the annex specifies is *direct observation > verified owner
/// declaration > aggregated feed*, and it exists because a timestamp is not
/// authority. A feed that stamps its copy with today's date has written a date,
/// not learned a price.
///
/// `SelfRegistered` and `Settlement` share a rank: both are first-hand, and no
/// path feeds a settlement-sourced record into an import, so ordering them
/// against each other would be a rule with no caller.
fn provenance_rank(source: DiscoverySource) -> u8 {
    match source {
        // The owner told us directly, or we watched a payment for it settle.
        DiscoverySource::SelfRegistered | DiscoverySource::Settlement => 3,
        // The origin's own well-known document, fetched by us.
        DiscoverySource::Crawled => 2,
        // Somebody else's copy of somebody else's listing.
        DiscoverySource::Aggregated => 1,
    }
}

/// Whether a listing from `source` keeps the terms a re-registration writes
/// ([`crate::discovery_health::reregister`]): one its seller registered, or one
/// a settlement put in place. No import replaces those -- a feed's copy ranks
/// below them ([`import_verdict`]) and the merge keeps their source -- and a
/// later settlement only counts ([`DiscoveryRegistry::track_settlement`]).
///
/// A crawled or aggregated copy is its source's, and the next import of that
/// source puts the source's terms back, which is why
/// [`DiscoveryRegistry::adopt_live_price`] leaves such copies alone too. A
/// re-registration of one is refused rather than answered `updated` for a
/// change that would not last.
pub fn reregistrable(source: DiscoverySource) -> bool {
    matches!(
        source,
        DiscoverySource::SelfRegistered | DiscoverySource::Settlement
    )
}

/// Whether `donor` may fill `target`'s missing description, schema or tags.
///
/// Only a source at least as authoritative as the record it completes. Two
/// aggregated copies complete each other; the origin's own document completes
/// an aggregated copy. A third party's copy never completes an owner's own
/// declaration: what the owner left unsaid is not somebody else's to say on its
/// behalf, and a feed must not be able to put words, or a request schema, on a
/// listing it does not own.
fn may_fill(target: &DiscoveryResource, donor: &DiscoveryResource) -> bool {
    provenance_rank(donor.source) >= provenance_rank(target.source)
}

/// Whether an incoming import should replace the record already held.
///
/// # Why this is not `incoming.last_updated > existing.last_updated`
///
/// It used to be, and the aggregator stamped `now` on any feed entry that
/// carried no date of its own. The two together meant re-downloading unchanged,
/// months-old content was enough to outrank a record that carried a real date --
/// the fetch itself manufactured the evidence of freshness (F6).
///
/// # The order the three rules are applied in
///
/// **1. Same content, same claimed date: nothing happened.** Comparing
/// [`DiscoveryResource::content_fingerprint`] is what separates "this feed
/// republished its page" from "the terms changed". Without it every cycle of an
/// unchanged upstream counts as an update and rewrites a 15 MB snapshot to say
/// the same thing.
///
/// **2. Different authorities are not ordered by the clock.** A third party's
/// copy does not supersede the owner's own declaration because the copy carries
/// a newer date -- the date is the copier's, and it is a statement about when
/// they copied. This is the rule that was missing: every record stored before
/// this phase has no `sourceUpdatedAt` at all (0 of 24 636 in the production
/// snapshot on 2026-09-10), so *every* dated feed entry outranked *every*
/// self-registered listing, purely on a field one side did not have.
///
/// **3. Within one authority, the source's own claim orders the versions.**
/// Five cases, and only the first is a comparison:
///
/// | incoming | existing | verdict |
/// |---|---|---|
/// | dated | dated, older | the newer claim wins |
/// | dated | dated, newer | no |
/// | dated | undated | a dated claim beats an undated record |
/// | undated | dated | **no** -- this is the case that used to invert |
/// | no date between them | | the publisher of the two decides |
///
/// The last row is the one the content hash made answerable. Two entries the
/// dates cannot separate, and the content differs: if the SAME publisher sent
/// both, this is that publisher revising its own entry without moving its own
/// clock, and it is the authority on its own listing, so it lands. If two
/// different publishers of equal rank disagree with no date between them,
/// nothing here can rank them -- and taking whichever was fetched last would
/// make the record flip on every cycle, in crawl order, forever. It stays put.
///
/// Our ingestion clock decides nothing at any step.
fn import_verdict(incoming: &DiscoveryResource, existing: &DiscoveryResource) -> ImportVerdict {
    if incoming.source_updated_at == existing.source_updated_at
        && incoming.content_fingerprint() == existing.content_fingerprint()
    {
        return ImportVerdict::Unchanged;
    }

    let (incoming_rank, existing_rank) = (
        provenance_rank(incoming.source),
        provenance_rank(existing.source),
    );
    if incoming_rank != existing_rank {
        return if incoming_rank > existing_rank {
            ImportVerdict::Replace
        } else {
            ImportVerdict::Keep
        };
    }

    match (incoming.source_updated_at, existing.source_updated_at) {
        (Some(i), Some(e)) if i > e => ImportVerdict::Replace,
        (Some(i), Some(e)) if i < e => ImportVerdict::Keep,
        (Some(_), None) => ImportVerdict::Replace,
        (None, Some(_)) => ImportVerdict::Keep,
        // Equal dates, or no dates at all.
        _ => {
            if incoming.source_facilitator == existing.source_facilitator {
                ImportVerdict::Replace
            } else {
                ImportVerdict::Keep
            }
        }
    }
}

/// Declared `(network, payTo)` pairs, sorted and without repeats.
type RecipientPairs = Vec<(Option<String>, String)>;

/// The declared recipients before and after `incoming` replaces `existing`, as
/// `(network, payTo)` pairs, when they differ as sets -- who the drift baseline
/// the prober checks a live 402 against pays
/// ([`crate::discovery_health::declared_recipients`]).
/// `None` when the merge leaves them as they were: a repricing, a new
/// description or a reordered list is not a change of who gets paid.
fn declared_recipients_changed(
    existing: &DiscoveryResource,
    incoming: &DiscoveryResource,
) -> Option<(RecipientPairs, RecipientPairs)> {
    let pairs = |r: &DiscoveryResource| -> RecipientPairs {
        let set: std::collections::BTreeSet<(Option<String>, String)> =
            crate::discovery_health::declared_recipients(&r.accepts)
                .into_iter()
                .map(|d| (d.network, d.pay_to))
                .collect();
        set.into_iter().collect()
    };
    let (previous, current) = (pairs(existing), pairs(incoming));
    (previous != current).then_some((previous, current))
}

/// Why this resource's price cannot be established by probing it.
///
/// The prober issues one kind of request: an unauthenticated request of the
/// listing URL with the method the listing declares -- a `GET`, or a
/// `POST`/`PUT`/`PATCH` carrying the listing's own example body -- and never a
/// payment. Anything else is a different purchase, and the annex is explicit
/// that we do not fire a seller's real commercial operation to find out what it
/// charges. So a resource that cannot be answered that way is reported as
/// unverifiable rather than queued forever or, worse, probed anyway.
fn not_verifiable_reason(r: &DiscoveryResource) -> Option<NotVerifiable> {
    // A URL template is not an address. Braces in a path are a declaration that
    // the real request is built from parameters we do not have.
    //
    // Both spellings, because `Url::parse` percent-encodes them: a feed that
    // published `/item/{id}` reaches us as `/item/%7Bid%7D`, and checking only
    // for the literal brace would have found none of them.
    let url = r.url.as_str();
    let templated = ['{', '}'].iter().any(|c| url.contains(*c))
        || url.contains("%7B")
        || url.contains("%7b")
        || url.contains("%7D")
        || url.contains("%7d");
    if templated {
        return Some(NotVerifiable::Unprobeable);
    }
    // MCP and A2A endpoints answer a handshake, not a payment challenge. They
    // are probed for liveness, and their price is not observable that way.
    if r.resource_type == "mcp" || r.resource_type == "a2a" {
        return Some(NotVerifiable::NotAGetResource);
    }
    None
}

/// Current Unix time in seconds (0 if the clock is before the epoch).
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `list()` health filter: default hides `quarantined`; `health=any` keeps
/// every status; `health=<status>` filters to that exact status. It applies on
/// top of exposure, which only `alive` listings pass, so it can only narrow.
fn health_visible(health: &HashMap<String, HealthState>, url: &str, filter: Option<&str>) -> bool {
    let status = health
        .get(url)
        .map(|h| h.status)
        .unwrap_or(HealthStatus::Unknown);
    match filter {
        Some(f) if f.eq_ignore_ascii_case("any") => true,
        Some(f) => health_status_label(status).eq_ignore_ascii_case(f),
        None => status != HealthStatus::Quarantined,
    }
}

fn health_status_label(s: HealthStatus) -> &'static str {
    match s {
        HealthStatus::Unknown => "unknown",
        HealthStatus::Alive => "alive",
        HealthStatus::Degraded => "degraded",
        HealthStatus::AuthGated => "auth_gated",
        HealthStatus::Quarantined => "quarantined",
        HealthStatus::Unprobeable => "unprobeable",
    }
}

/// Secondary sort key: liveness rank (alive first).
fn health_rank(health: &HashMap<String, HealthState>, url: &str) -> u8 {
    match health
        .get(url)
        .map(|h| h.status)
        .unwrap_or(HealthStatus::Unknown)
    {
        HealthStatus::Alive => 0,
        HealthStatus::AuthGated => 1,
        HealthStatus::Degraded => 2,
        HealthStatus::Unknown => 3,
        HealthStatus::Unprobeable => 4,
        HealthStatus::Quarantined => 5,
    }
}

fn tier_label(t: Tier) -> &'static str {
    match t {
        Tier::FirstParty => "first_party",
        Tier::Vip => "vip",
        Tier::Verified => "verified",
        Tier::Listed => "listed",
    }
}

/// `tier=` filter predicate. Resources with no curation info are `listed`.
fn tier_matches(cur: &Option<CurationInfo>, filter: Option<&str>) -> bool {
    match filter {
        None => true,
        Some(f) => {
            let label = cur.as_ref().map(|c| tier_label(c.tier)).unwrap_or("listed");
            label.eq_ignore_ascii_case(f)
        }
    }
}

// ============================================================================
// Discovery Registry
// ============================================================================

/// Persistent registry for discoverable paid resources.
///
/// Uses in-memory cache for fast reads with optional persistent storage
/// for durability across restarts.
///
/// Thread-safe using `Arc<RwLock>` for concurrent read access with
/// exclusive write access during registration.
pub struct DiscoveryRegistry {
    /// In-memory cache: Map of URL -> DiscoveryResource
    resources: Arc<RwLock<HashMap<String, DiscoveryResource>>>,
    /// Persistent storage backend
    store: Arc<dyn DiscoveryStore>,
    /// Liveness overlay (WS-B health prober).
    health: Arc<crate::discovery_health::HealthTracker>,
    /// Observed payment terms overlay. Separate object, one writer (the
    /// prober), and therefore structurally out of reach of any import.
    terms: Arc<crate::discovery_terms::TermsOverlay>,
    /// Demand-driven revalidation queue (P2). Every replica holds one; only the
    /// job owner drains it, and non-owners hand their requests over through it.
    revalidation: Arc<crate::discovery_revalidation::RevalidationQueue>,
    /// Curated tier manifest (WS-C).
    curation: Arc<crate::discovery_curation::CurationManifest>,
    /// On-chain reputation cache (WS-E), keyed by resource URL.
    reputation: Arc<RwLock<HashMap<String, crate::types_v2::VerificationInfo>>>,
    /// Hosted attestation evidence bodies (WS-E), keyed by sha256(url) hex.
    evidence: Arc<RwLock<HashMap<String, Vec<u8>>>>,
    /// `GET /discovery/stats` cache: `(computed_at_unix, payload)`.
    stats_cache: Arc<RwLock<Option<(u64, serde_json::Value)>>>,
    /// Runtime suppression set (admin API), keyed by canonical URL. Additive to
    /// the manifest's static `suppressed[]` list.
    suppressed: Arc<RwLock<std::collections::HashSet<String>>>,
    /// Catalog writes waiting to be applied, in the order they were issued.
    writes: Arc<WriteQueue>,
    /// URL -> when its last re-registration was taken
    /// ([`Self::take_reregistration_slot`]).
    reregistrations: Arc<std::sync::Mutex<HashMap<String, u64>>>,
    /// Networks this process has a provider for, set once at startup from the
    /// provider map (`GET /supported` iterates the same map). Until it is set
    /// every option reads `network-not-served`: settleability is a claim about
    /// this process, and it cannot be made without knowing what it serves.
    served: Arc<std::sync::OnceLock<std::collections::HashSet<crate::network::Network>>>,
    /// Version of the stored catalog this cache was last built from.
    ///
    /// Two readers. A replica that does NOT own the discovery jobs compares it
    /// with the store's to tell "the owner published something" from "nothing
    /// moved" without re-reading a 15 MB object every minute. And a snapshot of
    /// this cache is published ON this version and no other
    /// ([`Self::publish_snapshot`]), so a cache that missed another replica's
    /// write cannot publish over it.
    ///
    /// Replaced together with the catalog, under the catalog's write guard
    /// ([`Self::refresh_from_store`]), and read under it by every snapshot.
    cached_version: Arc<RwLock<Version>>,
    /// Moved by every write that changes `resources` ([`Self::write_catalog`]).
    /// The search index records the generation it was built from, and a
    /// search that finds them different rebuilds it.
    catalog_generation: Arc<AtomicU64>,
    /// The search index searches rank with ([`Self::search_index`]). Behind a
    /// plain lock, taken only to read or swap the `Arc`, never across an
    /// `.await`.
    search_index: Arc<std::sync::RwLock<Option<Arc<crate::discovery_search::SearchIndex>>>>,
    /// Held by the one rebuild of the search index in progress.
    index_rebuild: Arc<tokio::sync::Mutex<()>>,
    /// How often the search index may be rebuilt.
    index_budget: Arc<std::sync::Mutex<crate::discovery_search::RebuildBudget>>,
    /// How many times this process started a rebuild of the search index.
    index_builds: Arc<AtomicU64>,
    /// Usage counters, read from the transaction store
    /// ([`crate::discovery_usage::spawn_refresher`]).
    usage: Arc<crate::discovery_usage::UsageTracker>,
    /// Every listing's closed-list categories, for `?category=`, with the
    /// catalog generation they were resolved at ([`Self::categories_of`]).
    categories: Arc<std::sync::RwLock<Option<ResolvedCategories>>>,
}

/// Catalog key -> the closed-list categories the listing resolves to.
type ListingCategories = HashMap<String, Vec<&'static str>>;

/// [`ListingCategories`] with the catalog generation they were resolved at.
type ResolvedCategories = (u64, Arc<ListingCategories>);

/// The catalog held for writing ([`DiscoveryRegistry::write_catalog`]).
///
/// The generation moves on the first MUTABLE access, under the write guard: a
/// write that changes nothing it can see -- a registration refused as a
/// duplicate -- leaves the generation, and the search index built on it, where
/// they were. A reader under the read guard still sees a generation and
/// contents that agree.
struct CatalogWrite<'a> {
    guard: tokio::sync::RwLockWriteGuard<'a, HashMap<String, DiscoveryResource>>,
    generation: &'a AtomicU64,
    moved: bool,
}

impl std::ops::Deref for CatalogWrite<'_> {
    type Target = HashMap<String, DiscoveryResource>;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl std::ops::DerefMut for CatalogWrite<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if !self.moved {
            self.generation.fetch_add(1, Ordering::AcqRel);
            self.moved = true;
        }
        &mut self.guard
    }
}

/// One pending catalog write.
#[derive(Debug)]
enum StoreOp {
    Save(Box<DiscoveryResource>),
    Delete(String),
    Adopt(Box<Adoption>),
    /// A seller's re-registration of a listing already held: its verified
    /// payment terms, as a patch ([`apply_revision`]).
    Revise(Box<DiscoveryResource>),
    /// A settlement on a listing already held, as a patch ([`apply_settlement`]).
    Settle {
        url: String,
        at: Option<u64>,
    },
}

/// Record a settlement on the stored listing as ONE conditional patch.
///
/// A patch, never a save, for the reason [`apply_adoptions`] gives: the record
/// a save carries is this replica's copy, and on the replica that does not own
/// the discovery jobs it can be an aggregation interval behind the store.
/// Written back whole it walked back what the owner had adopted onto the
/// listing since -- its `extensions`, their provenance and adopted parts -- and
/// the settlements the other replica had counted, because a settlement does not
/// move `last_updated` and the store keeps the later of two records only by it
/// (refutation of #122, P3-8). This adds one to the stored count, keeps the
/// later `lastSettledAt`, touches nothing else, and never inserts a listing the
/// store no longer holds. Returns whether a write landed.
async fn apply_settlement(
    store: &dyn DiscoveryStore,
    url: &str,
    at: Option<u64>,
) -> Result<bool, StoreError> {
    crate::discovery_store::read_modify_write_if(store, "settle", |catalog| {
        let Some(record) = catalog.iter_mut().find(|r| r.url.as_str() == url) else {
            return false;
        };
        record.settlement_count = Some(record.settlement_count.unwrap_or(0).saturating_add(1));
        record.last_settled_at = record.last_settled_at.max(at);
        true
    })
    .await
}

/// What a listing's own 402 gave a stored record, as a patch to it
/// ([`DiscoveryRegistry::adopt_declaration`], [`DiscoveryRegistry::adopt_live_price`]).
#[derive(Debug, Clone)]
struct Adoption {
    url: String,
    /// The content fingerprint of the record the adoption was computed from.
    from: String,
    what: AdoptedPart,
}

/// The part of a record an [`Adoption`] writes.
#[derive(Debug, Clone)]
enum AdoptedPart {
    /// The input declaration the 402 carries.
    Declaration {
        extensions: serde_json::Value,
        /// What the adoption filled in, as JSON Pointers.
        parts: Vec<String>,
    },
    /// The amounts the 402 quotes for the offers the listing declares, and
    /// when they were read.
    Price {
        accepts: Vec<crate::discovery_price::CatalogPaymentOption>,
        at: u64,
    },
}

/// Apply adoptions to the stored catalog as ONE conditional patch.
///
/// A patch, never a save: the record a save would carry is the owner's copy,
/// up to an aggregation interval behind the store, and writing it back whole
/// would put a listing an admin deleted on the other replica back in the
/// catalog, or walk back the settlements recorded there since. This touches
/// `extensions`, its provenance and its adopted parts -- or `accepts` and
/// `priceAdoptedAt` -- and nothing else, only on a record that is
/// still there with the content the adoption was computed from, and never
/// inserts one. Nothing is written when no adoption applies.
async fn apply_adoptions(
    store: &dyn DiscoveryStore,
    batch: &[Adoption],
) -> Result<bool, StoreError> {
    crate::discovery_store::read_modify_write_if(store, "adopt", |catalog| {
        let mut changed = false;
        for adoption in batch {
            let Some(record) = catalog.iter_mut().find(|r| r.url.as_str() == adoption.url) else {
                continue;
            };
            if record.content_fingerprint() == adoption.from {
                match &adoption.what {
                    AdoptedPart::Declaration { extensions, parts } => {
                        record.extensions = Some(extensions.clone());
                        record.extensions_provenance =
                            Some(crate::discovery_terms::TermsProvenance::OriginResponse);
                        record.extensions_adopted = Some(parts.clone());
                    }
                    AdoptedPart::Price { accepts, at } => {
                        record.accepts = accepts.clone();
                        record.price_adopted_at = Some(*at);
                    }
                }
                changed = true;
            }
        }
        changed
    })
    .await
}

/// Apply a seller's re-registration to the stored listing as ONE patch
/// ([`DiscoveryRegistry::apply_reregistration`]).
///
/// A patch, for the reason [`apply_settlement`] gives: the record this
/// replica holds can be behind the store, and written back whole it would walk
/// back the settlements counted elsewhere. This replaces `accepts` -- the
/// terms the URL's live 402 was found to make -- clears `priceAdoptedAt` and
/// stamps `last_updated` ([`DiscoveryResource::revise_onto`]); everything
/// else stays the store's. It never inserts a listing the store no longer
/// holds. Returns whether a write landed.
async fn apply_revision(
    store: &dyn DiscoveryStore,
    revised: &DiscoveryResource,
) -> Result<bool, StoreError> {
    crate::discovery_store::read_modify_write_if(store, "revise", |catalog| {
        // Only a listing a re-registration may change, as the cache's write
        // was decided: a store record that is a feed's copy by now keeps its
        // source's terms.
        let Some(record) = catalog
            .iter_mut()
            .find(|r| r.url.as_str() == revised.url.as_str() && reregistrable(r.source))
        else {
            return false;
        };
        revised.revise_onto(record);
        true
    })
    .await
}

/// Fire-and-forget catalog writes, applied in the ORDER THEY WERE ISSUED.
///
/// Persistence used to be a bare `tokio::spawn` per operation, so the order in
/// which a save and a delete reached the store was up to the scheduler. Register
/// then unregister could arrive the other way round, and the save — a
/// read-modify-write against whatever it found — would put the deleted resource
/// back. Conditional writes do not fix that: both writes are perfectly valid
/// against the base each one read.
///
/// So the queue is filled SYNCHRONOUSLY, in the same order the in-memory cache
/// was mutated, and drained by at most one task at a time.
///
/// This orders one process. Between the three ECS tasks the ordering is the
/// store's conditional write, which prevents a lost update but not a
/// cross-process resurrection; that needs a per-resource record with its own
/// conditional update, which is the evolution the audit describes and this
/// change deliberately does not attempt.
#[derive(Debug, Default)]
struct WriteQueue {
    pending: std::sync::Mutex<std::collections::VecDeque<StoreOp>>,
    /// Held for the whole drain, so two drainers cannot interleave and undo the
    /// ordering the queue exists to provide.
    draining: RwLock<()>,
}

impl WriteQueue {
    /// Enqueue, in call order. Synchronous and non-blocking on purpose: an
    /// `await` here would be a point at which two callers could swap places.
    fn push(&self, op: StoreOp) {
        match self.pending.lock() {
            Ok(mut queue) => queue.push_back(op),
            // A poisoned lock means a previous holder panicked while holding
            // it. Dropping the write is the safe answer -- the in-memory cache
            // is still correct and the next aggregation snapshot re-publishes
            // it -- and it is strictly better than panicking a request path.
            Err(_) => warn!("catalog write queue is poisoned; dropping one persistence op"),
        }
    }

    fn pop(&self) -> Option<StoreOp> {
        self.pending.lock().ok().and_then(|mut q| q.pop_front())
    }

    /// The adoptions queued right behind one just popped, so a burst of them
    /// -- the first sweep after a deploy -- costs one catalog write, not one
    /// each. Stops at the first other write: the order still holds.
    fn pop_adoptions(&self) -> Vec<Adoption> {
        let Ok(mut queue) = self.pending.lock() else {
            return Vec::new();
        };
        let mut batch = Vec::new();
        while matches!(queue.front(), Some(StoreOp::Adopt(_))) {
            if let Some(StoreOp::Adopt(adoption)) = queue.pop_front() {
                batch.push(*adoption);
            }
        }
        batch
    }

    /// The saves queued right behind one just popped, for the same reason as
    /// [`Self::pop_adoptions`]: a burst of registrations costs one catalog
    /// read and one write ([`DiscoveryStore::save_many`]), not one of each per
    /// registration. Stops at the first other write: the order still holds.
    fn pop_saves(&self) -> Vec<DiscoveryResource> {
        let Ok(mut queue) = self.pending.lock() else {
            return Vec::new();
        };
        let mut batch = Vec::new();
        while matches!(queue.front(), Some(StoreOp::Save(_))) {
            if let Some(StoreOp::Save(resource)) = queue.pop_front() {
                batch.push(*resource);
            }
        }
        batch
    }

    /// How many writes are still waiting to reach the store.
    ///
    /// A poisoned lock answers "one", not "none": the caller uses this to
    /// decide whether replacing the in-memory cache from the store is safe, and
    /// a lock nobody can read is not an answer that should authorise that.
    fn pending(&self) -> usize {
        self.pending.lock().map(|q| q.len()).unwrap_or(1)
    }

    /// Apply what is queued when the drain starts, one at a time, in order.
    /// A write queued while this one drains has kicked a drainer of its own,
    /// which runs next.
    async fn drain(&self, store: &Arc<dyn DiscoveryStore>) {
        let _one_at_a_time = self.draining.write().await;
        let mut left = self.pending();
        while left > 0 {
            let Some(op) = self.pop() else {
                break;
            };
            left -= 1;
            let (what, result) = match op {
                StoreOp::Save(first) => {
                    let mut batch = vec![*first];
                    batch.extend(self.pop_saves());
                    left = left.saturating_sub(batch.len() - 1);
                    let what = if batch.len() == 1 {
                        batch[0].url.to_string()
                    } else {
                        format!("{} (+{} saved)", batch[0].url, batch.len() - 1)
                    };
                    (what, store.save_many(&batch).await)
                }
                StoreOp::Delete(url) => {
                    let result = store.delete(&url).await;
                    (url, result)
                }
                StoreOp::Settle { url, at } => {
                    let result = apply_settlement(store.as_ref(), &url, at).await;
                    (url, result.map(|_| ()))
                }
                StoreOp::Revise(revised) => {
                    let result = apply_revision(store.as_ref(), &revised).await;
                    (revised.url.to_string(), result.map(|_| ()))
                }
                StoreOp::Adopt(first) => {
                    let mut batch = vec![*first];
                    batch.extend(self.pop_adoptions());
                    left = left.saturating_sub(batch.len() - 1);
                    let what = format!("{} (+{} adopted)", batch[0].url, batch.len() - 1);
                    (
                        what,
                        apply_adoptions(store.as_ref(), &batch).await.map(|_| ()),
                    )
                }
            };
            if let Err(e) = result {
                match e {
                    // The catalog was not damaged: every attempt was refused,
                    // none half-applied. Worth a warning rather than an error,
                    // and distinguishable in the logs from a store that is down.
                    StoreError::VersionConflict(ref detail) => warn!(
                        url = %what,
                        detail = %detail,
                        "catalog write lost every conditional attempt; the catalog is intact and \
                         the in-memory cache still holds this resource"
                    ),
                    _ => error!(url = %what, error = %e, "Failed to persist catalog write"),
                }
            }
        }
    }
}

impl Clone for DiscoveryRegistry {
    fn clone(&self) -> Self {
        Self {
            resources: Arc::clone(&self.resources),
            store: Arc::clone(&self.store),
            health: Arc::clone(&self.health),
            terms: Arc::clone(&self.terms),
            revalidation: Arc::clone(&self.revalidation),
            curation: Arc::clone(&self.curation),
            reputation: Arc::clone(&self.reputation),
            evidence: Arc::clone(&self.evidence),
            stats_cache: Arc::clone(&self.stats_cache),
            suppressed: Arc::clone(&self.suppressed),
            writes: Arc::clone(&self.writes),
            reregistrations: Arc::clone(&self.reregistrations),
            served: Arc::clone(&self.served),
            cached_version: Arc::clone(&self.cached_version),
            catalog_generation: Arc::clone(&self.catalog_generation),
            search_index: Arc::clone(&self.search_index),
            index_rebuild: Arc::clone(&self.index_rebuild),
            index_budget: Arc::clone(&self.index_budget),
            index_builds: Arc::clone(&self.index_builds),
            usage: Arc::clone(&self.usage),
            categories: Arc::clone(&self.categories),
        }
    }
}

impl Default for DiscoveryRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoveryRegistry {
    /// Create a new empty discovery registry without persistence.
    ///
    /// Use `with_store()` for persistent storage.
    pub fn new() -> Self {
        info!("Initializing Bazaar discovery registry (no persistence)");
        Self {
            resources: Arc::new(RwLock::new(HashMap::new())),
            store: Arc::new(NoOpStore::new()),
            health: Arc::new(crate::discovery_health::HealthTracker::new()),
            terms: Arc::new(crate::discovery_terms::TermsOverlay::new()),
            revalidation: Arc::new(crate::discovery_revalidation::RevalidationQueue::new()),
            curation: Arc::new(crate::discovery_curation::CurationManifest::load()),
            reputation: Arc::new(RwLock::new(HashMap::new())),
            evidence: Arc::new(RwLock::new(HashMap::new())),
            stats_cache: Arc::new(RwLock::new(None)),
            suppressed: Arc::new(RwLock::new(std::collections::HashSet::new())),
            writes: Arc::new(WriteQueue::default()),
            reregistrations: Arc::new(std::sync::Mutex::new(HashMap::new())),
            served: Arc::new(std::sync::OnceLock::new()),
            cached_version: Arc::new(RwLock::new(Version::Absent)),
            catalog_generation: Arc::new(AtomicU64::new(0)),
            search_index: Arc::new(std::sync::RwLock::new(None)),
            index_rebuild: Arc::new(tokio::sync::Mutex::new(())),
            index_budget: Arc::new(std::sync::Mutex::new(Default::default())),
            index_builds: Arc::new(AtomicU64::new(0)),
            usage: Arc::new(crate::discovery_usage::UsageTracker::new()),
            categories: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// Record which networks this process serves, for `settleable` in listings.
    /// Set once; a second call keeps the first set.
    pub fn set_served_networks(&self, networks: impl IntoIterator<Item = crate::network::Network>) {
        if self.served.set(networks.into_iter().collect()).is_err() {
            warn!("served networks were already set; keeping the first set");
        }
    }

    /// The liveness overlay (WS-B). Used by the health prober and by `list()`.
    pub fn health(&self) -> Arc<crate::discovery_health::HealthTracker> {
        Arc::clone(&self.health)
    }

    /// The observed-terms overlay. Used by the health prober (the only writer)
    /// and by `list()` to annotate freshness.
    pub fn terms(&self) -> Arc<crate::discovery_terms::TermsOverlay> {
        Arc::clone(&self.terms)
    }

    /// The demand-driven revalidation queue (P2).
    pub fn revalidation(&self) -> Arc<crate::discovery_revalidation::RevalidationQueue> {
        Arc::clone(&self.revalidation)
    }

    /// The curation manifest (WS-C). Used to build attestation targets.
    pub fn curation(&self) -> Arc<crate::discovery_curation::CurationManifest> {
        Arc::clone(&self.curation)
    }

    /// The usage counters, for the task that refreshes them from the
    /// transaction store and for `list()`.
    pub fn usage(&self) -> Arc<crate::discovery_usage::UsageTracker> {
        Arc::clone(&self.usage)
    }

    /// The on-chain reputation cache (WS-E), for the attestation task to fill.
    pub fn reputation(&self) -> Arc<RwLock<HashMap<String, crate::types_v2::VerificationInfo>>> {
        Arc::clone(&self.reputation)
    }

    /// The hosted attestation evidence store (WS-E).
    pub fn evidence(&self) -> Arc<RwLock<HashMap<String, Vec<u8>>>> {
        Arc::clone(&self.evidence)
    }

    /// Serve a hosted evidence body by its sha256(url) hex key.
    pub async fn get_evidence(&self, key: &str) -> Option<Vec<u8>> {
        self.evidence.read().await.get(key).cloned()
    }

    /// Normalize a URL to the key used by the suppression set. Falls back to a
    /// trimmed lowercase form when the URL does not parse.
    fn suppression_key(url: &str) -> String {
        match crate::discovery_security::canonical_url(url) {
            Ok(c) => c.key,
            Err(_) => url.trim().to_ascii_lowercase(),
        }
    }

    /// Hide a resource from every listing without deleting it (admin API).
    /// Returns `true` if it was not already suppressed.
    pub async fn suppress(&self, url: &str) -> bool {
        let key = Self::suppression_key(url);
        let added = self.suppressed.write().await.insert(key.clone());
        if added {
            info!(url = %key, "Resource suppressed by admin");
            self.invalidate_stats().await;
        }
        added
    }

    /// Un-suppress a resource (admin API). Returns `true` if it was suppressed.
    pub async fn release(&self, url: &str) -> bool {
        let key = Self::suppression_key(url);
        let removed = self.suppressed.write().await.remove(&key);
        if removed {
            info!(url = %key, "Resource released by admin");
            self.invalidate_stats().await;
        }
        removed
    }

    /// Snapshot of runtime-suppressed keys (taken before the resources guard).
    async fn suppressed_snapshot(&self) -> std::collections::HashSet<String> {
        self.suppressed.read().await.clone()
    }

    async fn invalidate_stats(&self) {
        *self.stats_cache.write().await = None;
    }

    /// Aggregate metrics for `GET /discovery/stats`, served from a 60-second
    /// in-process cache: the computation is a full pass over the catalog, and
    /// this route is public and unauthenticated.
    ///
    /// Every count is over what is EXPOSED -- verified alive, see
    /// [`Self::is_exposed`] -- like every other public surface: `total`,
    /// `visible` and `verifiedAlive` are the same number, and it is exactly what
    /// a full offset walk of the default `GET /discovery/resources` returns.
    pub async fn stats(&self) -> serde_json::Value {
        const TTL_SECS: u64 = 60;
        let now = now_secs();

        if let Some((at, payload)) = self.stats_cache.read().await.as_ref() {
            if now.saturating_sub(*at) < TTL_SECS {
                return payload.clone();
            }
        }

        // Snapshot the overlays before taking the resources guard (no awaits
        // while it is held).
        let health = self.health.snapshot().await;
        let observed = self.terms.snapshot().await;
        let suppressed = self.suppressed_snapshot().await;
        let window = crate::discovery_terms::freshness_window_secs();

        let mut by_source: HashMap<String, u64> = HashMap::new();
        let mut by_facilitator: HashMap<String, u64> = HashMap::new();
        let mut by_network: HashMap<String, u64> = HashMap::new();
        let mut by_tier: HashMap<String, u64> = HashMap::new();
        let mut by_health: HashMap<String, u64> = HashMap::new();
        let mut by_kind: HashMap<&'static str, u64> = HashMap::new();
        let mut by_category: HashMap<&'static str, u64> = HashMap::new();
        let mut by_category_source: HashMap<&'static str, u64> = HashMap::new();
        let mut by_upstream: HashMap<&'static str, u64> = HashMap::new();
        let (mut no_description, mut no_input_schema) = (0u64, 0u64);
        let mut by_host: HashMap<String, u64> = HashMap::new();
        let (mut total, mut visible) = (0u64, 0u64);

        {
            let resources = self.resources.read().await;
            for r in resources.values() {
                if self.curation.is_suppressed(&r.url)
                    || suppressed.contains(&Self::suppression_key(r.url.as_str()))
                {
                    continue;
                }
                // The same exposure `list()` applies, so `visible` is exactly
                // what a full offset walk of the default listing returns.
                if !self.is_exposed(r, &health, &observed, now, window) {
                    continue;
                }
                total += 1;

                let status = health
                    .get(r.url.as_str())
                    .map(|h| h.status)
                    .unwrap_or(HealthStatus::Unknown);
                *by_health
                    .entry(health_status_label(status).to_string())
                    .or_insert(0) += 1;
                // What the default listing returns: `is_exposed` above is the
                // one rule, so `visible` and every counter below count exactly
                // the listings the public can see.
                visible += 1;
                *by_host.entry(host_key(&r.url)).or_insert(0) += 1;

                *by_source.entry(r.source.to_string()).or_insert(0) += 1;
                if let Some(sf) = r.source_facilitator.as_ref() {
                    *by_facilitator.entry(sf.clone()).or_insert(0) += 1;
                }
                for a in &r.accepts {
                    *by_network.entry(a.network.to_string()).or_insert(0) += 1;
                }

                // The tier the listing itself shows, content cap included.
                let tier = self
                    .curation
                    .resolve_listing(r, status == HealthStatus::Alive)
                    .map(|c| tier_label(c.tier))
                    .unwrap_or("listed");
                *by_tier.entry(tier.to_string()).or_insert(0) += 1;

                // Resolved for every listing, published only for the exposed.
                let class = crate::discovery_taxonomy::classify(r);
                *by_kind.entry(class.kind.as_str()).or_insert(0) += 1;
                if class.categories.is_empty() {
                    *by_category.entry("none").or_insert(0) += 1;
                }
                for id in class.categories {
                    *by_category.entry(id).or_insert(0) += 1;
                }
                let source = match class.source {
                    Some(crate::discovery_taxonomy::CategorySource::Declared) => "declared",
                    Some(crate::discovery_taxonomy::CategorySource::Normalized) => "normalized",
                    Some(crate::discovery_taxonomy::CategorySource::Inferred) => "inferred",
                    None => "none",
                };
                *by_category_source.entry(source).or_insert(0) += 1;
                if let Some((id, _)) = crate::discovery_taxonomy::upstream(r) {
                    *by_upstream.entry(id).or_insert(0) += 1;
                }
                // What a router cannot use without guessing.
                if r.description.trim().is_empty() {
                    no_description += 1;
                }
                if !r.has_input_schema() {
                    no_input_schema += 1;
                }
            }
        }

        // The hosts holding the most of what the listing shows, so how it
        // spreads over hosts can be read off a running task rather than off a
        // full dump.
        let mut top_hosts: Vec<(String, u64)> = by_host.into_iter().collect();
        top_hosts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top_hosts.truncate(TOP_HOSTS_IN_STATS);
        let top_hosts: Vec<serde_json::Value> = top_hosts
            .into_iter()
            .map(|(host, count)| serde_json::json!({"host": host, "count": count}))
            .collect();

        let payload = serde_json::json!({
            "total": total,
            "visible": visible,
            "verifiedAlive": visible,
            "topHosts": top_hosts,
            "bySource": by_source,
            "bySourceFacilitator": by_facilitator,
            "byNetwork": by_network,
            "byTier": by_tier,
            "byHealth": by_health,
            "byKind": by_kind,
            "byCategory": by_category,
            "byCategorySource": by_category_source,
            "byUpstream": by_upstream,
            "noDescription": no_description,
            "noInputSchema": no_input_schema,
            "generatedAt": now,
        });
        *self.stats_cache.write().await = Some((now, payload.clone()));
        payload
    }

    /// Whether `r` leaves this registry at all: **verified alive**
    /// ([`crate::discovery_health::is_verified_alive`]) against the request its
    /// listing declares. The one rule every public surface applies -- the
    /// listing, the stats, the page that reads them. Everything else stays here,
    /// probed with the right request until a valid 402 promotes it.
    fn is_exposed(
        &self,
        r: &DiscoveryResource,
        health: &HashMap<String, HealthState>,
        observed: &HashMap<String, crate::discovery_terms::ObservedTerms>,
        now: u64,
        window: u64,
    ) -> bool {
        let Some(state) = health.get(r.url.as_str()) else {
            return false;
        };
        // Phase 2 of the origin proof, off unless DISCOVERY_REQUIRE_ORIGIN_PROOF
        // is set: a listing from a route that takes a URL from anyone, whose
        // own origin has not vouched for IT in `/.well-known/x402`, stays here
        // whatever its 402 says (`discovery_health::prove_from_cache`).
        if crate::discovery_health::needs_origin_proof(r.source)
            && crate::discovery_config::require_origin_proof()
            && state.ownership_of(r) != Some(crate::types_v2::Ownership::OriginAttested)
        {
            return false;
        }
        // An MCP handshake verifies the server, not the listing's terms: on a
        // curated product's host, whatever the URL's scheme or path, the
        // listing has to declare that product's own recipients to be shown.
        let mcp = r.resource_type == "mcp";
        if mcp && !self.curation.pay_to_backed(r) {
            return false;
        }
        let request = crate::discovery_health::listing_probe_request(
            r,
            self.curation.probes_get_only(&r.url),
        );
        // A record from before `verifiedAt` existed stands on its probe's
        // reading of the terms: only one that offered something to pay.
        let observed_at = observed
            .get(r.url.as_str())
            .filter(|t| !t.accepts.is_empty())
            .map(|t| t.observed_at);
        crate::discovery_health::is_verified_alive(state, &request, mcp, observed_at, now, window)
    }

    /// The URLs exposed right now, for a caller that does not hold the catalog
    /// guard. Trimming and admission, which do, ask [`Self::exposed_in`]: a
    /// pending aggregated copy never displaces an exposed one.
    #[allow(dead_code)]
    pub async fn exposed_urls(&self) -> std::collections::HashSet<String> {
        let health = self.health.snapshot().await;
        let observed = self.terms.snapshot().await;
        let resources = self.resources.read().await;
        self.exposed_in(&resources, &health, &observed)
    }

    /// The URLs of `resources` that are exposed, for a caller that already
    /// holds the catalog guard -- trimming and admission do -- with the two
    /// overlays snapshotted before it took it. Sync, so nothing is awaited
    /// under the guard.
    fn exposed_in(
        &self,
        resources: &HashMap<String, DiscoveryResource>,
        health: &HashMap<String, HealthState>,
        observed: &HashMap<String, crate::discovery_terms::ObservedTerms>,
    ) -> std::collections::HashSet<String> {
        let window = crate::discovery_terms::freshness_window_secs();
        let now = now_secs();
        resources
            .values()
            .filter(|r| self.is_exposed(r, health, observed, now, window))
            .map(|r| r.url.to_string())
            .collect()
    }

    /// What trimming and admission protect as exposed: [`Self::exposed_in`] --
    /// but only on a liveness overlay that has been read
    /// ([`crate::discovery_health::HealthTracker::is_loaded`]). Before that the
    /// records are empty, not a verdict, and every held copy counts as exposed:
    /// a full catalog takes no newcomer and, over its cap, evicts by class and
    /// age alone, as it did before exposure existed. Never verified copies
    /// evicted as pending because one read failed.
    ///
    /// Copies on hold in quarantine are protected one rung below
    /// ([`Standing::Held`], from
    /// [`crate::discovery_health::HealthTracker::held_in_quarantine`]).
    fn protected_in(
        &self,
        resources: &HashMap<String, DiscoveryResource>,
        health: &HashMap<String, HealthState>,
        observed: &HashMap<String, crate::discovery_terms::ObservedTerms>,
    ) -> std::collections::HashSet<String> {
        if self.health.is_loaded() {
            self.exposed_in(resources, health, observed)
        } else {
            resources.keys().cloned().collect()
        }
    }

    /// What is NOT exposed, with its health, for the admin route only
    /// (`GET /discovery/admin/pending`): the queue the prober keeps working on.
    /// Ordered by URL, so a walk by offset is stable.
    pub async fn list_pending(&self, limit: u32, offset: u32) -> DiscoveryResponse {
        let health = self.health.snapshot().await;
        let observed = self.terms.snapshot().await;
        let window = crate::discovery_terms::freshness_window_secs();
        let now = now_secs();
        let resources = self.resources.read().await;
        let mut pending: Vec<&DiscoveryResource> = resources
            .values()
            .filter(|r| !self.is_exposed(r, &health, &observed, now, window))
            .collect();
        pending.sort_by(|a, b| a.url.as_str().cmp(b.url.as_str()));
        let total = pending.len() as u32;
        let limit = limit.min(100);
        let items = pending
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|r| {
                let mut c = r.clone();
                c.health = health.get(r.url.as_str()).map(|s| s.for_listing(r));
                c
            })
            .collect();
        DiscoveryResponse::new(items, Pagination::new(limit, offset, total))
    }

    /// Snapshot of every registered resource URL (for the health prober).
    pub async fn all_urls(&self) -> Vec<url::Url> {
        self.resources
            .read()
            .await
            .values()
            .map(|r| r.url.clone())
            .collect()
    }

    /// Snapshot of probe targets: url, resource type, expected payTo, and the
    /// request the listing declares. `pay_to` is the set of recipients currently
    /// listed for the resource, each with its network, so the prober can detect
    /// a payTo swap in the live 402 body.
    ///
    /// Ordered by what the catalog knows about each price -- `conflict` first,
    /// then `unknown`, `stale`, `fresh` -- because the periodic sweep takes
    /// the due targets in this order until the tick's budget runs out: a
    /// listing whose reading contradicts it is the one whose probe moves a
    /// price ([`Self::adopt_live_price`]).
    pub async fn probe_targets(&self) -> Vec<crate::discovery_health::ProbeTarget> {
        use crate::discovery_terms::PriceFreshness;
        // Taken before the catalog guard, as every listing takes it.
        let terms = self.terms.snapshot().await;
        let now = now_secs();
        let window = crate::discovery_terms::freshness_window_secs();
        let mut ranked: Vec<(u8, crate::discovery_health::ProbeTarget)> = self
            .resources
            .read()
            .await
            .values()
            .map(|r| {
                let rank = match crate::discovery_terms::assess_freshness(
                    r,
                    terms.get(r.url.as_str()),
                    now,
                    window,
                ) {
                    PriceFreshness::Conflict => 0,
                    PriceFreshness::Unknown => 1,
                    PriceFreshness::Stale => 2,
                    PriceFreshness::Fresh => 3,
                };
                let target = crate::discovery_health::ProbeTarget {
                    url: r.url.clone(),
                    resource_type: r.resource_type.clone(),
                    pay_to: crate::discovery_health::declared_offers(&r.accepts),
                    request: crate::discovery_health::listing_probe_request(
                        r,
                        self.curation.probes_get_only(&r.url),
                    ),
                };
                (rank, target)
            })
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, target)| target).collect()
    }

    /// Create a new discovery registry with persistent storage.
    ///
    /// Loads existing resources from the store on creation.
    pub async fn with_store<S: DiscoveryStore + 'static>(store: S) -> Result<Self, DiscoveryError> {
        let store_type = store.store_type();
        info!(
            store_type = store_type,
            "Initializing Bazaar discovery registry with persistence"
        );

        // Load existing resources from store, keeping the version they came at
        // so a follower can tell later whether the catalog moved.
        let snapshot = store.load_snapshot().await?;
        let count = snapshot.resources.len();

        // Populate cache
        let mut cache = HashMap::new();
        for resource in snapshot.resources {
            cache.insert(resource.url.to_string(), resource);
        }

        // Trim on the way in. A snapshot written before the cap existed is
        // bigger than the task can carry, and it is the FIRST thing a task
        // touches -- so the cap has to apply here and not only at import, or
        // every restart re-inhales the whole object and the fix never arrives.
        // This is also what makes the oversized object in S3 safe to deploy
        // against: the next snapshot this process writes is already trimmed.
        // The liveness overlay has not been read at this point, so nothing is
        // known to be exposed; see `enforce_capacity`.
        let dropped = enforce_capacity(
            &mut cache,
            max_resources(),
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
        );
        if dropped > 0 {
            warn!(
                store_type = store_type,
                loaded = count,
                dropped = dropped,
                held = cache.len(),
                "catalog loaded over capacity; trimmed the oldest aggregated copies"
            );
        }

        info!(
            store_type = store_type,
            loaded_count = count,
            held = cache.len(),
            "Loaded discovery resources from persistent storage"
        );

        Ok(Self {
            resources: Arc::new(RwLock::new(cache)),
            store: Arc::new(store),
            health: Arc::new(crate::discovery_health::HealthTracker::new()),
            terms: Arc::new(crate::discovery_terms::TermsOverlay::new()),
            revalidation: Arc::new(crate::discovery_revalidation::RevalidationQueue::new()),
            curation: Arc::new(crate::discovery_curation::CurationManifest::load()),
            reputation: Arc::new(RwLock::new(HashMap::new())),
            evidence: Arc::new(RwLock::new(HashMap::new())),
            stats_cache: Arc::new(RwLock::new(None)),
            suppressed: Arc::new(RwLock::new(std::collections::HashSet::new())),
            writes: Arc::new(WriteQueue::default()),
            reregistrations: Arc::new(std::sync::Mutex::new(HashMap::new())),
            served: Arc::new(std::sync::OnceLock::new()),
            cached_version: Arc::new(RwLock::new(snapshot.version)),
            catalog_generation: Arc::new(AtomicU64::new(0)),
            search_index: Arc::new(std::sync::RwLock::new(None)),
            index_rebuild: Arc::new(tokio::sync::Mutex::new(())),
            index_budget: Arc::new(std::sync::Mutex::new(Default::default())),
            index_builds: Arc::new(AtomicU64::new(0)),
            usage: Arc::new(crate::discovery_usage::UsageTracker::new()),
            categories: Arc::new(std::sync::RwLock::new(None)),
        })
    }

    /// Reload the catalog from the store, if the store moved.
    ///
    /// The read half of single ownership (A4). One replica runs the periodic
    /// jobs and publishes the catalog; every other replica follows it with this,
    /// so `/discovery/*` stays as fresh on all three as it was when all three
    /// aggregated — fresher, in fact, since a replica used to be as stale as its
    /// own last hourly cycle.
    ///
    /// Returns `Ok(Some(count))` when the cache was replaced, `Ok(None)` when
    /// there was nothing to do.
    ///
    /// # Why it refuses while local writes are queued
    ///
    /// A `POST /discovery/register` mutates the cache immediately and persists
    /// through [`WriteQueue`], which drains off the caller's path. Replacing the
    /// cache from the store in that window would drop the new resource from
    /// memory while its write is still in flight, and the caller would have had
    /// a 200 for a registration that vanished. So a pending queue means "not
    /// now"; the next refresh picks it up.
    pub async fn refresh_from_store(&self) -> Result<Option<usize>, StoreError> {
        if self.writes.pending() > 0 {
            return Ok(None);
        }

        let latest = self.store.current_version().await?;
        if latest == *self.cached_version.read().await {
            return Ok(None);
        }

        // Held until the catalog it reads has replaced the cache and the old
        // one is gone: two whole copies is what this read costs at most, never
        // three with a read-modify-write's
        // (`discovery_store::whole_catalog_turn`).
        let _turn = crate::discovery_store::whole_catalog_turn().await;
        let snapshot = self.store.load_snapshot().await?;
        // The overlays that say what the public surface shows, read before the
        // check below so no `.await` sits between that check and the
        // replacement.
        let health = self.health.snapshot().await;
        let observed = self.terms.snapshot().await;
        let held = self.health.held_in_quarantine(now_secs()).await;

        // Asked again: a registration can arrive while the object is in flight,
        // and the read that started before it would erase it.
        if self.writes.pending() > 0 {
            return Ok(None);
        }

        let loaded = snapshot.resources.len();
        let mut fresh: HashMap<String, DiscoveryResource> = snapshot
            .resources
            .into_iter()
            .map(|r| (r.url.to_string(), r))
            .collect();

        // Trim on the way in, for the same reason [`Self::with_store`] does:
        // this is a load of the whole object, and an object written before the
        // cap existed — or by a task running an older image — is bigger than
        // this one can carry. Without this a follower re-inhales the oversized
        // catalog every time it moves, which is precisely the memory the 2.21.2
        // cap exists to bound.
        let exposed = self.protected_in(&fresh, &health, &observed);
        let dropped = enforce_capacity(&mut fresh, max_resources(), &exposed, &held);
        if dropped > 0 {
            warn!(
                loaded = loaded,
                dropped = dropped,
                held = fresh.len(),
                "refreshed catalog was over capacity; trimmed the oldest aggregated copies"
            );
        }

        let count = fresh.len();
        let mut cache = self.write_catalog().await;
        *cache = fresh;
        // Under the catalog's guard, so a snapshot that reads both under it
        // always gets a catalog and the version it is a copy of. A refresh can
        // install an OLDER catalog than the one it replaces (its GET started
        // before another read that finished first), and that catalog paired with
        // the newer version would publish over every write in between.
        *self.cached_version.write().await = snapshot.version;
        drop(cache);

        // Everything derived from the catalog is now stale.
        *self.stats_cache.write().await = None;

        Ok(Some(count))
    }

    /// Publish `snapshot` as the catalog, but only over its `base`: the version
    /// of the store the cache it was taken from is a copy of.
    ///
    /// # The finding (X402-BAZAAR-REPLICAS, 2026-10-07)
    ///
    /// A `POST /discovery/register` answered 201 and the resource was gone from
    /// both replicas minutes later. The alta landed on the replica that does not
    /// own the jobs, which wrote it to the store; the owner, in the middle of
    /// its cycle, then published its own cache -- read before the alta -- with
    /// `save_all`, which conditions the PUT on a HEAD taken just before it. That
    /// HEAD already showed the alta, so the write was valid and replaced it; the
    /// other replica then followed the snapshot and dropped it as well. A delete
    /// on the other replica came back the same way.
    ///
    /// Conditioned on `base` instead, that snapshot is refused: the caller
    /// adopts the published catalog ([`Self::adopt_store`]) and computes its
    /// change again on top of it.
    async fn publish_snapshot(&self, snapshot: &CatalogSnapshot) -> Result<(), StoreError> {
        let published = self
            .store
            .save_snapshot(&snapshot.resources, &snapshot.base)
            .await?;
        // The cache is now a copy of what was just published -- unless it
        // changed while the PUT was in flight. A refresh may have installed an
        // OLDER catalog (a GET that started first and finished last), even one
        // read at this very `base`; marking that `published` would let the next
        // snapshot publish it over everything since. So only while the cache is
        // still the one the snapshot was taken from, checked under its guard so
        // no refresh lands between the check and the mark.
        let cache = self.resources.read().await;
        if self.catalog_generation.load(Ordering::Acquire) == snapshot.generation {
            *self.cached_version.write().await = published;
        }
        drop(cache);
        Ok(())
    }

    /// Bring the cache back to what the store holds after a snapshot of it was
    /// refused. This process's own queued writes go first: a refresh stands
    /// down while any is pending, and once they are in the store the read
    /// brings them back.
    ///
    /// A write of this task's that arrives while the store is read makes the
    /// refresh stand down again, and the store has moved by the time it is
    /// applied: so it is applied and the store read again, up to
    /// [`MAX_ADOPT_ROUNDS`] reads. Publishing the cache as is would only be
    /// refused once more, and spend an attempt of the caller's on it.
    async fn adopt_store(&self) -> Result<Adopted, StoreError> {
        for _ in 0..MAX_ADOPT_ROUNDS {
            self.writes.drain(&self.store).await;
            if self.refresh_from_store().await?.is_some() {
                return Ok(Adopted::Replaced);
            }
            // Nothing of ours queued: the refresh found the store where the
            // cache was read from.
            if self.writes.pending() == 0 {
                return Ok(Adopted::Unmoved);
            }
        }
        Ok(Adopted::Busy)
    }

    /// The whole catalog, as a snapshot to publish.
    async fn snapshot_of_cache(&self) -> CatalogSnapshot {
        let cache = self.resources.read().await;
        CatalogSnapshot {
            resources: cache.values().cloned().collect(),
            base: self.cached_version.read().await.clone(),
            generation: self.catalog_generation.load(Ordering::Acquire),
        }
    }

    /// Get the store type for diagnostics.
    pub fn store_type(&self) -> &'static str {
        self.store.store_type()
    }

    /// The catalog, for writing. Every write goes through here so that the
    /// search index can never be served for a catalog it was not built from:
    /// the first change made through it moves the generation
    /// ([`CatalogWrite`]).
    async fn write_catalog(&self) -> CatalogWrite<'_> {
        CatalogWrite {
            guard: self.resources.write().await,
            generation: &self.catalog_generation,
            moved: false,
        }
    }

    /// The closed-list categories of every listing in `resources`, which the
    /// caller holds under the catalog guard: resolved once per catalog
    /// generation and reused. Since 2.49.0 resolving them reads each listing's
    /// text (the inference rules of `config/bazaar_taxonomy.json`), and
    /// `?category=` asks it of every listing; per request that would be a pass
    /// over the whole catalog's text.
    fn categories_of(
        &self,
        resources: &HashMap<String, DiscoveryResource>,
    ) -> Arc<ListingCategories> {
        let generation = self.catalog_generation.load(Ordering::Acquire);
        if let Some((at, resolved)) = self
            .categories
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            if *at == generation {
                return Arc::clone(resolved);
            }
        }
        let resolved: Arc<ListingCategories> = Arc::new(
            resources
                .iter()
                .map(|(key, r)| {
                    (
                        key.clone(),
                        crate::discovery_taxonomy::classify(r).categories,
                    )
                })
                .collect(),
        );
        *self
            .categories
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((generation, Arc::clone(&resolved)));
        resolved
    }

    /// The index searches rank with now, if one was built.
    fn current_index(&self) -> Option<Arc<crate::discovery_search::SearchIndex>> {
        self.search_index
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// What a relevance search searches: the keys of the EXPOSED, unsuppressed
    /// listings -- what is pending or suppressed is never returned, so it
    /// neither sizes the index nor weighs on how the rest rank -- and the index
    /// to rank them with.
    ///
    /// The index is reused while neither the generation nor that set moved.
    /// Otherwise it is rebuilt: the documents are taken under the catalog's
    /// read guard -- curated tiers first, then the longest held, each listing
    /// with its share of the index's budgets
    /// ([`crate::discovery_search::documents`],
    /// [`crate::discovery_search::SearchIndex::build`]) -- the guard is
    /// released, and a task builds on a blocking thread and stores the index
    /// even when the search that started it is gone. One rebuild at a time,
    /// and no more often than [`crate::discovery_search::RebuildBudget`]
    /// allows: while one is running, or none is allowed, a search ranks with
    /// the index there is. Only the first index is always waited for. No index
    /// (a build panicked) means that search falls back to the substring test.
    async fn search_index(
        &self,
        health: &HashMap<String, HealthState>,
        observed: &HashMap<String, crate::discovery_terms::ObservedTerms>,
        suppressed: &std::collections::HashSet<String>,
        now: u64,
        window: u64,
    ) -> (
        Option<Arc<crate::discovery_search::SearchIndex>>,
        std::collections::HashSet<String>,
    ) {
        use crate::discovery_search::SearchIndex;

        loop {
            let current = self.current_index();
            let resources = self.resources.read().await;
            let generation = self.catalog_generation.load(Ordering::Acquire);
            let searchable: Vec<(&String, &DiscoveryResource)> = resources
                .iter()
                .filter(|(_, r)| {
                    !self.curation.is_suppressed(&r.url)
                        && !suppressed.contains(&Self::suppression_key(r.url.as_str()))
                        && self.is_exposed(r, health, observed, now, window)
                })
                .collect();
            let keys: std::collections::HashSet<String> =
                searchable.iter().map(|(key, _)| (*key).clone()).collect();
            if current
                .as_ref()
                .is_some_and(|index| index.generation() == generation && index.covers(&keys))
            {
                return (current, keys);
            }
            let Ok(rebuilding) = Arc::clone(&self.index_rebuild).try_lock_owned() else {
                // A rebuild is running: rank with the index there is, or wait
                // for the first one.
                if current.is_some() {
                    return (current, keys);
                }
                drop(resources);
                drop(Arc::clone(&self.index_rebuild).lock_owned().await);
                continue;
            };
            let allowed = self
                .index_budget
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(std::time::Instant::now());
            if current.is_some() && !allowed {
                return (current, keys);
            }
            let mut ordered: Vec<(u8, u64, &String, &DiscoveryResource)> = searchable
                .into_iter()
                .map(|(key, r)| {
                    let tier = self
                        .curation
                        .resolve_listing(r, true)
                        .map(|c| c.tier)
                        .unwrap_or(Tier::Listed);
                    (tier.rank(), r.first_seen.unwrap_or(0), key, r)
                })
                .collect();
            ordered.sort_unstable_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            let ordered: Vec<(&String, &DiscoveryResource)> =
                ordered.into_iter().map(|(_, _, key, r)| (key, r)).collect();
            let documents = crate::discovery_search::documents(&ordered);
            drop(ordered);
            drop(resources);

            let build = self.index_builds.fetch_add(1, Ordering::Relaxed) + 1;
            let started = std::time::Instant::now();
            let slot = Arc::clone(&self.search_index);
            let rebuild = tokio::spawn(async move {
                let _rebuilding = rebuilding;
                let built =
                    tokio::task::spawn_blocking(move || SearchIndex::build(generation, documents))
                        .await
                        .ok()
                        .map(Arc::new);
                if let Some(index) = &built {
                    *slot
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(Arc::clone(index));
                }
                built
            });
            let Some(index) = rebuild.await.ok().flatten() else {
                warn!("the discovery search index failed to build; this search ranks with the last one, or by substring");
                return (current, keys);
            };
            if index.left_out_count() > 0 {
                warn!(
                    generation = generation,
                    listings = index.listing_count(),
                    left_out = index.left_out_count(),
                    "the discovery search index is at its budget; the listings left out match by substring only"
                );
            }
            debug!(
                build = build,
                generation = generation,
                listings = index.listing_count(),
                postings = index.posting_count(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "rebuilt the discovery search index"
            );
            return (Some(index), keys);
        }
    }

    /// Persist a resource to the store, off the caller's path.
    ///
    /// Enqueued synchronously so the write lands AFTER anything issued before
    /// it and BEFORE anything issued after — see [`WriteQueue`] for the delete
    /// that used to come back to life without it.
    fn persist_async(&self, resource: DiscoveryResource) {
        self.writes.push(StoreOp::Save(Box::new(resource)));
        self.drain_writes();
    }

    /// Delete a resource from the store, off the caller's path.
    fn delete_from_store_async(&self, url: String) {
        self.writes.push(StoreOp::Delete(url));
        self.drain_writes();
    }

    /// Wait until every queued catalog write has reached the store. Tests only:
    /// the queue drains off the caller's path.
    #[cfg(test)]
    pub(crate) async fn writes_drained(&self) {
        self.writes.drain(&self.store).await;
    }

    /// Put `resource` in the catalog without any check, under its canonical
    /// key, the way a listing taken before a rule existed is held. Tests only.
    #[cfg(test)]
    pub(crate) async fn hold_unchecked(&self, resource: DiscoveryResource) {
        let key = crate::discovery_security::canonical_url(resource.url.as_str())
            .expect("a test listing has a URL")
            .key;
        self.write_catalog().await.insert(key, resource);
    }

    /// Kick the drainer. Cheap when one is already running: the second task
    /// blocks on the drain lock, finds the queue empty and returns.
    fn drain_writes(&self) {
        let store = Arc::clone(&self.store);
        let writes = Arc::clone(&self.writes);
        tokio::spawn(async move { writes.drain(&store).await });
    }

    /// Register a new resource in the registry.
    ///
    /// The resource is immediately added to the in-memory cache and
    /// persisted to storage asynchronously.
    ///
    /// # Errors
    ///
    /// Returns `DiscoveryError::AlreadyExists` if a resource with the same URL
    /// is already registered. Use `update` to modify existing resources.
    ///
    /// The URL is keyed and stored by its canonical spelling
    /// ([`crate::discovery_security::canonical_url`]), the one every overlay
    /// and the origin proof key on: one endpoint, one listing.
    pub async fn register(&self, resource: DiscoveryResource) -> Result<(), DiscoveryError> {
        // Validate resource
        self.validate_resource(&resource)?;
        let mut resource = resource;
        resource.strip_response_only();

        let canonical = crate::discovery_security::canonical_url(resource.url.as_str())
            .map_err(|e| DiscoveryError::InvalidUrl(e.to_string()))?;
        resource.url = canonical.url;
        let url_key = canonical.key;

        let mut resources = self.write_catalog().await;

        // A record held under another spelling of the same URL is the same
        // listing.
        let held_elsewhere = || {
            resources.values().any(|r| {
                r.url.host_str().is_some_and(|h| h.ends_with('.'))
                    && crate::discovery_security::canonical_url(r.url.as_str())
                        .is_ok_and(|c| c.key == url_key)
            })
        };
        if resources.contains_key(&url_key) || held_elsewhere() {
            warn!(url = %url_key, "Attempted to register duplicate resource");
            return Err(DiscoveryError::AlreadyExists(url_key));
        }

        // A new URL only while the catalog has room: a first-hand listing is
        // never evicted, so this is the bound on what every full catalog read
        // costs. Checked after the duplicate test, so a held URL is still
        // re-registered.
        let limit = crate::discovery_config::max_registered();
        if limit > 0 && resources.len() >= limit {
            warn!(
                url = %url_key,
                held = resources.len(),
                limit = limit,
                "{}: refused a registration, the catalog is full",
                crate::discovery_config::CATALOG_NEAR_LIMIT
            );
            crate::alarm::raise(crate::alarm::Alarm::DiscoveryCatalogNearLimit);
            return Err(DiscoveryError::CatalogFull { limit });
        }

        // A new URL only while its host and its recipients have room: one
        // registrant does not fill the catalog by itself.
        if let Some(refusal) = listing_quota_refusal(&resources, &resource) {
            info!(url = %url_key, error = %refusal, "refused a registration past a listing limit");
            return Err(refusal);
        }

        info!(
            url = %url_key,
            resource_type = %resource.resource_type,
            accepts_count = resource.accepts.len(),
            store_type = self.store.store_type(),
            "Registered new resource in discovery registry"
        );

        // Clone for persistence before moving into cache
        let resource_for_store = resource.clone();
        resources.insert(url_key, resource);
        let held = resources.len();

        // Release lock before async persistence
        drop(resources);

        if crate::discovery_config::near_registration_limit(held, limit) {
            warn!(
                held = held,
                limit = limit,
                "{}: the catalog holds 80 percent or more of the listings it takes",
                crate::discovery_config::CATALOG_NEAR_LIMIT
            );
            crate::alarm::raise(crate::alarm::Alarm::DiscoveryCatalogNearLimit);
        }

        // Persist asynchronously
        self.persist_async(resource_for_store);

        Ok(())
    }

    /// Update an existing resource in the registry.
    ///
    /// If the resource doesn't exist, it will be created (upsert behavior).
    /// The update is immediately applied to cache and persisted asynchronously.
    pub async fn update(&self, resource: DiscoveryResource) -> Result<(), DiscoveryError> {
        self.validate_resource(&resource)?;
        let mut resource = resource;
        resource.strip_response_only();

        let url_key = resource.url.to_string();

        let mut resources = self.write_catalog().await;
        let existed = resources.contains_key(&url_key);

        // Clone for persistence
        let resource_for_store = resource.clone();
        resources.insert(url_key.clone(), resource);

        if existed {
            debug!(url = %url_key, "Updated existing resource in registry");
        } else {
            info!(url = %url_key, "Created new resource via update (upsert)");
        }

        // Release lock before async persistence
        drop(resources);

        // Persist asynchronously
        self.persist_async(resource_for_store);

        Ok(())
    }

    /// Remove a resource from the registry.
    ///
    /// The resource is immediately removed from cache and deleted from
    /// storage asynchronously.
    ///
    /// # Errors
    ///
    /// Returns `DiscoveryError::NotFound` if no resource with the given URL exists.
    pub async fn unregister(&self, url: &str) -> Result<DiscoveryResource, DiscoveryError> {
        let mut resources = self.write_catalog().await;

        // Looked up first: a URL that is not here changes nothing.
        let removed = if resources.contains_key(url) {
            resources.remove(url)
        } else {
            None
        };
        match removed {
            Some(resource) => {
                info!(url = %url, "Unregistered resource from discovery registry");

                // Release lock before async deletion
                drop(resources);

                // Delete from store asynchronously
                self.delete_from_store_async(url.to_string());

                Ok(resource)
            }
            None => {
                warn!(url = %url, "Attempted to unregister non-existent resource");
                Err(DiscoveryError::NotFound(url.to_string()))
            }
        }
    }

    /// Get a specific resource by URL.
    pub async fn get(&self, url: &str) -> Option<DiscoveryResource> {
        let resources = self.resources.read().await;
        resources.get(url).cloned()
    }

    /// The canonical keys of every catalog URL on `origin` (`scheme://host[:port]`),
    /// the only entries of that origin's `/.well-known/x402` worth keeping: a file
    /// can list tens of thousands of URLs, and the catalog is what bounds what the
    /// prober holds of it (`discovery_health::read_wanted_origin`).
    pub async fn urls_on_origin(&self, origin: &str) -> std::collections::HashSet<String> {
        let resources = self.resources.read().await;
        resources
            .keys()
            .filter_map(|k| crate::discovery_security::canonical_url(k).ok())
            .filter(|c| c.url.origin().ascii_serialization() == origin)
            .map(|c| c.key)
            .collect()
    }

    /// List resources with pagination and optional filtering.
    ///
    /// # Arguments
    ///
    /// * `limit` - Maximum number of resources to return (capped at 100)
    /// * `offset` - Number of resources to skip
    /// * `filters` - Optional filters for category, network, provider, or tag
    pub async fn list(
        &self,
        limit: u32,
        offset: u32,
        filters: Option<DiscoveryFilters>,
    ) -> DiscoveryResponse {
        // Snapshot the health overlay BEFORE taking the resources read guard —
        // the tracker is behind its own async lock, and holding the resources
        // guard across its `.await` is the guard-across-await hazard.
        let health = self.health.snapshot().await;
        // Same reason, one overlay along: the observed-terms records are behind
        // their own async lock, so they are read BEFORE the resources guard.
        let observed = self.terms.snapshot().await;
        // And the queue, for the same reason: one snapshot instead of a lock
        // acquisition per item.
        let queued = self.revalidation.pending_snapshot().await;
        let mut stale_seen: Vec<(String, RefreshReason)> = Vec::new();
        let freshness_window = crate::discovery_terms::freshness_window_secs();
        let now = now_secs();
        let reputation = self.reputation.read().await.clone();
        let suppressed = self.suppressed_snapshot().await;
        let usage = self.usage.snapshot();
        let health_filter = filters.as_ref().and_then(|f| f.health.clone());
        let tier_filter = filters.as_ref().and_then(|f| f.tier.clone());
        // `q` is matched and ranked by `discovery_search`, and the router
        // filters are parsed once here rather than once per listing.
        let query = filters
            .as_ref()
            .and_then(|f| f.q.as_deref())
            .and_then(SearchQuery::parse);
        let constraints = Constraints::from_filters(filters.as_ref());
        // An unreadable `sort` (only a caller that bypassed the handler can
        // send one) gets the default order; it is an order, not a filter.
        let order = query.as_ref().map(|q| {
            filters
                .as_ref()
                .and_then(|f| f.sort.as_deref())
                .and_then(|raw| crate::discovery_search::parse_sort(raw).ok())
                .unwrap_or_else(|| q.default_sort())
        });

        // Only a relevance order needs the index, and it is fetched before the
        // catalog guard is taken: a rebuild waits on a blocking task. The keys
        // that come with it are the exposed listings, computed once for this
        // search. A write that lands in between, or a rebuild not yet done, is
        // ranked with the index there is -- a listing it does not hold is
        // matched by the substring test alone.
        let (ranking, exposed_keys) = match (&query, order) {
            (Some(q), Some(SortOrder::Relevance)) => {
                let (index, keys) = self
                    .search_index(&health, &observed, &suppressed, now, freshness_window)
                    .await;
                let ranking = index.map(|index| {
                    let scores = index.scores(q);
                    (index, scores)
                });
                (ranking, Some(keys))
            }
            _ => (None, None),
        };

        let resources = self.resources.read().await;
        // Resolved once per catalog generation, and only when asked for.
        let categories = filters
            .as_ref()
            .and_then(|f| f.category.as_ref())
            .map(|_| self.categories_of(&resources));

        // Cap limit at 100 to prevent abuse
        let limit = limit.min(100);

        // Filter (user filters + exposure + `q` + suppression + health
        // visibility), then resolve each survivor's curated tier for ordering
        // + annotation.
        let mut scored: Vec<(&DiscoveryResource, Option<CurationInfo>, f32)> = resources
            .iter()
            .filter(|(key, r)| self.matches_filters(key, r, &filters, categories.as_deref()))
            .filter(|(_, r)| constraints.admits(r))
            // Exposure: only what is verified alive leaves this registry. No
            // parameter widens it; the rest is probed and waits, unseen. It
            // comes before `q`, so what is pending is neither ranked nor
            // matched -- and every filter applies to exposed listings only.
            .filter(|(key, r)| match &exposed_keys {
                Some(keys) => keys.contains(key.as_str()),
                None => self.is_exposed(r, &health, &observed, now, freshness_window),
            })
            .filter_map(|(key, r)| {
                let relevance = match (&query, &ranking) {
                    (None, _) => 0.0,
                    (Some(q), Some((index, scores))) => index.relevance(scores, q, key, r)?,
                    // `sort=tier`: the substring test of 2.46.1, unchanged.
                    (Some(q), None) => {
                        if !q.legacy_hit(r) {
                            return None;
                        }
                        0.0
                    }
                };
                Some((r, relevance))
            })
            .filter(|(r, _)| {
                !self.curation.is_suppressed(&r.url)
                    && !suppressed.contains(&Self::suppression_key(r.url.as_str()))
            })
            .filter(|(r, _)| health_visible(&health, r.url.as_str(), health_filter.as_deref()))
            .map(|(r, relevance)| {
                let alive = health
                    .get(r.url.as_str())
                    .map(|h| h.status == HealthStatus::Alive)
                    .unwrap_or(false);
                let mut cur = self.curation.resolve_listing(r, alive);
                if let Some(c) = cur.as_mut() {
                    // The verification cache is keyed by manifest label, so the
                    // annotation joins regardless of URL variants.
                    if let Some(label) = c.label.as_deref() {
                        c.verification = reputation.get(label).cloned();
                    }
                }
                (r, cur, relevance)
            })
            .filter(|(_, cur, _)| tier_matches(cur, tier_filter.as_deref()))
            .collect();

        // The catalog order: curated tier (first_party > vip > verified >
        // listed), then liveness (alive first), then last_updated descending,
        // and the URL last, so a tie never depends on the order the map
        // happens to iterate and a page walked by `offset` is the same page on
        // every replica.
        let tier_of = |c: &Option<CurationInfo>| c.as_ref().map(|c| c.tier).unwrap_or(Tier::Listed);
        let catalog_order = |a: &DiscoveryResource,
                             ca: &Option<CurationInfo>,
                             b: &DiscoveryResource,
                             cb: &Option<CurationInfo>| {
            tier_of(ca)
                .rank()
                .cmp(&tier_of(cb).rank())
                .then_with(|| {
                    health_rank(&health, a.url.as_str()).cmp(&health_rank(&health, b.url.as_str()))
                })
                .then_with(|| b.last_updated.cmp(&a.last_updated))
                .then_with(|| a.url.as_str().cmp(b.url.as_str()))
        };
        if ranking.is_some() {
            // Relevance first, the tier as a multiplier on it; the catalog
            // order only breaks ties.
            scored.sort_by(|(a, ca, ra), (b, cb, rb)| {
                let sa = ra * crate::discovery_search::tier_boost(tier_of(ca));
                let sb = rb * crate::discovery_search::tier_boost(tier_of(cb));
                sb.total_cmp(&sa).then_with(|| catalog_order(a, ca, b, cb))
            });
            // Then no host, recipient or templated family takes more than its
            // turn at the top. Only here: a listing without `q`, or ordered by
            // tier, keeps its exact order, because consumers walk it by
            // `offset`.
            scored = crate::discovery_search::diversify(scored, |(r, _, _)| result_groups(r));
        } else {
            scored.sort_by(|(a, ca, _), (b, cb, _)| catalog_order(a, ca, b, cb));
        }

        let total = scored.len() as u32;

        // Apply pagination, annotating each returned item with its health +
        // curation (response-only; the cached/persisted copy stays clean).
        let unset = std::collections::HashSet::new();
        let served = self.served.get().unwrap_or(&unset);
        let items: Vec<DiscoveryResource> = scored
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|(r, cur, _)| {
                let mut c = r.clone();
                c.health = health.get(r.url.as_str()).map(|s| s.for_listing(r));
                c.curation = cur;
                // What it sells and where it belongs, from the closed vocabulary,
                // beside (never instead of) what the seller declared.
                let class = crate::discovery_taxonomy::classify(r);
                c.kind = Some(class.kind);
                c.categories = class.categories.iter().map(|id| id.to_string()).collect();
                c.category_source = class.source;
                c.has_input_schema = Some(r.has_input_schema());
                if let Some((id, source)) = crate::discovery_taxonomy::upstream(r) {
                    c.upstream = Some(id.to_string());
                    c.upstream_source = Some(source);
                }
                // A floor read from the settlements this facilitator records;
                // absent where it records none.
                c.usage = usage.as_ref().and_then(|u| u.of(r));
                // Price semantics are resolved here, on the response copy only,
                // for the same reason health and curation are: settleability and
                // a token's decimals are properties of THIS build and the
                // current deployment table, not of the record. Persisting them
                // would let a listing keep claiming six decimals for an asset
                // after we learned it has eighteen.
                for option in c.accepts.iter_mut() {
                    option.annotate(served);
                }
                // Freshness and provenance of the PRICE, which is a different
                // question from `health` and is answered from a different
                // overlay. An alive endpoint can have a price nothing has ever
                // read; a quarantined one can have a price read an hour ago.
                let seen = observed.get(r.url.as_str());
                c.content_hash = Some(r.content_fingerprint());
                let freshness =
                    crate::discovery_terms::assess_freshness(r, seen, now, freshness_window);
                c.price_freshness = Some(freshness.as_str().to_string());
                c.terms_observed_at = seen.map(|t| t.observed_at);
                c.observation_expires_at = seen.map(|t| t.observed_at + freshness_window);
                c.observed_terms = seen.cloned();

                // What a caller asking for current terms is told. A resource we
                // cannot probe says so instead of sitting in `pending` forever;
                // one that is queued says `pending`, which is the statement that
                // the amounts beside it are the PREVIOUS reading.
                let state = match not_verifiable_reason(r) {
                    Some(reason) => {
                        c.not_verifiable_reason = Some(reason.as_str().to_string());
                        RevalidationState::NotVerifiable(reason)
                    }
                    None if queued.contains(r.url.as_str()) => RevalidationState::Pending,
                    None => RevalidationState::Idle,
                };
                c.price_revalidation = Some(state.as_str().to_string());

                // A listing served from a reading that is no longer current is
                // itself the demand signal. Collected here and enqueued after
                // the guard is dropped, then drained by the job owner inside the
                // probe budget it already had -- never awaited, and never on
                // this response's critical path.
                if c.not_verifiable_reason.is_none() {
                    match freshness {
                        crate::discovery_terms::PriceFreshness::Conflict => {
                            stale_seen.push((r.url.to_string(), RefreshReason::Conflict))
                        }
                        crate::discovery_terms::PriceFreshness::Stale
                        | crate::discovery_terms::PriceFreshness::Unknown => {
                            stale_seen.push((r.url.to_string(), RefreshReason::ListingStale))
                        }
                        crate::discovery_terms::PriceFreshness::Fresh => {}
                    }
                }
                c
            })
            .collect();

        drop(resources);

        // The catalog guard is gone before anything asynchronous happens.
        // Requesting a refresh takes the queue's own lock and, on a replica that
        // does not own the periodic work, spawns a hand-off to the one that
        // does; neither belongs under the catalog guard, and neither may delay
        // this response.
        if crate::discovery_config::revalidation_enabled() && !stale_seen.is_empty() {
            let owns = crate::discovery_owner::owns_jobs();
            let mut to_hand_over: Vec<String> = Vec::new();
            for (url, reason) in &stale_seen {
                // Only a request THIS replica accepted as new work is handed
                // over. The coalescing window is what makes many reads of one
                // stale record into one job rather than one write per read.
                if self.revalidation.request(url, *reason, now).await {
                    to_hand_over.push(url.clone());
                }
            }
            if !to_hand_over.is_empty() {
                debug!(
                    seen = stale_seen.len(),
                    accepted = to_hand_over.len(),
                    owns_jobs = owns,
                    "queued stale listings for revalidation"
                );
                // One page, one hand-off. Never one per record: this is a public
                // read path, and work on it must not scale with the catalog.
                if !owns {
                    self.revalidation.offer_to_owner(to_hand_over);
                }
            }
        }

        debug!(
            total = total,
            returned = items.len(),
            limit = limit,
            offset = offset,
            "Listed discovery resources"
        );

        DiscoveryResponse::new(items, Pagination::new(limit, offset, total))
    }

    /// Get the total count of registered resources.
    pub async fn count(&self) -> usize {
        self.resources.read().await.len()
    }

    /// Bulk import resources from an external source (aggregation).
    ///
    /// This performs an upsert: existing resources are updated, new ones are added.
    /// Only updates resources if they have a newer `last_updated` timestamp.
    ///
    /// # Arguments
    ///
    /// * `resources` - The resources to import
    /// * `skip_validation` - Skip URL/type validation (useful for aggregated resources)
    ///
    /// # Returns
    ///
    /// Tuple of (added_count, updated_count, skipped_count)
    ///
    /// # Publishing
    ///
    /// The result is published as ONE snapshot, conditional on the version the
    /// cache was read at ([`Self::publish_snapshot`]). When another replica wrote
    /// in between, the snapshot is refused, the published catalog is adopted and
    /// the import runs again on top of it; the counts are those of the pass that
    /// was published (or of the last one tried).
    pub async fn bulk_import(
        &self,
        resources: Vec<DiscoveryResource>,
        policy: ImportPolicy,
    ) -> Result<(usize, usize, usize), DiscoveryError> {
        self.import(resources, policy)
            .await
            .map(|o| (o.added, o.updated, o.skipped))
    }

    /// [`Self::bulk_import`], saying also whether its snapshot was published
    /// ([`ImportOutcome::unpublished`]).
    pub async fn import(
        &self,
        resources: Vec<DiscoveryResource>,
        policy: ImportPolicy,
    ) -> Result<ImportOutcome, DiscoveryError> {
        let now = now_secs();
        let mut pass = self.import_pass(&resources, policy, now).await;
        let mut pending = pass.publish.take();
        let mut attempt = 1;
        let mut unpublished = false;
        // Persist synchronously so that, within the single aggregation task,
        // this write completes BEFORE the retention GC's snapshot — otherwise
        // an out-of-order spawned write could re-persist junk the GC removed.
        while let Some(snapshot) = pending.take() {
            let n = snapshot.resources.len();
            let published = self.publish_snapshot(&snapshot).await;
            // A whole catalog: not kept alive next to the one adopted below.
            drop(snapshot);
            match published {
                Ok(()) => info!(count = n, "Persisted bulk import snapshot to store"),
                // Refused, not failed. Another replica wrote since this cache
                // was read -- a registration, a delete -- and publishing this
                // snapshot would erase it.
                Err(StoreError::VersionConflict(detail)) if attempt < MAX_PUBLISH_ATTEMPTS => {
                    info!(
                        detail = %detail,
                        attempt,
                        count = n,
                        "Bulk import snapshot refused: the catalog moved since this cache was \
                         read. Adopting the published catalog before publishing again"
                    );
                    match self.adopt_store().await {
                        // Import again on top of what the others wrote.
                        Ok(Adopted::Replaced) => {
                            pass = self.import_pass(&resources, policy, now).await;
                            pending = pass.publish.take();
                        }
                        // The cache still holds this import: publish it as is.
                        Ok(Adopted::Unmoved) => pending = Some(self.snapshot_of_cache().await),
                        Ok(Adopted::Busy) => {
                            unpublished = true;
                            warn!(
                                count = n,
                                "Bulk import snapshot not published: this task's own writes kept \
                                 moving the catalog while it was read. Nothing was overwritten; \
                                 the next cycle recomputes it from a fresh read"
                            );
                        }
                        Err(e) => {
                            unpublished = true;
                            error!(
                                error = %e,
                                "Could not adopt the published catalog; bulk import snapshot not \
                                 published"
                            );
                        }
                    }
                }
                Err(StoreError::VersionConflict(detail)) => {
                    unpublished = true;
                    warn!(
                        detail = %detail,
                        count = n,
                        attempts = attempt,
                        "Bulk import snapshot not published: the catalog kept moving underneath \
                         it. Nothing was overwritten; the next cycle recomputes it from a fresh \
                         read"
                    );
                }
                Err(e) => {
                    unpublished = true;
                    error!(error = %e, "Failed to persist bulk import snapshot");
                }
            }
            attempt += 1;
        }

        // Outside the catalog guard, like every other revalidation request.
        if crate::discovery_config::revalidation_enabled() && !pass.recipients_changed.is_empty() {
            let mut accepted = Vec::new();
            for url in &pass.recipients_changed {
                if self
                    .revalidation
                    .request(url, RefreshReason::RevisionChanged, now)
                    .await
                {
                    accepted.push(url.clone());
                }
            }
            if !accepted.is_empty() && !crate::discovery_owner::owns_jobs() {
                self.revalidation.offer_to_owner(accepted);
            }
        }

        info!(
            added = pass.added,
            updated = pass.updated,
            skipped = pass.skipped,
            rejects = ?pass.reject_counts,
            unpublished,
            "Bulk import completed"
        );

        Ok(ImportOutcome {
            added: pass.added,
            updated: pass.updated,
            skipped: pass.skipped,
            unpublished,
        })
    }

    /// One pass of [`Self::bulk_import`] over the cache: the import itself,
    /// and the snapshot to publish with the version it was computed from.
    ///
    /// Takes the resources by reference so a pass refused by the store can be
    /// run again, from the same input, on top of the catalog it adopted.
    async fn import_pass(
        &self,
        resources: &[DiscoveryResource],
        policy: ImportPolicy,
        now: u64,
    ) -> ImportPass {
        use crate::discovery_security::{curation_check, FilterVerdict};

        let mut added = 0;
        let mut updated = 0;
        let mut skipped = 0;
        let mut reject_counts: HashMap<&'static str, usize> = HashMap::new();
        // Listings whose declared recipients this import changed: the drift
        // baseline moved, so they are re-probed now instead of at their schedule.
        let mut recipients_changed: Vec<String> = Vec::new();
        // The overlays that say what the public surface shows, read before the
        // catalog guard (each is behind its own async lock): a full catalog
        // makes room from pending copies only.
        let health = self.health.snapshot().await;
        let observed = self.terms.snapshot().await;
        let held = self.health.held_in_quarantine(now).await;

        let mut cache = self.write_catalog().await;
        // Computed once, against the catalog as it stands. A record that would
        // be evicted the instant it landed is refused at the door instead.
        let cap = max_resources();
        let exposed = self.protected_in(&cache, &health, &observed);
        let mut admission = Admission::new(&cache, cap, &exposed, &held);

        for resource in resources {
            let mut resource = resource.clone();
            // Response-only fields are resolved when a listing is composed.
            // Nobody upstream gets to assert that their own price is fresh, or
            // that we observed terms we never observed.
            resource.strip_response_only();

            // Filter (aggregator/crawler) or strict-validate (register).
            match policy {
                ImportPolicy::Strict => {
                    if let Err(e) = self.validate_resource(&resource) {
                        debug!(url = %resource.url, error = %e, "Skipping invalid resource during strict bulk import");
                        skipped += 1;
                        continue;
                    }
                }
                ImportPolicy::Filtered => {
                    if let FilterVerdict::Reject(rule) = curation_check(&resource) {
                        *reject_counts.entry(rule).or_insert(0) += 1;
                        skipped += 1;
                        continue;
                    }
                }
            }

            // F5: reject future timestamps (poisoning) — a feed cannot pin an
            // item to the top forever or evade age-based retention.
            if resource.last_updated > now + FUTURE_TIMESTAMP_SKEW_SECS {
                *reject_counts.entry("future-timestamp").or_insert(0) += 1;
                skipped += 1;
                continue;
            }

            let url_key = resource.url.to_string();

            // Admission. Only for records we do not already hold: an update to
            // something in the catalog is not growth, and refusing it would
            // freeze the terms of everything we kept.
            if !cache.contains_key(&url_key)
                && matches!(resource.source, DiscoverySource::Aggregated)
            {
                if let Err(rule) = admission.admit(&resource) {
                    *reject_counts.entry(rule).or_insert(0) += 1;
                    skipped += 1;
                    continue;
                }
            }

            if let Some(existing) = cache.get(&url_key) {
                // What the listing IS never depends on which copy wins the
                // terms: a copy that carries no description, schema or tags
                // takes them from the one held. Done before the verdict, so an
                // empty re-download of an enriched record compares as the same
                // offer instead of rewriting it every cycle.
                if may_fill(&resource, existing) {
                    resource.fill_descriptive_gaps_from(existing);
                }
                match import_verdict(&resource, existing) {
                    ImportVerdict::Replace => {
                        // Field-preserving merge: incoming wins for content, but
                        // provenance is protected (F4) — first_seen keeps the
                        // earliest, settlement_count the max, and a self-registered
                        // or settlement record is never downgraded to aggregated by
                        // a colliding feed item.
                        let mut merged = resource;
                        merged.first_seen = match (existing.first_seen, merged.first_seen) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        };
                        merged.settlement_count =
                            match (existing.settlement_count, merged.settlement_count) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (a, b) => a.or(b),
                            };
                        // A settlement date is ours, observed, and about an event
                        // that happened. An import carries no opinion about it, so
                        // it never clears one.
                        merged.last_settled_at =
                            match (existing.last_settled_at, merged.last_settled_at) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (a, b) => a.or(b),
                            };
                        merged.source = match existing.source {
                            DiscoverySource::SelfRegistered | DiscoverySource::Settlement => {
                                existing.source
                            }
                            _ => merged.source,
                        };
                        // The copy that won declares other recipients: that is
                        // the drift baseline moving, so it is said and probed.
                        // Taken from the source that won the merge, never from a
                        // 402; a listing held for drift still needs two clean
                        // challenges against the new baseline to come back.
                        if let Some((previous, current)) =
                            declared_recipients_changed(existing, &merged)
                        {
                            // Moving the baseline of a listing held for drift is
                            // the fast way out of that hold, so it is said at WARN.
                            let held_for_drift = health.get(&url_key).is_some_and(|h| {
                                h.quarantine_reason
                                    == Some(crate::types_v2::QuarantineReason::PayToDrift)
                            });
                            if held_for_drift {
                                warn!(
                                    url = %url_key,
                                    source = ?merged.source_facilitator,
                                    previous_source = ?existing.source_facilitator,
                                    previous = ?previous,
                                    current = ?current,
                                    "paytoswap: declared recipients of a listing held for drift \
                                     refreshed from a newer copy; re-probing against them"
                                );
                            } else {
                                info!(
                                    url = %url_key,
                                    source = ?merged.source_facilitator,
                                    previous_source = ?existing.source_facilitator,
                                    previous = ?previous,
                                    current = ?current,
                                    "paytoswap: declared recipients refreshed from a newer copy of \
                                     the listing; re-probing against them"
                                );
                            }
                            recipients_changed.push(url_key.clone());
                        }
                        cache.insert(url_key, merged);
                        updated += 1;
                    }
                    // Counted apart from a losing merge, because they mean
                    // opposite things operationally: `unchanged` is the healthy
                    // steady state of an aggregation cycle, and a rising
                    // `superseded` is a feed fighting a higher authority.
                    ImportVerdict::Unchanged => {
                        *reject_counts.entry("unchanged").or_insert(0) += 1;
                        skipped += 1;
                    }
                    ImportVerdict::Keep => {
                        // The held terms stand. If the losing copy is the one
                        // that says what is being sold, that still lands: a
                        // newer copy with an empty description must not keep
                        // another source's text out.
                        let mut kept = existing.clone();
                        if may_fill(existing, &resource)
                            && kept.fill_descriptive_gaps_from(&resource)
                        {
                            cache.insert(url_key, kept);
                            *reject_counts.entry("enriched").or_insert(0) += 1;
                            updated += 1;
                        } else {
                            *reject_counts.entry("superseded").or_insert(0) += 1;
                            skipped += 1;
                        }
                    }
                }
            } else {
                cache.insert(url_key, resource);
                added += 1;
            }
        }

        // Cap before snapshotting, so the bound applies to what gets published
        // and not just to what this process happens to hold. With admission in
        // place this is now a backstop -- it fires on the first cycle after a
        // cap change, and on records that entered by a path admission does not
        // gate -- rather than the every-cycle churn it was. Exposure is asked
        // again of the catalog as the import left it: a replaced record may
        // declare another request than the copy it replaced.
        let exposed = self.protected_in(&cache, &health, &observed);
        let evicted = enforce_capacity(&mut cache, cap, &exposed, &held);
        if evicted > 0 {
            info!(
                evicted = evicted,
                held = cache.len(),
                "catalog trimmed to capacity after import"
            );
        }

        // Persist the FULL cache as one snapshot (single PUT) rather than
        // per-item read-modify-write. This avoids the S3 race where a stale
        // per-item save would re-add items the retention GC just removed.
        let changed = added + updated + evicted;
        let publish = if changed > 0 {
            // Read under the catalog guard, so they name the copy this snapshot
            // was taken from ([`Self::publish_snapshot`]).
            Some(CatalogSnapshot {
                resources: cache.values().cloned().collect(),
                base: self.cached_version.read().await.clone(),
                generation: self.catalog_generation.load(Ordering::Acquire),
            })
        } else {
            None
        };
        drop(cache);

        ImportPass {
            added,
            updated,
            skipped,
            reject_counts,
            recipients_changed,
            publish,
        }
    }

    /// Retention GC (WS-A): remove already-stored resources that fail the
    /// static curation rules (junk schemes, private/no-dot hosts, empty
    /// accepts, bad types, oversized fields). This is the one-time cleanup of
    /// the historical catalog plus ongoing hygiene. Deterministic on stored
    /// data (never based on fetch success), so a transient upstream outage
    /// cannot trigger a mass delete. Persists the surviving set as one snapshot
    /// ([`Self::publish_snapshot`]), not N deletes. Disable with
    /// `DISCOVERY_ENABLE_RETENTION_GC=false`.
    pub async fn apply_retention(&self) -> usize {
        if std::env::var("DISCOVERY_ENABLE_RETENTION_GC")
            .map(|v| v.eq_ignore_ascii_case("false"))
            .unwrap_or(false)
        {
            info!("Retention GC disabled (DISCOVERY_ENABLE_RETENTION_GC=false)");
            return 0;
        }

        let (mut removed, mut pending) = self.retention_pass().await;
        let mut attempt = 1;
        // Synchronous snapshot: this is the authoritative last write of the
        // aggregation cycle (see bulk_import note).
        while let Some(keep) = pending.take() {
            let kept = keep.resources.len();
            let published = self.publish_snapshot(&keep).await;
            // A whole catalog: not kept alive next to the one adopted below.
            drop(keep);
            match published {
                Ok(()) => info!(kept = kept, "Retention GC snapshot persisted"),
                // Another replica wrote since this cache was read. The GC is
                // deterministic on stored data: adopt that catalog and collect
                // the same set from it.
                Err(StoreError::VersionConflict(detail)) if attempt < MAX_PUBLISH_ATTEMPTS => {
                    info!(
                        detail = %detail,
                        attempt,
                        "Retention GC snapshot refused: the catalog moved since this cache was \
                         read. Adopting the published catalog before publishing again"
                    );
                    match self.adopt_store().await {
                        Ok(Adopted::Replaced) => {
                            (removed, pending) = self.retention_pass().await;
                        }
                        // The cache still lacks what this GC removed: publish it as is.
                        Ok(Adopted::Unmoved) => pending = Some(self.snapshot_of_cache().await),
                        Ok(Adopted::Busy) => warn!(
                            kept = kept,
                            "Retention GC snapshot not published: this task's own writes kept \
                             moving the catalog while it was read. The next cycle removes the \
                             same set from the newer catalog"
                        ),
                        Err(e) => error!(
                            error = %e,
                            "Could not adopt the published catalog; retention GC snapshot not \
                             published"
                        ),
                    }
                }
                Err(StoreError::VersionConflict(detail)) => warn!(
                    detail = %detail,
                    kept = kept,
                    "Retention GC snapshot not published: the catalog moved underneath it. \
                     The GC is deterministic on stored data, so the next cycle removes the \
                     same set from the newer catalog"
                ),
                Err(e) => error!(error = %e, "Failed to persist retention GC snapshot"),
            }
            attempt += 1;
        }
        removed
    }

    /// One pass of [`Self::apply_retention`] over the cache: how many records
    /// it removed, and the snapshot to publish with the version it was computed
    /// from (`None` when nothing was removed).
    async fn retention_pass(&self) -> (usize, Option<CatalogSnapshot>) {
        use crate::discovery_security::{curation_check, FilterVerdict};

        let mut cache = self.write_catalog().await;
        let before = cache.len();
        let mut removed_by_rule: HashMap<&'static str, usize> = HashMap::new();
        cache.retain(|_url, r| match curation_check(r) {
            FilterVerdict::Accept { .. } => true,
            FilterVerdict::Reject(rule) => {
                *removed_by_rule.entry(rule).or_insert(0) += 1;
                false
            }
        });
        let removed = before - cache.len();
        // Read under the catalog guard, so they name the copy `keep` was taken
        // from ([`Self::publish_snapshot`]).
        let keep = CatalogSnapshot {
            resources: cache.values().cloned().collect(),
            base: self.cached_version.read().await.clone(),
            generation: self.catalog_generation.load(Ordering::Acquire),
        };
        drop(cache);

        if removed == 0 {
            return (0, None);
        }
        info!(
            removed = removed,
            before = before,
            by_rule = ?removed_by_rule,
            "Retention GC removed non-conforming resources"
        );
        (removed, Some(keep))
    }

    /// Check if a resource matches the given filters.
    fn matches_filters(
        &self,
        key: &str,
        resource: &DiscoveryResource,
        filters: &Option<DiscoveryFilters>,
        categories: Option<&ListingCategories>,
    ) -> bool {
        let Some(f) = filters else {
            return true;
        };

        // Filter by category: the seller's own spelling, exactly as before, or
        // a closed-list category the listing resolves to -- so `social/x`,
        // `twitter` and `X` find the same listings. A superset of the old
        // match: nothing it returned stops being returned.
        if let Some(ref category) = f.category {
            let declared = resource
                .metadata
                .as_ref()
                .and_then(|m| m.category.as_ref())
                .map(|c| c.eq_ignore_ascii_case(category))
                .unwrap_or(false);
            let resolved = || {
                let taxonomy = crate::discovery_taxonomy::taxonomy();
                taxonomy
                    .canonical(category)
                    .is_some_and(|wanted| match categories {
                        Some(resolved) => {
                            resolved.get(key).is_some_and(|ids| ids.contains(&wanted))
                        }
                        None => taxonomy.classify(resource).categories.contains(&wanted),
                    })
            };
            if !(declared || resolved()) {
                return false;
            }
        }

        // Filter by network
        if let Some(ref network) = f.network {
            let matches = resource
                .accepts
                .iter()
                .any(|req| req.network.to_string() == *network);
            if !matches {
                return false;
            }
        }

        // Filter by provider
        if let Some(ref provider) = f.provider {
            let matches = resource
                .metadata
                .as_ref()
                .and_then(|m| m.provider.as_ref())
                .map(|p| p.eq_ignore_ascii_case(provider))
                .unwrap_or(false);
            if !matches {
                return false;
            }
        }

        // Filter by tag
        if let Some(ref tag) = f.tag {
            let matches = resource
                .metadata
                .as_ref()
                .map(|m| m.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
                .unwrap_or(false);
            if !matches {
                return false;
            }
        }

        // Filter by source (Meta-Bazaar)
        if let Some(ref source) = f.source {
            let matches = resource.source.to_string().eq_ignore_ascii_case(source);
            if !matches {
                return false;
            }
        }

        // Filter by source facilitator (Meta-Bazaar)
        if let Some(ref facilitator) = f.source_facilitator {
            let matches = resource
                .source_facilitator
                .as_ref()
                .map(|sf| sf.eq_ignore_ascii_case(facilitator))
                .unwrap_or(false);
            if !matches {
                return false;
            }
        }

        // `q` is not a filter here: `list` matches and ranks it through
        // `discovery_search`, which also keeps the substring test it used to be.

        true
    }

    /// Track a settlement by either registering a new resource or incrementing the count.
    ///
    /// This is called after successful /settle when the resource has `discoverable=true`
    /// in the payment requirements extra field.
    ///
    /// # Behavior
    ///
    /// - If resource doesn't exist: Create a new resource with `source: Settlement`,
    ///   when it passes what `register` checks (`validate_resource`)
    /// - If resource exists: Increment the `settlement_count`
    ///
    /// # Arguments
    ///
    /// * `resource` - The resource to track (created from settlement data)
    ///
    /// # Returns
    ///
    /// * `true` if a new resource was created
    /// * `false` if an existing resource was updated, or if the catalog was
    ///   full or the registration rules refused the new listing
    pub async fn track_settlement(
        &self,
        resource: DiscoveryResource,
    ) -> Result<bool, DiscoveryError> {
        let url_key = resource.url.to_string();

        let mut resources = self.write_catalog().await;

        if let Some(existing) = resources.get_mut(&url_key) {
            // Resource exists: this is activity on it, so the settlement
            // count and `lastSettledAt` move and NOTHING else does. In
            // particular `accepts` is left exactly as the source declared it --
            // the facilitator sees one payment's requirements, not the seller's
            // price list, and one settled amount is not a universal price.
            existing.record_settlement();
            let at = existing.last_settled_at;
            debug!(
                url = %url_key,
                settlement_count = existing.settlement_count,
                "Incremented settlement count for existing resource"
            );

            // Release lock before async persistence
            drop(resources);

            // Persisted as a patch of the count, never as this copy
            // ([`apply_settlement`]).
            self.writes.push(StoreOp::Settle { url: url_key, at });
            self.drain_writes();

            Ok(false)
        } else {
            // A new listing only while the catalog has room, as for
            // `register`: a settlement is one more way in, and the limit bounds
            // what every full catalog read costs.
            let limit = crate::discovery_config::max_registered();
            if limit > 0 && resources.len() >= limit {
                warn!(
                    url = %url_key,
                    held = resources.len(),
                    limit = limit,
                    "{}: no listing from this settlement, the catalog is full",
                    crate::discovery_config::CATALOG_NEAR_LIMIT
                );
                crate::alarm::raise(crate::alarm::Alarm::DiscoveryCatalogNearLimit);
                return Ok(false);
            }

            // A new listing passes what `register` checks: a settlement is one
            // more way in. The settlement itself already happened; only the
            // listing is refused.
            if let Err(e) = self.validate_resource(&resource) {
                info!(
                    url = %url_key,
                    error = %e,
                    "no listing from this settlement: the registration rules refuse it"
                );
                return Ok(false);
            }
            if let Some(refusal) = listing_quota_refusal(&resources, &resource) {
                info!(
                    url = %url_key,
                    error = %refusal,
                    "no listing from this settlement: past a listing limit"
                );
                return Ok(false);
            }

            // New resource - register it
            info!(
                url = %url_key,
                resource_type = ?resource.resource_type,
                "Auto-registering resource from settlement (discoverable=true)"
            );

            let resource_for_store = resource.clone();
            resources.insert(url_key, resource);

            // Release lock before async persistence
            drop(resources);

            // Persist asynchronously
            self.persist_async(resource_for_store);

            Ok(true)
        }
    }

    /// Adopt the `bazaar` declaration a listing's own 402 carries, when the
    /// listing was registered without saying what to send (X4-BAZAAR-ADOPTA).
    ///
    /// Measured 2026-10-10: 905 of the 1 036 self-registered listings in the
    /// published catalog declared no input, and of 294 such rows swept that day,
    /// 253 sit on hosts whose 402 declares one in `extensions.bazaar` -- the
    /// prober read those challenges and kept only the prices. Self-registered
    /// listings only: an aggregated copy's declaration
    /// is its feed's, and the next import decides it. The caller vouches for
    /// `offered` ([`crate::discovery_health`] passes only a 402 that just
    /// verified the listing, and `verified_with` is the method it answered);
    /// what is adopted, and how, is [`DiscoveryResource::with_offered_bazaar`].
    ///
    /// Only a declaration whose method is the one that just verified the
    /// listing: the declaration is what an agent reads to call it, and a
    /// method the endpoint does not answer with a 402 would send it to a wall.
    /// The prober does not take the adopted method as a declaration: it starts
    /// there and keeps its fallback
    /// ([`crate::discovery_health::listing_probe_request`]).
    ///
    /// Persisted as a patch ([`apply_adoptions`]), and `last_updated` does not
    /// move: an adoption is not the seller revising the listing. Returns
    /// whether the listing changed.
    pub async fn adopt_declaration(
        &self,
        url: &str,
        offered: &serde_json::Value,
        verified_with: crate::discovery_health::ProbeMethod,
    ) -> bool {
        // Nearly every verified probe has nothing to adopt -- an aggregated or
        // crawled copy never does -- and must not take the write guard to find
        // that out (refutation of #122, P3-8). Only a filter: the decision is
        // made again below, under the write guard, on the listing as it is then.
        if !self.resources.read().await.get(url).is_some_and(|r| {
            r.source == DiscoverySource::SelfRegistered && r.with_offered_bazaar(offered).is_some()
        }) {
            return false;
        }

        let mut cache = self.write_catalog().await;
        let Some((from, (adopted, parts))) = cache
            .get(url)
            .filter(|r| r.source == DiscoverySource::SelfRegistered)
            .and_then(|r| Some((r.content_fingerprint(), r.with_offered_bazaar(offered)?)))
        else {
            return false;
        };
        if let crate::discovery_health::ProbeRequest::Declared { method, .. } =
            crate::discovery_health::declared_request(Some(&adopted))
        {
            if method != verified_with {
                debug!(
                    url = %url,
                    declared = method.as_str(),
                    verified_with = verified_with.as_str(),
                    "not adopting a declaration whose method did not verify the listing"
                );
                return false;
            }
        }
        let Some(record) = cache.get_mut(url) else {
            return false;
        };
        record.extensions = Some(adopted.clone());
        record.extensions_provenance =
            Some(crate::discovery_terms::TermsProvenance::OriginResponse);
        record.extensions_adopted = Some(parts.clone());
        drop(cache);

        info!(
            url = %url,
            "adopted the input declaration this listing's own 402 carries"
        );
        self.writes.push(StoreOp::Adopt(Box::new(Adoption {
            url: url.to_string(),
            from,
            what: AdoptedPart::Declaration {
                extensions: adopted,
                parts,
            },
        })));
        self.drain_writes();
        true
    }

    /// Move `url`'s listed amounts to the ones its own live 402 quotes for the
    /// same offers ([`crate::discovery_terms::adopt_live_amounts`]).
    ///
    /// The live 402 is the price a buyer signs, so it is the price the catalog
    /// lists: a seller that reprices is reflected by the next probe of the
    /// listing, with nobody re-registering anything. The caller vouches for
    /// `live`: [`crate::discovery_health`] passes only the accepts of a 402
    /// that just verified the listing -- its own answer to the request as sent,
    /// recipients past the drift check, both transports in agreement -- read in
    /// the verification phase.
    ///
    /// Self-registered listings only, like [`Self::adopt_declaration`]: an
    /// aggregated or crawled copy is its source's, and the next import would
    /// put the source's amount back. Decided again under the write guard, on
    /// the listing as it is then; persisted as a patch conditional on the
    /// content it was computed from ([`apply_adoptions`]), and stamped
    /// `priceAdoptedAt`. `last_updated` does not move: the seller did not
    /// revise the listing, the prober read it. Returns whether it changed.
    /// `DISCOVERY_ADOPT_LIVE_PRICE=false` turns it off.
    pub async fn adopt_live_price(
        &self,
        url: &str,
        live: &[crate::discovery_price::CatalogPaymentOption],
    ) -> bool {
        if !crate::discovery_config::adopt_live_price() {
            return false;
        }
        let adoptable = |r: &DiscoveryResource| {
            r.source == DiscoverySource::SelfRegistered
                && crate::discovery_terms::adopt_live_amounts(&r.accepts, live).is_some()
        };
        // Nearly every probe reads the listed price back: decide that under
        // the read guard, as `adopt_declaration` does.
        if !self.resources.read().await.get(url).is_some_and(adoptable) {
            return false;
        }

        let mut cache = self.write_catalog().await;
        let Some((from, accepts, before)) = cache.get(url).filter(|r| adoptable(r)).and_then(|r| {
            let accepts = crate::discovery_terms::adopt_live_amounts(&r.accepts, live)?;
            let before: Vec<String> = r.accepts.iter().map(|o| o.amount.to_string()).collect();
            Some((r.content_fingerprint(), accepts, before))
        }) else {
            return false;
        };
        let at = now_secs();
        let Some(record) = cache.get_mut(url) else {
            return false;
        };
        record.accepts = accepts.clone();
        record.price_adopted_at = Some(at);
        drop(cache);

        let after: Vec<String> = accepts.iter().map(|o| o.amount.to_string()).collect();
        info!(
            url = %url,
            listed = ?before,
            live = ?after,
            "adopted the price this listing's own 402 quotes"
        );
        self.writes.push(StoreOp::Adopt(Box::new(Adoption {
            url: url.to_string(),
            from,
            what: AdoptedPart::Price { accepts, at },
        })));
        self.drain_writes();
        true
    }

    /// Apply a re-registration the caller has verified against the listing's
    /// live 402 ([`crate::discovery_health::reregister`]): its `accepts` -- the
    /// options as that 402 makes them -- replace the held ones, under the
    /// catalog's write guard, and reach the store as a patch
    /// ([`apply_revision`]). Nothing else of the submission is read.
    ///
    /// `None` when the listing is no longer held as one a re-registration may
    /// change (removed meanwhile, or not [`reregistrable`]): a re-registration
    /// never inserts one. `Some(false)` when the terms are already the listed
    /// ones, and nothing is written.
    pub async fn apply_reregistration(
        &self,
        key: &str,
        submitted: DiscoveryResource,
    ) -> Option<bool> {
        let mut submitted = submitted;
        submitted.strip_response_only();
        let mut cache = self.write_catalog().await;
        let held = cache.get(key).filter(|r| reregistrable(r.source))?.clone();
        let mut revised = held.clone();
        submitted.revise_onto(&mut revised);
        let changed = revised.content_fingerprint() != held.content_fingerprint()
            || held.price_adopted_at.is_some();
        if !changed {
            return Some(false);
        }
        revised.last_updated = now_secs();
        submitted.last_updated = revised.last_updated;
        submitted.url = revised.url.clone();
        let baseline = declared_recipients_changed(&held, &revised);
        cache.insert(key.to_string(), revised);
        drop(cache);
        self.writes.push(StoreOp::Revise(Box::new(submitted)));
        self.drain_writes();
        // The drift baseline moved -- an offer moved to another network, a
        // network left out -- so it is said, as an import that moves it is,
        // and the listing is probed against the new one.
        if let Some((previous, current)) = baseline {
            warn!(
                url = %key,
                previous = ?previous,
                current = ?current,
                "paytoswap: a re-registration changed the declared recipients this \
                 listing's 402 is checked against; re-probing against them"
            );
            if crate::discovery_config::revalidation_enabled()
                && self
                    .revalidation
                    .request(key, RefreshReason::RevisionChanged, now_secs())
                    .await
                && !crate::discovery_owner::owns_jobs()
            {
                self.revalidation.offer_to_owner(vec![key.to_string()]);
            }
        } else {
            info!(url = %key, "re-registered terms applied; the live 402 makes them");
        }
        Some(true)
    }

    /// Take the one re-registration `url` may have per cooldown
    /// ([`crate::discovery_config::reregister_cooldown_secs`]), or how many
    /// seconds remain before it may. Taken BEFORE the live 402 is read, so a
    /// refused attempt spends it too: a re-registration reads the origin, and
    /// that read must not be something a caller can repeat at will.
    pub fn take_reregistration_slot(&self, url: &str, now: u64) -> Result<(), u64> {
        let cooldown = crate::discovery_config::reregister_cooldown_secs();
        let mut slots = self
            .reregistrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = slots.get(url) {
            let elapsed = now.saturating_sub(*at);
            if elapsed < cooldown {
                return Err(cooldown - elapsed);
            }
        }
        // Bounded by the catalog: only a held URL gets here, and an expired
        // slot is dropped the next time any is taken.
        slots.retain(|_, at| now.saturating_sub(*at) < cooldown);
        slots.insert(url.to_string(), now);
        Ok(())
    }

    /// Validate a resource before registration.
    fn validate_resource(&self, resource: &DiscoveryResource) -> Result<(), DiscoveryError> {
        // Validate URL scheme
        let scheme = resource.url.scheme();
        if scheme != "http" && scheme != "https" {
            return Err(DiscoveryError::InvalidUrl(format!(
                "URL must use http or https scheme, got: {}",
                scheme
            )));
        }

        // Reject userinfo in the authority. `https://trusted.example@evil.com/`
        // parses with host=evil.com, but the userinfo segment fools a naive
        // string/prefix match (e.g. a curation tier matcher) into treating it
        // as `trusted.example`. No legitimate paid resource embeds credentials
        // in its discovery URL, so drop the whole class here.
        if !resource.url.username().is_empty() || resource.url.password().is_some() {
            return Err(DiscoveryError::InvalidUrl(
                "URL must not contain userinfo (user[:pass]@host)".to_string(),
            ));
        }

        // SSRF guard: reject IP-literal hosts in private / link-local / loopback
        // address ranges. The classic case is `169.254.169.254` (AWS instance
        // metadata) — anyone able to convince the facilitator to fetch from
        // that host can read EC2/Fargate credentials.
        //
        // `url` 2.5.x (WHATWG host parser) already normalizes alternate IPv4
        // encodings for http(s) — `http://0x7f000001/` becomes host
        // `127.0.0.1` — so `host_str().parse::<IpAddr>()` catches them. The
        // `host_as_encoded_ipv4` fallback is defense-in-depth in case that
        // behavior changes and is shared with the prober's raw-host checks.
        // A DNS name whose A-record points at a private IP cannot be caught
        // here without resolving; that gate lives in the outbound HTTP
        // connector used by the health prober (see docs/plans/bazaar/08).
        // What the host says without DNS is one rule with that connector
        // (`refuse_host`): `url.host()`, not `host_str()`, which keeps an IPv6
        // literal's brackets and so never parsed as an address.
        if let Some(host) = resource.url.host() {
            if let Some(refusal) = crate::discovery_security::refuse_host(&host) {
                info!(
                    host = %host,
                    reason = refusal.code(),
                    "refused a registration whose host names a disallowed target"
                );
                let why = match refusal {
                    crate::discovery_security::HostRefusal::RebindingService => {
                        "is a DNS rebinding service"
                    }
                    _ => "resolves to a non-routable, private, or link-local address",
                };
                return Err(DiscoveryError::InvalidUrl(format!("URL host {host} {why}")));
            }
            // A host anyone can mint names under is not a listing: the lists
            // `POST /register` applies to an ERC-8004 agentUri.
            if let Some(refusal) = crate::discovery_security::refuse_listing_host(&host) {
                info!(
                    host = %host,
                    reason = refusal.code(),
                    "refused a listing whose host is a tunnelling or wildcard-DNS service"
                );
                return Err(DiscoveryError::ListingHostRefused {
                    host: host.to_string(),
                    refusal,
                });
            }
        }

        // Validate resource type
        // "facilitator" is a special type for x402 payment facilitator services
        let valid_types = ["http", "mcp", "a2a", "facilitator"];
        if !valid_types.contains(&resource.resource_type.as_str()) {
            return Err(DiscoveryError::InvalidResourceType(
                resource.resource_type.clone(),
            ));
        }

        // Validate accepts is not empty (except for facilitators, which process payments rather than requiring them)
        if resource.accepts.is_empty() && resource.resource_type != "facilitator" {
            return Err(DiscoveryError::NoPaymentMethods);
        }

        Ok(())
    }
}

/// Return `true` if the given IP must never be the target of an outbound
/// request originated from the facilitator. Covers:
/// - Loopback (127/8, ::1)
/// - Unspecified (0.0.0.0, ::)
/// - Private (RFC1918, IPv6 unique local fc00::/7)
/// - Link-local (169.254/16 — includes AWS metadata — and fe80::/10)
/// - Carrier-grade NAT (100.64/10)
/// - Benchmark (198.18/15)
/// - Multicast and reserved
///
/// Used by [`DiscoveryRegistry::validate_resource`] to block SSRF against
/// instance metadata and internal services. Shared with `discovery_security`
/// for the outbound HTTP connector guarding the crawler/aggregator/prober.
pub(crate) fn is_disallowed_target_ip(ip: &std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_loopback() || v4.is_unspecified() || v4.is_broadcast() || v4.is_multicast() {
                return true;
            }
            // RFC1918
            if o[0] == 10 {
                return true;
            }
            if o[0] == 172 && (16..=31).contains(&o[1]) {
                return true;
            }
            if o[0] == 192 && o[1] == 168 {
                return true;
            }
            // Link-local (includes AWS / GCP instance metadata 169.254.169.254)
            if o[0] == 169 && o[1] == 254 {
                return true;
            }
            // Carrier-grade NAT
            if o[0] == 100 && (64..=127).contains(&o[1]) {
                return true;
            }
            // Benchmark / network testing
            if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
                return true;
            }
            // Reserved 192.0.0.0/24 (IETF protocol assignments)
            if o[0] == 192 && o[1] == 0 && o[2] == 0 {
                return true;
            }
            // 6to4 relay anycast 192.88.99.0/24
            if o[0] == 192 && o[1] == 88 && o[2] == 99 {
                return true;
            }
            // Class E / reserved 240.0.0.0/4 (includes 255.255.255.255 broadcast)
            if o[0] >= 240 {
                return true;
            }
            // Documentation (192.0.2/24, 198.51.100/24, 203.0.113/24)
            if o[0] == 192 && o[1] == 0 && o[2] == 2 {
                return true;
            }
            if o[0] == 198 && o[1] == 51 && o[2] == 100 {
                return true;
            }
            if o[0] == 203 && o[1] == 0 && o[2] == 113 {
                return true;
            }
            // 0.0.0.0/8 reserved
            if o[0] == 0 {
                return true;
            }
            false
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            // Unique local fc00::/7
            let segs = v6.segments();
            if (segs[0] & 0xfe00) == 0xfc00 {
                return true;
            }
            // Link-local fe80::/10
            if (segs[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // An IPv4 address spelled as IPv6 is checked as the IPv4 it carries:
            // mapped (`::ffff:a.b.c.d`), compatible (`::a.b.c.d`) and the NAT64
            // well-known prefix (`64:ff9b::a.b.c.d`).
            if let Some(v4) = v6.to_ipv4() {
                return is_disallowed_target_ip(&IpAddr::V4(v4));
            }
            if segs[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let v4 = std::net::Ipv4Addr::from((u32::from(segs[6]) << 16) | u32::from(segs[7]));
                return is_disallowed_target_ip(&IpAddr::V4(v4));
            }
            false
        }
    }
}

/// Emulate the parts of libc `inet_aton` that the `url` crate does NOT treat
/// as IP literals, so alternate encodings of an address cannot smuggle a
/// private / metadata target past the SSRF guard in
/// [`DiscoveryRegistry::validate_resource`]. Handles 1-4 dot-separated parts,
/// each decimal / hex (`0x` prefix) / octal (`0` prefix):
///   - `2130706433`     -> 127.0.0.1  (single 32-bit value)
///   - `0x7f000001`     -> 127.0.0.1  (hex)
///   - `017700000001`   -> 127.0.0.1  (octal)
///   - `127.1`          -> 127.0.0.1  (a.d, d is 24-bit)
///
/// Returns `None` for ordinary hostnames (any label that is not fully numeric
/// in one of those bases makes the whole host bail out) and for canonical
/// dotted-decimal IPv4 (which `IpAddr::parse` already handles upstream).
pub(crate) fn host_as_encoded_ipv4(host: &str) -> Option<std::net::Ipv4Addr> {
    if host.is_empty() {
        return None;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 {
        return None;
    }
    fn parse_part(s: &str) -> Option<u64> {
        if s.is_empty() {
            return None;
        }
        if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).ok()
        } else if s.len() > 1 && s.starts_with('0') {
            u64::from_str_radix(&s[1..], 8).ok()
        } else {
            s.parse::<u64>().ok()
        }
    }
    let vals: Vec<u64> = parts
        .iter()
        .map(|p| parse_part(p))
        .collect::<Option<Vec<_>>>()?;
    // Compose per inet_aton semantics; each non-final part is one octet, the
    // final part absorbs the remaining low-order bytes.
    let addr: u64 = match vals.as_slice() {
        [a] => *a,
        [a, b] => {
            if *a > 0xff || *b > 0x00ff_ffff {
                return None;
            }
            (*a << 24) | *b
        }
        [a, b, c] => {
            if *a > 0xff || *b > 0xff || *c > 0xffff {
                return None;
            }
            (*a << 24) | (*b << 16) | *c
        }
        [a, b, c, d] => {
            if *a > 0xff || *b > 0xff || *c > 0xff || *d > 0xff {
                return None;
            }
            (*a << 24) | (*b << 16) | (*c << 8) | *d
        }
        _ => return None,
    };
    if addr > 0xffff_ffff {
        return None;
    }
    Some(std::net::Ipv4Addr::from(addr as u32))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caip2::Caip2NetworkId;
    use crate::discovery_store::{Snapshot, Version};
    use crate::types::{MixedAddress, Scheme, TokenAmount};
    use crate::types_v2::{DiscoveryMetadata, PaymentRequirementsV2};
    use url::Url;

    fn create_test_resource(url: &str, category: Option<&str>) -> DiscoveryResource {
        let network = Caip2NetworkId::eip155(8453);
        let accepts = vec![PaymentRequirementsV2 {
            scheme: Scheme::Exact,
            network,
            asset: MixedAddress::Evm(
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
            ),
            amount: TokenAmount::from(1000000u64),
            pay_to: MixedAddress::Evm(
                "0x1234567890123456789012345678901234567890"
                    .parse()
                    .unwrap(),
            ),
            max_timeout_seconds: 300,
            extra: None,
        }
        .into()];

        let mut resource = DiscoveryResource::new(
            Url::parse(url).unwrap(),
            "http".to_string(),
            "Test resource".to_string(),
            accepts,
        );

        if let Some(cat) = category {
            resource.metadata = Some(DiscoveryMetadata {
                upstream: None,
                category: Some(cat.to_string()),
                provider: Some("Test Provider".to_string()),
                tags: vec!["test".to_string()],
            });
        }

        resource
    }

    /// Give every held record the probe that exposes it -- a readable 402 to
    /// the request its listing declares. For the tests about what an exposed
    /// listing SAYS; the ones about whether it is exposed at all probe it.
    async fn expose_all(registry: &DiscoveryRegistry) {
        use crate::discovery_health::{ProbeMethod, ProbeRequest};
        for t in registry.probe_targets().await {
            let method = match t.request {
                ProbeRequest::Declared { method, .. } => method,
                ProbeRequest::Undeclared => ProbeMethod::Get,
            };
            registry
                .health()
                .mark_verified(t.url.as_str(), method)
                .await;
        }
    }

    #[tokio::test]
    async fn test_register_and_get() {
        let registry = DiscoveryRegistry::new();
        let resource = create_test_resource("https://api.example.com/data", Some("finance"));

        registry.register(resource.clone()).await.unwrap();

        let retrieved = registry.get("https://api.example.com/data").await;
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().url, resource.url);
    }

    #[tokio::test]
    async fn test_free_text_search_filters() {
        let registry = DiscoveryRegistry::new();
        let mut a = create_test_resource("https://api.tenjin.blog/read/x", None);
        a.description = "Pay-per-read blogs for agents".to_string();
        let b = create_test_resource("https://other.example.com/weather", None);
        registry.register(a).await.unwrap();
        registry.register(b).await.unwrap();
        expose_all(&registry).await;

        let q = |s: &str| DiscoveryFilters {
            q: Some(s.to_string()),
            ..Default::default()
        };
        // matches on URL
        let r = registry.list(10, 0, Some(q("tenjin"))).await;
        assert_eq!(r.pagination.total, 1);
        // matches on description, case-insensitively
        let r = registry.list(10, 0, Some(q("BLOGS"))).await;
        assert_eq!(r.pagination.total, 1);
        // no match
        let r = registry.list(10, 0, Some(q("nonexistent-needle"))).await;
        assert_eq!(r.pagination.total, 0);
        // empty filter set returns everything
        let r = registry.list(10, 0, None).await;
        assert_eq!(r.pagination.total, 2);
    }

    #[tokio::test]
    async fn test_suppress_and_release_hide_resource() {
        let registry = DiscoveryRegistry::new();
        let url = "https://api.example.com/hidden";
        registry
            .register(create_test_resource(url, None))
            .await
            .unwrap();
        expose_all(&registry).await;
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 1);

        assert!(
            registry.suppress(url).await,
            "first suppress reports change"
        );
        assert!(!registry.suppress(url).await, "second suppress is a no-op");
        assert_eq!(
            registry.list(10, 0, None).await.pagination.total,
            0,
            "suppressed resource must be hidden from listings"
        );

        assert!(registry.release(url).await, "release reports change");
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 1);
    }

    #[tokio::test]
    async fn test_stats_counts_and_cache() {
        let registry = DiscoveryRegistry::new();
        registry
            .register(create_test_resource("https://api.example.com/a", None))
            .await
            .unwrap();
        registry
            .register(create_test_resource("https://api.example.com/b", None))
            .await
            .unwrap();
        expose_all(&registry).await;

        let s = registry.stats().await;
        assert_eq!(s["total"], 2);
        assert_eq!(s["visible"], 2, "nothing quarantined yet");
        assert_eq!(s["verifiedAlive"], 2);
        assert_eq!(s["bySource"]["self_registered"], 2);
        // Base is the network used by the test fixture.
        assert_eq!(s["byNetwork"]["eip155:8453"], 2);
        assert!(s["generatedAt"].as_u64().is_some());

        // A suppression invalidates the cache, so the next call recomputes.
        registry.suppress("https://api.example.com/a").await;
        let s2 = registry.stats().await;
        assert_eq!(s2["total"], 1, "suppressed resources drop out of stats");
    }

    /// Kind, categories and schemas are resolved for every listing, and the
    /// public counts of them describe only what the listing exposes: exactly
    /// the set `visible` counts.
    #[tokio::test]
    async fn listing_data_counts_cover_only_what_is_exposed() {
        let registry = DiscoveryRegistry::new();
        let exposed = "https://api.example.com/exposed";
        let hidden = "https://api.example.com/hidden-one";
        let mut a = create_test_resource(exposed, Some("finance"));
        a.description = String::new();
        let b = create_test_resource(hidden, Some("weather"));
        registry.register(a).await.unwrap();
        registry.register(b).await.unwrap();
        // Only the first one is verified alive (neither declares a method, so
        // a GET is its request); the other one is quarantined.
        registry
            .health()
            .mark_verified(exposed, crate::discovery_health::ProbeMethod::Get)
            .await;
        registry
            .health()
            .set_status_for_test(hidden, HealthStatus::Quarantined)
            .await;

        let s = registry.stats().await;
        assert_eq!(s["total"], 1, "only the exposed set is counted");
        assert_eq!(s["visible"], 1);
        assert_eq!(s["verifiedAlive"], 1);
        let kinds: u64 = s["byKind"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum();
        assert_eq!(
            kinds,
            s["visible"].as_u64().unwrap(),
            "byKind counts the exposed set"
        );
        assert_eq!(s["byCategory"]["finance"], 1);
        assert!(
            s["byCategory"].get("weather").is_none(),
            "a hidden listing's category is not published"
        );
        assert_eq!(s["noDescription"], 1);
        assert_eq!(s["noInputSchema"], 1);

        // The listing itself: only the exposed one is served, with its fields.
        let listed = registry.list(10, 0, None).await;
        assert_eq!(listed.pagination.total, 1);
        assert_eq!(listed.items[0].categories, vec!["finance".to_string()]);
        // Still resolvable for the hidden one, for whatever works the queue.
        let held = registry.get(hidden).await.unwrap();
        assert_eq!(
            crate::discovery_taxonomy::classify(&held).categories,
            vec!["weather"]
        );
    }

    fn junk_empty_accepts(url: &str) -> DiscoveryResource {
        DiscoveryResource::new(
            Url::parse(url).unwrap(),
            "http".to_string(),
            "d".to_string(),
            vec![],
        )
    }

    /// Build an aggregated copy of the fixture with a chosen source date.
    fn aggregated(
        url: &str,
        source_updated_at: Option<u64>,
        description: &str,
    ) -> DiscoveryResource {
        let base = create_test_resource(url, None);
        let mut r = DiscoveryResource::from_aggregation(
            base.url.clone(),
            "http".to_string(),
            description.to_string(),
            base.accepts.clone(),
            "some-feed".to_string(),
            source_updated_at,
        );
        // Keep the record inside the future-timestamp guard regardless of clock.
        r.last_updated = source_updated_at.unwrap_or_else(now_secs);
        r
    }

    #[tokio::test]
    async fn a_newer_copy_that_declares_another_recipient_moves_the_baseline_and_is_reprobed() {
        // The Tavily question of 2026-10-04: when the newest aggregated copy of a
        // listing declares the recipient its live 402 now pays, the listing is
        // refreshed from that copy (the source, never the 402) and probed again
        // at once instead of waiting out a 72-hour drift backoff.
        let registry = DiscoveryRegistry::new();
        let url = "https://x402.search.example/search";
        let queued = |registry: &DiscoveryRegistry| {
            let queue = registry.revalidation();
            async move { queue.take_batch(100, now_secs()).await }
        };
        let baseline = |registry: &DiscoveryRegistry| {
            let registry = registry.clone();
            async move {
                registry
                    .probe_targets()
                    .await
                    .into_iter()
                    .find(|t| t.url.as_str() == url)
                    .unwrap()
                    .pay_to
                    .into_iter()
                    .map(|o| (o.network, o.pay_to))
                    .collect::<Vec<_>>()
            }
        };
        let declared =
            |pay_to: &str| vec![(Some("eip155:8453".to_string()), pay_to.to_ascii_lowercase())];
        let old = "0x1234567890123456789012345678901234567890";
        let new = "0x24B8FD1A73685B25a4c3bA03FAC4A2d733015C6F";

        registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 7_200), "search")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert!(
            queued(&registry).await.is_empty(),
            "a new listing is not a change"
        );

        // A newer copy that only reprices: same recipients, nothing to re-probe.
        let mut repriced = aggregated(url, Some(now_secs() - 3_600), "search");
        repriced.accepts[0].amount = TokenAmount::from(5u64);
        let (_a, updated, _s) = registry
            .bulk_import(vec![repriced], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(updated, 1);
        assert!(
            queued(&registry).await.is_empty(),
            "a price is not a recipient"
        );
        assert_eq!(baseline(&registry).await, declared(old));

        // A newer copy paying another recipient on the same network.
        let mut moved = aggregated(url, Some(now_secs() - 60), "search");
        moved.accepts[0].pay_to = MixedAddress::Evm(new.parse().unwrap());
        registry
            .bulk_import(vec![moved], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(baseline(&registry).await, declared(new));
        assert_eq!(
            queued(&registry).await,
            [(url.to_string(), RefreshReason::RevisionChanged)]
        );

        // An OLDER copy still naming the old recipient does not move it back.
        registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 1_800), "search")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(baseline(&registry).await, declared(new));
        assert!(queued(&registry).await.is_empty());
    }

    #[test]
    fn a_recipient_change_is_a_set_change_and_nothing_else() {
        let url = "https://x402.search.example/search";
        let held = aggregated(url, Some(1), "search");
        let mut other = held.clone();
        other.accepts[0].amount = TokenAmount::from(7u64);
        other.description = "another text".to_string();
        assert_eq!(declared_recipients_changed(&held, &other), None);
        // The same address on another network is another declaration.
        other.accepts[0].network = Caip2NetworkId::eip155(137);
        assert!(declared_recipients_changed(&held, &other).is_some());
        // Duplicates and order do not make a change.
        let mut doubled = held.clone();
        doubled.accepts.push(held.accepts[0].clone());
        assert_eq!(declared_recipients_changed(&held, &doubled), None);
    }

    #[tokio::test]
    async fn an_undated_import_cannot_outrank_a_dated_record() {
        // F6, the shape it actually took: the aggregator stamped `now` on any
        // feed entry that carried no date, so re-downloading unchanged, stale
        // content was enough to win the merge. The download manufactured the
        // evidence of freshness.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.dated.example/x";
        let dated = aggregated(url, Some(now_secs() - 86_400), "the dated original");
        registry
            .bulk_import(vec![dated], ImportPolicy::Filtered)
            .await
            .unwrap();

        let undated = aggregated(url, None, "an undated re-download of older content");
        let (_added, updated, skipped) = registry
            .bulk_import(vec![undated], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(updated, 0, "an undated feed must not win on our clock");
        assert_eq!(skipped, 1);

        let held = registry.get(url).await.expect("record still held");
        assert_eq!(held.description, "the dated original");
    }

    #[tokio::test]
    async fn a_newer_source_date_still_wins_and_a_dated_claim_beats_an_undated_record() {
        let registry = DiscoveryRegistry::new();
        let url = "https://api.dates.example/x";

        // Undated first, then a dated claim: the dated one wins.
        registry
            .bulk_import(
                vec![aggregated(url, None, "undated")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        let (_a, updated, _s) = registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 100), "dated")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(updated, 1, "a dated claim beats an undated record");
        assert_eq!(registry.get(url).await.unwrap().description, "dated");

        // A newer source date still wins, exactly as before this change.
        let (_a, updated, _s) = registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 10), "newer")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(updated, 1);
        assert_eq!(registry.get(url).await.unwrap().description, "newer");

        // And an older source date does not.
        let (_a, updated, skipped) = registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 1_000), "older")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!((updated, skipped), (0, 1));
        assert_eq!(registry.get(url).await.unwrap().description, "newer");
    }

    #[tokio::test]
    async fn a_self_registered_record_is_not_replaced_by_an_undated_feed() {
        // A seller's own declaration is first-hand and dated. An aggregated copy
        // that carries no date of its own must not overwrite its terms.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.owner.example/x";
        let mut own = create_test_resource(url, None);
        own.description = "the seller's own listing".to_string();
        registry.register(own).await.unwrap();

        let (_a, updated, skipped) = registry
            .bulk_import(
                vec![aggregated(url, None, "a stale aggregated copy")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!((updated, skipped), (0, 1));
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "the seller's own listing"
        );
    }

    #[tokio::test]
    async fn a_settlement_is_activity_and_does_not_rejuvenate_the_price() {
        // F7. `track_settlement` used to move `last_updated`, which is the field
        // the listing sorts on, the field a reader judges age by, and the field
        // `merge_resource` uses to refuse an out-of-order write. A payment moved
        // all three, and a payment is not a statement about the price.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.settled.example/x";
        let mut original = create_test_resource(url, None);
        original.last_updated = 1_000;
        original.source_updated_at = Some(900);
        let declared_terms = original.accepts.clone();
        let fingerprint_before = original.content_fingerprint();
        registry.update(original).await.unwrap();

        // A settlement arrives carrying DIFFERENT terms -- one option, a
        // different amount -- exactly as the settle path would build it.
        let mut settled = create_test_resource(url, None);
        settled.accepts[0].amount = crate::types::TokenAmount::from(999u64);
        settled.source = DiscoverySource::Settlement;
        let created = registry.track_settlement(settled).await.unwrap();
        assert!(!created, "the resource already existed");

        let held = registry.get(url).await.unwrap();
        assert_eq!(
            held.last_updated, 1_000,
            "a payment is not a content update"
        );
        assert_eq!(
            held.source_updated_at,
            Some(900),
            "and it is certainly not a claim by the source"
        );
        assert_eq!(held.settlement_count, Some(1), "the activity IS recorded");
        assert!(
            held.last_settled_at.is_some(),
            "on its own date, which is the one thing a settlement dates"
        );
        assert_eq!(
            held.accepts, declared_terms,
            "one settled amount is not the seller's price list"
        );
        assert_eq!(
            held.content_fingerprint(),
            fingerprint_before,
            "nothing about the offer changed"
        );
    }

    #[tokio::test]
    async fn reimporting_an_identical_feed_is_not_a_change() {
        // A feed that republishes its page every hour has not repriced anything.
        // Counting it as an update rewrites a 15 MB snapshot to say the same
        // thing, and -- worse -- makes the record look freshly checked.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.identical.example/x";
        let entry = aggregated(url, Some(now_secs() - 3_600), "unchanged");
        let (added, _u, _s) = registry
            .bulk_import(vec![entry.clone()], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 1);
        let first = registry.get(url).await.unwrap();

        let (added, updated, skipped) = registry
            .bulk_import(vec![entry], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(
            (added, updated, skipped),
            (0, 0, 1),
            "an identical re-import is skipped, not counted as an update"
        );
        let second = registry.get(url).await.unwrap();
        assert_eq!(
            second.last_updated, first.last_updated,
            "and nothing was rewritten, so no date moved"
        );

        // A real change on the same date still lands: the hash decides, and it
        // is not being used as a general "skip everything" shortcut.
        let mut changed = aggregated(url, Some(now_secs() - 3_600), "unchanged");
        changed.accepts[0].amount = crate::types::TokenAmount::from(4242u64);
        let (_a, updated, _s) = registry
            .bulk_import(vec![changed], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(updated, 1, "a changed amount is a change");
        assert_eq!(
            registry.get(url).await.unwrap().accepts[0].amount,
            crate::types::TokenAmount::from(4242u64)
        );
    }

    #[tokio::test]
    async fn an_aggregated_copy_never_outranks_the_owners_own_declaration() {
        // The case that is live in production today: every record stored before
        // this phase has NO `sourceUpdatedAt` (0 of 24 636 on 2026-09-10), so a
        // dated feed entry beat every self-registered listing on a field one
        // side did not have. Dates order versions within one authority; they do
        // not promote a third party's copy above the owner.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.ladder.example/x";
        let mut own = create_test_resource(url, None);
        own.description = "the seller's own listing".to_string();
        own.source_updated_at = None; // a record from before the field existed
        registry.update(own).await.unwrap();

        let (_a, updated, skipped) = registry
            .bulk_import(
                vec![aggregated(
                    url,
                    Some(now_secs() - 10),
                    "a freshly dated copy",
                )],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!((updated, skipped), (0, 1));
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "the seller's own listing"
        );
    }

    #[tokio::test]
    async fn the_provenance_ladder_decides_when_neither_side_is_dated() {
        // Neither carries a date, so nothing about time can decide. The ladder
        // does: the origin's own document outranks a third party's copy of it.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.undated.example/x";
        registry
            .bulk_import(
                vec![aggregated(url, None, "a third party's copy")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        let mut crawled = aggregated(url, None, "the origin's own document");
        crawled.source = DiscoverySource::Crawled;
        let (_a, updated, _s) = registry
            .bulk_import(vec![crawled], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(updated, 1, "the higher rung wins");
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "the origin's own document"
        );

        // ... and the copy cannot take it back, however it dates itself.
        let (_a, updated, skipped) = registry
            .bulk_import(
                vec![aggregated(url, Some(now_secs() - 5), "the copy, redated")],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!((updated, skipped), (0, 1));
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "the origin's own document"
        );
    }

    #[tokio::test]
    async fn two_undated_feeds_of_equal_rank_do_not_flip_the_record_every_cycle() {
        // Nothing separates them: same rung, no dates, different content. The
        // answer is not "whichever was fetched last" -- that makes the record
        // oscillate in crawl order for as long as both feeds publish it.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.twofeeds.example/x";
        let mut first = aggregated(url, None, "feed one says this");
        first.source_facilitator = Some("feed-one".to_string());
        registry
            .bulk_import(vec![first], ImportPolicy::Filtered)
            .await
            .unwrap();

        let mut second = aggregated(url, None, "feed two says that");
        second.source_facilitator = Some("feed-two".to_string());
        let (_a, updated, skipped) = registry
            .bulk_import(vec![second], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!((updated, skipped), (0, 1));
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "feed one says this"
        );

        // But the publisher that owns the entry can still revise it, date or no
        // date -- it is the authority on its own listing.
        let mut revised = aggregated(url, None, "feed one, revised");
        revised.source_facilitator = Some("feed-one".to_string());
        let (_a, updated, _s) = registry
            .bulk_import(vec![revised], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(updated, 1);
        assert_eq!(
            registry.get(url).await.unwrap().description,
            "feed one, revised"
        );
    }

    #[tokio::test]
    async fn a_late_import_cannot_erase_a_direct_observation() {
        // The overlay is a different object with one writer, so this is not a
        // rule being enforced -- it is a shape that cannot be expressed. The
        // import rewrites the terms; the reading of the origin stays, and the
        // listing reports the disagreement rather than hiding it.
        use crate::discovery_terms::{
            ObservationContext, ObservationPhase, ObservedTerms, PriceFreshness, TermsProvenance,
            TermsTransport,
        };
        let registry = DiscoveryRegistry::new();
        let url = "https://api.observed.example/x";
        let listed = aggregated(url, Some(now_secs() - 7_200), "listed");
        registry
            .bulk_import(vec![listed.clone()], ImportPolicy::Filtered)
            .await
            .unwrap();

        let observed_price = listed.accepts.clone();
        registry
            .terms()
            .record(
                url,
                ObservedTerms {
                    accepts: observed_price,
                    observed_at: now_secs(),
                    context: ObservationContext::anonymous_get("http"),
                    phase: ObservationPhase::Verification,
                    provenance: TermsProvenance::OriginResponse,
                    transport: TermsTransport::Header,
                    x402_version: Some(2),
                    http_status: Some(402),
                    content_hash: Some(listed.content_fingerprint()),
                    conflict: None,
                    rejected: Default::default(),
                    truncated: false,
                },
            )
            .await;
        expose_all(&registry).await;

        let listing = registry.list(10, 0, None).await;
        assert_eq!(
            listing.items[0].price_freshness.as_deref(),
            Some(PriceFreshness::Fresh.as_str())
        );
        assert!(listing.items[0].terms_observed_at.is_some());

        // Now a stale feed lands with a newer date and a different price.
        let mut late = aggregated(url, Some(now_secs() - 60), "a late feed");
        late.accepts[0].amount = crate::types::TokenAmount::from(777_777u64);
        registry
            .bulk_import(vec![late], ImportPolicy::Filtered)
            .await
            .unwrap();

        let observation = registry.terms().get(url).await;
        assert!(
            observation.is_some(),
            "an import cannot reach the observation overlay"
        );
        let listing = registry.list(10, 0, None).await;
        assert_eq!(
            listing.items[0].price_freshness.as_deref(),
            Some(PriceFreshness::Conflict.as_str()),
            "the disagreement is reported, not resolved by overwriting one side"
        );
        assert_eq!(
            listing.items[0].accepts[0].amount,
            crate::types::TokenAmount::from(777_777u64),
            "the declared listing is still what the source declared"
        );
        assert_eq!(
            listing.items[0].observed_terms.as_ref().unwrap().accepts[0].amount,
            listed.accepts[0].amount,
            "and the observation is still what the origin answered"
        );
    }

    /// The store's half of a re-registration patches only a listing a
    /// re-registration may change: a record that is a feed's copy in the
    /// store by then keeps its source's terms.
    #[tokio::test]
    async fn the_revision_patch_leaves_a_feed_copy_in_the_store_alone() {
        use crate::discovery_store::MemoryStore;
        let url = "https://api.revise.example/x";
        for (source, applies) in [
            (DiscoverySource::Aggregated, false),
            (DiscoverySource::Crawled, false),
            (DiscoverySource::SelfRegistered, true),
            (DiscoverySource::Settlement, true),
        ] {
            let store = MemoryStore::new();
            let mut held = create_test_resource(url, None);
            held.source = source;
            store.save(&held).await.unwrap();
            let mut revised = held.clone();
            revised.accepts.clear();
            assert_eq!(
                apply_revision(&store, &revised).await.unwrap(),
                applies,
                "{source}"
            );
            let stored = store.load_snapshot().await.unwrap().resources;
            assert_eq!(stored[0].accepts.is_empty(), applies, "{source}");
        }
    }

    #[tokio::test]
    async fn a_restart_keeps_the_dates_and_the_observation() {
        use crate::discovery_store::MemoryStore;
        use crate::discovery_terms::{
            ObservationContext, ObservationPhase, ObservedTerms, PriceFreshness, TermsProvenance,
            TermsTransport,
        };
        let url = "https://api.restart.example/x";
        let store = MemoryStore::new();
        let mut r = create_test_resource(url, None);
        r.last_updated = 1_000;
        r.source_updated_at = Some(900);
        r.last_settled_at = Some(1_500);
        let fingerprint = r.content_fingerprint();
        store.save(&r).await.unwrap();

        // The catalog comes back from the store...
        let registry = DiscoveryRegistry::with_store(store).await.unwrap();
        let back = registry.get(url).await.unwrap();
        assert_eq!(back.last_updated, 1_000);
        assert_eq!(back.source_updated_at, Some(900));
        assert_eq!(back.last_settled_at, Some(1_500));
        assert_eq!(back.record_version, crate::types_v2::RECORD_FORMAT_VERSION);
        assert_eq!(back.content_fingerprint(), fingerprint);

        // ... and the overlay comes back separately, which is the point of it
        // being separate.
        registry
            .terms()
            .record(
                url,
                ObservedTerms {
                    accepts: back.accepts.clone(),
                    observed_at: now_secs(),
                    context: ObservationContext::anonymous_get("http"),
                    phase: ObservationPhase::Verification,
                    provenance: TermsProvenance::OriginResponse,
                    transport: TermsTransport::Header,
                    x402_version: Some(2),
                    http_status: Some(402),
                    content_hash: Some(fingerprint),
                    conflict: None,
                    rejected: Default::default(),
                    truncated: false,
                },
            )
            .await;
        expose_all(&registry).await;
        let listing = registry.list(10, 0, None).await;
        let item = &listing.items[0];
        assert_eq!(
            item.price_freshness.as_deref(),
            Some(PriceFreshness::Fresh.as_str())
        );
        assert_eq!(item.observed_terms.as_ref().unwrap().context.method, "GET");
        assert_eq!(
            item.observed_terms.as_ref().unwrap().provenance,
            TermsProvenance::OriginResponse
        );
        assert_eq!(item.last_settled_at, Some(1_500));
    }

    #[tokio::test]
    async fn a_stale_listing_queues_itself_without_blocking_the_response() {
        // Refresh-on-read: serving a listing whose reading has aged out IS the
        // demand signal. What must not happen is the response waiting for it.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.staleread.example/x";
        registry
            .register(create_test_resource(url, None))
            .await
            .unwrap();
        expose_all(&registry).await;

        // Never observed, so `unknown`.
        let listed = registry.list(10, 0, None).await;
        assert_eq!(listed.items[0].price_freshness.as_deref(), Some("unknown"));
        assert!(
            registry.revalidation().is_pending(url).await,
            "the read enqueued it"
        );

        // A second read of the same page does not add a second job.
        registry.list(10, 0, None).await;
        assert_eq!(registry.revalidation().depth().await, 1);

        // And the listing says so, rather than presenting the cache as current.
        let listed = registry.list(10, 0, None).await;
        assert_eq!(
            listed.items[0].price_revalidation.as_deref(),
            Some("pending")
        );
    }

    #[tokio::test]
    async fn a_resource_we_cannot_probe_says_so_instead_of_queueing_forever() {
        // An MCP endpoint answers a JSON-RPC handshake, not a payment challenge.
        // Its price is not observable that way, and firing a POST at it to find
        // out would be starting somebody's operation to see what it costs.
        let registry = DiscoveryRegistry::new();
        let url = "https://api.mcp.example/x";
        let mut r = create_test_resource(url, None);
        r.resource_type = "mcp".to_string();
        registry.register(r).await.unwrap();

        let held = registry.get(url).await.unwrap();
        assert_eq!(
            not_verifiable_reason(&held).map(|r| r.as_str()),
            Some("not-a-get-resource")
        );
        // The handshake reads no challenge, so nothing verifies an MCP endpoint
        // alive and none is exposed. Reading it does not queue it either.
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
        assert!(
            !registry.revalidation().is_pending(url).await,
            "and it is not queued for a probe that could never answer"
        );
    }

    #[tokio::test]
    async fn a_url_template_is_not_an_address_to_probe() {
        let registry = DiscoveryRegistry::new();
        let url = "https://api.tmpl.example/item/%7Bid%7D";
        registry
            .register(create_test_resource(url, None))
            .await
            .unwrap();
        let held = registry.get(url).await.unwrap();
        assert_eq!(
            not_verifiable_reason(&held).map(|r| r.as_str()),
            Some("unprobeable")
        );
        // And, never answering a challenge, it is never exposed: it waits in
        // the pending queue the admin route reads.
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
        assert_eq!(registry.list_pending(10, 0).await.pagination.total, 1);
    }

    #[tokio::test]
    async fn a_fresh_listing_asks_for_nothing() {
        use crate::discovery_terms::{
            ObservationContext, ObservationPhase, ObservedTerms, TermsProvenance, TermsTransport,
        };
        let registry = DiscoveryRegistry::new();
        let url = "https://api.fresh.example/x";
        let r = create_test_resource(url, None);
        let fingerprint = r.content_fingerprint();
        let accepts = r.accepts.clone();
        registry.register(r).await.unwrap();
        registry
            .terms()
            .record(
                url,
                ObservedTerms {
                    accepts,
                    observed_at: now_secs(),
                    context: ObservationContext::anonymous_get("http"),
                    phase: ObservationPhase::Verification,
                    provenance: TermsProvenance::OriginResponse,
                    transport: TermsTransport::Header,
                    x402_version: Some(2),
                    http_status: Some(402),
                    content_hash: Some(fingerprint),
                    conflict: None,
                    rejected: Default::default(),
                    truncated: false,
                },
            )
            .await;
        expose_all(&registry).await;

        let listed = registry.list(10, 0, None).await;
        assert_eq!(listed.items[0].price_freshness.as_deref(), Some("fresh"));
        assert_eq!(listed.items[0].price_revalidation.as_deref(), Some("idle"));
        assert!(listed.items[0].observation_expires_at.is_some());
        assert_eq!(
            registry.revalidation().depth().await,
            0,
            "a current reading is not work"
        );
    }

    #[tokio::test]
    async fn a_registrant_cannot_assert_that_its_own_price_is_fresh() {
        let registry = DiscoveryRegistry::new();
        let url = "https://api.selfclaim.example/x";
        let mut r = create_test_resource(url, None);
        r.price_freshness = Some("fresh".to_string());
        r.terms_observed_at = Some(now_secs());
        r.content_hash = Some("whatever-i-say".to_string());
        registry.register(r).await.unwrap();

        let held = registry.get(url).await.unwrap();
        assert_eq!(held.price_freshness, None);
        assert_eq!(held.terms_observed_at, None);
        assert_eq!(held.content_hash, None);

        // The listing answers it from the overlay, where there is nothing.
        expose_all(&registry).await;
        let listing = registry.list(10, 0, None).await;
        assert_eq!(listing.items[0].price_freshness.as_deref(), Some("unknown"));
        assert_eq!(listing.items[0].terms_observed_at, None);
    }

    /// Nor its usage, its upstream or its categories: all of them are
    /// resolved when a listing is composed, never taken from what was sent.
    #[tokio::test]
    async fn a_registrant_cannot_assert_its_usage_or_its_upstream() {
        let registry = DiscoveryRegistry::new();
        let url = "https://api.selfclaim.example/y";
        let mut r = create_test_resource(url, None);
        r.usage = Some(crate::discovery_usage::ListingUsage {
            last_settled_at: Some(now_secs()),
            calls_30d: 1_000_000,
            unique_payers_30d: 1_000,
            as_of: now_secs(),
        });
        r.upstream = Some("openai".to_string());
        r.upstream_source = Some(crate::discovery_taxonomy::UpstreamSource::Declared);
        r.categories = vec!["finance".to_string()];
        r.category_source = Some(crate::discovery_taxonomy::CategorySource::Declared);
        registry.register(r).await.unwrap();

        let held = registry.get(url).await.unwrap();
        assert_eq!((held.usage, held.upstream), (None, None));
        assert_eq!((held.upstream_source, held.category_source), (None, None));
        assert!(held.categories.is_empty());
        // No store records settlements here: the listing claims no usage.
        expose_all(&registry).await;
        let listing = registry.list(10, 0, None).await;
        assert_eq!(listing.items[0].usage, None);
        assert_eq!(listing.items[0].upstream, None);
    }

    /// A listing that carries the request word for word is kept whatever the
    /// request's category or chain says: everything the substring test of
    /// 2.46.1 kept for a `q` of up to 128 characters still comes back.
    #[tokio::test]
    async fn a_literal_match_is_never_excluded_by_category() {
        let registry = DiscoveryRegistry::new();
        // Two stronger categories than `weather` (crypto, finance), so it is
        // in neither of the request's.
        let url = "https://mixed.example/x";
        registry
            .register(described(
                url,
                "Weather NFT tokens on Solana: crypto staking, DeFi swaps, stock quote and equity dividend data.",
                1,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let class = crate::discovery_taxonomy::classify(&registry.get(url).await.unwrap());
        assert!(!class.categories.contains(&"weather"), "{class:?}");
        let r = registry
            .list(10, 0, search("weather", Some("relevance")))
            .await;
        assert_eq!(urls(&r), [url]);
        // Kept by the literal alone, it ranks as such: below a listing a
        // word scored that answers the request.
        registry
            .register(described(
                "https://meteo.example/now",
                "Weather conditions now.",
                2,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry
            .list(10, 0, search("weather", Some("relevance")))
            .await;
        assert_eq!(urls(&r), ["https://meteo.example/now", url]);
        // Without the literal it is excluded: `weather radar` asks for
        // weather, the listing is in other categories, and it does not say
        // the whole request (`radar` is a word another listing has).
        registry
            .register(described(
                "https://doppler.example/x",
                "Doppler radar images.",
                3,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry
            .list(10, 0, search("weather radar", Some("relevance")))
            .await;
        assert!(!urls(&r).contains(&url.to_string()), "{:?}", urls(&r));
    }

    #[tokio::test]
    async fn listing_resolves_price_semantics_without_persisting_them() {
        let registry = DiscoveryRegistry::new();
        registry.set_served_networks([crate::network::Network::Base]);
        registry
            .register(create_test_resource("https://api.annotated.com/x", None))
            .await
            .unwrap();
        expose_all(&registry).await;

        let listed = registry.list(10, 0, None).await;
        let option = &listed.items[0].accepts[0];
        assert_eq!(option.settleable, Some(true));
        assert_eq!(option.asset_symbol.as_deref(), Some("USDC"));
        assert_eq!(option.asset_decimals, Some(6));

        // The held copy stays clean: these are answers about this build and the
        // current deployment table, so they are resolved on every read rather
        // than frozen into the record.
        let held = registry.get("https://api.annotated.com/x").await.unwrap();
        assert_eq!(held.accepts[0].settleable, None);
        assert_eq!(held.accepts[0].asset_symbol, None);
        assert_eq!(held.accepts[0].asset_decimals, None);
    }

    /// `settleable` is a claim about this process, so a listing makes it only
    /// for a network the provider map serves -- and makes none before it knows.
    #[tokio::test]
    async fn a_listing_claims_settleable_only_where_this_process_serves() {
        let registry = DiscoveryRegistry::new();
        registry
            .register(create_test_resource("https://api.served.example/x", None))
            .await
            .unwrap();
        expose_all(&registry).await;

        let listed = registry.list(10, 0, None).await;
        let option = &listed.items[0].accepts[0];
        assert_eq!(
            option.settleable,
            Some(false),
            "told nothing, claims nothing"
        );
        assert_eq!(
            option.unsupported_reason.as_deref(),
            Some("network-not-served")
        );

        registry.set_served_networks([crate::network::Network::Base]);
        let listed = registry.list(10, 0, None).await;
        assert_eq!(listed.items[0].accepts[0].settleable, Some(true));
        assert_eq!(listed.items[0].accepts[0].unsupported_reason, None);
    }

    // =======================================================================
    // 2026-09-10: the catalog outgrew the task
    // =======================================================================

    /// An aggregated record whose feed date and our write date agree.
    ///
    /// Both are set: the cap orders evictions by `last_updated` (our clock) and
    /// the merge decides by `source_updated_at` (the feed's claim). A fixture
    /// that moved only one of them tested the cap while the merge quietly
    /// refused everything for a different reason.
    fn aggregated_at(url: &str, last_updated: u64) -> DiscoveryResource {
        let mut r = create_test_resource(url, None);
        r.source = DiscoverySource::Aggregated;
        r.source_facilitator = Some("some-feed".to_string());
        r.last_updated = last_updated;
        r.source_updated_at = Some(last_updated);
        r
    }

    fn cache_of(resources: Vec<DiscoveryResource>) -> HashMap<String, DiscoveryResource> {
        resources
            .into_iter()
            .map(|r| (r.url.to_string(), r))
            .collect()
    }

    #[test]
    fn a_catalog_under_capacity_is_left_alone() {
        let mut cache = cache_of(vec![
            aggregated_at("https://a.example/1", 100),
            aggregated_at("https://b.example/2", 200),
        ]);
        assert_eq!(
            enforce_capacity(&mut cache, 10, &nothing_exposed(), &nothing_exposed()),
            0
        );
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn over_capacity_the_oldest_aggregated_copies_go_first() {
        let mut cache = cache_of(vec![
            aggregated_at("https://old.example/1", 100),
            aggregated_at("https://mid.example/2", 200),
            aggregated_at("https://new.example/3", 300),
        ]);
        assert_eq!(
            enforce_capacity(&mut cache, 2, &nothing_exposed(), &nothing_exposed()),
            1
        );
        assert!(
            !cache.contains_key("https://old.example/1"),
            "the least recently touched copy is the one we least miss"
        );
        assert!(cache.contains_key("https://new.example/3"));
    }

    #[test]
    fn a_cap_never_evicts_a_first_hand_record() {
        // The eviction order is provenance BEFORE recency, and this is why: an
        // aggregated copy can be re-fetched from the source that still publishes
        // it, and a listing somebody registered with us cannot be re-fetched
        // from anywhere. Deleting the only copy of a seller's listing to stay
        // under a number is not a capacity fix.
        let mut own = create_test_resource("https://owner.example/x", None);
        own.last_updated = 1; // by far the oldest
        let mut settled = create_test_resource("https://settled.example/x", None);
        settled.source = DiscoverySource::Settlement;
        settled.last_updated = 2;
        let mut crawled = create_test_resource("https://crawled.example/x", None);
        crawled.source = DiscoverySource::Crawled;
        crawled.last_updated = 3;

        let mut cache = cache_of(vec![
            own,
            settled,
            crawled,
            aggregated_at("https://copy.example/1", 9_000),
            aggregated_at("https://copy.example/2", 9_001),
        ]);

        let dropped = enforce_capacity(&mut cache, 3, &nothing_exposed(), &nothing_exposed());
        assert_eq!(dropped, 2, "both copies go");
        assert!(cache.contains_key("https://owner.example/x"));
        assert!(cache.contains_key("https://settled.example/x"));
        assert!(cache.contains_key("https://crawled.example/x"));
    }

    #[test]
    fn a_catalog_of_only_first_hand_records_is_never_trimmed_below_them() {
        let mut own_a = create_test_resource("https://owner.example/a", None);
        own_a.last_updated = 1;
        let mut own_b = create_test_resource("https://owner.example/b", None);
        own_b.last_updated = 2;
        let mut cache = cache_of(vec![own_a, own_b]);
        assert_eq!(
            enforce_capacity(&mut cache, 1, &nothing_exposed(), &nothing_exposed()),
            0
        );
        assert_eq!(cache.len(), 2, "over capacity, but nothing is evictable");
    }

    #[test]
    fn a_cap_of_zero_disables_the_bound() {
        let mut cache = cache_of(vec![
            aggregated_at("https://a.example/1", 100),
            aggregated_at("https://b.example/2", 200),
        ]);
        assert_eq!(
            enforce_capacity(&mut cache, 0, &nothing_exposed(), &nothing_exposed()),
            0
        );
        assert_eq!(cache.len(), 2);
    }

    #[tokio::test]
    async fn a_snapshot_written_before_the_cap_is_trimmed_on_the_way_in() {
        // The oversized object in S3 is the FIRST thing a task touches. If the
        // cap applied only at import, every restart would re-inhale the whole
        // thing and the fix would never arrive. This is also what makes the
        // 98 MB object safe to deploy against without touching S3 by hand.
        use crate::discovery_store::MemoryStore;
        let store = MemoryStore::new();
        let fat: Vec<DiscoveryResource> = (0..30)
            .map(|i| aggregated_at(&format!("https://fat.example/{i}"), 1_000 + i))
            .collect();
        store.save_all(&fat).await.unwrap();

        std::env::set_var("DISCOVERY_MAX_RESOURCES", "10");
        let registry = DiscoveryRegistry::with_store(store).await.unwrap();
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");

        assert_eq!(registry.count().await, 10, "trimmed on load");
        // The newest survive.
        assert!(registry.get("https://fat.example/29").await.is_some());
        assert!(registry.get("https://fat.example/0").await.is_none());
    }

    #[tokio::test]
    async fn a_feed_larger_than_the_cap_stops_rewriting_the_catalog_every_cycle() {
        // 2.21.1 admitted everything and evicted afterwards, so the records it
        // dropped came back from the feed next cycle as NEW: `added` never went
        // to zero, the snapshot was republished forever although nothing
        // changed, and every re-added record looked unprobed to the health
        // prober. Measured then, over five cycles of one unchanged page:
        // added=25, then 15, 15, 15, 15.
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "10");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        let page: Vec<DiscoveryResource> = (0..25)
            .map(|i| aggregated_at(&format!("https://feed.example/{i}"), base + i))
            .collect();

        let (added, _u, _s) = registry
            .bulk_import(page.clone(), ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 25, "the first cycle takes the page in");
        assert_eq!(registry.count().await, 10, "and the cap trims it");

        // Every later cycle of the SAME page must be a no-op.
        for cycle in 2..=4 {
            let (added, updated, _skipped) = registry
                .bulk_import(page.clone(), ImportPolicy::Filtered)
                .await
                .unwrap();
            assert_eq!(
                (added, updated),
                (0, 0),
                "cycle {cycle} re-added records the cap had already refused"
            );
            assert_eq!(registry.count().await, 10);
        }
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
    }

    #[tokio::test]
    async fn a_genuinely_newer_entry_still_gets_in_when_the_catalog_is_full() {
        // Admission must not freeze the catalog on whatever it saw first. An
        // entry newer than the oldest survivor displaces it; that is the cap
        // working, not the cap refusing to work.
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "3");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        registry
            .bulk_import(
                (0..3)
                    .map(|i| aggregated_at(&format!("https://old.example/{i}"), base + i))
                    .collect(),
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        let (added, _u, _s) = registry
            .bulk_import(
                vec![aggregated_at("https://fresh.example/x", base + 100)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        assert_eq!(added, 1, "a newer entry is admitted");
        assert_eq!(registry.count().await, 3, "and the oldest left");
        assert!(registry.get("https://fresh.example/x").await.is_some());
        assert!(registry.get("https://old.example/0").await.is_none());
    }

    #[tokio::test]
    async fn an_update_to_a_held_record_is_never_refused_by_admission() {
        // Admission gates GROWTH. Refusing an update to something we already
        // list would freeze its terms at whatever we first saw, which is the
        // opposite of what a catalog is for.
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "2");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        registry
            .bulk_import(
                vec![
                    aggregated_at("https://a.example/x", base + 10),
                    aggregated_at("https://b.example/x", base + 11),
                ],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        // Same URL, newer source date, different description: an update, and the
        // catalog is full.
        let mut revised = aggregated_at("https://a.example/x", base + 50);
        revised.description = "revised terms".to_string();
        let (_a, updated, _s) = registry
            .bulk_import(vec![revised], ImportPolicy::Filtered)
            .await
            .unwrap();
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        assert_eq!(updated, 1);
        assert_eq!(
            registry
                .get("https://a.example/x")
                .await
                .unwrap()
                .description,
            "revised terms"
        );
    }

    #[tokio::test]
    async fn an_import_cannot_grow_the_catalog_past_the_cap() {
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "5");
        let registry = DiscoveryRegistry::new();
        let incoming: Vec<DiscoveryResource> = (0..20)
            .map(|i| aggregated_at(&format!("https://feed.example/{i}"), 1_000 + i))
            .collect();
        registry
            .bulk_import(incoming, ImportPolicy::Filtered)
            .await
            .unwrap();
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        assert_eq!(registry.count().await, 5);
    }

    #[tokio::test]
    async fn test_bulk_import_filtered_drops_junk() {
        let registry = DiscoveryRegistry::new();
        let good = create_test_resource("https://api.good.com/x", None);
        let empty = junk_empty_accepts("https://api.empty.com/x");
        let private = create_test_resource("http://127.0.0.1/x", None); // R2 private-ip
        let (added, _updated, skipped) = registry
            .bulk_import(vec![good, empty, private], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 1, "only the good resource should be added");
        assert_eq!(skipped, 2, "empty-accepts + private-ip must be filtered");
    }

    #[tokio::test]
    async fn test_apply_retention_removes_stored_junk() {
        use crate::discovery_store::MemoryStore;
        // Preload the store with historical data (bypassing the import filter,
        // as pre-WS-A junk in S3 would be).
        let store = MemoryStore::new();
        store
            .save(&create_test_resource("https://api.good.com/x", None))
            .await
            .unwrap();
        store
            .save(&junk_empty_accepts("https://api.empty.com/x"))
            .await
            .unwrap();
        store
            .save(&create_test_resource("http://127.0.0.1/x", None))
            .await
            .unwrap();
        let registry = DiscoveryRegistry::with_store(store).await.unwrap();
        assert_eq!(registry.count().await, 3);

        let removed = registry.apply_retention().await;
        assert_eq!(removed, 2, "empty-accepts + private-ip must be GC'd");
        assert_eq!(registry.count().await, 1);
    }

    #[tokio::test]
    async fn test_register_rejects_userinfo_url() {
        // F1: `trusted@evil.com` must not slip past validation (host is evil.com).
        let registry = DiscoveryRegistry::new();
        let resource = create_test_resource("https://api.meshrelay.xyz@evil.com/x", None);
        let result = registry.register(resource).await;
        assert!(
            matches!(result, Err(DiscoveryError::InvalidUrl(_))),
            "userinfo URL must be rejected, got {result:?}"
        );
    }

    #[tokio::test]
    async fn test_register_rejects_encoded_ip_ssrf() {
        // F2: alternate encodings of 127.0.0.1 / 169.254.169.254 must be rejected.
        // Whether `Url::parse` normalizes these to a canonical IP (caught by the
        // existing literal check) or keeps them as a numeric host (caught by
        // `host_as_encoded_ipv4`), the outcome must be rejection. URLs that
        // `Url::parse` refuses outright are skipped — they never become a resource.
        let registry = DiscoveryRegistry::new();
        for host in [
            "http://2130706433/x",   // decimal 127.0.0.1
            "http://0x7f000001/x",   // hex 127.0.0.1
            "http://017700000001/x", // octal 127.0.0.1
            "http://127.1/x",        // short form 127.0.0.1
            "http://2852039166/x",   // decimal 169.254.169.254
        ] {
            let Ok(url) = Url::parse(host) else { continue };
            let mut resource = create_test_resource("https://placeholder.example/x", None);
            resource.url = url;
            let result = registry.register(resource).await;
            assert!(
                matches!(result, Err(DiscoveryError::InvalidUrl(_))),
                "encoded-IP host {host} must be rejected, got {result:?}"
            );
        }
    }

    #[derive(Clone, Default)]
    struct CapturedLog(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The registry writes the token the catalog-limit alarm counts once the
    /// catalog holds 80 percent of its limit, and on a refusal at the limit;
    /// the alarm counts that token, and the production task sets the code's
    /// default limit.
    #[tokio::test]
    async fn the_catalog_limit_alarm_counts_what_the_registry_writes() {
        use crate::discovery_config::{CATALOG_NEAR_LIMIT, DEFAULT_MAX_REGISTERED};
        let captured = CapturedLog::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // As in the receipt store's capture: a second dispatcher keeps another
        // test thread from caching `never` for these callsites.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        tracing::callsite::rebuild_interest_cache();

        std::env::set_var("DISCOVERY_MAX_REGISTERED", "5");
        let registry = DiscoveryRegistry::new();
        let counted = || {
            String::from_utf8(captured.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .filter(|l| l.contains(CATALOG_NEAR_LIMIT))
                .count()
        };
        let mut seen = Vec::new();
        for i in 0..6 {
            let url = format!("https://limit{i}.example.com/x");
            let _ = registry.register(create_test_resource(&url, None)).await;
            seen.push(counted());
        }
        std::env::remove_var("DISCOVERY_MAX_REGISTERED");
        // One to three held: under 80 percent of five. Four and five: at or
        // past it. The sixth is refused, and says so.
        assert_eq!(seen, vec![0, 0, 0, 1, 2, 3]);

        let flat = |file: &str| -> String { file.split_whitespace().collect() };
        let alerts = flat(include_str!(
            "../terraform/environments/production/alerts-bazaar-catalog.tf"
        ));
        // The .tf writes the tab as `\t` inside the quoted phrase.
        let pattern = format!(
            "pattern=\"\\\"{}\\\"\"",
            CATALOG_NEAR_LIMIT.replace('\t', "\\t")
        );
        assert!(
            alerts.contains(&pattern),
            "the catalog-limit alarm must count {CATALOG_NEAR_LIMIT:?}: {pattern}"
        );
        let main = flat(include_str!("../terraform/environments/production/main.tf"));
        assert!(
            main.contains(&format!(
                "name=\"DISCOVERY_MAX_REGISTERED\"value=\"{DEFAULT_MAX_REGISTERED}\""
            )),
            "the production task must set DISCOVERY_MAX_REGISTERED to {DEFAULT_MAX_REGISTERED}"
        );
    }

    /// At the limit a new URL is refused and nothing held is touched; a URL
    /// already held still takes the re-registration path (`AlreadyExists`),
    /// and a catalog below the limit takes new URLs again.
    #[tokio::test]
    async fn a_full_catalog_refuses_new_urls_and_keeps_every_held_one() {
        std::env::set_var("DISCOVERY_MAX_REGISTERED", "2");
        let registry = DiscoveryRegistry::new();
        let a = create_test_resource("https://a.example.com/x", None);
        let b = create_test_resource("https://b.example.com/x", None);
        let c = create_test_resource("https://c.example.com/x", None);
        let first = registry.register(a.clone()).await;
        let second = registry.register(b).await;
        let full = registry.register(c.clone()).await;
        let held = registry.register(a).await;
        registry
            .unregister("https://b.example.com/x")
            .await
            .unwrap();
        let room = registry.register(c).await;
        std::env::remove_var("DISCOVERY_MAX_REGISTERED");

        assert!(first.is_ok() && second.is_ok());
        assert!(
            matches!(full, Err(DiscoveryError::CatalogFull { limit: 2 })),
            "{full:?}"
        );
        assert!(
            matches!(held, Err(DiscoveryError::AlreadyExists(_))),
            "{held:?}"
        );
        assert!(room.is_ok(), "{room:?}");
        assert_eq!(registry.count().await, 2);
    }

    /// A settlement brings no new listing into a full catalog: the limit holds
    /// for every way in, and the line the alarm counts says why.
    #[tokio::test]
    async fn a_full_catalog_takes_no_listing_from_a_settlement() {
        std::env::set_var("DISCOVERY_MAX_REGISTERED", "1");
        let registry = DiscoveryRegistry::new();
        let held = registry
            .register(create_test_resource("https://held.example.com/x", None))
            .await;
        let settled = registry
            .track_settlement(create_test_resource("https://paid.example.com/x", None))
            .await;
        let again = registry
            .track_settlement(create_test_resource("https://held.example.com/x", None))
            .await;
        std::env::remove_var("DISCOVERY_MAX_REGISTERED");

        assert!(held.is_ok());
        assert!(matches!(settled, Ok(false)), "{settled:?}");
        assert!(
            matches!(again, Ok(false)),
            "a held listing still counts its settlements"
        );
        assert_eq!(registry.count().await, 1);
        assert!(registry.get("https://paid.example.com/x").await.is_none());
    }

    /// An IPv6 literal is checked as an address (`url.host()`, not
    /// `host_str()`, whose brackets never parsed), and a name that spells a
    /// metadata or private address is refused like the address itself. A name
    /// that spells a public address is a listing like any other.
    #[tokio::test]
    async fn register_refuses_ipv6_literals_and_spelled_private_targets() {
        let registry = DiscoveryRegistry::new();
        for raw in [
            "http://[::1]/x",
            "http://[::ffff:a9fe:9]/x",
            "http://[::ffff:10.11.12.13]/x",
            "http://app.169.254.0.9.nip.io/x",
            "http://x-169-254-0-9.nip.io/x",
            "http://x-0a0b0c0d.nip.io/x",
            "http://01020304.0a0b0c0d.rbndr.us/x",
            "http://192.168.40.50.nip.io:8080/x",
        ] {
            let mut resource = create_test_resource("https://placeholder.example/x", None);
            resource.url = Url::parse(raw).unwrap();
            let result = registry.register(resource).await;
            assert!(
                matches!(result, Err(DiscoveryError::InvalidUrl(_))),
                "{raw} must be refused, got {result:?}"
            );
        }
        // A name that spells a public address is not refused as a target; on a
        // wildcard-DNS service it is not listed either
        // (`register_refuses_tunnel_and_wildcard_dns_hosts`).
        let resource = create_test_resource(
            "https://a1b2c3d4e5f60718-9-9-9-9.tunnel.example.com/v1/board",
            None,
        );
        assert!(registry.register(resource).await.is_ok());
        assert_eq!(registry.count().await, 1);
    }

    /// A tunnelling or wildcard-DNS host is refused before anything is held,
    /// with what it is, and a second try the same way; the catalog stays
    /// empty.
    #[tokio::test]
    async fn register_refuses_tunnel_and_wildcard_dns_hosts() {
        use crate::discovery_security::ListingHostRefusal;
        let registry = DiscoveryRegistry::new();
        for (raw, want) in [
            (
                "https://always-totals-guru-submissions.trycloudflare.com/v1/x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://9bb9eaa09c54ff3b-166-0-198-77.serveousercontent.com/x",
                ListingHostRefusal::Tunnel,
            ),
            ("https://svc.ngrok-free.app/x", ListingHostRefusal::Tunnel),
            (
                "https://api.50-6-21-132.sslip.io/x",
                ListingHostRefusal::WildcardDns,
            ),
            (
                "https://8-8-4-4.sslip.io/v1/time",
                ListingHostRefusal::WildcardDns,
            ),
        ] {
            let result = registry.register(create_test_resource(raw, None)).await;
            match result {
                Err(DiscoveryError::ListingHostRefused { refusal, .. }) => {
                    assert_eq!(refusal, want, "{raw}")
                }
                other => panic!("{raw} must be refused as {want:?}, got {other:?}"),
            }
            let again = registry.register(create_test_resource(raw, None)).await;
            assert!(
                matches!(again, Err(DiscoveryError::ListingHostRefused { .. })),
                "{raw}: a second try is refused the same way, got {again:?}"
            );
        }
        assert_eq!(registry.count().await, 0);
        assert!(registry
            .register(create_test_resource("https://data-bot.my.id/x", None))
            .await
            .is_ok());
        assert_eq!(registry.count().await, 1);
    }

    /// A discoverable settlement is one more way in: its new listing passes
    /// what `register` checks. A tunnelling host, a wildcard-DNS host or a
    /// private target settles but is not listed; a public host is.
    #[tokio::test]
    async fn a_settlement_lists_nothing_registration_would_refuse() {
        let registry = DiscoveryRegistry::new();
        for raw in [
            "https://binding-blades-march-yamaha.trycloudflare.com/x",
            "https://api.50-6-21-132.sslip.io/x",
            "http://169.254.169.254/latest/meta-data/",
            "http://app.10.0.0.7.nip.io/x",
        ] {
            let mut settled = create_test_resource(raw, None);
            settled.source = DiscoverySource::Settlement;
            assert!(
                !registry.track_settlement(settled).await.unwrap(),
                "{raw} must not be listed"
            );
        }
        assert_eq!(registry.count().await, 0);
        let mut settled = create_test_resource("https://paid.example.com/x", None);
        settled.source = DiscoverySource::Settlement;
        assert!(registry.track_settlement(settled).await.unwrap());
        assert_eq!(registry.count().await, 1);
    }

    /// A tunnel URL the catalog already holds (taken before the rule) is
    /// refused as a host, not answered `AlreadyExists`: its re-registration
    /// never reaches the re-registration flow. The held listing stays.
    #[tokio::test]
    async fn a_held_tunnel_url_is_refused_not_reregistered() {
        use crate::discovery_security::ListingHostRefusal;
        let registry = DiscoveryRegistry::new();
        for (raw, want) in [
            (
                "https://armor-cash-wal-absence.trycloudflare.com/v1/x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://api.50-6-21-132.sslip.io/x",
                ListingHostRefusal::WildcardDns,
            ),
        ] {
            registry
                .hold_unchecked(create_test_resource(raw, None))
                .await;
            match registry.register(create_test_resource(raw, None)).await {
                Err(DiscoveryError::ListingHostRefused { refusal, .. }) => {
                    assert_eq!(refusal, want, "{raw}")
                }
                other => panic!("{raw}: a held URL must be refused as {want:?}, got {other:?}"),
            }
            assert!(
                registry.get(raw).await.is_some(),
                "{raw}: the held listing stays"
            );
        }
        assert_eq!(registry.count().await, 2);
    }

    /// A tunnel listing the catalog already holds still counts the settlements
    /// it takes: the rule judges a NEW listing only.
    #[tokio::test]
    async fn a_held_tunnel_listing_still_counts_its_settlements() {
        let registry = DiscoveryRegistry::new();
        let url = "https://binding-blades-march-yamaha.trycloudflare.com/x";
        registry
            .hold_unchecked(create_test_resource(url, None))
            .await;
        let before = registry
            .get(url)
            .await
            .unwrap()
            .settlement_count
            .unwrap_or(0);
        for _ in 0..2 {
            let mut settled = create_test_resource(url, None);
            settled.source = DiscoverySource::Settlement;
            assert!(
                !registry.track_settlement(settled).await.unwrap(),
                "nothing new is listed"
            );
        }
        let after = registry
            .get(url)
            .await
            .unwrap()
            .settlement_count
            .unwrap_or(0);
        assert_eq!(after, before + 2, "both settlements are counted");
        assert_eq!(registry.count().await, 1);
    }

    /// Runs `body` with the two listing limits set, and clears them after.
    async fn with_listing_limits<F, Fut>(per_host: &str, per_pay_to: &str, body: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        std::env::set_var("DISCOVERY_MAX_REGISTERED_PER_HOST", per_host);
        std::env::set_var("DISCOVERY_MAX_REGISTERED_PER_PAYTO", per_pay_to);
        body().await;
        std::env::remove_var("DISCOVERY_MAX_REGISTERED_PER_HOST");
        std::env::remove_var("DISCOVERY_MAX_REGISTERED_PER_PAYTO");
    }

    /// `test_resource` on another recipient.
    fn paying(url: &str, pay_to: &str) -> DiscoveryResource {
        let mut resource = create_test_resource(url, None);
        resource.accepts[0].pay_to = MixedAddress::Evm(pay_to.parse().unwrap());
        resource
    }

    /// A host at its limit takes no new URL; another host does, and a URL the
    /// host already holds still reaches the re-registration flow.
    #[tokio::test]
    async fn a_host_at_its_listing_limit_takes_no_new_url() {
        with_listing_limits("2", "0", || async {
            let registry = DiscoveryRegistry::new();
            for url in ["https://seller.example/a", "https://SELLER.example./b"] {
                registry
                    .register(create_test_resource(url, None))
                    .await
                    .unwrap();
            }
            for url in ["https://seller.example/c", "https://seller.example:8443/d"] {
                match registry.register(create_test_resource(url, None)).await {
                    Err(DiscoveryError::HostListingLimit { host, limit }) => {
                        assert_eq!((host.as_str(), limit), ("seller.example", 2), "{url}")
                    }
                    other => panic!("{url} must be refused at the host limit, got {other:?}"),
                }
            }
            assert!(
                matches!(
                    registry
                        .register(create_test_resource("https://seller.example/a", None))
                        .await,
                    Err(DiscoveryError::AlreadyExists(_))
                ),
                "a held URL is still re-registered"
            );
            registry
                .register(create_test_resource("https://other.example/a", None))
                .await
                .unwrap();
            assert_eq!(registry.count().await, 3);
        })
        .await;
    }

    /// A recipient at its limit is paid by no new listing, whatever the host;
    /// one EVM address in two spellings is one recipient, and another
    /// recipient is not held to it.
    #[tokio::test]
    async fn a_recipient_at_its_listing_limit_takes_no_new_url() {
        with_listing_limits("0", "2", || async {
            let registry = DiscoveryRegistry::new();
            let mixed = "0xe4dc963c56979E0260fc146b87eE24F18220e545";
            let lower = "0xe4dc963c56979e0260fc146b87ee24f18220e545";
            registry
                .register(paying("https://one.example/x", mixed))
                .await
                .unwrap();
            registry
                .register(paying("https://two.example/x", lower))
                .await
                .unwrap();
            match registry
                .register(paying("https://three.example/x", mixed))
                .await
            {
                Err(DiscoveryError::PayToListingLimit { pay_to, limit }) => {
                    assert_eq!(pay_to.to_ascii_lowercase(), lower);
                    assert_eq!(limit, 2);
                }
                other => panic!("the third listing paying it must be refused, got {other:?}"),
            }
            registry
                .register(paying(
                    "https://three.example/x",
                    "0x1234567890123456789012345678901234567890",
                ))
                .await
                .unwrap();
            assert_eq!(registry.count().await, 3);
        })
        .await;
    }

    /// Held listings count under their host whatever its spelling: one taken
    /// before registration canonicalized its URL (a trailing dot) still counts
    /// toward the limit of the host it names.
    #[tokio::test]
    async fn a_held_listing_counts_under_its_host_whatever_its_spelling() {
        with_listing_limits("2", "0", || async {
            let registry = DiscoveryRegistry::new();
            for url in ["https://busy.example./a", "https://busy.example/b"] {
                registry
                    .hold_unchecked(create_test_resource(url, None))
                    .await;
            }
            assert!(matches!(
                registry
                    .register(create_test_resource("https://busy.example/c", None))
                    .await,
                Err(DiscoveryError::HostListingLimit { limit: 2, .. })
            ));
            assert_eq!(registry.count().await, 2);
        })
        .await;
    }

    /// A host already past the limit keeps every listing, takes no new one
    /// from a registration or a settlement, and its held listings still count
    /// their settlements.
    #[tokio::test]
    async fn a_host_past_the_limit_keeps_what_it_holds() {
        with_listing_limits("2", "0", || async {
            let registry = DiscoveryRegistry::new();
            for path in ["a", "b", "c"] {
                registry
                    .hold_unchecked(create_test_resource(
                        &format!("https://busy.example/{path}"),
                        None,
                    ))
                    .await;
            }
            assert!(matches!(
                registry
                    .register(create_test_resource("https://busy.example/d", None))
                    .await,
                Err(DiscoveryError::HostListingLimit { .. })
            ));
            let mut settled = create_test_resource("https://busy.example/e", None);
            settled.source = DiscoverySource::Settlement;
            assert!(
                !registry.track_settlement(settled).await.unwrap(),
                "not listed"
            );
            let mut held = create_test_resource("https://busy.example/a", None);
            held.source = DiscoverySource::Settlement;
            assert!(!registry.track_settlement(held).await.unwrap());
            assert_eq!(
                registry
                    .get("https://busy.example/a")
                    .await
                    .unwrap()
                    .settlement_count,
                Some(1),
                "a held listing still counts its settlement"
            );
            assert_eq!(registry.count().await, 3, "nothing held is removed");
        })
        .await;
    }

    #[test]
    fn test_host_as_encoded_ipv4() {
        use std::net::Ipv4Addr;
        assert_eq!(
            host_as_encoded_ipv4("2130706433"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            host_as_encoded_ipv4("0x7f000001"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            host_as_encoded_ipv4("017700000001"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            host_as_encoded_ipv4("127.1"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            host_as_encoded_ipv4("2852039166"),
            Some(Ipv4Addr::new(169, 254, 169, 254))
        );
        // ordinary hostnames must not be interpreted as encoded IPs
        assert_eq!(host_as_encoded_ipv4("api.meshrelay.xyz"), None);
        assert_eq!(host_as_encoded_ipv4("example.com"), None);
        assert_eq!(host_as_encoded_ipv4("123.example.com"), None);
    }

    #[test]
    fn test_is_disallowed_target_ip_extended_ranges() {
        use std::net::{IpAddr, Ipv4Addr};
        // 240.0.0.0/4 Class E + broadcast
        assert!(is_disallowed_target_ip(&IpAddr::V4(Ipv4Addr::new(
            240, 0, 0, 1
        ))));
        assert!(is_disallowed_target_ip(&IpAddr::V4(Ipv4Addr::new(
            255, 255, 255, 255
        ))));
        // 6to4 relay anycast
        assert!(is_disallowed_target_ip(&IpAddr::V4(Ipv4Addr::new(
            192, 88, 99, 1
        ))));
        // AWS/GCP metadata still blocked
        assert!(is_disallowed_target_ip(&IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254
        ))));
        // a normal public IP is allowed
        assert!(!is_disallowed_target_ip(&IpAddr::V4(Ipv4Addr::new(
            93, 184, 216, 34
        ))));
    }

    #[tokio::test]
    async fn test_register_duplicate_fails() {
        let registry = DiscoveryRegistry::new();
        let resource = create_test_resource("https://api.example.com/data", None);

        registry.register(resource.clone()).await.unwrap();

        let result = registry.register(resource).await;
        assert!(matches!(result, Err(DiscoveryError::AlreadyExists(_))));
    }

    /// One endpoint, one listing: a registration is keyed and stored by its
    /// URL's canonical spelling (refutation of #122, P2-3).
    #[tokio::test]
    async fn register_keys_a_listing_by_its_canonical_url() {
        let registry = DiscoveryRegistry::new();
        registry
            .register(create_test_resource("https://seller.example/r", None))
            .await
            .unwrap();
        let second = registry
            .register(create_test_resource("https://seller.example./r", None))
            .await;
        assert!(
            matches!(second, Err(DiscoveryError::AlreadyExists(_))),
            "same endpoint, second key: {second:?}"
        );

        let registry = DiscoveryRegistry::new();
        registry
            .register(create_test_resource("https://seller.example./r", None))
            .await
            .unwrap();
        let held: Vec<String> = registry
            .all_urls()
            .await
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(held, vec!["https://seller.example/r".to_string()]);
    }

    /// ...including against a record held under another spelling from before.
    #[tokio::test]
    async fn register_finds_a_listing_held_under_another_spelling() {
        let registry = DiscoveryRegistry::new();
        registry
            .update(create_test_resource("https://seller.example./r", None))
            .await
            .unwrap();
        let second = registry
            .register(create_test_resource("https://seller.example/r", None))
            .await;
        assert!(
            matches!(second, Err(DiscoveryError::AlreadyExists(_))),
            "{second:?}"
        );
    }

    #[tokio::test]
    async fn test_update_upsert() {
        let registry = DiscoveryRegistry::new();
        let resource = create_test_resource("https://api.example.com/data", None);

        // Update non-existent resource (upsert)
        registry.update(resource.clone()).await.unwrap();
        assert_eq!(registry.count().await, 1);

        // Update existing resource
        let mut updated = resource.clone();
        updated.description = "Updated description".to_string();
        registry.update(updated).await.unwrap();

        let retrieved = registry.get("https://api.example.com/data").await.unwrap();
        assert_eq!(retrieved.description, "Updated description");
    }

    #[tokio::test]
    async fn test_unregister() {
        let registry = DiscoveryRegistry::new();
        let resource = create_test_resource("https://api.example.com/data", None);

        registry.register(resource).await.unwrap();
        assert_eq!(registry.count().await, 1);

        registry
            .unregister("https://api.example.com/data")
            .await
            .unwrap();
        assert_eq!(registry.count().await, 0);
    }

    #[tokio::test]
    async fn test_unregister_not_found() {
        let registry = DiscoveryRegistry::new();

        let result = registry.unregister("https://nonexistent.com").await;
        assert!(matches!(result, Err(DiscoveryError::NotFound(_))));
    }

    #[tokio::test]
    async fn test_list_pagination() {
        let registry = DiscoveryRegistry::new();

        // Register 5 resources
        for i in 0..5 {
            let resource = create_test_resource(
                &format!("https://api{}.example.com/data", i),
                Some("finance"),
            );
            registry.register(resource).await.unwrap();
        }
        expose_all(&registry).await;

        // Get first page
        let page1 = registry.list(2, 0, None).await;
        assert_eq!(page1.items.len(), 2);
        assert_eq!(page1.pagination.total, 5);
        assert_eq!(page1.pagination.limit, 2);
        assert_eq!(page1.pagination.offset, 0);

        // Get second page
        let page2 = registry.list(2, 2, None).await;
        assert_eq!(page2.items.len(), 2);
        assert_eq!(page2.pagination.offset, 2);

        // Get last page
        let page3 = registry.list(2, 4, None).await;
        assert_eq!(page3.items.len(), 1);
    }

    #[tokio::test]
    async fn test_filter_by_category() {
        let registry = DiscoveryRegistry::new();

        registry
            .register(create_test_resource(
                "https://api1.example.com",
                Some("finance"),
            ))
            .await
            .unwrap();
        registry
            .register(create_test_resource("https://api2.example.com", Some("ai")))
            .await
            .unwrap();
        registry
            .register(create_test_resource(
                "https://api3.example.com",
                Some("finance"),
            ))
            .await
            .unwrap();

        let filters = Some(DiscoveryFilters {
            category: Some("finance".to_string()),
            ..Default::default()
        });
        expose_all(&registry).await;

        let response = registry.list(10, 0, filters).await;
        assert_eq!(response.pagination.total, 2);
        assert!(response.items.iter().all(|r| r
            .metadata
            .as_ref()
            .unwrap()
            .category
            .as_ref()
            .unwrap()
            == "finance"));
    }

    #[tokio::test]
    async fn test_validation_invalid_url_scheme() {
        let registry = DiscoveryRegistry::new();

        let network = Caip2NetworkId::eip155(8453);
        let accepts = vec![PaymentRequirementsV2 {
            scheme: Scheme::Exact,
            network,
            asset: MixedAddress::Evm(
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
            ),
            amount: TokenAmount::from(1000000u64),
            pay_to: MixedAddress::Evm(
                "0x1234567890123456789012345678901234567890"
                    .parse()
                    .unwrap(),
            ),
            max_timeout_seconds: 300,
            extra: None,
        }
        .into()];

        let resource = DiscoveryResource::new(
            Url::parse("ftp://invalid.com").unwrap(),
            "http".to_string(),
            "Test".to_string(),
            accepts,
        );

        let result = registry.register(resource).await;
        assert!(matches!(result, Err(DiscoveryError::InvalidUrl(_))));
    }

    #[tokio::test]
    async fn test_validation_invalid_resource_type() {
        let registry = DiscoveryRegistry::new();

        let network = Caip2NetworkId::eip155(8453);
        let accepts = vec![PaymentRequirementsV2 {
            scheme: Scheme::Exact,
            network,
            asset: MixedAddress::Evm(
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
            ),
            amount: TokenAmount::from(1000000u64),
            pay_to: MixedAddress::Evm(
                "0x1234567890123456789012345678901234567890"
                    .parse()
                    .unwrap(),
            ),
            max_timeout_seconds: 300,
            extra: None,
        }
        .into()];

        let resource = DiscoveryResource::new(
            Url::parse("https://api.example.com").unwrap(),
            "websocket".to_string(), // Invalid type
            "Test".to_string(),
            accepts,
        );

        let result = registry.register(resource).await;
        assert!(matches!(
            result,
            Err(DiscoveryError::InvalidResourceType(_))
        ));
    }

    #[tokio::test]
    async fn test_validation_no_payment_methods() {
        let registry = DiscoveryRegistry::new();

        let resource = DiscoveryResource::new(
            Url::parse("https://api.example.com").unwrap(),
            "http".to_string(),
            "Test".to_string(),
            vec![], // Empty accepts
        );

        let result = registry.register(resource).await;
        assert!(matches!(result, Err(DiscoveryError::NoPaymentMethods)));
    }

    #[tokio::test]
    async fn test_limit_capped_at_100() {
        let registry = DiscoveryRegistry::new();

        let response = registry.list(500, 0, None).await;
        assert_eq!(response.pagination.limit, 100);
    }

    #[tokio::test]
    async fn test_facilitator_resource_type() {
        let registry = DiscoveryRegistry::new();

        // Facilitator resources can have empty accepts (they process payments, not require them)
        let resource = DiscoveryResource::new(
            Url::parse("https://facilitator.example.com").unwrap(),
            "facilitator".to_string(),
            "Test Facilitator".to_string(),
            vec![], // Empty accepts is OK for facilitators
        );

        let result = registry.register(resource).await;
        assert!(result.is_ok());

        // Verify it was registered. Held, not exposed: a facilitator answers no
        // payment challenge, so nothing verifies it alive.
        let held = registry.get("https://facilitator.example.com/").await;
        assert_eq!(held.unwrap().resource_type, "facilitator");
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
    }

    // ===================================================================
    // A4: the replicas that do not own the jobs follow the one that does
    // ===================================================================
    //
    // Single ownership only pays for itself if the other two replicas stay as
    // fresh as they were when all three aggregated. These cover the half that
    // makes that true, and the two ways it could quietly stop being true: a
    // read that fails, and a local registration that is still in flight.

    /// A store that answers `current_version` and `load_snapshot` on demand,
    /// and can fail either.
    #[derive(Debug, Default)]
    struct FollowedStore {
        state: std::sync::Mutex<FollowedState>,
    }

    #[derive(Debug, Default)]
    struct FollowedState {
        resources: Vec<DiscoveryResource>,
        version: u64,
        fail_head: bool,
        fail_read: bool,
        heads: u32,
        reads: u32,
    }

    impl FollowedStore {
        fn publish(&self, resources: Vec<DiscoveryResource>) {
            let mut state = self.state.lock().unwrap();
            state.resources = resources;
            state.version += 1;
        }

        fn counts(&self) -> (u32, u32) {
            let state = self.state.lock().unwrap();
            (state.heads, state.reads)
        }

        fn fail_head(&self, yes: bool) {
            self.state.lock().unwrap().fail_head = yes;
        }

        fn fail_read(&self, yes: bool) {
            self.state.lock().unwrap().fail_read = yes;
        }
    }

    #[async_trait::async_trait]
    impl DiscoveryStore for Arc<FollowedStore> {
        async fn load_all(&self) -> Result<Vec<DiscoveryResource>, StoreError> {
            Ok(self.load_snapshot().await?.resources)
        }

        async fn load_snapshot(&self) -> Result<Snapshot, StoreError> {
            let mut state = self.state.lock().unwrap();
            state.reads += 1;
            if state.fail_read {
                return Err(StoreError::ReadError("injected read failure".into()));
            }
            Ok(Snapshot {
                resources: state.resources.clone(),
                version: Version::At(state.version.to_string()),
            })
        }

        async fn current_version(&self) -> Result<Version, StoreError> {
            let mut state = self.state.lock().unwrap();
            state.heads += 1;
            if state.fail_head {
                return Err(StoreError::ReadError("injected head failure".into()));
            }
            Ok(Version::At(state.version.to_string()))
        }

        async fn save_snapshot(
            &self,
            resources: &[DiscoveryResource],
            _expected: &Version,
        ) -> Result<Version, StoreError> {
            let mut state = self.state.lock().unwrap();
            state.resources = resources.to_vec();
            state.version += 1;
            Ok(Version::At(state.version.to_string()))
        }

        async fn save(&self, resource: &DiscoveryResource) -> Result<(), StoreError> {
            let mut state = self.state.lock().unwrap();
            state.resources.push(resource.clone());
            state.version += 1;
            Ok(())
        }

        async fn delete(&self, url: &str) -> Result<(), StoreError> {
            let mut state = self.state.lock().unwrap();
            state.resources.retain(|r| r.url.to_string() != url);
            state.version += 1;
            Ok(())
        }

        async fn health_check(&self) -> Result<(), StoreError> {
            Ok(())
        }

        fn store_type(&self) -> &'static str {
            "followed"
        }
    }

    /// The freshness half of A4: a replica that does not aggregate still sees
    /// what the owner published, and sees it on the refresh cadence rather than
    /// at its own next restart.
    #[tokio::test]
    async fn a_follower_picks_up_what_the_owner_published() {
        let store = Arc::new(FollowedStore::default());
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);

        let follower = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();
        assert_eq!(follower.count().await, 1);

        // The owner runs a cycle and publishes two more.
        store.publish(vec![
            create_test_resource("https://a.example.com/x", None),
            create_test_resource("https://b.example.com/x", None),
            create_test_resource("https://c.example.com/x", None),
        ]);

        assert_eq!(follower.refresh_from_store().await.unwrap(), Some(3));
        assert_eq!(follower.count().await, 3);

        // ...and a delete propagates too, which a merge-based follower would
        // have missed: the owner's snapshot is authoritative about removals.
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);
        assert_eq!(follower.refresh_from_store().await.unwrap(), Some(1));
        assert_eq!(follower.count().await, 1);
    }

    /// The cheap question is asked every time; the expensive one only when the
    /// answer changed. Without this the follower would pull a 15 MB object
    /// every minute on every replica, which is worse than the duplicated work
    /// it replaced.
    #[tokio::test]
    async fn an_unchanged_catalog_is_not_re_read() {
        let store = Arc::new(FollowedStore::default());
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);

        let follower = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();
        let (_, reads_after_boot) = store.counts();

        for _ in 0..5 {
            assert_eq!(follower.refresh_from_store().await.unwrap(), None);
        }

        let (heads, reads) = store.counts();
        assert_eq!(heads, 5, "every refresh asks the cheap question");
        assert_eq!(
            reads, reads_after_boot,
            "an unchanged catalog must not be downloaded again"
        );
    }

    /// A read that failed says nothing about the catalog. The same rule as A3,
    /// on the other side of it: a failed refresh must leave the copy this task
    /// already serves, not empty it.
    #[tokio::test]
    async fn a_failed_refresh_keeps_the_catalog_it_already_has() {
        let store = Arc::new(FollowedStore::default());
        store.publish(vec![
            create_test_resource("https://a.example.com/x", None),
            create_test_resource("https://b.example.com/x", None),
        ]);

        let follower = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();
        assert_eq!(follower.count().await, 2);

        store.fail_head(true);
        assert!(follower.refresh_from_store().await.is_err());
        assert_eq!(
            follower.count().await,
            2,
            "a failed HEAD emptied the catalog"
        );

        store.fail_head(false);
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);
        store.fail_read(true);
        assert!(follower.refresh_from_store().await.is_err());
        assert_eq!(
            follower.count().await,
            2,
            "a failed GET emptied the catalog"
        );

        // ...and it recovers on the next attempt, without a restart.
        store.fail_read(false);
        assert_eq!(follower.refresh_from_store().await.unwrap(), Some(1));
    }

    /// A registration this task accepted must not disappear because a refresh
    /// landed between the 200 and the write reaching the store. The queue is
    /// drained off the caller's path, so "something is queued" means "not now".
    #[tokio::test]
    async fn a_refresh_never_drops_a_registration_still_in_flight() {
        let store = Arc::new(FollowedStore::default());
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);

        let registry = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();

        // Queue a write without letting the drain run, which is exactly the
        // window between `register` mutating the cache and its store write
        // landing.
        registry
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://just-registered.example.com/x",
                None,
            ))));

        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);
        assert_eq!(
            registry.refresh_from_store().await.unwrap(),
            None,
            "a refresh must stand down while a local write is still in flight"
        );

        // Once the queue drains, refreshing is safe again.
        registry.writes.drain(&registry.store).await;
        assert!(registry.refresh_from_store().await.unwrap().is_some());
    }

    /// The 2.21.2 cap applies to a refresh, not only to a boot load.
    ///
    /// A follower re-reads the whole object every time the owner publishes. If
    /// that path did not trim, a task would re-inhale an oversized catalog on
    /// every refresh — the exact memory the cap exists to bound, reached by the
    /// one code path that runs every minute instead of once per restart. The
    /// oversized object is not hypothetical: it is what is in S3 right now,
    /// written before the cap existed.
    #[tokio::test]
    async fn a_refresh_trims_an_oversized_catalog_the_same_way_a_boot_load_does() {
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "3");

        let store = Arc::new(FollowedStore::default());
        store.publish(vec![create_test_resource(
            "https://seed.example.com/x",
            None,
        )]);
        let follower = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();

        // The owner publishes more than this task may hold. Aggregated copies,
        // which is what `enforce_capacity` is allowed to evict.
        let mut oversized = Vec::new();
        for i in 0..10 {
            let mut r = create_test_resource(&format!("https://big{i}.example.com/x"), None);
            r.source = DiscoverySource::Aggregated;
            r.last_updated = 1_000 + i as u64;
            oversized.push(r);
        }
        store.publish(oversized);

        let held = follower
            .refresh_from_store()
            .await
            .unwrap()
            .expect("the catalog moved");
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");

        assert_eq!(
            held, 3,
            "a refresh loaded {held} records against a cap of 3"
        );
        assert_eq!(follower.count().await, 3);
    }

    /// A task that TAKES the role over must not publish a snapshot computed
    /// from the catalog it had at boot: that would undo everything the previous
    /// owner did. The conditional write refuses it, and the refresher is what
    /// makes the next attempt succeed.
    #[tokio::test]
    async fn a_new_owner_publishes_from_the_catalog_it_refreshed_to() {
        let store = Arc::new(FollowedStore::default());
        store.publish(vec![create_test_resource("https://a.example.com/x", None)]);

        let successor = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();

        // The previous owner ran several cycles while this task only served
        // reads.
        for host in ["b", "c", "d"] {
            store.publish(vec![
                create_test_resource("https://a.example.com/x", None),
                create_test_resource(&format!("https://{host}.example.com/x"), None),
            ]);
        }

        // It takes the role over; the refresher has kept it current.
        assert!(successor.refresh_from_store().await.unwrap().is_some());
        assert_eq!(successor.count().await, 2);

        let (added, _, _) = successor
            .bulk_import(
                vec![create_test_resource("https://new.example.com/x", None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(added, 1);
        // Everything the previous owner published is still there.
        assert_eq!(successor.count().await, 3);
    }

    // ===================================================================
    // X402-BAZAAR-REPLICAS: two replicas, one catalog
    // ===================================================================
    //
    // 2026-10-07 (22:57Z and 23:02Z): a `POST /discovery/register` that had
    // answered 201 was gone from both replicas. Two registries over ONE
    // `MemoryStore` are the two ECS tasks over one S3 object -- the same
    // versions, the same conditional writes -- so the owner's snapshot meets
    // the other replica's write exactly as it did in production.

    /// Two replicas over one store that already holds `seed`: (store, owner,
    /// other). Which one owns the jobs is only which one runs the cycle.
    async fn two_replicas(
        seed: &[&str],
    ) -> (
        crate::discovery_store::MemoryStore,
        DiscoveryRegistry,
        DiscoveryRegistry,
    ) {
        let store = crate::discovery_store::MemoryStore::new();
        for url in seed {
            store.save(&create_test_resource(url, None)).await.unwrap();
        }
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let other = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        (store, owner, other)
    }

    /// The catalog as the store holds it, sorted.
    async fn stored(store: &crate::discovery_store::MemoryStore) -> Vec<String> {
        let mut urls: Vec<String> = store
            .load_all()
            .await
            .unwrap()
            .iter()
            .map(|r| r.url.to_string())
            .collect();
        urls.sort();
        urls
    }

    /// The 2026-10-07 loss, reproduced. The alta lands on the replica that does
    /// not own the jobs while the owner is fetching, and the owner then
    /// publishes the catalog it read before the alta.
    #[tokio::test]
    async fn an_alta_on_the_other_replica_survives_the_owners_snapshot() {
        let alta = "https://alta.example.com/x";
        let feed = "https://feed.example.com/x";
        let (store, owner, other) = two_replicas(&["https://seed.example.com/x"]).await;

        // The owner's cycle adopts the published catalog, then spends minutes
        // fetching the feeds.
        assert_eq!(owner.refresh_from_store().await.unwrap(), None);

        // Meanwhile `POST /discovery/register` reaches the other replica: 201,
        // and its write reaches the store.
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        assert!(stored(&store).await.contains(&alta.to_string()));

        // The owner imports what it fetched and publishes it.
        let (added, _, _) = owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(added, 1);

        let held = stored(&store).await;
        assert!(
            held.contains(&alta.to_string()),
            "the owner's snapshot published over the alta: {held:?}"
        );
        assert!(
            held.contains(&feed.to_string()),
            "the owner's own import was not published: {held:?}"
        );

        // The other replica follows the snapshot and keeps listing the alta...
        assert!(other.refresh_from_store().await.unwrap().is_some());
        assert!(
            other.get(alta).await.is_some(),
            "the replica that answered 201 dropped the alta following the owner"
        );
        // ...and the owner, which adopted it in order to publish, lists it too.
        assert!(owner.get(alta).await.is_some());
    }

    /// The same race with a delete: an admin `DELETE /discovery/resources` that
    /// lands on the other replica must not come back with the owner's snapshot.
    #[tokio::test]
    async fn a_delete_on_the_other_replica_is_not_undone_by_the_owners_snapshot() {
        let template = "https://template.example.com/x";
        let feed = "https://feed.example.com/x";
        let (store, owner, other) = two_replicas(&["https://seed.example.com/x", template]).await;
        assert_eq!(owner.refresh_from_store().await.unwrap(), None);

        other.unregister(template).await.unwrap();
        other.writes.drain(&other.store).await;
        assert!(!stored(&store).await.contains(&template.to_string()));

        owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        let held = stored(&store).await;
        assert!(
            !held.contains(&template.to_string()),
            "the owner's snapshot brought the deleted resource back: {held:?}"
        );
        assert!(held.contains(&feed.to_string()), "{held:?}");
        assert!(other.refresh_from_store().await.unwrap().is_some());
        assert!(other.get(template).await.is_none());
        assert!(owner.get(template).await.is_none());
    }

    /// The retention GC publishes a snapshot too, right after the import. An
    /// alta that lands before it must survive it.
    #[tokio::test]
    async fn an_alta_on_the_other_replica_survives_the_retention_snapshot() {
        let alta = "https://alta.example.com/x";
        let junk = "http://127.0.0.1/x"; // R2 private-ip: the GC removes it
        let (store, owner, other) = two_replicas(&["https://seed.example.com/x", junk]).await;

        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;

        assert_eq!(owner.apply_retention().await, 1);

        let held = stored(&store).await;
        assert!(
            held.contains(&alta.to_string()),
            "the retention snapshot published over the alta: {held:?}"
        );
        assert!(
            !held.contains(&junk.to_string()),
            "the GC did not publish its removal: {held:?}"
        );
    }

    /// After a publish the owner's cache IS what it published: the next
    /// snapshot (the retention GC's, seconds later) goes out in one attempt, and
    /// a refresh does not download the task's own object again. And a pass that
    /// changed nothing publishes nothing.
    #[tokio::test]
    async fn the_owner_does_not_read_back_the_snapshot_it_just_published() {
        let feed = "https://feed.example.com/x";
        let (store, owner, _other) = two_replicas(&["https://seed.example.com/x"]).await;
        owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!(
            owner.refresh_from_store().await.unwrap(),
            None,
            "the owner re-read the catalog it had just published"
        );

        let published = store.current_version().await.unwrap();
        let (added, updated, _) = owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        assert_eq!((added, updated), (0, 0));
        assert_eq!(owner.apply_retention().await, 0);
        assert_eq!(
            store.current_version().await.unwrap(),
            published,
            "an import and a GC that changed nothing published anyway"
        );
    }

    /// The owner's own registration can still be queued when its snapshot is
    /// refused. A refresh stands down while a write is queued, so adopting has
    /// to flush the queue first -- or the import is never published.
    #[tokio::test]
    async fn an_owner_with_its_own_write_queued_still_adopts_and_publishes() {
        let alta = "https://alta.example.com/x";
        let mine = "https://mine.example.com/x";
        let feed = "https://feed.example.com/x";
        let (store, owner, other) = two_replicas(&["https://seed.example.com/x"]).await;

        // A registration on the owner, between `register` mutating the cache
        // and its write reaching the store...
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(mine, None))));
        // ...and one on the other replica, which has reached it.
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;

        owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        let held = stored(&store).await;
        for url in [alta, mine, feed] {
            assert!(
                held.contains(&url.to_string()),
                "{url} is missing: {held:?}"
            );
        }
    }

    /// A store where another replica's alta always lands just before the
    /// snapshot does.
    #[derive(Debug, Clone)]
    struct AlwaysOvertaken {
        inner: crate::discovery_store::MemoryStore,
        refused: Arc<AtomicU64>,
    }

    #[async_trait::async_trait]
    impl DiscoveryStore for AlwaysOvertaken {
        async fn load_all(&self) -> Result<Vec<DiscoveryResource>, StoreError> {
            self.inner.load_all().await
        }

        async fn load_snapshot(&self) -> Result<Snapshot, StoreError> {
            self.inner.load_snapshot().await
        }

        async fn current_version(&self) -> Result<Version, StoreError> {
            self.inner.current_version().await
        }

        async fn save_snapshot(
            &self,
            resources: &[DiscoveryResource],
            expected: &Version,
        ) -> Result<Version, StoreError> {
            let n = self.refused.fetch_add(1, Ordering::SeqCst);
            self.inner
                .save(&create_test_resource(
                    &format!("https://alta-{n}.example.com/x"),
                    None,
                ))
                .await?;
            self.inner.save_snapshot(resources, expected).await
        }

        async fn save(&self, resource: &DiscoveryResource) -> Result<(), StoreError> {
            self.inner.save(resource).await
        }

        async fn delete(&self, url: &str) -> Result<(), StoreError> {
            self.inner.delete(url).await
        }

        async fn health_check(&self) -> Result<(), StoreError> {
            Ok(())
        }

        fn store_type(&self) -> &'static str {
            "always-overtaken"
        }
    }

    /// Bounded: a catalog that keeps moving costs [`MAX_PUBLISH_ATTEMPTS`]
    /// attempts, never a loop, and nothing that landed is overwritten.
    #[tokio::test]
    async fn a_catalog_that_keeps_moving_is_never_overwritten_and_never_spins() {
        let feed = "https://feed.example.com/x";
        let inner = crate::discovery_store::MemoryStore::new();
        inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let store = AlwaysOvertaken {
            inner: inner.clone(),
            refused: Arc::new(AtomicU64::new(0)),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            owner.import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            ),
        )
        .await
        .expect("a catalog that keeps moving held the cycle for good")
        .unwrap();

        assert!(outcome.unpublished, "giving up is said, not only logged");
        assert_eq!(
            store.refused.load(Ordering::SeqCst),
            u64::from(MAX_PUBLISH_ATTEMPTS)
        );
        let held = stored(&inner).await;
        assert!(
            !held.contains(&feed.to_string()),
            "a refused snapshot was published: {held:?}"
        );
        for n in 0..u64::from(MAX_PUBLISH_ATTEMPTS) {
            let alta = format!("https://alta-{n}.example.com/x");
            assert!(held.contains(&alta), "{alta} was overwritten: {held:?}");
        }
    }

    /// The same bound on the retention GC's snapshot.
    #[tokio::test]
    async fn a_retention_snapshot_that_keeps_being_overtaken_gives_up() {
        let junk = "http://127.0.0.1/x";
        let inner = crate::discovery_store::MemoryStore::new();
        for url in ["https://seed.example.com/x", junk] {
            inner.save(&create_test_resource(url, None)).await.unwrap();
        }
        let store = AlwaysOvertaken {
            inner: inner.clone(),
            refused: Arc::new(AtomicU64::new(0)),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(30), owner.apply_retention())
            .await
            .expect("a catalog that keeps moving held the GC for good");

        assert_eq!(
            store.refused.load(Ordering::SeqCst),
            u64::from(MAX_PUBLISH_ATTEMPTS)
        );
        let held = stored(&inner).await;
        for n in 0..u64::from(MAX_PUBLISH_ATTEMPTS) {
            let alta = format!("https://alta-{n}.example.com/x");
            assert!(held.contains(&alta), "{alta} was overwritten: {held:?}");
        }
    }

    /// A store that refuses the next `refusals` snapshots WITHOUT the object
    /// moving -- S3's `ConditionalRequestConflict`, a concurrent conditional
    /// write that lost too.
    #[derive(Debug, Clone)]
    struct RefusedInPlace {
        inner: crate::discovery_store::MemoryStore,
        refusals: Arc<AtomicU64>,
    }

    #[async_trait::async_trait]
    impl DiscoveryStore for RefusedInPlace {
        async fn load_all(&self) -> Result<Vec<DiscoveryResource>, StoreError> {
            self.inner.load_all().await
        }

        async fn load_snapshot(&self) -> Result<Snapshot, StoreError> {
            self.inner.load_snapshot().await
        }

        async fn current_version(&self) -> Result<Version, StoreError> {
            self.inner.current_version().await
        }

        async fn save_snapshot(
            &self,
            resources: &[DiscoveryResource],
            expected: &Version,
        ) -> Result<Version, StoreError> {
            if self.refusals.load(Ordering::SeqCst) > 0 {
                self.refusals.fetch_sub(1, Ordering::SeqCst);
                return Err(StoreError::VersionConflict(
                    "ConditionalRequestConflict".into(),
                ));
            }
            self.inner.save_snapshot(resources, expected).await
        }

        async fn save(&self, resource: &DiscoveryResource) -> Result<(), StoreError> {
            self.inner.save(resource).await
        }

        async fn delete(&self, url: &str) -> Result<(), StoreError> {
            self.inner.delete(url).await
        }

        async fn health_check(&self) -> Result<(), StoreError> {
            Ok(())
        }

        fn store_type(&self) -> &'static str {
            "refused-in-place"
        }
    }

    /// A refusal that left the object where it was gives the adoption nothing
    /// to read: the cache still holds the import, and importing again on top of
    /// it would find nothing to change and publish nothing. It is published as
    /// it is instead.
    #[tokio::test]
    async fn an_import_refused_without_the_catalog_moving_is_published_on_the_retry() {
        let feed = "https://feed.example.com/x";
        let inner = crate::discovery_store::MemoryStore::new();
        inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let store = RefusedInPlace {
            inner: inner.clone(),
            refusals: Arc::new(AtomicU64::new(1)),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();

        let (added, _, _) = owner
            .bulk_import(
                vec![create_test_resource(feed, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();

        assert_eq!(store.refusals.load(Ordering::SeqCst), 0, "never refused");
        assert_eq!(
            added, 1,
            "the counts are the import's, not an empty re-run's"
        );
        let held = stored(&inner).await;
        assert!(
            held.contains(&feed.to_string()),
            "the import was never published: {held:?}"
        );
    }

    /// The same for the retention GC: the cache already lacks what it removed.
    #[tokio::test]
    async fn a_retention_refused_without_the_catalog_moving_is_published_on_the_retry() {
        let junk = "http://127.0.0.1/x";
        let inner = crate::discovery_store::MemoryStore::new();
        for url in ["https://seed.example.com/x", junk] {
            inner.save(&create_test_resource(url, None)).await.unwrap();
        }
        let store = RefusedInPlace {
            inner: inner.clone(),
            refusals: Arc::new(AtomicU64::new(1)),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();

        assert_eq!(owner.apply_retention().await, 1);
        assert_eq!(store.refusals.load(Ordering::SeqCst), 0, "never refused");
        let held = stored(&inner).await;
        assert!(
            !held.contains(&junk.to_string()),
            "the removal was never published: {held:?}"
        );
    }

    /// One pause point in a store call: the call signals `reached` and waits
    /// for `release`.
    #[derive(Debug)]
    struct Pause {
        reached: tokio::sync::oneshot::Sender<()>,
        release: tokio::sync::oneshot::Receiver<()>,
    }

    /// A store whose next catalog read and next successful snapshot can each be
    /// held mid-flight, to put a slow refresh exactly where it lands in the
    /// wild.
    #[derive(Debug, Clone, Default)]
    struct Paused {
        inner: crate::discovery_store::MemoryStore,
        read: Arc<std::sync::Mutex<Option<Pause>>>,
        write: Arc<std::sync::Mutex<Option<Pause>>>,
    }

    impl Paused {
        /// Arm one pause; returns (reached, release).
        fn arm(
            slot: &std::sync::Mutex<Option<Pause>>,
        ) -> (
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            *slot.lock().unwrap() = Some(Pause {
                reached: reached_tx,
                release: release_rx,
            });
            (reached_rx, release_tx)
        }

        async fn hold(slot: &std::sync::Mutex<Option<Pause>>) {
            let pause = slot.lock().unwrap().take();
            if let Some(pause) = pause {
                let _ = pause.reached.send(());
                let _ = pause.release.await;
            }
        }
    }

    #[async_trait::async_trait]
    impl DiscoveryStore for Paused {
        async fn load_all(&self) -> Result<Vec<DiscoveryResource>, StoreError> {
            Ok(self.load_snapshot().await?.resources)
        }

        async fn load_snapshot(&self) -> Result<Snapshot, StoreError> {
            let snapshot = self.inner.load_snapshot().await?;
            Self::hold(&self.read).await;
            Ok(snapshot)
        }

        async fn current_version(&self) -> Result<Version, StoreError> {
            self.inner.current_version().await
        }

        async fn save_snapshot(
            &self,
            resources: &[DiscoveryResource],
            expected: &Version,
        ) -> Result<Version, StoreError> {
            let version = self.inner.save_snapshot(resources, expected).await?;
            Self::hold(&self.write).await;
            Ok(version)
        }

        async fn save(&self, resource: &DiscoveryResource) -> Result<(), StoreError> {
            self.inner.save(resource).await
        }

        async fn delete(&self, url: &str) -> Result<(), StoreError> {
            self.inner.delete(url).await
        }

        async fn health_check(&self) -> Result<(), StoreError> {
            Ok(())
        }

        fn store_type(&self) -> &'static str {
            "paused"
        }
    }

    /// One whole copy of the catalog in flight per process: while a
    /// read-modify-write holds the copy it read, a refresh that wants to read
    /// the catalog waits for it, and reads as soon as it is done.
    #[tokio::test]
    async fn a_refresh_waits_for_a_read_modify_write_holding_its_copy() {
        let writing = Paused::default();
        let (reached, release) = Paused::arm(&writing.read);
        let rmw = {
            let writing = writing.clone();
            tokio::spawn(async move {
                crate::discovery_store::read_modify_write(&writing, "save", |catalog| {
                    catalog.push(create_test_resource("https://held.example.com/x", None));
                })
                .await
            })
        };
        within("the read-modify-write reaching its read", reached)
            .await
            .unwrap();

        let followed = Arc::new(FollowedStore::default());
        let follower = DiscoveryRegistry::with_store(Arc::clone(&followed))
            .await
            .unwrap();
        followed.publish(vec![create_test_resource("https://a.example.com/x", None)]);
        let refresh = {
            let follower = follower.clone();
            tokio::spawn(async move { follower.refresh_from_store().await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(
            followed.counts().1,
            1,
            "the refresh read the catalog while another copy was in flight"
        );

        release.send(()).unwrap();
        within("the read-modify-write", rmw).await.unwrap().unwrap();
        assert_eq!(
            within("the refresh", refresh).await.unwrap().unwrap(),
            Some(1)
        );
        assert_eq!(followed.counts().1, 2);
    }

    /// `fut`, for at most 30 s: a pause a broken build never reaches fails the
    /// test instead of hanging it.
    async fn within<T>(what: &str, fut: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(30), fut)
            .await
            .unwrap_or_else(|_| panic!("{what} never happened"))
    }

    /// A write of the owner's own queued while it reads the published catalog
    /// makes that refresh stand down. It is applied and the catalog read again,
    /// so the import is computed on top and published: two such writes used to
    /// spend two of its three attempts on snapshots bound to be refused
    /// (refutation of #122, P2-4).
    #[tokio::test]
    async fn writes_of_the_owners_own_while_it_adopts_do_not_keep_the_import_out() {
        let alta = "https://alta.example.com/x";
        let feed = "https://feed.example.com/x";
        let store = Paused::default();
        store
            .inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let other = DiscoveryRegistry::with_store(store.inner.clone())
            .await
            .unwrap();
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let (reached1, release1) = Paused::arm(&store.read);
        let cycle = {
            let owner = owner.clone();
            tokio::spawn(async move {
                owner
                    .import(
                        vec![create_test_resource(feed, None)],
                        ImportPolicy::Filtered,
                    )
                    .await
            })
        };
        within("adoption GET 1", reached1).await.unwrap();
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://mine-1.example.com/x",
                None,
            ))));
        let (reached2, release2) = Paused::arm(&store.read);
        release1.send(()).unwrap();
        within("adoption GET 2", reached2).await.unwrap();
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://mine-2.example.com/x",
                None,
            ))));
        release2.send(()).unwrap();
        let outcome = within("the cycle", cycle).await.unwrap().unwrap();
        assert!(!outcome.unpublished);
        let held = stored(&store.inner).await;
        for url in [
            alta,
            feed,
            "https://mine-1.example.com/x",
            "https://mine-2.example.com/x",
        ] {
            assert!(held.contains(&url.to_string()), "{url} missing: {held:?}");
        }
    }

    /// One such write: the same, with the alta, the owner's write and the
    /// import all in the published catalog.
    #[tokio::test]
    async fn a_refresh_standing_down_mid_adoption_still_publishes_on_the_caches_version() {
        let (alta, mine, feed) = (
            "https://alta.example.com/x",
            "https://mine.example.com/x",
            "https://feed.example.com/x",
        );
        let store = Paused::default();
        store
            .inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let other = DiscoveryRegistry::with_store(store.inner.clone())
            .await
            .unwrap();
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let (reached, release) = Paused::arm(&store.read);
        let cycle = {
            let owner = owner.clone();
            tokio::spawn(async move {
                owner
                    .bulk_import(
                        vec![create_test_resource(feed, None)],
                        ImportPolicy::Filtered,
                    )
                    .await
            })
        };
        within("the adoption's GET", reached).await.unwrap();
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(mine, None))));
        release.send(()).unwrap();
        within("the cycle", cycle).await.unwrap().unwrap();
        let held = stored(&store.inner).await;
        for url in [alta, mine, feed] {
            assert!(held.contains(&url.to_string()), "{url} missing: {held:?}");
        }
    }

    /// A store where every write queues another write of the same task.
    #[derive(Debug, Clone)]
    struct EverBusy {
        inner: crate::discovery_store::MemoryStore,
        queue: Arc<std::sync::Mutex<Option<Arc<WriteQueue>>>>,
        written: Arc<AtomicU64>,
        refused: Arc<AtomicU64>,
    }

    #[async_trait::async_trait]
    impl DiscoveryStore for EverBusy {
        async fn load_all(&self) -> Result<Vec<DiscoveryResource>, StoreError> {
            self.inner.load_all().await
        }

        async fn load_snapshot(&self) -> Result<Snapshot, StoreError> {
            self.inner.load_snapshot().await
        }

        async fn current_version(&self) -> Result<Version, StoreError> {
            self.inner.current_version().await
        }

        async fn save_snapshot(
            &self,
            resources: &[DiscoveryResource],
            expected: &Version,
        ) -> Result<Version, StoreError> {
            let saved = self.inner.save_snapshot(resources, expected).await;
            if matches!(saved, Err(StoreError::VersionConflict(_))) {
                self.refused.fetch_add(1, Ordering::SeqCst);
            }
            saved
        }

        async fn save(&self, resource: &DiscoveryResource) -> Result<(), StoreError> {
            self.inner.save(resource).await?;
            let n = self.written.fetch_add(1, Ordering::SeqCst);
            if let Some(queue) = self.queue.lock().unwrap().as_ref() {
                queue.push(StoreOp::Save(Box::new(create_test_resource(
                    &format!("https://busy-{n}.example.com/x"),
                    None,
                ))));
            }
            tokio::task::yield_now().await;
            Ok(())
        }

        async fn delete(&self, url: &str) -> Result<(), StoreError> {
            self.inner.delete(url).await
        }

        async fn health_check(&self) -> Result<(), StoreError> {
            Ok(())
        }

        fn store_type(&self) -> &'static str {
            "ever-busy"
        }
    }

    /// The cycle applies the writes queued before each read of the store. When
    /// its snapshot is not published it stops after one refusal, not three,
    /// and the outcome says so (refutation of #122, P2-5).
    #[tokio::test]
    async fn the_aggregation_cycle_applies_the_writes_queued_before_it_reads() {
        let inner = crate::discovery_store::MemoryStore::new();
        inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let store = EverBusy {
            inner: inner.clone(),
            queue: Default::default(),
            written: Default::default(),
            refused: Default::default(),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        *store.queue.lock().unwrap() = Some(Arc::clone(&owner.writes));
        inner
            .save(&create_test_resource("https://alta.example.com/x", None))
            .await
            .unwrap();
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://mine.example.com/x",
                None,
            ))));
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            owner.import(
                vec![create_test_resource("https://feed.example.com/x", None)],
                ImportPolicy::Filtered,
            ),
        )
        .await;
        *store.queue.lock().unwrap() = None;
        let outcome = done.expect("the cycle did not finish").unwrap();
        assert!(outcome.unpublished);
        assert_eq!(store.refused.load(Ordering::SeqCst), 1);
        assert!(
            stored(&inner)
                .await
                .contains(&"https://alta.example.com/x".to_string()),
            "nothing was overwritten"
        );
    }

    /// The same for the retention GC's snapshot: one refusal, nothing
    /// overwritten.
    #[tokio::test]
    async fn the_retention_gc_applies_the_writes_queued_before_it_reads() {
        let inner = crate::discovery_store::MemoryStore::new();
        for url in ["https://seed.example.com/x", "http://127.0.0.1/x"] {
            inner.save(&create_test_resource(url, None)).await.unwrap();
        }
        let store = EverBusy {
            inner: inner.clone(),
            queue: Default::default(),
            written: Default::default(),
            refused: Default::default(),
        };
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        *store.queue.lock().unwrap() = Some(Arc::clone(&owner.writes));
        inner
            .save(&create_test_resource("https://alta.example.com/x", None))
            .await
            .unwrap();
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://mine.example.com/x",
                None,
            ))));
        let done =
            tokio::time::timeout(std::time::Duration::from_secs(10), owner.apply_retention()).await;
        *store.queue.lock().unwrap() = None;
        done.expect("the GC did not finish");
        assert_eq!(store.refused.load(Ordering::SeqCst), 1);
        assert!(
            stored(&inner)
                .await
                .contains(&"https://alta.example.com/x".to_string()),
            "nothing was overwritten"
        );
    }

    /// The publish takes no whole-catalog turn, so a refresh can still land
    /// while the owner's snapshot is in flight: here another replica writes on
    /// top of that snapshot and a refresh of the owner installs the result. The
    /// publish must not then mark the cache with the version it wrote -- the
    /// cache holds a newer catalog, read at the store's current version -- or
    /// the owner would take that newer catalog for an older one (and, had the
    /// refresh installed an OLDER catalog, for a newer one: the 2026-10-07 loss).
    #[tokio::test]
    async fn a_refresh_landing_while_a_snapshot_is_in_flight_keeps_the_version_it_read() {
        let feed = "https://feed.example.com/x";
        let alta = "https://alta.example.com/x";
        let store = Paused::default();
        store
            .inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let other = DiscoveryRegistry::with_store(store.inner.clone())
            .await
            .unwrap();

        // The owner's cycle publishes; its PUT lands and is held there.
        let (write_reached, write_release) = Paused::arm(&store.write);
        let cycle = {
            let owner = owner.clone();
            tokio::spawn(async move {
                owner
                    .bulk_import(
                        vec![create_test_resource(feed, None)],
                        ImportPolicy::Filtered,
                    )
                    .await
            })
        };
        within("the cycle's PUT landing", write_reached)
            .await
            .unwrap();

        // Another replica writes on top of that snapshot, and a refresh of the
        // owner installs it: the seed, the feed's copy and the alta.
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        assert_eq!(
            within("the refresh", owner.refresh_from_store())
                .await
                .unwrap(),
            Some(3)
        );

        // The PUT returns. The cache is still marked with the version the
        // refresh read, which is the store's current one.
        write_release.send(()).unwrap();
        within("the cycle", cycle).await.unwrap().unwrap();
        assert_eq!(
            owner.refresh_from_store().await.unwrap(),
            None,
            "the publish marked the cache with the version it wrote, under the catalog the \
             refresh installed"
        );
        let held = stored(&store.inner).await;
        for url in [alta, feed] {
            assert!(held.contains(&url.to_string()), "{url} missing: {held:?}");
        }
    }

    /// A refresh whose GET started before an alta and finished after the
    /// owner had already published on top of that alta installs an OLDER
    /// catalog. Marking that catalog with the version just published would let
    /// the owner's next snapshot erase the alta -- the 2026-10-07 loss again,
    /// inside one process. It happened with the crawler on, or when the lease
    /// moved mid-cycle and the refresher started while the cycle finished.
    ///
    /// Since one whole copy of the catalog is read at a time
    /// (`discovery_store::whole_catalog_turn`), the cycle's adoption waits for
    /// the slow refresh: its PUT cannot land while that refresh is in flight,
    /// and lands, on top of the alta, once it is done. The alta survives
    /// either way.
    #[tokio::test]
    async fn a_slow_refresh_landing_mid_publish_cannot_mark_an_old_catalog_current() {
        let earlier = "https://earlier.example.com/x";
        let alta = "https://alta.example.com/x";
        let feed = "https://feed.example.com/x";
        let later = "https://later.example.com/x";
        let store = Paused::default();
        store
            .inner
            .save(&create_test_resource("https://seed.example.com/x", None))
            .await
            .unwrap();
        let owner = DiscoveryRegistry::with_store(store.clone()).await.unwrap();
        let other = DiscoveryRegistry::with_store(store.inner.clone())
            .await
            .unwrap();

        // Another replica writes; a refresh of the owner starts reading that
        // catalog, slowly.
        other
            .register(create_test_resource(earlier, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let (read_reached, read_release) = Paused::arm(&store.read);
        let slow = {
            let owner = owner.clone();
            tokio::spawn(async move { owner.refresh_from_store().await })
        };
        within("the slow refresh reaching its GET", read_reached)
            .await
            .unwrap();

        // Meanwhile the alta lands, and the owner's cycle adopts it and
        // publishes on top of it -- its PUT is slow too.
        other
            .register(create_test_resource(alta, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let (mut write_reached, write_release) = Paused::arm(&store.write);
        let cycle = {
            let owner = owner.clone();
            tokio::spawn(async move {
                owner
                    .bulk_import(
                        vec![create_test_resource(feed, None)],
                        ImportPolicy::Filtered,
                    )
                    .await
            })
        };
        // The cycle's adoption waits for the slow refresh's copy.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(300), &mut write_reached)
                .await
                .is_err(),
            "the cycle published while a refresh held its copy of the catalog"
        );

        // The slow refresh lands, with the catalog from before the alta; then
        // the cycle adopts the published one and its PUT lands on top of it.
        read_release.send(()).unwrap();
        assert!(within("the slow refresh", slow)
            .await
            .unwrap()
            .unwrap()
            .is_some());
        within("the cycle's PUT landing", write_reached)
            .await
            .unwrap();
        assert!(stored(&store.inner).await.contains(&alta.to_string()));
        write_release.send(()).unwrap();
        within("the cycle", cycle).await.unwrap().unwrap();

        // The owner's next snapshot must not publish that old catalog.
        owner
            .bulk_import(
                vec![create_test_resource(later, None)],
                ImportPolicy::Filtered,
            )
            .await
            .unwrap();
        let held = stored(&store.inner).await;
        for url in [alta, feed, later] {
            assert!(
                held.contains(&url.to_string()),
                "{url} is missing: {held:?}"
            );
        }
    }

    // ------------------------------------------------------------------------
    // X4-BAZAAR-ADOPTA: an adoption reaches the store as a patch
    // ------------------------------------------------------------------------

    /// A 402's declaration of a GET input taking the query parameter `query`.
    fn declared_get(query: &str) -> serde_json::Value {
        let mut params = serde_json::Map::new();
        params.insert(query.to_string(), serde_json::json!("string"));
        serde_json::json!({
            "info": { "input": { "type": "http", "method": "GET", "queryParams": params } }
        })
    }

    /// The record the store holds for `url`.
    async fn stored_record(
        store: &crate::discovery_store::MemoryStore,
        url: &str,
    ) -> Option<DiscoveryResource> {
        store
            .load_all()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.url.as_str() == url)
    }

    /// The owner adopts from its own copy, up to an aggregation interval old.
    /// A listing an admin deleted on the other replica meanwhile stays deleted:
    /// writing the owner's copy back whole would have put it in the catalog
    /// again (refutation round 2, P1).
    #[tokio::test]
    async fn an_adoption_never_brings_back_a_listing_deleted_on_the_other_replica() {
        use crate::discovery_health::ProbeMethod;
        let gone = "https://gone.example.com/x";
        let (store, owner, other) = two_replicas(&["https://seed.example.com/x", gone]).await;
        other.unregister(gone).await.unwrap();
        other.writes.drain(&other.store).await;

        assert!(
            owner
                .adopt_declaration(gone, &declared_get("q"), ProbeMethod::Get)
                .await
        );
        owner.writes.drain(&owner.store).await;

        assert!(
            stored_record(&store, gone).await.is_none(),
            "the adoption put a deleted listing back in the catalog"
        );
    }

    /// ...and it touches nothing but the declaration: what the other replica
    /// recorded on the listing since -- a settlement -- stays.
    #[tokio::test]
    async fn an_adoption_keeps_what_the_other_replica_recorded_since() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://paid.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        other
            .track_settlement(create_test_resource(url, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let settled = other.get(url).await.unwrap().settlement_count;
        assert!(settled.is_some());

        assert!(
            owner
                .adopt_declaration(url, &declared_get("q"), ProbeMethod::Get)
                .await
        );
        owner.writes.drain(&owner.store).await;

        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(
            held.extensions,
            Some(serde_json::json!({ "bazaar": declared_get("q") }))
        );
        assert_eq!(
            held.settlement_count, settled,
            "the adoption walked back a settlement"
        );
    }

    /// X402-PRECIOS: a price taken from a listing's own 402 reaches the store
    /// as the same conditional patch -- the amount and its date, and nothing
    /// else -- so a settlement the other replica recorded since stays, and the
    /// store's copy is the cache's.
    #[tokio::test]
    async fn a_price_adoption_is_a_patch_that_keeps_what_the_other_replica_recorded() {
        let url = "https://paid.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        other
            .track_settlement(create_test_resource(url, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;
        let settled = other.get(url).await.unwrap().settlement_count;
        assert!(settled.is_some());

        let mut live = owner.get(url).await.unwrap().accepts;
        live[0].amount = TokenAmount::from(1_500_000u64);
        assert!(owner.adopt_live_price(url, &live).await);
        assert!(
            !owner.adopt_live_price(url, &live).await,
            "the same reading moves nothing twice"
        );
        owner.writes.drain(&owner.store).await;

        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(held.accepts[0].amount, TokenAmount::from(1_500_000u64));
        assert!(held.price_adopted_at.is_some());
        assert_eq!(
            held.settlement_count, settled,
            "the adoption walked back a settlement"
        );
        let cached = owner.get(url).await.unwrap();
        assert_eq!(held.content_fingerprint(), cached.content_fingerprint());
    }

    /// A price adoption computed from a listing the seller has since revised
    /// on the other replica lands nowhere: the patch is conditional on the
    /// content it was computed from.
    #[tokio::test]
    async fn a_price_adoption_never_overwrites_a_newer_revision() {
        let url = "https://paid.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        let mut revised = other.get(url).await.unwrap();
        revised.accepts[0].amount = TokenAmount::from(1_200_000u64);
        assert_eq!(other.apply_reregistration(url, revised).await, Some(true));
        other.writes.drain(&other.store).await;

        let mut live = owner.get(url).await.unwrap().accepts;
        live[0].amount = TokenAmount::from(1_500_000u64);
        assert!(owner.adopt_live_price(url, &live).await);
        owner.writes.drain(&owner.store).await;

        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(
            held.accepts[0].amount,
            TokenAmount::from(1_200_000u64),
            "an adoption computed from the older revision overwrote the newer one"
        );
        assert!(held.price_adopted_at.is_none());
    }

    /// ...and the other way round: a settlement recorded on the replica that
    /// does not own the jobs -- whose copy predates the adoption -- reaches the
    /// store as a patch of the count, and the declaration the owner adopted
    /// there stays (refutation of #122, P3-8).
    #[tokio::test]
    async fn a_settlement_on_the_other_replica_keeps_the_adoption() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://paid.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        assert!(
            owner
                .adopt_declaration(url, &declared_get("q"), ProbeMethod::Get)
                .await
        );
        owner.writes.drain(&owner.store).await;
        assert_eq!(other.get(url).await.unwrap().extensions, None);

        other
            .track_settlement(create_test_resource(url, None))
            .await
            .unwrap();
        other.writes.drain(&other.store).await;

        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(
            held.extensions,
            Some(serde_json::json!({ "bazaar": declared_get("q") })),
            "the settlement walked back the adoption"
        );
        assert_eq!(held.extensions_adopted, Some(vec!["/bazaar".to_string()]));
        assert_eq!(held.settlement_count, Some(1));
        assert!(held.last_settled_at.is_some());
    }

    /// Settlements on both replicas add up in the store: each is one more,
    /// never a copy of the count one replica happened to hold.
    #[tokio::test]
    async fn settlements_on_both_replicas_add_up() {
        let url = "https://paid.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        for replica in [&owner, &other, &other] {
            replica
                .track_settlement(create_test_resource(url, None))
                .await
                .unwrap();
            replica.writes.drain(&replica.store).await;
        }
        assert_eq!(
            stored_record(&store, url).await.unwrap().settlement_count,
            Some(3)
        );
        // A settlement never puts back a listing the store no longer holds.
        let gone = "https://gone.example.com/x";
        let (store, owner, other) = two_replicas(&[gone]).await;
        other.unregister(gone).await.unwrap();
        other.writes.drain(&other.store).await;
        owner
            .track_settlement(create_test_resource(gone, None))
            .await
            .unwrap();
        owner.writes.drain(&owner.store).await;
        assert!(stored_record(&store, gone).await.is_none());
    }

    /// An aggregated copy never takes a declaration, and the check that spares
    /// a verified probe the write guard turns it away under the read guard: a
    /// listing request in flight does not hold the prober up (refutation of
    /// #122, P3-8).
    #[tokio::test]
    async fn an_aggregated_copy_is_turned_away_without_the_write_guard() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://feed.example.com/x";
        let registry = DiscoveryRegistry::new();
        registry
            .update(aggregated(url, Some(now_secs() - 3_600), "a feed's copy"))
            .await
            .unwrap();
        let reading = registry.resources.read().await;
        let adopted = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            registry.adopt_declaration(url, &declared_get("q"), ProbeMethod::Get),
        )
        .await;
        drop(reading);
        assert_eq!(adopted, Ok(false));
    }

    /// An adoption computed from a copy the seller has since revised is
    /// dropped: the declaration was judged against content that no longer
    /// exists.
    #[tokio::test]
    async fn an_adoption_from_a_copy_the_seller_has_since_revised_is_dropped() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://revised.example.com/x";
        let (store, owner, other) = two_replicas(&[url]).await;
        let mut revised = create_test_resource(url, None);
        revised.description = "Revised by its seller".to_string();
        other.update(revised).await.unwrap();
        other.writes.drain(&other.store).await;

        assert!(
            owner
                .adopt_declaration(url, &declared_get("q"), ProbeMethod::Get)
                .await
        );
        owner.writes.drain(&owner.store).await;

        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(held.description, "Revised by its seller");
        assert_eq!(held.extensions, None);
    }

    /// The first sweep after a deploy adopts hundreds of declarations; queued
    /// together they cost one catalog write, not one each.
    #[tokio::test]
    async fn a_burst_of_queued_adoptions_costs_one_catalog_write() {
        let (a, b) = ("https://a.example.com/x", "https://b.example.com/x");
        let (store, owner, _other) = two_replicas(&[a, b]).await;
        let written = |v: Version| match v {
            Version::At(n) => n.parse::<u64>().unwrap(),
            Version::Absent => 0,
        };
        let before = written(store.current_version().await.unwrap());
        for url in [a, b] {
            let from = owner.get(url).await.unwrap().content_fingerprint();
            owner.writes.push(StoreOp::Adopt(Box::new(Adoption {
                url: url.to_string(),
                from,
                what: AdoptedPart::Declaration {
                    extensions: serde_json::json!({ "bazaar": declared_get("q") }),
                    parts: vec!["/bazaar".to_string()],
                },
            })));
        }
        owner.writes.drain(&owner.store).await;

        assert_eq!(written(store.current_version().await.unwrap()), before + 1);
        for url in [a, b] {
            assert!(stored_record(&store, url).await.unwrap().has_input_schema());
        }
    }

    /// Registrations queued behind each other cost one read and one write of
    /// the catalog between them, and a delete between two runs of them keeps
    /// its place: what the store ends with is what one-by-one would have left.
    #[tokio::test]
    async fn a_burst_of_queued_registrations_costs_one_catalog_write() {
        let (store, owner, _other) = two_replicas(&[]).await;
        let written = |v: Version| match v {
            Version::At(n) => n.parse::<u64>().unwrap(),
            Version::Absent => 0,
        };
        let before = written(store.current_version().await.unwrap());
        let urls: Vec<String> = (0..5)
            .map(|i| format!("https://burst{i}.example.com/x"))
            .collect();
        for url in &urls {
            owner
                .writes
                .push(StoreOp::Save(Box::new(create_test_resource(url, None))));
        }
        owner.writes.push(StoreOp::Delete(urls[0].clone()));
        owner
            .writes
            .push(StoreOp::Save(Box::new(create_test_resource(
                "https://after.example.com/x",
                None,
            ))));
        owner.writes.drain(&owner.store).await;

        // The five saves, the delete, the last save: three writes, not seven.
        assert_eq!(written(store.current_version().await.unwrap()), before + 3);
        let mut want: Vec<String> = urls[1..].to_vec();
        want.push("https://after.example.com/x".to_string());
        want.sort();
        assert_eq!(stored(&store).await, want);
        assert_eq!(owner.writes.pending(), 0);
    }

    /// An input adopted from an earlier 402 was never the seller's: a newer 402
    /// replaces it. The same declaration again is not a change, so a probe
    /// that finds nothing new writes nothing.
    #[tokio::test]
    async fn an_adopted_input_follows_the_newer_402_and_the_same_one_is_not_a_change() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://moves.example.com/x";
        let (store, owner, _other) = two_replicas(&[url]).await;
        let (first, newer) = (declared_get("q"), declared_get("query"));

        assert!(owner.adopt_declaration(url, &first, ProbeMethod::Get).await);
        assert!(
            !owner.adopt_declaration(url, &first, ProbeMethod::Get).await,
            "the same declaration again counted as a change"
        );
        assert!(owner.adopt_declaration(url, &newer, ProbeMethod::Get).await);
        owner.writes.drain(&owner.store).await;

        let expected = Some(serde_json::json!({ "bazaar": newer }));
        assert_eq!(owner.get(url).await.unwrap().extensions, expected);
        assert_eq!(
            stored_record(&store, url).await.unwrap().extensions,
            expected
        );
    }

    /// ...whole: what the earlier 402 declared besides the input -- its output,
    /// an example -- goes with it, instead of staying behind as if the seller
    /// had written it (refutation of #122, P2-1).
    #[tokio::test]
    async fn an_adopted_declaration_is_the_newer_402s_whole_not_a_blend_of_two() {
        use crate::discovery_health::ProbeMethod;
        let url = "https://moves.example.com/x";
        let (store, owner, _other) = two_replicas(&[url]).await;
        let declared = |query: &str, v: u64| {
            let mut params = serde_json::Map::new();
            params.insert(query.to_string(), serde_json::json!("string"));
            serde_json::json!({ "info": {
                "input": { "type": "http", "method": "GET", "queryParams": params },
                "output": { "example": { "v": v } } } })
        };
        assert!(
            owner
                .adopt_declaration(url, &declared("q", 1), ProbeMethod::Get)
                .await
        );
        assert!(
            owner
                .adopt_declaration(url, &declared("query", 2), ProbeMethod::Get)
                .await
        );
        owner.writes.drain(&owner.store).await;

        let expected = Some(serde_json::json!({ "bazaar": declared("query", 2) }));
        assert_eq!(owner.get(url).await.unwrap().extensions, expected);
        let held = stored_record(&store, url).await.unwrap();
        assert_eq!(held.extensions, expected);
        assert_eq!(held.extensions_adopted, Some(vec!["/bazaar".to_string()]));
    }

    // ------------------------------------------------------------------------
    // Search, router filters and the per-host share
    // ------------------------------------------------------------------------

    /// `listing` paying a recipient of its own, numbered `i`: one seller per
    /// listing, so a test that registers hundreds is not held to the
    /// per-recipient listing limit.
    fn on_own_recipient(mut listing: DiscoveryResource, i: u64) -> DiscoveryResource {
        listing.accepts[0].pay_to = MixedAddress::Evm(format!("0x{:040x}", i + 1).parse().unwrap());
        listing
    }

    fn described(url: &str, description: &str, last_updated: u64) -> DiscoveryResource {
        let mut r = create_test_resource(url, None);
        r.description = description.to_string();
        r.last_updated = last_updated;
        r
    }

    fn search(q: &str, sort: Option<&str>) -> Option<DiscoveryFilters> {
        Some(DiscoveryFilters {
            q: Some(q.to_string()),
            sort: sort.map(str::to_string),
            ..Default::default()
        })
    }

    fn urls(response: &DiscoveryResponse) -> Vec<String> {
        response.items.iter().map(|r| r.url.to_string()).collect()
    }

    #[tokio::test]
    async fn the_search_index_follows_every_write() {
        // A write that bypassed the generation would leave the index serving a
        // catalog it was not built from: new listings unfindable, removed ones
        // still scored.
        // Every listing is verified alive as it arrives: only the exposed are
        // searched, and this is about the index, not the exposure.
        let registry = DiscoveryRegistry::new();
        registry
            .register(described("https://a.example.com/x", "Weather now.", 10))
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry.list(10, 0, search("weather forecast", None)).await;
        assert_eq!(r.pagination.total, 1);

        registry
            .register(described(
                "https://b.example.com/x",
                "Seven-day forecast.",
                20,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry.list(10, 0, search("weather forecast", None)).await;
        assert_eq!(
            r.pagination.total, 2,
            "a registration after a search is found"
        );

        registry
            .unregister("https://a.example.com/x")
            .await
            .unwrap();
        let r = registry.list(10, 0, search("weather forecast", None)).await;
        assert_eq!(urls(&r), ["https://b.example.com/x"]);

        // Words the substring test cannot join: only a rebuilt index finds them.
        let generation = registry.catalog_generation.load(Ordering::Acquire);
        registry
            .update(described(
                "https://b.example.com/x",
                "Tickers for every market.",
                30,
            ))
            .await
            .unwrap();
        assert!(registry.catalog_generation.load(Ordering::Acquire) > generation);
        let r = registry.list(10, 0, search("market tickers", None)).await;
        assert_eq!(r.pagination.total, 1, "an update's new text is searchable");

        let mut copy = described("https://c.example.com/x", "Reddit search.", 40);
        copy.source = DiscoverySource::Aggregated;
        registry
            .bulk_import(vec![copy], ImportPolicy::Filtered)
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry.list(10, 0, search("reddit search", None)).await;
        assert_eq!(
            urls(&r),
            ["https://c.example.com/x"],
            "an import is searchable"
        );
    }

    /// The index searches rank with now.
    async fn last_index(registry: &DiscoveryRegistry) -> Arc<crate::discovery_search::SearchIndex> {
        registry
            .current_index()
            .expect("a relevance search builds the index")
    }

    /// ~`len` bytes of distinct-looking words, the same for the same `seed`.
    fn noise(len: usize, seed: u64) -> String {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut text = String::with_capacity(len + 8);
        while text.len() < len {
            for _ in 0..6 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                text.push((b'a' + (state % 26) as u8) as char);
            }
            text.push(' ');
        }
        text
    }

    /// Only the exposed are indexed: 250 registrations of ~60 KB each, none of
    /// them probed, leave the index exactly the size it was. A registration
    /// refused as a duplicate, or an unregistration of nothing, moves neither
    /// the generation nor the index.
    #[tokio::test]
    async fn pending_listings_and_refused_writes_leave_the_search_index_alone() {
        let registry = DiscoveryRegistry::new();
        registry
            .register(described(
                "https://a.example.com/x",
                "Weather forecast for any city.",
                10,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let q = || search("weather forecast", None);
        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1);
        let before = last_index(&registry).await;
        assert_eq!(before.listing_count(), 1);

        for i in 0..250u64 {
            registry
                .register(on_own_recipient(
                    described(
                        &format!("https://pending{i}.example.com/p"),
                        &format!("weather forecast {}", noise(60_000, i)),
                        20,
                    ),
                    i,
                ))
                .await
                .unwrap();
        }
        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1);
        let after = last_index(&registry).await;
        assert_eq!(after.listing_count(), before.listing_count());
        assert_eq!(after.posting_count(), before.posting_count());

        let generation = registry.catalog_generation.load(Ordering::Acquire);
        let duplicate = described("https://pending0.example.com/p", "again", 30);
        assert!(matches!(
            registry.register(duplicate).await,
            Err(DiscoveryError::AlreadyExists(_))
        ));
        assert!(matches!(
            registry.unregister("https://nothing.example.com/x").await,
            Err(DiscoveryError::NotFound(_))
        ));
        assert_eq!(
            registry.catalog_generation.load(Ordering::Acquire),
            generation,
            "a refused write moved the generation"
        );
        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1);
        assert!(
            Arc::ptr_eq(&last_index(&registry).await, &after),
            "a refused write rebuilt the index"
        );

        // Once one of them is verified it is indexed, and found.
        registry
            .health()
            .mark_verified(
                "https://pending7.example.com/p",
                crate::discovery_health::ProbeMethod::Get,
            )
            .await;
        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 2);
        assert_eq!(last_index(&registry).await.listing_count(), 2);

        // A suppressed listing leaves the index as it leaves the listing.
        assert!(registry.suppress("https://pending7.example.com/p").await);
        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1);
        assert_eq!(last_index(&registry).await.listing_count(), 1);
    }

    /// One rebuild per change, even when the search that started it is gone:
    /// the rebuild runs on a task of its own and stores its index, so the next
    /// search reuses it instead of building again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_abandoned_mid_rebuild_still_leaves_the_index_built() {
        let registry = DiscoveryRegistry::new();
        for i in 0..1_500u64 {
            registry
                .register(on_own_recipient(
                    described(
                        &format!("https://seller{i}.example.com/p"),
                        &format!("weather forecast {}", noise(1_500, i)),
                        i,
                    ),
                    i,
                ))
                .await
                .unwrap();
        }
        expose_all(&registry).await;
        let q = || search("weather forecast", None);

        let abandoned = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.list(10, 0, q()).await })
        };
        while registry.index_builds.load(Ordering::Relaxed) == 0 {
            tokio::task::yield_now().await;
        }
        abandoned.abort();
        assert!(
            abandoned.await.is_err_and(|e| e.is_cancelled()),
            "the search finished before it could be abandoned; the test proves nothing"
        );

        assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1_500);
        assert_eq!(registry.index_builds.load(Ordering::Relaxed), 1);
    }

    /// Writes between searches do not rebuild the index at their pace: after a
    /// burst the rebuilds are paced, and in between a search ranks with the
    /// index there is -- what it serves is still found.
    #[tokio::test]
    async fn writes_between_searches_do_not_rebuild_the_index_every_time() {
        let registry = DiscoveryRegistry::new();
        registry
            .register(described(
                "https://a.example.com/x",
                "Weather forecast for any city.",
                10,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let q = || search("weather forecast", None);
        for i in 0..40u64 {
            registry
                .register(described(
                    &format!("https://pending{i}.example.com/p"),
                    "Nothing to see.",
                    20,
                ))
                .await
                .unwrap();
            assert_eq!(registry.list(10, 0, q()).await.pagination.total, 1);
        }
        let builds = registry.index_builds.load(Ordering::Relaxed);
        assert!(
            builds <= u64::from(crate::discovery_search::REBUILD_BURST) + 1,
            "{builds} rebuilds for 40 writes"
        );
    }

    #[tokio::test]
    async fn one_word_keeps_the_order_it_had_and_a_request_is_ranked() {
        let registry = DiscoveryRegistry::new();
        // Older but describes the job; newer and only mentions the word.
        registry
            .register(described(
                "https://weather.example.com/current",
                "Current weather conditions for a city.",
                100,
            ))
            .await
            .unwrap();
        registry
            .register(described(
                "https://blog.example.com/post",
                "A post that mentions weather once among many other things.",
                200,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;

        // One word: 2.46.1's order (tier, liveness, newest first).
        let r = registry.list(10, 0, search("weather", None)).await;
        assert_eq!(urls(&r)[0], "https://blog.example.com/post");
        // The same word asked by relevance.
        let r = registry
            .list(10, 0, search("weather", Some("relevance")))
            .await;
        assert_eq!(urls(&r)[0], "https://weather.example.com/current");
        // A request in words is ranked by default...
        let r = registry
            .list(10, 0, search("current weather in a city", None))
            .await;
        assert_eq!(urls(&r)[0], "https://weather.example.com/current");
        // ...and `sort=tier` gives the substring match back: no listing
        // contains that sentence.
        let r = registry
            .list(10, 0, search("current weather in a city", Some("tier")))
            .await;
        assert_eq!(r.pagination.total, 0);
    }

    #[tokio::test]
    async fn a_request_puts_the_service_above_an_irrelevant_vip_listing() {
        // tenjin.blog/api/read/ is VIP in the shipped manifest, but paid
        // content shows `verified` (it never holds `vip`), the tier any alive
        // listing gets. The essay is the newer one, so the catalog order would
        // put it first: only relevance puts the service there.
        let registry = DiscoveryRegistry::new();
        registry
            .register(described(
                "https://tenjin.blog/api/read/how-to-find-a-persons-work-email",
                "Paid essay: how to find a person's work email.",
                500,
            ))
            .await
            .unwrap();
        // Shares one word of four with the request: since 2.49.0 it says too
        // little of a request in a category (`people`) to stand for it.
        registry
            .register(described(
                "https://tenjin.blog/api/read/why-email-is-dead",
                "Paid essay: why email is dead.",
                400,
            ))
            .await
            .unwrap();
        registry
            .register(described(
                "https://mailfinder.example.com/find",
                "Find the work email address of a person from their name and company.",
                100,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        let r = registry
            .list(10, 0, search("find a person's work email", None))
            .await;
        assert_eq!(urls(&r)[0], "https://mailfinder.example.com/find");
        assert_eq!(urls(&r).len(), 2, "{:?}", urls(&r));
        assert_eq!(
            r.items[1].curation.as_ref().map(|c| c.tier),
            Some(Tier::Verified),
            "the essay that says the whole request is still listed, after the service, \
             and as content it is not `vip`"
        );
    }

    #[tokio::test]
    async fn router_filters_apply_through_list() {
        let registry = DiscoveryRegistry::new();
        let mut post = described("https://api.example.com/search", "Search.", 1);
        post.extensions = Some(serde_json::json!({
            "bazaar": {"info": {"input": {"type": "http", "method": "POST", "body": {"query": "x"}}}}
        }));
        post.accepts[0].amount = TokenAmount::from(5_000u64); // 0.005 USDC
        let get = described("https://other.example.org/search", "Search.", 2); // 1 USDC
        registry.register(post).await.unwrap();
        registry.register(get).await.unwrap();
        expose_all(&registry).await;

        let only = |f: DiscoveryFilters| Some(f);
        let r = registry
            .list(
                10,
                0,
                only(DiscoveryFilters {
                    max_price_usd: Some("0.01".to_string()),
                    ..Default::default()
                }),
            )
            .await;
        assert_eq!(urls(&r), ["https://api.example.com/search"]);

        let r = registry
            .list(
                10,
                0,
                only(DiscoveryFilters {
                    method: Some("GET".to_string()),
                    ..Default::default()
                }),
            )
            .await;
        assert_eq!(urls(&r), ["https://other.example.org/search"]);

        let r = registry
            .list(
                10,
                0,
                only(DiscoveryFilters {
                    has_input_schema: Some(true),
                    kind: Some("api".to_string()),
                    ..Default::default()
                }),
            )
            .await;
        assert_eq!(urls(&r), ["https://api.example.com/search"]);

        let r = registry
            .list(
                10,
                0,
                only(DiscoveryFilters {
                    exclude_host: Some(vec!["example.com".to_string()]),
                    q: Some("search".to_string()),
                    ..Default::default()
                }),
            )
            .await;
        assert_eq!(urls(&r), ["https://other.example.org/search"]);
    }

    /// No search, order or router filter widens what is exposed: a pending
    /// listing that matches every one of them is never returned nor counted,
    /// while the exposed twin is.
    #[tokio::test]
    async fn no_search_or_router_filter_reaches_a_pending_listing() {
        let registry = DiscoveryRegistry::new();
        let declared = serde_json::json!({
            "bazaar": {"info": {"input": {"type": "http", "method": "POST", "body": {"query": "x"}}}}
        });
        let shown_url = "https://shown.example.com/search";
        let pending_url = "https://pending.example.org/search";
        for (url, at) in [(shown_url, 2), (pending_url, 3)] {
            let mut r = described(url, "Web search for agents, ranked results.", at);
            r.extensions = Some(declared.clone());
            registry.register(r).await.unwrap();
        }
        registry
            .health()
            .mark_verified(shown_url, crate::discovery_health::ProbeMethod::Post)
            .await;

        let f = |q: Option<&str>, sort: Option<&str>| DiscoveryFilters {
            q: q.map(str::to_string),
            sort: sort.map(str::to_string),
            ..Default::default()
        };
        let variants: Vec<(&str, DiscoveryFilters)> = vec![
            ("none", DiscoveryFilters::default()),
            ("q one word", f(Some("search"), None)),
            ("q request", f(Some("web search for agents"), None)),
            ("q relevance", f(Some("search"), Some("relevance"))),
            ("q tier", f(Some("web search"), Some("tier"))),
            (
                "method",
                DiscoveryFilters {
                    method: Some("POST".into()),
                    ..Default::default()
                },
            ),
            (
                "kind",
                DiscoveryFilters {
                    kind: Some("api".into()),
                    ..Default::default()
                },
            ),
            (
                "hasInputSchema",
                DiscoveryFilters {
                    has_input_schema: Some(true),
                    ..Default::default()
                },
            ),
            (
                "maxPriceUsd",
                DiscoveryFilters {
                    max_price_usd: Some("5".into()),
                    ..Default::default()
                },
            ),
            (
                "excludeHost",
                DiscoveryFilters {
                    exclude_host: Some(vec!["nothing.example".into()]),
                    ..Default::default()
                },
            ),
            (
                "health any",
                DiscoveryFilters {
                    health: Some("any".into()),
                    ..Default::default()
                },
            ),
            (
                "tier",
                DiscoveryFilters {
                    tier: Some("verified".into()),
                    ..Default::default()
                },
            ),
            (
                "all at once",
                DiscoveryFilters {
                    q: Some("web search for agents".into()),
                    sort: Some("relevance".into()),
                    method: Some("POST".into()),
                    kind: Some("api".into()),
                    has_input_schema: Some(true),
                    max_price_usd: Some("5".into()),
                    exclude_host: Some(vec!["nothing.example".into()]),
                    health: Some("any".into()),
                    ..Default::default()
                },
            ),
        ];
        for (name, filters) in variants {
            let r = registry.list(100, 0, Some(filters)).await;
            assert_eq!(urls(&r), [shown_url], "{name}");
            assert_eq!(
                r.pagination.total, 1,
                "{name}: the pending one is not counted"
            );
        }
    }

    /// An MCP handshake verifies a server, not the terms of a listing somebody
    /// registered for it: under a curated product's URL, the listing has to
    /// declare that product's own recipients (`expectedPayTo`) to be shown. An
    /// MCP endpoint under no curated product is shown on its handshake alone.
    #[tokio::test]
    async fn an_mcp_listing_under_a_product_must_declare_the_products_recipients() {
        let describe = "https://api.describe.net/mcp";
        let mcp_registry = |pay_to: Option<&'static str>, url: &'static str| async move {
            let registry = DiscoveryRegistry::new();
            let mut r = create_test_resource(url, None);
            r.resource_type = "mcp".to_string();
            if let Some(p) = pay_to {
                r.accepts[0].pay_to = MixedAddress::Evm(p.parse().unwrap());
            }
            registry.register(r).await.unwrap();
            registry.health().mark_mcp_handshake(url, 3).await;
            registry
        };

        // Somebody else's recipient under describe.net's URL: not shown.
        let registry = mcp_registry(None, describe).await;
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 0);
        assert_eq!(registry.stats().await["verifiedAlive"], 0);

        // The product's own recipient: shown, under its label.
        let registry =
            mcp_registry(Some("0xe4dc963c56979E0260fc146b87eE24F18220e545"), describe).await;
        let listed = registry.list(10, 0, None).await;
        assert_eq!(urls(&listed), [describe]);
        assert_eq!(
            listed.items[0]
                .curation
                .as_ref()
                .and_then(|c| c.label.as_deref()),
            Some("describe.net")
        );

        // No curated product at that URL: the handshake is enough.
        let registry = mcp_registry(None, "https://mcp.other.example/mcp").await;
        assert_eq!(registry.list(10, 0, None).await.pagination.total, 1);
    }

    /// The recipients rule is the product's HOST's: another spelling of its
    /// URL -- `http://`, a percent-encoded path, capitals and a trailing dot,
    /// another path -- is held to it too, and EVERY option a listing declares
    /// has to pay one of the product's recipients.
    #[tokio::test]
    async fn an_mcp_listing_on_a_products_host_declares_its_recipients_whatever_the_url() {
        const PRODUCT: &str = "0xe4dc963c56979E0260fc146b87eE24F18220e545";
        const STRANGER: &str = "0x1234567890123456789012345678901234567890";
        async fn shown(url: &str, pay_to: &[&str]) -> u32 {
            let registry = DiscoveryRegistry::new();
            let mut r = create_test_resource(url, None);
            r.resource_type = "mcp".to_string();
            let template = r.accepts[0].clone();
            r.accepts = pay_to
                .iter()
                .map(|p| {
                    let mut option = template.clone();
                    option.pay_to = MixedAddress::Evm(p.parse().unwrap());
                    option
                })
                .collect();
            let key = r.url.to_string();
            registry.register(r).await.unwrap();
            registry.health().mark_mcp_handshake(&key, 3).await;
            registry.list(10, 0, None).await.pagination.total
        }
        let cases: [(&str, &[&str], u32); 10] = [
            ("https://api.describe.net/mcp", &[PRODUCT], 1),
            ("http://api.describe.net/mcp", &[PRODUCT], 1),
            ("http://api.describe.net/mcp", &[STRANGER], 0),
            ("https://api.describe.net/%6Dcp", &[STRANGER], 0),
            ("https://API.Describe.NET./mcp", &[STRANGER], 0),
            ("https://api.describe.net/another/path", &[STRANGER], 0),
            ("https://api.describe.net/mcp", &[PRODUCT, STRANGER], 0),
            ("https://api.describe.net/mcp", &[STRANGER, PRODUCT], 0),
            // A host no curated entry names, and one whose entry names no
            // recipients: the handshake is enough.
            ("https://describe.net.example/mcp", &[STRANGER], 1),
            ("https://tenjin.blog/mcp", &[STRANGER], 1),
        ];
        for (url, pay_to, expected) in cases {
            assert_eq!(shown(url, pay_to).await, expected, "{url} {pay_to:?}");
        }
    }

    /// `?category=` reads categories resolved once per catalog generation: a
    /// write that changes the catalog -- a new listing, a listing whose text
    /// now says something else -- is seen by the next request.
    #[tokio::test]
    async fn the_category_filter_follows_every_write() {
        let registry = DiscoveryRegistry::new();
        let weather = |n: usize| {
            let filter = Some(DiscoveryFilters {
                category: Some("weather".to_string()),
                ..Default::default()
            });
            let registry = &registry;
            async move {
                let total = registry.list(100, 0, filter).await.pagination.total;
                assert_eq!(total as usize, n);
            }
        };
        registry
            .register(described(
                "https://a.example/forecast",
                "Seven-day weather forecast.",
                1,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        weather(1).await;
        registry
            .register(described(
                "https://b.example/now",
                "Current weather conditions.",
                2,
            ))
            .await
            .unwrap();
        expose_all(&registry).await;
        weather(2).await;
        // The first one rewritten to sell something else.
        let mut changed = described("https://a.example/forecast", "Stock quote by ticker.", 3);
        changed.description = "Stock quote by ticker.".to_string();
        registry.update(changed).await.unwrap();
        weather(1).await;
    }

    /// `kind` is the listing's own kind: the essay publisher's pay-per-read
    /// listings are `content`, everything else `api`.
    #[tokio::test]
    async fn the_kind_filter_tells_content_from_apis() {
        let registry = DiscoveryRegistry::new();
        let essay = "https://tenjin.blog/api/read/an-essay";
        let tool = "https://tool.example.com/x";
        registry
            .register(described(essay, "An essay.", 1))
            .await
            .unwrap();
        registry
            .register(described(tool, "A tool.", 2))
            .await
            .unwrap();
        expose_all(&registry).await;
        let kind = |k: &str| {
            Some(DiscoveryFilters {
                kind: Some(k.to_string()),
                ..Default::default()
            })
        };
        assert_eq!(urls(&registry.list(10, 0, kind("content")).await), [essay]);
        assert_eq!(urls(&registry.list(10, 0, kind("api")).await), [tool]);
    }

    /// A letters-only path segment for test URLs (`0 -> "a"`, `26 -> "ba"`):
    /// a digit would make every one of them a templated family.
    fn word(mut i: usize) -> String {
        let mut s = String::new();
        loop {
            s.insert(0, (b'a' + (i % 26) as u8) as char);
            i /= 26;
            if i == 0 {
                break;
            }
        }
        s
    }

    fn family(url: &str) -> Option<String> {
        template_family(&Url::parse(url).unwrap())
    }

    #[test]
    fn templated_paths_are_one_family_and_named_paths_are_not() {
        // A data pack per id, a ticker per path, an address in the middle.
        assert_eq!(
            family("https://m.example/api/v1/packs/defi-0001"),
            family("https://m.example/api/v1/packs/nft-0388")
        );
        assert_eq!(
            family("https://q.example/stock-history/AAPL"),
            family("https://q.example/stock-history/MSFT")
        );
        assert_eq!(
            family("https://h.example/token/0xabc1/whales"),
            family("https://h.example/token/0xdef2/whales")
        );
        assert!(family("https://h.example/token/%7Baddress%7D/whales").is_some());
        assert!(family("https://h.example/item/:id").is_some());
        // The shape measured on the live catalog: a generated slug, no digit
        // to give it away, one template for hundreds of listings.
        assert_eq!(
            family("https://dp.example/x402/demand-company-lly-gross-profit"),
            family("https://dp.example/x402/demand-market-avalanche-ticker")
        );
        assert!(family("https://dp.example/x402/demand-company-lly-gross-profit").is_some());
        assert_ne!(
            family("https://dp.example/x402/demand-market-avalanche-ticker"),
            family("https://dp.example/x402/supply-market-avalanche-ticker")
        );
        // One endpoint, a short hyphenated name, and a three-word slug are not
        // templates.
        assert_eq!(family("https://q.example/stock-quote"), None);
        assert_eq!(family("https://q.example/get-spot-price"), None);
        assert_eq!(
            family("https://tenjin.blog/api/read/the-quiet-agents"),
            None
        );
        // A slug only counts as the LAST segment.
        assert_eq!(family("https://q.example/one-two-three-four/x"), None);
        // Two hosts are two families.
        assert_ne!(
            family("https://a.example/p/1"),
            family("https://b.example/p/1")
        );
    }

    #[test]
    fn a_full_catalog_evicts_family_duplicates_then_crowded_hosts_then_the_oldest() {
        let mut own = create_test_resource("https://big.example/own", None);
        own.last_updated = 1; // oldest of all, and first-hand
        let cache = cache_of(vec![
            own,
            aggregated_at("https://pack.example/p/1", 50),
            aggregated_at("https://pack.example/p/2", 60),
            aggregated_at("https://pack.example/p/3", 70),
            aggregated_at("https://big.example/a", 10),
            aggregated_at("https://big.example/b", 20),
            aggregated_at("https://big.example/c", 30),
            aggregated_at("https://small.example/a", 5),
        ]);
        let order: Vec<(EvictionClass, String)> =
            eviction_order(&cache, Some(2), &nothing_exposed(), &nothing_exposed())
                .into_iter()
                .map(|(_, class, _, url)| (class, url))
                .collect();
        use EvictionClass::*;
        assert_eq!(
            order,
            [
                // The family keeps its newest member.
                (FamilyDuplicate, "https://pack.example/p/1".to_string()),
                (FamilyDuplicate, "https://pack.example/p/2".to_string()),
                // big.example holds four with its own registration; its share
                // is two, and the copies that go are its oldest.
                (OverHostShare, "https://big.example/a".to_string()),
                (OverHostShare, "https://big.example/b".to_string()),
                // Then the oldest copy, whoever holds it.
                (Oldest, "https://small.example/a".to_string()),
                (Oldest, "https://big.example/c".to_string()),
                (Oldest, "https://pack.example/p/3".to_string()),
            ]
        );
        // The first-hand record is in no class at all.
        assert!(
            !eviction_order(&cache, Some(2), &nothing_exposed(), &nothing_exposed())
                .iter()
                .any(|(_, _, _, url)| url == "https://big.example/own")
        );
        // Without a share, only the family is set apart.
        assert!(
            !eviction_order(&cache, None, &nothing_exposed(), &nothing_exposed())
                .iter()
                .any(|(_, class, _, _)| *class == OverHostShare)
        );
    }

    fn nothing_exposed() -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    fn exposed(urls: &[&str]) -> std::collections::HashSet<String> {
        urls.iter().map(|u| u.to_string()).collect()
    }

    #[test]
    fn a_pending_copy_goes_before_any_exposed_one_whatever_its_class() {
        // An exposed family duplicate and an exposed oldest copy still outlast
        // a pending copy that is in no family and is the newest of all.
        let cache = cache_of(vec![
            aggregated_at("https://pack.example/p/1", 10),
            aggregated_at("https://pack.example/p/2", 20),
            aggregated_at("https://old.example/x", 1),
            aggregated_at("https://new.example/x", 900),
        ]);
        let shown = exposed(&[
            "https://pack.example/p/1",
            "https://pack.example/p/2",
            "https://old.example/x",
        ]);
        let order: Vec<(bool, EvictionClass, String)> =
            eviction_order(&cache, None, &shown, &nothing_exposed())
                .into_iter()
                .map(|(standing, class, _, url)| (standing == Standing::Exposed, class, url))
                .collect();
        use EvictionClass::*;
        assert_eq!(
            order,
            [
                (false, Oldest, "https://new.example/x".to_string()),
                // Among the exposed, the family still collapses first.
                (
                    true,
                    FamilyDuplicate,
                    "https://pack.example/p/1".to_string()
                ),
                (true, Oldest, "https://old.example/x".to_string()),
                (true, Oldest, "https://pack.example/p/2".to_string()),
            ]
        );
    }

    #[test]
    fn a_family_keeps_its_exposed_member_and_a_host_gives_back_pending_copies_first() {
        let cache = cache_of(vec![
            aggregated_at("https://pack.example/p/1", 10), // exposed, older
            aggregated_at("https://pack.example/p/2", 20), // pending, newer
            aggregated_at("https://big.example/a", 1),     // exposed, oldest
            aggregated_at("https://big.example/b", 2),     // pending
            aggregated_at("https://big.example/c", 3),     // pending
        ]);
        let shown = exposed(&["https://pack.example/p/1", "https://big.example/a"]);
        let order = eviction_order(&cache, Some(2), &shown, &nothing_exposed());
        let class_of = |url: &str| order.iter().find(|(_, _, _, u)| u == url).unwrap().1;
        assert_eq!(
            class_of("https://pack.example/p/2"),
            EvictionClass::FamilyDuplicate
        );
        assert_eq!(class_of("https://pack.example/p/1"), EvictionClass::Oldest);
        // big.example is one over its share of two: the copy marked is the
        // oldest PENDING one, not the older exposed one.
        assert_eq!(
            class_of("https://big.example/b"),
            EvictionClass::OverHostShare
        );
        assert_eq!(class_of("https://big.example/a"), EvictionClass::Oldest);
        assert_eq!(class_of("https://big.example/c"), EvictionClass::Oldest);
    }

    #[test]
    fn a_full_catalog_of_exposed_copies_takes_no_newcomer() {
        // A newcomer has never been probed: it is pending, and a pending
        // listing never takes the place of an exposed one, however new it is.
        let cache = cache_of(vec![
            aggregated_at("https://a.example/x", 10),
            aggregated_at("https://b.example/x", 20),
        ]);
        let all = exposed(&["https://a.example/x", "https://b.example/x"]);
        let mut admission = Admission::new(&cache, 2, &all, &nothing_exposed());
        assert_eq!(
            admission.admit(&aggregated_at("https://new.example/x", 9_999)),
            Err("over-capacity")
        );
        // With one of them pending, the newcomer displaces that one.
        let one = exposed(&["https://a.example/x"]);
        let mut admission = Admission::new(&cache, 2, &one, &nothing_exposed());
        assert_eq!(
            admission.admit(&aggregated_at("https://new.example/x", 9_999)),
            Ok(())
        );
        let mut cache = cache;
        cache.insert(
            "https://new.example/x".to_string(),
            aggregated_at("https://new.example/x", 9_999),
        );
        assert_eq!(enforce_capacity(&mut cache, 2, &one, &nothing_exposed()), 1);
        assert!(
            cache.contains_key("https://a.example/x"),
            "the exposed one stays"
        );
        assert!(!cache.contains_key("https://b.example/x"));
    }

    #[test]
    fn under_its_cap_a_catalog_keeps_every_host_whole() {
        // The share orders an eviction; it is not a second cap.
        let mut cache = cache_of(
            (0..80)
                .map(|i| {
                    aggregated_at(
                        &format!("https://crowd.example/{}", word(i)),
                        1_000 + i as u64,
                    )
                })
                .chain((0..80).map(|i| aggregated_at(&format!("https://fam.example/p/{i}"), 2_000)))
                .collect(),
        );
        assert_eq!(
            enforce_capacity(&mut cache, 1_000, &nothing_exposed(), &nothing_exposed()),
            0
        );
        assert_eq!(cache.len(), 160);
    }

    #[test]
    fn ties_in_the_eviction_order_are_broken_by_url_not_by_map_order() {
        // An undated feed stamps one fetch time on its whole page; what goes
        // first must be the same on every replica and after every restart.
        for _ in 0..8 {
            let cache = cache_of(
                ["d", "b", "a", "c"]
                    .iter()
                    .map(|h| aggregated_at(&format!("https://{h}.tie.example/x"), 7))
                    .collect(),
            );
            let order: Vec<String> =
                eviction_order(&cache, None, &nothing_exposed(), &nothing_exposed())
                    .into_iter()
                    .map(|(_, _, _, url)| url)
                    .collect();
            assert_eq!(
                order,
                [
                    "https://a.tie.example/x",
                    "https://b.tie.example/x",
                    "https://c.tie.example/x",
                    "https://d.tie.example/x"
                ]
            );
        }
    }

    #[test]
    fn host_keys_ignore_case_and_a_trailing_dot() {
        let a = Url::parse("https://API.Example.com./x").unwrap();
        let b = Url::parse("https://api.example.com/y").unwrap();
        assert_eq!(host_key(&a), host_key(&b));
    }

    #[tokio::test]
    async fn a_full_catalog_takes_new_coverage_from_a_family_and_does_not_churn() {
        // 60 slots: 50 copies of one templated family and 10 other services.
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "60");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        let page: Vec<DiscoveryResource> = (0..50)
            .map(|i| aggregated_at(&format!("https://pack.example/p/{i}"), base + 100 + i))
            .chain((0..10u64).map(|i| {
                aggregated_at(
                    &format!("https://{}.svc.example/x", word(i as usize)),
                    base + 200 + i,
                )
            }))
            .collect();
        let (added, _, _) = registry
            .bulk_import(page.clone(), ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 60);

        // New services, OLDER than everything held: by date alone the full
        // catalog would refuse them. The family makes the room instead.
        let newcomers: Vec<DiscoveryResource> = (0..5u64)
            .map(|i| {
                aggregated_at(
                    &format!("https://{}.new.example/x", word(i as usize)),
                    base + i,
                )
            })
            .collect();
        // ...and one more member of the family, which is refused.
        let mut cycle = newcomers.clone();
        cycle.push(aggregated_at("https://pack.example/p/999", base + 999));
        let (added, _, skipped) = registry
            .bulk_import(cycle, ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!((added, skipped), (5, 1));
        assert_eq!(registry.count().await, 60);
        for n in &newcomers {
            assert!(registry.get(n.url.as_str()).await.is_some());
        }
        // The family's oldest members made the room; its newest stays.
        assert!(registry.get("https://pack.example/p/0").await.is_none());
        assert!(registry.get("https://pack.example/p/49").await.is_some());

        // The feed republishes everything it published: nothing moves.
        for cycle in 2..=3 {
            let mut everything = page.clone();
            everything.extend(newcomers.clone());
            let (added, updated, _) = registry
                .bulk_import(everything, ImportPolicy::Filtered)
                .await
                .unwrap();
            assert_eq!((added, updated), (0, 0), "cycle {cycle} churned");
        }
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        assert_eq!(registry.count().await, 60);
    }

    /// Sets the catalog cap for one test and removes it when dropped, so a
    /// failing assertion cannot leave it set for the tests after it.
    struct CapGuard;

    impl CapGuard {
        fn set(cap: &str) -> Self {
            std::env::set_var("DISCOVERY_MAX_RESOURCES", cap);
            CapGuard
        }
    }

    impl Drop for CapGuard {
        fn drop(&mut self) {
            std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        }
    }

    /// Three aggregated copies on three hosts, `a` the oldest.
    async fn three_held(registry: &DiscoveryRegistry, base: u64) {
        let held: Vec<DiscoveryResource> = ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(i, h)| aggregated_at(&format!("https://{h}.held.example/x"), base + i as u64))
            .collect();
        registry
            .bulk_import(held, ImportPolicy::Filtered)
            .await
            .unwrap();
    }

    /// The exposure the listing applies is what an import protects: a full
    /// catalog makes room from a pending copy before a verified-alive one, even
    /// an older one, and when every evictable copy is verified it takes no
    /// newcomer at all.
    #[tokio::test]
    async fn an_import_never_displaces_a_verified_alive_copy() {
        let _cap = CapGuard::set("3");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        three_held(&registry, base).await;
        // The OLDEST copy is the verified one: by date alone it would go first.
        registry
            .health()
            .mark_verified(
                "https://a.held.example/x",
                crate::discovery_health::ProbeMethod::Get,
            )
            .await;

        let newer = aggregated_at("https://d.new.example/x", base + 10);
        let (added, _, _) = registry
            .bulk_import(vec![newer], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 1);
        assert_eq!(registry.count().await, 3);
        assert!(registry.get("https://a.held.example/x").await.is_some());
        assert!(registry.get("https://b.held.example/x").await.is_none());

        // Everything held is verified now: a newcomer has no pending copy to
        // take the place of, so it does not get in.
        for url in ["https://c.held.example/x", "https://d.new.example/x"] {
            registry
                .health()
                .mark_verified(url, crate::discovery_health::ProbeMethod::Get)
                .await;
        }
        let newest = aggregated_at("https://e.new.example/x", base + 20);
        let (added, _, skipped) = registry
            .bulk_import(vec![newest], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!((added, skipped), (0, 1));
        assert!(registry.get("https://e.new.example/x").await.is_none());
        assert_eq!(registry.count().await, 3);
    }

    /// Three rungs: a pending copy goes first, then one on hold, then one the
    /// public surface shows -- and a templated family keeps its shown member,
    /// not a newer one on hold.
    #[test]
    fn a_hold_ranks_between_pending_and_shown_copies() {
        let cache = cache_of(vec![
            aggregated_at("https://pending.example/x", 300),
            aggregated_at("https://held.example/x", 100),
            aggregated_at("https://shown.example/x", 50),
            // One family: the shown member is older than the held one.
            aggregated_at("https://fam.example/item/1", 10),
            aggregated_at("https://fam.example/item/2", 400),
        ]);
        let shown = exposed(&["https://shown.example/x", "https://fam.example/item/1"]);
        let held = exposed(&["https://held.example/x", "https://fam.example/item/2"]);
        let order: Vec<(Standing, String)> = eviction_order(&cache, None, &shown, &held)
            .into_iter()
            .map(|(standing, _, _, url)| (standing, url))
            .collect();
        assert_eq!(
            order,
            [
                (Standing::Pending, "https://pending.example/x".to_string()),
                // The held member of the family is its duplicate.
                (Standing::Held, "https://fam.example/item/2".to_string()),
                (Standing::Held, "https://held.example/x".to_string()),
                (Standing::Exposed, "https://fam.example/item/1".to_string()),
                (Standing::Exposed, "https://shown.example/x".to_string()),
            ]
        );
    }

    /// A copy held in quarantine is protected like an exposed one while its
    /// hold is being judged: a full catalog makes room from another pending
    /// copy, and with none left takes no newcomer. Past the protection window
    /// the copy is evictable again, like any pending one.
    ///
    /// Why: api.losbeto.xyz was held for a payTo drift (a network its catalog
    /// copy did not declare, which 2.48.0 stopped calling a drift) while the
    /// catalog sat at 2 000 of 2 000, and was no longer in it once the rule
    /// changed. A quarantined copy is not exposed, so it ranked as pending and
    /// went first, and its health record -- the hold itself -- went with it.
    #[tokio::test]
    async fn a_full_catalog_never_evicts_a_hold_being_judged() {
        use crate::discovery_health::QUARANTINE_PROTECTION_SECS;
        use crate::types_v2::QuarantineReason;
        let _cap = CapGuard::set("3");
        let registry = DiscoveryRegistry::new();
        let now = now_secs();
        let base = now - 3_600;
        three_held(&registry, base).await;
        // The OLDEST copy is held for a drift: by date alone it would go first.
        registry
            .health()
            .quarantine_for_test(
                "https://a.held.example/x",
                QuarantineReason::PayToDrift,
                now - 3_600,
            )
            .await;
        let newer = aggregated_at("https://d.new.example/x", base + 10);
        let (added, _, _) = registry
            .bulk_import(vec![newer], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 1);
        assert_eq!(registry.count().await, 3);
        assert!(registry.get("https://a.held.example/x").await.is_some());
        assert!(registry.get("https://b.held.example/x").await.is_none());

        // A fail-streak hold is a verdict in progress too. With every
        // evictable copy held, a newcomer has nothing to take the place of.
        for url in ["https://c.held.example/x", "https://d.new.example/x"] {
            registry
                .health()
                .quarantine_for_test(url, QuarantineReason::FailStreak, now - 60)
                .await;
        }
        let newest = aggregated_at("https://e.new.example/x", base + 20);
        let (added, _, skipped) = registry
            .bulk_import(vec![newest], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!((added, skipped), (0, 1));
        assert!(registry.get("https://a.held.example/x").await.is_some());

        // A hold older than the window is a listing that stayed broken: it is
        // evictable again, and the newcomer takes its place.
        registry
            .health()
            .quarantine_for_test(
                "https://a.held.example/x",
                QuarantineReason::PayToDrift,
                now - QUARANTINE_PROTECTION_SECS,
            )
            .await;
        let later = aggregated_at("https://f.new.example/x", base + 30);
        let (added, _, _) = registry
            .bulk_import(vec![later], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!(added, 1);
        assert!(registry.get("https://a.held.example/x").await.is_none());
        assert!(registry.get("https://f.new.example/x").await.is_some());
        assert_eq!(registry.count().await, 3);
    }

    /// A liveness overlay that has not been read is not a verdict. A full
    /// catalog then takes no newcomer, so no verified copy can be evicted as if
    /// it were pending because one read failed; once read, the rule above holds.
    #[tokio::test]
    async fn an_unread_liveness_overlay_evicts_nothing_as_pending() {
        let _cap = CapGuard::set("3");
        let registry = DiscoveryRegistry::new();
        let base = now_secs() - 3_600;
        three_held(&registry, base).await;
        registry.health().expect_overlay();
        assert!(!registry.health().is_loaded());

        let newer = aggregated_at("https://d.new.example/x", base + 10);
        let (added, _, skipped) = registry
            .bulk_import(vec![newer], ImportPolicy::Filtered)
            .await
            .unwrap();
        assert_eq!((added, skipped), (0, 1));
        for h in ["a", "b", "c"] {
            let url = format!("https://{h}.held.example/x");
            assert!(registry.get(&url).await.is_some(), "{url} was evicted");
        }
    }

    /// The same protection when a task reloads a catalog another task wrote
    /// over the cap.
    #[tokio::test]
    async fn a_reload_over_the_cap_keeps_the_verified_alive_copy() {
        let store = Arc::new(FollowedStore::default());
        let base = now_secs() - 3_600;
        store.publish(vec![aggregated_at("https://a.held.example/x", base)]);
        let _cap = CapGuard::set("2");
        let registry = DiscoveryRegistry::with_store(Arc::clone(&store))
            .await
            .unwrap();
        registry
            .health()
            .mark_verified(
                "https://a.held.example/x",
                crate::discovery_health::ProbeMethod::Get,
            )
            .await;
        // Another task publishes three copies, `a` the oldest of them.
        store.publish(vec![
            aggregated_at("https://a.held.example/x", base),
            aggregated_at("https://b.held.example/x", base + 1),
            aggregated_at("https://c.held.example/x", base + 2),
        ]);
        let reloaded = registry.refresh_from_store().await.unwrap();
        assert!(reloaded.is_some(), "the newer object is loaded");
        assert_eq!(registry.count().await, 2);
        assert!(registry.get("https://a.held.example/x").await.is_some());
        assert!(registry.get("https://b.held.example/x").await.is_none());
    }

    #[tokio::test]
    async fn a_crowded_host_gives_back_its_oldest_copies_when_room_is_needed() {
        use crate::discovery_store::MemoryStore;
        let store = MemoryStore::new();
        // 80 copies of one host, newer than five copies of five other hosts.
        let mut snapshot: Vec<DiscoveryResource> = (0..80)
            .map(|i| {
                aggregated_at(
                    &format!("https://crowd.example/{}", word(i)),
                    1_000 + i as u64,
                )
            })
            .collect();
        snapshot.extend((0..5).map(|i| {
            aggregated_at(
                &format!("https://{}.other.example/x", word(i)),
                1 + i as u64,
            )
        }));
        store.save_all(&snapshot).await.unwrap();
        // 60 slots, 50 per host: 25 must go, and the crowd is over its share by 30.
        std::env::set_var("DISCOVERY_MAX_RESOURCES", "60");
        let registry = DiscoveryRegistry::with_store(store).await.unwrap();
        std::env::remove_var("DISCOVERY_MAX_RESOURCES");
        assert_eq!(registry.count().await, 60);
        // Before 2.47.0 the five oldest -- the other hosts -- went first.
        for i in 0..5 {
            let url = format!("https://{}.other.example/x", word(i));
            assert!(registry.get(&url).await.is_some(), "{url} was evicted");
        }
        assert!(registry
            .get(&format!("https://crowd.example/{}", word(0)))
            .await
            .is_none());
        assert!(registry
            .get(&format!("https://crowd.example/{}", word(79)))
            .await
            .is_some());
    }

    #[tokio::test]
    async fn a_tie_in_the_catalog_order_is_broken_by_url() {
        // Same tier, same liveness, same `lastUpdated`: before 2.47.0 the order
        // was whatever the map iterated, and could differ between replicas.
        let registry = DiscoveryRegistry::new();
        let mut hosts: Vec<String> = (0..12)
            .map(|i| format!("https://{}.tie.example/x", word(i)))
            .collect();
        for url in hosts.iter().rev() {
            registry.register(described(url, "Same.", 7)).await.unwrap();
        }
        expose_all(&registry).await;
        hosts.sort();
        assert_eq!(urls(&registry.list(100, 0, None).await), hosts);
        assert_eq!(
            urls(&registry.list(100, 0, search("same", Some("tier"))).await),
            hosts
        );
    }

    #[tokio::test]
    async fn stats_name_the_hosts_that_hold_the_most() {
        let registry = DiscoveryRegistry::new();
        for i in 0..3 {
            registry
                .register(create_test_resource(
                    &format!("https://big.example/{i}"),
                    None,
                ))
                .await
                .unwrap();
        }
        registry
            .register(create_test_resource("https://small.example/x", None))
            .await
            .unwrap();
        expose_all(&registry).await;
        // A listing nobody has verified is not counted, on any host.
        registry
            .register(create_test_resource("https://big.example/pending", None))
            .await
            .unwrap();
        let stats = registry.stats().await;
        assert_eq!(stats["topHosts"][0]["host"], "big.example");
        assert_eq!(stats["topHosts"][0]["count"], 3);
        assert_eq!(stats["topHosts"][1]["host"], "small.example");
        // The existing fields are untouched.
        assert_eq!(stats["visible"], 4);
    }
}
