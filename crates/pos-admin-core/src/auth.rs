//! Sign-in by challenge and response. The tool makes a random challenge, the stick's key signs it,
//! and the signature is checked against a key this shop has paired and not cancelled. Nothing is typed
//! (except a PIN, if the key has one).

use crate::admindb::AdminDb;
use crate::error::{Error, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::{OsRng, RngCore};

const DOMAIN: &[u8] = b"posadmin-signin-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub key_id: i64,
    pub label: String,
}

pub fn new_challenge() -> [u8; 32] {
    let mut c = [0u8; 32];
    OsRng.fill_bytes(&mut c);
    c
}

fn message(challenge: &[u8; 32], public: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(DOMAIN.len() + 64);
    m.extend_from_slice(DOMAIN);
    m.extend_from_slice(challenge);
    m.extend_from_slice(public);
    m
}

pub fn sign(sk: &SigningKey, challenge: &[u8; 32]) -> [u8; 64] {
    let public = sk.verifying_key().to_bytes();
    sk.sign(&message(challenge, &public)).to_bytes()
}

pub fn verify(public: &[u8; 32], challenge: &[u8; 32], signature: &[u8; 64]) -> Result<()> {
    let vk = VerifyingKey::from_bytes(public).map_err(|_| Error::BadSignature)?;
    vk.verify(&message(challenge, public), &Signature::from_bytes(signature))
        .map_err(|_| Error::BadSignature)
}

/// Full sign-in. Logs the result either way. Errors: `NotPaired`, `Revoked`, `BadSignature`.
pub fn sign_in(admin: &AdminDb, sk: &SigningKey) -> Result<SignedIn> {
    let public = sk.verifying_key().to_bytes();
    let public_hex = hex::encode(public);

    let found = admin.find_by_public(&public_hex)?;
    let outcome = match &found {
        None => Err(Error::NotPaired),
        Some(k) if !k.is_active() => Err(Error::Revoked),
        Some(_) => {
            let challenge = new_challenge();
            let signature = sign(sk, &challenge);
            verify(&public, &challenge, &signature)
        }
    };
    match (outcome, found) {
        (Ok(()), Some(k)) => {
            admin.log(Some((k.id, &k.label)), "sign-in", "", true, None)?;
            Ok(SignedIn { key_id: k.id, label: k.label })
        }
        (Err(e), found) => {
            let key = found.as_ref().map(|k| (k.id, k.label.as_str()));
            admin.log(key, "sign-in", &format!("refused: {e}; key {}", &public_hex[..12]), false, None)?;
            Err(e)
        }
        (Ok(()), None) => Err(Error::NotPaired),
    }
}
