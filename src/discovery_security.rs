//! Security primitives shared across the Bazaar discovery subsystem.
//!
//! Consolidates the mitigations from `docs/plans/bazaar/08-security-hardening.md`
//! that can live as pure, reusable functions:
//!
//! - [`canonical_url`] — the single URL normalizer used as a key / match target
//!   everywhere (F1/F9/F13), so divergent normalization can't become a bypass.
//! - [`match_manifest_prefix`] — host-exact + path-boundary tier matching on a
//!   *parsed* URL, never `String::starts_with` on a raw one (F1). Prevents
//!   `https://api.meshrelay.xyz.evil.com/` from being awarded a curated tier.
//! - [`check_url_target`] / [`safe_get`] — the outbound SSRF connector
//!   (F2/F3/F16): reject userinfo, non-`{80,443,8080,8443}` ports and non-http
//!   schemes; resolve DNS and reject if *any* resolved address is
//!   non-routable/private/metadata (a mixed answer is an attack); pin the
//!   connection to the checked address (no re-resolve at connect); follow
//!   redirects manually, re-running every check on each hop.
//!
//! The DNS-resolving guard here is what makes the "resolve → check → pin"
//! design real: a hostname whose `A` record points at `169.254.169.254`
//! (EC2/Fargate metadata) is refused before any bytes are exchanged, and the
//! socket is pinned so a rebinding second resolution cannot swap in a private
//! address.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use reqwest::header::LOCATION;
use url::Url;

use crate::discovery::{host_as_encoded_ipv4, is_disallowed_target_ip};

/// Ports the outbound connector is allowed to reach. Everything else (e.g. an
/// internal `:6379` Redis or `:22` SSH) is refused so the prober cannot be
/// turned into an internal port scanner even if the IP checks ever regress.
const ALLOWED_PORTS: [u16; 4] = [80, 443, 8080, 8443];

/// Maximum redirect hops followed by [`safe_get`].
const MAX_REDIRECTS: usize = 3;

/// Reasons a URL is rejected before/while fetching.
#[derive(Debug, thiserror::Error)]
pub enum SecurityReject {
    #[error("URL parse error: {0}")]
    Parse(String),
    #[error("scheme must be http or https, got {0}")]
    Scheme(String),
    #[error("URL must not contain userinfo (user[:pass]@host)")]
    Userinfo,
    #[error("URL has no host")]
    NoHost,
    #[error("port {0} is not in the allowed set")]
    Port(u16),
    #[error("host {0} resolves to a non-routable, private, or link-local address")]
    DisallowedAddress(String),
    #[error("DNS resolution failed for {0}")]
    ResolutionFailed(String),
    #[error("too many redirects (>{0})")]
    TooManyRedirects(usize),
    #[error("http error: {0}")]
    Http(String),
}

/// A canonicalized URL plus its stable string key.
// Consumed as registry / health / curation / suppression keys by WS-A/WS-B/WS-C;
// public API in the library crate, wired into the binary in those workstreams.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalUrl {
    pub url: Url,
    /// Stable lowercase key for use as a HashMap / S3 identity.
    pub key: String,
    /// Lowercased host with any single trailing FQDN dot removed.
    pub host: String,
}

/// Normalize a URL for use as a key or match target. `url` 2.5.x already
/// lowercases the host and drops default ports for special schemes; on top of
/// that this rejects userinfo and non-http(s) schemes, strips a single trailing
/// FQDN dot from the host, and produces one canonical string. Every URL used as
/// a registry key, health/curation overlay key, suppression entry, or manifest
/// match target must go through this so the same input always yields the same
/// key (F9/F13).
// Callers land in WS-A (merge/GC), WS-B (health overlay) and WS-C (curation).
#[allow(dead_code)]
pub fn canonical_url(raw: &str) -> Result<CanonicalUrl, SecurityReject> {
    let mut url = Url::parse(raw).map_err(|e| SecurityReject::Parse(e.to_string()))?;

    let scheme = url.scheme().to_string();
    if scheme != "http" && scheme != "https" {
        return Err(SecurityReject::Scheme(scheme));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SecurityReject::Userinfo);
    }

    let host = url.host_str().ok_or(SecurityReject::NoHost)?.to_string();
    // url already lowercases hosts; strip a single trailing FQDN dot so
    // `example.com.` and `example.com` share a key.
    let host = host.strip_suffix('.').unwrap_or(&host).to_ascii_lowercase();
    if host.is_empty() {
        return Err(SecurityReject::NoHost);
    }
    // Re-set the (possibly dot-stripped) host so the key reflects it.
    let _ = url.set_host(Some(&host));

    // Collapse a bare empty path to "/".
    if url.path().is_empty() {
        url.set_path("/");
    }

    let key = url.as_str().to_string();
    Ok(CanonicalUrl { url, key, host })
}

/// Host-exact + path-boundary match for a curated-tier manifest entry.
///
/// `manifest_host` is compared for exact equality (after lowercasing and
/// trailing-dot stripping); `manifest_path` matches either exactly or, when it
/// ends in `/`, as a path prefix on a segment boundary. Scheme must be https.
/// This is deliberately NOT `raw_url.starts_with(prefix)`: that would award the
/// tier to `https://api.meshrelay.xyz.evil.com/`, `…xyz@evil.com/`,
/// `…xyzevil.com/`, or `/api-evil` (F1).
// Called by WS-C tier resolution against `config/bazaar_curation.json`.
pub fn match_manifest_prefix(url: &Url, manifest_host: &str, manifest_path: &str) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let manifest_host = manifest_host
        .strip_suffix('.')
        .unwrap_or(manifest_host)
        .to_ascii_lowercase();
    if host != manifest_host {
        return false;
    }
    let path = url.path();
    if path == manifest_path {
        return true;
    }
    // Prefix match only on a `/`-terminated manifest path, so `/api/` never
    // matches `/api-evil` but does match `/api/read/x`.
    if manifest_path.ends_with('/') && path.starts_with(manifest_path) {
        return true;
    }
    // Also allow the case where the manifest path lacks a trailing slash but the
    // URL adds one directly after it (`/mcp` matches `/mcp/...`).
    if !manifest_path.ends_with('/') {
        let with_slash = format!("{manifest_path}/");
        if path.starts_with(&with_slash) {
            return true;
        }
    }
    false
}

