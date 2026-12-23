# Changelog

## [2.64.4] - 2026-12-23

### ERC-8004

- **`POST /feedback/response` answers the facilitator's own stack services only,**
  like `POST /feedback`: the registry records the sender of a response as its
  `responder`, and on that route the sender is the facilitator. A request
  without an `X-UVD-Stack-Key` the facilitator recognizes is `403`
  `feedback_stack_services_only`, refused before anything is sent. To respond as
  yourself, use `POST /feedback/response/evm/prepare` then `/submit` where a
  FeedbackDelegate is deployed; elsewhere, Solana included, call the registry's
  `appendResponse` from your own wallet.
  - Both routes are one table, `STACK_ONLY_WRITES`, and each refusal carries its
    route's own hint, which now also says what to do on a network without a
    FeedbackDelegate.
  - `GET /config` lists them as `stackIdentities.requiredBy`: without its key a
    stack service is refused there, not only throttled.
  - The refusal is logged the first time and then once every 100, as rejected
    stack keys already are: it spends no per-IP token, so a line per refusal
    would be a log anyone could fill.
  - New tests pin what the gate does not let through: a refusal spends no
    write budget, a task without the writer lease refuses before it forwards,
    nothing opens the routes with no key configured, and every refusal carries
    its hint.
- The README, `/llms.txt`, `/auth.md`, `/skill.md`, the landing page, `/erc8004`,
  the OpenAPI description, `/.well-known/oauth-protected-resource` and the
  route's own `GET /feedback` document stop offering these two routes to
  anyone, and point to the prepare/submit pairs. `/llms.txt` no longer says every
  error carries `code`: depending on the route the code is in `code` or in
  `errorCode`.

## [2.64.3] - 2026-12-23

### ERC-8004

- **`POST /feedback` answers the facilitator's own stack services only.** The
  registry records the facilitator's wallet as the author of a rating written on
  that route, so a request must carry an `X-UVD-Stack-Key` the facilitator
  recognizes; any other is `403` with `errorCode` `feedback_stack_services_only`
  and a hint to the prepare/submit pairs, where the rater signs and is the
  author. The refusal comes first on the write routes: before the per-IP
  budget, the daily write limit, the writer-lease forward and any RPC, so
  nothing is sent.
  - `/feedback/{evm,solana}/prepare` and `/submit`, `/feedback/response`,
    `/register` and the admin routes are unchanged.
  - Execution Market's server sends its key on its own `POST /feedback`
    calls, through the Python SDK (`UVD_STACK_KEY`).
  - Documented in the OpenAPI description of the route, `/auth.md`,
    `/skill.md` and `/llms-full.txt`.

## [2.64.2] - 2026-12-22

### Bazaar and ERC-8004

- `tunnl.gg` joins the tunnelling services of `config/erc8004_agent_uri_rules.json`, with a case
  in the shared corpus: the Bazaar takes no new listing on it (`listing_host_tunnel`) and
  `POST /register` no `agentUri` on it (`agent_uri_tunnel`). The catalog held 56 listings under
  it, all from October 2026; they stay.

### IP allowlist

- The task role's permissions boundary loses the Secrets Manager statement it kept for the
  allowlist's former secret while 2.64.1 rolled out, and `kms:ViaService` no longer names
  Secrets Manager: nothing on the task role reads Secrets Manager. Applied by hand before the
  deploy. `ecs_task_boundary.tftest.hcl` holds it.
- The SSM stub of `ip_allowlist`'s tests answers only a `GetParameter` of the production
  parameter with decryption, so a read without decryption, or of another name, fails the test.
  `the_task_definition_names_the_parameter_under_env_parameter` ties the task definition's
  variable to `ENV_PARAMETER`.

## [2.64.1] - 2026-12-21

### IP allowlist

