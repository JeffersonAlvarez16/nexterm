//! Canonical v1 pairing and authentication transcripts; no JSON is MACed.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use super::wire::{Code, VERSION};

type Hmac256 = Hmac<Sha256>;

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub(super) struct Key(pub [u8; 32]);

pub(super) fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub(super) fn encode(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn decode(text: &str) -> Result<[u8; 32], Code> {
    let mut bytes = [0; 32];
    if text.len() != 43 || URL_SAFE_NO_PAD.decode_slice(text, &mut bytes) != Ok(32) {
        return Err(Code::ProtocolError);
    }
    Ok(bytes)
}

pub(super) struct Transcript {
    pub device: Uuid,
    pub server_nonce: [u8; 32],
    bytes: Vec<u8>,
}

impl Transcript {
    pub fn new(
        desktop: Uuid,
        context: Uuid,
        device: Uuid,
        client: [u8; 32],
        name: Option<&str>,
    ) -> Self {
        let server_nonce = random();
        let mut bytes = Vec::with_capacity(116 + name.map_or(0, |n| 2 + n.len()));
        bytes.extend(VERSION.to_be_bytes());
        bytes.extend(desktop.as_bytes());
        bytes.extend(context.as_bytes());
        bytes.extend(device.as_bytes());
        bytes.extend(client);
        bytes.extend(server_nonce);
        if let Some(name) = name {
            bytes.extend((name.len() as u16).to_be_bytes());
            bytes.extend(name.as_bytes());
        }
        Self {
            device,
            server_nonce,
            bytes,
        }
    }

    pub fn tag(&self, key: &Key, role: &[u8]) -> String {
        encode(mac(&key.0, &[role, &self.bytes]).finalize().into_bytes())
    }

    pub fn verify(&self, key: &Key, role: &[u8], proof: &[u8; 32]) -> Result<(), Code> {
        mac(&key.0, &[role, &self.bytes])
            .verify_slice(proof)
            .map_err(|_| Code::Unauthenticated)
    }

    pub fn comparison_code(&self, seed: &Key) -> String {
        let tag = mac(&seed.0, &[b"nexterm-v1/pair/code\0", &self.bytes])
            .finalize()
            .into_bytes();
        format!(
            "{:06}",
            u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]) % 1_000_000
        )
    }

    pub fn device_key(&self, seed: &Key) -> Key {
        // HKDF-SHA-256: extract with the default (32-zero-byte) salt; expand
        // with the domain + transcript as info. Only one 32-byte block is needed.
        let prk = Zeroizing::new(<[u8; 32]>::from(
            mac(&[0; 32], &[&seed.0]).finalize().into_bytes(),
        ));
        Key(
            mac(prk.as_ref(), &[b"nexterm-v1/pair/key\0", &self.bytes, &[1]])
                .finalize()
                .into_bytes()
                .into(),
        )
    }
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Hmac256 {
    let mut hmac = Hmac256::new_from_slice(key).expect("HMAC accepts all key lengths");
    for part in parts {
        hmac.update(part);
    }
    hmac
}