/// Services that answer a name with whatever address the name asks for, and
/// change the answer between lookups (DNS rebinding). No check of one answer
/// holds for the next, so every host under them is refused before DNS.
const REBINDING_DOMAINS: [&str; 2] = ["rbndr.us", "1u.ms"];

/// Why a host is refused without a DNS lookup ([`refuse_host`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRefusal {
    /// An IP literal, or an alternate encoding of one, in a disallowed range.
    DisallowedAddress,
    /// A name that spells a disallowed address, which a wildcard-DNS service
    /// (`nip.io`, `sslip.io`, ...) answers with that address.
    SpelledAddress,
    /// A host under a DNS-rebinding service.
    RebindingService,
}

impl HostRefusal {
    /// A stable token for logs.
    pub fn code(self) -> &'static str {
        match self {
            HostRefusal::DisallowedAddress => "disallowed-address",
            HostRefusal::SpelledAddress => "spelled-address",
            HostRefusal::RebindingService => "rebinding-service",
        }
    }
}

/// What a host says about its target before any DNS lookup, when that is a
/// target no outbound request may reach. Shared by registration
/// ([`crate::discovery::DiscoveryRegistry::register`]) and the outbound
/// checks ([`check_url_target`], the aggregator's redirects), so the address
/// a URL is allowed to name is one rule:
///
/// - an IP literal (IPv4, or IPv6 in brackets) or an alternate encoding of an
///   IPv4 (`0x7f000001`, `2130706433`) in a disallowed range;
/// - a name with four labels or dash-separated parts in a row that read as
///   the octets of a disallowed IPv4, wherever they sit
///   (`10.11.12.13.nip.io`, `app.169.254.0.9.nip.io`,
///   `x-169-254-0-9.nip.io`);
/// - under a wildcard-DNS service, the other spellings it answers: eight hex
///   digits (`x-0a0b0c0d.nip.io`) and an IPv6 address with `-` for `:`
///   (`fe80--9.sslip.io`);
/// - any host under a DNS-rebinding service.
///
/// A name that spells a PUBLIC address is not refused here: listings on
/// `8-8-4-4.sslip.io` exist, and their probes are checked like any other
/// ([`check_url_target`]). A NEW listing on a wildcard-DNS service is refused
/// by [`refuse_listing_host`].
pub fn refuse_host(host: &url::Host<&str>) -> Option<HostRefusal> {
    let disallowed_v4 = |ip: std::net::Ipv4Addr| is_disallowed_target_ip(&IpAddr::V4(ip));
    match host {
        url::Host::Ipv4(ip) => disallowed_v4(*ip).then_some(HostRefusal::DisallowedAddress),
        url::Host::Ipv6(ip) => {
            is_disallowed_target_ip(&IpAddr::V6(*ip)).then_some(HostRefusal::DisallowedAddress)
        }
        url::Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            if host_as_encoded_ipv4(&domain).is_some_and(disallowed_v4) {
                return Some(HostRefusal::DisallowedAddress);
            }
            if REBINDING_DOMAINS.iter().any(|s| is_under(&domain, s)) {
                return Some(HostRefusal::RebindingService);
            }
            let parts: Vec<&str> = domain.split(['.', '-']).collect();
            let octet =
                |p: &str| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
            let spelled_v4 = parts.windows(4).any(|w| {
                w.iter().all(|p| octet(p))
                    && w.iter()
                        .map(|p| p.parse::<u8>())
                        .collect::<Result<Vec<u8>, _>>()
                        .is_ok_and(|o| {
                            disallowed_v4(std::net::Ipv4Addr::new(o[0], o[1], o[2], o[3]))
                        })
            });
            if spelled_v4 {
                return Some(HostRefusal::SpelledAddress);
            }
            let wildcard = crate::erc8004::agent_uri::wildcard_dns_domains()
                .iter()
                .any(|s| is_under(&domain, s));
            if !wildcard {
                return None;
            }
            let hex_v4 = parts.iter().any(|p| {
                p.len() == 8
                    && p.bytes().all(|b| b.is_ascii_hexdigit())
                    && u32::from_str_radix(p, 16)
                        .is_ok_and(|n| disallowed_v4(std::net::Ipv4Addr::from(n)))
            });
            let dashed_v6 = domain.split('.').any(|label| {
                label.contains('-')
                    && label
                        .replace('-', ":")
                        .parse::<std::net::Ipv6Addr>()
                        .is_ok_and(|ip| is_disallowed_target_ip(&IpAddr::V6(ip)))
            });
            (hex_v4 || dashed_v6).then_some(HostRefusal::SpelledAddress)
        }
    }
}

