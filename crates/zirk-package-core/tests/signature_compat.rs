//! Wire compatibility and strictness of detached package signatures.
//!
//! The expected bytes were produced by ed25519-dalek 2.2.0 (curve25519-dalek
//! 4.1.3). Published signatures must stay valid and signing must stay
//! byte-for-byte deterministic across dependency upgrades.

use base64::Engine as _;
use zirk_package_core::{SignatureEnvelope, ed25519_public_key};

const PRIVATE_KEY: [u8; 32] = [7; 32];
const PUBLIC_KEY: &str = "6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=";
const SIGNATURE: &str =
    "4Nqm+5m8Pk8jtEiqmbBPf0Ho+dCxX52sUxckZkahvOWVzgoESxjzDSCxJaGMoxJhQiGLaGJLTDf5JwutP95gDQ==";

/// Order of the Ed25519 base point, little endian.
const GROUP_ORDER: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

fn decode(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

fn envelope(signature: &[u8]) -> SignatureEnvelope {
    SignatureEnvelope {
        schema_version: 1,
        registry_identity: "https://packages.example.test/zirk".into(),
        package: "acme.models".into(),
        version: "1.2.3".into(),
        artifact_digest: format!("sha256:{}", "a".repeat(64)),
        signing_key_id: "release-2026".into(),
        signature: base64::engine::general_purpose::STANDARD.encode(signature),
    }
}

#[test]
fn signing_and_key_derivation_keep_the_published_bytes() {
    assert_eq!(
        ed25519_public_key(&PRIVATE_KEY).unwrap().as_slice(),
        decode(PUBLIC_KEY)
    );
    let mut signed = envelope(&[]);
    signed.sign(&PRIVATE_KEY).unwrap();
    assert_eq!(signed.signature, SIGNATURE);
}

#[test]
fn previously_published_signature_still_verifies() {
    envelope(&decode(SIGNATURE))
        .verify(&decode(PUBLIC_KEY))
        .unwrap();
}

#[test]
fn non_canonical_scalar_is_rejected() {
    let mut signature = decode(SIGNATURE);
    let mut carry = 0u16;
    for (byte, order) in signature[32..].iter_mut().zip(GROUP_ORDER) {
        let sum = u16::from(*byte) + u16::from(order) + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }
    assert!(envelope(&signature).verify(&decode(PUBLIC_KEY)).is_err());
}

#[test]
fn small_order_public_key_and_commitment_are_rejected() {
    // The identity point as public key and as `R`, with a zero scalar: the
    // cofactorless equation holds for every message, so only strict
    // verification refuses it.
    let mut identity = [0u8; 32];
    identity[0] = 1;
    let mut signature = [0u8; 64];
    signature[..32].copy_from_slice(&identity);
    assert!(envelope(&signature).verify(&identity).is_err());
}
