use super::*;
use crate::idempotency_store::{IdempotencyRecord, IdempotencyStore, IdempotencyStoreError};
use crate::types::{MixedAddress, SettleRequest, SettleResponse, SupportedPaymentKindsResponse};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone)]
struct MockFacilitator {
    invalid: bool,
}
impl ProviderMap for MockFacilitator {
    type Value = NetworkProvider;
    fn by_network<N: std::borrow::Borrow<Network>>(&self, _: N) -> Option<&Self::Value> {
        None
    }
    fn values(&self) -> impl Iterator<Item = &Self::Value> + Send {
        std::iter::empty()
    }
}
impl HasProviderMap for MockFacilitator {
    type Map = Self;
    fn provider_map(&self) -> &Self {
        self
    }
}
impl Facilitator for MockFacilitator {
    type Error = StatusCode;
    async fn verify(&self, _: &VerifyRequest) -> std::result::Result<VerifyResponse, Self::Error> {
        if self.invalid {
            Ok(VerifyResponse::invalid(
                None,
                crate::types::FacilitatorErrorReason::FreeForm("invalid_signature".into()),
            ))
        } else {
            Ok(VerifyResponse::valid(MixedAddress::Evm(
                "0x1111111111111111111111111111111111111111"
                    .parse()
                    .unwrap(),
            )))
        }
    }
    async fn settle(&self, _: &SettleRequest) -> std::result::Result<SettleResponse, Self::Error> {
        panic!("use the guarded closure")
    }
    async fn supported(&self) -> std::result::Result<SupportedPaymentKindsResponse, Self::Error> {
        unreachable!()
    }
}

fn service_fixture() -> Arc<Service> {
    Arc::new(Service {
        store: Arc::new(store::MemoryStore::default()),
        signing_key: Some(SigningKey::from_bytes(&[7; 32])),
    })
}

#[tokio::test]
async fn pre_receipt_cache_preserves_success_and_conflict_without_a_fabricated_receipt() {
    let old = crate::idempotency_store::IdempotencyRecord {
        idempotency_key: "before-upgrade".into(),
        request_hash: "original-body".into(),
        response_json: serde_json::to_string(&value(success()).await).unwrap(),
        expires_at: now() + 60,
    };
    let replay = legacy_response(old.clone(), "original-body");
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(replay.headers()["idempotent-replayed"], "true");
    let cached = value(replay).await;
    assert_eq!(cached["success"], true);
    assert!(cached.get("receipt").is_none());
    let mut migrated = old.clone();
    migrated.request_hash = crate::idempotency_store::hash_request_body(&body(1));
    let cache = Arc::new(LegacyCache::default());
    cache
        .0
        .lock()
        .unwrap()
        .insert("before-upgrade".into(), migrated);
    let mut h = headers();
    h.insert(
        "idempotency-key",
        HeaderValue::from_static("before-upgrade"),
    );
    TEST_SERVICE
        .scope(
            service_fixture(),
            TEST_LEGACY.scope(cache, async {
                let replay = settle(&MockFacilitator { invalid: true }, &h, &body(1), async {
                    panic!("old payment broadcast again")
                })
                .await;
                assert_eq!(
                    value(replay).await["success"],
                    true,
                    "consumed nonce must not override cached success"
                );
            }),
        )
        .await;
    assert_eq!(
        legacy_response(old, "changed-body").status(),
        StatusCode::CONFLICT
    );
}

/// A pre-receipt record holds the settle response exactly as it was sent,
/// with the hash under all three of its names: it replays, byte for byte.
#[tokio::test]
async fn a_pre_receipt_record_with_a_transaction_replays_as_it_was_sent() {
    let settled = SettleResponse {
        success: true,
        error_reason: None,
        payer: MixedAddress::Evm(
            "0x1111111111111111111111111111111111111111"
                .parse()
                .unwrap(),
        ),
        transaction: Some(crate::types::TransactionHash::Evm([0x22; 32])),
        network: Network::ArcTestnet,
        proof_of_payment: None,
        extensions: None,
    };
    let sent = serde_json::to_string(&settled).unwrap();
    let old = crate::idempotency_store::IdempotencyRecord {
        idempotency_key: "before-upgrade-with-tx".into(),
        request_hash: "original-body".into(),
        response_json: sent.clone(),
        expires_at: now() + 60,
    };
    let replay = legacy_response(old, "original-body");
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(replay.headers()["idempotent-replayed"], "true");
    let replayed = to_bytes(replay.into_body(), 65536).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&replayed), sent);
}
pub(super) fn fixture_record() -> Record {
    fixture_record_on("arc-testnet", ARC_USDC)
}
pub(super) fn base_fixture_record() -> Record {
    fixture_record_on("base", BASE_USDC)
}
fn fixture_record_on(network: &str, asset: &str) -> Record {
    initial(
        &parse_request(&headers(), &body_on(network, asset, 1)).unwrap(),
        purchase_context(&headers()).unwrap().as_ref(),
        "settle",
    )
    .unwrap()
}

struct UpdateOutage(store::MemoryStore);
#[async_trait::async_trait]
impl store::Store for UpdateOutage {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        self.0.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        self.0.reserve(record, aliases, token).await
    }
    async fn save(&self, _: &Record, _: u64) -> Result<bool> {
        Err("offline".into())
    }
    async fn readmit(&self, _: &Record, _: u64, _: &[String], _: &str) -> Result<bool> {
        Err("offline".into())
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.0.records().await
    }
}

/// The store takes the admission, then fails the save of the prepared bytes:
/// on every network and token of the matrix, nothing is broadcast, the answer
/// carries the stored revision, and a resend gets that same receipt back
/// without sending.
#[tokio::test]
async fn preparation_outage_blocks_broadcast_and_never_returns_an_unstored_revision() {
    for case in evm_matrix() {
        let (network, body) = (case.caip2(), case.v1(1));
        let service = Arc::new(Service {
            store: Arc::new(UpdateOutage(store::MemoryStore::default())),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        let sends = AtomicUsize::new(0);
        TEST_SERVICE
            .scope(service.clone(), async {
                let result = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async {
                        // As the EVM provider does: broadcast only bytes it stored.
                        if prepared_evm(format!("0x{}", "22".repeat(32)), vec![1, 2, 3])
                            .await
                            .is_ok()
                        {
                            sending();
                            sends.fetch_add(1, Ordering::SeqCst);
                        }
                        let current = ACTIVE.with(Arc::clone);
                        assert!(current.record.lock().await.prepared.is_none());
                        failure("preparation_unavailable", StatusCode::SERVICE_UNAVAILABLE)
                    },
                )
                .await;
                let output = value(result).await;
                let id = output["receipt"]["receiptId"].as_str().unwrap();
                let stored = service
                    .store
                    .get(&format!("receipt:v1:{id}"))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    output["receipt"],
                    serde_json::to_value(stored.receipt).unwrap(),
                    "{network}"
                );
                assert_eq!(output["receipt"]["revision"], 1, "{network}");
                assert_eq!(output["receipt"]["status"], "unknown", "{network}");
                assert_eq!(output["receipt"]["network"], network.as_str());
                let again = value(settle_again(&headers(), &body).await).await;
                assert_eq!(again["receipt"], output["receipt"], "{network}");
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 0, "{network}");
    }
}

/// The provider stored its bytes and the answer was lost: on every network
/// and token of the matrix the bytes are recoverable, they never reach the
/// public receipt, and the purchase's resend gets the same receipt back
/// without a second send.
#[tokio::test]
async fn persisted_transaction_is_recoverable_after_lost_response() {
    for case in evm_matrix() {
        let (network, body) = (case.caip2(), case.v1(1));
        let service = service_fixture();
        let sends = AtomicUsize::new(0);
        TEST_SERVICE
            .scope(service.clone(), async {
                let result = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async {
                        prepared_evm(format!("0x{}", "22".repeat(32)), vec![1, 2, 3])
                            .await
                            .unwrap();
                        sending();
                        sends.fetch_add(1, Ordering::SeqCst);
                        failure("response_lost", StatusCode::BAD_GATEWAY)
                    },
                )
                .await;
                let output = value(result).await;
                assert_eq!(output["receipt"]["status"], "unknown", "{network}");
                assert_eq!(output["receipt"]["network"], network.as_str());
                let id = output["receipt"]["receiptId"].as_str().unwrap();
                let stored = service
                    .store
                    .get(&format!("receipt:v1:{id}"))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    stored.prepared.unwrap()["signedTransaction"],
                    STANDARD.encode([1, 2, 3]),
                    "{network}"
                );
                assert!(output["receipt"].get("signedTransaction").is_none());
                let again = settle_again(&headers(), &body).await;
                assert_eq!(again.headers()["idempotent-replayed"], "true", "{network}");
                assert_eq!(
                    value(again).await["receipt"],
                    output["receipt"],
                    "{network}"
                );
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
    }
}
const ARC_USDC: &str = "0x3600000000000000000000000000000000000000";
const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const BASE_EURC: &str = "0x60a3E35Cc302bFA44Cb288Bc5a4F316Fdb1adb42";

/// One EVM payment the rail admits: a network of the matrix and one of its
/// tokens.
struct EvmCase {
    network: Network,
    token: crate::types::SupportedTokenInfo,
}

impl EvmCase {
    /// The token's address as a client writes it (EIP-55 checksum casing).
    fn asset(&self) -> String {
        self.token.address.to_string()
    }
    fn caip2(&self) -> String {
        self.network.to_caip2()
    }
    /// An x402 v1 body, under the network's v1 name.
    fn v1(&self, nonce: u8) -> Bytes {
        body_on(&self.network.to_string(), &self.asset(), nonce)
    }
    /// The same payment as an x402 v2 body, under the network's CAIP-2 id.
    fn v2(&self, nonce: u8) -> Bytes {
        let v1: Value = serde_json::from_slice(&self.v1(nonce)).unwrap();
        let r = &v1["paymentRequirements"];
        Bytes::from(serde_json::to_vec(&json!({
            "x402Version":2,
            "paymentPayload":{"x402Version":2,"payload":v1["paymentPayload"]["payload"]},
            "resource":{"url":r["resource"],"description":r["description"],"mimeType":r["mimeType"]},
            "accepted":{"network":self.caip2(),"scheme":"exact","asset":r["asset"],
                "amount":r["maxAmountRequired"],"payTo":r["payTo"],"maxTimeoutSeconds":180,"extra":r["extra"]}
        })).unwrap())
    }
}

/// The EVM matrix exactly as production reads it (`evm_exact_tokens`), one
/// case per network and token. Never empty: a harness that iterates it must
/// not pass by running nothing.
fn evm_matrix() -> Vec<EvmCase> {
    let cases: Vec<EvmCase> = Network::variants()
        .iter()
        .flat_map(|network| {
            evm_exact_tokens(*network).into_iter().map(|token| EvmCase {
                network: *network,
                token,
            })
        })
        .collect();
    assert!(!cases.is_empty(), "the EVM matrix is empty");
    cases
}

/// CAIP-2 ids of the matrix's networks, kept for the life of the test binary
/// so the replay harness can hand them to spawned tasks.
static EVM_RECEIPT_NETWORKS: once_cell::sync::Lazy<Vec<String>> =
    once_cell::sync::Lazy::new(|| {
        let mut networks: Vec<String> = evm_matrix().iter().map(EvmCase::caip2).collect();
        networks.dedup();
        networks
    });

fn body(nonce: u8) -> Bytes {
    body_on("arc-testnet", ARC_USDC, nonce)
}
fn body_on(network: &str, asset: &str, nonce: u8) -> Bytes {
    Bytes::from(serde_json::to_vec(&json!({
        "x402Version":1,
        "paymentPayload":{"x402Version":1,"scheme":"exact","network":network,"payload":{
            "signature":format!("0x{}", "11".repeat(65)),"authorization":{
                "from":"0x1111111111111111111111111111111111111111","to":"0x2222222222222222222222222222222222222222",
                "value":"1000","validAfter":"0","validBefore":"2000000000","nonce":format!("0x{}",hex::encode([nonce;32]))}}},
        "paymentRequirements":{"scheme":"exact","network":network,"maxAmountRequired":"1000",
            "resource":"https://merchant.example/data","description":"receipt fixture","mimeType":"application/json",
            "payTo":"0x2222222222222222222222222222222222222222","maxTimeoutSeconds":60,
            "asset":asset,"extra":{"name":"USDC","version":"2"}}
    })).unwrap())
}
fn headers() -> HeaderMap {
    purchase("ab")
}
/// The fixture purchase context, with its capability built from `token`.
fn purchase(token: &str) -> HeaderMap {
    let context = PurchaseContext {
        purchase_id: "order-fixture".into(),
        access_token: token.repeat(32),
        method: "GET".into(),
        url: "https://merchant.example/data".into(),
        body_sha256: hash(b""),
    };
    let mut h = HeaderMap::new();
    h.insert(
        "x-uvd-purchase",
        HeaderValue::from_str(&STANDARD.encode(serde_json::to_vec(&context).unwrap())).unwrap(),
    );
    h
}
async fn value(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
}
fn success() -> Response {
    success_on("arc-testnet")
}
fn success_on(network: &str) -> Response {
    (StatusCode::OK, Json(json!({"success":true,"network":network,"payer":"0x1111111111111111111111111111111111111111",
        "transaction":format!("0x{}","22".repeat(32)),"paymentId":"fixture-payment"}))).into_response()
}

#[tokio::test]
async fn arc_v2_receipt_keeps_the_wire_version_after_internal_normalization() {
    let v1: Value = serde_json::from_slice(&body(1)).unwrap();
    let r = &v1["paymentRequirements"];
    let v2 = Bytes::from(serde_json::to_vec(&json!({
        "x402Version":2,
        "paymentPayload":{"x402Version":2,"payload":v1["paymentPayload"]["payload"]},
        "resource":{"url":r["resource"],"description":r["description"],"mimeType":r["mimeType"]},
        "accepted":{"network":"eip155:5042002","scheme":"exact","asset":r["asset"],
            "amount":r["maxAmountRequired"],"payTo":r["payTo"],"maxTimeoutSeconds":180,"extra":r["extra"]}
    })).unwrap());
    TEST_SERVICE
        .scope(service_fixture(), async {
            let output = value(
                settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &v2,
                    async { success() },
                )
                .await,
            )
            .await;
            assert_eq!(output["receipt"]["x402Version"], 2);
            assert_eq!(output["receipt"]["status"], "confirmed");
            let replay = value(
                settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &v2,
                    async { panic!("second settlement") },
                )
                .await,
            )
            .await;
            assert_eq!(output["receipt"], replay["receipt"]);
        })
        .await;
}

/// A durable store shared by replicas whose reservations wait for every
/// contender: all of them pass the authorization lookup before any reserves,
/// so only the store's atomic reservation can choose the one that sends.
struct ContendedStore {
    inner: store::MemoryStore,
    contenders: tokio::sync::Barrier,
}
#[async_trait::async_trait]
impl store::Store for ContendedStore {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        self.inner.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        self.contenders.wait().await;
        self.inner.reserve(record, aliases, token).await
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.inner.save(record, previous_revision).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        self.inner.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.inner.records().await
    }
}

/// Two replicas of the facilitator share one durable store and race twenty
/// copies of the same purchase between them, every copy reaching the
/// reservation, on every network and token of the matrix: one send, one
/// receipt, and a replay of it from either replica.
#[tokio::test]
async fn concurrent_replicas_reserve_one_payment_and_replay_the_same_receipt() {
    const CONTENDERS: usize = 20;
    for case in evm_matrix() {
        let (network, asset, body) = (case.caip2(), case.asset(), case.v1(1));
        let shared: Arc<dyn store::Store> = Arc::new(ContendedStore {
            inner: store::MemoryStore::default(),
            contenders: tokio::sync::Barrier::new(CONTENDERS),
        });
        let replicas: Vec<Arc<Service>> = (0..2)
            .map(|_| {
                Arc::new(Service {
                    store: shared.clone(),
                    signing_key: Some(SigningKey::from_bytes(&[7; 32])),
                })
            })
            .collect();
        let sends = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for attempt in 0..CONTENDERS {
            let service = replicas[attempt % 2].clone();
            let (sends, body, network) = (sends.clone(), body.clone(), network.clone());
            tasks.push(tokio::spawn(TEST_SERVICE.scope(service, async move {
                settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        success_on(&network)
                    },
                )
                .await
            })));
        }
        let mut receipt_id = None;
        for task in tasks {
            // A contender that never reaches the reservation would hold the
            // barrier: fail instead of hanging.
            let answered = tokio::time::timeout(std::time::Duration::from_secs(30), task)
                .await
                .unwrap_or_else(|_| panic!("{network}: a contender never reserved"));
            let output = value(answered.unwrap()).await;
            let id = output["receipt"]["receiptId"].clone();
            if let Some(expected) = &receipt_id {
                assert_eq!(&id, expected, "{network}");
            } else {
                receipt_id = Some(id);
            }
        }
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network} {asset}");
        for replica in &replicas {
            let replay = TEST_SERVICE
                .scope(replica.clone(), settle_again(&headers(), &body))
                .await;
            assert_eq!(replay.headers()["idempotent-replayed"], "true", "{network}");
            let output = value(replay).await;
            assert_eq!(output["receipt"]["status"], "confirmed", "{network}");
            assert_eq!(output["receipt"]["receiptId"], receipt_id.clone().unwrap());
            assert_eq!(output["receipt"]["amount"], "1000", "{network}");
            assert_eq!(output["receipt"]["decimals"], case.token.decimals);
            assert_eq!(output["receipt"]["network"], network.as_str());
            // EVM addresses are lowercase in the receipt and its request hash,
            // whatever checksum casing the payment requirements used.
            assert_eq!(
                output["receipt"]["asset"],
                asset.to_lowercase(),
                "{network}"
            );
            assert_eq!(
                output["receipt"]["request"]["asset"],
                asset.to_lowercase(),
                "{network}"
            );
        }
    }
}

