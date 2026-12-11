//! The wire shape of an `exact` payment whose asset moves through Permit2
//! (x402 Foundation `specs/schemes/exact/scheme_exact_evm.md`,
//! "AssetTransferMethod: Permit2"): `/verify` and `/settle` read it.
//!
//! # The 400 these start from
//!
//! A token issuer sent a verify-only v2 `exact` body on Polygon for 0.015
//! CAUD in the spec's envelope: `paymentPayload` carrying `resource`,
//! `accepted` and a `payload` of `signature` + `permit2Authorization`, beside
//! the seller's `paymentRequirements` (whose `extra` also names the token and
//! its decimals). `/verify` answered `400 invalid_request_body: data did not
//! match any variant of untagged enum VerifyRequestEnvelope`: the `exact` EVM
//! payload knew EIP-3009's `authorization` only. These tests read that shape,
//! and the two other v2 envelopes of the same payment, with an invented
//! signature, so they assert nothing about the chain.

use serde_json::{json, Value};
use x402_rs::network::Network;
use x402_rs::types_v2::{SettleRequestEnvelope, VerifyRequestEnvelope};

/// CAUD (Cloud AUD) on Polygon, 8 decimals.
const CAUD: &str = "0xB1EF313E3119e13f827E14D7c90E03180ac828ed";
/// The Foundation's canonical `x402ExactPermit2Proxy`.
const EXACT_PROXY: &str = "0x402085c248EeA27D92E8b30b2C58ed07f9E20001";
const PAY_TO: &str = "0x209693Bc6afc0C5328bA36FaF03C514EF312287C";
const PAYER: &str = "0x857b06519E91e3A54538791bDbb0E22373e36b66";
/// 0.015 CAUD in its 8-decimal units.
const AMOUNT: &str = "1500000";

/// The spec's `payload`: the signature and the fields it signs.
fn permit2_payload() -> Value {
    json!({
        "signature": format!("0x{}", "ab".repeat(65)),
        "permit2Authorization": {
            "permitted": {"token": CAUD, "amount": AMOUNT},
            "from": PAYER,
            "spender": EXACT_PROXY,
            "nonce": "33247007178036348590600198031289925668252061821958005840077069883511451257277",
            "deadline": "1900000000",
            "witness": {"to": PAY_TO, "validAfter": "1740672089"}
        }
    })
}

/// The seller's terms, as the spec's `accepted` spells them.
fn accepted() -> Value {
    json!({
        "scheme": "exact",
        "network": "eip155:137",
        "amount": AMOUNT,
        "asset": CAUD,
        "payTo": PAY_TO,
        "maxTimeoutSeconds": 120,
        "extra": {"assetTransferMethod": "permit2", "name": "Cloud AUD", "decimals": 8}
    })
}

fn resource() -> Value {
    json!({"url": "https://issuer.example/paid", "description": "", "mimeType": "application/json"})
}

/// This facilitator's own v2 shape: `resource` and `accepted` at the top
/// level, once (the lean envelope: `paymentPayload` carries only
/// `x402Version` and `payload`).
fn top_level_body() -> Value {
    json!({
        "x402Version": 2,
        "paymentPayload": {"x402Version": 2, "payload": permit2_payload()},
        "resource": resource(),
        "accepted": accepted()
    })
}

/// The spec's body, the one the issuer sends: `paymentPayload` carrying
/// `resource` and `accepted`, and the seller's `paymentRequirements` beside it.
fn spec_body() -> Value {
    json!({
        "x402Version": 2,
        "paymentPayload": {
            "x402Version": 2,
            "resource": resource(),
            "accepted": accepted(),
            "payload": permit2_payload()
        },
        "paymentRequirements": accepted()
    })
}

/// The spec's `paymentPayload`, with the seller's terms in a top-level
/// `accepted` (and `resource`) in place of `paymentRequirements`.
fn spec_payload_with_top_level_terms() -> Value {
    json!({
        "x402Version": 2,
        "paymentPayload": {
            "x402Version": 2,
            "resource": resource(),
            "accepted": accepted(),
            "payload": permit2_payload()
        },
        "resource": resource(),
        "accepted": accepted()
    })
}