/// `host` is `suffix` or a subdomain of it.
fn is_under(host: &str, suffix: &str) -> bool {
    host == suffix
        || host
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Why the Bazaar does not list a host it could reach ([`refuse_listing_host`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingHostRefusal {
    /// A tunnelling service (`*.trycloudflare.com`, `*.ngrok-free.app`, ...):
    /// a laptop behind a name that looks like a service, under a name the
    /// service hands out for the session.
    Tunnel,
    /// A wildcard-DNS service (`*.sslip.io`, `*.nip.io`, ...): any address
    /// under any number of names, none of them a domain somebody holds.
    WildcardDns,
}

impl ListingHostRefusal {
    /// Stable machine-readable code, returned as `errorCode`.
    pub fn code(self) -> &'static str {
        match self {
            ListingHostRefusal::Tunnel => "listing_host_tunnel",
            ListingHostRefusal::WildcardDns => "listing_host_wildcard_dns",
        }
    }

    /// What to fix, for the `error` text.
    pub fn explain(self) -> &'static str {
        match self {
            ListingHostRefusal::Tunnel => {
                "the URL's host is a tunnelling service; list the service on a domain it holds"
            }
            ListingHostRefusal::WildcardDns => {
                "the URL's host is a wildcard-DNS service; list the service on a domain it holds"
            }
        }
    }
}

/// A host the Bazaar does not take a NEW listing for, though it could reach it:
/// one under a tunnelling or a wildcard-DNS service. The lists are the ones
/// `POST /register` applies to an ERC-8004 `agentUri`
/// (`config/erc8004_agent_uri_rules.json`, [`crate::erc8004::agent_uri`]).
///
/// [`refuse_host`] answers what no request may reach; this answers what the
/// catalog does not list. Neither kind of host is a domain a seller holds:
/// every name is free, so one registrant can list any number of them, and a
/// listing under one says nothing about who answers it tomorrow. A listing
/// already held is not dropped by this, and its probes still go out.
pub fn refuse_listing_host(host: &url::Host<&str>) -> Option<ListingHostRefusal> {
    let url::Host::Domain(domain) = host else {
        return None;
    };
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    let under = |list: &[String]| list.iter().any(|s| is_under(&domain, s));
    if under(crate::erc8004::agent_uri::tunnel_domains()) {
        Some(ListingHostRefusal::Tunnel)
    } else if under(crate::erc8004::agent_uri::wildcard_dns_domains()) {
        Some(ListingHostRefusal::WildcardDns)
    } else {
        None
    }
}

/// Validate a URL's scheme/userinfo/port, then resolve its host and confirm no
/// resolved address is disallowed. Returns the pinned, vetted socket addresses
/// to connect to. IP-literal hosts (including the alternate encodings the
/// `url` crate may not normalize) are checked directly without DNS, and so is
/// every address a name spells ([`refuse_host`]).
pub async fn check_url_target(url: &Url) -> Result<Vec<SocketAddr>, SecurityReject> {
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(SecurityReject::Scheme(scheme.to_string()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SecurityReject::Userinfo);
    }
    let parsed = url.host().ok_or(SecurityReject::NoHost)?;
    let port = url.port_or_known_default().ok_or(SecurityReject::Port(0))?;
    if !ALLOWED_PORTS.contains(&port) {
        return Err(SecurityReject::Port(port));
    }

    // Everything the host says about its target without DNS is checked before
    // any lookup: a name that spells a metadata address is not even resolved.
    if let Some(refusal) = refuse_host(&parsed) {
        tracing::info!(
            host = %parsed,
            reason = refusal.code(),
            "refused an outbound target before any DNS lookup"
        );
        return Err(SecurityReject::DisallowedAddress(parsed.to_string()));
    }

    // IP-literal host (canonical or alternate-encoded): connect to it as is.
    let host = match parsed {
        url::Host::Ipv4(ip) => return Ok(vec![SocketAddr::new(IpAddr::V4(ip), port)]),
        url::Host::Ipv6(ip) => return Ok(vec![SocketAddr::new(IpAddr::V6(ip), port)]),
        url::Host::Domain(domain) => domain,
    };
    if let Some(ip) = host_as_encoded_ipv4(host) {
        return Ok(vec![SocketAddr::new(IpAddr::V4(ip), port)]);
    }

    // DNS name: resolve, then reject if ANY resolved address is disallowed
    // (a mixed public+private answer is treated as an attack, not filtered).
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| SecurityReject::ResolutionFailed(host.to_string()))?
        .collect();
    if addrs.is_empty() {
        return Err(SecurityReject::ResolutionFailed(host.to_string()));
    }
    for a in &addrs {
        if is_disallowed_target_ip(&a.ip()) {
            return Err(SecurityReject::DisallowedAddress(host.to_string()));
        }
    }
    Ok(addrs)
}

/// SSRF-hardened GET. Resolves and vets the target, pins the connection to the
/// checked address(es), disables automatic redirects, and follows up to
/// [`MAX_REDIRECTS`] redirects manually — re-running every check on each hop.
/// Used by the crawler and (once built) the health prober for fetching
/// untrusted, listing-supplied URLs.
pub async fn safe_get(
    user_agent: &str,
    timeout: Duration,
    url: &Url,
) -> Result<reqwest::Response, SecurityReject> {
    safe_request(user_agent, timeout, url, None).await
}

/// SSRF-hardened request with a JSON body, with the same resolve-check-pin and
/// manual-redirect handling as [`safe_get`]: the health prober sends the
/// method a listing declares (POST, PUT or PATCH), and it gets exactly the
/// connector a GET gets -- the same checks on every hop, the same timeout. (The
/// MCP handshake goes through [`safe_send_mcp`].)
pub async fn safe_send_json(
    user_agent: &str,
    timeout: Duration,
    url: &Url,
    method: reqwest::Method,
    body: String,
) -> Result<reqwest::Response, SecurityReject> {
    safe_request(user_agent, timeout, url, Some((method, body))).await
}

/// The request one hop sends: a bare GET, or `method` with a JSON body and its
/// `content-type`. Nothing else is attached -- in particular no payment header.
///
/// `pub(crate)` so the prober's loopback tests build their requests here too,
/// and so test the shape production sends rather than a copy of it: production
/// sends [`json_request_with`] with no extra header, which this is.
#[cfg(test)]
pub(crate) fn json_request(
    client: &reqwest::Client,
    url: &Url,
    body: Option<&(reqwest::Method, String)>,
) -> reqwest::RequestBuilder {
    json_request_with(client, url, body, &[])
}

/// A header a request carries on top of [`json_request`]'s. Only what a
/// protocol requires: the MCP handshake's ([`mcp_headers`]).
pub(crate) type ExtraHeader = (reqwest::header::HeaderName, reqwest::header::HeaderValue);