#[tokio::test]
async fn new_signature_same_purchase_and_changed_terms_never_charge_again() {
    let service = service_fixture();
    TEST_SERVICE
        .scope(service, async {
            let first = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async { success() },
            )
            .await;
            assert_eq!(first.status(), StatusCode::OK);
            let second = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(2),
                async { panic!("new authorization charged same purchase") },
            )
            .await;
            assert_eq!(second.status(), StatusCode::CONFLICT);
            let mut changed: Value = serde_json::from_slice(&body(1)).unwrap();
            changed["paymentRequirements"]["maxAmountRequired"] = json!("2000");
            let changed = Bytes::from(serde_json::to_vec(&changed).unwrap());
            let second = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &changed,
                async { panic!("changed terms charged") },
            )
            .await;
            assert_eq!(second.status(), StatusCode::CONFLICT);
        })
        .await;
}

/// An uncertain outcome survives a restart on every network and token of the
/// matrix: the new process reads the same receipt from the store and sends
/// nothing.
#[tokio::test]
async fn unknown_survives_restart_and_has_no_refusal_or_second_send() {
    for case in evm_matrix() {
        let (network, body) = (case.caip2(), case.v1(1));
        let first = service_fixture();
        let sends = AtomicUsize::new(0);
        let original = TEST_SERVICE
            .scope(first.clone(), async {
                let response = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::BAD_GATEWAY,
                            Json(json!({"error":"rpc_timeout"})),
                        )
                            .into_response()
                    },
                )
                .await;
                let output = value(response).await;
                assert_eq!(output["receipt"]["status"], "unknown", "{network}");
                assert!(output["receipt"]["refusalReason"].is_null());
                output
            })
            .await;
        // A new service instance uses only the durable store, no in-memory lock.
        let restarted = Arc::new(Service {
            store: first.store.clone(),
            signing_key: None,
        });
        TEST_SERVICE
            .scope(restarted, async {
                let replay = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async { panic!("uncertainty must not authorize another transfer") },
                )
                .await;
                let replay = value(replay).await;
                assert_eq!(replay["receipt"]["status"], "unknown", "{network}");
                assert_eq!(replay["receipt"], original["receipt"], "{network}");
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
    }
}

#[tokio::test]
async fn private_lookup_returns_unknown_receipts_after_a_payment_http_error() {
    for status in [StatusCode::BAD_REQUEST, StatusCode::BAD_GATEWAY] {
        TEST_SERVICE
            .scope(service_fixture(), async {
                let failed = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body(1),
                    async {
                        (status, Json(json!({"error":"sponsor_storage_unavailable"})))
                            .into_response()
                    },
                )
                .await;
                assert_eq!(failed.status(), status);
                let original = value(failed).await;
                assert_eq!(original["receipt"]["status"], "unknown");
                let id = original["receipt"]["receiptId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let mut h = HeaderMap::new();
                h.insert(
                    "authorization",
                    HeaderValue::from_str(&format!("Bearer {}", "ab".repeat(32))).unwrap(),
                );
                let found = get(State(MockFacilitator { invalid: false }), Path(id), h).await;
                assert_eq!(found.status(), StatusCode::OK);
                assert_eq!(found.headers()["cache-control"], "no-store");
                assert_eq!(
                    value(found).await["receipt"],
                    original["receipt"],
                    "lookup must preserve the signed receipt"
                );
                let retry = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body(1),
                    async { panic!("lookup must not enable a second payment") },
                )
                .await;
                assert_eq!(
                    retry.status(),
                    status,
                    "POST keeps its original HTTP result"
                );
            })
            .await;
    }
}

#[tokio::test]
async fn invalid_signature_cannot_reserve_someone_elses_authorization() {
    let service = service_fixture();
    TEST_SERVICE
        .scope(service.clone(), async {
            let rejected = settle(
                &MockFacilitator { invalid: true },
                &headers(),
                &body(1),
                async { panic!("invalid signature sent") },
            )
            .await;
            assert_eq!(value(rejected).await["receipt"]["status"], "rejected");
            let ok = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async { success() },
            )
            .await;
            assert_eq!(value(ok).await["receipt"]["status"], "confirmed");
        })
        .await;
}

#[test]
fn signature_binds_the_exact_receipt_and_canonical_hash_is_stable() {
    use ed25519_dalek::{Signature, Verifier};
    let service = service_fixture();
    let request = parse_request(&headers(), &body(1)).unwrap();
    let mut record = initial(
        &request,
        purchase_context(&headers()).unwrap().as_ref(),
        "verify",
    )
    .unwrap();
    service.sign(&mut record.receipt).unwrap();
    let proof = record.receipt.proof.as_ref().unwrap()["jws"]
        .as_str()
        .unwrap();
    let parts: Vec<_> = proof.split('.').collect();
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
    let message = format!("{}.{}", parts[0], parts[1]);
    service
        .signing_key
        .as_ref()
        .unwrap()
        .verifying_key()
        .verify(message.as_bytes(), &signature)
        .unwrap();
    let mut unsigned = serde_json::to_value(&record.receipt).unwrap();
    unsigned["proof"] = Value::Null;
    assert_eq!(
        URL_SAFE_NO_PAD.decode(parts[1]).unwrap(),
        canonical(&unsigned).unwrap().as_bytes()
    );
    assert!(canonical(&json!({"price":1.1})).is_err());
    assert_eq!(
        commitment("uvd-x402-request-v1", &json!({"b":"€","a":"1"})).unwrap(),
        commitment("uvd-x402-request-v1", &json!({"a":"1","b":"€"})).unwrap()
    );
}

#[test]
fn shared_python_typescript_vectors_validate_in_rust() {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/facilitator-receipts-v1.json"
    ))
    .unwrap();
    let bytes: [u8; 32] = URL_SAFE_NO_PAD
        .decode(fixtures["jwks"]["keys"][0]["x"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let key = VerifyingKey::from_bytes(&bytes).unwrap();
    for case in fixtures["cases"].as_array().unwrap() {
        let receipt: FacilitatorReceipt = serde_json::from_value(case["receipt"].clone()).unwrap();
        assert_eq!(
            commitment(&receipt.request_hash_version, &receipt.request).unwrap(),
            receipt.request_hash
        );
        let network = Network::from_caip2(&receipt.network).unwrap();
        assert!(crate::network::exact_payment_tokens(network)
            .iter()
            .any(
                |t| t.address.to_string().eq_ignore_ascii_case(&receipt.asset) && t.decimals == 6
            ));
        let parts: Vec<_> = receipt.proof.as_ref().unwrap()["jws"]
            .as_str()
            .unwrap()
            .split('.')
            .collect();
        let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
        key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
        let mut unsigned = serde_json::to_value(&receipt).unwrap();
        unsigned["proof"] = Value::Null;
        assert_eq!(
            URL_SAFE_NO_PAD.decode(parts[1]).unwrap(),
            canonical(&unsigned).unwrap().as_bytes()
        );
    }
}

#[tokio::test]
async fn lookup_requires_the_private_capability_and_verify_recovers_consumed_nonce() {
    let service = service_fixture();
    TEST_SERVICE
        .scope(service, async {
            let paid = value(
                settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body(1),
                    async { success() },
                )
                .await,
            )
            .await;
            let id = paid["receipt"]["receiptId"].as_str().unwrap().to_string();
            let verified = value(
                verify(&headers(), &body(1), async {
                    panic!("already-paid nonce reverified")
                })
                .await,
            )
            .await;
            assert_eq!(verified["isValid"], true);
            assert_eq!(verified["receipt"]["receiptId"], id);
            let denied = get(
                State(MockFacilitator { invalid: false }),
                Path(id.clone()),
                HeaderMap::new(),
            )
            .await;
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            let mut h = HeaderMap::new();
            h.insert(
                "authorization",
                HeaderValue::from_str(&format!("Bearer {}", "cd".repeat(32))).unwrap(),
            );
            assert_eq!(
                get(
                    State(MockFacilitator { invalid: false }),
                    Path(id.clone()),
                    h.clone()
                )
                .await
                .status(),
                StatusCode::NOT_FOUND
            );
            h.insert(
                "authorization",
                HeaderValue::from_str(&format!("Bearer {}", "ab".repeat(32))).unwrap(),
            );
            let found = get(State(MockFacilitator { invalid: false }), Path(id), h).await;
            assert_eq!(value(found).await["receipt"], paid["receipt"]);
        })
        .await;
}

struct BrokenStore;

#[tokio::test]
async fn user_idempotency_keys_cannot_overwrite_receipt_rows_via_legacy_chains() {
    for key in [
        "receipt:v1:an-id",
        "receipt:auth:v1:an-id",
        " receipt:purchase:v1:an-id ",
    ] {
        let mut h = HeaderMap::new();
        h.insert("idempotency-key", HeaderValue::from_str(key).unwrap());
        let denied = settle(
            &MockFacilitator { invalid: false },
            &h,
            &Bytes::from_static(b"{}"),
            async { panic!("reserved key reached legacy writer") },
        )
        .await;
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    }
}
#[async_trait::async_trait]
impl store::Store for BrokenStore {
    async fn get(&self, _: &str) -> Result<Option<Record>> {
        Err("offline".into())
    }
    async fn reserve(&self, _: &Record, _: &[String], _: &str) -> Result<bool> {
        panic!("offline admission")
    }
    async fn save(&self, _: &Record, _: u64) -> Result<bool> {
        panic!("offline update")
    }
    async fn readmit(&self, _: &Record, _: u64, _: &[String], _: &str) -> Result<bool> {
        panic!("offline readmission")
    }
    async fn records(&self) -> Result<Vec<Record>> {
        Err("offline".into())
    }
}
/// Receipt storage down, on every network and token of the matrix, with and
/// without a purchase context: nothing is admitted and nothing is sent.
#[tokio::test]
async fn no_storage_no_broadcast() {
    let service = Arc::new(Service {
        store: Arc::new(BrokenStore),
        signing_key: None,
    });
    for case in evm_matrix() {
        let network = case.caip2();
        for (h, body) in [
            (headers(), case.v1(1)),
            (HeaderMap::new(), case.v1(1)),
            (keyed("storage-down"), case.v2(1)),
        ] {
            TEST_SERVICE
                .scope(service.clone(), async {
                    let refused = settle(&MockFacilitator { invalid: false }, &h, &body, async {
                        panic!("storage outage allowed a send on {network}")
                    })
                    .await;
                    assert_eq!(
                        refused.status(),
                        StatusCode::SERVICE_UNAVAILABLE,
                        "{network}"
                    );
                    assert_eq!(value(refused).await["error"], "receipt_store_unavailable");
                })
                .await;
        }
    }
}

/// Requests that `/settle` hands to their own settlement paths never enter
/// admission, on any network of the matrix, even when their inner
/// requirements read `exact`.
#[tokio::test]
async fn alternative_routes_keep_their_own_settlement_path_on_every_evm_network() {
    let mut cases = evm_matrix();
    cases.dedup_by_key(|case| case.network);
    for case in cases {
        let network = case.caip2();
        let exact: Value = serde_json::from_slice(&case.v1(1)).unwrap();
        assert!(
            parse_request(&HeaderMap::new(), &case.v1(1)).is_some(),
            "{network}"
        );
        let mut refund = exact.clone();
        refund["paymentPayload"]["extensions"] = json!({"refund":{"info":{}}});
        let mut escrow = exact.clone();
        escrow["scheme"] = json!("escrow");
        let mut commerce = exact.clone();
        commerce["paymentPayload"]["scheme"] = json!("commerce");
        let mut upto = exact.clone();
        upto["paymentPayload"]["scheme"] = json!("upto");
        let mut fhe = exact.clone();
        fhe["paymentPayload"]["scheme"] = json!("fhe-transfer");
        // x402 v2 names the scheme inside paymentPayload.accepted.
        let v2_exact: Value = serde_json::from_slice(&case.v2(1)).unwrap();
        assert!(
            parse_request(&HeaderMap::new(), &case.v2(1)).is_some(),
            "{network}"
        );
        let v2 = |scheme: &str| {
            let mut request = v2_exact.clone();
            let mut inner = request["accepted"].clone();
            inner["scheme"] = json!(scheme);
            request["paymentPayload"]["accepted"] = inner;
            request
        };
        for (route, request) in [
            ("refund", refund),
            ("escrow", escrow),
            ("commerce", commerce),
            ("upto", upto),
            ("fhe-transfer", fhe),
            ("v2 escrow", v2("escrow")),
        ] {
            let raw = Bytes::from(serde_json::to_vec(&request).unwrap());
            assert!(
                parse_request(&HeaderMap::new(), &raw).is_none(),
                "{network} {route}"
            );
            let store = Arc::new(store::MemoryStore::default());
            let service = Arc::new(Service {
                store: store.clone(),
                signing_key: Some(SigningKey::from_bytes(&[7; 32])),
            });
            TEST_SERVICE
                .scope(service, async {
                    let own_path = || async {
                        (StatusCode::OK, Json(json!({"route": route}))).into_response()
                    };
                    let settled = settle(
                        &MockFacilitator { invalid: false },
                        &HeaderMap::new(),
                        &raw,
                        own_path(),
                    )
                    .await;
                    assert_eq!(value(settled).await, json!({"route": route}));
                    let verified = verify(&HeaderMap::new(), &raw, own_path()).await;
                    assert_eq!(value(verified).await, json!({"route": route}));
                })
                .await;
            assert!(
                store.0.lock().await.is_empty(),
                "{network} {route} reserved a receipt"
            );
        }
    }
}

