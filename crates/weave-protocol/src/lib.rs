pub mod crypto;
pub mod mesh;
pub mod message;
pub mod secure_stream;
pub mod transport;

pub use crypto::{
    DeviceIdentity, SessionCipher, derive_sas_code, fingerprint_from_pubkey,
};
pub use message::{
    ClipboardPayload, DeviceCapabilities, DeviceInfo, DeviceKind, DiscoveryBeacon,
    FileOffer, HandoffItem, RemoteFileEntry, WeaveMessage, detect_otp_code,
};
pub use mesh::{MeshRole, derive_mesh_key, mesh_proof, verify_mesh_proof};
pub use secure_stream::{BlockingSecureStream, SecureStream};
pub use transport::{ChannelReceiver, ChannelSender, EncryptedChannel, HandshakeResult, perform_client_handshake, perform_server_handshake};

/// v2 adds `MeshProof` and the encrypted file server. Peers drop the session on message types they
/// do not know, so only send v2 messages to peers that announce at least this version.
pub const PROTOCOL_VERSION: u16 = 2;
pub const DEFAULT_TCP_PORT: u16 = 42421;
pub const DEFAULT_DISCOVERY_PORT: u16 = 42420;
pub const MULTICAST_ADDR_V4: &str = "239.255.77.77";

/// Known answers shared with Android's `WireVectorsTest.kt`. If one side changes, both must.
#[cfg(test)]
mod wire_vectors {
    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn mesh_proof_vector() {
        let key = crate::derive_mesh_key(" correct horse battery ").unwrap();
        let binding = crate::crypto::derive_channel_binding(&[7; 32]).unwrap();
        let proof = crate::mesh_proof(&key, crate::MeshRole::Initiator, &binding, "keyA", "keyB");
        assert_eq!(hex(&proof), "7777c6367308a87c756a1c4ed8e1cab7c3d8b8b5c0395e99c185d6a42feaba08");
    }

    #[test]
    fn file_stream_vector() {
        for (is_client, expected) in [
            (true, "4f26c6528d349a68e98af90162b375d60fcb093a85"),
            (false, "78ac2cd20be92f069e3c31af3a8f9545272de3db65"),
        ] {
            let mut c = crate::secure_stream::stream_cipher("token", &[1; 32], &[2; 32], is_client).unwrap();
            assert_eq!(hex(&c.encrypt(b"hello").unwrap()), expected);
        }
    }
}