/// [`json_request`] plus `headers`.
pub(crate) fn json_request_with(
    client: &reqwest::Client,
    url: &Url,
    body: Option<&(reqwest::Method, String)>,
    headers: &[ExtraHeader],
) -> reqwest::RequestBuilder {
    let mut request = match body {
        None => client.get(url.clone()),
        Some((method, b)) => client
            .request(method.clone(), url.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(b.clone()),
    };
    for (name, value) in headers {
        request = request.header(name.clone(), value.clone());
    }
    request
}

/// Longest MCP session id echoed back: the spec bounds its characters (visible
/// ASCII), not its length, and an id is an opaque token, not a payload.
const MAX_MCP_SESSION_ID: usize = 256;

/// The headers of an MCP handshake request (Streamable HTTP): `accept` naming
/// both JSON and an event stream -- a server may answer either, and some refuse
/// a request that does not accept both -- and, after `initialize`, the session
/// id the server assigned, sent back only on requests to the listing's own host
/// ([`hop_headers`]). An id that is not
/// 1 to [`MAX_MCP_SESSION_ID`] visible ASCII characters (0x21-0x7E, what the
/// spec allows) is not sent.
pub(crate) fn mcp_headers(session: Option<&str>) -> Vec<ExtraHeader> {
    use reqwest::header::{HeaderName, HeaderValue, ACCEPT};
    let mut headers = vec![(
        ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    )];
    let valid = |s: &&str| {
        (1..=MAX_MCP_SESSION_ID).contains(&s.len()) && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
    };
    if let Some(value) = session
        .filter(valid)
        .and_then(|s| HeaderValue::from_str(s).ok())
    {
        headers.push((HeaderName::from_static("mcp-session-id"), value));
    }
    headers
}

/// One MCP handshake message (a fixed JSON-RPC body of ours, never a listing's)
/// POSTed through the same connector as [`safe_send_json`], with
/// [`mcp_headers`]. The headers go only to the original host: a redirect to
/// another host gets the request without them.
pub async fn safe_send_mcp(
    user_agent: &str,
    timeout: Duration,
    url: &Url,
    body: String,
    session: Option<&str>,
) -> Result<reqwest::Response, SecurityReject> {
    safe_request_with(
        user_agent,
        timeout,
        url,
        Some((reqwest::Method::POST, body)),
        &mcp_headers(session),
    )
    .await
}

/// Shared implementation for [`safe_get`] / [`safe_send_json`]: `body = None`
/// issues a GET, `Some((method, json))` issues `method` with
/// `content-type: application/json`.
async fn safe_request(
    user_agent: &str,
    timeout: Duration,
    url: &Url,
    body: Option<(reqwest::Method, String)>,
) -> Result<reqwest::Response, SecurityReject> {
    safe_request_with(user_agent, timeout, url, body, &[]).await
}

/// The extra headers one hop carries: all of them on the original request's
/// host, none on any other. A session id one server assigned is not handed to
/// a host it redirects to.
pub(crate) fn hop_headers<'a>(
    origin: &Url,
    current: &Url,
    headers: &'a [ExtraHeader],
) -> &'a [ExtraHeader] {
    let same_host = current
        .host_str()
        .zip(origin.host_str())
        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    if same_host {
        headers
    } else {
        &[]
    }
}

/// Carried, as a response extension, by a response [`safe_request_with`]
/// reached by following at least one redirect: which host answered, and
/// whether the request still had its method there. A response without it
/// answered the request as it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FollowedRedirect {
    /// The host that answered, lowercased.
    pub host: Option<String>,
    /// False when a 301/302/303 turned a request with a body into a GET.
    pub method_kept: bool,
}

/// `resp` with a [`FollowedRedirect`] when `current` is not where the request
/// started, or the body it started with is gone.
fn mark_followed(
    mut resp: reqwest::Response,
    origin: &Url,
    current: &Url,
    sent_body: bool,
    has_body: bool,
) -> reqwest::Response {
    if current != origin || sent_body != has_body {
        resp.extensions_mut().insert(FollowedRedirect {
            host: current.host_str().map(str::to_ascii_lowercase),
            method_kept: sent_body == has_body,
        });
    }
    resp
}

/// [`safe_request`] with `headers`, which every hop on the original host
/// carries and no hop to another host does ([`hop_headers`]).
async fn safe_request_with(
    user_agent: &str,
    timeout: Duration,
    url: &Url,
    body: Option<(reqwest::Method, String)>,
    headers: &[ExtraHeader],
) -> Result<reqwest::Response, SecurityReject> {
    let sent_body = body.is_some();
    let mut body = body;
    let mut current = url.clone();
    for _hop in 0..=MAX_REDIRECTS {
        let addrs = check_url_target(&current).await?;
        let host = current
            .host_str()
            .ok_or(SecurityReject::NoHost)?
            .to_string();

        let client = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(user_agent)
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| SecurityReject::Http(e.to_string()))?;

        let extra = hop_headers(url, &current, headers);
        let resp = json_request_with(&client, &current, body.as_ref(), extra)
            .send()
            .await
            .map_err(|e| SecurityReject::Http(e.to_string()))?;

        if resp.status().is_redirection() {
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| SecurityReject::Http("redirect without Location".to_string()))?;
            // Resolve relative redirects against the current URL.
            let next = current
                .join(location)
                .map_err(|e| SecurityReject::Parse(e.to_string()))?;
            let has_body = body.is_some();
            match redirect_hop(resp.status().as_u16(), url, next, body) {
                Some((to, carried)) => {
                    current = to;
                    body = carried;
                    continue;
                }
                // Not followed: the redirect itself is the answer.
                None => return Ok(mark_followed(resp, url, &current, sent_body, has_body)),
            }
        }
        return Ok(mark_followed(
            resp,
            url,
            &current,
            sent_body,
            body.is_some(),
        ));
    }
    Err(SecurityReject::TooManyRedirects(MAX_REDIRECTS))
}