#[test]
fn capability_lists_exactly_the_supported_networks() {
    let mut listed: Vec<String> = capability()["networks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().to_owned())
        .collect();
    let mut expected: Vec<String> = Network::variants()
        .iter()
        .filter(|n| supported(**n))
        .map(|n| n.to_caip2())
        .collect();
    listed.sort();
    expected.sort();
    assert_eq!(listed, expected);
    // The same list from a source `capability` does not read: the chain ids of
    // the EVM networks the catalog presents with `exact` tokens, and Hedera.
    let presented: Value =
        serde_json::from_str(include_str!("../../config/supported_tokens.json")).unwrap();
    #[allow(unused_mut)]
    let mut independent: Vec<String> = ["evm_mainnets", "evm_testnets"]
        .iter()
        .flat_map(|group| presented[*group].as_object().unwrap().iter())
        .filter(|(name, entry)| !name.starts_with('_') && entry.is_object())
        .filter(|(_, entry)| !entry["tokens"].as_array().unwrap().is_empty())
        .map(|(_, entry)| format!("eip155:{}", entry["chainId"].as_u64().unwrap()))
        .collect();
    #[cfg(feature = "hedera")]
    independent.extend(["hedera:mainnet".to_owned(), "hedera:testnet".to_owned()]);
    independent.sort();
    assert_eq!(listed, independent);
}

/// The rail keeps an ERC-3009 authorization's nonce and expiry: a Permit2
/// payload is not admitted, even naming a token the rail takes.
#[test]
fn a_permit2_payload_is_not_admitted_to_the_rail() {
    let case = evm_matrix()
        .into_iter()
        .find(|case| case.network == Network::Base)
        .expect("Base is on the rail");
    let eip3009: VerifyRequest = serde_json::from_slice(&case.v1(1)).unwrap();
    assert!(admits(&eip3009), "the EIP-3009 twin is admitted");
    let mut body: Value = serde_json::from_slice(&case.v1(1)).unwrap();
    body["paymentPayload"]["payload"] = json!({
        "signature": format!("0x{}", "11".repeat(65)),
        "permit2Authorization": {
            "from": "0x1111111111111111111111111111111111111111",
            "permitted": {"token": case.asset(), "amount": "1000"},
            "spender": "0x402085c248EeA27D92E8b30b2C58ed07f9E20001",
            "nonce": "1", "deadline": "2000000000",
            "witness": {"to": "0x2222222222222222222222222222222222222222", "validAfter": "0"}
        }
    });
    let permit2: VerifyRequest = serde_json::from_value(body).unwrap();
    assert!(!admits(&permit2));
}

/// The EVM matrix is the one production already serves, announced, admitted
/// and normalized as one. Its tokens are checked against the ones
/// `config/supported_tokens.json` presents for every EVM network (tied to
/// `/supported` by `networks_json`), not against the function under test,
/// less the Permit2-only tokens (CAUD), which the rail does not take.
/// Every token of every network is admitted in x402 v1 and v2, and its receipt
/// names the CAIP-2 network and carries the lowercase asset and payTo and the
/// token's own decimals.
#[test]
fn every_evm_exact_token_is_announced_admitted_and_normalized() {
    use crate::types::TokenType;
    let presented: Value =
        serde_json::from_str(include_str!("../../config/supported_tokens.json")).unwrap();
    let mut expected: Vec<(String, String)> = ["evm_mainnets", "evm_testnets"]
        .iter()
        .flat_map(|group| presented[*group].as_object().unwrap().iter())
        .filter(|(name, entry)| !name.starts_with('_') && entry.is_object())
        .flat_map(|(name, entry)| {
            entry["tokens"]
                .as_array()
                .unwrap()
                .iter()
                .map(move |symbol| (name.clone(), symbol.as_str().unwrap().to_owned()))
        })
        .filter(|(_, symbol)| {
            let token: TokenType = serde_json::from_value(Value::from(symbol.as_str())).unwrap();
            !crate::network::PERMIT2_ONLY_TOKENS.contains(&token)
        })
        .collect();
    let matrix = evm_matrix();
    let symbol = |token: TokenType| {
        serde_json::to_value(token)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    let mut admitted: Vec<(String, String)> = matrix
        .iter()
        .map(|case| (case.network.to_string(), symbol(case.token.token)))
        .collect();
    expected.sort();
    admitted.sort();
    assert_eq!(admitted, expected);
    let tokens_on = |network: Network| {
        let mut on: Vec<TokenType> = matrix
            .iter()
            .filter(|case| case.network == network)
            .map(|case| case.token.token)
            .collect();
        on.sort_by_key(|token| symbol(*token));
        on
    };
    assert_eq!(
        tokens_on(Network::Ethereum),
        [
            TokenType::Ausd,
            TokenType::Eurc,
            TokenType::Pyusd,
            TokenType::Usdc
        ]
    );
    assert_eq!(tokens_on(Network::Bsc), [TokenType::Ausd]);
    assert_eq!(tokens_on(Network::Robinhood), [TokenType::Usdg]);

    // A payee in capitals, so its lowercase in the receipt is a real change.
    const PAY_TO: &str = "0xABCDEF0123456789ABCDEF0123456789ABCDEF01";
    let paying = |body: Bytes| {
        let mut request: Value = serde_json::from_slice(&body).unwrap();
        for terms in ["paymentRequirements", "accepted"] {
            if request[terms].is_object() {
                request[terms]["payTo"] = json!(PAY_TO);
            }
        }
        Bytes::from(serde_json::to_vec(&request).unwrap())
    };
    let announced = capability()["networks"].clone();
    for case in &matrix {
        let network = case.caip2();
        assert!(supported(case.network), "{network}");
        assert!(
            announced.as_array().unwrap().contains(&json!(network)),
            "{network} is admitted and not announced"
        );
        for (version, body) in [(1, paying(case.v1(1))), (2, paying(case.v2(1)))] {
            let request = parse_request(&HeaderMap::new(), &body).unwrap_or_else(|| {
                panic!("{network} {} x402 v{version} is not admitted", case.asset())
            });
            let receipt = initial(&request, None, "settle").unwrap().receipt;
            let asset = case.asset().to_lowercase();
            assert_eq!(receipt.network, network);
            assert_eq!(receipt.x402_version, version, "{network}");
            assert_eq!(receipt.asset, asset, "{network}");
            assert_eq!(receipt.request["asset"], asset.as_str(), "{network}");
            assert_eq!(receipt.request["network"], network.as_str());
            assert_eq!(receipt.pay_to, PAY_TO.to_lowercase(), "{network}");
            assert_eq!(receipt.request["payTo"], PAY_TO.to_lowercase().as_str());
            assert_eq!(
                receipt.decimals,
                Some(case.token.decimals),
                "{network} {asset}"
            );
        }
    }
}

/// What the matrix leaves out stays out of announcement and admission: the
/// EVM network production serves no `exact` on (Ethereum Sepolia) and the EVM
/// variants nothing serves, though each has an ERC-3009 deployment on paper;
/// a token of an admitted network that is not one of its `exact` tokens; a
/// body whose payload and terms name two networks, or whose terms are not
/// `exact`; and Solana and the other families.
#[test]
fn nothing_outside_the_evm_matrix_is_announced_or_admitted() {
    use crate::types::TokenType;
    let announced = capability()["networks"].clone();
    let announced = announced.as_array().unwrap();
    for network in [
        Network::EthereumSepolia,
        Network::Sei,
        Network::SeiTestnet,
        Network::XdcMainnet,
    ] {
        let on_paper = crate::network::exact_payment_tokens(network);
        assert!(!on_paper.is_empty(), "{network}");
        assert!(evm_exact_tokens(network).is_empty(), "{network}");
        assert!(!supported(network), "{network}");
        assert!(!announced.contains(&json!(network.to_caip2())), "{network}");
        let body = body_on(&network.to_string(), &on_paper[0].address.to_string(), 1);
        assert!(
            parse_request(&HeaderMap::new(), &body).is_none(),
            "{network}"
        );
    }

    // BSC's USDC has no ERC-3009 and is no `exact` token there; AUSD is.
    let bsc_usdc = crate::network::get_token_deployment(Network::Bsc, TokenType::Usdc)
        .unwrap()
        .address()
        .to_string();
    let bsc_ausd = crate::network::get_token_deployment(Network::Bsc, TokenType::Ausd)
        .unwrap()
        .address()
        .to_string();
    assert!(parse_request(&HeaderMap::new(), &body_on("bsc", &bsc_ausd, 1)).is_some());
    assert!(parse_request(&HeaderMap::new(), &body_on("bsc", &bsc_usdc, 1)).is_none());
    // A token of another network, and one that is nobody's.
    for asset in [BASE_USDC, "0x000000000000000000000000000000000000dEaD"] {
        assert!(
            parse_request(&HeaderMap::new(), &body_on("ethereum", asset, 1)).is_none(),
            "{asset}"
        );
    }

    // Both halves of a v1 body name admitted networks, but not the same one.
    let mut split: Value = serde_json::from_slice(&body_on("base", BASE_USDC, 1)).unwrap();
    split["paymentRequirements"]["network"] = json!("ethereum");
    let split = Bytes::from(serde_json::to_vec(&split).unwrap());
    assert!(parse_request(&HeaderMap::new(), &split).is_none());
    // Terms in another scheme under an `exact` payload stay out too.
    let mut terms: Value = serde_json::from_slice(&body_on("base", BASE_USDC, 1)).unwrap();
    terms["paymentRequirements"]["scheme"] = json!("upto");
    let terms = Bytes::from(serde_json::to_vec(&terms).unwrap());
    assert!(parse_request(&HeaderMap::new(), &terms).is_none());

    assert!(!supported(Network::Solana));
    assert!(!announced.contains(&json!(Network::Solana.to_caip2())));
    // A well-formed EVM payment that names a network of another family.
    for network in ["solana", "near", "stellar"] {
        let body = body_on(network, ARC_USDC, 1);
        assert!(
            parse_request(&HeaderMap::new(), &body).is_none(),
            "{network}"
        );
    }
}

/// What the rail admits, network by network and token by token, written down.
/// The list and the matrix are the same set both ways: a pair that joins the
/// matrix has to be added here, so that it cannot later leave it silently. A
/// resend of a receipt stored for a pair that left skips the receipt and runs
/// as an ordinary settle (`docs/facilitator-receipts.md`, "EVM coverage"). To
/// take one off the rail, edit this list on purpose and decide what happens to
/// the receipts already stored for it.
#[test]
fn every_network_and_token_on_the_rail_stays_on_it() {
    const ON_THE_RAIL: &[(&str, &[&str])] = &[
        ("arc", &["usdc", "eurc"]),
        ("ethereum", &["usdc", "eurc", "ausd", "pyusd"]),
        ("base", &["usdc", "eurc"]),
        ("polygon", &["usdc", "ausd"]),
        ("arbitrum", &["usdc", "ausd", "usdt"]),
        ("optimism", &["usdc", "usdt"]),
        ("avalanche", &["usdc", "eurc", "ausd"]),
        ("celo", &["usdc", "usdt"]),
        ("hyperevm", &["usdc"]),
        ("unichain", &["usdc"]),
        ("monad", &["usdc", "ausd", "usdt"]),
        ("bsc", &["ausd"]),
        ("skale-base", &["usdc"]),
        ("scroll", &["usdc"]),
        ("robinhood", &["usdg"]),
        ("hashkey", &["usdc"]),
        ("arc-testnet", &["usdc", "eurc"]),
        ("base-sepolia", &["usdc"]),
        ("polygon-amoy", &["usdc"]),
        ("arbitrum-sepolia", &["usdc"]),
        ("optimism-sepolia", &["usdc"]),
        ("avalanche-fuji", &["usdc"]),
        ("celo-sepolia", &["usdc"]),
        ("hyperevm-testnet", &["usdc"]),
        ("unichain-sepolia", &["usdc"]),
        ("skale-base-sepolia", &["usdc"]),
        ("robinhood-testnet", &["usdg"]),
        ("hashkey-testnet", &["usdc"]),
    ];
    let matrix = evm_matrix();
    for (name, symbols) in ON_THE_RAIL {
        let network: Network = name.parse().unwrap();
        assert!(supported(network), "{name} left the rail");
        for symbol in *symbols {
            let on = matrix.iter().any(|case| {
                case.network == network
                    && serde_json::to_value(case.token.token).unwrap() == json!(symbol)
            });
            assert!(on, "{name} {symbol} left the rail");
        }
    }
    for case in &matrix {
        let (name, symbol) = (
            case.network.to_string(),
            serde_json::to_value(case.token.token).unwrap(),
        );
        let listed = ON_THE_RAIL
            .iter()
            .any(|(listed, symbols)| *listed == name && symbols.iter().any(|s| json!(s) == symbol));
        assert!(
            listed,
            "{name} {symbol} joined the rail: add it to ON_THE_RAIL so it cannot leave silently"
        );
    }
    #[cfg(feature = "hedera")]
    for network in [Network::Hedera, Network::HederaTestnet] {
        assert!(supported(network), "{network} left the rail");
    }
}

/// What was admitted before the matrix stays admitted: on Arc, Arc testnet
/// and Base every asset verification accepts is one of the matrix's tokens,
/// so no authorization admitted then goes back to the path without receipts
/// when it is resent.
#[test]
fn every_asset_admitted_before_the_matrix_stays_on_the_rail() {
    for network in [Network::Arc, Network::ArcTestnet, Network::Base] {
        let tokens: Vec<_> = evm_exact_tokens(network)
            .into_iter()
            .map(|token| token.address)
            .collect();
        let accepted = crate::network::supported_asset_addresses(network);
        assert!(!accepted.is_empty(), "{network}");
        for asset in accepted {
            assert!(tokens.contains(&asset), "{network} {asset}");
            let body = body_on(&network.to_string(), &asset.to_string(), 1);
            assert!(
                parse_request(&HeaderMap::new(), &body).is_some(),
                "{network} {asset}"
            );
        }
    }
}

/// Base is announced: a Base settle is admitted without any test override.
#[tokio::test]
async fn base_is_announced_and_admitted() {
    assert!(supported(Network::Base));
    assert!(capability()["networks"]
        .as_array()
        .unwrap()
        .contains(&json!("eip155:8453")));
    let sends = AtomicUsize::new(0);
    TEST_SERVICE
        .scope(service_fixture(), async {
            for attempt in 0..2 {
                let settled = settle(
                    &MockFacilitator { invalid: false },
                    &keyed("base-announced"),
                    &body_on("base", BASE_USDC, 1),
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        success_on("base")
                    },
                )
                .await;
                assert_eq!(
                    settled.headers().contains_key("idempotent-replayed"),
                    attempt == 1
                );
                let output = value(settled).await;
                assert_eq!(output["receipt"]["status"], "confirmed");
                assert_eq!(output["receipt"]["network"], "eip155:8453");
            }
        })
        .await;
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

/// Base's other admitted shapes: USDC in an x402 v2 body and EURC in a v1 body.
/// Each is admitted once, replayed to its purchase, and its receipt attests
/// the wire version, the lowercase asset and six decimals.
#[tokio::test]
async fn base_v2_usdc_and_v1_eurc_are_admitted() {
    let v1: Value = serde_json::from_slice(&body_on("base", BASE_USDC, 41)).unwrap();
    let r = &v1["paymentRequirements"];
    let v2_usdc = Bytes::from(serde_json::to_vec(&json!({
        "x402Version":2,
        "paymentPayload":{"x402Version":2,"payload":v1["paymentPayload"]["payload"]},
        "resource":{"url":r["resource"],"description":r["description"],"mimeType":r["mimeType"]},
        "accepted":{"network":"eip155:8453","scheme":"exact","asset":r["asset"],
            "amount":r["maxAmountRequired"],"payTo":r["payTo"],"maxTimeoutSeconds":180,"extra":r["extra"]}
    })).unwrap());
    let v1_eurc = body_on("base", BASE_EURC, 42);
    for (label, body, version, asset) in [
        ("v2 USDC", v2_usdc, 2, BASE_USDC),
        ("v1 EURC", v1_eurc, 1, BASE_EURC),
    ] {
        let sends = AtomicUsize::new(0);
        TEST_SERVICE
            .scope(service_fixture(), async {
                for attempt in 0..2 {
                    let settled = settle(
                        &MockFacilitator { invalid: false },
                        &headers(),
                        &body,
                        async {
                            sends.fetch_add(1, Ordering::SeqCst);
                            success_on("base")
                        },
                    )
                    .await;
                    assert_eq!(
                        settled.headers().contains_key("idempotent-replayed"),
                        attempt == 1,
                        "{label}"
                    );
                    let receipt = &value(settled).await["receipt"];
                    assert_eq!(receipt["network"], "eip155:8453", "{label}");
                    assert_eq!(receipt["x402Version"], version, "{label}");
                    assert_eq!(receipt["asset"], asset.to_lowercase(), "{label}");
                    assert_eq!(receipt["decimals"], 6, "{label}");
                    assert_eq!(receipt["status"], "confirmed", "{label}");
                }
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{label}");
    }
}

/// The shared vectors are synthetic: fixed IDs, placeholder hashes and the
/// test key. None of them describes a payment.
fn synthetic_vector(network: &str, asset: &str, pay_to: &str, payer: &str) -> FacilitatorReceipt {
    let request = json!({"purchaseId":"purchase-fixture","method":"GET","url":"https://merchant.example/data",
        "bodySha256":hash(b""),"network":network,"scheme":"exact","asset":asset,"amount":"1000","payTo":pay_to});
    let mut receipt = FacilitatorReceipt {
        schema_version: 1,
        receipt_id: "00000000-0000-4000-8000-000000000001".into(),
        revision: 1,
        issuer: ISSUER.into(),
        issued_at: 1_700_000_000,
        operation: "verify".into(),
        purchase_id: Some("purchase-fixture".into()),
        network: network.into(),
        scheme: "exact".into(),
        x402_version: 2,
        asset: asset.into(),
        amount: "1000".into(),
        decimals: Some(6),
        pay_to: pay_to.into(),
        payer: Some(payer.into()),
        request_hash: commitment("uvd-x402-request-v1", &request).unwrap(),
        request_hash_version: "uvd-x402-request-v1".into(),
        request,
        payment_request_hash: "a".repeat(64),
        authorization_id: "b".repeat(64),
        status: "verified".into(),
        settlement: None,
        refusal_reason: None,
        diagnostic_code: None,
        retry: json!({"action":"none"}),
        proof: None,
    };
    service_fixture().sign(&mut receipt).unwrap();
    receipt
}

#[test]
fn shared_vectors_are_synthetic_receipts_and_cover_base() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/facilitator-receipts-v1.json"
    ))
    .unwrap();
    let cases = fixtures["cases"].as_array().unwrap();
    for case in cases {
        let r = &case["receipt"];
        let field = |name: &str| r[name].as_str().unwrap();
        assert_eq!(case["network"], r["network"]);
        assert_eq!(
            serde_json::to_value(synthetic_vector(
                field("network"),
                field("asset"),
                field("payTo"),
                field("payer")
            ))
            .unwrap(),
            *r,
            "{} {}",
            case["network"],
            case["symbol"]
        );
    }
    let evm_pay_to = "0x2222222222222222222222222222222222222222";
    let evm_payer = "0x1111111111111111111111111111111111111111";
    for (symbol, asset) in [("USDC", BASE_USDC), ("EURC", BASE_EURC)] {
        let expected =
            synthetic_vector("eip155:8453", &asset.to_lowercase(), evm_pay_to, evm_payer);
        assert!(
            cases.iter().any(|c| c["symbol"] == symbol
                && c["receipt"] == serde_json::to_value(&expected).unwrap()),
            "missing Base {symbol} vector"
        );
    }
}

// --- Replays of an admitted authorization -----------------------------------
//
// The original answer goes back only to the binding that admitted the payment:
// its X-UVD-Purchase capability or its Idempotency-Key. A bare resend of the
// signed payment learns the outcome from the receipt but is never answered as
// a (repeated) success. Every network in `supported()` is covered.

#[cfg(feature = "hedera")]
fn hedera_body(network: &str, asset: &str) -> Bytes {
    let vector: Value = serde_json::from_str(include_str!(
        "../../tests/hedera-e2e/vectors/03-hts-usdc-ecdsa-multinode.json"
    ))
    .unwrap();
    let accepted = json!({"scheme":"exact","network":network,"asset":asset,"amount":"150000",
        "payTo":"0.0.2002","maxTimeoutSeconds":60,"extra":{"feePayer":"0.0.3003"}});
    Bytes::from(
        serde_json::to_vec(&json!({"x402Version":2,
            "paymentPayload":{"x402Version":2,"accepted":accepted,
                "payload":{"transaction":vector["payload"]["transaction"]},
                "resource":{"url":"https://merchant.example/data","description":"receipt fixture",
                    "mimeType":"application/json"}},
            "accepted":accepted}))
        .unwrap(),
    )
}

/// CAIP-2 id and a synthetic request for one authorization, per network: on
/// EVM, every network of the matrix with its first token.
fn admitted_networks() -> Vec<(&'static str, Bytes)> {
    let mut first = evm_matrix();
    first.dedup_by_key(|case| case.network);
    #[allow(unused_mut)]
    let mut cases: Vec<(&'static str, Bytes)> = EVM_RECEIPT_NETWORKS
        .iter()
        .zip(first)
        .map(|(network, case)| {
            assert_eq!(*network, case.caip2());
            (network.as_str(), case.v1(1))
        })
        .collect();
    #[cfg(feature = "hedera")]
    cases.extend([
        (
            "hedera:mainnet",
            hedera_body("hedera:mainnet", "0.0.456858"),
        ),
        (
            "hedera:testnet",
            hedera_body("hedera:testnet", "0.0.429274"),
        ),
    ]);
    cases
}

/// Runs `f` with the receipt service, on a network production admits.
async fn admitted<F: Future>(network: &str, service: Arc<Service>, f: F) -> F::Output {
    assert!(
        supported(Network::from_caip2(network).unwrap()),
        "{network} is not admitted"
    );
    TEST_SERVICE.scope(service, f).await
}

fn keyed(key: &'static str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("idempotency-key", HeaderValue::from_static(key));
    h
}

async fn settle_again(h: &HeaderMap, body: &Bytes) -> Response {
    settle(&MockFacilitator { invalid: false }, h, body, async {
        panic!("an admitted authorization reached the chain again")
    })
    .await
}

async fn verify_again(h: &HeaderMap, body: &Bytes) -> Value {
    value(
        verify(h, body, async {
            panic!("an admitted authorization was simulated again")
        })
        .await,
    )
    .await
}

#[test]
fn every_network_in_supported_is_covered_by_the_replay_tests() {
    let covered: Vec<_> = admitted_networks().into_iter().map(|(n, _)| n).collect();
    for network in Network::variants().iter().filter(|n| supported(**n)) {
        assert!(covered.contains(&network.to_caip2().as_str()), "{network}");
    }
    assert!(covered.contains(&"eip155:8453"));
}

#[tokio::test]
async fn a_bare_resend_of_a_settled_authorization_is_refused_with_its_receipt() {
    for (network, body) in admitted_networks() {
        admitted(network, service_fixture(), async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body,
                async { success_on(network) },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK, "{network}");
            let paid = value(paid).await;
            assert_eq!(paid["receipt"]["status"], "confirmed", "{network}");
            // Nothing binds a bare admission: no key, no capability. An
            // unrelated key does not bind it either.
            for h in [HeaderMap::new(), keyed("someone-else")] {
                let refused = settle_again(&h, &body).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
                assert!(!refused.headers().contains_key("idempotent-replayed"));
                assert_eq!(refused.headers()["cache-control"], "no-store");
                let refused = value(refused).await;
                assert_eq!(refused["error"], "authorization_already_settled");
                assert_eq!(refused["success"], false);
                assert!(refused.get("transaction").is_none());
                // The payer can still prove the payment from the receipt.
                assert_eq!(refused["receipt"], paid["receipt"], "{network}");
            }
            let verified = verify_again(&HeaderMap::new(), &body).await;
            assert_eq!(verified["isValid"], false, "{network}");
            assert_eq!(verified["invalidReason"], "authorization_already_settled");
            assert_eq!(
                verified["receipt"]["receiptId"],
                paid["receipt"]["receiptId"]
            );
        })
        .await;
    }
}

