pub mod crypto;
pub mod message;
pub mod transport;

pub use crypto::{
    DeviceIdentity, SessionCipher, derive_sas_code, fingerprint_from_pubkey,
};
pub use message::{
    ClipboardPayload, DeviceCapabilities, DeviceInfo, DeviceKind, DiscoveryBeacon,
    FileOffer, HandoffItem, RemoteFileEntry, WeaveMessage, derive_mesh_tag_hex, detect_otp_code,
};
pub use transport::{EncryptedChannel, HandshakeResult, perform_client_handshake, perform_server_handshake};

pub const PROTOCOL_VERSION: u16 = 1;
pub const DEFAULT_TCP_PORT: u16 = 42421;
pub const DEFAULT_DISCOVERY_PORT: u16 = 42420;
pub const MULTICAST_ADDR_V4: &str = "239.255.77.77";
