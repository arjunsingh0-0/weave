use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use x25519_dalek::{EphemeralSecret, PublicKey as X25519PublicKey};

use crate::crypto::{DeviceIdentity, RxCipher, SessionCipher, TxCipher, derive_sas_code, verify_signature};
use crate::message::{DeviceInfo, WeaveMessage};

/// Maximum encrypted frame payload size (8 MiB) to guard against malformed frames.
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HandshakeHello {
    device: DeviceInfo,
    ephemeral_x25519_b64: String,
    /// Ed25519 signature over `weave-hello-v1:<device_id>:<ephemeral_x25519_b64>`
    signature_b64: String,
}

impl HandshakeHello {
    fn sign_input(device_id: &str, eph_b64: &str) -> Vec<u8> {
        format!("weave-hello-v1:{device_id}:{eph_b64}").into_bytes()
    }
}

pub struct HandshakeResult {
    pub peer: DeviceInfo,
    pub sas_code: String,
    pub channel: EncryptedChannel,
}

/// Framed AEAD-encrypted bidirectional channel over TCP (and later QUIC streams).
pub struct EncryptedChannel {
    stream: TcpStream,
    cipher: SessionCipher,
}

/// Writing half of an [`EncryptedChannel`].
pub struct EncryptedSender {
    stream: OwnedWriteHalf,
    cipher: TxCipher,
}

impl EncryptedSender {
    pub async fn send(&mut self, msg: &WeaveMessage) -> Result<()> {
        let plain = serde_json::to_vec(msg).context("failed to serialize WeaveMessage")?;
        let ct = self.cipher.encrypt(&plain)?;
        write_frame(&mut self.stream, &ct).await
    }
}

/// Reading half of an [`EncryptedChannel`].
pub struct EncryptedReceiver {
    stream: OwnedReadHalf,
    cipher: RxCipher,
}

impl EncryptedReceiver {
    /// NOT cancel-safe: dropping this future mid-frame loses bytes and desynchronises the stream,
    /// so drive it from a dedicated read loop and never as a restarted `select!` branch.
    pub async fn recv(&mut self) -> Result<Option<WeaveMessage>> {
        let Some(ct) = read_frame(&mut self.stream).await? else {
            return Ok(None);
        };
        let plain = self.cipher.decrypt(&ct)?;
        let msg = serde_json::from_slice(&plain).context("failed to deserialize WeaveMessage")?;
        Ok(Some(msg))
    }
}

impl EncryptedChannel {
    /// Splits into halves so a stalled write can never block reads (and vice versa).
    pub fn into_split(self) -> (EncryptedSender, EncryptedReceiver) {
        let (rd, wr) = self.stream.into_split();
        let (tx, rx) = self.cipher.into_split();
        (
            EncryptedSender { stream: wr, cipher: tx },
            EncryptedReceiver { stream: rd, cipher: rx },
        )
    }

    pub fn tcp_stream(&self) -> &TcpStream {
        &self.stream
    }

    pub async fn send(&mut self, msg: &WeaveMessage) -> Result<()> {
        let plain = serde_json::to_vec(msg).context("failed to serialize WeaveMessage")?;
        let ct = self.cipher.encrypt(&plain)?;
        write_frame(&mut self.stream, &ct).await
    }

    pub async fn recv(&mut self) -> Result<Option<WeaveMessage>> {
        let Some(ct) = read_frame(&mut self.stream).await? else {
            return Ok(None);
        };
        let plain = self.cipher.decrypt(&ct)?;
        let msg = serde_json::from_slice(&plain).context("failed to deserialize WeaveMessage")?;
        Ok(Some(msg))
    }

    pub fn peer_addr(&self) -> Result<std::net::SocketAddr> {
        self.stream.peer_addr().context("failed to read peer_addr")
    }
}

pub async fn perform_client_handshake(
    mut stream: TcpStream,
    local_identity: &DeviceIdentity,
    local_info: DeviceInfo,
) -> Result<HandshakeResult> {
    let eph_secret = EphemeralSecret::random_from_rng(OsRng);
    let eph_pub = X25519PublicKey::from(&eph_secret);
    let eph_pub_b64 = B64.encode(eph_pub.as_bytes());
    let sig = local_identity.sign(&HandshakeHello::sign_input(&local_info.device_id, &eph_pub_b64))?;

    let hello = HandshakeHello {
        device: local_info.clone(),
        ephemeral_x25519_b64: eph_pub_b64,
        signature_b64: sig,
    };
    write_frame(&mut stream, &serde_json::to_vec(&hello)?).await?;

    let peer_bytes = read_frame(&mut stream)
        .await?
        .ok_or_else(|| anyhow!("peer closed connection during handshake"))?;
    let peer_hello: HandshakeHello =
        serde_json::from_slice(&peer_bytes).context("invalid server HandshakeHello")?;

    verify_peer_hello(&peer_hello)?;
    let peer_eph = parse_x25519(&peer_hello.ephemeral_x25519_b64)?;
    let shared = eph_secret.diffie_hellman(&peer_eph);
    let shared_bytes = *shared.as_bytes();

    let sas_code = derive_sas_code(
        &local_info.public_key_b64,
        &peer_hello.device.public_key_b64,
        &shared_bytes,
    );
    let cipher = SessionCipher::from_shared_secret(&shared_bytes, true)?;

    Ok(HandshakeResult {
        peer: peer_hello.device,
        sas_code,
        channel: EncryptedChannel { stream, cipher },
    })
}

