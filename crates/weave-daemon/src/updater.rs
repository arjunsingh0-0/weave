use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::process::Command;
use tracing::info;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub download_url: Option<String>,
    pub notes: String,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

/// Checks GitHub Releases API (`https://api.github.com/repos/<repo>/releases/latest`)
/// using system `curl` (zero extra TLS dependency bloat, portable across Arch/CachyOS & Ubuntu).
pub async fn check_github_update(repo: &str) -> Result<UpdateCheckResult> {
    let repo = repo.trim().trim_matches('/');
    if repo.is_empty() || !repo.contains('/') {
        return Err(anyhow!(
            "configure your GitHub repo first (e.g. `username/weave`) in Weave Settings or `--repo`"
        ));
    }

    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: Weave-Continuity-Updater",
            &url,
        ])
        .output()
        .await
        .context("failed to invoke curl to check GitHub Releases")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("GitHub release check failed for {repo}: {stderr}"));
    }

    let rel: GhRelease = serde_json::from_slice(&out.stdout)
        .context("failed to parse GitHub release JSON")?;
    let latest = rel.tag_name.trim_start_matches('v').to_string();
    let update_available = is_newer_version(&latest, CURRENT_VERSION);

    let arch = std::env::consts::ARCH;
    let download_url = rel
        .assets
        .iter()
        .find(|a| a.name.contains("linux") && a.name.contains(arch) && a.name.ends_with(".tar.gz"))
        .or_else(|| rel.assets.iter().find(|a| a.name.ends_with(".tar.gz")))
        .map(|a| a.browser_download_url.clone());

    Ok(UpdateCheckResult {
        current_version: CURRENT_VERSION.to_string(),
        latest_version: latest,
        update_available,
        release_url: rel.html_url,
        download_url,
        notes: rel.body.chars().take(300).collect(),
    })
}

/// Downloads the latest Linux tarball release from GitHub, hot-swaps `~/.local/bin/{weaved,weave,weave-settings,weave-control}`
/// plus KDE Plasma 6 Plasmoid & GNOME Shell extension, and schedules a clean `systemctl --user restart weaved`!
pub async fn apply_linux_update(repo: &str) -> Result<String> {
    let info = check_github_update(repo).await?;
    let Some(dl_url) = info.download_url else {
        return Err(anyhow!(
            "release v{} has no Linux `.tar.gz` asset yet — see {}",
            info.latest_version,
            info.release_url
        ));
    };

    let tmp_dir = std::env::temp_dir().join(format!("weave-update-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&tmp_dir).await?;
    let tarball = tmp_dir.join("weave-release.tar.gz");

    info!("downloading Weave v{} from {dl_url}...", info.latest_version);
    let status = Command::new("curl")
        .args(["-fsSL", "-o", &tarball.to_string_lossy(), &dl_url])
        .status()
        .await?;
    if !status.success() {
        let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
        return Err(anyhow!("failed to download update archive from {dl_url}"));
    }

    let extract_dir = tmp_dir.join("extracted");
    tokio::fs::create_dir_all(&extract_dir).await?;
    let tar_ok = Command::new("tar")
        .args([
            "-xzf",
            &tarball.to_string_lossy(),
            "-C",
            &extract_dir.to_string_lossy(),
        ])
        .status()
        .await?;
    if !tar_ok.success() {
        let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
        return Err(anyhow!("failed to extract update archive"));
    }

    let home = dirs::home_dir().ok_or_else(|| anyhow!("cannot determine home directory"))?;
    let bin_dir = home.join(".local/bin");
    tokio::fs::create_dir_all(&bin_dir).await?;

    for bin in ["weaved", "weave", "weave-settings", "weave-control"] {
        let src = extract_dir.join("bin").join(bin);
        if src.is_file() {
            let dst = bin_dir.join(bin);
            let tmp_dst = bin_dir.join(format!(".{bin}.new"));
            tokio::fs::copy(&src, &tmp_dst).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp_dst, std::fs::Permissions::from_mode(0o755));
            }
            tokio::fs::rename(&tmp_dst, &dst).await?;
        }
    }

    // Update GNOME Shell extension if present in release archive
    let ext_src = extract_dir.join("gnome-extension/weave@weave.local");
    if ext_src.is_dir() {
        let ext_dst = home.join(".local/share/gnome-shell/extensions/weave@weave.local");
        copy_dir_files(&ext_src, &ext_dst).await;
    }

    // Update KDE Plasma 6 Plasmoid if kpackagetool6 is installed
    let kde_src = extract_dir.join("kde-plasmoid/org.weave.plasma");
    if kde_src.is_dir() {
        let _ = Command::new("kpackagetool6")
            .args(["-t", "Plasma/Applet", "-u", &kde_src.to_string_lossy()])
            .status()
            .await;
    }

    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;

    // Trigger clean background daemon restart 1 second later so D-Bus caller receives the OK reply first!
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let _ = Command::new("systemctl")
            .args(["--user", "restart", "weaved"])
            .status()
            .await;
    });

    Ok(format!(
        "Updated Weave to v{} — restarting weaved cleanly!",
        info.latest_version
    ))
}

async fn copy_dir_files(src: &PathBuf, dst: &PathBuf) {
    let _ = tokio::fs::create_dir_all(dst).await;
    if let Ok(mut rd) = tokio::fs::read_dir(src).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let p = entry.path();
            if p.is_file() {
                let _ = tokio::fs::copy(&p, dst.join(entry.file_name())).await;
            }
        }
    }
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    parse(latest) > parse(current)
}
