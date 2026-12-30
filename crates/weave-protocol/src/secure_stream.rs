//! Encrypted transport for the bulk file server (port 42422).
//!
//! Both sides already share a random 256-bit token, delivered over the encrypted control channel.
//! The token is only used to derive keys and is never put on the wire:
//!
//! ```text
//! client -> server   "WVS1" || client_nonce[32]
//! server -> client   server_nonce[32]
//! both               u32_be(len) || ChaCha20-Poly1305 frame, repeated
//! ```
//!
//! An empty frame marks the end of a direction, so a cut connection is never mistaken for a
//! complete file. A peer without the token fails authentication on its first frame.

use anyhow::{Result, anyhow};
use rand::{RngCore, rngs::OsRng};
use std::io::{Read, Write};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::crypto::SessionCipher;

pub const STREAM_MAGIC: &[u8; 4] = b"WVS1";
pub const NONCE_LEN: usize = 32;
/// Largest plaintext carried by one frame.
pub const MAX_CHUNK: usize = 64 * 1024;
const TAG_LEN: usize = 16;

/// Derives the cipher for one connection. Fresh nonces from both sides make every key unique.
pub fn stream_cipher(
    token: &str,
    client_nonce: &[u8; NONCE_LEN],
    server_nonce: &[u8; NONCE_LEN],
    is_client: bool,
) -> Result<SessionCipher> {
    let mut salt = [0u8; NONCE_LEN * 2];
    salt[..NONCE_LEN].copy_from_slice(client_nonce);
    salt[NONCE_LEN..].copy_from_slice(server_nonce);
    SessionCipher::derive(
        token.as_bytes(),
        &salt,
        b"weave-files-c2s",
        b"weave-files-s2c",
        is_client,
    )
}

fn random_nonce() -> [u8; NONCE_LEN] {
    let mut n = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut n);
    n
}

fn client_hello(nonce: &[u8; NONCE_LEN]) -> [u8; 4 + NONCE_LEN] {
    let mut hello = [0u8; 4 + NONCE_LEN];
    hello[..4].copy_from_slice(STREAM_MAGIC);
    hello[4..].copy_from_slice(nonce);
    hello
}

fn seal_frame(cipher: &mut SessionCipher, plain: &[u8]) -> Result<Vec<u8>> {
    let ct = cipher.encrypt(plain)?;
    let mut frame = Vec::with_capacity(4 + ct.len());
    frame.extend_from_slice(&(ct.len() as u32).to_be_bytes());
    frame.extend_from_slice(&ct);
    Ok(frame)
}

fn checked_frame_len(raw: [u8; 4]) -> Result<usize> {
    let len = u32::from_be_bytes(raw) as usize;
    if !(TAG_LEN..=MAX_CHUNK + TAG_LEN).contains(&len) {
        return Err(anyhow!("invalid secure stream frame length {len}"));
    }
    Ok(len)
}

/// Async encrypted stream (file server and async clients).
pub struct SecureStream<S> {
    io: S,
    cipher: SessionCipher,
}

impl<S: AsyncRead + AsyncWrite + Unpin> SecureStream<S> {
    pub async fn connect(mut io: S, token: &str) -> Result<Self> {
        let client_nonce = random_nonce();
        io.write_all(&client_hello(&client_nonce)).await?;
        io.flush().await?;
        let mut server_nonce = [0u8; NONCE_LEN];
        io.read_exact(&mut server_nonce).await?;
        let cipher = stream_cipher(token, &client_nonce, &server_nonce, true)?;
        Ok(Self { io, cipher })
    }

    pub async fn accept(mut io: S, token: &str) -> Result<Self> {
        let mut hello = [0u8; 4 + NONCE_LEN];
        io.read_exact(&mut hello).await?;
        if &hello[..4] != STREAM_MAGIC {
            return Err(anyhow!("client did not speak the encrypted file protocol"));
        }
        let mut client_nonce = [0u8; NONCE_LEN];
        client_nonce.copy_from_slice(&hello[4..]);
        let server_nonce = random_nonce();
        io.write_all(&server_nonce).await?;
        io.flush().await?;
        let cipher = stream_cipher(token, &client_nonce, &server_nonce, false)?;
        Ok(Self { io, cipher })
    }

    pub async fn write_all(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(MAX_CHUNK) {
            let frame = seal_frame(&mut self.cipher, chunk)?;
            self.io.write_all(&frame).await?;
        }
        Ok(())
    }

    /// Sends the authenticated end-of-stream marker.
    pub async fn finish(&mut self) -> Result<()> {
        let frame = seal_frame(&mut self.cipher, &[])?;
        self.io.write_all(&frame).await?;
        self.io.flush().await?;
        Ok(())
    }