#[tokio::test]
async fn the_binding_that_admitted_a_payment_recovers_its_lost_response() {
    for (network, body) in admitted_networks() {
        admitted(network, service_fixture(), async {
            // Idempotency-Key: the response is lost, the same request with the
            // same key gets it back.
            let original = settle(
                &MockFacilitator { invalid: false },
                &keyed("purchase-7"),
                &body,
                async { success_on(network) },
            )
            .await;
            let original = value(original).await;
            let replay = settle_again(&keyed("purchase-7"), &body).await;
            assert_eq!(replay.status(), StatusCode::OK, "{network}");
            assert_eq!(replay.headers()["idempotent-replayed"], "true");
            assert_eq!(value(replay).await, original, "{network}");
            let verified = verify_again(&keyed("purchase-7"), &body).await;
            assert_eq!(verified["isValid"], true, "{network}");
            assert_eq!(
                verified["receipt"]["receiptId"],
                original["receipt"]["receiptId"]
            );
            for h in [HeaderMap::new(), keyed("purchase-8")] {
                let refused = settle_again(&h, &body).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
                assert_eq!(
                    value(refused).await["error"],
                    "authorization_already_settled"
                );
            }
        })
        .await;
        admitted(network, service_fixture(), async {
            // X-UVD-Purchase: the same capability recovers; no capability, or
            // another one, is the conflict it is today and never sees the
            // private receipt.
            let original = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { success_on(network) },
            )
            .await;
            let original = value(original).await;
            let replay = settle_again(&headers(), &body).await;
            assert_eq!(replay.status(), StatusCode::OK, "{network}");
            assert_eq!(replay.headers()["idempotent-replayed"], "true");
            assert_eq!(value(replay).await, original, "{network}");
            for h in [HeaderMap::new(), purchase("cd")] {
                let refused = settle_again(&h, &body).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
                let refused = value(refused).await;
                assert_eq!(refused["error"], "receipt_request_conflict", "{network}");
                assert!(refused.get("receipt").is_none());
                let verified = verify_again(&h, &body).await;
                assert_eq!(verified["isValid"], false, "{network}");
                assert_eq!(verified["invalidReason"], "authorization_already_settled");
                assert!(verified.get("receipt").is_none());
            }
        })
        .await;
    }
}

/// A nonce refusal of the stored transaction on Base, as the EVM provider ends
/// it under an admission (`chain::evm`: no second transaction). It is a failure
/// after the send: the node's `502 upstream_nonce_or_mempool` with
/// `retryable: false`, the stored transaction and no `Retry-After`, and the
/// receipt `unknown`; never a success or a verdict that invites a new
/// signature. The purchase that admitted it gets the same answer and the stored
/// receipt back without anything being sent again; another request for the
/// same authorization is refused without the receipt.
#[tokio::test]
async fn a_nonce_refusal_under_admission_stays_unknown_and_is_resent_not_resigned() {
    let stored = format!("0x{}", "33".repeat(32));
    let body = body_on("base", BASE_USDC, 9);
    TEST_SERVICE
        .scope(service_fixture(), async {
            let refused = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async {
                    prepared_evm(stored.clone(), vec![4, 5, 6]).await.unwrap();
                    sending();
                    crate::chain::FacilitatorLocalError::ContractCall(
                        "ErrorResp(ErrorPayload { code: -32000, message: \"nonce too low: \
                         next nonce 5, tx nonce 0\", data: None })"
                            .into(),
                    )
                    .into_response()
                },
            )
            .await;
            assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
            assert!(refused.headers().get("idempotent-replayed").is_none());
            assert!(refused.headers().get(RETRY_AFTER).is_none());
            let first = value(refused).await;
            assert!(
                first["error"]
                    .as_str()
                    .is_some_and(|e| e.starts_with("upstream_nonce_or_mempool")),
                "{first}"
            );
            assert_ne!(first["success"], true);
            assert_eq!(first["retryable"], false);
            assert_eq!(first["transaction"], stored.as_str());
            assert!(first["paymentId"].is_string(), "{first}");
            let receipt = &first["receipt"];
            assert_eq!(receipt["network"], "eip155:8453");
            assert_eq!(receipt["status"], "unknown");
            assert_eq!(receipt["refusalReason"], Value::Null);
            assert_eq!(receipt["settlement"]["id"], stored.as_str());
            assert_eq!(receipt["retry"]["action"], "poll");

            // The same purchase resent: verify reads the stored receipt, and
            // settle replays the answer; `settle_again` panics on a send.
            let verified = verify_again(&headers(), &body).await;
            assert_eq!(verified["isValid"], true);
            assert_eq!(verified["receipt"]["receiptId"], receipt["receiptId"]);
            let again = settle_again(&headers(), &body).await;
            assert_eq!(again.status(), StatusCode::BAD_GATEWAY);
            assert_eq!(again.headers()["idempotent-replayed"], "true");
            assert!(again.headers().get(RETRY_AFTER).is_none());
            let again = value(again).await;
            assert_eq!(again["retryable"], false);
            assert_eq!(again["transaction"], stored.as_str());
            assert_eq!(again["receipt"]["receiptId"], receipt["receiptId"]);
            assert_eq!(again["receipt"]["status"], "unknown");

            // Without that purchase: refused, and the private receipt stays private.
            let bare = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(bare.status(), StatusCode::CONFLICT);
            let bare = value(bare).await;
            assert_eq!(bare["error"], "receipt_request_conflict");
            assert!(bare.get("receipt").is_none());
        })
        .await;
}

#[tokio::test]
async fn a_bare_resend_in_flight_is_refused_and_only_the_binding_gets_the_202() {
    for (network, body) in admitted_networks() {
        let service = service_fixture();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let owner = tokio::spawn({
            let (service, body) = (service.clone(), body.clone());
            admitted(network, service, async move {
                settle(
                    &MockFacilitator { invalid: false },
                    &keyed("in-flight"),
                    &body,
                    async move {
                        released.await.unwrap();
                        success_on(network)
                    },
                )
                .await
            })
        });
        admitted(network, service.clone(), async {
            let request = parse_request(&HeaderMap::new(), &body).unwrap();
            let id = initial(&request, None, "settle")
                .unwrap()
                .receipt
                .authorization_id;
            while service
                .store
                .get(&format!("receipt:auth:v1:{id}"))
                .await
                .unwrap()
                .is_none()
            {
                tokio::task::yield_now().await;
            }
            let running = settle_again(&keyed("in-flight"), &body).await;
            assert_eq!(running.status(), StatusCode::ACCEPTED, "{network}");
            assert_eq!(running.headers()["idempotent-replayed"], "true");
            assert_eq!(value(running).await["error"], "settlement_in_progress");
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
            assert!(!refused.headers().contains_key("idempotent-replayed"));
            let refused = value(refused).await;
            assert_eq!(refused["error"], "authorization_in_flight", "{network}");
            assert_eq!(refused["receipt"]["status"], "unknown");
            let verified = verify_again(&HeaderMap::new(), &body).await;
            assert_eq!(verified["isValid"], false, "{network}");
            assert_eq!(verified["invalidReason"], "authorization_in_flight");
            release.send(()).unwrap();
            assert_eq!(owner.await.unwrap().status(), StatusCode::OK, "{network}");
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(
                value(refused).await["error"],
                "authorization_already_settled"
            );
        })
        .await;
    }
}

#[tokio::test]
async fn an_uncertain_outcome_is_replayed_to_its_binding_and_refused_bare() {
    for (network, body) in admitted_networks() {
        admitted(network, service_fixture(), async {
            let uncertain = settle(
                &MockFacilitator { invalid: false },
                &keyed("uncertain"),
                &body,
                async {
                    (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"rpc_timeout"})),
                    )
                        .into_response()
                },
            )
            .await;
            assert_eq!(uncertain.status(), StatusCode::BAD_GATEWAY);
            let replay = settle_again(&keyed("uncertain"), &body).await;
            assert_eq!(replay.status(), StatusCode::BAD_GATEWAY, "{network}");
            assert_eq!(replay.headers()["idempotent-replayed"], "true");
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
            assert_eq!(value(refused).await["error"], "authorization_in_flight");
        })
        .await;
    }
}

#[tokio::test]
async fn concurrent_bare_resends_admit_one_payment_and_one_success() {
    for (network, body) in admitted_networks() {
        let service = service_fixture();
        let sends = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..20 {
            let (service, sends, body) = (service.clone(), sends.clone(), body.clone());
            tasks.push(tokio::spawn(admitted(network, service, async move {
                settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        success_on(network)
                    },
                )
                .await
            })));
        }
        let mut successes = 0;
        for task in tasks {
            let response = task.await.unwrap();
            if response.status() == StatusCode::OK {
                successes += 1;
                assert_eq!(value(response).await["success"], true);
            } else {
                assert_eq!(response.status(), StatusCode::CONFLICT, "{network}");
                let error = value(response).await["error"].clone();
                assert!(
                    error == "authorization_in_flight" || error == "authorization_already_settled",
                    "{network}: {error}"
                );
            }
        }
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
        assert_eq!(successes, 1, "{network}");
    }
}

/// The authorization row answers; only the Idempotency-Key alias is down.
struct IdempotencyAliasOutage(store::MemoryStore);
#[async_trait::async_trait]
impl store::Store for IdempotencyAliasOutage {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        if key.starts_with("receipt:idem:v1:") {
            return Err("offline".into());
        }
        self.0.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        self.0.reserve(record, aliases, token).await
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.0.save(record, previous_revision).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        self.0.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.0.records().await
    }
}

#[tokio::test]
async fn a_store_fault_while_resolving_the_binding_is_no_verdict() {
    for (network, body) in admitted_networks() {
        let service = Arc::new(Service {
            store: Arc::new(IdempotencyAliasOutage(store::MemoryStore::default())),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        admitted(network, service, async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &keyed("purchase-9"),
                &body,
                async { success_on(network) },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK, "{network}");
            let verified = verify(&keyed("purchase-9"), &body, async {
                panic!("an admitted authorization was simulated again")
            })
            .await;
            assert_eq!(
                verified.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{network}"
            );
            assert_eq!(value(verified).await["error"], "receipt_store_unavailable");
            let settled = settle_again(&keyed("purchase-9"), &body).await;
            assert_eq!(
                settled.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{network}"
            );
            assert_eq!(value(settled).await["error"], "receipt_store_unavailable");
        })
        .await;
    }
}

// --- Admissions that sent nothing ---------------------------------------------
//
// A settlement that ends after its reservation but before anything can leave
// this process (writer lease handover, fill, signing, a prepared save) is not
// uncertain. Its admission is released in place and the request it admitted
// takes it back under the same receipt. Anything that may have sent stays
// `unknown` and belongs to reconciliation.

/// The EVM answer when this task lost its writer lease between routing and
/// signing, after the provider said nothing was sent (`chain::NetworkProvider`).
fn writer_lease_lost() -> Response {
    unsent("evm_settle");
    let mut lost = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":"writer_lease_unavailable"})),
    )
        .into_response();
    lost.headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("5"));
    lost
}

/// The same answer from a facilitator that did not know it had sent nothing.
fn writer_lease_lost_unmarked() -> Response {
    let mut lost = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":"writer_lease_unavailable"})),
    )
        .into_response();
    lost.headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("5"));
    lost
}

fn auth_key(body: &Bytes) -> String {
    let request = parse_request(&HeaderMap::new(), body).unwrap();
    let id = initial(&request, None, "settle")
        .unwrap()
        .receipt
        .authorization_id;
    format!("receipt:auth:v1:{id}")
}

