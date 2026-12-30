//! Weave Mesh Passphrase proof.
//!
//! Two devices that share a passphrase prove it to each other *inside* the encrypted session.
//! Nothing derived from the passphrase is ever sent in the clear, and a proof is only valid for
//! the one session, direction and pair of identities it was made for, so it cannot be replayed.

use hmac::{Hmac, Mac};
use sha2::Sha256;

const MESH_KEY_SALT: &[u8] = b"weave-mesh-key-v2";
const MESH_KEY_ITERATIONS: u32 = 600_000;

/// Which side of the TCP session produced a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshRole {
    Initiator,
    Responder,
}

impl MeshRole {
    fn label(self) -> &'static [u8] {
        match self {
            MeshRole::Initiator => b"initiator",
            MeshRole::Responder => b"responder",
        }
    }
}

/// Stretches the passphrase into a 256-bit key. Deliberately slow: derive once, then cache.
pub fn derive_mesh_key(passphrase: &str) -> Option<[u8; 32]> {
    let trimmed = passphrase.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(
        trimmed.as_bytes(),
        MESH_KEY_SALT,
        MESH_KEY_ITERATIONS,
        &mut key,
    );
    Some(key)
}

fn proof_mac(
    key: &[u8; 32],
    prover: MeshRole,
    channel_binding: &[u8; 32],
    initiator_pubkey_b64: &str,
    responder_pubkey_b64: &str,
) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(b"weave-mesh-proof-v2:");
    mac.update(prover.label());
    mac.update(b":");
    mac.update(channel_binding);
    mac.update(initiator_pubkey_b64.as_bytes());
    mac.update(b":");
    mac.update(responder_pubkey_b64.as_bytes());
    mac
}

pub fn mesh_proof(
    key: &[u8; 32],
    prover: MeshRole,
    channel_binding: &[u8; 32],
    initiator_pubkey_b64: &str,
    responder_pubkey_b64: &str,
) -> [u8; 32] {
    proof_mac(key, prover, channel_binding, initiator_pubkey_b64, responder_pubkey_b64)
        .finalize()
        .into_bytes()
        .into()
}

/// Constant-time check of a peer's proof.
pub fn verify_mesh_proof(
    key: &[u8; 32],
    prover: MeshRole,
    channel_binding: &[u8; 32],
    initiator_pubkey_b64: &str,
    responder_pubkey_b64: &str,
    proof: &[u8],
) -> bool {
    proof_mac(key, prover, channel_binding, initiator_pubkey_b64, responder_pubkey_b64)
        .verify_slice(proof)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_is_bound_to_key_role_session_and_identities() {
        let key = [1u8; 32];
        let binding = [2u8; 32];
        let p = mesh_proof(&key, MeshRole::Initiator, &binding, "a", "b");
        let ok = |k, role, b, i, r| verify_mesh_proof(k, role, b, i, r, &p);
        assert!(ok(&key, MeshRole::Initiator, &binding, "a", "b"));
        assert!(!ok(&[9u8; 32], MeshRole::Initiator, &binding, "a", "b"));
        assert!(!ok(&key, MeshRole::Responder, &binding, "a", "b"));
        assert!(!ok(&key, MeshRole::Initiator, &[3u8; 32], "a", "b"));
        assert!(!ok(&key, MeshRole::Initiator, &binding, "x", "b"));
        assert!(!ok(&key, MeshRole::Initiator, &binding, "a", "x"));
    }

    #[test]
    fn blank_passphrase_has_no_key() {
        assert!(derive_mesh_key("   ").is_none());
    }
}