- **The IP allowlist is read from SSM.** The task re-reads the SecureString
  parameter `UVD_IP_ALLOWLIST_PARAMETER` names (`/uvd/allowlist/home` in
  production, the stack's one list) instead of the Secrets Manager secret, with
  the same rules: a parameter that does not exist is an empty list, a read that
  fails keeps the last list until the third failed read in a row empties it,
  and no address ever reaches a log.
  `UVD_IP_ALLOWLIST_SECRET` is gone.
  - The task role's `IpAllowlistRead` policy and a statement of its permissions
    boundary grant `ssm:GetParameter` on that parameter alone. Its key is
    `aws/ssm`, whose key policy allows decryption through SSM: no KMS grant.
    The boundary is applied by hand before the deploy.
  - `aws-sdk-ssm` 1.106 replaces `aws-sdk-secretsmanager`; nothing in the
    facilitator calls Secrets Manager any more.
  - A test answers the read from a local stub of SSM: the value, a parameter
    that does not exist (`None`), and an access denial (a failing read).

## [2.64.0] - 2026-12-18

### Bazaar

- **Registration and discoverable settlements take no new listing on a host
  under a tunnelling or a wildcard-DNS service.**
  `POST /discovery/register` answers `400` with `errorCode`
  `listing_host_tunnel` (`*.trycloudflare.com`, `*.ngrok-free.app`,
  `*.serveousercontent.com`, ...) or `listing_host_wildcard_dns`
  (`*.sslip.io`, `*.nip.io`, ...) and the `host`. The domain lists are the
  ones `POST /register` applies to an ERC-8004 `agentUri`
  (`config/erc8004_agent_uri_rules.json`), read through
  `discovery_security::refuse_listing_host`.
  - **Neither is a domain a seller holds:** every name under them is free, so
    one registrant can list any number of them, and a listing under one says
    nothing about who answers it tomorrow.
  - **New URL or re-registration alike:** a re-registration of a held URL on
    such a host is refused the same way. A listing already held stays, and its
    probes go out as before.
  - **A discoverable settlement is one more way in.** Its new listing now
    passes what registration checks; until now it skipped every check of the
    URL. The settlement itself is unaffected; only the listing is not made. An
    existing listing still counts the settlement.
  - **Unchanged:** a host that spells a public address on any other domain,
    and a public IP literal. Listings imported from feeds (aggregator,
    crawler) are not judged by this rule.
  - **`srv.us` joins the tunnelling services of the rules,** with a case in
    `tests/fixtures/erc8004_agent_uri_cases.json`. It is an SSH tunnel
    service, and the catalog held 141 listings under it. An ERC-8004
    `agentUri` on it is refused too (`agent_uri_tunnel`).
  - **Documented** in the OpenAPI description of the route, `/llms-full.txt`
    and `/skill.md`.

## [2.63.0] - 2026-12-17

### Alarms

- **Alarms count metrics the facilitator publishes.** Each alarm the
  facilitator raises (`src/alarm.rs`) is published to CloudWatch with
  `PutMetricData`, as the `Events` metric of the `Facilitator/Alarms`
  namespace with one `Alarm` dimension per alarm.
  `terraform/environments/production/alerts-published.tf` builds one alarm
  per name on it, with the threshold and window of the alarm it replaces. The
  log line each alarm writes stays.
  - Publishing is off the request path: an alarm goes on a bounded queue
    (1,024) and a background task publishes the counts at most every 10 s. A
    full queue drops the alarm and logs how many it dropped; a publish that
    fails keeps its counts for the next one.
  - Every task publishes a heartbeat once a minute.
    `alarm-heartbeat-missing` fires after ten minutes without one, missing
    data counting as breaching.
  - The task role may publish to that namespace and no other: the
    `AlarmMetricsPublish` inline policy and a statement of the role's
    permissions boundary, both conditioned on `cloudwatch:namespace`. The
    boundary is applied by hand before the deploy; the deploy applies the
    policy and the alarms.
  - The task sets `ALARM_METRICS_ENABLED=true`; without it nothing is
    published.
  - `receipt_store_failure` stays a metric to read, with an alarm that pages
    nobody.
  - The alarms on log metric filters stay until the new ones have data in
    production. `tests/scripts/test_ci_alarms_read_published_metrics.py` fails
    on a new log metric filter, or a new alarm on one.
  - `aws-sdk-cloudwatch` 1.106 joins the dependencies. The lock adds it and
    three crates it needs (`aws-smithy-cbor`, `aws-smithy-compression`,
    `minicbor`); no other entry moves.

### Logs

- The remaining error logs that carry request text quote it: the v1
  conversion of `/verify` and `/settle`, the NEAR escrow verify and settle,
  and the facilitator's contract-call, invalid-address and other errors.

## [2.62.1] - 2026-12-16

### ERC-8004

- Ethereum Sepolia leaves the ERC-8004 networks. Production configures no
  RPC for it, so every ERC-8004 call there failed with a `500`. A call naming
  it now answers `400` ("ERC-8004 is not supported on network
  ethereum-sepolia"), like any other network without ERC-8004; its registries
  stay deployed. Every published count and list of ERC-8004 networks goes
  from 25 to 24 (14 mainnets, 10 testnets).

### Load balancer

- The HTTPS listener moves to `ELBSecurityPolicy-TLS13-1-2-PQ-2025-09`, the
  post-quantum variant of `ELBSecurityPolicy-TLS13-1-2-2021-06`: the same
  TLS 1.3 and 1.2 ciphers, plus the hybrid `X25519MLKEM768` key exchange for
  a TLS 1.3 client that offers it. A client that does not offer it negotiates
  as before. The deploy applies it: the ECS service depends on the listener,
  so the deploy's targeted apply takes the listener in with it.
  `tests/alb_tls_policy.tftest.hcl` holds the policy.

## [2.62.0] - 2026-12-15

### Escrow lifecycle orders

- **Per-operator enforcement.** `OperatorAddresses` gains a
  `lifecycle_enforced` column. An operator listed there has its `release`
  and `refundInEscrow` refused without an accepted lifecycle order even while
  `ESCROW_LIFECYCLE_AUTH` is `log`. Only an operator of the network's
  `payment_operators` counts, `off` still turns every check off, and
  `enforce` still covers every operator.
  - The column is empty in this release, so nothing changes yet.
  - `/supported` announces the result per `escrow` entry
    (`extra.lifecycleEnforced`, `extra.lifecycleEnforcedVersion: 1`).
  - `GET /settle` lists the enforced operators per network next to
    `escrowLifecycleAuth` (`escrowLifecycleEnforced`).
- **A lifecycle order goes back only when nothing of its send left the
  facilitator.** The send records whether any of its attempts may have put the
  transaction in a node's hands, and only an attempt whose request never left
  does not: a connection refused, a request that could not be built. A
  redirect the RPC answers counts as a request that left, so a connection
  refused at the address it points to does not give the order back: the node
  behind the hop that redirected may hold the transaction. The redirect is
  still followed (an RPC that redirects every request still settles), and a
  node's refusal after one still gives the signer's nonce back. When none
  left (nothing was signed: refused here, or refused by the node at
  estimation; or every request of the send was refused that way), the order's
  nonce goes back and the same request can be sent again; so does the nonce of
  an order refused because the operator owner could not be read. An order hands
  back only its own entry in the replay guard, never one that a later order
  with the same nonce took over once the first one's deadline had passed.
- **A `release` or `refundInEscrow` whose transaction may have left no
  longer invites a retry.** Once a request of the send has left, every answer
  counts as a transaction that may have left, a node's refusal included:
  behind a load balancer the refusal can come from one node while another took
  the transaction. A refusal (`txpool is full`, a signer short of gas,
  `transaction underpriced`), a nonce error, or a lost or garbled answer now
  answers `502` with `error: broadcast_uncertain` and `retryable: false`, and
  the order's nonce stays spent: to try again, check the chain and sign a new
  order (an order's deadline is at most 15 minutes away by default). The
  answer carries `transaction` and `paymentId` when every attempt that may
  have left was the same transaction, and neither when the attempts signed
  different ones. The same answers hold without a lifecycle order. Until now
  `txpool is full` answered `502` with `retryable: true` and
  `Retry-After: 30`, and so did a lost answer (a JSON-RPC internal error after
  the node took the transaction), with or without a lifecycle order. The
  operator's log line still reads the node's answer: a signer short of gas
  logs `FACILITATOR SIGNER CANNOT PAY FOR GAS` with its usable margin, as
  before.
- **A `release` or `refundInEscrow` is never signed again after a nonce
  error.** Once a request of its send may have left, a nonce error answers
  `502 broadcast_uncertain` naming the single transaction, instead of the
  send signing the call again under the next nonce. Every other write keeps
  its nonce retry: what it sends again is an authorization the token refuses
  to carry out twice. The cost: when the nonce error only meant that the
  signer's own count was behind, the call fails once instead of going
  through; the caller reads the chain and signs a new order.
- **Every PaymentOperator transaction is built in one place**
  (`operator_meta_tx`), which refuses to build any call but `authorize`
  without the send's witness: a call that moves escrowed funds and forgets it
  fails before anything is signed. A JSON-RPC answer whose `result` is `null`
  after the node took the transaction keeps the order spent, like any other
  answer that proves nothing.
- `/accepts` never copies `lifecycleEnforced` or `lifecycleEnforcedVersion`
  into a merchant's requirement: like the declared signers, they are read
  from `/supported` only.
- **The shared policy vector is version 2**
  (`tests/fixtures/escrow/lifecycle-declared-signer-vector.json`). It adds
  one case and an `enforce` section: the enforced tables, what `/supported`
  announces under each global mode, and the decision matrix.

### EVM sends

- **A send whose RPC answered `503` or a gateway error is no longer read as
  refused because a later attempt was.** After an HTTP `503` (whatever its
  body) or `429`, or a JSON-RPC error the transport reads as passing (a rate
  limit, `-32055`, `header not found`), the transport sends the same bytes
  again, up to three more times, and the facilitator read only the last
  answer. A `503` from a load balancer or an RPC proxy whose node had taken
  the transaction, with a plain body or with a JSON-RPC error of the proxy's
  own, followed by a refused connection, `txpool is full` or a nonce error on
  the next attempt, was answered as nothing sent: the answer invited a retry,
  `txpool is full` gave the signer's nonce back, and after a nonce error the
  same call could be signed again under the next nonce. Each attempt is now
  read on its own: one the transport sent again counts as possibly delivered,
  unless its answer was a rate limit (HTTP `429`, or a rate-limit JSON-RPC
  error), which no node sees. When one before the last may have delivered the
  bytes, the send answers `502 settlement_unconfirmed` with the transaction's
  hash, keeps the nonce reserved and signs nothing else. The re-sends of the
  same bytes stay. This holds for every write `send_transaction_from` sends:
  `exact`, `upto`, `escrow` and the relayed ERC-8004 feedback.
- **A signer's nonce after a `503` that delivered nothing.** A `503` cannot
  say whether a node took the bytes, so after one the signer's nonce is never
  handed back, even when the next attempt is refused (`txpool is full`) and no
  node took anything. That nonce then stays unused: the signer's next
  transactions take the nonces after it and wait behind it until the
  facilitator trusts the chain's count again: after 120 s without a send from
  that signer, or at the first recount once the two counts have disagreed for
  300 s. A recount follows a failed send or a receipt wait that ran out, and a
  receipt wait is 900 s on Ethereum, so there the nonce can stay unused for up
  to that long. This holds for every write above, `exact` included.

### Deploy

- After the rollout, the deploy job compares the live `/supported` with
  `tests/fixtures/supported-baseline.json` minus
  `tests/fixtures/supported-retired.json`, and warns about every key it no
  longer announces (`scripts/supported_vs_baseline.py`). It never fails the
  job: the build's own tests are the gate, and this reads what production
  answers, which a change outside the build could still alter.

### Tests

- The facilitator container must carry exactly the keys of
  `tests/fixtures/production-facilitator-container.json`, spelled exactly,
  in the secrets test (`ssm_reader.tftest.hcl`) and in the task-environment
  test. The AWS provider matches a container definition's keys by Unicode
  case folding, so a `secrets` or `environmentFiles` key spelled with a long
  s (U+017F) was read by the provider and by none of the assertions; with the
  list, it fails them, and so does any `entryPoint`, `command` or
  `environmentFiles`.
- The task-environment test reads the Dockerfile as Docker does, with its
  continued lines joined: no escape directive, one `ENTRYPOINT` or `CMD` and
  it is `ENTRYPOINT ["x402-rs"]`, no variable name built from an `ARG`, none
  of the variables `/supported` reads, no `.env`.
- `HEDERA_ADMISSIONS_ENABLED_MAINNET` / `_TESTNET` is spelled in one place
  (`chain::hedera::config::admissions_variable`).

## [2.61.0] - 2026-12-14

### exact: Permit2 asset transfer method on EVM

- `/verify` and `/settle` read the x402 v2 `exact` EVM payload whose asset
  moves through Permit2 (`extra.assetTransferMethod: "permit2"`, x402
  Foundation `specs/schemes/exact/scheme_exact_evm.md`): `signature` plus
  `permit2Authorization {from, permitted {token, amount}, spender, nonce,
  deadline, witness {to, validAfter}}`. Such a body answered `400
  invalid_request_body` ("data did not match any variant of untagged enum
  VerifyRequestEnvelope"). Both the spec's request (`paymentPayload` with
  `resource` and `accepted`, beside `paymentRequirements`) and this
  facilitator's own v2 shape (`resource` and `accepted` at the top level) are
  read; the spec's is claimed only on an EVM network and only when its
  `payload` carries exactly `signature` and `permit2Authorization`. Every
  payload shape read before still reads the same; the new one needs
  `permit2Authorization`, which none of them has.
- Verify, before any RPC: network and scheme, the proxy listed on the
  network, the asset on the network's allow-list and Permit2-only, `permitted.token` is the `asset`, `spender` is
  the `x402ExactPermit2Proxy` (`0x402085c248EeA27D92E8b30b2C58ed07f9E20001`),
  `witness.to` is the `payTo`, `permitted.amount` equals the required amount
  and is not zero, `deadline` at least 6 s ahead, `validAfter` not in the
  future, and the EIP-712 `PermitWitnessTransferFrom` signature (Permit2's
  domain) recovering `from` (65 bytes, `v` 27/28, low `s`). Then on chain:
  the proxy has code, the Permit2 nonce is unspent (`nonceBitmap`), the
  payer's allowance to Permit2 and balance cover the amount, and the
  settlement simulates. Refusals are `200 isValid:false` with the reference
  implementations' tokens (`invalid_permit2_spender`,
  `invalid_permit2_recipient_mismatch`, `permit2_amount_mismatch`,
  `permit2_deadline_expired`, `permit2_not_yet_valid`,
  `permit2_token_mismatch`, `invalid_permit2_signature`,
  `permit2_invalid_nonce`, `permit2_allowance_required`,
  `permit2_proxy_not_deployed`, `permit2_simulation_failed`,
  `permit2_invalid_amount`).
- Settle runs the same checks and sends the proxy's `settle(permit, owner,
  witness, signature)` through the `exact` EVM send path (signer rotation,
  nonce manager, gas estimate and the `exact` gas ceiling, writer lease). The
  proxy moves exactly the signed amount to the signed recipient.
- Scope: an EOA signature only (no EIP-1271/EIP-6492 on this path), no gas
  sponsoring extensions (the payer approves Permit2 beforehand), x402 v2 only
  (a v1 body carrying a Permit2 payload is `400 permit2_requires_x402_v2`),
  and only for Permit2-only tokens: a Permit2 payload for an ERC-3009 token is
  `unsupported_asset_transfer_method`.

### CAUD on Polygon

- CAUD (Cloud AUD, 1 CAUD = 1 AUD, `0xB1EF313E3119e13f827E14D7c90E03180ac828ed`,
  8 decimals) joins Polygon's `exact` tokens. It has neither ERC-3009 nor
  EIP-2612, so it is Permit2-only: `/supported` lists it with
  `"assetTransferMethod": "permit2"` (a key absent from every other token),
  only where the `exact` Permit2 proxy is listed and only on the network's
  CAIP-2 entry (x402 v2: the v1 `polygon` entry, which no Permit2 payload can
  pay, keeps its other tokens without it); `/networks.json` carries the same
  `assetTransferMethod` on its entry. An EIP-3009 payload naming it is
  refused before any RPC. The facilitator receipt rail stays ERC-3009 only.
- `upto` takes CAUD on Polygon, where its proxy is deployed: its allow-list
  is the network's, and every `upto` amount (the signed ceiling, the charge,
  the allowance and balance reads, the settle call) is the token's own atomic
  units, so 8 decimals pass through unconverted. A charge above the signed
  ceiling is refused before anything is sent. `/supported` is unchanged for
  `upto` (its kinds list no tokens).
- `upto` screens its payer (`permit2Authorization.from`) and its recipient
  (`witness.to`) against the compliance lists, on verify and on settle (a zero
  charge included) and before anything is asked of the chain, through the
  screening an `exact` EVM payment gets (`Facilitator::screen_evm_payment_parties`,
  audit-logged with the token's symbol and atomic amount). A blocked party
  answers `Address blocked: <reason>` in `upto`'s error shape; lists that
  cannot be read refuse (`Compliance screening unavailable`).
- `upto` reads the Permit2 allowance, the payer's balance and the proxy's code
  through the shared `permit2` module; the move changes none of its answers.

## [2.60.5] - 2026-12-11

### Memory

- Freed heap goes back to the system: a background task calls glibc's
  `malloc_trim(0)` on a blocking thread every `MALLOC_TRIM_SECS` (30 by
  default; `0` turns it off) and logs at info when a trim returns 64 MB or
  more, with the resident memory before and after. A full read of the Bazaar
  catalog peaks near 600 MB and glibc kept what it freed, so each task's
  memory climbed in steps after every reload and never came down, at 1024 MB
  and again at 2048 MB. Replayed on a copy of the production catalog, a round
  of full reads leaves the process at 204 MB with a trim after it instead of
  982 MB; a trim takes about 21 ms. Only on Linux with glibc, which the image
  runs; elsewhere it does nothing.

### Bazaar catalog limit

- A settlement no longer brings a new listing into a full catalog: the
  `DISCOVERY_MAX_REGISTERED` limit now holds for listings registered from a
  discoverable settlement too, as for `POST /discovery/register`.
- The `discovery-catalog-near-limit` alarm stays in ALARM for a day after
  the last hour that breached, instead of alternating with OK every quiet
  hour, and the line it counts changed.

### Logging

- Text a request carries is written to the log escaped: the payload of a
  malformed `/verify`, deserialization errors on `/verify` and `/settle`, the
  errors of the `upto` and escrow schemes, a settle's `Idempotency-Key`, and
  the type a registration submits.
- `/skill.md` and `/llms-full.txt` list `409 catalog_full`, and say which
  hosts registration refuses.

## [2.60.4] - 2026-12-11

### Bazaar catalog memory

- Registrations queued behind each other are saved to the catalog together:
  one read and one write of the stored catalog for the lot, where each
  registration used to read and rewrite all of it.
- A task holds one whole copy of the catalog in flight at a time. A
  registration's read-modify-write and the refresh that follows another
  task's write wait for each other instead of each parsing its own copy side
  by side. Replayed on a copy of the production catalog (7 769 listings), the
  memory a task settles at goes from 982 MB to 761 MB with the hourly
  snapshot running alongside every read, and to 600 MB without it.
- `POST /discovery/register` takes no new URL once the catalog holds
  `DISCOVERY_MAX_REGISTERED` listings (10 000, set in the production task
  and published as `GET /discovery/config` `catalog.maxRegistered`): it
  answers `409` with `errorCode: catalog_full` and the limit. A URL already
  held is still re-registered, and nothing held is removed.
  `DISCOVERY_MAX_RESOURCES` bounds aggregated copies only; a registered
  listing is never evicted, so registrations had no bound. At the rates
  since mid-November the limit lasts between about ten days and a month, so
  a new alarm (`discovery-catalog-near-limit`) fires once the catalog holds
  80 percent of it, and on every refusal at it.

### Bazaar outbound guard

- One rule says which hosts no outbound request may target, checked before
  any DNS lookup, and it is shared by registration, the health prober and
  the aggregator's redirects (`refuse_host`):
  - an IP literal is checked as an address, IPv6 in brackets included
    (`[::1]`, `[::ffff:10.11.12.13]`);
  - a name that spells a private, loopback, link-local or metadata address is
    refused like the address (`10.11.12.13.nip.io`,
    `x-169-254-0-9.nip.io`; on wildcard-DNS services also the hex and
    IPv6 spellings, `x-0a0b0c0d.nip.io`, `fe80--9.sslip.io`);
  - every host under a DNS-rebinding service is refused.
  A name that spells a public address (`8-8-4-4.sslip.io`) registers
  and is probed as before. The import filter, and the retention pass that
  applies it to what is stored, are unchanged: the prober classes a stored
  listing the rule refuses as unprobeable without any lookup, and nothing
  stored is removed for it.
- An IPv6 address that carries an IPv4 one (IPv4-compatible, NAT64
  `64:ff9b::/96`) is checked as that IPv4, like an IPv4-mapped one already was.

## [2.60.3] - 2026-12-01

### /supported

- Escrow and commerce are announced only where the facilitator has the EVM
  provider that settles them, as `upto` already was. Ethereum Sepolia
  (`eip155:11155111`) has the x402r contracts but no provider in production,
  so no escrow payment could settle there; it leaves `/supported`, retired in
  `tests/fixtures/supported-retired.json`. The x402r escrow count is 13
  networks (11 mainnets, unchanged).
- XRPL never names a `feePayer` nor a signer, even with a seed configured:
  the payer signs and pays for its own transaction and the facilitator only
  relays it. Production holds no XRPL seed, so its answer does not change.
- The `signers` description in `/docs` and `skill.md` names every family it
  covers. In 2.60.2 it said EVM and Hedera only, and "never a configured
  address", which NEAR's relayer and Hedera's fee payer are.

### Tests

- The guard that no release drops a network, scheme or token from
  `/supported` without a retirement now checks `/supported` the way
  production builds it: one offline provider per network production builds,
  each provider's own `supported()`, `FacilitatorLocal::supported`, and the
  switches the production Terraform sets (`ENABLE_UPTO`,
  `ENABLE_PAYMENT_OPERATOR`, `ENABLE_ZAMA`, the NEAR escrow, Hedera's
  admissions). It used to rebuild `/supported` from helper functions, and
  missed a provider, a switch or `FacilitatorLocal::supported` dropping a key.
  `X402_GROW_SUPPORTED_BASELINE` grows the baseline from the same view.
- The same view checks that every network announced in production carries
  its signer, that `config/supported_tokens.json` lists the tokens the
  providers publish, and that the served, payments, `upto`, x402r escrow and
  NEAR escrow networks of `config/network_capabilities.json` are the ones
  `/supported` announces. The served networks are those production builds a
  provider for: 44, Ethereum Sepolia no longer among them. Its ERC-8004 entry
  remains listed, as a named exception, though production builds no provider
  for it there.
- The signer check derives the Stellar, Sui and Hedera signers from the key
  or account the test built the provider with, instead of asking the
  provider, and covers Hedera.

## [2.60.2] - 2026-11-30

### /supported

- `signers` names, under each network's CAIP-2 id, the address that signs
  that network's settlements: every EVM network (`eip155:<chainId>`, the
  mainnet key on mainnets and the testnet key on testnets, EIP-55
  checksummed; every key of a network that rotates through several), Solana
  and Fogo (fee payer), NEAR (relayer account), Stellar, Algorand, Sui and
  Hedera (fee payer). Each address is derived at runtime from the key the
  provider was built with, so a rotated key is announced as soon as it signs.
  Until now only Hedera's was published. XRPL in relay mode holds no key and
  publishes none.
- Two CI tests hold the announcement:
  - Every network `/supported` announces a settling scheme on has its signer
    or is a named exception.
  - No release drops a network, scheme or token from `/supported` without a
    retirement. `tests/fixtures/supported-baseline.json` holds every key
    production published at 2.60.1, and `tests/fixtures/supported-retired.json`
    lists what left on purpose (Zama `fhe-transfer`, Celo Alfajores
    `eip155:44787`, and `eip155:333`, HyperEVM testnet's wrong chain id,
    published since 2.39.1 as `eip155:998`). The two older fixtures, 2.40.0
    and the one from before Celo Sepolia, are checked the same way.

## [2.60.1] - 2026-11-29

### Bazaar

- A 402 whose `PAYMENT-REQUIRED` header and body differ only in protocol
  version, in how many offers they repeat or in their order is one price: the
  prober takes it (`priceAdoptedAt`), and `POST /discovery/register` over a
  listed URL verifies against it. The common shape is an x402 v2 header with
  every offer and an x402 v1 body repeating one of them for v1 clients. Until
  now any difference between the two transports blocked both, and the
  listings stayed `conflict` with their old price. A header and a body that
  quote the same offer (scheme, network, asset, payTo) at different amounts
  are still two prices: nothing is adopted and the re-registration answers
  `422 reregistration_live_402_conflict`. The losing transport is still kept
  in `observedTerms.conflict` as evidence.
- Those listings were probed on every tick and never resolved, which left
  their host's other listings without a probe slot. Once they adopt, the
  sweep reaches the rest again.

## [2.60.0] - 2026-11-26

Three things in one release: `upto`, Stellar and Sui as the x402 Foundation
specs define them (`x402-foundation/x402` at `4f3c7851`); Bazaar listings whose
price follows their live 402 and whose seller can re-register their terms,
with the EIP-6492 deployment sponsorship policy in `log` mode; and Execution
Market's lifecycle signer declared for its escrow operators, with `xrpl-rust`
built without its async clients.

### Added

- `upto`: every kind in `/supported` names `extra.facilitatorAddress`, the one
  address that settles on its network (`scheme_upto_evm.md`, "Facilitator
  Address Discovery"): the EVM provider's pinned signer, the address `upto`
  settle requires in `permit2Authorization.witness.facilitator`. A network
  whose provider names no settling address is not offered `upto`.
- Stellar: `/verify` and `/settle` take the spec's payload
  (`scheme_exact_stellar.md`), x402 v2 on `stellar:pubnet` / `stellar:testnet`:
  `{"transaction": "<base64 TransactionEnvelope XDR>"}`. Its one
  `invokeHostFunction` and its payer's one signed entry go through the checks
  the authorization-entry payload goes through, inside a transaction of the
  facilitator's own; the expiration is bounded by `maxTimeoutSeconds`
  (`ceil(maxTimeoutSeconds / 5)` ledgers, plus the reference facilitator's 2
  ledgers of tolerance). `/verify` simulates the transaction settle would
  submit and refuses one the simulation refuses. The Stellar kinds carry
  `extra.areFeesSponsored: true`.
- Sui: `/verify` and `/settle` take the spec's payload (`scheme_exact_sui.md`),
  x402 v2 on `sui:mainnet` / `sui:testnet`: `{"signature", "transaction"}`.
  Sender and coin are read from the transaction, recipient and amount from the
  requirements. The transfer may first merge more of the sender's coins into
  the one it splits (one `MergeCoins` of at most 64 coins, as a wallet holding
  several coins builds it): every merged coin must be the sender's USDC, and
  exactly the required amount must reach `payTo`. The split's coin may be
  transferred as `NestedResult(split, 0)`, the form `@mysten/sui` writes for
  `const [coin] = tx.splitCoins(...)`. Its gas is either sponsored by the
  facilitator, as before, or paid by the sender, which settle then sends with
  the sender's signature alone.
- Both payloads are read from the spec's request (`paymentPayload` +
  `paymentRequirements`) and from this facilitator's v2 request (top-level
  `resource` + `accepted`). The v1 kinds (`stellar`, `stellar-testnet`, `sui`,
  `sui-testnet`) stay in `/supported` next to the CAIP-2 ones.
- Bazaar: the listed price follows the live 402. The health prober reads the
  402 of every listing that is alive about every `DISCOVERY_PRICE_SWEEP_SECS`
  (six hours by default, never under fifteen minutes); when that 402 quotes
  another amount for an offer the listing declares (same scheme, network, asset
  and recipient), a self-registered listing takes the amount, dated by
  `priceAdoptedAt`. Only an amount moves: recipients, networks and assets are
  never taken from a 402, and a copy from a feed keeps its source's amount.
  `DISCOVERY_ADOPT_LIVE_PRICE=false` turns it off. `GET /discovery/config`
  publishes `healthProber.priceSweepSeconds` and `revalidation.adoptLivePrice`.
- Bazaar: `POST /discovery/register` on a URL the catalog already holds
  re-registers its payment terms. The facilitator probes that URL once, with
  the request the listing declares (one request, or two when the first is
  refused as the wrong method or body), and applies the submitted `accepts`
  when the 402 it reads is the URL's own answer about that URL, makes the
  same offers in its header and its body, makes every submitted offer
  (`scheme`, `network`, `asset`, `payTo`) at the submitted amount, and makes
  no offer the listing declares that the submission leaves out. Each offer is
  stored as the 402 makes it, `extra` and `maxTimeoutSeconds` included; the
  description, `metadata` and `extensions` of a re-registration are not read.
  Who is paid never changes: every `payTo` submitted must be one the listing
  already declares. A listing the health prober holds, or a copy from a feed
  (`aggregated`, `crawled`), is not re-registered. One probe per URL per
  `DISCOVERY_REREGISTER_COOLDOWN_SECS` (ten minutes by default, published as
  `registration.reregisterCooldownSeconds`). The answers are under "Changed";
  the rules, in `docs/BAZAAR_DISCOVERY.md`.
- EIP-6492: the deployment sponsorship policy, in `log` mode. Counterfactual
  wallets are still not accepted and nothing is deployed: every EVM `exact`
  signature must be 65 bytes, as before. The policy a sponsored deployment
  would answer to (a list of factories per network and the `exact-deploy` gas
  ceiling) now runs ahead of that rule and records an envelope whose factory
  is not listed; it changes no answer. `EIP6492_SPONSOR_MODE` (`log` by
  default; `enforce` refuses an unlisted factory with
  `eip6492_factory_not_allowed`), `EIP6492_FACTORY_ALLOWLIST` and
  `EIP6492_FACTORY_ALLOWLIST_<NETWORK>`. `GET /config` publishes the values in
  force under `eip6492Sponsorship`; the policy is `docs/EIP6492_SPONSORSHIP.md`.
- Escrow: `OperatorAddresses` declares Execution Market's lifecycle signer
  (`EXECUTION_MARKET_LIFECYCLE_SIGNER`) for Execution Market's operator on
  Base, Ethereum, Polygon, Arbitrum, Celo, Avalanche, Optimism, Monad and Arc.
  The `escrow` kinds of those networks announce it in `GET /supported`
  (`extra.lifecycleSigners`, with `lifecycleSignersVersion` 1), and the
  lifecycle gate reads a `release` or `refundInEscrow` order that key signs
  for one of those operators as `declared_signer`. No other operator and no
  testnet has one. `ESCROW_LIFECYCLE_AUTH` is not changed: the gate keeps the
  mode it runs in, and under `log` the row changes the verdict it records, not
  a decision.

### Changed

- Stellar and Sui compare the paid asset with `requirements.asset` for both
  payloads: on Stellar the contract the authorization entry transfers on, on
  Sui the network's USDC, the coin every spent and merged coin must be.
- Sui reads each spent coin's balance, for both payloads: the coins a transfer
  splits from must hold the required amount between them. A node that does not
  report a coin's balance leaves it to the sender's USDC total, as before.
- Stellar reads the nonce and the expiration ledger the authorization entry's
  signature covers, for both payloads: the replay store and the expiry checks
  key on them, so one signed entry passes the store once.
- An x402 v2 `exact` settle answers `network` with the chain's CAIP-2 id
  (`stellar:testnet`, `eip155:8453`), as the v2 `SettlementResponse` names it;
  an x402 v1 settle answers byte for byte as before. An idempotent replay
  answers the bytes the first settle answered, from the settle cache and from
  the receipt rail's. `SettleResponse` reads either name.
- The debug lines that print the start of a payload field cut on a character.
- `POST /discovery/register` no longer answers every URL already in the
  catalog with one `409`. A re-registration answers `200` with `updated`
  (`true`, or `false` when the listing already carried those terms), or a
  refusal with its own `errorCode`: `409`
  `reregistration_does_not_match_live_402` (with `mismatches` and each
  `liveAmount`), `reregistration_omits_live_offer` (with `omitted`),
  `reregistration_recipient_change`,
  `reregistration_live_recipient_undeclared`, `reregistration_listing_held` or
  `reregistration_feed_copy`; `422` `reregistration_no_live_402` or
  `reregistration_live_402_conflict`; `429` `reregistration_too_soon`, with
  `Retry-After`; and the plain `404` of a URL that is not held, for a listing
  removed while its 402 was being read. A client that read any `409` of this
  route as "already listed" now reads `errorCode`. A first registration
  answers as before and still reads nothing.
- Bazaar: the overlay of observed terms keeps one reading for every listing
  the catalog holds; its configured cap only bounds an overlay larger than the
  catalog. With more listings than the cap, the readings of live listings no
  longer evict one another (`priceFreshness: unknown`).

### Security

- `xrpl-rust` is built without its `helpers` and `json-rpc` features: the XRPL
  chain module talks to rippled through its own `reqwest` client and uses
  `xrpl-rust` for keys, addresses, the binary codec and transaction models
  only. Thirteen packages leave `Cargo.lock` and none enters: `heapless`
  0.6.1, `reqwless`, `embedded-tls`, `embedded-nal`, `embedded-nal-async`,
  `nourl`, `nb`, `buffered-io`, `atomic-polyfill`, `as-slice`, `hash32` 0.1.1
  and `generic-array` 0.12.4 and 0.13.3. `p256` 0.13.2 is built without its
  `ecdh` feature, which only `embedded-tls` enabled; DX402's ECDH is `k256`.
- Not moved: `heapless` 0.8.0 (RUSTSEC-2026-0574 to -0582, fixed in 0.9.4)
  stays in the build through two dependencies of `xrpl-rust` itself:
  `embassy-sync` 0.6.2, which it requires up to its latest stable release
  (1.3.0), and `embedded-websocket-embedded-io` 0.1.0, which its `std` feature
  turns on. Inside `xrpl-rust` both are used only by its client modules, which
  are no longer compiled.

### Not covered

What the specs describe and these payloads do not take yet:

- Stellar: authorization entries signed under CAP-71's
  `sorobanCredentialsAddressV2` (the pinned `stellar-xdr` 21.2.0 does not decode
  them), and payers that are contracts (`C...`) rather than accounts.
- Sui: coin types whose package is written short (`0x2::sui::SUI`) are not
  read; no `extra.gasStation` is offered.
- The settles of the other schemes (`upto`, `escrow`/`commerce`, NEAR
  `escrow`) answer `network` as they did.

## [2.59.2] - 2026-11-20

Two dependency moves that take advisories out of the build. Behavior does not
change.

### Security

- `utoipa` 5 -> 6 and `utoipa-swagger-ui` 9 -> 10, which removes the `zip`
  3.0.0 build dependency; `zip` moves to 9.0.5 (RUSTSEC-2026-0548) and `libc`
  0.2.182 -> 0.2.186. `GET /api-docs/openapi.json` and `/openapi.json` are
  byte-identical with `ENABLE_ZAMA` off and on; the Swagger UI embedded in
  `/docs` moves from 5.17.14 to 5.32.6.
- The AWS SDK clients (`aws-sdk-s3`, `aws-sdk-dynamodb`,
  `aws-sdk-secretsmanager`) no longer compile in the SDK's legacy HTTPS
  connector (hyper 0.14 + rustls 0.21): `default-features = false` with
  `default-https-client`, `rt-tokio` and, on S3, `sigv4a`. Every client is
  built with `BehaviorVersion::latest()`, which already used the hyper 1.x /
  rustls 0.23 client, so the connector that sends requests does not change.
  `rustls` 0.21 / `rustls-webpki` 0.101 remain through Solana 2.x and Sui's
  git dependencies.

## [2.59.1] - 2026-11-19

Dependencies with a high advisory and a fix inside their own major version
move up in `Cargo.lock`.

### Security

- `quinn-proto` 0.11.14 -> 0.11.19 (GHSA-4w2j-m93h-cj5j / RUSTSEC-2026-0185,
  RUSTSEC-2026-0338, -0339, -0340, -0342, -0523, -0524).
- `rmcp` 3.2.0 -> 3.11.0 (RUSTSEC-2026-0461, -0457, -0462), the transport of
  `POST /mcp`.
- `aws-smithy-json` 0.61.9 and 0.62.5 -> 0.62.7 (GHSA-8ffr-xgwf-xj56), through
  `aws-sdk-s3` 1.119.0 -> 1.124.0 and `aws-smithy-runtime-api` 1.11.6 -> 1.12.3;
  `aws-smithy-types` 1.4.6 -> 1.9.0 and `aws-smithy-checksums` 0.63.12 -> 0.64.8
  ride along. No `Cargo.toml` requirement changes.
- Not moved, because the fix is a major version away: `zip` 3.0.0 (a build
  dependency of `utoipa-swagger-ui` 9, fixed with `utoipa-swagger-ui` 10 and
  `utoipa` 6), `rustls-webpki` 0.101.7 / 0.102.8 and `rustls` 0.20.9 / 0.21.12
  (the AWS SDK's legacy HTTPS client, Solana 2.x, Sui's git dependencies).
  `mysten-metrics` comes from Sui's git repository, not from the crates.io
  package the advisory names.

## [2.59.0] - 2026-11-18

One release for 2.57.7 (Algorand, below), 2.57.8, 2.58.0 and 2.59.0.

### EVM

- Every EVM transaction the facilitator pays for is held to a gas ceiling for
  its kind of call and network (`src/chain/gas_ceiling.rs`, published in
  `GET /config` as `evmGasCeilings`, overridden by
  `EVM_MAX_GAS_<CALL>_<NETWORK>`). An estimate above it is refused before a
  nonce is reserved (`400 gas_over_limit`); a call that could not be
  estimated is sent with the ceiling as its gas limit. The EIP-7702 relays
  are covered. Ethereum `exact` settles are held to 250000.
- A v2 body whose `paymentPayload.accepted` names another scheme, network,
  asset, amount or payTo than `paymentRequirements` is refused with
  `400 accepted_payment_requirements_mismatch` and the `field`. The
  payment is checked against the seller's requirements. The `upto` witness
  recipient and the `escrow` `paymentInfo.receiver` are held to the
  seller's `payTo`.

### Removed

- The x402r `refund` extension (DepositRelay). Its contracts were removed
  upstream in January 2026; refundable payments use the `escrow` scheme.
  `/verify` and `/settle` with `paymentPayload.extensions.refund` answer
  `400 refund_extension_retired` without touching the chain.
  `ENABLE_ESCROW` is gone.

### Solana

- A smart-wallet payment (transfer found in the simulation's inner
  instructions) settles only if the transaction that landed paid payTo the
  price; otherwise `success: false`,
  `settlement_landed_without_payment`.
- `/verify` requires every signature but the fee payer's to be present and
  valid.
- Settlement account: the credit that counts is the one to the account the
  `settleSecretKey` controls, the sweep moves the full price or nothing,
  and the replay claim is taken after verification.

### Configuration

- `ENABLE_SETTLEMENT_ACCOUNT=false` in production: the Solana/Fogo
  settlement-account path is off (held by
  `tests/switched_off_paths.tftest.hcl`). With it off, a settlement-account
  payment is refused.
- ERC-8004: daily write limit of 100 on the networks with an EIP-7702 relay
  (base, polygon, arbitrum, optimism, celo, bsc, monad, base-sepolia), and a
  gas ceiling of 1000000 per write on every EVM ERC-8004 network without a
  built-in one.

## [2.57.7] - 2026-11-17

Algorand: the fee transaction the facilitator signs pays only the
facilitator itself, its fee is capped by the size of its group, and
`/verify` checks the payer's authorization. The transactions the known
clients build (`uvd-x402-sdk` TypeScript and Python, `@x402/avm`) still
verify and settle.

### Fixed

- The fee transaction (index 0), which the client builds and the
  facilitator signs, must be a payment to the facilitator's own address, as
  every known client sends it and the official facilitator requires: another
  receiver is refused with `Fee transaction receiver mismatch`. Its note is
  empty, `x402-fee-payer`, or the one `@x402/avm` writes, `x402-fee-payer-`
  followed by the 13 digits of `Date.now()`; any other note is a forbidden
  field (`note`).
- Its fee is capped at 5_000 microAlgos per transaction in the group, the
  official facilitator's cap (10_000 for the two-transaction group the
  clients send, which set 2_000), instead of a flat 100_000. A group of more
  than 16 transactions, which algod refuses, is refused first.
- `/verify` and `/settle` check that the transfer is authorized by its
  sender: a signature of the sender's key, a multisignature of the multisig
  account it is (at most 255 keys), or a logic signature of that account,
  its own program's or one the sender delegated with its signature (the
  program is not run). A logic signature delegated with a multisignature,
  which algod refuses since consensus v41, is refused. An authorization that
  does not verify answers `invalid_signature`.
- `/settle` applies all of the above before it claims the group in the
  replay store, signs or broadcasts anything.

### Tests

- `replay_verify_tests` (`src/chain/algorand.rs`) holds each refusal on
  `verify` and on `settle`: the fee transaction to another receiver, with a
  note no client writes, above the cap of its group, in a group of 17, and
  thirteen authorizations the sender did not give or algod refuses
  (signature, multisignature and logic signature); and that `verify`
  accepts the notes clients write, the fee at each cap, a group of 16, and
  six authorizations of the sender.
- `tests/fixtures/algorand/`: the groups `uvd-x402-sdk` 2.116.0 (npm),
  `uvd-x402-sdk` 0.114.0 (PyPI) and `@x402/avm` 2.31.0 build, run against a
  local algod (the README there says how; the published Python
  `build_atomic_group` raises before it returns, so its file holds the
  transactions it builds). `verify` and `settle` accept each one, and the
  group id the client computed holds over the transactions as `/settle`
  re-encodes them for the broadcast.

## [2.57.6] - 2026-11-15

Native Hedera: one `success: true` per transaction id.

### Fixed

- `/settle` answers `success: true`, or `502 settlement_unconfirmed` with the
  transaction, only to the settle whose own bytes they are: the one that
  reserved the payment and co-signed it, or one that took over bytes another
  settle left, found no outcome for them and sent them itself. Any other
  settle of the same transaction answers `200` with `success: false` and
  `errorReason: "transaction_already_submitted"`, without a `transaction`,
  and sends nothing: one that finds it recorded as confirmed, one that finds
  another settle holding it, and one that takes over bytes another settle
  left and finds their outcome (which it still records), can no longer send
  them, or cannot record them as submitted before sending. A settle repeated
  after `502 settlement_unconfirmed` gets this answer unless its own send is
  the one that settles the transaction; the id that `502` carried is the one
  to look up, and the transaction is gone only once its validity window has
  passed and the chain does not have it. A retry that carries the
  `Idempotency-Key` of the settle that succeeded gets that answer back
  instead.
- A settle's read before it sends bytes another settle left, the recovery's
  check before it sends, and the portable receipt's read of a pending payment
  always ask the Mirror Node: the consensus receipt query, which retries
  while the nodes answer `RECEIPT_NOT_FOUND`, takes at most half of their
  3 s.
- Unchanged: a transaction that failed on chain answers its consensus status
  with its id, and a transaction id bound to another intent is refused.
- `docs/settle-errors.md`, `/skill.md` and `/docs` describe
  `transaction_already_submitted`, the one answer with neither
  `retryable: false` nor a `transaction` that does not mean "nothing was sent".

### Tests

- `src/chain/hedera/tests.rs`: a new payment (the official client's vector,
  dated now and signed again) settles once; a settle repeated after it; two
  and four settles of it at once; a settle that read the record before
  another settle confirmed or failed it; the retry of a settle that stopped
  before sending; settles that take over bytes another settle left, valid or
  expired, with their outcome on chain, showing late, missing, or not
  recordable; a write before a send that fails; a record another settle
  holds; a repeat of a payment that failed on chain; and a transaction id
  bound to another intent. Against an in-memory table with the settlement
  table's conditional writes, a Mirror Node on a local port and consensus
  nodes on closed local ports.

## [2.57.5] - 2026-11-15

Sui: settles are idempotent per signed transaction, and the payer's signature
is verified.

### Fixed

- `/verify` and `/settle` verify the payer's signature over the transaction
  with `verify_secure`, against the intent a Sui wallet signs. A signature
  that does not verify is `invalid_signature`, before any read or send.
- `/settle` claims the transaction's digest in the facilitator's shared claim
  store (`NONCE_STORE_TABLE_NAME`, the store Stellar's and Algorand's settles
  and Solana's settlement-account sweep claim in) before anything is sent, and
  keeps the claim 7 days (`SETTLE_CLAIM_TTL_SECONDS`). A settle of a
  transaction that another settle already took, or that the chain already
  holds executed, answers `success: false` with
  `errorReason: "transaction_already_submitted"` and sends nothing. The claim
  is given back when nothing executed (the chain refused the transaction, or
  no endpoint took it) and kept when the outcome is final or unknown, so a
  settle repeated after `502 settlement_unconfirmed` answers
  `transaction_already_submitted` too (on EVM the token refuses a repeated
  authorization): the digest that `502` carried is the one to look up. A
  claim store that cannot take the claim fails closed: nothing is sent.
- `/settle` reads the transaction's owned inputs, as `/verify` does: past the
  claim, a transaction whose inputs moved on is refused as `/verify` refuses
  it, before anything is sent.
- `docs/settle-errors.md` and `/skill.md` describe `transaction_already_submitted`.

### Tests

- `src/chain/sui.rs`: two settles of one transaction at once on two tasks
  sharing the claim store, a settle repeated after a payment (also once the
  inputs moved on, and for another resource), a transaction the chain already
  executed, which outcomes give the claim back, claim stores that cannot read
  or take a claim, and forged, misdirected and foreign-key signatures (every
  scheme a `Signature` carries), all against the scripted gRPC node.
- `src/chain/sui/rpc.rs`: a digest known before anything was sent, with or
  without a verdict, on the first endpoint or a later one, is
  `AlreadyExecuted`; an answer about another transaction is skipped.

## [2.57.4] - 2026-11-15

Sui: `/verify` and `/settle` work again. Every public Sui node stopped serving
JSON-RPC (`fullnode.*.sui.io` answer `-32601`, `sui-rpc.publicnode.com`
answers `-32000`), and the facilitator spoke nothing else, so no Sui payment
could be verified or settled. The client now speaks the fullnode gRPC API
(`sui.rpc.v2`, Mysten's `sui-rpc` crate) over a list of endpoints with
fallback. Transactions are still decoded, validated and signed as before.

### Fixed

- `RPC_URL_SUI` / `RPC_URL_SUI_TESTNET` take one gRPC URL or several,
  comma-separated, tried in order. Unset or without a usable URL, the defaults
  are two public endpoints per network: `fullnode.{mainnet,testnet}.sui.io:443`
  and `sui-grpc.publicnode.com:443` / `sui-testnet-grpc.publicnode.com:443`.
- A read that fails on one endpoint is asked of the next. An execution is sent
  to an endpoint only after that endpoint answered a lookup of the
  transaction's digest; a refusal from the chain is final and never sent
  elsewhere; an execution whose outcome is unknown is looked up on the other
  endpoints before the same signed bytes are sent again, and ends as
  `502 settlement_unconfirmed` with its digest if no endpoint reports its
  effects.
- No new send starts once one execution timeout (60 s) has passed since the
  first: the endpoints are asked about the digest instead. A door refusal
  after a send (`Unimplemented`, `PermissionDenied`, `Unauthenticated`) is also
  looked up on every endpoint before the answer is "nothing was sent".
- The facilitator sponsors a gas price of at most 10,000 MIST and a gas budget
  of at most 50,000,000 MIST (0.05 SUI) (`MAX_SPONSORED_GAS_PRICE`,
  `MAX_SPONSORED_GAS_BUDGET`). The client writes `gas_data` and the
  facilitator signs it as the gas owner: uncapped, one settle could spend the
  whole sponsor wallet. The reference price is 100 on mainnet and 1,000 on
  testnet, and the facilitator's own settlements needed about 4,150,000 MIST up
  front (measured 2026-11-15).
- A sponsored transaction that executed but failed on chain (its split or
  transfer aborted) settles as `success: false` with its digest, as a reverted
  EVM transfer does. Before, the effects' status was not read and the answer
  was `success: true`.
- Errors that reach the caller name an endpoint by its position in the list,
  never by host. A list in which tonic can use no URL falls back to the public
  defaults instead of leaving Sui off.
- The spent coin is read from the chain and must be a `Coin<USDC>` owned by
  the payer's address; the balance check counts the payer's USDC coin objects
  (not the address balance). The JSON-RPC check looked for the coin in one
  page of 50 coins and refused a coin past it.
- The balances Lambda reads Sui over gRPC-web from the same endpoint list,
  then over GraphQL (`graphql.{mainnet,testnet}.sui.io`).

### Tests

- `src/chain/sui/rpc.rs`: the endpoint list, the classification of execution
  errors, the fallback of reads and executions against a scripted gRPC node
  (`src/chain/sui/stub.rs`), and one test holding the task definition, the
  Lambda, `.env.example` and the Lambda's defaults to the code's endpoint list.
- `sui_endpoints_live_smoke` (ignored): a read-only measurement of every
  configured endpoint before a deploy.
- `tests/scripts/test_sui_balances.py`: the Lambda's Sui reads, offline.

## [2.57.3] - 2026-11-14

Algorand: `/verify` and `/settle` hold the atomic group to a stricter shape
before the facilitator signs its fee transaction. A group whose fee
transaction is a zero-amount payment without a lease, with the payment at
index 1 or above, verifies and settles as before.

### Fixed

- The fee transaction (index 0), which the client builds and the facilitator
  signs, may only be a payment of zero microAlgos with no lease: another
  transaction type is refused with `Fee transaction must be a payment
  transaction`, an amount or a lease as a forbidden field (`amount`,
  `lease`). Its receiver stays free. The checks it already passed (sender,
  fee cap, `rekey_to`, `close_remainder_to`) are unchanged.
- `paymentIndex` 0 is refused: index 0 is the fee transaction, and the
  payment must be at index 1 or above.
- `/settle` applies both before it claims the group in the replay store,
  signs or broadcasts anything.

### Tests

- `replay_verify_tests` (`src/chain/algorand.rs`) holds each refusal on
  `verify` and on `settle`, and a control that a group `settle` accepts is
  claimed and reaches algod's broadcast.

## [2.57.2] - 2026-11-11

The NEAR `escrow` scheme relays to Arras v2 on NEAR mainnet as well,
`v2.arras-escrow.near`, next to v1. No production code changes.

### Configuration

- Production (`terraform/environments/production/main.tf`) sets
  `NEAR_ESCROW_CONTRACTS_MAINNET=v1.arras-escrow.near,v2.arras-escrow.near`.
  v2 was deployed on 2026-11-08 with every key of its account deleted (the
  Arras repository's `docs/EVIDENCE.md`), the condition 2.54.1 set for it to
  join. Testnet stays on `arras-v1b-1101.testnet` alone, and the operator on
  `em` alone. Once deployed, `/supported` lists both contracts in
  `extra.nearEscrow.contracts` on `near` and `near:mainnet`.
- v1's `msg` is a valid v2 `msg` with the same `paymentId`, so the contract a
  payer signs to picks the escrow; each contract is judged on its own views,
  and its lifecycle is gated by its own capturers
  (`get_operator("em").capturers`). v1's requests are unchanged.
- The facilitator relays only v1's 9-key `msg`: v2's optional
  `dispute_deadline` and `operator_ticket` are refused
  (`near_escrow_msg_invalid`). An operator with a `ticket_pubkey` on v2
  therefore refuses every payment relayed this way (v2's `E53`): the token
  refunds the payer, and the relayer pays the gas. Without the ticket, v2
  stands as v1 does toward anyone filling `em`'s TVL caps or its sponsorship
  pool, a pool funded with 0.1 NEAR at deploy (v1's: 0.5).
- The payer's storage (`E14`) is judged before relaying on `arras-v1` alone:
  on v2, a payer whose NEP-145 balance on the escrow and the operator's
  sponsorship both fall short passes `/verify`, is relayed, and v2 refuses
  it on chain (refunded, `success: false`).
- A v2 payment in `Disputed` or `Resolved` (states v1 does not have) passes no
  `release`, `refund` or `reclaim`: `near_escrow_payment_not_open` once the
  call's other guards pass, as v2 refuses them (`E22`). v2's own methods
  (`open_dispute`, `resolve_dispute`, `authorize_from_budget`, ...) are not
  relayed.
- The payment id does not name the contract: the same id can exist on v1 and
  on v2. A client keys its payments by contract and id.

### Tests

- `tests/near_escrow.tftest.hcl` holds the new mainnet list, exactly.
- `arras_v2_takes_the_v1_msg_and_has_its_own_capturer` and
  `a_disputed_or_resolved_arras_v2_payment_is_not_relayed`
  (`src/chain/near/escrow/tests.rs`) run the provider against a node answering
  v2's views as `escrow-v2` serializes them, a 19-field `Payment` included.

## [2.57.1] - 2026-11-07

Robinhood Chain mainnet (`robinhood`, chain 4663) settles on QuickNode's
private RPC instead of the public `rpc.mainnet.chain.robinhood.com`: the
owner's rule is the private endpoint, never a public one. No change to the
facilitator's code; the balances Lambda changes.

### Configuration

- The task definition reads `RPC_URL_ROBINHOOD` from the SSM SecureString
  `/facilitator/rpc-mainnet/robinhood`, the copy of the `robinhood` key of the
  `facilitator-rpc-mainnet` secret, on the key behind
  `alias/facilitator-bazaar-admin-token` like every other `/facilitator/`
  parameter (`terraform/environments/production/secrets.tf`,
  `mainnet_rpc_secrets`). Its plain `environment` entry with the public
  endpoint is gone from `main.tf`. The execution role's grant already covers
  it (`ssm:GetParameters` on `/facilitator/*`, `kms:Decrypt` through SSM on
  that alias): no IAM change.
- **The parameter has to exist before the merge**, not only before the
  deploy: any manual "Run workflow" on `main` ships everything merged since
  the last release, and ECS does not start a task whose `valueFrom` names a
  parameter that is missing -- for every network, not just Robinhood.
- `RPC_URL_ROBINHOOD_TESTNET` stays in `environment` on the public testnet
  endpoint: we have no private Robinhood Chain Testnet endpoint.
- The facilitator has no built-in default for `RPC_URL_ROBINHOOD`: with the
  variable absent `EvmProvider::from_env` skips the network
  (`src/chain/evm.rs`); it never falls back to the public endpoint.
- The balances Lambda reads Robinhood mainnet from the same secret key (or
  `RPC_URL_ROBINHOOD`) alone, with no public fallback: without it, or with the
  private RPC down, Robinhood's balance is null -- not measured -- instead of
  read from the public endpoint (`lambda/balances/handler.py`). The other
  mainnets keep their public fallback for now. The landing and `/networks`
  keep the public endpoint for their in-browser reads: a private URL there
  would be published.
- The balances Lambda logs a failed read with the RPC's host alone, never the
  first 50 characters of its URL, which on a short host reach the key in the
  path, and with the error's type (and an HTTP error's status) instead of its
  text: urllib and http.client quote the URL, or the piece they reject, key
  included (every network, not just Robinhood).
- `terraform/environments/production/tests/ssm_reader.tftest.hcl` holds the 46
  secrets, no variable in both `environment` and `secrets`, the public mainnet
  endpoint in no `environment` value, and the testnet's in `environment`.
  `tests/scripts/test_robinhood_balances.py` holds the Lambda's Robinhood
  mainnet to its private RPC alone (not measured without it or with it down,
  never the public endpoint; the secret key before `RPC_URL_ROBINHOOD`), the
  testnet public alone, and a log line with no piece of the URL past its host
  (credentials, a space in the path, a scheme-less value, an HTTP error).
  The tftest also holds the testnet's value, not only its name.

## [2.57.0] - 2026-11-05

- **Escrow lifecycle orders: a declared lifecycle signer per operator** (role `declared_signer`). `OperatorAddresses` gains a `lifecycle_signers` column (operator -> signer, per network), **empty on every network**: no address is declared in this release, so every existing role and verdict is unchanged. A row is in force only if its operator is one of that network's `payment_operators`, its signer is not the zero address and its operator has no second row; anything else grants nothing (`OperatorAddresses::lifecycle_signer_map`), and `every_declared_lifecycle_signer_is_valid_for_its_own_network` keeps such a row out of the table. Arc, Arc testnet and Robinhood Chain, which share their addresses, now each have their own arm, so a signer is declared for one network at a time; `no_lifecycle_signer_is_declared_on_both_a_testnet_and_a_mainnet` and `no_test_key_of_the_shared_vector_is_ever_declared` (the vector's keys are public) hold the table from here on. Declaring, rotating or revoking a signer is a pull request to that table (README, "Escrow PaymentOperators").
- `lifecycle_auth::pre_evaluate` admits the declared signer of `(network, paymentInfo.operator)` for `release` and `refundInEscrow` (refund before `authorizationExpiry` included) **after** the deadline, the signature and the nonce are checked and **before** the operator owner is read: a local check, so an owner RPC that is down does not refuse it, and no owner read is made. Payer, receiver, payer-after-expiry and operator owner keep their rules and labels. An accepted order now logs its `role` (`declared_signer` among them); the `unauthorized_role` detail names the declared signer among the roles it lacks. `ESCROW_LIFECYCLE_AUTH` and its production value (`log`) are untouched.
- `GET /supported`: every x402r (EVM) `escrow` kind carries `extra.lifecycleSigners` (the network's declared signers, operator -> signer, lowercase addresses; `{}` when none; the same map on every escrow kind of the network) and `extra.lifecycleSignersVersion` (`1`), generated from the same map the gate reads. Both fields are absent from every other kind (`commerce`, `exact`, `upto`, the NEAR `escrow` kind), and absent altogether on a facilitator older than this one, which is how a reader tells "no declared signer" from "no announcement". Everything the escrow kinds published before is byte for byte the same. `POST /accepts` does not copy either field into a requirement: the announcement is read from `GET /supported` only.
- The shared policy vector `tests/fixtures/escrow/lifecycle-declared-signer-vector.json` (26 cases: declared signer on release and early refund, with the owner RPC up and down, the Arc capturable amount, another operator, another chain with the same operator address, another key, an absent, revoked, invalid or ambiguous declaration, signatures over another chain or amount, a forged signer claim, replay, expiry, and the existing roles), with test keys derived from public seeds and digests and signatures computed by eth_account (`scripts/lifecycle_declared_signer_vector.py`, `--check` to verify). The generator is deterministic and the file's SHA-256 (LF) is pinned (`lifecycle_vector::FIXTURE_SHA256`, `648acb9f…3e34`); Execution Market's lifecycle signer is to load the same file and compare the same digest. Tests: `the_shared_vector_is_the_pinned_bytes`, `the_shared_vector_keys_digests_and_signatures_match_this_implementation`, `the_shared_vector_policy_matrix`, `the_shared_vector_through_the_gate`, `a_declared_signer_is_bound_to_its_operator_and_network`, `the_lifecycle_signer_announcement_is_the_table`, `supported_announces_no_lifecycle_signer_with_its_version`, `no_lifecycle_signer_is_declared_yet`, `a_lifecycle_signer_row_for_a_foreign_unknown_or_repeated_operator_grants_nothing` and `the_lifecycle_signer_announcement_never_lands_in_a_requirement`.

## [2.56.0] - 2026-11-04

- ERC-8004 identity and reputation on Robinhood Chain (`robinhood`, chain 4663) and Robinhood Chain Testnet (`robinhood-testnet`, chain 46630), using the canonical registries: identity `0x8004A169…a432`, reputation `0x8004BAa1…9b63` and validation `0x8004Cc84…AB58` on mainnet; `0x8004A818…BD9e`, `0x8004B663…8713` and `0x8004Cb1B…4272` on testnet. All six were read on 2026-11-04 (`eth_getCode`, `eth_call`, `eth_getStorageAt`) against `rpc.mainnet.chain.robinhood.com` and `rpc.testnet.chain.robinhood.com`: 130-byte proxies with `getVersion()` = `2.0.0`, identity and reputation on the EIP-1967 implementations Base and Base Sepolia run. The identity registry has the shape the owner lookup assumes everywhere else (`totalSupply()` reverts, ERC-721 but not Enumerable; highest agent id ~20.8k on mainnet and 301 on testnet at 17:20Z) and Multicall3 is deployed on both. Every ERC-8004 route (`/identity`, `/reputation`, `/register`, `/feedback`, `/feedback/response`, `/feedback/revoke`, the `supportedNetworks` of `GET /feedback` and `GET /register` and of each "not supported" error) now accepts both, under their v1 names; the set grows from 23 to 25 networks (14 mainnets + 11 testnets).
- Gas is ETH. The writes take the path ERC-8004 writes take on every EIP-1559 chain (`send_call_estimated`, priced by alloy's filler, the wallet's default signer), on the same provider and nonce manager that settle USDG there, and are held to the gas ceiling below. No infrastructure change: production already sets `RPC_URL_ROBINHOOD` and `RPC_URL_ROBINHOOD_TESTNET`.
- A gas ceiling per ERC-8004 transaction on Robinhood Chain (`src/erc8004/max_gas.rs`): 1,000,000 gas on `robinhood` and on `robinhood-testnet`, which covers a `register` with 1 KiB of metadata and a rating with short tags as estimated there on 2026-11-04. `ERC8004_MAX_GAS_<NETWORK>` overrides it; a value that is not a whole number from 21,000 to 30,000,000 is ignored with a warning, so no variable removes a ceiling. In `send_call_estimated`, the path of every ERC-8004 transaction the facilitator signs as itself, a transaction estimated above it is refused before a nonce is reserved and before the write keeps its daily slot: a write refused that way before it sent anything answers `400` with `errorCode` `erc8004_gas_over_limit` on `/register` (and on its async job), `/feedback`, `/feedback/response` and `/feedback/revoke`; a registration's delivery refused that way is handled as a delivery that did not go out. A transaction whose gas could not be estimated is sent with the ceiling as its gas limit. `GET /config` publishes the ceilings the process holds (`erc8004DailyWriteCap.maxGasPerWrite`). The other 23 networks have no ceiling and send as before.
- `/settle` on Robinhood: a payment whose requirements carry the `8004-reputation` extension now gets a `proofOfPayment` in the response, as on the other ERC-8004 networks (one `eth_getBlockByNumber`, bounded at 2 s, when the receipt's logs carry no `blockTimestamp`). Settles without the extension are unchanged.
- The built-in daily ERC-8004 write limit for `robinhood` and `robinhood-testnet` is 100, like Arc's: neither has measured write traffic yet. `ERC8004_DAILY_WRITE_CAP_ROBINHOOD` / `_ROBINHOOD_TESTNET` override it. The daily limit bounds how many writes are served, not what they cost: the ceiling above bounds each transaction, and one write can send more than one (a registration sends its mint and its delivery, and a retirement when the delivery fails), so the most one UTC day of writes can cost on either network is the daily limit x the transactions per write x the ceiling x the gas price.
- Relayed (EIP-7702) feedback stays unavailable on both: Execution Market has deployed no `FeedbackDelegate` on Robinhood Chain. No `upto` or Permit2 change.
- x402r `escrow` and `commerce` on Robinhood Chain mainnet (`robinhood`, not its testnet), on the canonical commerce-payments v1.0.0 set Arc runs, at the same addresses: AuthCaptureEscrow `0xBdEA0D1b…0cff`, ERC3009PaymentCollector `0x0E3dF951…7757`, ProtocolFeeConfig `0xBe2d2461…15Bc`, PaymentOperatorFactory v1.0.2 `0xc24153B7…2716`, RefundRequestFactory `0xe971C674…CEFC`, and Execution Market's PaymentOperator `0x0258472A…Fd9D` (the factory's `computeAddress` of the same configuration as on Arc). Robinhood joins `ESCROW_NETWORKS` and `CANONICAL_V1_NETWORKS` (13 → 14 escrow networks), so it takes the generation-D path Arc takes: `authorize` with the payer's EOA signature over `ReceiveWithAuthorization`, `release` as `capture`, `refundInEscrow` as `void`, the operator announced and accepting new authorizations only once its self-check verified it, every operator write from the pinned signer; no `charge`. The token is USDG, whose static EIP-712 domain (`Global Dollar` / `1`) matches its on-chain `DOMAIN_SEPARATOR()`. `tests/fixtures/escrow/robinhood-generation-d-chain.json`, recorded from the chain by `scripts/record_arc_escrow_fixture.py --set robinhood` (new option; the Arc fixture is untouched), holds the code to it: every address has code, the bytecode of the escrow set is Arc's, the operator passes the self-check, the CREATE3 set has no code. Robinhood Chain Testnet carries the set but no operator, and stays off the rail. The other 13 escrow networks announce exactly as before.
- **BREAKING** for PaymentOperators this facilitator does not declare: on `/settle`, on every escrow network (the 14), the `escrow` and `commerce` schemes (`authorize`, `release`, `refundInEscrow`) are relayed only to the operators `OperatorAddresses::for_network` declares for that network. A request whose `paymentInfo.operator`, or the address the call would go to (`authorizeAddress`, else `operatorAddress`), is any other answers `400` with `errorReason` `escrow_operator_not_served`, decided on the request before anything is read or sent. Execution Market's operator is declared on every network where it runs escrow. Adding an operator is a pull request to that table (README, "Escrow PaymentOperators"). `/verify` and `/escrow/state` are unchanged.
- On Robinhood Chain the escrow rail also moves USDG only (`addresses::ONE_TOKEN_ESCROW_NETWORKS`, the token from the USDG table in `network.rs`): on `/settle` any other `paymentInfo.token` answers `400 escrow_token_not_served`, before anything is read or sent. Tests: `every_escrow_network_relays_only_the_operators_it_declares`, `every_escrow_network_holds_the_operator_and_only_robinhood_the_token`, `robinhood_refuses_an_operator_it_does_not_declare_before_the_chain`, `robinhood_refuses_a_token_other_than_usdg_before_the_chain` and `robinhood_relays_execution_markets_operator_with_usdg`; `arc_v3_writes_require_operator_code` and `arc_v3_write_target_must_be_the_payment_operator` now expect the refusal where they used to send to an undeclared operator.
- New tests: `every_published_erc8004_count_and_list_is_the_served_one` holds the ERC-8004 counts and network lists typed in the landing, `/erc8004`, `llms.txt`, `skill.md`, `auth.md` and both agent cards to `supported_networks()`; `the_erc8004_read_endpoints_name_every_evm_mainnet` does the same for the "EVM networks" lines of `GET /reputation` and `GET /identity` in `/docs`; `the_settle_proof_follows_the_erc8004_table` pins the `/settle` proof on Robinhood. The ceiling: `an_estimate_above_the_ceiling_is_refused_before_slot_nonce_or_send`, `an_estimate_within_the_ceiling_is_sent_as_before`, `a_network_without_a_ceiling_sends_any_estimate` and `without_an_estimate_a_capped_network_sends_at_its_ceiling` (`chain::evm`), `a_mint_above_the_gas_ceiling_is_refused_with_its_code` and `ratings_and_responses_above_the_gas_ceiling_are_refused_with_its_code` (the routes), the table and its variables (`erc8004::max_gas`), `/config` and `the_networks_named_with_a_gas_ceiling_are_the_built_in_ones` (`/docs` and `GET /register` name the networks of the table).

## [2.55.0] - 2026-11-03

The NEAR `escrow` scheme refuses, before relaying, what the chain would
refuse, as far as the chain shows it beforehand. Every check uses only what
the escrow's views and the node answer, so nothing the escrow or the runtime
would accept is refused (the nonce ceiling, judged on the head, refuses only
nonces no wallet signs).

### Added

- **An authorization is judged on the escrow's own state**
  (`judge_authorize`, `src/chain/near/escrow.rs`), in the order its
  `ft_on_transfer` checks it: `get_config`, `get_operator`, `get_payment`
  and the payer's NEP-145 balance on the escrow. New refusals:
  `near_escrow_token_not_allowed`, `near_escrow_paused`,
  `near_escrow_below_operator_minimum`, `near_escrow_over_per_payment_cap`,
  `near_escrow_over_payer_tvl_cap`, `near_escrow_over_operator_tvl_cap`,
  `near_escrow_over_global_tvl_cap`, `near_escrow_fee_over_signed_maximum`,
  `near_escrow_payment_id_used`, `near_escrow_no_storage`; an operator the
  escrow does not know is `near_escrow_operator_not_found`, the lifecycle's
  token. Storage is judged on `arras-v1` contracts only.
- **A partial `release` of more than the payment has live** (`amount -
  released - refunded`) is `near_escrow_amount_exceeds_live`.
- **Every delegate action, authorization or lifecycle call**: a
  `max_block_height` at or below the head the node answers is
  `near_escrow_delegate_expired`; a nonce at or over that head's height
  times 1000000 is `near_escrow_delegate_nonce_too_large` (the runtime caps
  it at the height of the block that runs it, always past the head).
- `get_config` and `get_operator` are reused for 10 s; a refusal is never
  decided on a reused answer (both are read again first).
- Each of these refusals logs one `info` line with the network, the token and
  the error the chain would have answered (the escrow's code, such as
  `E06_TOPE_POR_PAGO`, or the runtime's): no sender, no amount.

### Notes

- A view answered without a field the check reads is no verdict: nothing is
  relayed, as the lifecycle gate already did.
- An authorization costs up to three more RPC reads (the head, `get_payment`
  and the payer's storage), plus `get_config` and `get_operator` once per
  10 s.

## [2.54.1] - 2026-11-03

The NEAR `escrow` scheme is served on NEAR mainnet, toward Arras v1 alone. No
code changes.

### Configuration

- Production (`terraform/environments/production/main.tf`) sets
  `NEAR_ESCROW_CONTRACTS_MAINNET=v1.arras-escrow.near`, next to
  `ENABLE_NEAR_ESCROW=true` and `NEAR_ESCROW_CONTRACTS_TESTNET=arras-v1b-1101.testnet`.
  Once deployed, `/supported` lists an `escrow` kind on `near` (and
  `near:mainnet`), and verify and settle relay to that contract and no other.
- v2 is not listed on either network: it joins once it is deployed with no key
  left on its account.
- `NEAR_ESCROW_OPERATOR_IDS=em`: the operators served are the ones both
  escrows register. `kk` is registered on neither (`get_operator("kk")` is
  `null` on mainnet and testnet), so `/supported` no longer lists it in
  `extra.nearEscrow.operatorIds`, on either network. It returns once it is
  registered on chain.
- `terraform/environments/production/tests/near_escrow.tftest.hcl` holds the
  operator list and both contract lists to exactly those values, and the four
  variables to the facilitator's environment: never a secret, never another
  container.

## [2.54.0] - 2026-11-02

Four buyer reads join the MCP server at `POST /mcp`, each dispatched through
the REST route it names. None takes a signed authorization, returns anything
to sign or sends a transaction.

### Added

- **`x402_networks`** = `GET /networks.json`: how to present each network
  `/supported` names (display name, chain id, testnet flag, explorer URL
  templates, tokens with their EIP-712 domain). No arguments.
- **`x402_chain_health`** = `GET /health/ready`, optional `network` in either
  spelling. A reading of a chain that is `down` (the route's `503` with its
  document) is the tool's result, not a tool error; the `503` with no reading
  (`probe_failed`) still is one. It reads the process's one readiness state,
  the same `Arc` the public route is mounted with, so it adds no RPC probes.
- **`x402_escrow_onchain_state`** = `POST /escrow/state`: what one x402r escrow
  payment holds on-chain, from the AuthCaptureEscrow contract with a view call.
  Its input schema is the `EscrowStateQuery` type's, with a worked example the
  type parses (`network` is CAIP-2 only, `maxAmount` a decimal string).
- **`x402_durable_evidence`** = `GET /dx402/evidence/{paymentId}`, or with
  `document: "receipt"` `GET /dx402/receipt/{paymentId}`. Where DX402 is off it
  answers the public router's generic 404.
- Each read is class `lectura` with `readOnlyHint`, publishes an
  `outputSchema` and answers in `structuredContent`.
- **The facilitator's own PayBox plugin** (`paybox-plugin/`, 0.1.0, not
  uploaded): a shell on one host that relays the five reads of `POST /mcp`
  (`x402_supported` and the four above) and nothing else, never
  `x402_accepts`, `x402_verify` or `x402_settle`. Its catalog is written by
  `src/mcp.rs` from the server's own `tools/list` (the tools of class
  `lectura`) and compared byte for byte by
  `the_paybox_plugin_relays_exactly_the_reads_of_tools_list`. Its CI is
  `.github/workflows/paybox-plugin.yml`, filtered to `paybox-plugin/`: it
  builds no Rust and deploys nothing.

### Changed

- `TOOL_NAMES` is a closed list of eight (`tools_list_is_exactly_the_eight`).
  The internal router mounts the reads route by route, never a whole public
  router, and a test walks the DX402 writes, `/register`, `/feedback*`, the
  bazaar admin and the ERC-8004 reads through it: all 404.
- A GET read percent-encodes its arguments into the path or the query (a
  `paymentId` holding `/`, `?` or `..` stays in its segment) and refuses an
  argument it does not declare (`-32602`). `x402_supported` keeps ignoring
  extras, as before.
- The server card, `ard.json`, both agent cards, `llms.txt` (and
  `llms-full.txt`), `index.md`, `skill.md` section 10, the `/mcp` guide in both
  representations, the landing's and `/x402`'s MCP strings and the `/docs`
  description of `POST /mcp` name all eight tools or no count at all;
  `every_document_that_lists_the_mcp_tools_names_all_of_them` holds them.

## [2.53.0] - 2026-11-01

The `escrow` scheme on NEAR: payments into the Arras escrow contracts, relayed
by NEP-366 like `exact`, behind a switch of its own: off in the code, on in
production toward the testnet escrow only. And `exact` on NEAR no longer
relays an amount of 0.

### Added

- **`escrow` on `near` and `near-testnet`** (`src/chain/near/escrow.rs`), only
  while `ENABLE_NEAR_ESCROW` is on and only toward the contract accounts listed
  in `NEAR_ESCROW_CONTRACTS_MAINNET` / `NEAR_ESCROW_CONTRACTS_TESTNET`. The payer
  signs a delegate action that calls `ft_transfer_call` on the network's USDC
  with the escrow as receiver and the canonical `msg` the 402 carries in
  `extra.nearEscrow` (`contract`, `operatorId`, `msg`, `paymentId`). Verify
  holds it to one action, `ft_transfer_call` on USDC, a configured escrow that
  is the one the 402 names, exactly 1 yoctoNEAR, gas within
  `NEAR_ESCROW_MIN_GAS_TGAS`..`NEAR_ESCROW_MAX_GAS_TGAS`, the required amount
  (never 0), a `msg` equal byte for byte to the 402's and canonical, an
  operator the 402 names and `NEAR_ESCROW_OPERATOR_IDS` lists, terms the
  escrow accepts without reading anything (a receiver that is neither the
  payer nor the escrow; `now < release_deadline < reclaim_after`, with `now`
  taken a minute ahead against the block's clock), and the payment id the contract
  derives (`base58(sha256(borsh(...)))`, the prescription's vectors V-1..V-3
  pinned byte for byte) equal to `paymentId`; then the payer's signature,
  unused delegate nonce and USDC balance, as in `exact`.
- **Settle confirms the escrow holds the payment**, from `receipts_outcome`,
  never from the transaction's status: (a) the promise of `ft_transfer_call`
  resolved on the token to exactly the amount (`ft_resolve_transfer`; `"0"` or
  any other amount is a refusal the token already refunded: `success: false`),
  (b) the token's NEP-141 `ft_transfer` event payer -> escrow for the amount,
  (c) the escrow's `ft_on_transfer` receipt succeeded and logged the `arras`
  `authorized` event for the payment id. A failed Delegate or `ft_transfer_call`
  receipt is `success: false`; any other gap is `502 settlement_unconfirmed`
  with the hash. A success carries `extensions.nearEscrow`
  (`action`, `contract`, `paymentId`).
- **The escrow's lifecycle**: `release`, `refund`, `reclaim`, `withdraw` and
  `withdraw_for` as delegate actions on a configured escrow, no deposit, gas
  between a floor and a cap per method (the least W-09 measured passing, plus
  20 %: 3 TGas for `release`/`refund`/`reclaim`, 29 for a withdrawal), when the
  requirements name the method in `extra.nearEscrow.action` and carry no
  amount, so such a call never answers a payment requirement. Whether one is
  relayed is read from the escrow before anything is sent, in the escrow's own
  order, with no account list configured: `release` and `refund` only for an
  operator `NEAR_ESCROW_OPERATOR_IDS` lists, from a capturer of it
  (`get_operator(get_payment(id).operator_id).capturers`), on a live payment
  (`Authorized` or `PartiallyReleased`), and `release` only more than a minute
  before `release_deadline`; `reclaim` only from the payment's payer, a minute
  past `reclaim_after`, on a live payment; `withdraw` and `withdraw_for` only
  for an account with `get_claimable > 0` that is registered on the network's
  USDC (`storage_balance_of`), which the escrow pays it in. Each sender is
  charged `NEAR_ESCROW_SENDER_PER_HOUR` relays per UTC hour: every relay,
  authorizations and lifecycle calls alike, its slot taken before it is sent
  (requests in flight together never relay more than the hour allows), counted
  across tasks in the shared claim store (`NONCE_STORE_TABLE_NAME`). A sender
  whose hour is full has nothing relayed, and a count that cannot be read
  relays nothing. Each relay is confirmed by its event (`released`,
  `refunded`, `reclaimed`, `withdrawn` with `ok: true`); the escrow's receipt
  in `Failure`, or `withdrawn` with `ok: false`, is `success: false`.
- **`authorize_from_budget`** (the escrow's v2 budget path) is validated, not
  relayed until v2 exposes a budget view: no view of the escrow tells whether
  the agent has budget left, so it answers `near_escrow_method_not_allowed`
  before anything is read. The validation (its arguments are the 402's terms
  and derive its `paymentId` with the budget's owner as the payer) stays for
  when it is.
- **`/supported`** lists an `escrow` kind on each NEAR network the scheme
  serves, with `extra.nearEscrow` = `{contracts, operatorIds, minGasTgas,
  maxGasTgas, senderPerHour}` (plural: every contract and operator accepted; a
  402 names one of each). It is a field of its own: the EVM `escrow` kinds keep
  their exact JSON and `EscrowSupportedInfo` is unchanged. `POST /accepts`
  never merges that plural `nearEscrow` into a requirement, whose own
  `nearEscrow` names the one payment; `/docs` describes both.

### Fixed

- **`exact` on NEAR refuses an amount of 0** before reading anything
  (`Amount must be greater than zero`, as on Sui). A requirement of 0 moved
  nothing and passed the payer's balance check whatever the payer held, so the
  relayer paid for a meta-transaction that served no payment.

### Configuration

| Variable | Default | |
|---|---|---|
| `ENABLE_NEAR_ESCROW` | `false` | `true` or `1` turns it on |
| `NEAR_ESCROW_CONTRACTS_MAINNET` / `_TESTNET` | empty | comma-separated; one invalid entry discards the list |
| `NEAR_ESCROW_MIN_GAS_TGAS` / `_MAX_GAS_TGAS` | `38` / `100` | 1..300 TGas; inverted -> both defaults. The floor is the 31 TGas an authorization with Circle's USDC needs (measured in the escrow's sandbox) plus 20 % |
| `NEAR_ESCROW_SENDER_PER_HOUR` | `30` | 1..3600; every relay, authorizations and lifecycle calls alike |
| `NEAR_ESCROW_OPERATOR_IDS` | `em,kk` | `[a-z0-9_-]{1,32}` each |

A value that does not parse or is out of range falls back to its default with a
warning, never an error at startup. Production
(`terraform/environments/production/main.tf`) sets `ENABLE_NEAR_ESCROW=true`
and `NEAR_ESCROW_CONTRACTS_TESTNET=arras-v1b-1101.testnet`; mainnet has no
contract, so nothing is relayed there.

### Notes

- The NEAR cut runs before the `ENABLE_PAYMENT_OPERATOR` gate: the EVM escrow
  switch never decides whether the NEAR escrow runs.
- NEAR payloads (`exact` and `escrow`) are not screened yet: the compliance
  check lets every NEAR payload through (`facilitator_local.rs`, TODO),
  unchanged by this release.
- `tests/fixtures/near/escrow/w13_rechazo_e06_usdc_real.json` is the real
  outcome of an authorization the escrow refuses (E06) against a clone of
  Circle's testnet USDC, recorded by the escrow repository's near-workspaces
  test: `ft_resolve_transfer` returns `"0"` and the token refunds the payer.
  Its `msg` is also held to the canonical form here.

## [2.52.1] - 2026-10-30

Seven static EIP-712 domains are now the ones their contracts publish: USDT0
on Monad, AUSD on five chains and the USDC on Arbitrum Sepolia.

### Fixed

One line per entry of the static EIP-712 table (`src/network.rs`); each row's
`DOMAIN_SEPARATOR()` is pinned in `static_eip712_domain_tests`.

| Network | Token | Contract | Was | Now (`name`, `version`) | `DOMAIN_SEPARATOR()` |
|---|---|---|---|---|---|
| `monad` | USDT0 | `0xe7cd86e13AC4309349F30B3435a9d337750fC82D` | `USD₮0` | `USDT0`, `1` | `101a9021…452a` |
| `ethereum` | AUSD | `0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a` | `AUSD` | `Agora Dollar`, `1` | `4a2d637a…519c` |
| `polygon` | AUSD | `0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a` | `AUSD` | `Agora Dollar`, `1` | `beadf6c9…f24e` |
| `arbitrum` | AUSD | `0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a` | `AUSD` | `Agora Dollar`, `1` | `b5e470b7…aa4d` |
| `avalanche` | AUSD | `0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a` | `AUSD` | `Agora Dollar`, `1` | `1b415e1f…d60c` |
| `monad` | AUSD | `0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a` | `AUSD` | `Agora Dollar`, `1` | `99506344…cafe` |
| `arbitrum-sepolia` | USDC | `0x75faf114eafb1BDbe2F0316DF893fd58CE46AA4d` | `USDC` | `USD Coin`, `2` | `85944e12…08bb` |

- USDT0 on Monad is plain ASCII `USDT0`, not the `USD₮0` (U+20AE TUGRIK SIGN)
  of the USDT0 on Arbitrum and Optimism that the entry had been copied from.
- AUSD's domain is what `eip712Domain()` (EIP-5267) answers on each chain;
  `AUSD` is what `name()` answers, and is not the domain name. BSC's entry was
  already right. `TokenType::Ausd.eip712_name()` follows.
- Only the facilitator was wrong about AUSD and Arbitrum Sepolia: the
  `uvd-x402-sdk` packages (TypeScript and Python) already sign AUSD under
  `Agora Dollar`, and neither registers that Arbitrum Sepolia USDC. USDT0 on
  Monad carried `USD₮0` in both SDKs too (UltravioletaDAO/uvd-x402-sdk-typescript#62).
- What a wrong entry broke: `/networks.json` publishes the static domain, so a
  client signing from it produced a signature the contract refuses; an
  EIP-6492 signature (a counterfactual smart wallet) made under the contract's
  real domain was refused by `/verify`, whose validator was handed a hash under
  the wrong one; and DX402 recovered the payer's key from a digest under it, so
  it skipped the evidence with `no_payer_key`. An EOA signature made under the
  contract's real domain was not affected: outside Arc, `/verify` and `/settle`
  judge it by simulating `transferWithAuthorization`, so the contract decides,
  and a client name that differs from the table is only logged.

### Added

- **`scripts/verify_eip712_domains.py`**: for every EVM deployment in
  `src/network.rs` with a static domain, reads `name()`, `version()`,
  `eip712Domain()` and `DOMAIN_SEPARATOR()` and checks that the declared
  domain reproduces the separator, which decides the verdict. Read-only
  `eth_call`s, network required, not part of CI. Its RPCs come from the env var
  the facilitator reads, else the task definition's public URL, else
  `.env.example`. On 2026-10-30 it found the seven rows above wrong out of 47;
  after this release all 47 match.
- **`static_eip712_domain_tests`** (`chain::evm`): the seven fixed rows, plus
  BSC's AUSD and the USDT0 on Arbitrum, Optimism and Celo as guards against
  harmonizing a name across chains, each held to the `DOMAIN_SEPARATOR()` its
  contract answered. The table's domain must reproduce it, the measured domain
  must, and the wrong name must not.

### Measured

Read-only `eth_call`s to `https://rpc.monad.xyz` on 2026-10-30, block
117,914,541 (cast 1.4.4), against USDT0
`0xe7cd86e13AC4309349F30B3435a9d337750fC82D`:

| Call | Answer |
|---|---|
| `eth_chainId` | `143` |
| `name()` | `"USDT0"`, plain ASCII (`55 53 44 54 30`) |
| `symbol()` / `decimals()` | `"USDT0"` / `6` |
| `version()` | reverts, empty data (so does `eip712Domain()`) |
| `DOMAIN_SEPARATOR()` | `101a90213d0b0d9d607fe3b94dcb41e91f20ab1432d4cd23ae9f820c0968452a`, the same at block 116,931,648 |

The separator recomputed from `("USDT0", "1", 143, address)` is exactly that
value; from `("USD₮0", "1", 143, address)` -- the name this facilitator
shipped -- it is `0ff600ee71d562315937ca5d83509be72112ccd0377b972541aca4a66b225c8d`.
With `version()` reverting, the version `1` is known only from that match.
The mismatch was first reported against the TypeScript SDK
(UltravioletaDAO/uvd-x402-sdk-typescript#62).

The other six rows were read by the script the same day; the RPC, block and
separator of each are next to its row in `static_eip712_domain_tests`. AUSD's separators were also checked
by hand with `cast` (`eip712Domain()` returns `("Agora Dollar", "1", chain id,
address)` on all six chains), and Arbitrum Sepolia's through two RPCs.
What the wrong AUSD entry did to an EOA was checked once against the old table
(2.52.0, `("AUSD", "1")`): its `verify`, live and read-only (an `eth_call`
simulation, value 0, a fresh payer) on Ethereum and Monad, answered `Valid`
for a signature under `Agora Dollar` and refused one under `AUSD` with the
contract's `InvalidSignature()` (`0x8baa579f`).
`.env.example`'s defaults for HyperEVM (`rpc.hyperevm.com`, no DNS) and
Polygon (`polygon-rpc.com`, HTTP 401) did not answer; those two networks were
read through `rpc.hyperliquid.xyz/evm` and `polygon-bor-rpc.publicnode.com`.

## [2.52.0] - 2026-10-29

HashKey Chain, mainnet and testnet, settling USDC by EIP-3009.

### Added

- **`hashkey` (`eip155:177`) and `hashkey-testnet` (`eip155:133`).** An OP Stack
  L2 whose gas token is HSK. Each network settles one USDC, and the two carry
  different EIP-712 names: mainnet's Bridged USDC
  (`0x054ed45810DbBAb8B27668922D110669c9D88D0a`, domain `Bridged USDC` / `2`)
  and testnet's USDC (`0x8FE3cB719Ee4410E236Cd6b72ab1fCDC06eF53c6`, domain
  `USD Coin` / `2`, the token the HSP sandbox pins), both 6 decimals. Both
  domains were read off the contracts on 2026-10-29 and recompute exactly to
  the `DOMAIN_SEPARATOR()` each publishes; the separators are pinned in
  `chain::evm` (`hashkey_tests`). HashKey's USDT is not registered (no
  EIP-3009, no permit), and `upto` is not announced: the Permit2 proxy has no
  code on either network.
- RPCs from the official keyless endpoints: `RPC_URL_HASHKEY`
  (`https://mainnet.hsk.xyz`) and `RPC_URL_HASHKEY_TESTNET`
  (`https://testnet.hsk.xyz`), in the task definition's `environment`. No new
  secret: the EVM signers are the existing mainnet and testnet ones.
- Landing cards, logo (`/hashkey.png`, from the official SVG), `/networks.json`
  rows, the balances Lambda, `/.well-known/x402`, OpenAPI prose and the receipt
  rail (`hashkey` and `hashkey-testnet` USDC).
- `variants_copies_tests`: the four feature-gated copies of
  `Network::variants()` are read from the source and held to one list. CI
  compiles only the production combination, so a network missing from another
  copy used to compile everywhere and be served nowhere in those builds.

### Changed

- **EIP-6492 is refused on HashKey with a verdict**, as on Arc: the universal
  signature validator has no code on either network, and the default arm of
  `has_eip6492_validator` is fail-open. EOA signatures are unaffected.
- **HashKey mainnet gets its own EIP-1559 floor.** Its base fee is held at 500
  gwei (all 1025 readings of `eth_feeHistory` on 2026-10-29). With the generic
  arm, a fee history without a base fee priced a settle at 4.001 gwei, which
  the chain refuses, and a failed read set no cap and left it to alloy's
  filler. The floor caps at 1000 gwei with a 1 mwei tip on both (twice the base
  fee, so the tip fits). The normal path already quotes that, so it does not
  move.

### Operations

- `/health/ready` values a HashKey settle at 0.13 HSK (130,000 gas at the
  1000 gwei cap). Under 1.3 HSK on the mainnet signer (10 settles) `hashkey`
  reads `down: signer_gas_critical` and the endpoint answers 503; until ~13.1
  HSK (101 settles) it reads `degraded`. Verify works either way; settle needs
  the gas. See `docs/HASHKEY_CHAIN.md`.

## [2.51.3] - 2026-10-28

ERC-8004 async registrations read the same on every task, and a delivery that
landed is not reported failed.

### Fixed

- **`GET /register/status/{jobId}` answers the same on every task.** The job
  lives in the memory of the writer-lease task that runs it, and the route
  answered from whichever of the three tasks the ALB picked: two polls in three
  got `404` for a running job. A task without the job now forwards the poll to
  the lease holder, one hop, and answers `503` with `Retry-After` and
  `"retryable": true` when it cannot ask, or when a forwarded poll reaches a
  task that is no longer the writer; `404` comes only from the writer, or for
  an id `POST /register` never hands out. Job ids are random (`reg_<32 hex>`)
  instead of a per-process counter, so a poll never reads another task's job
  under its own id.
- **A transfer that landed is not reported failed.** After the transfer's
  receipt, `ownerOf` is read at the block the receipt names, and the first
  such read that answers is final. A node without that block answers an error;
  then it is read again with backoff, falling back to `latest`, which settles
  it only by naming the recipient (10 s for a sync request, up to 10 min for
  an async job). A transfer that may still be in flight is read the same way,
  and one that never went out is read once. On 2026-10-28 one stale read
  150 ms after the receipt failed a delivered Base registration, the retire
  that followed reverted, and the job closed `failed`. Only an identity the
  facilitator still holds is retired; an owner that cannot be read, or a
  transfer that may have gone out and never confirmed (no receipt, or a send
  error after the node could have taken it), answers `503`, nothing retired,
  recovery record kept. A transfer refused at estimation right after the mint
  (a node that has not seen the preconfirmed mint yet) is asked again for a
  few seconds before it counts as refused. On the recovery path the same stale read used to fall
  through to a fresh mint, a second identity for the recipient. Now a delivery
  found there completes the recovery, including one an earlier transfer made
  (the retry's own transfer then reverts), and a stranded identity already
  with its recipient is answered without sending anything. No read that fails
  on that path mints anything any more.
- **A read that reaches no verdict does not end an async job early.** Whether
  the recipient already holds an agent (balance unreadable, owner index still
  being rebuilt, a contradiction) is asked again with backoff for up to 10
  minutes, nothing sent meanwhile, and the job stays `pending`; only past that
  window does it end `failed`, with a retryable error. A sync request still
  answers `503` at once, and an owner holding more agents than one owner index
  probe re-reads (`owner_holds_too_many_agents`) is not asked again. After any
  wait, and before the transfer that follows the mint, the task re-checks that
  it still holds the EVM writer lease before it sends anything.

## [2.51.2] - 2026-10-26

Spending cap on the NEAR provider.

### Changed

- **The NEAR relayer pays for registering a new recipient only within a cap.**
  `settle` registers a `payTo` the USDC contract does not know yet
  (`storage_deposit`, 0.00125 NEAR plus gas, paid by the relayer) at most 20
  times per UTC hour and 100 per UTC day, counted across every task of the
  service in the shared claim store (`NONCE_STORE_TABLE_NAME`), and never while
  the relayer holds less than 3 NEAR. `REGISTRATIONS_PER_HOUR`,
  `REGISTRATIONS_PER_DAY` and `REGISTRATION_BALANCE_FLOOR` in
  `src/chain/near.rs` say why those figures. Past a limit, or with a count it
  cannot read, the payment is refused before anything is sent with `200`,
  `"isValid": false` and `"invalidReason": "recipient_not_registered"`;
  registering `payTo` on the token or retrying later clears it. A recipient
  that is already registered is never counted nor refused.
- **NEAR `verify` refuses what `settle` would.** It reads whether `payTo` is
  registered and, if not, the relayer's balance and the count (without taking
  a slot), and answers `recipient_not_registered` the same way. A state it
  cannot read fails closed, and so does that read in `settle`, which used to
  answer `success: false` for it.
- Each registration logs a `warn` ("Registering account on token contract"),
  and each refusal another ("NEAR recipient registration refused", with the
  limit that refused it), so both can be counted from the logs. Where
  `/events` publishes failures (`X402_EVENTS_PUBLISH_FAILURES=true`), a refusal
  has the category `recipient_not_registered`.

## [2.51.1] - 2026-10-25

NEAR provider hardening. Also ships what was merged after 2.51.0 without a
release of its own: the EVM owner index (#123) and the TLS root update (#127).

### Changed

- **A NEAR payment is one `ft_transfer` on the network's USDC contract.**
  `verify` and `settle` refuse a delegate action with more than one inner
  action, an `ft_transfer` that attaches anything but 1 yoctoNEAR or more than
  30 TGas (`MAX_FT_TRANSFER_GAS` in `src/chain/near.rs`: what every known client
  attaches), and an asset that is not on the network's allow-list
  (`assert_supported_asset`, `invalid_asset`; on NEAR that is USDC alone).
- **NEAR `verify` and `settle` read the payer's state first**: a delegate
  action whose nonce is already used is refused, and so is a payer whose
  `ft_balance_of` (optimistic finality) does not cover the amount
  (`insufficient_funds`). `settle` reads both before it registers a recipient or
  sends anything. A state it cannot read fails closed.
- **NEAR `settle` confirms the transfer in the outcome it gets back.** It follows
  the meta-transaction to the `ft_transfer` receipt on the token contract and
  reports the payment only when that receipt ended in `SuccessValue` and logged
  the NEP-141 `ft_transfer` event for this payer, recipient and amount. A
  receipt that failed answers `success: false`; anything else that is not that
  payment (not executed, missing, no such event) answers `502
  settlement_unconfirmed` with the transaction hash. `ft_transfer_call` is still
  not accepted; the comment on `confirm_transfer` says what it would take.
- **`GET /identity/{network}/owner/{address}` no longer answers 503 past the
  scan cap on EVM** (#123): an owner index, checked against `ownerOf` and
  `balanceOf` read in the same block, resolves it; the cold scan stays a
  rebuild and the cap does not move. An owner holding more agents than one probe
  re-reads answers `503` with `"retryable": false` and `errorCode`
  `owner_holds_too_many_agents`.
- **`Cargo.lock`: rustls-webpki 0.103.16, webpki-roots and webpki-root-certs
  1.0.10** (#127): certificate paths through the eight compromised
  eMudhra/emSign intermediates are refused, and the emSign ECC Root CA - G3 is
  no longer in the 1.x root set. aws-lc-rs 1.18.0 / aws-lc-sys 0.44.0 come along
  as the minimum those require.

## [2.51.0] - 2026-10-12

Tanda 1011: X402-BAZAAR-REPLICAS + X4-BAZAAR-ADOPTA, X402-REGISTER-OWNER,
X402-CI-GATES and X4-REC-EVM (facilitator receipts on every EVM network that
serves `exact`). 2.50.0 was never released on its own: it ships here.

### Changed

- **A merge no longer deploys; a release is a manual "Run workflow" on `main`**
  (`gh workflow run ci.yaml --ref main`; owner's rule of 2026-09-27, one release
  a day started by hand). The deploy job of `ci.yaml` runs only on
  `workflow_dispatch`; push and pull request still run the tests and the drift
  gate. The concurrency group carries the event, so a merge landing while a
  release waits no longer cancels it. The deploy job's first step refuses any
  commit that is not `main`'s head, so re-running an old release no longer ships
  that old commit. `tests/scripts/test_ci_deploy_job.py` holds it, runs that
  step, and checks that no other job applies Terraform, pushes an image or moves
  the service.
- **A Bazaar setting that is set but is not a usable number** (or is `0` where
  zero is refused) is its default and logs a warning, once per value; before,
  it fell back without a word.
- **The CI user's managed policy `facilitator-cicd-infra`** gains
  `EcsClusterUpdate` (`ecs:UpdateCluster` on the production cluster, which every
  image deploy drags in as a dependency: #115's deploy died on it on 2026-10-07)
  and `EcsDeployUntag` (`ecs:UntagResource` on the cluster, the service and the
  task-definition family). Applied by hand like the rest of that file
  (`terraform apply -target=aws_iam_policy.cicd_infra`).
- **The drift gate's IAM step** (`scripts/drift_gate_iam.py`) also evaluates the
  cluster changes a targeted plan drags in, and `ecs:UntagResource` when a
  deploy would drop a tag. A targeted plan that errored is red ("not
  evaluated"), no longer reported clean.
- **`POST /discovery/register` keys a listing by its URL's canonical spelling**
  (register: canonical key), the one the overlays and the origin proof use, and
  stores it that way.

### Fixed

- **A Bazaar alta (or delete) made on one replica is no longer undone by the
  snapshot the other publishes.** On 2026-10-07 a `POST /discovery/register`
  that answered 201 was gone from both replicas minutes later. The replica that
  owns the discovery jobs published its catalog with `save_all`, which conditions
  the PUT on a HEAD taken just before it: a cache read before the other
  replica's write passed that check and replaced it, and the other replica then
  followed the snapshot and dropped it as well. The aggregation snapshot and the
  retention GC's are now conditional on the version the cache was read at
  (`DiscoveryRegistry::publish_snapshot`); when another replica wrote in
  between, the write is refused, the published catalog is adopted and the import
  or the GC runs again on top of it -- three attempts in all. A refusal that left
  the object where it was publishes the same snapshot again. Giving up
  overwrites nothing. A refresh landing in the middle of a publish can no longer
  mark an older catalog as the one just published. After publishing, the owner
  no longer re-reads its own object. Adopting the published catalog applies the
  writes this task had queued and, when one of its own lands while the store is
  read, applies it and reads again (up to three reads); a cycle whose snapshot
  is still not published says so (`DiscoveryRegistry::import` reports
  `unpublished`, and the aggregator logs it).
- **A settlement no longer writes a replica's copy of the listing back to the
  store.** Recorded on the replica that does not own the discovery jobs, it
  saved that replica's copy whole, which could be an aggregation interval old:
  it put back a listing deleted on the other replica, replaced the settlement
  count the other replica had recorded with its own, and would have walked back
  a declaration adopted there. It is now a patch: one more settlement and the
  later `lastSettledAt` on the stored listing, nothing else, never an insert.

### Added

- **Origin proof of ownership for listings from open routes (phase 1).**
  `POST /discovery/register` and a discoverable settlement take a URL from
  anyone; nothing tied such a listing to its origin, so a stranger could list
  somebody else's endpoint with its real `payTo` and a description and category
  of their own. Once a probe verifies such a listing alive, the prober reads
  `/.well-known/x402` at the root of the listing's own origin, through the same
  SSRF-hardened connector and never in the register request nor inside a probe:
  on a later tick, as one of the requests it allows itself per host and per
  tick, and not while the host is backing it off (a 429 or 503 to the file holds
  it off like one to a probe). That is normally once per origin per
  `DISCOVERY_ORIGIN_PROOF_CACHE_SECS`, 6 h; a failed read is reused for at most
  `DISCOVERY_ORIGIN_PROOF_RETRY_SECS`, 15 min and never longer than the cache
  window, so the next verified probe after that asks again. It publishes
  `health.ownership`: `origin-attested` when an
  entry for the URL declares the listing's recipients and description, the
  category, provider and tags it names, and every key of the `extensions` it
  registered with the same value (all but the input's `type` and `method`, which
  the probe's own 402 answered, and what was adopted from that 402);
  `unattested` when there is no file, a JSON document that lists no resources
  (an emptied file takes the word back), no such entry, or one that declares
  something else; `unknown` when the file could not be read and no fresh read
  decided it. A verdict the origin gave stands for the observed-terms freshness
  window after the read that reached it, through failed reads, and is `unknown`
  past that; and a verdict is the listing's it judged: the URL registered again
  with other content does not carry it. `DISCOVERY_REQUIRE_ORIGIN_PROOF` (default off, phase 2)
  stops listing the unattested ones; both switches are in `GET /discovery/config`
  (group `ownership`). The verdict lives in the health overlay, never on the
  resource, so a registrant cannot attest itself.
- **A self-registered listing that declares no input takes the one its own 402
  declares.** On 2026-10-10, 905 of the 1 036 self-registered listings in the
  published catalog declared no input, while most of their hosts' 402s carry one
  in `extensions.bazaar` (header or body); the prober read those challenges and
  kept only the prices. When a probe verifies the listing -- its own answer to
  the request as sent, offering a payment, recipients clean -- the challenge's
  `extensions.bazaar` (from the transport whose terms won, or from the other one
  when the two agree) is filled into what the registration left out: a key the
  seller registered is never replaced, and what the seller wrote (an `output`,
  an example) is kept whole; the result has to declare an input and fit the
  bounds of a registered `extensions`. Only through a 402 to the method the
  declaration names -- the prober learns a declared POST and adopts on the next
  probe -- and never from a 402 whose `resource.url` names another resource
  (another host or path). An adopted method is where the probe starts, not a
  declaration it is held to: the listing keeps the fallback of one that declares
  none. The listing then
  reports `hasInputSchema: true` and `extensionsProvenance: origin_response`,
  with the parts filled in as JSON Pointers in `extensionsAdopted`, both
  persisted with it and never taken from a caller; what was adopted that way
  follows a newer 402 whole, and a key the seller registered is never replaced
  or removed by a later adoption. It reaches the store as a patch of the declaration alone,
  on a record still holding the content it was judged against, never as a save
  of the owner's copy (which could resurrect a listing deleted on the other
  replica or walk back its settlements), and queued adoptions share one write.
  Aggregated copies are left to their feeds.
- **`BAZAAR_ADMIN_TOKEN` reaches production.** Nothing put it in the container
  before, so the Bazaar admin routes (`DELETE /discovery/resources`,
  `/discovery/admin/*`, `POST /discovery/refresh`) answered 404 there. It now
  comes from the SSM Parameter Store SecureString `/facilitator/bazaar-admin-token`,
  encrypted with a KMS key of its own (`alias/facilitator-bazaar-admin-token`,
  rotated every year; owner's decision 230). On that key `ssm:GetParameter` alone
  returns only ciphertext: the execution role is granted `ssm:GetParameters` on
  the parameter and `kms:Decrypt` on the key, through SSM only, and the CI user
  is explicitly denied `kms:Decrypt` on it (`facilitator-cicd-infra`,
  `DenyBazaarTokenDecrypt`). Terraform creates the key and composes the
  parameter's ARN without reading it, so neither the value nor its ciphertext
  reaches the state; the drift gate's new "Bazaar admin token parameter is in
  place" step reads the parameter's metadata and is red while it is missing, is
  not a SecureString or is on another key. Before the merge, by hand (the CI user
  can do none of it; `secrets.tf` has the commands): apply the key, the CI
  policy and the execution role's policy, then put the value from a file.

X4-REC-EVM (facilitator receipts):

### Changed

- **Facilitator receipts cover every EVM network that serves `exact`**, in
  each of its ERC-3009 tokens, x402 v1 and v2. Until now they covered Arc, Arc
  testnet and Base. One matrix (`receipts::evm_exact_tokens`) decides what
  `GET /receipts` and `/supported.facilitatorReceipts` announce, what is
  admitted and how a receipt is normalized: the tokens `/supported` lists for
  a network's `exact` kind, on the networks where production publishes that
  kind (`exactServed` in `config/supported_tokens.json`; Ethereum Sepolia and
  the EVM networks nothing serves stay out). Each newly covered network
  changes for its callers as Base did in 2.40.0, including its dependency on
  the receipt store: the rail fails closed, so with the store unreachable its
  `exact` settles answer `503 receipt_store_unavailable` and send nothing.
  Hedera is unchanged.
- **Leaving the rail is pinned.** A network or token that drops out of the
  matrix would send resends of its stored receipts down the ordinary path, so
  the pairs the rail admits are listed in a test that must equal the matrix:
  a new pair is added to it, and removing one means editing it on purpose. A
  rollback to an earlier release takes the new networks off the rail at once;
  `docs/facilitator-receipts.md` ("EVM coverage") says what that leaves open.
- **Admission takes one network and one of its tokens.** A request is admitted
  only when its payload and its terms name the same network and, on EVM, its
  asset is one of that network's `exact` tokens; anything else runs as before
  without a receipt (`400 receipt_request_not_supported` on `/settle` when it
  carries `X-UVD-Purchase`). On Arc and Base this only touches requests that
  verification already refused, which no longer carry a `rejected` receipt.
  Every EVM receipt now carries the token's `decimals`.
- **Receipt rows expire.** Every row a receipt admission writes, the record
  and each alias, carries `expires_at`, the TTL attribute the
  `idempotency_records` table already sweeps on: 90 days after the later of
  the authorization's `validBefore` and the write, so a row always outlives
  the authorization it protects and keeps the purchase binding and the
  private lookup for 90 days after it. A test keeps the retention at 30 days
  or more. Rows written before 2.51.0 carry no `expires_at` and stay. An
  expired alias whose record was already swept reads as no admission instead
  of a corrupt store.
- **The receipt store has alarms** (`alerts-receipts-store.tf`, on the
  facilitator's SNS topic, applied by the deploy's observability step), on
  DynamoDB's own metrics: `SystemErrors` and `ThrottledRequests` on the table
  in two five-minute periods running, and a p99 latency over one second for
  fifteen minutes. The facilitator also counts its failed store requests (a
  new `receipt_store_failure` log line with `op` and `kind`, metric
  `Facilitator/Receipts` `ReceiptStoreFailures`) as a metric to read, not a
  page: request text reaches the logs, so a log-based page could be forged.
  `terraform test` pins the alarms and the table's TTL. A request DynamoDB
  refuses for access, or one that never reaches it, shows only at the load
  balancer's 5xx alarm.
- **One Idempotency-Key per payer on the rail.** A new signature from the same
  payer under a key already admitted is refused with
  `409 receipt_request_conflict` on any network, token or `payTo`, until the
  rows expire. A payment that settles in the answer to a request carrying a
  key it was admitted with is also filed in the 24-hour Idempotency-Key cache,
  as `/settle` files what it settles off the rail, without replacing a live
  row: for a day another body under the key is `409 idempotency_key_conflict`
  from any payer, and a release before 2.51.0 reads the same row.
- **An admitted authorization stays on the rail.** A later request for it whose
  terms cannot be normalized (free-form `extra` or `outputSchema` carrying a
  float) is answered as that admission: `409 receipt_request_conflict` on
  `/settle`, `isValid: false` on `/verify`, nothing sent or simulated. Without
  an admission such a request runs as before, without a receipt.
- **`/verify` fails closed on the receipt store**, as `/settle` does:
  `503 receipt_store_unavailable` with `Retry-After`, never a simulated verdict.
- **Reconciliation refuses an EVM admission only once its authorization can no
  longer move funds**: the saved transaction reverted, and at the latest block
  (stamped at or past `validBefore`, not behind the reverted one) the token
  reports the authorization unused (`authorizationState`). Until then, or
  while the token cannot be read, the receipt keeps its state. An
  authorization the token reports used leaves the receipt `unknown` with
  `diagnosticCode: authorization_used_elsewhere`, nothing to resend. Records
  keep the authorization's signer and nonce for this; records written before
  keep their state.
- **An unconfirmed store write cannot strand an admission.** Closing a
  reservation or re-admission whose write was not confirmed now writes the
  record when it is not there yet, so a write that lands later writes nothing.
  When the store refuses both the prepared transaction and the release, the
  answer is `503 receipt_store_unavailable` with `safeToRetry`, not the
  provider's `400`. An expired alias that DynamoDB has not swept no longer
  blocks a new admission.
- `networks` in the receipt capability is derived from the network list; it
  keeps every entry it had, in a different order.
- `/verify` and `/settle` in OpenAPI, the MCP `x402_settle` tool, `index.md`,
  `skill.md`, `mcp.md` (and `llms-full.txt`), the README,
  `docs/facilitator-receipts.md` ("EVM coverage") and `docs/settle-errors.md`
  name the rule instead of a list of networks.


## [2.49.0] - 2026-10-06

### Changed

- **Zama `fhe-transfer` is switched off, and switchable** (decision 171).
  `ENABLE_ZAMA` (Terraform `enable_zama`, default `false` in production and in
  `production.auto.tfvars`) decides whether this facilitator offers the scheme;
  only `true` or `1` turn it on, anything else is off. Off: `fhe-transfer` is
  gone from `/supported` (and with it from `/networks.json`, `/accepts` and the
  MCP `x402_supported` tool); `POST /verify` and `/settle` answer such a
  payment `400` with `invalidReason`/`errorReason` `unsupported_scheme`, never
  call the FHE Lambda and do not record the refusal in `/events` or
  `/transactions` (like any scheme not served here: the traffic was scanners
  probing it); `/discovery` marks an `fhe-transfer` offer
  `settleable: false` with the new reason `scheme-not-served`; and the landing
  card, `/networks`, `/x402`, `/bazaar`, `/docs`, the MCP tool schemas,
  `llms.txt`, `llms-full.txt`, `index.md`, `skill.md` and `.well-known/x402`
  stop naming it (`src/zama.rs`, one table of cuts applied when served; the
  skills index re-stamps the digest of the `skill.md` it serves). On, every
  one of those is byte for byte what it was. The proxy code stays.
- **The Zama stack is one switch** (`terraform/environments/zama-testnet`,
  `enable_zama`, default `false`): every resource and data source is counted,
  `moved.tf` keeps the existing addresses, the artifacts bucket gains
  `force_destroy` and the RPC secret is deleted without a recovery window, so
  `false` leaves the state empty and `true` rebuilds it. Order: deploy the
  facilitator off first, then destroy the stack; the README's "On/off" has the
  one-time apply that has to come before the destroy and the way back.

### Added

- **Categories for the listings that declare none.** A listing that declares no
  category at all, and is not paid content, is placed by deterministic rules over
  its host, path, description and the field names of its declared schema (never
  its tags): phrases in `config/bazaar_taxonomy.json` (`inference`), at most two
  categories, best first, `data` only when nothing narrower fits. Served as
  `categorySource: inferred`; a declared category, even one that maps to nothing,
  is never overruled. On the fixture catalog shaped after the live one: 2 -> 1 154
  of 1 999 listings (58 %), 71 % of the tools. Every rule is tested against a
  listing it must place and a near miss it must not.
- **Category `rpc`** (blockchain node access: JSON-RPC methods), with the aliases
  `json-rpc`, `jsonrpc`, `rpc-node`, `rpc-provider`.
- **`upstream` and `upstreamSource`** on every listing: the service it resells or
  wraps, from a closed list (`exa`, `tavily`, `firecrawl`, `serpapi`,
  `brave-search`, `jina`, `perplexity`, `hunter`, `apollo`, `fullenrich`,
  `coingecko`, `coinmarketcap`, `openai`, `anthropic`). `declared` from the new
  `metadata.upstream` (stored verbatim, accepted by `POST /discovery/register`) or
  `extensions.bazaar.upstream`; `inferred` from the vendor's own domain, a path
  segment or host label (never for `perplexity` or `apollo`, which are also a
  word and another company), or a phrase in the description (`Hunter.io`,
  `Perplexity AI`, never the bare word). Never inferred for content.
- **`usage`** on every listing: `lastSettledAt`, `calls30d`, `uniquePayers30d` and
  `asOf`, read every 5 minutes by every replica from the settlements the
  transaction store records (`TransactionStore::settles_since`, a DynamoDB Query
  per day partition from two minutes before the previous read, each settlement
  counted once). Only a settlement on a mainnet that matches one of the listing's
  own payment options -- network, recipient, asset and scheme, and for `exact` at
  least its price -- for its URL, by a payer other than that recipient, counts:
  the URL, recipient and amount of a settle are whatever its caller sent.
  `usage.lastSettledAt` is the latest of those, never the listing's own
  `lastSettledAt`. A floor, never a ledger: the record is fire-and-forget and
  other facilitators' settlements are not seen. Absent on a deployment that
  records no settlements, and on a templated URL.
- `GET /discovery/stats`: `byCategorySource` and `byUpstream`.

### Changed

- **Relevance answers the task, not a shared word.** BM25 is scaled by the square of
  the share of the request a listing covers (each word weighted by its idf); a word
  followed by digits is also read without them, at half weight (`keccak256` ->
  `keccak`), and a camelCase word is also kept whole (`DeFi`, `LinkedIn`,
  `HyperEVM`).
- **A listing about something else does not answer.** Under relevance, a request
  that names a chain never gets a listing that names only other chains (a
  listing's chains come from its host and path, and from its description or
  schema only in names that are nothing else: never `base`, `polygon` or
  `linea`; and in neither a request nor a listing is a name inside an ordinary
  phrase a chain: `base de datos`, `knowledge base`, `en línea`). A
  request whose words fall in categories (the inference rules applied to `q`) is
  answered by a listing in the best of them; one in a runner-up or in no category
  must cover half the request, one only in other categories all of it, and paid
  content stays at a quarter of its relevance, behind the tools. A listing that
  contains a `q` of up to 128 characters word for word is still kept, after every
  listing a word scored. The five requests a router
  reproduced on 2.48.0 are tests: `keccak selector`, `solana rpc
  getLatestBlockhash` (empty rather than the HyperEVM RPC), `phone number lookup`,
  `stock quote`, `trending meme coins`. Benchmark: 26 -> 32 of 36 as written,
  27 -> 34 with `sort=relevance`, 21 -> 25 of 30 held-out paraphrases.
- **Grouping by recipient in the ranking.** At the top of a relevance result a
  set of recipients (every `payTo` a listing's options pay, as one group: naming
  a competitor's address in one option does not spend the competitor's places)
  keeps two places and a templated family one, beside the two per host:
  resellers and template families no longer fill the page. Ranking only; nothing is
  dropped, refused or evicted for it.
- `ticker` is no longer a synonym of `price` / `quote` in the search lexicon.

### Fixed

- **A full catalog no longer evicts a listing held in quarantine.** A quarantined
  copy is never exposed, so it ranked as pending and was the first thing eviction
  took, health record (the hold) included. A copy held less than 7 days now ranks
  between the pending copies and the exposed ones: a full catalog sheds every
  pending copy before it and never takes a newcomer in its place. Past the week
  it is pending again.
- The content cap of the curated tier and the `kind` filter read the listing's kind
  without resolving its categories.

## [2.48.0] - 2026-10-04

### Changed

- **The payTo drift check compares recipients per network.** A recipient the
  listing declares is never a drift, on any network. One it does not declare
  is a drift when it is offered on a network the listing declares, or on a
  network the prober cannot name (fails closed: an EVM chain is its chain id,
  every other family its CAIP-2 namespace, and an unknown namespace such as
  `aws:base` names nothing). One offered on a network the listing does not
  declare is an extra way to pay, not a changed one, while the same transport
  still offers a payable option to a declared recipient on the network it is
  declared on: the listing is verified and stays listed, the extra recipient is
  logged at WARN with its network (`paytoswap: live 402 adds a payment option
  on a network the listing does not declare`) and kept in the observed terms
  when the catalog can read the option, and it is never adopted into the
  listing's `accepts`. A mention of the declared address does not count -- in
  an option nobody can pay, loose in the document, on another chain, or only in
  the other transport -- and without that offer the extra options are a drift.
  Each transport is judged on its own and the worse verdict stands. Measured on
  2026-10-04: api.losbeto.xyz (Base, plus Solana) and one host serving 183
  listings (Base, Arbitrum and Polygon, plus `stacks:1`) were held for adding a
  network; x402.tavily.com/search pays another Base recipient than every
  aggregated copy declares, and stays held.
- The declared offer that lets an extra network pass is matched as a client
  matches it: the exact CAIP-2 network (Solana devnet does not stand for
  mainnet), the asset and recipient as written outside EVM (a Solana mint in
  another case is another mint; only an EVM address, written with a literal
  `0x`, is compared in any case), and a scheme the protocol's `Scheme` takes
  literally (`EXACT`, ` exact ` do not count). Anything else is a drift.
- That offer must sit in the same list as the extra option: `accepts` and
  `paymentRequirements` of one document are judged apart, like the two
  transports, so the declared offer in one does not vouch for an option in the
  other. A v1 network name counts only as the wire name the derived serde of
  `Network` reads (`base`, not `base-mainnet`, `bnb` or any other
  `Network::from_str` alias).
- An upstream page that does not parse no longer panics when its error preview
  would cut a multibyte character at byte 500.
- **The `PAYMENT-REQUIRED` header is decoded as forgivingly as the clients
  that pay it.** It used to accept only padded standard base64 or unpadded
  URL-safe base64, so a header in any other spelling Node's `Buffer` or the
  browser's `atob` reads (unpadded standard, padded URL-safe, mixed alphabets,
  whitespace or stray characters, extra padding or bytes after it, non-zero
  trailing bits, a dangling final symbol, invalid UTF-8 in the JSON) counted as
  absent, and the hijack check judged the body alone: a body keeping the
  declared offer hid a header paying another recipient. Now either alphabet is
  read, padding is optional, characters outside the alphabets are skipped,
  decoding stops at the first `=` and the bytes become text with invalid UTF-8
  replaced, as `Buffer` does.
- A drift hold no build with the per-network rule has judged is probed once
  more straight away instead of after its 72-hour backoff. It still needs two
  clean challenges in a row to come back.
- **A newer copy that declares other recipients is re-probed at once.** When an
  import replaces a listing with a copy whose `(network, payTo)` set differs,
  the change is logged (`paytoswap: declared recipients ... refreshed from a
  newer copy`, at WARN when the listing is held for drift) and the listing is
  queued for revalidation, so a drift hold is
  re-judged against the source's new terms within the hour. The baseline only
  ever comes from a catalog source, never from the 402 it is checked against.
- **The aggregator reads past the per-source cap for copies of listings it
  already holds.** For the sources in `DISCOVERY_SCAN_SOURCES` (default
  `coinbase`), after the first `maxItemsPerSource` items it reads up to
  `DISCOVERY_SCAN_PAGES_PER_CYCLE` (8) pages of `DISCOVERY_SCAN_PAGE_SIZE`
  (1 000) a cycle, resuming where the previous cycle stopped, and keeps only
  copies of URLs the catalog holds; nothing new enters the catalog this way.
  Those copies go through the import's usual rules: the newer copy's terms win,
  and descriptive gaps are filled from whichever copy has the text. A page that
  does not parse is stepped over; one the source does not serve is retried next
  cycle. Measured on 2026-10-04: Coinbase publishes 32 701 resources; all 144
  listings held from thirdweb are in it, none in the first 1 000; its copy is
  the newer one for all 144 and names the same recipients on the same networks
  (two spell Solana `solana:mainnet`, the same family for the drift check), and
  it carries the description for 139 and the input schema for all 144.
  Published in `GET /discovery/config` as `catalog.scanPastCap`.
- `POST /discovery/register` documents `extensions.bazaar` (`info.input`,
  `info.output`, `schema`) in `/docs`; it was already stored verbatim and is now
  pinned by tests through the HTTP route.

## [2.47.0] - 2026-10-02

### Changed

- **The Bazaar exposes only what is verified alive.** `GET /discovery/resources`,
  `GET /discovery/stats`, the `/bazaar` page and the uptime attestation now
  cover only listings whose last probe, made with the request the listing
  declares, read a valid x402 challenge in a 402 within the observed-terms
  freshness window, and that are not quarantined. The 402 has to be the
  listing's own answer to that request -- not one another host gave after a
  redirect, nor one a 301/302/303 reached by turning the request into a GET --
  and its challenge has to offer at least one payment option the facilitator
  can read; a challenge with none is not read as one. Auth-gated, degraded,
  quarantined, unprobeable and never-probed listings are no longer listed or
  counted on any public listing surface (`/discovery/config` still reports how
  many records a task holds), and no parameter lists them (`health` can only
  narrow). They stay in the catalog and keep being probed; the first probe that
  verifies one promotes it. Every listing served is `alive`, and `stats.visible`
  equals a full offset walk of the default listing.
- **An MCP endpoint is verified by its handshake.** Its probe sends
  `initialize`, the `initialized` notification and `tools/list`, with the
  session the server assigns sent back to it, and reads the answers as JSON or
  as an event stream. It is verified alive when `tools/list` lists at least one
  named tool, within the same window and out of quarantine; nothing is called.
  The `initialize` and `tools/list` answers have to be the endpoint's own, like
  a 402 (no redirect to another host, no change of method). A
  handshake that lists nothing or does not complete leaves it pending. The
  handshake shows the server is up; it reads no payment terms. So an MCP listing
  on a curated product's host, whatever the scheme or path of its URL, is shown
  only when every option it declares pays one of that product's own recipients
  (`expectedPayTo` in `config/bazaar_curation.json`).
- The persisted liveness overlay is read record by record: a record a build
  cannot read is left out instead of the whole overlay.
- The `/bazaar` page shows one number, the listings verified alive, and drops the
  health filter, the "Listed" tier and the catalog health, sources, networks and
  tiers sections. Featured products appear only while one of their listings is
  verified alive. The landing page's Bazaar block shows that same single number
  (it showed listed endpoints, alive, first-party + VIP and aggregated
  facilitators).
- The `/bazaar` search box sends `q` up to the cap the server publishes in
  `GET /discovery/config` (`search.maxQueryChars`, 400) instead of cutting it at
  128 characters.
- An alive listing is re-probed before its verification leaves the window. A
  record written before this release keeps its listing on the reading the
  observed-terms overlay took in the same probe, when that reading offered
  something to pay, and is re-probed at once; an
  alive MCP record from before this release is re-probed at once by its
  handshake.
- Until a task has read the persisted liveness overlay, an import protects every
  listing it holds (a full catalog takes no newcomer) and the overlay is not
  uploaded; a read that fails is retried.
- **The Bazaar health prober asks each listing the way the listing says it is
  called.** The method comes from the `bazaar` extension
  (`info.input.method`, else the schema's method, else POST when a body is
  declared), and for a listing that declares nothing, from the `resource.method`
  of its own 402. A body method is sent `{}` first; the listing's own JSON
  example (at most 8 KiB) only when `{}` gets a 400 or 422. A listing that
  declares nothing is probed with GET plus one POST `{}` when the GET answers
  405, 400 or 404, and the method that answered is remembered. Still unpaid: no
  payment header, nothing from the listing in the URL or the headers, and our
  own origin -- or a prefix whose owner opts out in `probeGetOnly` of
  `config/bazaar_curation.json` -- only ever gets a GET from an HTTP listing's
  probe (an MCP listing's is the handshake above, our own fixed messages, sent
  to any origin). Until now every listing
  got a GET, so a POST-only service answering 405 or 404 was shown as
  auth-gated or hidden as quarantined; an external router measured 14 of 18
  sampled auth-gated and 15 of 25 quarantined listings answering 402 to a POST.
- At most one extra request per listing per cycle, counted in requests against
  the per-host cap and the tick's budget, on-demand revalidation included: a
  probe that may send one reserves two slots. A request carrying a body follows
  a 307/308 only on its own host; a 301/302/303 becomes a GET without it.
- A health verdict reached with a different request no longer holds a listing
  back: the first cycle after the deploy re-probes those listings, and the
  first 402 to the right request lifts a fail-streak quarantine the GET built.
  A payTo-drift hold is lifted only by two clean challenges in a row: neither a
  new request nor an answer that is not a challenge (401, 405, 400) lifts it.
- A 405 to the method a listing declares reads as degraded rather than
  auth-gated.
- The payTo drift check compares every live recipient except a URN: a quote
  reference such as `urn:x402:agent-pay:see-quote` cannot be paid, and the
  catalog drops that option at import.
- A 402 body is read up to 256 KiB; the challenge header still counts past it.
- Observed terms record the request that drew them (`context.method`).

### Added

- `health.quarantineReason` (`fail_streak` | `pay_to_drift`) while a listing
  is quarantined (shown by the admin pending view, since a quarantined listing
  is not public), `health.probeMethod`, and `health.uptimeBps` /
  `health.probeCount` (the figure the uptime attestation publishes). All new
  optional fields; nothing in the listing is renamed or retyped, and the health
  vocabulary is unchanged.
- `health.verifiedAt`, when the last probe verified the listing, and
  `health.verifiedBy` (`x402_challenge` | `mcp_handshake`), how; `verifiedAlive`
  in `GET /discovery/stats`.
- `GET /discovery/admin/pending`: what is not exposed, with its health, behind
  `BAZAAR_ADMIN_TOKEN` like the other admin routes (404 when it is unset).
- `scripts/bazaar_probe_churn.py methods`: an offline report, from a local
  snapshot or the catalog object plus the health overlay, of which listings the
  change touches; `compare` now splits the probed listings into auth_gated ->
  alive, quarantined -> visible and unchanged, and `--by-method` per method.

### Bazaar: what a listing sells, from every source

- Listings aggregated from a feed in the x402 v1 shape now keep their description and their declared input and output: v1 publishes them on each payment option (`accepts[].description`, `accepts[].outputSchema`), and they are carried to `description` and `extensions.bazaar.info` verbatim, per the bazaar spec's v1 mapping. Only when the resource declares none of its own; nothing is rewritten into another shape.
- When two sources publish the same listing, a copy without a description, a `bazaar` extension or tags no longer erases another copy's: descriptive fields are only ever filled, and only from a source at least as authoritative: a feed's copy never completes the owner's own registration. The terms still follow authority and date as before, and nothing is written that no source published.
- `GET /discovery/resources`: every listing carries `kind` (`api` or `content`), `hasInputSchema`, and, when anything maps, `categories` from one closed list of twenty-one (`people`, `company`, `web-search`, `page-read`, `social/x`, `social/reddit`, `finance`, `crypto`, `weather`, `image`, `human-work`, and ten more the catalog uses) with `categorySource` (`declared`, `normalized` or `inferred`). All four are response-only, resolved from `config/bazaar_taxonomy.json`; `metadata.category` is still served exactly as the seller declared it. `?category=` also matches every listing that resolves to the given category, in any of its spellings, besides the exact seller spelling it matched before.
- Paid content (`kind: content`) never holds the `first_party` or `vip` tier: it gets `verified` when alive (`listed` otherwise, which only the pending queue shows), and keeps its label; the `/bazaar` page still features the publisher while one of its listings is exposed. Pay-per-read essays published under `tenjin.blog/api/read/` are content, at their publisher's request.
- `GET /discovery/stats` adds `byKind`, `byCategory`, `noDescription` and `noInputSchema`, counted over exactly the listings `visible` counts; `byTier` counts the tier each listing shows.
- `scripts/bazaar_audit.py` reports, per source, listings without a description or a declared input, and the `kind`/`category` counts.

### Bazaar search: `q` takes a request in plain words and ranks by relevance

- `GET /discovery/resources?q=` accepts up to 400 characters (was 128) and, for a request of two or more words, ranks by relevance: BM25 over the host, path, description, provider, category, tags and the field names and descriptions a listing declares in `extensions.bazaar`, with a fixed English/Spanish vocabulary (`weather` finds a listing that says `forecast`, `precio` one that says `price`). Nothing is sent anywhere to rank. The curated tier multiplies relevance (`first_party` x1.3, `vip` x1.2, `verified` x1.1) instead of ordering the result, and no host keeps more than two places at the top of a relevance result. Measured over the listings the curated bazaar exposes in a 1 999-listing fixture shaped like the live catalog (`tests/fixtures/bazaar/search-*.json`): the twelve intents of the partner's benchmark, sent as written, put 26 of 36 top-three places on services that do the job, against 4 with the 2.46.1 search and 20 with its best hand-picked keyword per intent. The ten it misses are paid essays in the VIP tier titled with the intent's own words: 27 of 36 when they are not VIP, 34 when the router leaves their host out with `excludeHost`. Ten paraphrases in English and Spanish that the vocabulary was not written against: 21 of 30, against 0 with 2.46.1. Latency over that catalog in a debug build: 5-7 ms per search at the median and 9-12 ms at p95 (the 2.46.1 substring search: 1.2-1.5 ms), 50-70 ms for the first search after the catalog changes, which rebuilds the index; a listing without `q` is unchanged.
- Compatible by default: a listing without `q` keeps its order and its content, and a one-word `q` keeps 2.46.1's substring match and order. `sort=relevance` and `sort=tier` (2.46.1's search, `q` up to 128) choose either explicitly. Under relevance a `q` of up to 128 characters still returns every listing the substring match returned, after every listing a word scored. Clients of `uvd-x402-sdk` for Python get the longer `q` once the SDK lifts its own 128-character check.
- The relevance index covers only the listings the Bazaar exposes and does not suppress. Each field enters cut to the length the import filter lets it have (the declared schema to a description's length), and no more tags than it lets a listing have. The index has budgets of terms and of text, shared evenly among its listings down to a floor; past the floor the listings last in line -- curated tiers first, then the longest held -- are matched by the substring test alone. It is rebuilt off the request's thread, by a task that completes even when the search that started it is gone, one rebuild at a time and at a bounded rate, and only when the catalog or that set of listings changed: a registration refused as a duplicate, or an unregistration of a URL the catalog does not hold, keeps it. While a rebuild runs, or none is allowed yet, searches rank with the index there is.
- A one-word `q` keeps 2.46.1's order even when it splits into several terms (`stock-quote`, `tenjin.blog`); relevance is the default for two or more words.
- The catalog order now breaks its last tie by `url`, so a page walked by `offset` is the same on every replica.
- New router filters, each a 400 that names itself when its value cannot be applied: `maxPriceUsd` (a dollar-stablecoin option at or below it, compared in atomic units), `method` (`GET`, `POST`, `PUT` or `PATCH`, the declaration as the health prober reads it; `GET` for an HTTP listing that declares none), `hasInputSchema` (the rule behind the listing's own `hasInputSchema`), `kind` (`api` | `content`, the listing's own `kind`) and `excludeHost` (comma-separated, with subdomains).
- Tokenization is the one Paarce (Emporium) uses, copied with its provenance so the two can be merged later.

### Bazaar catalog: a full catalog makes room from templated families and crowded hosts first

- When the catalog is at its cap and a new aggregated listing has to displace one, every copy the public surface does not show (not verified alive) goes before any copy it does: a newcomer, never probed, can only take the place of another pending copy, never of an exposed one. Within each group, the duplicates of a templated family go first, keeping one member (an exposed one before the newest); then a host's copies beyond its share of the catalog (`DISCOVERY_MAX_HOST_SHARE_PCT`, default 5 %: 100 listings at the default cap, never fewer than 50); then the oldest copy, as before. A family is a host and a path whose variable segments -- a digit (`/packs/0042`, `/token/0x.../whales`), a ticker (`/stock-history/AAPL`), a placeholder, or a last segment that is a generated slug of four or more words (`/x402/demand-company-oracle-revenue`) -- are read as one template. Admission follows the same order, so nothing comes back as new every cycle. A catalog with room is never trimmed for it, and a first-hand listing is never evicted: the order is among aggregated copies, and a first-hand listing counts against the cap whatever its health.
- Measured on a copy of the catalog as persisted on 2026-10-01: of its 2 000 listings, 470 aggregated copies are family duplicates (398 of them one data-pack template), so a full catalog can take 470 new services without losing a distinct one. The host share frees nothing there yet: every host above 100 listings registered them first-hand.
- `GET /discovery/stats` adds `topHosts` (the ten hosts holding the most listings) and `GET /discovery/config` adds `catalog.maxHostSharePercent` and `catalog.maxPerHost`. The cap itself (`DISCOVERY_MAX_RESOURCES`, 2 000) is unchanged.

### Rate policy: an IP allowlist next to the stack keys

- A request whose client address is on the IP allowlist skips what a recognized `X-UVD-Stack-Key` skips: every per-IP budget and the per-address in-flight ceiling. Its response carries `x-ratelimit-exempt: ip-allowlist` and no `RateLimit-Policy` or `RateLimit`. The body deadline, the body size limit, the task's ceiling of concurrent requests and the ERC-8004 daily write cap still apply to it, as they do to a stack key.
- The address is the one every budget keys on: the last `X-Forwarded-For` entry, the one the load balancer appends. An address written in front of it is never read.
- The exemption is for the operator's own tools, not for pages a browser loads: a request carrying `Origin` or `Sec-Fetch-Site` is charged like anybody's, budgets, budget headers and per-address ceiling included, whatever its address.
- The list lives in a Secrets Manager secret named by `UVD_IP_ALLOWLIST_SECRET` and is re-read every `UVD_IP_ALLOWLIST_REFRESH_SECS` (default 300, between 30 and 3600), so a new address takes effect without a deploy. Its form is a JSON array of strings; entries separated by commas, semicolons or white space are read too, and a document that starts like JSON but is not an array (an object, or JSON that does not parse) is an empty list. Entries are addresses or CIDR prefixes no broader than /24 (IPv4) or /48 (IPv6); addresses that are not public are refused. Unset, the list is disabled and nothing calls AWS; a secret that does not exist or holds no value is an empty list, and so is a document that is not a list, even over a list read before; a read with no answer within 10 seconds is a failed read, and after three failed reads in a row the list is emptied (a role allowed to read the secret only by name, as the task's is, gets an access denial for a secret that does not exist: that reads as `failing`, not `missing`, and empties the list after those three reads); a list not read for four refresh cycles counts as empty whatever happens to the refresher.
- No address from the list reaches an application log, a response or `GET /config`. `/config` publishes `ipAllowlist`: whether it is on, how many entries are in force and how its last read went (`ok`, `unreadable`, `missing`, `failing`, `stale` or `never`), as it stands at each request. A rejected stack key sent from an allowlisted address is logged without the address.
- `emporium` joins the stack services (`UVD_STACK_KEY_SHA256_EMPORIUM`), inactive until its digest is configured.
- New dependency: `aws-sdk-secretsmanager` 1.101; no other crate in `Cargo.lock` changes.

### Terraform

- `aws_secretsmanager_secret.stack_key_digest_emporium`, declared without a value, applied by hand (the pipeline cannot create secrets). The allowlist secret (`var.ip_allowlist_secret_name`, default `uvd/allowlist/home`) is one for the whole stack, created and loaded by hand outside Terraform: no repository declares it.
- `aws_iam_role_policy.ip_allowlist_read`: `secretsmanager:GetSecretValue` on the allowlist secret, by name, for the task role. The image deploy applies it with the other task-role policy (the only role whose inline policies the pipeline may write). Until it is applied the task cannot read the list and exempts no address.
- The task definition gains `UVD_IP_ALLOWLIST_SECRET` (the secret's name, never its contents).
- Emporium's digest reaches the task definition and the execution role only with `var.stack_key_emporium_loaded = true`.

## [2.46.1] - 2026-09-29

- `POST /settle`: a successful x402r escrow settle (`escrow` / `commerce`) or `refund`-extension deposit is now kept under its `Idempotency-Key`, as an `exact` settle is: a retry with the same key and body gets the first response back, byte for byte, with `Idempotent-Replayed: true`, and the same key with another body gets `409 idempotency_key_conflict`. Only successes are kept, so a failed settle can still be retried.
- `POST /settle`: a retry of a successful `exact` settle with the same `Idempotency-Key` and body gets the first response back, byte for byte, with `Idempotent-Replayed: true`. The same holds for responses kept before this release.
- `SettleResponse` reads the settlement hash under `transaction`, `transactionHash` or `transaction_hash`, and under all three at once, which is how the facilitator writes it; `x402-axum`'s `FacilitatorClient::settle` now reads the facilitator's settle response. A document whose names carry different hashes is refused.

## [2.46.0] - 2026-09-27

### `GET /health/ready`: each chain is warned by what its gas costs

- A signer reads `degraded` at its chain's own warning or fewer settles, no longer below one number for every chain. That warning is as many settles as $20 of the chain's gas pays for, at the fee cap the probe just read, never fewer than 20 nor more than 100. At today's costs every chain keeps 100 except Ethereum, whose settle reserves 0.00065 ETH at its 5 gwei floor fee cap: it reads `degraded` at 20 settles or fewer and `ok` above. When a chain's fee cap rises its warning falls toward 20, and when it falls it rises toward 100. `down` is unchanged: below `minSettles` (10).
- The comparison is now inclusive: a signer with exactly its warning's number of settles is `degraded` (on a chain warned at 100, 100 settles read `ok` before and read `degraded` now).
- The dollar cost of a settle comes from a table of reference prices for each gas currency, declared and dated in `src/readiness.rs` (read 2026-09-27). Nothing is fetched while probing. A testnet, a chain whose gas currency the table does not price, and a chain that prices gas at zero get 100. Native Hedera is priced at its max transaction fee, the reservation its settles are counted by.
- Each row carries `warnSettles`, the warning its signers were graded against (absent when the chain could not be read). `thresholds` keeps `warnSettles`, now the ceiling, and adds `warnSettlesFloor`, `warnBudgetUsd`, `warnPricesAsOf` and `warnOverrides`.
- New settings: `HEALTH_READY_WARN_SETTLES_FLOOR` (default 20, between `HEALTH_READY_MIN_SETTLES` and the ceiling) and `HEALTH_READY_WARN_SETTLES_<NETWORK>` (one chain's warning instead of the rule's, e.g. `HEALTH_READY_WARN_SETTLES_ETHEREUM`; raised to the minimum when set below it). `HEALTH_READY_WARN_SETTLES` is the ceiling, default 100 as before.
- Nothing else reads this state: `/supported`, `/networks.json` and Bazaar listings do not, and the landing's dot still lights only under 10 settles or for a reason other than gas.

### Low-balance alarms

- `alerts.tf` derives each chain's floor from that chain's warning (`warn_settles_by_chain`), not from one `warn_settles = 100`. Ethereum's threshold falls from 0.065 ETH (100 settles at 5 gwei) to 0.013 ETH (20 settles), still above its declared 0.0035; every other threshold is unchanged, and every derived alarm's description now names its own warning. A test fails when the map disagrees with the binary at the fee caps the file records, and prints the one to paste; it also fails if the deployment sets any `HEALTH_READY_WARN_SETTLES*` variable the alarms would not follow. Not applied by the deploy: `terraform apply -target=aws_cloudwatch_metric_alarm.chain_balance_low`.
- `scripts/gas_reserve_floors.py` prices each chain's floor at that chain's warning, read from `alerts.tf`.

## [2.45.0] - 2026-09-27

### `POST /register`

- Solana: a half-minted identity is resumed only by a retry of the request that minted it (same `agentUri` and `recipient`, within 24 hours; the record lives in memory, like the EVM recovery record); any other match is `409` with `mint.errorCode = "held_identity_not_resumable"` and `mint.status = "not_minted"`, and nothing is sent.
- Solana: a new mint goes out as one transaction or not at all. One that would not fit (more than 4 `metadata` entries, or over 1232 bytes with long values) is refused with `400` and `mint.errorCode = "mint_not_atomic"`, and a `metadata` key given twice with `400 metadata_duplicate_key`, both before anything is read or sent.
- EVM: when the delivery after a mint fails (the transfer reverts, or its receipt is fine but `ownerOf` is not the recipient afterwards), the identity is retired on the spot (its `agentURI` is set to `https://facilitator.ultravioletadao.xyz/erc8004/retired`, from the wallet that minted it) before the recovery record is written; not when the agent id came from the `totalSupply` fallback instead of the mint's `Registered` event. Repeating the same request within 24 hours puts the URI back and retries the delivery of that same identity: if the URI cannot be put back it is not delivered, and if the delivery fails again it is retired again. The response's `error` says whether the retire went through.

### `scripts/erc8004_custodied_identities.py`

- Sends its own `User-Agent` (public nodes answer `403` to urllib's), retries a call that got no answer (a dropped connection, a timeout, `429`, `5xx`) up to three times with a growing wait, halves an `eth_getLogs` range that times out as it already did one the node refuses, and when the node cannot answer `eth_getCode` at old blocks, including with an HTTP `400`, says to pass `--from-block`. A read that never got an answer stops the run rather than being read as a burned token.

## [2.44.0] - 2026-09-26

### `POST /register` no longer mints what it should not

- `agentUri` must be `https://` on a public DNS name, or `ipfs://<cid>`, and at most 2048 bytes. Refused with `400` and an `errorCode` before anything is locked, read from the chain or sent: `agent_uri_missing`, `agent_uri_too_long`, `agent_uri_malformed` (whitespace, control characters or a `\` anywhere, no host, a host no URL parser accepts, an `ipfs://` authority that is not a bare content id), `agent_uri_scheme` (`http://`, `data:` and anything else), `agent_uri_credentials` (a user or password before the host), `agent_uri_ip_literal` (an IP in any form a URL parser reads as one: dotted, decimal, hex, percent-encoded, IPv6), `agent_uri_non_public_host` (`localhost`, `.localdomain`, `.local`, `.internal`, `.lan`, `.home`, `.corp`, `home.arpa`, `.test`, `.invalid`, `.example`, `.onion`, a single label), `agent_uri_embedded_ip` (four octets inside the name, dash- or dot-separated, on any domain; and the wildcard-DNS services `sslip.io`, `nip.io`, `xip.io` and others) and `agent_uri_tunnel` (`ngrok`, `trycloudflare`, `cfargotunnel`, `loca.lt`, `serveo`, `localhost.run`, `pinggy`, Tailscale `ts.net`, Codespaces `app.github.dev` and others). The domain lists are `config/erc8004_agent_uri_rules.json`, compiled in. Every URI the stack's own callers build (`https://execution.market/{workers,publishers,agents}/<address>`) passes.
- `recipient` is required: `400 recipient_required`. The facilitator used to keep the identity when it was omitted. Naming one of the facilitator's own signers is `400 recipient_is_facilitator`, and the zero address `400 recipient_invalid`. On EVM a recipient with code must answer `onERC721Received` (simulated with `eth_call` from the registry, as `safeTransferFrom` will call it): otherwise the transfer would revert after the mint and leave the identity with the facilitator, so it is `400 recipient_cannot_receive`, and a code read that fails is `503 recipient_check_unavailable`, `retryable: true`. A recipient balance that cannot be read (the duplicate-identity check) is now `503` with no mint attempted instead of being skipped.
- The recipient is screened against the compliance lists `/verify` and `/settle` use (OFAC and the custom blacklist) before any path that delivers an identity. A blocked recipient gets `403 recipient_blocked` and nothing is minted or handed over; lists that cannot be read give `503 recipient_screening_unavailable`, `retryable: true`.
- Refusals keep the usual body (`success: false`, `error`, `network`), add `errorCode`, and on Solana carry `mint.status = not_minted`. `GET /register`, `/docs` and the `/erc8004` page say `recipient` is required and what `agentUri` may be.

### Retiring identities the facilitator holds

- `POST /erc8004/admin/retire-identity` (`{network, agentId, dryRun?}`): points the `agentURI` of an EVM identity one of the facilitator's signers owns at `https://facilitator.ultravioletadao.xyz/erc8004/retired`, through the running service: behind the `ERC8004_ADMIN_TOKEN` gate (404 when unset) and the writer lease, sent with `setAgentURI` from the owning signer through the provider's own nonce manager. It reads the owner and the current URI first: somebody else's identity is `409 not_held_by_facilitator` and nothing is sent; `dryRun` answers `would_retire` with the current URI and the `/register` rules it breaks; an identity already retired answers `already_retired` and sends nothing. A send whose receipt does not come back in time is `504 unconfirmed` with the transaction; repeating the call is safe.
- `GET /erc8004/retired`: the ERC-8004 registration file those identities point at, `active: false`.
- `scripts/erc8004_custodied_identities.py` (read-only): lists every identity the facilitator's wallet still holds on a network, found through the ERC-721 `Transfer`s into it and confirmed with `ownerOf`, with each `tokenURI` judged by the same rules as `/register` (tested against the same corpus as the Rust guard, `tests/fixtures/erc8004_agent_uri_cases.json`). Suspicious URIs are printed defanged; `balanceOf` is checked against the count.

### Infra and CI

- Terraform: `ERC8004_DAILY_WRITE_CAP_ETHEREUM=300` in the task definition, temporarily, while KarmaCadabra backfills its pending Ethereum ratings; the entry is deleted, and the built-in 100 applies again, once that backfill is done.
- The drift gate goes red when the deploy's targeted plan changes an `aws_iam_*` resource the CI user may not write (every role policy but the task role's is explicitly denied to it, on purpose), with the `terraform apply -target=...` to run by hand on 1.9.8 before merging. Until now such a change planned clean, merged green, and failed the deploy half-way. `scripts/drift_gate_iam.py` evaluates each change against the CI policy as it is live in the plan's state and never prints an account ID or an ARN.

## [2.43.0] - 2026-09-26

### Stack identities and admission

- Stack identities: a request carrying a recognized `X-UVD-Stack-Key` is not charged to its address by any per-IP rate limit, and the response names the service in `x-ratelimit-exempt`. One key per service (`execution-market`, `karmakadabra`, `describe-net`, `meshrelay` by default, `UVD_STACK_SERVICES` to change the list); the facilitator holds only the SHA-256 of each (`UVD_STACK_KEY_SHA256_<SERVICE>`, comma-separated during a rotation, empty to revoke) and compares it in constant time. An absent, malformed, unknown or revoked key is charged like any other caller, never answered `500`. It is logged with the caller's address and path, never its value. The key is marked sensitive on arrival and appears in no log line, response or `/config`. `scripts/stack_key.py` writes a key and its digest as two separate secret bodies, one for the client and one for the facilitator. Nobody is exempt until a digest is configured.
- Admission, checked before any route runs, with `/health` never refused. In order:
  - A ceiling of requests in flight per client address (`MAX_INFLIGHT_PER_CLIENT`, default 32). Past it the request answers `429` with code `too_many_concurrent_requests` and `retry-after: 1`. Stack identities skip it, like every per-IP limit.
  - The whole body must arrive within a total deadline (`REQUEST_BODY_DEADLINE_MS`, default 5000). Past it the request answers `408` with code `request_timeout` and the connection closes. A body cut by the 64 KiB limit answers a JSON `413 payload_too_large`.
  - A ceiling of concurrent requests per task (`MAX_INFLIGHT_REQUESTS`, default 512), for every caller, stack identities included. Past it the request answers `503` with code `overloaded` and `retry-after: 1`. The slot is taken only once the body is in, so an upload that never finishes holds none; it is held until the response is produced, not while a stream is written.
- `GET /config`: every per-IP budget in force (routes, period, burst, default, override variables), the stack identities by service name and how many credentials each holds, the admission limits above, and the ERC-8004 daily write limit per network.
- The eight per-IP budgets, their defaults and their overrides now live in `src/rate_policy.rs`, the one place every governor is built and mounted. No default changed. New overrides: `VERIFY_SETTLE_RATE_PER_MS`/`_BURST`, `DISCOVERY_REGISTER_RATE_PER_MS`/`_BURST`, `DISCOVERY_READ_RATE_PER_MS`/`_BURST`, `EVENTS_RATE_PER_MS`/`_BURST`, `ERC8004_WRITES_RATE_PER_MS`/`_BURST`; the identity, secondary-read and human-page variables keep their names.
- Unchanged, and not skipped by a stack identity: the ERC-8004 daily write limit (it protects the gas the facilitator pays) and the RPC provider throttle (`RPC_MAX_CU_PER_SECOND`). An MCP settle forwarded to the writer-lease holder carries `X-UVD-Stack-Key` along with `X-Forwarded-For`.
- Infra (2026-09-26, same 2.43.0 binary, no version change): the task definition maps `UVD_STACK_KEY_SHA256_EXECUTION_MARKET`, `_KARMAKADABRA`, `_DESCRIBE_NET` and `_MESHRELAY` from the `sha256` field of their own Secrets Manager secrets (`facilitator-stack-key-digest-<service>`) through `secrets`, never `environment`, and the execution role may read those four and none of the clients' key secrets. `GET /config` then reports `stackIdentities.active` = 4.

### Escrow on Arc

- Arc and Arc testnet join the escrow networks on the canonical commerce-payments v1.0.0 contracts, through the PaymentOperator v3 interface: `release` is a `capture` and `refundInEscrow` voids what is still capturable. A refund of nothing capturable answers `409 nothing_to_void`, an amount of 0 `422 amount_required_on_generation`, any other amount than the capturable one `422 partial_refund_unsupported_on_generation`, and a failed chain read `502 chain_read_unavailable`, retryable; none of them sends a transaction. `authorize` on Arc checks the payer's signature over `ReceiveWithAuthorization` under the token's domain before anything is sent.
- `/supported` announces an Arc escrow entry only once the declared operator has verified itself on that network: its `ESCROW()` is the declared escrow and its bytecode carries the v3 selectors, read at startup and every 10 minutes. Until then a new authorization answers `503 operator_not_verified`; `release`, `refundInEscrow` and `/escrow/state` never wait on it, and a failed read never stops the process. The Arc `commerce` entry names the canonical v1 contracts.
- Every v3 write on Arc (authorize, capture, void) checks, before signing, that it goes to `paymentInfo.operator` (else `400 operator_mismatch`) and that the address has code (else `422 operator_has_no_code`; a failed read is `502 chain_read_unavailable`, retryable). Every other escrow network keeps exactly the calls it made before.
- The landing's escrow grid and `/docs` list the escrow networks the code serves, Arc included; Arc's icon there comes from `/networks.json`, like every other.

### Interop manifest and RateLimit headers

- `GET /.well-known/uvd-stack.json`: the service's `uvd.stack/1` interop manifest, generated at runtime: `app`, `version` and `git_sha` of the running build (`FACILITATOR_GIT_SHA`, passed as a build argument; `0000000` without it), the `api` and `mcp` doors with `auth: ["none"]`, `service_signer: null`, `charges: false`, liveness and readiness URLs, links to the other agent documents, and `rate_limits`: every per-IP bucket the router mounts, as `limit` per `window_s` on the door it guards. Those are the budgets `GET /config` publishes, with the same numbers. Linked from the API catalog, `/llms.txt`, `/index.md`, `/skill.md`, `/auth.md` and the OpenAPI document.
- `RateLimit-Policy` and `RateLimit` (draft-ietf-httpapi-ratelimit-headers-11) on every response charged to a per-IP budget, `429` included: `"verify-settle";q=30;w=60` and `"verify-settle";r=29;t=2`. A caller that sends at most `q` requests in any `w` seconds is never refused. The name is the one `GET /config` gives the budget (its budget names are now `verify-settle`, `discovery-register`, `discovery-read`, `events`, `identity-read`, `secondary-read`, `human-pages` and `erc8004-writes`); `/mcp` and `/settle` share `"verify-settle"`. A recognized stack identity is charged to no budget and gets `x-ratelimit-exempt` and neither header. CORS exposes `ratelimit-policy`, `ratelimit` and `retry-after`. No limit changed.
- MCP: each tool declares its class in `_meta["uvd/clase"]` (`x402_supported` a read, `x402_accepts` and `x402_verify` the payment rail, `x402_settle` moves money); `x402_supported` publishes an `outputSchema` and returns the same document in `structuredContent`.

## [2.41.0] - 2026-09-24

- `GET /networks.json`: one row per network `/supported` serves, with what a network picker needs and `/supported` does not carry: `id` (the v1 name; the CAIP-2 id for native Hedera, as on `/supported`), `caip2`, `family`, `chainId` (EVM; `null` elsewhere), `testnet`, `displayName`, `explorer` (`base`, plus `tx` and `address` templates with a `{tx}` / `{address}` placeholder), `icon` (absolute URL of a PNG the facilitator serves), `schemes`, and `tokens` (`symbol`, `address`, `decimals`, `eip712`, `usdPegged`, `icon`). The rows are built from the `/supported` body itself: every identifier `/supported` publishes is some row's `id` or `caip2`, and no row names anything else. `eip712` is the domain `/verify` resolves for that deployment. Presentation comes from `config/supported_tokens.json`, now compiled in; a served network it does not describe keeps its row, with `explorer` and `icon` null. Cached five minutes. `/supported` is unchanged. Not to be confused with `/networks`, the HTML page.
- `config/supported_tokens.json` now says what is served: BSC lists AUSD only (its USDC has no ERC-3009 and was never served), Sui USDC only, XRPL testnet XRP, RLUSD and USDC, and Ethereum Sepolia no `exact` token (`exactServed: false`: production configures no RPC for it, and serves `fhe-transfer`, `escrow` and `commerce` there). Native Hedera mainnet and testnet are added. Every network gains `displayName`, `icon` and `explorerPaths`; every token `usdPegged` and `icon`. Two dead explorers are replaced: HyperEVM testnet (`testnet.purrsec.com` answers 404 even on `/`) by `explore-testnet.hyperpc.app`, and Algorand testnet (`testnet.allo.info` does not resolve) by the Pera explorer the landing already linked. Tests fail when the file lists a token `/supported` does not publish for a network, misses one, or misses a network.
- The landing, `/networks` and `/events/live` type no explorer and no icon; they read both from `/networks.json`, and a test fails if either comes back into `static/`. `/x402.js` (loaded as `?v=20260924`) loses `ICONO_DE_RED` and `ICONO_DE_TOKEN` and gains `loadNetworks` / `hydrateNetworks`: landing cards, wallet links and the escrow and upto contract links only name their network, and Sui's and native Hedera's addresses are the `feePayer` `/supported` publishes. `/events/live` links transactions on every network `/networks.json` describes; it knew 14. `/networks` looks as it did: its wallet table keeps its rows, order and labels, with each row naming its network for the icon and the explorer link, and Sui's addresses read from the `feePayer` in `/supported`. If `/networks.json` cannot be read, icons fall back to their monogram and addresses stay as text, never a guessed link, and the landing says its stablecoins are unavailable rather than listing none or counting 0. The Solana Devnet card on the landing opens its explorer again; its `onclick` had a syntax error.
- Infra: Arc mainnet settles through the `arc` key of the `facilitator-rpc-mainnet` secret, mapped into the task definition's `secrets` (`RPC_URL_ARC`), instead of the public `rpc.mainnet.arc.io`, which rate-limits by IP and answers 429 without `Retry-After`. The variable leaves `environment`. Arc testnet has no premium endpoint and keeps its public one, and the balances Lambda keeps the public endpoints for both: it only reads balances, and a Lambda has no `secrets` block to hold a URL with a key.

## [2.40.0] - 2026-09-23

- Durable facilitator receipts for Base: `exact` payments on `base` (`eip155:8453`, USDC and EURC, x402 v1 and v2) are admitted through the receipt service that Arc and native Hedera already use. `GET /receipts` and `/supported.facilitatorReceipts` list `eip155:8453`. Base Sepolia and every other network are unchanged. The before/after table for a Base `exact` caller is in `docs/facilitator-receipts.md`.
- A settlement under a receipt admission (Arc and Base) is no longer retried with a new nonce after the node refuses the prepared transaction on nonce grounds. An admission holds one transaction, so that retry could only allocate and sign a second one that the admission refused to store, and its nonce was never broadcast. It is answered as a failure after the send (2.39.6): `502 upstream_nonce_or_mempool` with `retryable: false`, the stored `transaction` and its `paymentId`, no `Retry-After`, and the receipt `unknown`, which resends reconcile or rebroadcast; the buyer resends the same request, never signs a replacement. The signer's next settlement takes the node's nonce at once, including after a refusal in a `gap` phrasing. Settlements outside an admission retry as before.
- `docs/facilitator-receipts.md`: the Base table also covers requests carrying `X-UVD-Purchase`, the 24-hour Idempotency-Key cache, admissions released before anything was sent (`reservation_abandoned`) and nonce refusals.
- `/skill.md`, `/index.md`, `/mcp.md`, `/llms-full.txt` and the README name Base in the receipts section.

## [2.39.6] - 2026-09-23

- `/settle`: every failure answered after the transaction may have left the facilitator says so in its body: `"retryable": false`, no `Retry-After`, and `transaction` with its `paymentId` whenever they are known. Failures answered before anything was sent keep their answers, including the receipt rail's `503` with `safeToRetry: true`. A client that read a `5xx` without either as transient resent it; for a payment that did mine, that resend fails verification and ends with the buyer signing a second authorization.
- EVM: `broadcast_uncertain` and `receipt_pending` now carry `retryable: false`. The send path fills and signs before sending, so the hash exists before the bytes leave: a send whose answer is lost (a timeout, a dropped connection, a gateway `5xx`, a null or unreadable answer, retries exhausted by the transport) or that the node answers `already known` returns `502 settlement_unconfirmed` with that hash and is not sent again. `AlreadyKnown`, `known transaction` and `already imported` are read the same way; unlike `already known`, those phrasings were not measured against a node. It used to answer `502 upstream_rpc_unavailable` or `upstream_nonce_or_mempool` with `Retry-After: 30`. A node that answered and refused keeps its answer, and nonce handling is unchanged. `already known` is also classified as `broadcast_uncertain` wherever a failure is classified from text.
- Solana, NEAR, Stellar, Algorand, Sui and XRPL answer a submission whose outcome is unknown with `502 settlement_unconfirmed` and the hash in the chain's own encoding: Solana when `sendTransaction` loses its answer, its preflight answers `AlreadyProcessed` (never read as a confirmed success; the RPC's wording was not measured), or a confirmation read fails after it was accepted, and the settlement-account sweep (`settleSecretKey`) the same way, which answered `400 contract_call_failed`; NEAR on the node's own timeout, a routed request or a lost answer; Stellar, Algorand, Sui and XRPL when the submit's answer is lost; Algorand on `already in ledger`, Sui on `-32050` and on `already finalized`, XRPL on `tefALREADY` and `tefPAST_SEQ`. NEAR, Stellar, Algorand, Sui and XRPL used to answer these `200` with `success: false` and no transaction. A refusal by the node keeps its answer. The hash is computed before sending: NEAR's `CryptoHash`, Stellar's signature payload hash, the group's first transaction id on Algorand, the Sui digest, and XRPL's SHA-512Half over `TXN\0` and the signed blob, tested against xrpl-rust's own vector.
- Hedera: a failed write of the signed record, before or right after it was stored, answers `settlement_unconfirmed` with the transaction id, since recovery sends stored bytes later.
- `upto`, `escrow` and the `refund` extension answer a transaction that may have left with `502`, `success: false`, `retryable: false`, `error` (`settlement_unconfirmed` with `transaction` and `paymentId`, or `broadcast_uncertain`) and `errorReason`. `upto` and `refund` answered `400` with the error text, and the escrow scheme answered without the hash. `fhe-transfer`'s `502` carries `retryable: false` unless the request never reached the FHE facilitator or it answered `4xx`.
- A settle forwarded to the task that holds the EVM writer lease, whose answer was lost after it was sent, answers `502` with `reason: forward_unconfirmed` and `retryable: false`, without `Retry-After`. A hop that never reached the holder keeps `503 forward_failed` with `Retry-After: 5`. This applies to every forwarded EVM write.
- Receipts: a failure answered after the send latched or its bytes were prepared, with no chain verdict, is answered and stored with `retryable: false`, without `Retry-After`, and with the prepared `transaction` and its `paymentId` when the answer named none. `502 receipt_response_unreadable` after the settlement ran carries `retryable: false`, the prepared transaction and the receipt; it carried `retryable: true`.
- Docs: `docs/settle-errors.md` groups every `/settle` failure by what it means for a seller; the OpenAPI description of `POST /settle` (table with a body column, the rule, the forward and alternative-scheme answers), `/skill.md`, `/index.md`, `/mcp.md`, `/llms-full.txt`, the MCP server instructions, `docs/facilitator-receipts.md` and `tests/x402/TROUBLESHOOTING.md` say the same.

## [2.39.5] - 2026-09-23

- Landing: the chain logo next to each network name, in the Mainnets and Testnets grids, is at least as large as the stablecoin icons on the same card. The 96 px network images carry 12 px of transparent margin per side, so their 32 px box showed a 24 px glyph (28.9 px for Hedera) next to stablecoins drawn at 32 px, 38.8 px with their ring. Each logo is now sized so its visible glyph is 40 px, using each image's measured opaque share (Arc 100 %, Hedera 90.3 %, Stellar 81.3 %, Polygon 70.8 %, the rest 75 %), and negative margins keep the row's old 32 px height: no card grows, the name stays centred on the logo, and the stablecoin icons, type, colours, borders, grid order and the stablecoin filter bar do not change. The Zama FHE card's logo, the one network logo drawn as SVG, goes from a 30 px ring to 40 px the same way, without moving its card. Measured in a headless browser at 1440 px and 390 px.
- A frontend test decodes every network image, measures its opaque share and fails if a card's painted logo glyph is smaller than a stablecoin pill, if the stylesheet's assumed share drifts from the image, if the logo's width or height stops coming from that computation, or if a card logo gets an inline width or height or returns to the fixed 32 px box.

## [2.39.4] - 2026-09-23

- A configured network stays in `/supported`, and so on the landing, whatever its health. Through 2.39.3 a native Hedera ledger whose health check failed at startup was left out until the next deploy, with no retry: on 2026-09-23 both 2.39.3 tasks started while Hedera's consensus probe timed out (13:30:55Z and 13:31:28Z), and Hedera mainnet was absent from `/supported` (155 entries instead of 156) and from the landing's mainnet grid until a forced redeploy at 13:46Z. An Arc RPC answering for another chain likewise left Arc out. Both are now served, with the same alert as before.
- The startup checks run in the background and never decide whether a network is served. A Hedera health check that fails at startup logs `hedera_health_failed_at_startup` and runs again every 30 s, then every 60 s, until it passes, and then logs `hedera_health_recovered`. An EVM RPC that does not answer `eth_chainId` at startup (Arc included: `arc_rpc_chain_id_unverified`) is asked again on the same schedule until it gives a verdict; a mismatch logs `evm_rpc_chain_id_mismatch` for every EVM network. The only things that keep a network out of `/supported` are not configuring it and not compiling it in.
- `GET /health/ready` lists every configured network with its state and reason, including one that is failing: until now a Hedera ledger that failed at startup was absent from it too. Each entry gains `caip2` next to `network`, so native Hedera, which `/supported` names only as `hedera:mainnet` / `hedera:testnet`, can be matched. EVM RPCs are asked for their chain id on every refresh and a wrong one is `down` with `rpc_chain_id_mismatch` (`rpc: wrong_chain`) instead of being graded on balances read on another chain. Native Hedera reports its own reasons: `rpc_timeout`, `rpc_unreachable`, `store_unavailable`, `signer_key_mismatch`, and a sponsor balance below one max fee is `signer_gas_critical` rather than `rpc_unreachable`.
- Landing: each network card in the Mainnets and Testnets grids shows a small blinking red dot in its lower-left corner while `/health/ready` reports that network `down`, `degraded` for a reason other than gas, or with a signer under 10 settles; it is labelled with the state, in the page's language, and the reason (for example `down: signer_gas_critical`, in Spanish `caída: signer_gas_critical`). Nothing is shown while the network is `ok`, while it is only `degraded` / `signer_gas_low` with 10 or more settles left (Ethereum mainnet read 24 on 2026-09-23: that is for `/health/ready` and the balance alarms, which do not change), for networks the route does not probe, or when the route cannot be read. It refreshes every 60 s, stops blinking under `prefers-reduced-motion`, and changes no card's size, order, type or colours. `/x402.js`, which carries the new helpers, is loaded as `?v=20260923`.
- OpenAPI for `/health/ready` and the `network-startup-probe` alarm's description say the same.

## [2.39.3] - 2026-09-23

- Receipts: a settlement that ends after its admission but before anything leaves the facilitator no longer leaves its authorization `unknown` for good. That covers the EVM writer lease moving between routing and signing, a read, gas estimate, fill or signature that fails, and bytes that cannot be stored; on Hedera, a native transaction ID that cannot be stored. The admission is closed in place: the answer is `503` with `Retry-After`, `retryable: true` and `safeToRetry: true`, and the receipt is `rejected` with `refusalReason: reservation_abandoned`, the provider's code in `diagnosticCode`, no `settlement`, and `retry.action: resend`. The same request, resent, is verified again and admitted again under the same receipt at its next revision, so a client holding the first receipt sees the same `receiptId`. Only that request takes it back: another purchase capability is still `409 receipt_request_conflict`, and concurrent resends admit exactly one payment. Before this, every resend without the admitting binding answered `409 authorization_in_flight` indefinitely and the authorization could not be completed.
- Nothing is released once a transaction may have left: the EVM send path latches before broadcasting, prepared bytes and any transaction named in the answer keep the receipt as it is, and the close is a compare-and-set on the admitting revision, so bytes stored by a write that looked failed also keep it. Those outcomes stay `unknown` and are resolved by reconciliation, as before.
- A reservation whose store write could not be confirmed is never run; if it landed anyway it is closed the same way instead of staying in flight. Admissions and re-admissions are written with an idempotency token, so a write the store client resends after losing its answer reports its original success instead of leaving an admission nobody runs.
- `503 receipt_store_unavailable`, `receipt_signing_unavailable` and `receipt_reservation_uncertain`, answered before anything is sent, now carry `Retry-After` and `safeToRetry: true`, on `/settle` and `/verify`.
- Operator command for admissions stranded by earlier releases: `x402-rs receipts release-abandoned` lists `unknown` settle records with nothing prepared (older than `--min-age-secs`, default 900, or with an expired authorization); `--write --receipt-id <uuid>` closes them the same way, signed with the service key and with the same compare-and-set, so a settlement still holding one cannot store bytes and never sends. Read-only by default.
- Docs: `docs/facilitator-receipts.md` gains "Admissions that sent nothing" and the operator section, and loses the known limit this removes. The OpenAPI `503` of `POST /settle`, `/index.md`, `/skill.md`, `/mcp.md` and `/llms-full.txt` say how to read `safeToRetry` and `reservation_abandoned`.

## [2.39.2] - 2026-09-23

- Low-balance alarms (`chain_balance_low`) never sit below the point where `/health/ready` calls a signer `degraded`: each alarmed EVM mainnet takes `max(SETTLE_GAS_BUDGET × fee cap × warnSettles, its declared floor)`, with fee caps read by `scripts/gas_reserve_floors.py` on 2026-09-23, and native Hedera prices a settle at its 1 HBAR max fee. The derivation only raises floors: ethereum-mainnet goes from 0.0035 to 0.065 ETH and hedera-mainnet from 10 to 100 HBAR, the other 14 keep theirs; each description says which floor applies and how many settles it buys. Tests tie `alerts.tf` to `src/readiness.rs` and fail if a floor falls below the operator's of 2026-09-23 or a fee cap is zero, and `scripts/gas_reserve_floors.py --hcl` refuses to print a zero or a partial map.
- Arc canary: the gas guard is 3× the base fee of the block it just read, never above 200 gwei, instead of a fixed 50 gwei that refused to run during a real spike (81.64 gwei at block 21,205,139 on 2026-09-16); Arc's per-settle gas figures leave `docs/CHANGELOG.md` and `docs/networks/arc-operations.md` for `docs/reports/arc-settle-gas.json`, which `scripts/arc_settle_gas_report.py` rebuilds from the chain.
- Bazaar: `settleable` is decided by the networks this process has a provider for, the map `/supported` iterates, not by the `Network` enum; an offer on Sei (`eip155:1329`) or XDC (`eip155:50`) now reads `settleable: false` with `network-not-served` (one XDC listing read `true` on 2026-09-23).
- `GET /reputation/{network}/{agentId}` (EVM): when the registry refuses one `getSummary` over every client, the route reads groups of 100 clients (at most 32 calls, 4 at a time), isolates the clients it cannot read and answers 200 with a `coverage` object instead of 500; Arc testnet agent 1 (1,315 clients, one with 77,447 entries) reads 1,314 of them in 28 calls. That answer is cached for 60 s per agent and query, one such read runs per network at a time, and `coverage.readAtUnix` says when the registry was read.
- EVM RPC chain id: every configured EVM RPC is asked `eth_chainId` once per task start, in the background, and a mismatch is an alert (`evm_rpc_chain_id_mismatch`, counted by the new CloudWatch alarm `network-startup-probe`) while the network stays in `/supported`; Arc's own check no longer stops the process: a mismatch leaves that Arc network out, a probe that does not answer serves it with an alert; a test fails if an EVM network enters without a declared chain id.
- Native Hedera that fails its health check at startup is left out of `/supported` and alerts (`hedera_health_failed_at_startup`, same alarm) instead of stopping the process for every network; recovery of payments admitted before the restart still runs. No other provider probes its network at startup.
- Docs: the Arc integration plan of 2026-09-15 and its evidence are restored as historical documents, with their 64-hex values abbreviated and the full files at tag `archivo/arc-plan-2026-09-15`; the Hedera plan's scope note moves out of its YAML frontmatter, which parses again.
- `scripts/verify_landing_canonical.py` reads its five files as UTF-8 and its header carries its own output of 2026-09-23; the Arc native-event test runs on both Arc networks; the EIP-6492 refusal no longer carries Arc's text ("Use an EOA signature on this network.").
- Docs: `docs/networks/superficies.md` inventories every public surface where a network appears, generated or by hand, compiled or not, and what test catches its drift, measured on 2026-09-23; a duplicated heading in the 2026-09-17 docs handoff is fixed.
- Public surfaces: Hedera joins the chain-family lists of the landing's meta description (en/es), the MCP server description, its server card and `ard.json`, with a test over `NetworkFamily`; the unreferenced `og-arc-hedera.png`/`.svg` and their route are retired; the README version badge reads the live `/version` and SDK versions move from prose to PyPI and npm badges; the sitemap's `lastmod` values follow their files' commit dates.

## [2.39.1] - 2026-09-23

- Two testnets were published under a chain id that is not theirs, and are now published under the one their RPCs answer for. `celo-sepolia` is chain 11142220 (`eip155:11142220`); through 2.39.0 it was `eip155:44787`, which is Celo Alfajores. `hyperevm-testnet` is chain 998 (`eip155:998`); through 2.39.0 it was `eip155:333`. Measured on 2026-09-23 against the RPCs production uses: `rpc.ankr.com/celo_sepolia` answers `0xaa044c` and `rpc.hyperliquid-testnet.xyz/evm` answers `0x3e6`. The v1 names do not change, and no other network's entry in `/supported` changes: a test republishes production's 156-entry `/supported` through the new code, and only these two networks' CAIP-2 ids differ.
- Both USDC EIP-712 domains are `name` = `"USDC"`, `version` = `"2"` with the real chain id, as the contracts return them. The static table said `"USD Coin"` with the wrong id, which matches nothing on-chain. Celo Sepolia `0x01C5…C44E`: `DOMAIN_SEPARATOR()` `0x23f4…9578`, the old domain `0x9a13…253d`. HyperEVM testnet `0x2B33…D8Ab`: `0xf26c…465e`, the old domain `0xf0e7…ea09`. A plain EOA signature is still judged by the token's own simulation, so it verified before too; the static domain is what the EIP-6492 validator and DX402's payer-key recovery hash against.
- A v2 request naming `eip155:11142220` or `eip155:998` is now a payment on that network. Before, the conversion refused it as `Invalid CAIP-2 format`, so a v2 client naming the real chain could not pay.
- `eip155:44787` is not kept as an alias. `/verify` and `/settle` answer it with `400` and code `network_retired`, carrying `network` and `replacement` (`eip155:11142220`), in v1 and v2 and before the idempotency cache. The message reads "`eip155:44787` is not served; `celo-sepolia` is `eip155:11142220`". `POST /accepts` keeps `reason: network_unknown` and names the replacement in `detail`.
- `eip155:333` gets no such pointer. 333 is registered to another chain, EthStorage Mainnet, so pointing its callers at HyperEVM would be the wrong advice; it is refused like any chain this facilitator does not serve.
- Nothing in the stack sends either old id: neither SDK (npm 2.97.0, PyPI 0.88.0) contains them, and the discovery catalog held no resource on 44787 or 333.
- The discovery catalog no longer maps a feed's `alfajores` / `celo-alfajores` onto celo-sepolia: they keep their own id, `eip155:44787`, and read as unsettleable.
- Static surfaces follow: `/.well-known/x402`, the icon map in `/x402.js`, the Celo Sepolia wallet card's explorer link (`sepolia.celoscan.io`; the Alfajores explorer redirects to its home page), `config/supported_tokens.json`, `.env.example` (neither testnet's RPC there resolves any more) and the README testnet table. A test now fails when `/.well-known/x402` or `/x402.js` stops matching `Network::to_caip2`.
- `/skill.md` (and `/llms-full.txt`, regenerated) said HyperEVM testnet's USDC is named `"USD Coin"`; it is `"USDC"`. Base is now the example of a name that flips between mainnet (`"USD Coin"`) and testnet (`"USDC"`).
- The ERC-8004 registries on Celo Sepolia are unchanged: read on 11142220 through two RPCs, all three are 130-byte proxies with the Base Sepolia implementations and `getVersion()` = `2.0.0`.

## [2.39.0] - 2026-09-23

- Receipts: a resend of an admitted authorization gets the original answer back only when it carries the `X-UVD-Purchase` capability or the `Idempotency-Key` that admitted it. That is how a lost response is recovered, and it is unchanged, including `202 settlement_in_progress` while the payment is in flight. Without that binding, `/settle` answers `409 authorization_already_settled` (confirmed) or `409 authorization_in_flight` (pending or unknown), carrying the receipt, and `/verify` answers `isValid: false` with the same reason, read from the stored receipt without simulating the authorization again. A storage fault while the binding is resolved answers `503 receipt_store_unavailable` on both, never a verdict. The Idempotency-Key must be the same value on `/verify` and `/settle`. Neither carries `success: true` or `Idempotent-Replayed`. A payment made under a purchase context still answers `409 receipt_request_conflict` to any other context, without its receipt, and a rejected payment is replayed as before. This applies to Arc and native Hedera, the networks with receipts today.
- Receipt admission never takes a request that `/settle` routes to its own settlement path, even when its inner requirements say `exact`: the `upto`, `escrow`/`commerce` and `fhe-transfer` schemes (top level, `paymentPayload` or x402 v2 `paymentPayload.accepted`) and the x402r `refund` extension.
- Receipts lowercase EVM addresses for every EVM network, not only for Arc by name. Nothing changes for Arc.
- Durable receipts for Base, prepared but not announced: the tests drive Base's `exact` path through admission (concurrency, replays, address normalization, the local DynamoDB test). `GET /receipts` and `/supported.facilitatorReceipts` still list Arc and native Hedera only, and a Base settle keeps its current responses.
- The shared signed vectors in `tests/fixtures/facilitator-receipts-v1.json` gain Base USDC and EURC. A new test rebuilds every vector from its synthetic inputs, so the file cannot drift from what the code signs.
- Docs: `docs/facilitator-receipts.md` gains "Replays of an admitted authorization"; the OpenAPI `202`/`409` of `POST /settle` and the receipts section of `/index.md`, `/skill.md`, `/mcp.md` and `/llms-full.txt` describe the binding.

## [2.38.0] - 2026-09-23

- Rater-signed ERC-8004 feedback on Arc mainnet: `POST /feedback/evm/prepare` and `/feedback/evm/submit` (and the response pair) serve `arc` through Execution Market's v4 `FeedbackDelegate` `0x955Cc9fB…84f1`. Read on two RPCs before it was added: 5857 bytes, `VERSION()` = 4, pinned to the mainnet reputation registry `0x8004BAa1…9b63`. `arc-testnet` still has no delegate and still answers 400 on these routes.
- Base Sepolia moves to its v4 delegate `0x9551263b…F787` (deployed by Execution Market on 2026-08-25). The table still pointed at the v3 `0x1AaEA468…5b45`, so Base Sepolia served the EIP-191 digest instead of typed data, and the response rail answered `relay_response_needs_v4` there. A rater still delegated to the v3 is reported as `delegated: false` and signs a fresh authorization.
- `/docs`: the relayed-feedback availability list names `arc`, and the `/feedback/evm/submit` example uses the Base Sepolia delegate that is actually served. `/erc8004` no longer says the rail is on `base-sepolia` alone, in English and Spanish. Tests now fail when either list, or the example, drifts from the delegate table.

## [2.37.1] - 2026-09-22

- Link previews are network-agnostic again. The landing's `og:description` goes back to its text from before #70 (83ac6d07), without the chain-family count: "Gasless x402 verify and settle. No fee, no account, no API key." Every page (`/`, `/x402`, `/dx402`, `/erc8004`, `/bazaar`, `/networks`, `/mcp`, `/integrar`, `/stats`, `/events/live`) goes back to `og:image` = `logo.png`, and loses the Arc/Hedera card's `og:image:width`, `og:image:height` and `og:image:alt` and the `twitter:card`/`twitter:image` tags that #70 added.
- The facilitator's own description no longer singles out Arc or Hedera: the A2A agent card (`/.well-known/agent-card.json` and `/.well-known/agent.json`), the opening of `/index.md` (and so of `/llms-full.txt`), `/mcp.md` and the "What it is" paragraph of `/mcp`, in English and Spanish.
- Network lists no longer single one out either: the family lists in `/index.md` and `/llms.txt` say `EVM` instead of `EVM (including Arc)`, and the family summary on `/networks` drops "including Arc and native Hedera" (English and Spanish).
- `/index.md` opens with its general sections (API, agent resources, links). The "Arc and native Hedera" section moves after them, next to the receipts section, with its content unchanged. `/llms-full.txt` is regenerated. Per-network instructions are unchanged everywhere.
- No page references `og-arc-hedera.png`/`.svg` any more. The files stay, and the `/og-arc-hedera.png` route still serves the PNG.

## [2.37.0] - 2026-09-22

- ERC-8004 identity and reputation on Arc mainnet (`arc`) and Arc testnet (`arc-testnet`), using the canonical registries: identity `0x8004A169…a432`, reputation `0x8004BAa1…9b63` and validation `0x8004Cc84…AB58` on mainnet; `0x8004A818…BD9e`, `0x8004B663…8713` and `0x8004Cb1B…4272` on testnet. All six were read with `eth_getCode` against the RPCs the facilitator deploys (`rpc.mainnet.arc.io`, `rpc.testnet.arc.io`): 130-byte proxies whose EIP-1967 implementation is the one Base and Base Sepolia run, `getVersion()` = `2.0.0`, `ownerOf(1)` answered on both. The ERC-8004 set grows from 21 to 23 networks (13 mainnets + 10 testnets). Arc payments are unchanged: still `exact` only, with no `upto`, escrow or relayed (EIP-7702) feedback, because no feedback delegate is deployed on Arc yet.
- `test_supported_networks_list` runs again. Its `#[test]` attribute had been duplicated onto the test above it, so it never ran and still asserted 20 networks while the list held 21.
- The OpenAPI ERC-8004 prose names every network in the set, and a test now fails when a network is missing from it or the stated count drifts.

## [2.36.5] - 2026-09-22

- The ERC-8004 Solana senders count a write against its network's daily limit before the transaction goes out, and give the place back only if the RPC refuses the transaction in preflight.
- `POST /register` on an EVM network refuses a recipient that is not an EVM address with 400, before anything is minted.
- The built-in daily ERC-8004 write limit for `arc` and `arc-testnet` is 100.
- Terraform: the Arc mainnet low-balance alert gets its own threshold in place of the default.
- A test pins the ERC-8004 write rate-limit period to exactly 12 seconds.

## [2.36.4] - 2026-09-22

- ERC-8004 writes that send a transaction (`/register`, `/feedback` and the `/feedback/*` submits) are limited per network per UTC day. Past the limit a write answers 429 with code `erc8004_daily_write_limit` and a `Retry-After` that runs to 00:00 UTC, without touching the chain. A write only keeps its place in the count if a transaction was broadcast. Limits: `ERC8004_DAILY_WRITE_CAP` for every network and `ERC8004_DAILY_WRITE_CAP_<NETWORK>` for one; `ENABLE_ERC8004_WRITES` still turns every write off.
- A test pins the period of the ERC-8004 write rate limit.

## [2.36.3] - 2026-09-22

- The ERC-8004 write routes (`/register`, `/feedback` and `/feedback/*`) draw on a per-IP budget of their own: 1 token every 12s, burst 30. `/discovery/register` and the bazar admin routes keep theirs (1 token every 12s, burst 250).
- The per-IP rate limiter accepts an IPv6 address in square brackets without a port, the form the load balancer appends.
- The MCP server copies every `X-Forwarded-For` line onto the request it forwards, not only the first.
- Terraform declares the load balancer's `xff_header_processing_mode = "append"`, the value it already runs with.

## [2.36.2] - 2026-09-22

- Per-IP rate limits key on the client address the load balancer appends to `X-Forwarded-For` (the header's last entry), and on the TCP peer when the header is absent; `X-Real-IP` and `Forwarded` are no longer read. The server now carries `ConnectInfo`, so a direct connection without the header is keyed on its peer instead of answering 500 `rate_limit_key_unavailable`. A test fails if any governor in `src/` keys on anything else.
- Docs: EURC on Arc mainnet is no longer described as pending. A funded 0.01 EURC x402 v2 payment was verified and settled on 2026-09-22 (tx `0xd9de3864e11698cf730664147ac383acb763279056ac091bab57cfd3bf536128`); Arc testnet funded acceptance remains pending.

## [2.36.1] - 2026-09-17

- Return HTTP 200 for authorized receipt lookups even when the original payment returned an HTTP error; preserve its signed status and the original POST response.
- Raise the Hedera testnet daily reservation ceiling to 12 HBAR for the expanded acceptance matrix; retain the mainnet ceiling of 10 HBAR.
- Document the required execution-role secret grant before deploying a new receipt signing key.

## [2.36.0] - 2026-09-17

- Add portable signed facilitator receipts for Arc exact USDC/EURC and Hedera USDC, including both mainnet and testnet.
- Bind receipts to purchase and authorization; preserve payment state independently of the merchant HTTP result.
- Persist and resume the original authorization, expose private receipt lookup, and verify Ed25519 provenance with trusted issuer keys.
- Document recovery limits, merchant propagation and the pending live EURC acceptance.
- Shuffle mainnet/testnet blockchain cards once per page load; filters and language changes retain that visit's order.