async fn admission_reserved(service: &Service, body: &Bytes) {
    let key = auth_key(body);
    while service.store.get(&key).await.unwrap().is_none() {
        tokio::task::yield_now().await;
    }
}

fn assert_resend_safely(response: &Response) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.headers().contains_key("retry-after"));
}

#[tokio::test]
async fn a_settlement_that_sent_nothing_releases_its_admission_and_the_same_request_settles() {
    for (network, body) in admitted_networks() {
        let sends = AtomicUsize::new(0);
        admitted(network, service_fixture(), async {
            let lost = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body,
                async { writer_lease_lost() },
            )
            .await;
            assert_resend_safely(&lost);
            assert_eq!(lost.headers()["retry-after"], "5", "{network}");
            assert!(!lost.headers().contains_key("idempotent-replayed"));
            let lost = value(lost).await;
            assert_eq!(lost["error"], "writer_lease_unavailable");
            assert_eq!(lost["success"], false);
            assert_eq!(lost["retryable"], true);
            assert_eq!(lost["safeToRetry"], true);
            assert!(lost.get("transaction").is_none());
            let receipt = &lost["receipt"];
            assert_eq!(receipt["status"], "rejected", "{network}");
            assert_eq!(receipt["refusalReason"], RESERVATION_ABANDONED);
            assert_eq!(receipt["diagnosticCode"], "writer_lease_unavailable");
            assert_eq!(receipt["retry"], json!({"action":"resend","afterSeconds":5}));
            assert!(receipt["settlement"].is_null());
            // The authorization was never used: /verify simulates it again.
            let verified = verify(&HeaderMap::new(), &body, async {
                (
                    StatusCode::OK,
                    Json(json!({"isValid":true,"payer":"0x1111111111111111111111111111111111111111"})),
                )
                    .into_response()
            })
            .await;
            assert_eq!(value(verified).await["isValid"], true, "{network}");
            // The same bare request, resent, is admitted again and settles.
            let paid = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body,
                async {
                    sends.fetch_add(1, Ordering::SeqCst);
                    success_on(network)
                },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK, "{network}");
            let paid = value(paid).await;
            assert_eq!(paid["receipt"]["status"], "confirmed", "{network}");
            assert_eq!(paid["receipt"]["receiptId"], receipt["receiptId"]);
            assert!(paid["receipt"]["revision"].as_u64() > receipt["revision"].as_u64());
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
            assert_eq!(
                value(refused).await["error"],
                "authorization_already_settled"
            );
        })
        .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
    }
}

#[tokio::test]
async fn only_the_request_that_admitted_a_released_payment_takes_it_back() {
    for (network, body) in admitted_networks() {
        // X-UVD-Purchase. A resumed buyer SDK refuses a receipt with another
        // id or a lower revision, so it must come back under the same one.
        admitted(network, service_fixture(), async {
            let lost = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { writer_lease_lost() },
            )
            .await;
            assert_resend_safely(&lost);
            let lost = value(lost).await;
            for h in [HeaderMap::new(), purchase("cd")] {
                let refused = settle_again(&h, &body).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
                let refused = value(refused).await;
                assert_eq!(refused["error"], "receipt_request_conflict");
                assert!(refused.get("receipt").is_none());
            }
            let paid = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { success_on(network) },
            )
            .await;
            let paid = value(paid).await;
            assert_eq!(paid["receipt"]["status"], "confirmed", "{network}");
            assert_eq!(paid["receipt"]["receiptId"], lost["receipt"]["receiptId"]);
            assert!(paid["receipt"]["revision"].as_u64() > lost["receipt"]["revision"].as_u64());
            let replay = settle_again(&headers(), &body).await;
            assert_eq!(replay.status(), StatusCode::OK, "{network}");
            assert_eq!(value(replay).await, paid);
        })
        .await;
        // Idempotency-Key. A resend under another key takes it back and binds
        // that key as well; the key that admitted it first keeps its binding.
        admitted(network, service_fixture(), async {
            let lost = settle(
                &MockFacilitator { invalid: false },
                &keyed("first"),
                &body,
                async { writer_lease_lost() },
            )
            .await;
            assert_resend_safely(&lost);
            let paid = settle(
                &MockFacilitator { invalid: false },
                &keyed("second"),
                &body,
                async { success_on(network) },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK, "{network}");
            let paid = value(paid).await;
            for key in ["second", "first"] {
                let replay = settle_again(&keyed(key), &body).await;
                assert_eq!(replay.status(), StatusCode::OK, "{network} {key}");
                assert_eq!(value(replay).await, paid, "{network} {key}");
            }
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(
                value(refused).await["error"],
                "authorization_already_settled"
            );
        })
        .await;
    }
}

/// Once a transaction may have left, no failure releases the admission. Each
/// case below marks `unsent` too, as a provider bug would; it must not count.
#[tokio::test]
async fn nothing_is_released_once_a_transaction_may_have_left() {
    let lost_response = || {
        unsent("evm_settle");
        (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error":"rpc_timeout"})),
        )
            .into_response()
    };
    for case in ["bytes prepared", "send latched", "transaction named"] {
        let service = service_fixture();
        TEST_SERVICE
            .scope(service.clone(), async {
                let answer = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(1),
                    async {
                        match case {
                            "bytes prepared" => {
                                prepared_evm(format!("0x{}", "22".repeat(32)), vec![1, 2, 3])
                                    .await
                                    .unwrap();
                                lost_response()
                            }
                            "send latched" => {
                                sending();
                                lost_response()
                            }
                            _ => {
                                unsent("evm_settle");
                                (
                                    StatusCode::BAD_GATEWAY,
                                    Json(json!({"error":"settlement_unconfirmed",
                                        "transaction":format!("0x{}", "33".repeat(32))})),
                                )
                                    .into_response()
                            }
                        }
                    },
                )
                .await;
                assert_eq!(answer.status(), StatusCode::BAD_GATEWAY, "{case}");
                let answer = value(answer).await;
                assert_ne!(answer["receipt"]["status"], "rejected", "{case}");
                assert!(answer["receipt"]["refusalReason"].is_null(), "{case}");
                assert!(answer.get("safeToRetry").is_none(), "{case}");
                let refused = settle_again(&HeaderMap::new(), &body(1)).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT, "{case}");
                assert_eq!(
                    value(refused).await["error"],
                    "authorization_in_flight",
                    "{case}"
                );
                let stored = service.store.get(&auth_key(&body(1))).await.unwrap();
                assert!(!is_abandoned(&stored.unwrap()), "{case}");
            })
            .await;
    }
}

/// Holds each racer at its first read of the authorization until all of them
/// have read it, so every one reaches `readmit` from the same abandoned
/// revision and only the store's compare-and-set can pick a winner.
struct RacingStart {
    inner: store::MemoryStore,
    authorization: String,
    held: AtomicUsize,
    start: tokio::sync::Barrier,
}
#[async_trait::async_trait]
impl store::Store for RacingStart {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        let found = self.inner.get(key).await;
        if key == self.authorization
            && self
                .held
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            self.start.wait().await;
        }
        found
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        self.inner.reserve(record, aliases, token).await
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.inner.save(record, previous_revision).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        self.inner.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.inner.records().await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_release_racing_resends_of_the_same_authorization_admits_one_payment() {
    const RACERS: usize = 20;
    for (network, body) in admitted_networks() {
        let racing = Arc::new(RacingStart {
            inner: store::MemoryStore::default(),
            authorization: admitted(network, service_fixture(), async { auth_key(&body) }).await,
            held: AtomicUsize::new(0),
            start: tokio::sync::Barrier::new(RACERS),
        });
        let service = Arc::new(Service {
            store: racing.clone(),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let owner = tokio::spawn({
            let (service, body) = (service.clone(), body.clone());
            admitted(network, service, async move {
                settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body,
                    async move {
                        released.await.unwrap();
                        writer_lease_lost()
                    },
                )
                .await
            })
        });
        admitted(network, service.clone(), async {
            admission_reserved(&service, &body).await;
            // Before the owner releases it, the authorization is in flight.
            let refused = settle_again(&HeaderMap::new(), &body).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT, "{network}");
            assert_eq!(value(refused).await["error"], "authorization_in_flight");
        })
        .await;
        release.send(()).unwrap();
        assert_resend_safely(&owner.await.unwrap());
        // Every racer reads the abandoned admission before any of them writes.
        racing.held.store(RACERS, Ordering::SeqCst);
        let sends = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..RACERS {
            let (service, sends, body) = (service.clone(), sends.clone(), body.clone());
            tasks.push(tokio::spawn(admitted(network, service, async move {
                settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        success_on(network)
                    },
                )
                .await
            })));
        }
        let mut successes = 0;
        for task in tasks {
            let response = task.await.unwrap();
            if response.status() == StatusCode::OK {
                successes += 1;
                continue;
            }
            assert_eq!(response.status(), StatusCode::CONFLICT, "{network}");
            let error = value(response).await["error"].clone();
            assert!(
                error == "authorization_in_flight" || error == "authorization_already_settled",
                "{network}: {error}"
            );
        }
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
        assert_eq!(successes, 1, "{network}");
    }
}

#[tokio::test]
async fn the_operator_command_fences_a_settlement_still_holding_the_admission() {
    let service = service_fixture();
    let broadcasts = Arc::new(AtomicUsize::new(0));
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    let owner = tokio::spawn(TEST_SERVICE.scope(service.clone(), {
        let broadcasts = broadcasts.clone();
        async move {
            settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body(1),
                async move {
                    released.await.unwrap();
                    // The EVM order: store the signed bytes, only then send.
                    if prepared_evm(format!("0x{}", "22".repeat(32)), vec![1, 2, 3])
                        .await
                        .is_err()
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":"contract_call_failed"})),
                        )
                            .into_response();
                    }
                    sending();
                    broadcasts.fetch_add(1, Ordering::SeqCst);
                    success()
                },
            )
            .await
        }
    }));
    admission_reserved(&service, &body(1)).await;
    let options = admin::Options {
        write: true,
        receipt_ids: Vec::new(),
        min_age_secs: 0,
    };
    let entries = admin::release_abandoned(&service, &options, now())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].action, "released");
    release.send(()).unwrap();
    let answer = owner.await.unwrap();
    assert_eq!(
        broadcasts.load(Ordering::SeqCst),
        0,
        "a fenced owner must not send"
    );
    assert_resend_safely(&answer);
    let answer = value(answer).await;
    assert_eq!(answer["receipt"]["refusalReason"], RESERVATION_ABANDONED);
    TEST_SERVICE
        .scope(service, async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body(1),
                async { success() },
            )
            .await;
            let paid = value(paid).await;
            assert_eq!(paid["receipt"]["status"], "confirmed");
            assert_eq!(paid["receipt"]["receiptId"], answer["receipt"]["receiptId"]);
        })
        .await;
}

/// A reservation the store reports as failed, although it landed: `Err`, or
/// `Ok(false)` with the aliases visible, as `DynamoStore` does after a timeout.
struct UnconfirmedReserve {
    inner: store::MemoryStore,
    answer: Option<bool>,
}
#[async_trait::async_trait]
impl store::Store for UnconfirmedReserve {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        self.inner.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        let landed = self.inner.reserve(record, aliases, token).await?;
        match self.answer {
            Some(answer) if landed => Ok(answer),
            None if landed => Err("receipt_store_timeout".into()),
            _ => Ok(false),
        }
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.inner.save(record, previous_revision).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        self.inner.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.inner.records().await
    }
}

#[tokio::test]
async fn failures_before_anything_is_sent_carry_retry_after_and_say_resending_is_safe() {
    async fn assert_safe(response: Response, code: &str) {
        assert_resend_safely(&response);
        assert_eq!(response.headers()["retry-after"], "2");
        let body = value(response).await;
        assert_eq!(body["error"], code);
        assert_eq!(body["retryable"], true);
        assert_eq!(body["safeToRetry"], true);
        assert_eq!(body["success"], false);
    }
    // No receipt service on this instance, but a purchase context.
    let answer = settle(
        &MockFacilitator { invalid: false },
        &headers(),
        &body(1),
        async { panic!("no receipt service must not send") },
    )
    .await;
    assert_safe(answer, "receipt_store_unavailable").await;
    // The store is down before admission.
    let broken = Arc::new(Service {
        store: Arc::new(BrokenStore),
        signing_key: None,
    });
    TEST_SERVICE
        .scope(broken, async {
            let answer = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async { panic!("storage outage allowed a send") },
            )
            .await;
            assert_safe(answer, "receipt_store_unavailable").await;
        })
        .await;
    // The store fails while resolving the binding of an admitted payment.
    let aliases_down = Arc::new(Service {
        store: Arc::new(IdempotencyAliasOutage(store::MemoryStore::default())),
        signing_key: None,
    });
    TEST_SERVICE
        .scope(aliases_down, async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &keyed("purchase-9"),
                &body(1),
                async { success() },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK);
            let verified = verify(&keyed("purchase-9"), &body(1), async {
                panic!("an admitted authorization was simulated again")
            })
            .await;
            assert_safe(verified, "receipt_store_unavailable").await;
            let settled = settle_again(&keyed("purchase-9"), &body(1)).await;
            assert_safe(settled, "receipt_store_unavailable").await;
        })
        .await;
    // A reservation that landed although the store said otherwise never runs,
    // and is released rather than left in flight: the resend settles.
    for answer in [None, Some(false)] {
        let service = Arc::new(Service {
            store: Arc::new(UnconfirmedReserve {
                inner: store::MemoryStore::default(),
                answer,
            }),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        TEST_SERVICE
            .scope(service.clone(), async {
                let unconfirmed = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(1),
                    async { panic!("an unconfirmed reservation ran") },
                )
                .await;
                assert_safe(unconfirmed, "receipt_store_unavailable").await;
                let stored = service.store.get(&auth_key(&body(1))).await.unwrap();
                assert!(is_abandoned(&stored.unwrap()), "{answer:?}");
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(1),
                    async { success() },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK, "{answer:?}");
            })
            .await;
    }
}

/// A write that lands and whose answer is lost, so it is sent again with the
/// same token, as the AWS SDK retries it.
struct LostAnswer {
    inner: store::MemoryStore,
    on: &'static str,
}
#[async_trait::async_trait]
impl store::Store for LostAnswer {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        self.inner.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        let first = self.inner.reserve(record, aliases, token).await?;
        if self.on != "reserve" {
            return Ok(first);
        }
        self.inner.reserve(record, aliases, token).await
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.inner.save(record, previous_revision).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        let first = self.inner.readmit(record, previous, aliases, token).await?;
        if self.on != "readmit" {
            return Ok(first);
        }
        self.inner.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.inner.records().await
    }
}

