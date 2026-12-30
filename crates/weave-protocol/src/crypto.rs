use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Persistent cryptographic identity for a Weave node (Linux laptop, desktop, or phone).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub device_name: String,
    /// Base64-encoded 32-byte Ed25519 secret seed
    pub signing_key_b64: String,
    /// Base64-encoded 32-byte Ed25519 public verifying key
    pub verifying_key_b64: String,
}

impl DeviceIdentity {
    pub fn generate(device_name: impl Into<String>) -> Self {
        let mut csprng = OsRng;
        let signing = SigningKey::generate(&mut csprng);
        let verifying = signing.verifying_key();
        Self {
            device_id: Uuid::new_v4().to_string(),
            device_name: device_name.into(),
            signing_key_b64: B64.encode(signing.to_bytes()),
            verifying_key_b64: B64.encode(verifying.to_bytes()),
        }
    }

    pub fn signing_key(&self) -> Result<SigningKey> {
        let raw = B64
            .decode(&self.signing_key_b64)
            .context("invalid base64 signing key")?;
        let arr: [u8; 32] = raw
            .try_into()
            .map_err(|_| anyhow!("signing key must be 32 bytes"))?;
        Ok(SigningKey::from_bytes(&arr))
    }

    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        parse_verifying_key(&self.verifying_key_b64)
    }

    pub fn sign(&self, payload: &[u8]) -> Result<String> {
        let sk = self.signing_key()?;
        let sig = sk.sign(payload);
        Ok(B64.encode(sig.to_bytes()))
    }

    pub fn fingerprint(&self) -> String {
        fingerprint_from_pubkey(&self.verifying_key_b64)
    }
}

pub fn parse_verifying_key(pubkey_b64: &str) -> Result<VerifyingKey> {
    let raw = B64
        .decode(pubkey_b64)
        .context("invalid base64 verifying key")?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| anyhow!("verifying key must be 32 bytes"))?;
    VerifyingKey::from_bytes(&arr).context("invalid Ed25519 verifying key")
}

pub fn verify_signature(pubkey_b64: &str, payload: &[u8], sig_b64: &str) -> Result<()> {
    let vk = parse_verifying_key(pubkey_b64)?;
    let sig_raw = B64
        .decode(sig_b64)
        .context("invalid base64 signature")?;
    let sig_arr: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| anyhow!("signature must be 64 bytes"))?;
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify(payload, &sig)
        .context("Ed25519 signature verification failed")
}

/// Short human-readable SHA-256 fingerprint of a device public key.
pub fn fingerprint_from_pubkey(pubkey_b64: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(pubkey_b64.as_bytes());
    let digest = hasher.finalize();
    digest[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Derives a deterministic 6-digit Short Authentication String (SAS) for visual pairing verification.
/// Both peers sort their public keys lexicographically and combine with the ephemeral shared secret,
/// guaranteeing MITM resistance and identical codes on both screens (e.g. `482 • 917`).
pub fn derive_sas_code(pubkey_a: &str, pubkey_b: &str, shared_secret: &[u8; 32]) -> String {
    let (first, second) = if pubkey_a <= pubkey_b {
        (pubkey_a, pubkey_b)
    } else {
        (pubkey_b, pubkey_a)
    };
    let mut hasher = Sha256::new();
    hasher.update(b"weave-sas-v1:");
    hasher.update(first.as_bytes());
    hasher.update(b":");
    hasher.update(second.as_bytes());
    hasher.update(shared_secret);
    let digest = hasher.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03} {:03}", num / 1000, num % 1000)
}

/// One direction of a session: a ChaCha20-Poly1305 key with a monotonically increasing 96-bit
/// nonce, which prevents replay and nonce reuse.
struct DirectionalCipher {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

impl DirectionalCipher {
    fn new(key: &[u8; 32]) -> Self {
        Self { cipher: ChaCha20Poly1305::new(key.into()), counter: 0 }
    }

    fn next_nonce(&mut self) -> Result<Nonce> {
        let nonce = counter_to_nonce(self.counter);
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| anyhow!("nonce overflow"))?;
        Ok(nonce)
    }
}

/// Sending half of a [`SessionCipher`].
pub struct SealingCipher(DirectionalCipher);

impl SealingCipher {
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.0.next_nonce()?;
        self.0
            .cipher
            .encrypt(&nonce, plaintext)
            .map_err(|_| anyhow!("AEAD encryption failed"))
    }
}