/// **The issuer's body, the spec's envelope, is one `/verify` reads.** It
/// answered `400 invalid_request_body` before the Permit2 payload existed.
#[test]
fn the_issuers_permit2_body_is_a_body_verify_reads() {
    let parsed: Result<VerifyRequestEnvelope, _> = serde_json::from_value(spec_body());
    let envelope = parsed.unwrap_or_else(|e| panic!("400 invalid_request_body: {e}"));
    assert_eq!(envelope.network_v1().unwrap(), Network::Polygon);
    let request = envelope.to_v1().expect("the body converts");
    assert_eq!(
        request.payment_requirements.max_amount_required.to_string(),
        AMOUNT
    );
}

/// The same payment in this facilitator's own v2 shape.
#[test]
fn the_top_level_v2_permit2_body_is_a_body_verify_reads() {
    let parsed: Result<VerifyRequestEnvelope, _> = serde_json::from_value(top_level_body());
    let envelope = parsed.unwrap_or_else(|e| panic!("400 invalid_request_body: {e}"));
    assert_eq!(envelope.network_v1().unwrap(), Network::Polygon);
    envelope.to_v1().expect("the body converts");
}

/// Three envelopes carry a Permit2 payload, each read by its own variant:
/// the spec's request and its `paymentPayload` beside a top-level `accepted`
/// as the spec's, the lean one as the lean one. The lean envelope names the
/// resource only at the top level, so it cannot leave it out.
#[test]
fn each_permit2_envelope_is_read_by_its_own_variant() {
    for (name, body) in [
        ("spec", spec_body()),
        ("top-level accepted", spec_payload_with_top_level_terms()),
    ] {
        let envelope: VerifyRequestEnvelope = serde_json::from_value(body)
            .unwrap_or_else(|e| panic!("{name}: 400 invalid_request_body: {e}"));
        assert!(
            matches!(envelope, VerifyRequestEnvelope::SpecV2(_)),
            "{name}: {envelope:?}"
        );
        assert_eq!(envelope.network_v1().unwrap(), Network::Polygon, "{name}");
        envelope.to_v1().expect("the body converts");
    }
    let lean: VerifyRequestEnvelope = serde_json::from_value(top_level_body())
        .unwrap_or_else(|e| panic!("lean: 400 invalid_request_body: {e}"));
    assert!(
        matches!(lean, VerifyRequestEnvelope::V2Lean(_)),
        "lean: {lean:?}"
    );
    let mut no_resource = top_level_body();
    no_resource.as_object_mut().unwrap().remove("resource");
    assert!(
        serde_json::from_value::<VerifyRequestEnvelope>(no_resource).is_err(),
        "a lean body without its resource was read"
    );
}

/// `/settle` shares the type, so it reads all three envelopes too.
#[test]
fn settle_reads_every_permit2_envelope() {
    for body in [
        spec_body(),
        spec_payload_with_top_level_terms(),
        top_level_body(),
    ] {
        let parsed: Result<SettleRequestEnvelope, _> = serde_json::from_value(body);
        assert!(parsed.is_ok(), "{}", parsed.unwrap_err());
    }
}

/// x402 v1 defines no Permit2 payload: a v1 body carrying one is refused, not
/// read as something else.
#[test]
fn the_v1_envelope_does_not_carry_permit2() {
    let body = json!({
        "x402Version": 1,
        "paymentPayload": {
            "x402Version": 1, "scheme": "exact", "network": "polygon",
            "payload": permit2_payload()
        },
        "paymentRequirements": {
            "scheme": "exact", "network": "polygon", "maxAmountRequired": AMOUNT,
            "resource": "https://issuer.example/paid", "description": "",
            "mimeType": "application/json", "payTo": PAY_TO, "maxTimeoutSeconds": 60,
            "asset": CAUD
        }
    });
    let envelope: VerifyRequestEnvelope = serde_json::from_value(body).expect("the v1 body parses");
    let refusal = envelope
        .to_v1()
        .expect_err("a v1 body carrying a Permit2 payload was accepted");
    let answer = refusal.refusal_body(refusal.to_string());
    assert_eq!(answer["code"], "permit2_requires_x402_v2", "{answer}");
}