/// A resent write keeps its success: the admission it made is run, never left
/// in flight without an owner.
#[tokio::test]
async fn a_write_resent_after_its_answer_was_lost_keeps_its_success() {
    for on in ["reserve", "readmit"] {
        let service = Arc::new(Service {
            store: Arc::new(LostAnswer {
                inner: store::MemoryStore::default(),
                on,
            }),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        let sends = AtomicUsize::new(0);
        TEST_SERVICE
            .scope(service, async {
                let lost = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(1),
                    async { writer_lease_lost() },
                )
                .await;
                let lost = value(lost).await;
                assert_eq!(lost["error"], "writer_lease_unavailable", "{on}");
                assert_eq!(lost["receipt"]["refusalReason"], RESERVATION_ABANDONED);
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(1),
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        success()
                    },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK, "{on}");
                let paid = value(paid).await;
                assert_eq!(paid["receipt"]["status"], "confirmed", "{on}");
                assert_eq!(paid["receipt"]["receiptId"], lost["receipt"]["receiptId"]);
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{on}");
    }
}

#[test]
fn the_operator_command_reads_by_default_and_writes_only_when_asked() {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let id = "00000000-0000-4000-8000-000000000001";
    assert_eq!(
        admin::parse(&args(&["release-abandoned"])).unwrap(),
        admin::Options {
            write: false,
            receipt_ids: vec![],
            min_age_secs: 900
        }
    );
    assert!(
        !admin::parse(&args(&["release-abandoned", "--dry-run"]))
            .unwrap()
            .write
    );
    let written = admin::parse(&args(&[
        "release-abandoned",
        "--write",
        "--receipt-id",
        id,
        "--min-age-secs",
        "60",
    ]))
    .unwrap();
    assert!(written.write);
    assert_eq!(written.receipt_ids, vec![id.to_owned()]);
    assert_eq!(written.min_age_secs, 60);
    for bad in [
        &["release-abandoned", "--dry-run", "--write"][..],
        &["release-abandoned", "--receipt-id", "not-a-uuid"],
        &["release-abandoned", "--receipt-id"],
        &["release-abandoned", "--min-age-secs", "soon"],
        &["release-abandoned", "--force"],
        &["release"],
        &[],
    ] {
        assert!(admin::parse(&args(bad)).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn the_operator_command_releases_only_stranded_admissions_that_sent_nothing() {
    let memory = Arc::new(store::MemoryStore::default());
    let service = Arc::new(Service {
        store: memory.clone(),
        signing_key: Some(SigningKey::from_bytes(&[7; 32])),
    });
    let receipt_of = |answer: Value| answer["receipt"]["receiptId"].as_str().unwrap().to_owned();
    let (stranded, prepared, settled, young, expired) = TEST_SERVICE
        .scope(service.clone(), async {
            // Stranded as facilitators before this release left them: the
            // lease was lost after the reservation and nothing said so.
            let mut ids = Vec::new();
            for nonce in [1, 4, 5] {
                let answer = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body(nonce),
                    async { writer_lease_lost_unmarked() },
                )
                .await;
                let answer = value(answer).await;
                assert_eq!(answer["receipt"]["status"], "unknown");
                ids.push(receipt_of(answer));
            }
            let prepared = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body(2),
                async {
                    prepared_evm(format!("0x{}", "22".repeat(32)), vec![1, 2, 3])
                        .await
                        .unwrap();
                    failure("response_lost", StatusCode::BAD_GATEWAY)
                },
            )
            .await;
            let settled = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body(3),
                async { success() },
            )
            .await;
            (
                ids[0].clone(),
                receipt_of(value(prepared).await),
                receipt_of(value(settled).await),
                ids[1].clone(),
                ids[2].clone(),
            )
        })
        .await;
    let now = now();
    for row in memory.0.lock().await.values_mut() {
        if row.receipt.receipt_id == stranded {
            row.receipt.issued_at = now - 3600;
        }
        if row.receipt.receipt_id == expired {
            row.authorization_expires_at = now - 1;
        }
    }
    let run = |write: bool| {
        let service = service.clone();
        async move {
            let options = admin::Options {
                write,
                receipt_ids: Vec::new(),
                min_age_secs: 900,
            };
            let entries = admin::release_abandoned(&service, &options, now)
                .await
                .unwrap();
            entries
                .into_iter()
                .map(|e| (e.receipt_id, e.action))
                .collect::<std::collections::HashMap<_, _>>()
        }
    };
    let before = memory.0.lock().await.clone();
    let dry = run(false).await;
    assert_eq!(dry[&stranded], "would_release");
    assert_eq!(dry[&expired], "would_release");
    assert_eq!(dry[&young], "skip_too_recent");
    assert_eq!(dry[&prepared], "skip_transaction_prepared");
    assert_eq!(dry[&settled], "skip_not_unknown");
    let after_dry_run = memory.0.lock().await.clone();
    assert_eq!(
        serde_json::to_value(before.values().collect::<Vec<_>>()).unwrap(),
        serde_json::to_value(after_dry_run.values().collect::<Vec<_>>()).unwrap(),
        "a dry run wrote"
    );
    let written = run(true).await;
    assert_eq!(written[&stranded], "released");
    assert_eq!(written[&expired], "released");
    assert_eq!(written[&young], "skip_too_recent");
    assert_eq!(written[&prepared], "skip_transaction_prepared");
    assert_eq!(written[&settled], "skip_not_unknown");
    assert_eq!(run(true).await[&stranded], "skip_not_unknown");
    // Released: the same request settles, under the same receipt.
    TEST_SERVICE
        .scope(service.clone(), async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &body(1),
                async { success() },
            )
            .await;
            let paid = value(paid).await;
            assert_eq!(paid["receipt"]["status"], "confirmed");
            assert_eq!(paid["receipt"]["receiptId"], stranded.as_str());
        })
        .await;
    // Named records: a missing one is reported, and a record signed by
    // another key is never re-signed with this one.
    let other_key = Service {
        store: memory.clone(),
        signing_key: Some(SigningKey::from_bytes(&[9; 32])),
    };
    let options = admin::Options {
        write: true,
        receipt_ids: vec![young.clone(), "00000000-0000-4000-8000-000000000009".into()],
        min_age_secs: 0,
    };
    let named = admin::release_abandoned(&other_key, &options, now)
        .await
        .unwrap();
    assert_eq!(named[0].action, "skip_not_found");
    assert_eq!(named[1].receipt_id, young);
    assert_eq!(named[1].action, "skip_signing_key_mismatch");
}

/// The EVM hash `prepared_evm` stores in these fixtures, and its `paymentId` on
/// Arc testnet, where `body(..)` settles.
fn prepared_hash() -> String {
    format!("0x{}", "44".repeat(32))
}
fn prepared_payment_id() -> String {
    crate::dx402::payment_id(Network::ArcTestnet, &prepared_hash())
}

/// A settlement that ran and whose answer cannot be read: once bytes were
/// prepared, the transaction may be mined, so the answer is not retryable and
/// names the transaction and the receipt. Before, it was `retryable: true`.
#[tokio::test]
async fn an_unreadable_answer_after_a_prepared_send_is_not_retryable() {
    TEST_SERVICE
        .scope(service_fixture(), async {
            let answer = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async {
                    prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                    sending();
                    (StatusCode::OK, "x".repeat(70_000)).into_response()
                },
            )
            .await;
            assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
            assert!(answer.headers().get(RETRY_AFTER).is_none());
            let answer = value(answer).await;
            assert_eq!(answer["error"], "receipt_response_unreadable");
            assert_eq!(answer["retryable"], false);
            assert_eq!(answer["transaction"], prepared_hash());
            assert_eq!(answer["paymentId"], prepared_payment_id());
            assert_eq!(answer["receipt"]["settlement"]["id"], prepared_hash());
        })
        .await;
}

/// The same unreadable answer when nothing was sent keeps its old shape: the
/// class this change touches starts at the send.
#[tokio::test]
async fn an_unreadable_answer_when_nothing_was_sent_is_unchanged() {
    TEST_SERVICE
        .scope(service_fixture(), async {
            let answer = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async { (StatusCode::OK, "x".repeat(70_000)).into_response() },
            )
            .await;
            assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
            let answer = value(answer).await;
            assert_eq!(answer["error"], "receipt_response_unreadable");
            assert_eq!(answer["retryable"], true);
            assert!(answer.get("transaction").is_none());
        })
        .await;
}

/// A provider failure answered after the send latched, in the shape the exact
/// path gives a node that dropped the connection: `502`, `Retry-After`, no
/// hash. Under an admission the transaction may be mined, so the answer, and
/// the one stored for a bound resend, says `retryable: false` and names it.
#[tokio::test]
async fn a_retryable_failure_after_the_send_is_answered_as_not_retryable() {
    let service = service_fixture();
    TEST_SERVICE
        .scope(service.clone(), async {
            let answer = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async {
                    prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                    sending();
                    let mut lost = (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"upstream_rpc_unavailable (ref: x)"})),
                    )
                        .into_response();
                    lost.headers_mut()
                        .insert(RETRY_AFTER, HeaderValue::from_static("30"));
                    lost
                },
            )
            .await;
            assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
            assert!(answer.headers().get(RETRY_AFTER).is_none());
            let answer = value(answer).await;
            assert_eq!(answer["retryable"], false);
            assert_eq!(answer["transaction"], prepared_hash());
            assert_eq!(answer["paymentId"], prepared_payment_id());
            assert_eq!(answer["receipt"]["status"], "unknown");

            let id = answer["receipt"]["receiptId"].as_str().unwrap();
            let stored = service
                .store
                .get(&format!("receipt:v1:{id}"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.response["retryable"], false);
            assert_eq!(stored.response["transaction"], prepared_hash());
        })
        .await;
}

/// The answer a provider already gave with the hash is kept as it was, and a
/// failure before the send keeps its retry.
#[tokio::test]
async fn a_named_transaction_is_kept_and_a_failure_before_the_send_keeps_its_retry() {
    TEST_SERVICE
        .scope(service_fixture(), async {
            let named = format!("0x{}", "55".repeat(32));
            let answer = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body(1),
                async {
                    prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                    sending();
                    (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"settlement_unconfirmed","transaction":named,
                            "paymentId":"from-the-provider","retryable":false})),
                    )
                        .into_response()
                },
            )
            .await;
            let answer = value(answer).await;
            assert_eq!(answer["transaction"], named);
            assert_eq!(answer["paymentId"], "from-the-provider");

            let before = settle(
                &MockFacilitator { invalid: false },
                &purchase("cd"),
                &body(2),
                async {
                    let mut lost = (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"upstream_rpc_unavailable (ref: x)"})),
                    )
                        .into_response();
                    lost.headers_mut()
                        .insert(RETRY_AFTER, HeaderValue::from_static("30"));
                    lost
                },
            )
            .await;
            assert_eq!(before.headers()[RETRY_AFTER], "30");
            let before = value(before).await;
            assert!(before.get("retryable").is_none(), "{before}");
        })
        .await;
}

// --- Keys, identities and verdicts across the matrix --------------------------

/// A 24-hour Idempotency-Key cache of a test's own (`TEST_LEGACY`), keyed as
/// `post_settle`'s.
#[derive(Debug, Default)]
struct LegacyCache(std::sync::Mutex<std::collections::HashMap<String, IdempotencyRecord>>);

#[async_trait::async_trait]
impl IdempotencyStore for LegacyCache {
    async fn get(
        &self,
        key: &str,
    ) -> std::result::Result<Option<IdempotencyRecord>, IdempotencyStoreError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    async fn put(
        &self,
        record: IdempotencyRecord,
    ) -> std::result::Result<(), IdempotencyStoreError> {
        self.0
            .lock()
            .unwrap()
            .insert(record.idempotency_key.clone(), record);
        Ok(())
    }
    fn store_type(&self) -> &'static str {
        "test"
    }
}

/// AUSD: one CREATE2 address on every network that has it.
const AUSD: &str = "0x00000000eFE302BEAA2b3e6e1b18d08D69a9012a";

/// `body` with `edit` applied to its JSON.
fn edited(body: &Bytes, edit: impl FnOnce(&mut Value)) -> Bytes {
    let mut value: Value = serde_json::from_slice(body).unwrap();
    edit(&mut value);
    Bytes::from(serde_json::to_vec(&value).unwrap())
}

/// A settled payment on `network`, as `post_settle` answers it.
fn settled_on(network: Network) -> Response {
    let settled = SettleResponse {
        success: true,
        error_reason: None,
        payer: MixedAddress::Evm(
            "0x1111111111111111111111111111111111111111"
                .parse()
                .unwrap(),
        ),
        transaction: Some(crate::types::TransactionHash::Evm([0x22; 32])),
        network,
        proof_of_payment: None,
        extensions: None,
    };
    (StatusCode::OK, Json(settled)).into_response()
}

/// One Idempotency-Key, two signatures from the same payer: the second is
/// refused and nothing is sent for it, on the first one's network and `payTo`,
/// on another network with the same token address, and to another `payTo`.
/// The published contract refuses the same key with a different body; the
/// binding alias alone is scoped to a network and a `payTo`.
#[tokio::test]
async fn refutador_xr_one_idempotency_key_never_charges_a_second_signature() {
    const OTHER_PAY_TO: &str = "0x3333333333333333333333333333333333333333";
    let first = body_on("ethereum", AUSD, 1);
    let elsewhere = evm_matrix()
        .into_iter()
        .find(|case| case.network != Network::Ethereum && case.asset().eq_ignore_ascii_case(AUSD))
        .expect("AUSD on a second network of the matrix");
    let cases = [
        (
            "same network and payTo (control)",
            body_on("ethereum", AUSD, 2),
        ),
        ("another network", elsewhere.v1(2)),
        (
            "another payTo",
            edited(&body_on("ethereum", AUSD, 2), |v| {
                v["paymentRequirements"]["payTo"] = json!(OTHER_PAY_TO);
                v["paymentPayload"]["payload"]["authorization"]["to"] = json!(OTHER_PAY_TO);
            }),
        ),
    ];
    let mut outcomes = vec![];
    for (case, second) in cases {
        for body in [&first, &second] {
            assert!(
                parse_request(&HeaderMap::new(), body).is_some(),
                "{case}: off the rail"
            );
        }
        let sends = AtomicUsize::new(0);
        let status = TEST_SERVICE
            .scope(service_fixture(), async {
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &keyed("order-42"),
                    &first,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        settled_on(Network::Ethereum)
                    },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK, "{case}");
                let again = settle(
                    &MockFacilitator { invalid: false },
                    &keyed("order-42"),
                    &second,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        settled_on(Network::Ethereum)
                    },
                )
                .await;
                let status = again.status().as_u16();
                if status == 409 {
                    let refused = value(again).await;
                    assert_eq!(refused["error"], "receipt_request_conflict", "{case}");
                    assert!(refused.get("receipt").is_none(), "{case}");
                }
                status
            })
            .await;
        outcomes.push((case, status, sends.load(Ordering::SeqCst)));
    }
    assert_eq!(
        outcomes,
        vec![
            ("same network and payTo (control)", 409, 1),
            ("another network", 409, 1),
            ("another payTo", 409, 1),
        ]
    );
}

/// Filed and replayed as the settle answered it: an x402 v2 settle names its
/// network by CAIP-2, and so do the row and every replay of it.
#[tokio::test]
async fn a_v2_settle_is_filed_and_replayed_as_it_was_answered() {
    let (network, body) = admitted_networks().into_iter().next().unwrap();
    let cache = Arc::new(LegacyCache::default());
    let settled_network = Network::from_caip2(network).unwrap();
    TEST_SERVICE
        .scope(
            service_fixture(),
            TEST_LEGACY.scope(cache.clone(), async {
                let h = keyed("order-caip2");
                let paid = settle(&MockFacilitator { invalid: false }, &h, &body, async {
                    let answered = settled_on(settled_network);
                    let mut v2 = value(answered).await;
                    v2["network"] = json!(network);
                    (StatusCode::OK, Json(v2)).into_response()
                })
                .await;
                assert_eq!(paid.status(), StatusCode::OK);
                let row = cache.0.lock().unwrap().get("order-caip2").cloned();
                let row = row.expect("filed");
                let filed: Value = serde_json::from_str(&row.response_json).unwrap();
                assert_eq!(filed["network"], json!(network));
                let replay = legacy_response(row.clone(), &row.request_hash);
                assert_eq!(replay.status(), StatusCode::OK);
                let replayed = to_bytes(replay.into_body(), 65536).await.unwrap();
                assert_eq!(String::from_utf8_lossy(&replayed), row.response_json);
            }),
        )
        .await;
}

/// A payment settled under an Idempotency-Key is filed in the 24-hour cache as
/// `post_settle` files what it settles: under the trimmed key, with the hash of
/// the body as sent and the settle response, for a day. Every path that reads
/// that cache then refuses another body under the key, whoever signs it and on
/// whatever network, as it did before the rail covered these networks and as a
/// release before 2.51.0 does after a rollback. The same request still gets its
/// receipt back, on every network the rail admits.
#[tokio::test]
async fn a_settled_idempotency_key_is_filed_in_the_day_long_cache() {
    for (network, body) in admitted_networks() {
        let cache = Arc::new(LegacyCache::default());
        let settled_network = Network::from_caip2(network).unwrap();
        TEST_SERVICE
            .scope(
                service_fixture(),
                TEST_LEGACY.scope(cache.clone(), async {
                    let h = keyed(" order-42 ");
                    let paid = settle(&MockFacilitator { invalid: false }, &h, &body, async {
                        settled_on(settled_network)
                    })
                    .await;
                    assert_eq!(paid.status(), StatusCode::OK, "{network}");
                    let paid = value(paid).await;
                    let row = cache.0.lock().unwrap().get("order-42").cloned();
                    let row = row.unwrap_or_else(|| panic!("{network}: not filed"));
                    assert_eq!(
                        row.request_hash,
                        crate::idempotency_store::hash_request_body(&body),
                        "{network}"
                    );
                    let day = now() + crate::idempotency_store::IDEMPOTENCY_TTL_SECONDS;
                    assert!(
                        row.expires_at <= day && row.expires_at + 60 >= day,
                        "{network}"
                    );
                    let filed: SettleResponse = serde_json::from_str(&row.response_json).unwrap();
                    assert!(filed.success, "{network}");
                    assert_eq!(filed.network, settled_network);
                    let same = legacy_response(row.clone(), &row.request_hash);
                    assert_eq!(same.status(), StatusCode::OK, "{network}");
                    let other = legacy_response(row, "another-body");
                    assert_eq!(other.status(), StatusCode::CONFLICT, "{network}");
                    let replay = settle_again(&h, &body).await;
                    assert_eq!(replay.status(), StatusCode::OK, "{network}");
                    assert_eq!(value(replay).await["receipt"], paid["receipt"]);
                }),
            )
            .await;
    }
    // Another payer under the key, on another network: refused before anything
    // is verified, and nothing is sent.
    TEST_SERVICE
        .scope(
            service_fixture(),
            TEST_LEGACY.scope(Arc::new(LegacyCache::default()), async {
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &keyed("order-42"),
                    &body_on("base", BASE_USDC, 1),
                    async { settled_on(Network::Base) },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK);
                let another_payer = edited(&body_on("arc-testnet", ARC_USDC, 2), |v| {
                    v["paymentPayload"]["payload"]["authorization"]["from"] =
                        json!("0x4444444444444444444444444444444444444444");
                });
                let refused = settle_again(&keyed("order-42"), &another_payer).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT);
                assert_eq!(value(refused).await["error"], "idempotency_key_conflict");
            }),
        )
        .await;
}