pub async fn perform_server_handshake(
    mut stream: TcpStream,
    local_identity: &DeviceIdentity,
    local_info: DeviceInfo,
) -> Result<HandshakeResult> {
    let peer_bytes = read_frame(&mut stream)
        .await?
        .ok_or_else(|| anyhow!("client closed connection during handshake"))?;
    let peer_hello: HandshakeHello =
        serde_json::from_slice(&peer_bytes).context("invalid client HandshakeHello")?;

    verify_peer_hello(&peer_hello)?;

    let eph_secret = EphemeralSecret::random_from_rng(OsRng);
    let eph_pub = X25519PublicKey::from(&eph_secret);
    let eph_pub_b64 = B64.encode(eph_pub.as_bytes());
    let sig = local_identity.sign(&HandshakeHello::sign_input(&local_info.device_id, &eph_pub_b64))?;

    let hello = HandshakeHello {
        device: local_info.clone(),
        ephemeral_x25519_b64: eph_pub_b64,
        signature_b64: sig,
    };
    write_frame(&mut stream, &serde_json::to_vec(&hello)?).await?;

    let peer_eph = parse_x25519(&peer_hello.ephemeral_x25519_b64)?;
    let shared = eph_secret.diffie_hellman(&peer_eph);
    let shared_bytes = *shared.as_bytes();

    let sas_code = derive_sas_code(
        &local_info.public_key_b64,
        &peer_hello.device.public_key_b64,
        &shared_bytes,
    );
    let cipher = SessionCipher::from_shared_secret(&shared_bytes, false)?;

    Ok(HandshakeResult {
        peer: peer_hello.device,
        sas_code,
        channel: EncryptedChannel { stream, cipher },
    })
}

fn verify_peer_hello(hello: &HandshakeHello) -> Result<()> {
    let sign_input = HandshakeHello::sign_input(&hello.device.device_id, &hello.ephemeral_x25519_b64);
    verify_signature(&hello.device.public_key_b64, &sign_input, &hello.signature_b64)
}

fn parse_x25519(b64: &str) -> Result<X25519PublicKey> {
    let raw = B64.decode(b64).context("invalid base64 x25519 pubkey")?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| anyhow!("x25519 pubkey must be 32 bytes"))?;
    Ok(X25519PublicKey::from(arr))
}

async fn write_frame<W: AsyncWrite + Unpin>(stream: &mut W, data: &[u8]) -> Result<()> {
    if data.len() > MAX_FRAME_BYTES {
        return Err(anyhow!("frame exceeds MAX_FRAME_BYTES"));
    }
    let len = (data.len() as u32).to_be_bytes();
    stream.write_all(&len).await.context("write frame len")?;
    stream.write_all(data).await.context("write frame body")?;
    stream.flush().await.context("flush frame")?;
    Ok(())
}

async fn read_frame<R: AsyncRead + Unpin>(stream: &mut R) -> Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e).context("read frame len"),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(anyhow!("incoming frame too large: {len} bytes"));
    }
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .await
        .context("read frame body")?;
    Ok(Some(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROTOCOL_VERSION;
    use crate::message::{ClipboardPayload, DeviceCapabilities, DeviceKind};
    use tokio::net::TcpListener;

    fn sample_info(id: &DeviceIdentity, kind: DeviceKind) -> DeviceInfo {
        DeviceInfo {
            device_id: id.device_id.clone(),
            device_name: id.device_name.clone(),
            kind,
            os_name: "CachyOS Linux".into(),
            public_key_b64: id.verifying_key_b64.clone(),
            protocol_version: PROTOCOL_VERSION,
            battery_percent: Some(90),
            charging: Some(false),
            capabilities: DeviceCapabilities::default(),
            mesh_tag: None,
            alt_addresses: Vec::new(),
        }
    }

    #[tokio::test]
    async fn full_e2ee_handshake_and_message_exchange() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_id = DeviceIdentity::generate("Ubuntu Desktop");
        let client_id = DeviceIdentity::generate("CachyOS Laptop");
        let server_info = sample_info(&server_id, DeviceKind::Desktop);
        let client_info = sample_info(&client_id, DeviceKind::Laptop);

        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut hs = perform_server_handshake(sock, &server_id, server_info)
                .await
                .unwrap();
            let msg = hs.channel.recv().await.unwrap().unwrap();
            (hs.sas_code, msg)
        });

        let sock = TcpStream::connect(addr).await.unwrap();
        let mut client_hs = perform_client_handshake(sock, &client_id, client_info)
            .await
            .unwrap();
        let clip = ClipboardPayload::from_text("849201".into());
        client_hs
            .channel
            .send(&WeaveMessage::ClipboardSync(clip))
            .await
            .unwrap();

        let (server_sas, received) = srv.await.unwrap();
        assert_eq!(client_hs.sas_code, server_sas);
        match received {
            WeaveMessage::ClipboardSync(c) => {
                assert_eq!(c.text.as_deref(), Some("849201"));
                assert_eq!(c.otp_code.as_deref(), Some("849201"));
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
}
