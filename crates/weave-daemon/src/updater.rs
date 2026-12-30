use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::state::WeaveCore;

const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub release_url: String,
    pub download_url: Option<String>,
    /// File name of the asset behind `download_url`, as listed in `SHA256SUMS.txt`
    pub asset_name: Option<String>,
    pub checksums_url: Option<String>,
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

fn installed_tag_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("weave").join("installed_release_tag"))
}

fn read_installed_tag() -> Option<String> {
    let p = installed_tag_path()?;
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_installed_tag(tag: &str) {
    if let Some(p) = installed_tag_path() {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, tag);
    }
}

/// Checks GitHub Releases API (`https://api.github.com/repos/<repo>/releases/latest`)
/// using system `curl` (zero extra TLS dependency bloat, portable across CachyOS & Ubuntu).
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
    let latest_tag = rel.tag_name.clone();
    let latest = latest_tag.trim_start_matches('v').to_string();
    let last_installed = read_installed_tag();

    let update_available = if let Some(ref prev) = last_installed {
        prev != &latest_tag && is_newer_version(&latest, prev.trim_start_matches('v'))
    } else {
        is_newer_version(&latest, CURRENT_VERSION)
    };

    let arch = std::env::consts::ARCH;
    let asset = rel
        .assets
        .iter()
        .find(|a| a.name.contains("linux") && a.name.contains(arch) && a.name.ends_with(".tar.gz"))
        .or_else(|| rel.assets.iter().find(|a| a.name.ends_with(".tar.gz")));
    let checksums_url = rel
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET)
        .map(|a| a.browser_download_url.clone());

    Ok(UpdateCheckResult {
        current_version: last_installed
            .as_deref()
            .map(|t| t.trim_start_matches('v'))
            .unwrap_or(CURRENT_VERSION)
            .to_string(),
        latest_version: latest,
        latest_tag,
        update_available,
        release_url: rel.html_url,
        download_url: asset.map(|a| a.browser_download_url.clone()),
        asset_name: asset.map(|a| a.name.clone()),
        checksums_url,
        notes: rel.body.chars().take(300).collect(),
    })
}

/// Checks a downloaded asset against the release's `SHA256SUMS.txt`. A missing list is an error.
///
/// This catches corrupted or mismatched downloads. The list lives in the same release, so it does
/// not protect against someone who can publish releases to the repository.
async fn verify_checksum(
    file: &std::path::Path,
    asset_name: &str,
    checksums_url: Option<&str>,
) -> Result<()> {
    let url = checksums_url.ok_or_else(|| anyhow!("release has no {CHECKSUMS_ASSET}"))?;
    let out = Command::new("curl").args(["-fsSL", url]).output().await?;
    if !out.status.success() {
        return Err(anyhow!("failed to download {CHECKSUMS_ASSET}"));
    }
    let expected = expected_checksum(&String::from_utf8_lossy(&out.stdout), asset_name)
        .ok_or_else(|| anyhow!("{CHECKSUMS_ASSET} has no entry for {asset_name}"))?;
    let actual = crate::transfer::compute_file_sha256(file).await?;
    if actual != expected {
        return Err(anyhow!("checksum mismatch for {asset_name}"));
    }
    Ok(())
}

/// Finds `asset_name` in `sha256sum` output (`<hex>  <name>` or `<hex> *<name>`).
fn expected_checksum(sums: &str, asset_name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == asset_name && hash.len() == 64).then(|| hash.to_ascii_lowercase())
    })
}

