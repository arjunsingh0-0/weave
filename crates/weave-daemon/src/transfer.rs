use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use weave_protocol::FileOffer;

pub const CHUNK_SIZE: usize = 256 * 1024; // 256 KiB per AEAD frame

pub async fn prepare_file_offer(path: &Path, transfer_id: String) -> Result<FileOffer> {
    let meta = fs::metadata(path)
        .await
        .with_context(|| format!("cannot stat file {}", path.display()))?;
    if !meta.is_file() {
        return Err(anyhow!("{} is not a regular file", path.display()));
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| anyhow!("invalid file name"))?;

    let sha256_hex = compute_file_sha256(path).await?;
    let mime_type = guess_mime(&file_name).to_string();

    Ok(FileOffer {
        transfer_id,
        file_name,
        size_bytes: meta.len(),
        mime_type,
        sha256_hex,
    })
}

pub async fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn sanitize_file_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "weave_file".to_string());
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "weave_file".to_string()
    } else {
        cleaned
    }
}

pub async fn unique_destination_path(dir: &Path, raw_name: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir).await?;
    let clean = sanitize_file_name(raw_name);
    let candidate = dir.join(&clean);
    if !candidate.exists() {
        return Ok(candidate);
    }
    let stem = Path::new(&clean)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let ext = Path::new(&clean)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();

    for idx in 1..=9999 {
        let next = dir.join(format!("{stem} ({idx}){ext}"));
        if !next.exists() {
            return Ok(next);
        }
    }
    Ok(dir.join(format!("{stem}_{}{ext}", uuid::Uuid::new_v4())))
}

pub struct IncomingFileWriter {
    pub transfer_id: String,
    pub file_name: String,
    pub dest_path: PathBuf,
    pub expected_size: u64,
    pub expected_sha256: String,
    pub bytes_written: u64,
    file: File,
    hasher: Sha256,
}

impl IncomingFileWriter {
    pub async fn create(dir: &Path, offer: &FileOffer) -> Result<Self> {
        let dest_path = unique_destination_path(dir, &offer.file_name).await?;
        let file = File::create(&dest_path).await?;
        Ok(Self {
            transfer_id: offer.transfer_id.clone(),
            file_name: offer.file_name.clone(),
            dest_path,
            expected_size: offer.size_bytes,
            expected_sha256: offer.sha256_hex.clone(),
            bytes_written: 0,
            file,
            hasher: Sha256::new(),
        })
    }

    pub async fn write_chunk_b64(&mut self, data_b64: &str) -> Result<u8> {
        let bytes = B64.decode(data_b64).context("invalid file chunk base64")?;
        self.file.write_all(&bytes).await?;
        self.hasher.update(&bytes);
        self.bytes_written += bytes.len() as u64;
        let pct = if self.expected_size == 0 {
            100
        } else {
            ((self.bytes_written.saturating_mul(100)) / self.expected_size).min(100) as u8
        };
        Ok(pct)
    }

    pub async fn finish(mut self) -> Result<PathBuf> {
        self.file.flush().await?;
        let digest: String = self
            .hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !self.expected_sha256.is_empty() && digest != self.expected_sha256 {
            let _ = fs::remove_file(&self.dest_path).await;
            return Err(anyhow!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                self.file_name,
                self.expected_sha256,
                digest
            ));
        }
        Ok(self.dest_path)
    }
}

fn guess_mime(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("mp4") => "video/mp4",
        Some("txt" | "md") => "text/plain",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}