/// An authorization admitted under one request, its answer lost after its
/// bytes were stored, and then the same payment under terms the rail cannot
/// normalize (a float in `extra`): never a second transaction, on every network
/// and token of the matrix. The authorization can still be named and its
/// admission answers for it; `/verify` does not simulate it again either.
#[tokio::test]
async fn refutador_xr_an_admitted_authorization_never_goes_around_the_rail() {
    for case in evm_matrix() {
        let network = case.caip2();
        let body = case.v1(1);
        let odd = edited(&body, |v| {
            v["paymentRequirements"]["extra"]["note"] = json!(1.5);
        });
        let request = parse_request(&HeaderMap::new(), &odd).expect("on the rail");
        assert!(
            initial(&request, None, "settle").is_err(),
            "{network}: normalized"
        );
        let sends = AtomicUsize::new(0);
        TEST_SERVICE
            .scope(service_fixture(), async {
                let lost = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &body,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                        sending();
                        (
                            StatusCode::GATEWAY_TIMEOUT,
                            Json(json!({"error":"upstream_timeout"})),
                        )
                            .into_response()
                    },
                )
                .await;
                assert_eq!(value(lost).await["retryable"], false, "{network}");
                let again = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &odd,
                    async {
                        sends.fetch_add(1, Ordering::SeqCst);
                        settled_on(case.network)
                    },
                )
                .await;
                assert_eq!(again.status(), StatusCode::CONFLICT, "{network}");
                assert_eq!(value(again).await["error"], "receipt_request_conflict");
                let verified = verify_again(&HeaderMap::new(), &odd).await;
                assert_eq!(verified["isValid"], false, "{network}");
                assert_eq!(verified["invalidReason"], "authorization_in_flight");
                assert!(verified.get("receipt").is_none(), "{network}");
            })
            .await;
        assert_eq!(sends.load(Ordering::SeqCst), 1, "{network}");
    }
}

/// A request the rail cannot normalize whose authorization nothing admitted
/// goes the provider's way, as before: free-form terms (`extra`,
/// `outputSchema`) may carry a float, and refusing those would refuse payments
/// that settle today.
#[tokio::test]
async fn an_unnormalizable_request_without_an_admission_goes_the_providers_way() {
    let odd = edited(&body_on("base", BASE_USDC, 3), |v| {
        v["paymentRequirements"]["outputSchema"] = json!({"output":{"minimum":0.5}});
    });
    TEST_SERVICE
        .scope(service_fixture(), async {
            let paid = settle(
                &MockFacilitator { invalid: false },
                &HeaderMap::new(),
                &odd,
                async { settled_on(Network::Base) },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK);
            assert!(value(paid).await.get("receipt").is_none());
            let verified = verify(&HeaderMap::new(), &odd, async {
                (StatusCode::OK, Json(json!({"isValid":true}))).into_response()
            })
            .await;
            assert_eq!(value(verified).await["isValid"], true);
        })
        .await;
}

/// `/verify` with the receipt store unreachable answers what `/settle` does,
/// `503 receipt_store_unavailable` with `Retry-After`, and never simulates: a
/// simulation's verdict on a consumed nonce would invite a new signature for a
/// payment that may have settled. Also for a request the rail cannot
/// normalize, on `/settle` too.
#[tokio::test]
async fn verify_without_the_store_is_no_verdict() {
    let service = Arc::new(Service {
        store: Arc::new(BrokenStore),
        signing_key: None,
    });
    for case in evm_matrix() {
        let network = case.caip2();
        let odd = edited(&case.v1(1), |v| {
            v["paymentRequirements"]["extra"]["note"] = json!(1.5);
        });
        for (h, body) in [
            (headers(), case.v1(1)),
            (HeaderMap::new(), case.v2(1)),
            (HeaderMap::new(), odd.clone()),
        ] {
            TEST_SERVICE
                .scope(service.clone(), async {
                    let answer = verify(&h, &body, async {
                        panic!("simulated without the store on {network}")
                    })
                    .await;
                    assert_eq!(
                        answer.status(),
                        StatusCode::SERVICE_UNAVAILABLE,
                        "{network}"
                    );
                    assert_eq!(answer.headers()[RETRY_AFTER], "2", "{network}");
                    assert_eq!(value(answer).await["error"], "receipt_store_unavailable");
                })
                .await;
        }
        TEST_SERVICE
            .scope(service.clone(), async {
                let refused = settle(
                    &MockFacilitator { invalid: false },
                    &HeaderMap::new(),
                    &odd,
                    async { panic!("sent without the store on {network}") },
                )
                .await;
                assert_eq!(
                    refused.status(),
                    StatusCode::SERVICE_UNAVAILABLE,
                    "{network}"
                );
            })
            .await;
    }
}

/// The same token address on two networks (AUSD), the same payer and the same
/// nonce: one authorization per network, so neither admission answers for, or
/// blocks, the other.
#[test]
fn refutador_x_the_same_token_address_on_two_networks_is_two_authorizations() {
    let networks: Vec<Network> = evm_matrix()
        .into_iter()
        .filter(|case| case.asset().eq_ignore_ascii_case(AUSD))
        .map(|case| case.network)
        .collect();
    assert!(networks.len() >= 2, "AUSD on fewer than two networks");
    let ids: std::collections::HashSet<String> = networks
        .iter()
        .map(|network| {
            let body = body_on(&network.to_string(), AUSD, 1);
            authorization(&parse_request(&HeaderMap::new(), &body).unwrap()).unwrap()
        })
        .collect();
    assert_eq!(ids.len(), networks.len());
}

/// The same nonce from the same payer in two tokens of one network (Base USDC
/// and EURC): two authorizations. The casing of the token or of the nonce
/// never makes two of one.
#[test]
fn refutador_x_the_same_nonce_on_two_tokens_is_two_authorizations() {
    let id =
        |body: &Bytes| authorization(&parse_request(&HeaderMap::new(), body).unwrap()).unwrap();
    let usdc = id(&body_on("base", BASE_USDC, 0xab));
    assert_ne!(usdc, id(&body_on("base", BASE_EURC, 0xab)));
    assert_eq!(usdc, id(&body_on("base", &BASE_USDC.to_lowercase(), 0xab)));
    let upper = edited(&body_on("base", BASE_USDC, 0xab), |v| {
        let nonce = &mut v["paymentPayload"]["payload"]["authorization"]["nonce"];
        *nonce = json!(format!("0x{}", hex::encode_upper([0xab; 32])));
    });
    assert_eq!(usdc, id(&upper));
}

/// An authorization valid for longer than the rows' retention: every row its
/// admission writes outlives it, because the record carries the `validBefore`
/// of the signed payload, on every network and token of the matrix.
#[test]
fn refutador_x_a_long_lived_authorization_outlives_its_rows_never() {
    let valid_before = now() + 3 * store::RECEIPT_RETENTION_SECS;
    for case in evm_matrix() {
        let body = edited(&case.v1(1), |v| {
            v["paymentPayload"]["payload"]["authorization"]["validBefore"] =
                json!(valid_before.to_string());
        });
        let record = initial(
            &parse_request(&HeaderMap::new(), &body).unwrap(),
            None,
            "settle",
        )
        .unwrap();
        assert_eq!(
            record.authorization_expires_at,
            valid_before,
            "{}",
            case.caip2()
        );
        assert!(
            store::expires_at(&record, now()) > valid_before,
            "{}",
            case.caip2()
        );
    }
}

/// `Never` turns on the second the latest block is stamped at `validBefore`,
/// not a second before, and the token is read at that latest block, not at the
/// reverted one: someone may execute the published authorization in between.
#[tokio::test]
async fn the_latest_block_and_its_stamp_decide_to_the_second() {
    use crate::chain::evm::MetaEvmProvider;
    use crate::payment_operator::test_rpc::{self, CallAnswer, MockNode, Providers};
    use alloy::sol_types::SolCall;
    // The stamp of every block the mock node serves; its latest is 0x100.
    const CHAIN_NOW: u64 = 0x68c0_0000;
    let node = MockNode::start(Network::Base).await;
    let providers = Providers::one(
        Network::Base,
        test_rpc::provider(Network::Base, &node, false).await,
    );
    let token: alloy::primitives::Address = BASE_USDC.parse().unwrap();
    let selector = crate::chain::evm::USDC::authorizationStateCall::SELECTOR;
    node.on_call(token, selector, CallAnswer::Return(vec![0u8; 32]));
    let provider = test_rpc::evm(&providers, Network::Base).inner();
    let mut record = fixture_record_on("base", BASE_USDC);
    for (valid_before, expected) in [(CHAIN_NOW, Spent::Never), (CHAIN_NOW + 1, Spent::Unknown)] {
        record.authorization_expires_at = valid_before;
        let spent = authorization_spent(provider, &record, Some(0x100)).await;
        assert_eq!(spent, expected, "{valid_before}");
    }
    record.authorization_expires_at = CHAIN_NOW;
    node.clear_log();
    let spent = authorization_spent(provider, &record, Some(0x80)).await;
    assert_eq!(spent, Spent::Never);
    let blocks: Vec<Value> = node
        .call_log()
        .into_iter()
        .map(|(_, _, block)| block)
        .collect();
    assert_eq!(blocks, vec![json!("0x100")], "read at the reverted block");
}

/// What reconciliation makes of a reverted transaction.
#[derive(Debug, PartialEq)]
enum AfterRevert {
    /// `rejected`, `settlement_failed_on_chain`.
    Refused,
    /// `unknown`, `authorization_used_elsewhere`, nothing left to resend.
    UsedElsewhere,
    /// As it was.
    Unchanged,
}

/// A reverted transaction is no refusal while the authorization behind it may
/// have moved the funds, or still can. Read at the chain's latest block: used
/// there, it was executed by another transaction or cancelled, and the
/// receipt says so without refusing; unused but stamped before `validBefore`
/// (by the chain's clock, whatever this one says), it can still execute; and
/// unread, or with no key kept, is no verdict. Only an unused authorization at
/// a block stamped past `validBefore` is `rejected`. The read names the signed
/// authorization, at that block.
#[tokio::test]
async fn a_revert_is_refused_only_once_the_authorization_can_never_move_the_funds() {
    use crate::payment_operator::test_rpc::{self, CallAnswer, MockNode, Providers};
    use alloy::sol_types::SolCall;
    let node = MockNode::start(Network::Base).await;
    node.revert_receipts(true);
    let providers = Providers::one(
        Network::Base,
        test_rpc::provider(Network::Base, &node, false).await,
    );
    let token: alloy::primitives::Address = BASE_USDC.parse().unwrap();
    let selector = crate::chain::evm::USDC::authorizationStateCall::SELECTOR;
    let state = |used: bool| {
        let mut word = vec![0u8; 32];
        word[31] = used.into();
        Some(CallAnswer::Return(word))
    };
    // The stamp of every block the mock node serves (`test_rpc::block_json`),
    // long before this clock: only the chain's says whether it has passed.
    const CHAIN_NOW: u64 = 0x68c0_0000;
    assert!(now() > CHAIN_NOW + 600);
    let (passed, ahead) = (CHAIN_NOW - 120, CHAIN_NOW + 600);
    use AfterRevert::*;
    // (case, what the token answers, validBefore, the record keeps the key, outcome)
    let cases = [
        ("used on chain", state(true), passed, true, UsedElsewhere),
        (
            "used while still valid",
            state(true),
            ahead,
            true,
            UsedElsewhere,
        ),
        ("unreadable", None, passed, true, Unchanged),
        (
            "unused, still valid on chain",
            state(false),
            ahead,
            true,
            Unchanged,
        ),
        (
            "unused, no key kept",
            state(false),
            passed,
            false,
            Unchanged,
        ),
        (
            "unused, past validBefore",
            state(false),
            passed,
            true,
            Refused,
        ),
    ];
    for (case, answer, valid_before, kept, outcome) in cases {
        match answer {
            Some(answer) => {
                node.fail_reads(false);
                node.on_call(token, selector, answer);
            }
            None => node.fail_reads(true),
        }
        let service = service_fixture();
        let mut record = fixture_record_on("base", BASE_USDC);
        record.prepared = Some(
            json!({"transactionHash": prepared_hash(), "signedTransaction": STANDARD.encode([1, 2, 3])}),
        );
        record.receipt.settlement = Some(
            json!({"id": prepared_hash(), "idType": "evm-transaction-hash", "paymentId": null}),
        );
        record.receipt.status = "pending".into();
        record.receipt.diagnostic_code = Some("transaction_prepared".into());
        record.authorization_expires_at = valid_before;
        if !kept {
            record.evm_authorization = None;
        }
        let before = record.clone();
        assert!(service
            .store
            .reserve(&record, &[], "reserve")
            .await
            .unwrap());
        reconcile(&service, &providers, &mut record).await;
        let stored = service
            .store
            .get(&format!("receipt:v1:{}", record.receipt.receipt_id))
            .await
            .unwrap()
            .unwrap();
        for seen in [&record, &stored] {
            let receipt = &seen.receipt;
            let signed = seen.prepared.as_ref().unwrap().get("signedTransaction");
            match outcome {
                Refused => {
                    assert_eq!(receipt.status, "rejected", "{case}");
                    assert_eq!(
                        receipt.refusal_reason.as_deref(),
                        Some("settlement_failed_on_chain")
                    );
                }
                UsedElsewhere => {
                    assert_eq!(receipt.status, "unknown", "{case}");
                    assert_eq!(receipt.refusal_reason, None, "{case}");
                    assert_eq!(
                        receipt.diagnostic_code.as_deref(),
                        Some(AUTHORIZATION_USED_ELSEWHERE),
                        "{case}"
                    );
                    assert_eq!(receipt.retry, json!({"action":"none"}), "{case}");
                    assert!(signed.is_none(), "{case}: dead bytes kept for a resend");
                    // What a bound resend replays says the same.
                    assert_eq!(seen.http_status, 502, "{case}");
                    assert_eq!(seen.response["error"], AUTHORIZATION_USED_ELSEWHERE);
                    assert_eq!(seen.response["retryable"], false, "{case}");
                    assert_ne!(seen.response["success"], true, "{case}");
                }
                Unchanged => {
                    assert_eq!(receipt.status, "pending", "{case}");
                    assert_eq!(receipt.revision, before.receipt.revision, "{case}");
                    assert!(signed.is_some(), "{case}");
                }
            }
        }
    }
    // Every read named the signed authorization, at the block it judged by.
    let signed = crate::chain::evm::USDC::authorizationStateCall {
        authorizer: "0x1111111111111111111111111111111111111111"
            .parse()
            .unwrap(),
        nonce: alloy::primitives::B256::repeat_byte(1),
    }
    .abi_encode();
    let reads: Vec<_> = node
        .call_log()
        .into_iter()
        .filter(|(to, input, _)| *to == token && input.starts_with(&selector))
        .collect();
    assert!(!reads.is_empty());
    for (_, input, block) in reads {
        assert_eq!(input, signed);
        assert_eq!(block, json!("0x100"));
    }
    // A node whose latest block is behind the reverted transaction's (0x100),
    // or a revert that names no block, gives no verdict.
    use crate::chain::evm::MetaEvmProvider;
    node.fail_reads(false);
    node.on_call(token, selector, state(false).unwrap());
    let provider = test_rpc::evm(&providers, Network::Base).inner();
    let mut record = fixture_record_on("base", BASE_USDC);
    record.authorization_expires_at = passed;
    for reverted_in in [Some(0x101), None] {
        let spent = authorization_spent(provider, &record, reverted_in).await;
        assert_eq!(spent, Spent::Unknown, "{reverted_in:?}");
    }
    let spent = authorization_spent(provider, &record, Some(0x100)).await;
    assert_eq!(spent, Spent::Never);
    // A record written before the key was kept still reads.
    let mut old = serde_json::to_value(fixture_record_on("base", BASE_USDC)).unwrap();
    old.as_object_mut().unwrap().remove("evm_authorization");
    let old: Record = serde_json::from_value(old).unwrap();
    assert!(old.evm_authorization.is_none());
}