/// Downloads the latest Linux tarball release from GitHub, hot-swaps `~/.local/bin/{weaved,weave,weave-settings,weave-control}`
/// plus KDE Plasma 6 Plasmoid & GNOME Shell extension, updates the user systemd unit (so even Ubuntu `.deb`
/// installs switch seamlessly to the user-space updated binary with zero `sudo`!), and restarts `weaved`.
pub async fn apply_linux_update(repo: &str) -> Result<String> {
    let info = check_github_update(repo).await?;
    let Some(dl_url) = info.download_url else {
        return Err(anyhow!(
            "release {} has no Linux `.tar.gz` asset yet — see {}",
            info.latest_tag,
            info.release_url
        ));
    };

    let tmp_dir = std::env::temp_dir().join(format!("weave-update-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&tmp_dir).await?;
    let tarball = tmp_dir.join("weave-release.tar.gz");

    info!("downloading Weave {} from {dl_url}...", info.latest_tag);
    let status = Command::new("curl")
        .args(["-fsSL", "-o", &tarball.to_string_lossy(), &dl_url])
        .status()
        .await?;
    if !status.success() {
        let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
        return Err(anyhow!("failed to download update archive from {dl_url}"));
    }

    let asset_name = info.asset_name.as_deref().unwrap_or_default();
    if let Err(e) = verify_checksum(&tarball, asset_name, info.checksums_url.as_deref()).await {
        let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
        return Err(e.context(format!("refusing to install Weave {}", info.latest_tag)));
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

    for bin in ["weaved", "weave", "weave-settings", "weave-control", "weave-airdrop"] {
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

    // Update GNOME Shell extension if present
    let ext_src = extract_dir.join("gnome-extension/weave@weave.local");
    if ext_src.is_dir() {
        let ext_dst = home.join(".local/share/gnome-shell/extensions/weave@weave.local");
        copy_dir_files(&ext_src, &ext_dst).await;
    }

    // Install or upgrade KDE Plasma 6 System Tray Plasmoid (`-u` alone fails when switching
    // from GNOME -> KDE where the user plasmoid was never installed yet!)
    let kde_src = extract_dir.join("kde-plasmoid/org.weave.plasma");
    if kde_src.is_dir() {
        let kde_arg = kde_src.to_string_lossy().to_string();
        let upgraded = Command::new("kpackagetool6")
            .args(["-t", "Plasma/Applet", "-u", &kde_arg])
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        let installed = if upgraded {
            true
        } else {
            Command::new("kpackagetool6")
                .args(["-t", "Plasma/Applet", "-i", &kde_arg])
                .status()
                .await
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if !installed {
            // Fallback: place directly into user plasmoids dir so KDE picks it up even if
            // kpackagetool6 is not installed yet or conflicted with a /usr/share copy
            let plasmoid_dst = home.join(".local/share/plasma/plasmoids/org.weave.plasma");
            copy_dir_recursive(&kde_src, &plasmoid_dst);
        }
    }

    // Update Weave Tri-Mesh Knot scalable icons + desktop launcher entry (with absolute Icon= &
    // Exec= paths so KDE Task Manager, Kickoff & GNOME App Grid ALWAYS render the Tri-Mesh Knot
    // logo and launch ~/.local/bin/weave-settings instead of a stale /usr/bin/.deb copy!)
    let icons_src = extract_dir.join("icons");
    let installed_icon_path = home.join(".local/share/icons/hicolor/scalable/apps/org.weave.svg");
    if icons_src.is_dir() {
        let icon_dst = home.join(".local/share/icons/hicolor/scalable/apps");
        copy_dir_files(&icons_src, &icon_dst).await;
        let pix_dst = home.join(".local/share/pixmaps");
        copy_dir_files(&icons_src, &pix_dst).await;
        let _ = Command::new("gtk-update-icon-cache")
            .args(["-f", "-t", &home.join(".local/share/icons/hicolor").to_string_lossy()])
            .status()
            .await;
    }
    let desktop_src = extract_dir.join("applications/org.weave.Settings.desktop");
    if desktop_src.is_file() {
        let apps_dir = home.join(".local/share/applications");
        let _ = tokio::fs::create_dir_all(&apps_dir).await;
        if let Ok(mut content) = tokio::fs::read_to_string(&desktop_src).await {
            if installed_icon_path.is_file() {
                content = content.replace(
                    "Icon=org.weave",
                    &format!("Icon={}", installed_icon_path.display()),
                );
            }
            let local_settings = bin_dir.join("weave-settings");
            if local_settings.is_file() {
                content = content.replace(
                    "Exec=weave-settings",
                    &format!("Exec={}", local_settings.display()),
                );
            }
            let _ = tokio::fs::write(apps_dir.join("org.weave.Settings.desktop"), content).await;
        }
        let _ = Command::new("update-desktop-database")
            .arg(&apps_dir)
            .status()
            .await;
        let _ = Command::new("kbuildsycoca6")
            .arg("--noincremental")
            .status()
            .await;
    }
    // Update Dolphin right-click AirDrop Service Menu
    let kio_src = extract_dir.join("kio/weave-airdrop.desktop");
    if kio_src.is_file() {
        let kio_dir = home.join(".local/share/kio/servicemenus");
        let _ = tokio::fs::create_dir_all(&kio_dir).await;
        if let Ok(mut content) = tokio::fs::read_to_string(&kio_src).await {
            let local_weave = bin_dir.join("weave");
            if local_weave.is_file() {
                content = content.replace(
                    "Exec=weave send",
                    &format!("Exec={} send", local_weave.display()),
                );
            }
            if installed_icon_path.is_file() {
                content = content.replace(
                    "Icon=org.weave",
                    &format!("Icon={}", installed_icon_path.display()),
                );
            }
            let dst = kio_dir.join("weave-airdrop.desktop");
            let _ = tokio::fs::write(&dst, content).await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755));
            }
        }
    }

    for script in ["setup-camera-module.sh", "setup-login-control.sh"] {
        let script_src = extract_dir.join("scripts").join(script);
        if script_src.is_file() {
            let scripts_dir = home.join(".local/share/weave");
            let _ = tokio::fs::create_dir_all(&scripts_dir).await;
            let dst = scripts_dir.join(script);
            let _ = tokio::fs::copy(&script_src, &dst).await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755));
            }
        }
    }

    // Ensure user-level systemd service override points to ~/.local/bin/weaved
    // (critical on Ubuntu `.deb` installs so future auto-updates run with zero sudo!)
    if let Some(cfg_dir) = dirs::config_dir() {
        let unit_dir = cfg_dir.join("systemd/user");
        let _ = tokio::fs::create_dir_all(&unit_dir).await;
        let unit_path = unit_dir.join("weaved.service");
        let unit_content = "[Unit]\n\
            Description=Weave — Seamless Linux (KDE & GNOME) & Phone Continuity Daemon\n\
            After=graphical-session.target network-online.target\n\
            PartOf=graphical-session.target\n\n\
            [Service]\n\
            Type=simple\n\
            ExecStart=%h/.local/bin/weaved\n\
            ExecStopPost=-/bin/sh -c 'fusermount3 -uz \"$HOME/Weave\" 2>/dev/null || true'\n\
            Restart=on-failure\n\
            RestartSec=2\n\
            Environment=RUST_LOG=weave_daemon=info\n\n\
            [Install]\n\
            WantedBy=graphical-session.target\n";
        let _ = tokio::fs::write(&unit_path, unit_content).await;
    }

    write_installed_tag(&info.latest_tag);
    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;

    // Trigger clean background reload + restart 1 second later so D-Bus caller receives the OK reply first
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()
            .await;
        let _ = Command::new("systemctl")
            .args(["--user", "restart", "weaved"])
            .status()
            .await;
    });

    Ok(format!(
        "Updated Weave to {} — restarting weaved cleanly!",
        info.latest_tag
    ))
}