    /// Next plaintext chunk, or `None` once the peer has finished cleanly.
    pub async fn read_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        let mut len = [0u8; 4];
        self.io.read_exact(&mut len).await?;
        let mut ct = vec![0u8; checked_frame_len(len)?];
        self.io.read_exact(&mut ct).await?;
        let plain = self.cipher.decrypt(&ct)?;
        Ok((!plain.is_empty()).then_some(plain))
    }
}

/// Blocking client counterpart used by the FUSE threads. `Read` yields decrypted bytes and
/// reports EOF only after the authenticated end-of-stream marker.
pub struct BlockingSecureStream<S> {
    io: S,
    cipher: SessionCipher,
    buf: Vec<u8>,
    pos: usize,
    done: bool,
}

impl<S: Read + Write> BlockingSecureStream<S> {
    pub fn connect(mut io: S, token: &str) -> Result<Self> {
        let client_nonce = random_nonce();
        io.write_all(&client_hello(&client_nonce))?;
        io.flush()?;
        let mut server_nonce = [0u8; NONCE_LEN];
        io.read_exact(&mut server_nonce)?;
        let cipher = stream_cipher(token, &client_nonce, &server_nonce, true)?;
        Ok(Self { io, cipher, buf: Vec::new(), pos: 0, done: false })
    }

    /// Sends one complete request and ends our direction.
    pub fn send_request(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(MAX_CHUNK) {
            let frame = seal_frame(&mut self.cipher, chunk)?;
            self.io.write_all(&frame)?;
        }
        let end = seal_frame(&mut self.cipher, &[])?;
        self.io.write_all(&end)?;
        self.io.flush()?;
        Ok(())
    }
}

impl<S: Read> Read for BlockingSecureStream<S> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos == self.buf.len() && !self.done {
            let invalid = |e: anyhow::Error| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
            let mut len = [0u8; 4];
            self.io.read_exact(&mut len)?;
            let mut ct = vec![0u8; checked_frame_len(len).map_err(invalid)?];
            self.io.read_exact(&mut ct)?;
            self.buf = self.cipher.decrypt(&ct).map_err(invalid)?;
            self.pos = 0;
            self.done = self.buf.is_empty();
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_and_clean_end() {
        let (a, b) = tokio::io::duplex(8 * 1024);
        let payload: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let sent = payload.clone();
        let srv = tokio::spawn(async move {
            let mut s = SecureStream::accept(b, "token").await.unwrap();
            assert_eq!(s.read_chunk().await.unwrap().unwrap(), b"hello");
            s.write_all(&sent).await.unwrap();
            s.finish().await.unwrap();
        });
        let mut c = SecureStream::connect(a, "token").await.unwrap();
        c.write_all(b"hello").await.unwrap();
        let mut got = Vec::new();
        while let Some(chunk) = c.read_chunk().await.unwrap() {
            got.extend(chunk);
        }
        srv.await.unwrap();
        assert_eq!(got, payload);
    }

    #[test]
    fn blocking_client_reads_everything_or_errors() {
        for complete in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let payload = vec![7u8; 150_000];
            let sent = payload.clone();
            let srv = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(async move {
                    let (sock, _) = listener.accept().unwrap();
                    sock.set_nonblocking(true).unwrap();
                    let sock = tokio::net::TcpStream::from_std(sock).unwrap();
                    let mut s = SecureStream::accept(sock, "t").await.unwrap();
                    assert_eq!(s.read_chunk().await.unwrap().unwrap(), b"GET /");
                    assert!(s.read_chunk().await.unwrap().is_none());
                    s.write_all(&sent).await.unwrap();
                    if complete {
                        s.finish().await.unwrap();
                    }
                });
            });
            let sock = std::net::TcpStream::connect(addr).unwrap();
            let mut c = BlockingSecureStream::connect(sock, "t").unwrap();
            c.send_request(b"GET /").unwrap();
            let mut got = Vec::new();
            let result = c.read_to_end(&mut got);
            srv.join().unwrap();
            assert_eq!(got, payload);
            assert_eq!(result.is_ok(), complete);
        }
    }

    #[tokio::test]
    async fn wrong_token_and_truncation_are_errors() {
        let (a, b) = tokio::io::duplex(8 * 1024);
        let srv = tokio::spawn(async move {
            let mut s = SecureStream::accept(b, "right").await.unwrap();
            s.read_chunk().await
        });
        let mut c = SecureStream::connect(a, "wrong").await.unwrap();
        c.write_all(b"GET /albums").await.unwrap();
        assert!(srv.await.unwrap().is_err());

        let (a, b) = tokio::io::duplex(8 * 1024);
        let srv = tokio::spawn(async move {
            let mut s = SecureStream::accept(b, "t").await.unwrap();
            s.write_all(b"partial").await.unwrap();
        });
        let mut c = SecureStream::connect(a, "t").await.unwrap();
        assert_eq!(c.read_chunk().await.unwrap().unwrap(), b"partial");
        srv.await.unwrap();
        assert!(c.read_chunk().await.is_err());
    }
}