/// The mock facilitator's verdicts over the providers of a mock node.
struct OnChain(crate::payment_operator::test_rpc::Providers);

impl HasProviderMap for OnChain {
    type Map = crate::payment_operator::test_rpc::Providers;
    fn provider_map(&self) -> &Self::Map {
        &self.0
    }
}

impl Facilitator for OnChain {
    type Error = StatusCode;
    async fn verify(
        &self,
        request: &VerifyRequest,
    ) -> std::result::Result<VerifyResponse, Self::Error> {
        MockFacilitator { invalid: false }.verify(request).await
    }
    async fn settle(&self, _: &SettleRequest) -> std::result::Result<SettleResponse, Self::Error> {
        panic!("use the guarded closure")
    }
    async fn supported(&self) -> std::result::Result<SupportedPaymentKindsResponse, Self::Error> {
        unreachable!()
    }
}

/// A payment whose answer was lost after its bytes were stored, and that the
/// chain then confirms: the resend with its Idempotency-Key reconciles it and
/// files it in the 24-hour cache, as a settle that confirmed at once does.
#[tokio::test]
async fn a_payment_confirmed_on_a_resend_is_filed_under_its_key() {
    let node = crate::payment_operator::test_rpc::MockNode::start(Network::Base).await;
    let chain = OnChain(crate::payment_operator::test_rpc::Providers::one(
        Network::Base,
        crate::payment_operator::test_rpc::provider(Network::Base, &node, false).await,
    ));
    let body = body_on("base", BASE_USDC, 6);
    let cache = Arc::new(LegacyCache::default());
    TEST_SERVICE
        .scope(
            service_fixture(),
            TEST_LEGACY.scope(cache.clone(), async {
                let lost = settle(&chain, &keyed("order-7"), &body, async {
                    prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                    sending();
                    (
                        StatusCode::GATEWAY_TIMEOUT,
                        Json(json!({"error":"upstream_timeout"})),
                    )
                        .into_response()
                })
                .await;
                assert_eq!(value(lost).await["receipt"]["status"], "unknown");
                assert!(
                    cache.0.lock().unwrap().is_empty(),
                    "filed before it settled"
                );
                let again = settle(&chain, &keyed("order-7"), &body, async {
                    panic!("a stored transaction was sent again")
                })
                .await;
                assert_eq!(again.status(), StatusCode::OK);
                assert_eq!(value(again).await["receipt"]["status"], "confirmed");
                let row = cache.0.lock().unwrap().get("order-7").cloned();
                let row = row.expect("not filed once it settled");
                assert_eq!(
                    row.request_hash,
                    crate::idempotency_store::hash_request_body(&body)
                );
                let filed: SettleResponse = serde_json::from_str(&row.response_json).unwrap();
                assert!(filed.success);
            }),
        )
        .await;
}

/// A purchase capability binds a resend whatever Idempotency-Key it carries,
/// so a resend files nothing under a key that did not admit the payment: not
/// over another payment's row, not under a key nobody used. A key that did
/// admit it is not filed over a row another payment wrote meanwhile either.
#[tokio::test]
async fn a_resend_files_only_a_key_that_admitted_its_payment() {
    let row = |key: &str, hash: &str| IdempotencyRecord {
        idempotency_key: key.into(),
        request_hash: hash.into(),
        response_json: "{}".into(),
        expires_at: now() + 3600,
    };
    let cache = Arc::new(LegacyCache::default());
    cache
        .0
        .lock()
        .unwrap()
        .insert("another-order".into(), row("another-order", "another-body"));
    let body = body_on("base", BASE_USDC, 9);
    TEST_SERVICE
        .scope(
            service_fixture(),
            TEST_LEGACY.scope(cache.clone(), async {
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &body,
                    async { settled_on(Network::Base) },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK);
                for key in ["another-order", "nobodys-order"] {
                    let mut h = headers();
                    h.insert("idempotency-key", HeaderValue::from_static(key));
                    let replay = settle_again(&h, &body).await;
                    assert_eq!(replay.status(), StatusCode::OK, "{key}");
                }
                // Another purchase, admitted under a key whose row another
                // payment writes while this one settles.
                let mut h = purchase("cd");
                h.insert("idempotency-key", HeaderValue::from_static("raced-order"));
                let paid = settle(
                    &MockFacilitator { invalid: false },
                    &h,
                    &body_on("base", BASE_USDC, 10),
                    async {
                        cache
                            .0
                            .lock()
                            .unwrap()
                            .insert("raced-order".into(), row("raced-order", "raced-body"));
                        settled_on(Network::Base)
                    },
                )
                .await;
                assert_eq!(paid.status(), StatusCode::OK);
            }),
        )
        .await;
    let rows = cache.0.lock().unwrap().clone();
    assert_eq!(rows["another-order"].request_hash, "another-body");
    assert!(!rows.contains_key("nobodys-order"));
    assert_eq!(rows["raced-order"].request_hash, "raced-body");
}

/// A facilitator whose verdict names the authorization's signer as payer.
struct SignerIsPayer;

impl ProviderMap for SignerIsPayer {
    type Value = NetworkProvider;
    fn by_network<N: std::borrow::Borrow<Network>>(&self, _: N) -> Option<&Self::Value> {
        None
    }
    fn values(&self) -> impl Iterator<Item = &Self::Value> + Send {
        std::iter::empty()
    }
}

impl HasProviderMap for SignerIsPayer {
    type Map = Self;
    fn provider_map(&self) -> &Self {
        self
    }
}

impl Facilitator for SignerIsPayer {
    type Error = StatusCode;
    async fn verify(
        &self,
        request: &VerifyRequest,
    ) -> std::result::Result<VerifyResponse, Self::Error> {
        let ExactPaymentPayload::Evm(evm) = &request.payment_payload.payload else {
            unreachable!("EVM fixtures only")
        };
        Ok(VerifyResponse::valid(MixedAddress::Evm(
            evm.authorization.from,
        )))
    }
    async fn settle(&self, _: &SettleRequest) -> std::result::Result<SettleResponse, Self::Error> {
        panic!("use the guarded closure")
    }
    async fn supported(&self) -> std::result::Result<SupportedPaymentKindsResponse, Self::Error> {
        unreachable!()
    }
}

/// An Idempotency-Key is the payer's own: one payer's payment in flight under
/// a key does not refuse another payer's signature under the same key, while
/// the first payer's next signature under it is refused.
#[tokio::test]
async fn a_key_in_flight_for_one_payer_never_blocks_another() {
    let theirs = edited(&body_on("ethereum", AUSD, 2), |v| {
        v["paymentPayload"]["payload"]["authorization"]["from"] =
            json!("0x4444444444444444444444444444444444444444");
    });
    let sends = AtomicUsize::new(0);
    TEST_SERVICE
        .scope(service_fixture(), async {
            let lost = settle(
                &SignerIsPayer,
                &keyed("order-42"),
                &body_on("base", BASE_USDC, 1),
                async {
                    prepared_evm(prepared_hash(), vec![1, 2, 3]).await.unwrap();
                    sending();
                    (
                        StatusCode::GATEWAY_TIMEOUT,
                        Json(json!({"error":"upstream_timeout"})),
                    )
                        .into_response()
                },
            )
            .await;
            assert_eq!(value(lost).await["retryable"], false);
            let other = settle(&SignerIsPayer, &keyed("order-42"), &theirs, async {
                sends.fetch_add(1, Ordering::SeqCst);
                settled_on(Network::Ethereum)
            })
            .await;
            assert_eq!(other.status(), StatusCode::OK);
            let mine = settle(
                &SignerIsPayer,
                &keyed("order-42"),
                &body_on("ethereum", AUSD, 3),
                async { panic!("a second signature under the payer's key was sent") },
            )
            .await;
            assert_eq!(mine.status(), StatusCode::CONFLICT);
        })
        .await;
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

/// What reconciliation reads `authorizationState` with is the signed
/// authorization: its signer and its nonce, on every network and token.
#[test]
fn the_authorization_kept_for_reconciliation_is_the_signed_one() {
    for case in evm_matrix() {
        let body = edited(&case.v1(0x5a), |v| {
            v["paymentPayload"]["payload"]["authorization"]["from"] =
                json!("0x4444444444444444444444444444444444444444");
        });
        let record = initial(
            &parse_request(&HeaderMap::new(), &body).unwrap(),
            None,
            "settle",
        )
        .unwrap();
        assert_eq!(
            record.evm_authorization,
            Some(EvmAuthorization {
                from: "0x4444444444444444444444444444444444444444"
                    .parse()
                    .unwrap(),
                nonce: alloy::primitives::B256::repeat_byte(0x5a),
            }),
            "{}",
            case.caip2()
        );
    }
}

/// A write held back in the test's hand, as one whose answer was lost and that
/// lands later.
enum HeldWrite {
    Reserve(Record, Vec<String>),
    Readmit(Record, u64, Vec<String>),
}

/// A store whose next reservation or readmission fails without writing, and
/// lands only when the test lands it (`land`).
#[derive(Default)]
struct LateWrite {
    inner: store::MemoryStore,
    hold_next: std::sync::Mutex<bool>,
    held: std::sync::Mutex<Option<HeldWrite>>,
}

impl LateWrite {
    fn hold_next(&self) {
        *self.hold_next.lock().unwrap() = true;
    }
    fn holds(&self, write: HeldWrite) -> bool {
        let hold = std::mem::take(&mut *self.hold_next.lock().unwrap());
        if hold {
            *self.held.lock().unwrap() = Some(write);
        }
        hold
    }
    async fn land(&self) -> Result<bool> {
        let held = self.held.lock().unwrap().take().expect("a held write");
        use store::Store as _;
        match held {
            HeldWrite::Reserve(record, aliases) => {
                self.inner.reserve(&record, &aliases, "late").await
            }
            HeldWrite::Readmit(record, previous, aliases) => {
                self.inner
                    .readmit(&record, previous, &aliases, "late")
                    .await
            }
        }
    }
}

#[async_trait::async_trait]
impl store::Store for LateWrite {
    async fn get(&self, key: &str) -> Result<Option<Record>> {
        self.inner.get(key).await
    }
    async fn reserve(&self, record: &Record, aliases: &[String], token: &str) -> Result<bool> {
        if self.holds(HeldWrite::Reserve(record.clone(), aliases.to_vec())) {
            return Err("receipt_store_timeout".into());
        }
        self.inner.reserve(record, aliases, token).await
    }
    async fn save(&self, record: &Record, previous_revision: u64) -> Result<bool> {
        self.inner.save(record, previous_revision).await
    }
    async fn release(&self, record: &Record, held: &[u64]) -> Result<bool> {
        self.inner.release(record, held).await
    }
    async fn readmit(
        &self,
        record: &Record,
        previous: u64,
        aliases: &[String],
        token: &str,
    ) -> Result<bool> {
        if self.holds(HeldWrite::Readmit(
            record.clone(),
            previous,
            aliases.to_vec(),
        )) {
            return Err("receipt_store_timeout".into());
        }
        self.inner.readmit(record, previous, aliases, token).await
    }
    async fn records(&self) -> Result<Vec<Record>> {
        self.inner.records().await
    }
}

/// A reservation, and then a readmission, whose write was not confirmed and
/// lands after the request gave up on it: the request closes the admission
/// first, so the late write finds it taken and writes nothing. No admission is
/// left that nobody runs, and the same request, resent, settles once. Before,
/// the late write stood: every resend got `202` and a new signature for the
/// purchase `409`, until the operator command released it.
#[tokio::test]
async fn a_write_that_lands_after_its_release_strands_nothing() {
    let store = Arc::new(LateWrite::default());
    let service = Arc::new(Service {
        store: store.clone(),
        signing_key: Some(SigningKey::from_bytes(&[7; 32])),
    });
    let body = body_on("base", BASE_USDC, 5);
    let sends = AtomicUsize::new(0);
    TEST_SERVICE
        .scope(service, async {
            store.hold_next();
            let lost = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { panic!("ran an unconfirmed reservation") },
            )
            .await;
            assert_resend_safely(&lost);
            assert_eq!(store.land().await, Ok(false), "the late reservation stood");

            // Admitted again; this time the provider sends nothing and the
            // admission is released, then its readmission is lost on the way.
            let released = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { writer_lease_lost() },
            )
            .await;
            assert_resend_safely(&released);
            store.hold_next();
            let lost = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async { panic!("ran an unconfirmed readmission") },
            )
            .await;
            assert_resend_safely(&lost);
            assert_eq!(store.land().await, Ok(false), "the late readmission stood");

            let paid = settle(
                &MockFacilitator { invalid: false },
                &headers(),
                &body,
                async {
                    sends.fetch_add(1, Ordering::SeqCst);
                    settled_on(Network::Base)
                },
            )
            .await;
            assert_eq!(paid.status(), StatusCode::OK);
            assert_eq!(value(paid).await["receipt"]["status"], "confirmed");
        })
        .await;
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

/// The store takes the admission and then refuses everything after it: the
/// prepared bytes, so nothing is sent, and the release that would say so. The
/// answer is still the one the guide gives for a failure before the send,
/// `503` with `Retry-After` and `safeToRetry`, never the provider's `400`, on
/// every network and token of the matrix. The receipt is the stored one.
#[tokio::test]
async fn a_preparation_the_store_refused_is_answered_safe_to_resend() {
    for case in evm_matrix() {
        let network = case.caip2();
        let service = Arc::new(Service {
            store: Arc::new(UpdateOutage(store::MemoryStore::default())),
            signing_key: Some(SigningKey::from_bytes(&[7; 32])),
        });
        TEST_SERVICE
            .scope(service, async {
                let refused = settle(
                    &MockFacilitator { invalid: false },
                    &headers(),
                    &case.v1(1),
                    async {
                        // As `send_transaction_from` ends when the bytes cannot be stored.
                        let stored = prepared_evm(prepared_hash(), vec![1, 2, 3]).await;
                        crate::chain::FacilitatorLocalError::ContractCall(stored.unwrap_err())
                            .into_response()
                    },
                )
                .await;
                assert_eq!(
                    refused.status(),
                    StatusCode::SERVICE_UNAVAILABLE,
                    "{network}"
                );
                assert_eq!(refused.headers()[RETRY_AFTER], "2", "{network}");
                let refused = value(refused).await;
                assert_eq!(refused["error"], "receipt_store_unavailable", "{network}");
                assert_eq!(refused["safeToRetry"], true, "{network}");
                assert_eq!(refused["retryable"], true, "{network}");
                assert_eq!(refused["receipt"]["status"], "unknown", "{network}");
                assert_eq!(refused["receipt"]["revision"], 1, "{network}");
                assert!(refused["receipt"]["settlement"].is_null(), "{network}");
            })
            .await;
    }
}

/// The upstream v2 body (`paymentRequirements` next to the buyer's
/// `paymentPayload.accepted`) is admitted on the seller's terms, and not at
/// all when the buyer's copy names another payee or amount: a receipt never
/// attests terms the seller did not set.
#[test]
fn the_upstream_v2_body_is_admitted_on_the_seller_terms_only() {
    const SELLER: &str = "0x2222222222222222222222222222222222222222";
    const BUYER: &str = "0x1111111111111111111111111111111111111111";
    let terms = |pay_to: &str, amount: &str| {
        json!({"scheme":"exact","network":"eip155:8453","asset":BASE_USDC,"amount":amount,
            "payTo":pay_to,"maxTimeoutSeconds":60,"extra":{"name":"USD Coin","version":"2"}})
    };
    let body = |seller: Value, accepted: Value| {
        Bytes::from(serde_json::to_vec(&json!({
            "x402Version":2,
            "paymentPayload":{"x402Version":2,"accepted":accepted.clone(),"payload":{
                "signature":format!("0x{}", "11".repeat(65)),"authorization":{
                    "from":BUYER,"to":accepted["payTo"],"value":accepted["amount"],
                    "validAfter":"0","validBefore":"2000000000","nonce":format!("0x{}", "5a".repeat(32))}}},
            "paymentRequirements":seller
        })).unwrap())
    };
    let agreed = parse_request(
        &HeaderMap::new(),
        &body(terms(SELLER, "1000"), terms(SELLER, "1000")),
    )
    .expect("copies that agree are admitted");
    assert_eq!(agreed.payment_requirements.pay_to.to_string(), SELLER);
    assert_eq!(
        agreed.payment_requirements.max_amount_required,
        crate::types::TokenAmount::from(1000u64)
    );
    for accepted in [terms(BUYER, "1000"), terms(SELLER, "1"), terms(BUYER, "1")] {
        let request = parse_request(
            &HeaderMap::new(),
            &body(terms(SELLER, "1000"), accepted.clone()),
        );
        assert!(
            request.is_none(),
            "admitted on the buyer's terms {accepted}: {:?}",
            request.map(|r| r.payment_requirements)
        );
    }
}