/// Where a redirect takes a request, and with what -- or `None` when it is not
/// followed.
///
/// A GET follows any hop that passes the checks, as it always has. A request
/// carrying a body is a different matter, because the body is somebody else's
/// (a listing's example) and the hop is chosen by the server we are talking
/// to: following a 307 across hosts would let any origin aim our POST, with a
/// stranger's JSON in it, at any third party -- this facilitator included. So:
///
/// * 307 / 308 keep the method and the body, and are followed only on the
///   ORIGINAL request's host;
/// * 301 / 302 / 303 become a GET without the body (RFC 9110 15.4), which is
///   no more than `safe_get` would do;
/// * anything else with a body is not followed.
pub(crate) fn redirect_hop(
    status: u16,
    origin: &Url,
    to: Url,
    body: Option<(reqwest::Method, String)>,
) -> Option<(Url, Option<(reqwest::Method, String)>)> {
    let Some(body) = body else {
        return Some((to, None));
    };
    match status {
        307 | 308 => {
            let same_host = to
                .host_str()
                .zip(origin.host_str())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            same_host.then_some((to, Some(body)))
        }
        301..=303 => Some((to, None)),
        _ => None,
    }
}

/// Redirect policy for a long-lived shared client (the aggregator, which fetches
/// trusted hardcoded facilitator URLs but must not follow a redirect into an
/// internal target). Cannot resolve DNS (the policy closure is sync), so it does
/// URL-level checks only: reject a host [`refuse_host`] refuses, userinfo,
/// non-allowed ports, and cap the hop count. DNS-name redirect targets are
/// vetted by the connector at connect time only for [`safe_get`]; for the
/// aggregator's trusted sources this URL-level policy is the proportionate
/// control (F15).
pub fn aggregator_redirect_policy(max: usize) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= max || !aggregator_may_follow(attempt.url()) {
            return attempt.stop();
        }
        attempt.follow()
    })
}

/// Whether [`aggregator_redirect_policy`] follows a redirect to `url`: http(s),
/// no userinfo, an allowed port, and a host [`refuse_host`] lets through.
fn aggregator_may_follow(url: &Url) -> bool {
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !url
        .port_or_known_default()
        .is_some_and(|p| ALLOWED_PORTS.contains(&p))
    {
        return false;
    }
    !url.host().is_some_and(|host| refuse_host(&host).is_some())
}

// ============================================================================
// Ingestion curation filter (WS-A)
// ============================================================================

use crate::types_v2::DiscoveryResource;

/// Field-length caps (F12/R7) — anti-bloat on aggregated/registered resources.
pub const MAX_URL_LEN: usize = 2048;
pub const MAX_DESCRIPTION_LEN: usize = 2048;
pub const MAX_TAG_LEN: usize = 64;
pub const MAX_TAGS: usize = 20;
pub const MAX_META_FIELD_LEN: usize = 128;

/// Verdict of the import-time [`curation_check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterVerdict {
    /// Passes. `route_template` = the URL uses `/:param` / `{}` templating
    /// (spec-legal per bazaar.md, but unprobeable — flagged, not dropped).
    Accept { route_template: bool },
    /// Rejected by a rule; the payload is a kebab id for metrics/logs.
    Reject(&'static str),
}