/// Spawns a silent background auto-update loop: checks GitHub Releases 20s after boot and every
/// 30 minutes thereafter. When `settings.auto_update` is true and `settings.update_repo` is set,
/// automatically downloads & applies new releases and restarts `weaved` seamlessly!
pub fn spawn_auto_update_loop(core: Arc<WeaveCore>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        loop {
            let settings = core.get_settings().await;
            if settings.auto_update {
                if let Some(repo) = settings.update_repo.as_deref() {
                    if !repo.trim().is_empty() && repo.contains('/') {
                        match check_github_update(repo).await {
                            Ok(info) if info.update_available && info.download_url.is_some() => {
                                info!(
                                    "auto-update found new Weave release {} (current {}); applying automatically...",
                                    info.latest_tag, info.current_version
                                );
                                match apply_linux_update(repo).await {
                                    Ok(msg) => info!("{msg}"),
                                    Err(e) => warn!("background auto-update failed: {e}"),
                                }
                            }
                            Ok(info) => {
                                debug!("Weave is up to date (v{})", info.current_version);
                            }
                            Err(e) => {
                                debug!("background update check skipped: {e}");
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(30 * 60)).await;
        }
    });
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

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) {
    let _ = std::fs::create_dir_all(dst);
    if let Ok(entries) = std::fs::read_dir(src) {
        for entry in entries.flatten() {
            let path = entry.path();
            let target = dst.join(entry.file_name());
            if path.is_dir() {
                copy_dir_recursive(&path, &target);
            } else if path.is_file() {
                let _ = std::fs::copy(&path, &target);
            }
        }
    }
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    };
    parse(latest) > parse(current)
}

#[cfg(test)]
mod tests {
    use super::expected_checksum;

    #[test]
    fn finds_only_the_exact_asset() {
        let h = "ab".repeat(32);
        let sums = format!("{}  weave.apk\n{h}  weave-linux-x86_64.tar.gz\n", "cd".repeat(32));
        assert_eq!(expected_checksum(&sums, "weave-linux-x86_64.tar.gz"), Some(h));
        assert_eq!(expected_checksum(&sums, "linux-x86_64.tar.gz"), None);
        assert_eq!(expected_checksum("", "weave.apk"), None);
    }
}