/// Receiving half of a [`SessionCipher`].
pub struct OpeningCipher(DirectionalCipher);

impl OpeningCipher {
    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.0.next_nonce()?;
        self.0
            .cipher
            .decrypt(&nonce, ciphertext)
            .map_err(|_| anyhow!("AEAD decryption failed"))
    }
}

/// Bidirectional ChaCha20-Poly1305 session cipher with directional HKDF subkeys.
pub struct SessionCipher {
    tx: SealingCipher,
    rx: OpeningCipher,
}

impl SessionCipher {
    pub fn from_shared_secret(shared_secret: &[u8; 32], is_initiator: bool) -> Result<Self> {
        Self::derive(
            shared_secret,
            b"weave-session-salt-v1",
            b"weave-c2s-key",
            b"weave-s2c-key",
            is_initiator,
        )
    }

    pub(crate) fn derive(
        secret: &[u8],
        salt: &[u8],
        c2s_info: &[u8],
        s2c_info: &[u8],
        is_initiator: bool,
    ) -> Result<Self> {
        let hk = Hkdf::<Sha256>::new(Some(salt), secret);
        let mut c2s = [0u8; 32];
        let mut s2c = [0u8; 32];
        hk.expand(c2s_info, &mut c2s)
            .map_err(|_| anyhow!("HKDF expand failed"))?;
        hk.expand(s2c_info, &mut s2c)
            .map_err(|_| anyhow!("HKDF expand failed"))?;
        let (tx_key, rx_key) = if is_initiator { (c2s, s2c) } else { (s2c, c2s) };
        Ok(Self {
            tx: SealingCipher(DirectionalCipher::new(&tx_key)),
            rx: OpeningCipher(DirectionalCipher::new(&rx_key)),
        })
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.tx.encrypt(plaintext)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        self.rx.decrypt(ciphertext)
    }

    pub fn split(self) -> (SealingCipher, OpeningCipher) {
        (self.tx, self.rx)
    }
}

/// Value unique to one session, known only to its two ends. Used to tie later proofs to it.
pub fn derive_channel_binding(shared_secret: &[u8; 32]) -> Result<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(Some(b"weave-session-salt-v1"), shared_secret);
    let mut out = [0u8; 32];
    hk.expand(b"weave-channel-binding-v2", &mut out)
        .map_err(|_| anyhow!("HKDF expand failed"))?;
    Ok(out)
}

fn counter_to_nonce(counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[4..12].copy_from_slice(&counter.to_be_bytes());
    *Nonce::from_slice(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_sign_and_verify() {
        let id = DeviceIdentity::generate("CachyOS Laptop");
        let sig = id.sign(b"hello weave").unwrap();
        verify_signature(&id.verifying_key_b64, b"hello weave", &sig).unwrap();
        assert!(verify_signature(&id.verifying_key_b64, b"tampered", &sig).is_err());
    }

    #[test]
    fn sas_is_symmetric() {
        let secret = [42u8; 32];
        let a = derive_sas_code("key-alpha", "key-beta", &secret);
        let b = derive_sas_code("key-beta", "key-alpha", &secret);
        assert_eq!(a, b);
        assert_eq!(a.len(), 7);
    }

    #[test]
    fn session_cipher_roundtrip() {
        let secret = [7u8; 32];
        let mut client = SessionCipher::from_shared_secret(&secret, true).unwrap();
        let mut server = SessionCipher::from_shared_secret(&secret, false).unwrap();

        let ct = client.encrypt(b"clipboard payload").unwrap();
        let pt = server.decrypt(&ct).unwrap();
        assert_eq!(pt, b"clipboard payload");

        let reply_ct = server.encrypt(b"ack").unwrap();
        let reply_pt = client.decrypt(&reply_ct).unwrap();
        assert_eq!(reply_pt, b"ack");
    }
}