/// Import-time curation filter (WS-A, rules R1-R7 from
/// docs/plans/bazaar/02-ingestion-filter.md). Evaluated in order, first
/// failure wins. Operates on an already-converted [`DiscoveryResource`]
/// (accepts carry parsed network/asset/amount). A `facilitator`-typed resource
/// may have empty accepts; every other type needs at least one payable entry.
pub fn curation_check(r: &DiscoveryResource) -> FilterVerdict {
    let url = &r.url;

    // R1: scheme must be http/https.
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return FilterVerdict::Reject("scheme");
    }

    // R4: URL sanity — no userinfo, no whitespace, bounded length.
    if !url.username().is_empty() || url.password().is_some() {
        return FilterVerdict::Reject("userinfo");
    }
    let url_str = url.as_str();
    if url_str.len() > MAX_URL_LEN || url_str.chars().any(|c| c.is_whitespace()) {
        return FilterVerdict::Reject("url-sanity");
    }

    // R2: host must be public — reject private/metadata IP literals (any
    // encoding) and bare single-label hosts (e.g. http://gittipstream:8080).
    match url.host() {
        None => return FilterVerdict::Reject("no-host"),
        Some(url::Host::Ipv4(ip)) => {
            if is_disallowed_target_ip(&IpAddr::V4(ip)) {
                return FilterVerdict::Reject("private-ip");
            }
        }
        Some(url::Host::Ipv6(ip)) => {
            if is_disallowed_target_ip(&IpAddr::V6(ip)) {
                return FilterVerdict::Reject("private-ip");
            }
        }
        Some(url::Host::Domain(d)) => {
            if let Some(ip) = host_as_encoded_ipv4(d) {
                if is_disallowed_target_ip(&IpAddr::V4(ip)) {
                    return FilterVerdict::Reject("private-ip");
                }
            } else if !d.contains('.') {
                return FilterVerdict::Reject("no-dot-host");
            }
        }
    }

    // R5: resource type whitelist.
    if !matches!(
        r.resource_type.as_str(),
        "http" | "mcp" | "a2a" | "facilitator"
    ) {
        return FilterVerdict::Reject("type");
    }

    // R7: length caps.
    if r.description.len() > MAX_DESCRIPTION_LEN {
        return FilterVerdict::Reject("description-len");
    }
    if let Some(meta) = &r.metadata {
        if meta.tags.len() > MAX_TAGS || meta.tags.iter().any(|t| t.len() > MAX_TAG_LEN) {
            return FilterVerdict::Reject("tags-len");
        }
        if meta
            .provider
            .as_ref()
            .is_some_and(|p| p.len() > MAX_META_FIELD_LEN)
            || meta
                .category
                .as_ref()
                .is_some_and(|c| c.len() > MAX_META_FIELD_LEN)
            || meta
                .upstream
                .as_ref()
                .is_some_and(|u| u.len() > MAX_META_FIELD_LEN)
        {
            return FilterVerdict::Reject("meta-len");
        }
    }

    // R3: at least one payable accepts entry (network is always present on a
    // stored entry; amount must be non-zero). Facilitators are exempt.
    if r.resource_type != "facilitator" {
        let has_payable = r.accepts.iter().any(|a| !a.amount.0.is_zero());
        if !has_payable {
            return FilterVerdict::Reject("unpayable");
        }
    }

    // R6: template URLs are allowed but flagged (unprobeable).
    let path = url.path();
    let route_template =
        path.contains("/:") || path.contains('{') || url_str.to_ascii_lowercase().contains("%7b");
    FilterVerdict::Accept { route_template }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_url_normalizes_and_rejects() {
        let c = canonical_url("HTTPS://API.Example.COM:443/a/b").unwrap();
        assert_eq!(c.host, "api.example.com");
        assert!(c.key.starts_with("https://api.example.com/a/b"));

        // trailing FQDN dot collapses to the same host
        let c2 = canonical_url("https://api.example.com./a/b").unwrap();
        assert_eq!(c2.host, "api.example.com");

        assert!(matches!(
            canonical_url("ftp://example.com/x"),
            Err(SecurityReject::Scheme(_))
        ));
        assert!(matches!(
            canonical_url("https://trusted@evil.com/x"),
            Err(SecurityReject::Userinfo)
        ));
    }

    #[test]
    fn manifest_matcher_rejects_f1_payloads() {
        let host = "api.meshrelay.xyz";
        let path = "/payments/access/";

        // legitimate
        let ok = Url::parse("https://api.meshrelay.xyz/payments/access/alpha-test").unwrap();
        assert!(match_manifest_prefix(&ok, host, path));

        // F1 impersonation payloads -> must NOT match
        for bad in [
            "https://api.meshrelay.xyz.evil.com/payments/access/x",
            "https://api.meshrelay.xyzevil.com/payments/access/x",
            "https://evil.com/payments/access/x",
            "http://api.meshrelay.xyz/payments/access/x", // wrong scheme
        ] {
            let u = Url::parse(bad).unwrap();
            assert!(
                !match_manifest_prefix(&u, host, path),
                "must not match: {bad}"
            );
        }

        // userinfo trick (host is really evil.com)
        let u = Url::parse("https://api.meshrelay.xyz@evil.com/payments/access/x").unwrap();
        assert!(!match_manifest_prefix(&u, host, path));

        // path boundary: /api must not match /api-evil
        let host2 = "svc.example.com";
        let u2 = Url::parse("https://svc.example.com/api-evil/x").unwrap();
        assert!(!match_manifest_prefix(&u2, host2, "/api/"));
        let u3 = Url::parse("https://svc.example.com/api/x").unwrap();
        assert!(match_manifest_prefix(&u3, host2, "/api/"));

        // no-trailing-slash manifest path matches a slash-delimited child
        let mcp = Url::parse("https://mcp.execution.market/mcp/tools").unwrap();
        assert!(match_manifest_prefix(&mcp, "mcp.execution.market", "/mcp"));
        let mcpevil = Url::parse("https://mcp.execution.market/mcp-evil").unwrap();
        assert!(!match_manifest_prefix(
            &mcpevil,
            "mcp.execution.market",
            "/mcp"
        ));
    }

    #[tokio::test]
    async fn check_url_target_rejects_ssrf_and_bad_ports() {
        // loopback literal + encoded loopback
        for bad in [
            "http://127.0.0.1/x",
            "http://2130706433/x",                      // decimal 127.0.0.1
            "http://0x7f000001/x",                      // hex
            "http://169.254.169.254/latest/meta-data/", // AWS metadata
        ] {
            let u = Url::parse(bad).unwrap();
            let r = check_url_target(&u).await;
            assert!(
                matches!(r, Err(SecurityReject::DisallowedAddress(_))),
                "must reject {bad}, got {r:?}"
            );
        }

        // disallowed port on a public-literal host
        let u = Url::parse("http://93.184.216.34:6379/x").unwrap();
        assert!(matches!(
            check_url_target(&u).await,
            Err(SecurityReject::Port(6379))
        ));

        // userinfo
        let u = Url::parse("https://a@93.184.216.34/x").unwrap();
        assert!(matches!(
            check_url_target(&u).await,
            Err(SecurityReject::Userinfo)
        ));

        // allowed public literal on 443 passes
        let u = Url::parse("https://93.184.216.34/x").unwrap();
        assert!(check_url_target(&u).await.is_ok());
    }

    /// The hosts that name a metadata, loopback or private target without DNS:
    /// IPv6 literals in brackets, and the names a wildcard-DNS or rebinding
    /// service answers with the address they spell.
    const REFUSED_HOSTS: [(&str, HostRefusal); 13] = [
        ("http://[::1]/", HostRefusal::DisallowedAddress),
        ("http://[::ffff:a9fe:9]/", HostRefusal::DisallowedAddress),
        (
            "http://[::ffff:169.254.0.9]/x",
            HostRefusal::DisallowedAddress,
        ),
        ("http://[::a9fe:9]/", HostRefusal::DisallowedAddress),
        ("http://[64:ff9b::a9fe:9]/", HostRefusal::DisallowedAddress),
        (
            "http://app.169.254.0.9.nip.io/x",
            HostRefusal::SpelledAddress,
        ),
        ("http://10.11.12.13.nip.io/", HostRefusal::SpelledAddress),
        ("http://x-169-254-0-9.nip.io/", HostRefusal::SpelledAddress),
        (
            "http://192.168.40.50.nip.io:8080/",
            HostRefusal::SpelledAddress,
        ),
        ("http://x-0a0b0c0d.nip.io/", HostRefusal::SpelledAddress),
        ("http://fe80--9.sslip.io/", HostRefusal::SpelledAddress),
        (
            "http://01020304.0a0b0c0d.rbndr.us/",
            HostRefusal::RebindingService,
        ),
        ("http://a.1u.ms/", HostRefusal::RebindingService),
    ];

    /// Names that spell a PUBLIC address stay allowed: real listings use them.
    const ALLOWED_HOSTS: [&str; 7] = [
        "https://8-8-4-4.sslip.io/v1/time",
        "https://1.0.0.1.sslip.io/v1/token-check",
        "https://a1b2c3d4e5f60718-9-9-9-9.tunnel.example.com/v1/board",
        "http://x-app.8.8.8.8.nip.io/",
        "http://x-08080808.nip.io/",
        "https://api.example.com/v1/10-0-0",
        "http://[2606:4700:4700::1111]/",
    ];

    #[test]
    fn refuse_host_reads_every_spelling_of_a_disallowed_target() {
        for (raw, want) in REFUSED_HOSTS {
            let url = Url::parse(raw).unwrap();
            assert_eq!(
                refuse_host(&url.host().unwrap()),
                Some(want),
                "{raw} must be refused as {want:?}"
            );
        }
        for raw in ALLOWED_HOSTS {
            let url = Url::parse(raw).unwrap();
            assert_eq!(refuse_host(&url.host().unwrap()), None, "{raw} must pass");
        }
    }

    /// Every host under a tunnelling or wildcard-DNS service of the rules is
    /// not listed, whatever the case or a trailing dot; a domain that only
    /// CONTAINS one of those names, and an IP literal, are not this rule's.
    #[test]
    fn refuse_listing_host_reads_the_agent_uri_lists() {
        use crate::erc8004::agent_uri::{tunnel_domains, wildcard_dns_domains};
        let host = |raw: &str| Url::parse(raw).unwrap();
        for (list, want) in [
            (tunnel_domains(), ListingHostRefusal::Tunnel),
            (wildcard_dns_domains(), ListingHostRefusal::WildcardDns),
        ] {
            assert!(!list.is_empty());
            for domain in list {
                for raw in [
                    format!("https://{domain}/x"),
                    format!("https://svc-1.{domain}/x"),
                ] {
                    let url = host(&raw);
                    assert_eq!(
                        refuse_listing_host(&url.host().unwrap()),
                        Some(want),
                        "{raw}"
                    );
                }
            }
        }
        for (raw, want) in [
            (
                "https://armor-cash-wal-absence.trycloudflare.com/v1/x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://9bb9eaa09c54ff3b-166-0-198-77.serveousercontent.com/x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://SVC.TryCloudflare.COM./x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://q2w3e4r5t6y7u8i9o0p1a2s3d4.srv.us/x",
                ListingHostRefusal::Tunnel,
            ),
            (
                "https://api.50-6-21-132.sslip.io/x",
                ListingHostRefusal::WildcardDns,
            ),
            (
                "https://8-8-4-4.sslip.io/v1/time",
                ListingHostRefusal::WildcardDns,
            ),
            (
                "http://x-app.8.8.8.8.nip.io/",
                ListingHostRefusal::WildcardDns,
            ),
        ] {
            let url = host(raw);
            assert_eq!(
                refuse_listing_host(&url.host().unwrap()),
                Some(want),
                "{raw}"
            );
        }
        for raw in [
            "https://api.example.com/x",
            "https://data-bot.my.id/x",
            "https://trycloudflare.com.seller.example/x",
            "https://notsslip.io/x",
            "https://mytrycloudflare.com/x",
            "https://a1b2c3d4e5f60718-9-9-9-9.tunnel.example.com/v1/board",
            "https://93.184.216.34/x",
            "https://[2606:4700::1111]/x",
        ] {
            let url = host(raw);
            assert_eq!(
                refuse_listing_host(&url.host().unwrap()),
                None,
                "{raw} must pass"
            );
        }
    }

    /// The aggregator follows no redirect to a host the rule refuses, and
    /// still follows one to a public name.
    #[test]
    fn the_aggregator_follows_no_redirect_to_a_refused_host() {
        for (raw, _) in REFUSED_HOSTS {
            assert!(!aggregator_may_follow(&Url::parse(raw).unwrap()), "{raw}");
        }
        for raw in ALLOWED_HOSTS {
            assert!(aggregator_may_follow(&Url::parse(raw).unwrap()), "{raw}");
        }
    }

    /// Refused BEFORE any lookup: a name under `.invalid` never resolves, so
    /// a `ResolutionFailed` would mean the guard asked DNS first.
    #[tokio::test]
    async fn check_url_target_refuses_a_spelled_target_without_dns() {
        for raw in [
            "http://169.254.0.9.svc.invalid/",
            "http://x-10-11-12-13.app.invalid/x",
            "http://[::ffff:a9fe:9]/",
            "http://[::1]/",
            "http://01020304.0a0b0c0d.rbndr.us/",
        ] {
            let url = Url::parse(raw).unwrap();
            let got = check_url_target(&url).await;
            assert!(
                matches!(got, Err(SecurityReject::DisallowedAddress(_))),
                "{raw} must be refused before DNS, got {got:?}"
            );
        }
    }

    #[test]
    fn a_body_never_follows_a_redirect_to_another_host() {
        let origin = Url::parse("https://seller.example/x").unwrap();
        let same = Url::parse("https://seller.example/x/").unwrap();
        let ours = Url::parse("https://facilitator.ultravioletadao.xyz/register").unwrap();
        let body = || Some((reqwest::Method::POST, r#"{"a":1}"#.to_string()));
        for status in [307u16, 308] {
            assert_eq!(
                redirect_hop(status, &origin, same.clone(), body()),
                Some((same.clone(), body())),
                "{status} on the same host keeps the method and the body"
            );
            assert_eq!(
                redirect_hop(status, &origin, ours.clone(), body()),
                None,
                "{status} to another host is not followed with a body"
            );
        }
        for status in [301u16, 302, 303] {
            assert_eq!(
                redirect_hop(status, &origin, ours.clone(), body()),
                Some((ours.clone(), None)),
                "{status} becomes a GET without the body"
            );
        }
        assert_eq!(redirect_hop(300, &origin, same.clone(), body()), None);
        // A GET follows as it always did.
        assert_eq!(
            redirect_hop(307, &origin, ours.clone(), None),
            Some((ours.clone(), None))
        );
    }

    /// A response the connector reached by following a redirect says so --
    /// which host answered, and whether the method survived -- and one that
    /// answered the request as sent carries nothing.
    #[test]
    fn a_followed_redirect_is_marked_with_where_it_ended() {
        let origin = Url::parse("https://seller.example/x").unwrap();
        let other = Url::parse("https://Elsewhere.example/y").unwrap();
        let mark = |current: &Url, sent_body: bool, has_body: bool| {
            let resp = reqwest::Response::from(axum::http::Response::new(""));
            mark_followed(resp, &origin, current, sent_body, has_body)
                .extensions()
                .get::<FollowedRedirect>()
                .cloned()
        };
        assert_eq!(mark(&origin, true, true), None, "a POST answered as sent");
        assert_eq!(mark(&origin, false, false), None, "a GET answered as sent");
        assert_eq!(
            mark(&other, false, false),
            Some(FollowedRedirect {
                host: Some("elsewhere.example".to_string()),
                method_kept: true,
            }),
            "a GET followed to another host"
        );
        assert_eq!(
            mark(&origin, true, false),
            Some(FollowedRedirect {
                host: Some("seller.example".to_string()),
                method_kept: false,
            }),
            "a 303 back to the same URL turned the POST into a GET"
        );
        let same_host = Url::parse("https://seller.example/x/").unwrap();
        assert_eq!(
            mark(&same_host, true, true),
            Some(FollowedRedirect {
                host: Some("seller.example".to_string()),
                method_kept: true,
            }),
            "a 307 on the same host"
        );
    }

    /// Every response `safe_request_with` returns goes through
    /// `mark_followed`. The connector refuses loopback, so no test drives a
    /// real redirect through it; the wiring is checked where it is written.
    #[test]
    fn every_answer_of_the_connector_carries_its_redirect_mark() {
        let src = include_str!("discovery_security.rs").replace("\r\n", "\n");
        let start = src
            .find("async fn safe_request_with(")
            .expect("the connector");
        let end = start + src[start..].find("\n}\n").expect("its end");
        let body = &src[start..end];
        assert_eq!(body.matches("return Ok(").count(), 2, "{body}");
        assert_eq!(body.matches("Ok(mark_followed(").count(), 2, "{body}");
        // With the body the request had at that point: before the hop that
        // would have dropped it, and after every hop followed.
        assert!(
            body.contains("let has_body = body.is_some();")
                && body.contains(
                    "None => return Ok(mark_followed(resp, url, &current, sent_body, has_body))"
                ),
            "{body}"
        );
        assert!(
            body.contains("            sent_body,\n            body.is_some(),\n        ));"),
            "{body}"
        );
    }

    /// The MCP handshake's headers: `accept` naming both answer formats, and the
    /// server's own session id only when it is 1 to 256 visible ASCII characters.
    #[test]
    fn an_mcp_session_id_goes_back_only_when_it_is_a_token() {
        let names = |s: Option<&str>| -> Vec<String> {
            mcp_headers(s)
                .into_iter()
                .map(|(k, v)| format!("{}={}", k.as_str(), v.to_str().unwrap()))
                .collect()
        };
        let accept = "accept=application/json, text/event-stream";
        assert_eq!(names(None), vec![accept]);
        assert_eq!(names(Some("s-123")), vec![accept, "mcp-session-id=s-123"]);
        for bad in [
            String::new(),
            "with space".to_string(),
            "tab\there".to_string(),
            "x".repeat(257),
            "caf\u{e9}".to_string(),
        ] {
            assert_eq!(names(Some(&bad)), vec![accept], "{bad:?}");
        }
        assert_eq!(names(Some(&"x".repeat(256))).len(), 2, "256 is allowed");
    }

    /// Those headers never ride a redirect to another host.
    #[test]
    fn extra_headers_stay_on_the_original_host() {
        let origin = Url::parse("https://mcp.seller.example/mcp").unwrap();
        let headers = mcp_headers(Some("s-123"));
        let same = Url::parse("https://MCP.seller.example/other").unwrap();
        let other = Url::parse("https://elsewhere.example/mcp").unwrap();
        assert_eq!(hop_headers(&origin, &same, &headers).len(), 2);
        assert!(hop_headers(&origin, &other, &headers).is_empty());
    }

    #[test]
    fn aggregator_policy_builds() {
        // Smoke test: the policy constructs without panicking.
        let _ = aggregator_redirect_policy(3);
    }

    fn res(url: &str, ty: &str, payable: bool) -> DiscoveryResource {
        use crate::caip2::Caip2NetworkId;
        use crate::types::{MixedAddress, Scheme, TokenAmount};
        use crate::types_v2::PaymentRequirementsV2;
        let accepts = if payable {
            vec![PaymentRequirementsV2 {
                scheme: Scheme::Exact,
                network: Caip2NetworkId::eip155(8453),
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
            .into()]
        } else {
            vec![]
        };
        DiscoveryResource::new(
            Url::parse(url).unwrap(),
            ty.to_string(),
            "d".to_string(),
            accepts,
        )
    }

    #[test]
    fn curation_check_rules() {
        // good payable https resource
        assert!(matches!(
            curation_check(&res("https://api.example.com/x", "http", true)),
            FilterVerdict::Accept {
                route_template: false
            }
        ));
        // R3: empty accepts on non-facilitator -> unpayable
        assert_eq!(
            curation_check(&res("https://api.example.com/x", "http", false)),
            FilterVerdict::Reject("unpayable")
        );
        // facilitator type may have empty accepts
        assert!(matches!(
            curation_check(&res(
                "https://facilitator.example.com/",
                "facilitator",
                false
            )),
            FilterVerdict::Accept { .. }
        ));
        // R2: private / encoded-IP host
        assert_eq!(
            curation_check(&res("http://127.0.0.1/x", "http", true)),
            FilterVerdict::Reject("private-ip")
        );
        // R2: bare no-dot host
        assert_eq!(
            curation_check(&res("http://gittipstream:8080/tip", "http", true)),
            FilterVerdict::Reject("no-dot-host")
        );
        // R6: template URL accepted but flagged
        assert!(matches!(
            curation_check(&res(
                "https://api.laevitas.ch/api/v1/options/:var1",
                "http",
                true
            )),
            FilterVerdict::Accept {
                route_template: true
            }
        ));
        // R5: bad type
        assert_eq!(
            curation_check(&res("https://api.example.com/x", "weird", true)),
            FilterVerdict::Reject("type")
        );
    }
}
