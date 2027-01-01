use crate::config::{Config, UpdaterState};
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use flate2::read::GzDecoder;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::{Client, StatusCode};
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tar::Archive;
use tokio::process::Command;

const USER_AGENT: &str = concat!("hqplayer-soloist/", env!("CARGO_PKG_VERSION"));
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct StagedUpdate {
    pub staged_path: PathBuf,
    pub version: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub download_url: String,
    pub changelog_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum UpdateOutcome {
    UpToDate { version: Option<String> },
    Staged(StagedUpdate),
}

pub fn detect_archive_name() -> Result<&'static str> {
    detect_archive_name_for(std::env::consts::ARCH)
}

pub fn detect_archive_name_for(arch: &str) -> Result<&'static str> {
    match arch {
        "x86_64" => Ok("soloist_release_x86_64.tar.gz"),
        "aarch64" => Ok("soloist_release_arm64.tar.gz"),
        "arm" => Ok("soloist_release_arm32.tar.gz"),
        other => bail!("Unsupported CPU architecture for Spotify Soloist: {other}"),
    }
}

pub fn download_url(cfg: &Config) -> Result<String> {
    let base = cfg.updater.cdn_base_url.trim_end_matches('/');
    let archive = detect_archive_name()?;
    Ok(format!("{base}/{archive}"))
}

pub async fn query_binary_version(binary_path: &Path) -> Result<String> {
    let output = Command::new(binary_path)
        .arg("--version")
        .output()
        .await
        .with_context(|| format!("Failed to execute {} --version", binary_path.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{} --version exited with status {}: {}",
            binary_path.display(),
            output.status,
            stderr.trim()
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !stdout.contains("soloist ") {
        bail!(
            "Unexpected output from {} --version: {:?}",
            binary_path.display(),
            stdout
        );
    }
    Ok(stdout)
}

pub async fn check_and_stage_update(cfg: &Config, force: bool) -> Result<UpdateOutcome> {
    let url = download_url(cfg)?;
    let bin_path = &cfg.updater.binary_path;
    let bin_dir = bin_path
        .parent()
        .ok_or_else(|| anyhow!("binary_path has no parent directory: {}", bin_path.display()))?;
    tokio::fs::create_dir_all(bin_dir)
        .await
        .with_context(|| format!("Failed to create {}", bin_dir.display()))?;

    let state = UpdaterState::load(&cfg.updater.state_path);
    let client = build_http_client()?;

    let binary_exists = bin_path.exists();

    if !force && binary_exists {
        let mut head_req = client.head(&url);
        if let Some(ref etag) = state.etag {
            head_req = head_req.header(IF_NONE_MATCH, etag);
        }
        if let Some(ref lm) = state.last_modified {
            head_req = head_req.header(IF_MODIFIED_SINCE, lm);
        }

        if let Ok(head_resp) = head_req.send().await {
            if head_resp.status() == StatusCode::NOT_MODIFIED {
                tracing::debug!("Soloist CDN returned 304 Not Modified");
                return Ok(UpdateOutcome::UpToDate {
                    version: state.version,
                });
            }
            if head_resp.status().is_success() {
                let remote_etag = header_str(&head_resp, ETAG);
                let remote_lm = header_str(&head_resp, LAST_MODIFIED);
                if remote_etag.is_some() && remote_etag == state.etag {
                    tracing::debug!("Soloist CDN ETag unchanged: {:?}", remote_etag);
                    return Ok(UpdateOutcome::UpToDate {
                        version: state.version,
                    });
                }
                if remote_etag.is_none()
                    && remote_lm.is_some()
                    && remote_lm == state.last_modified
                {
                    return Ok(UpdateOutcome::UpToDate {
                        version: state.version,
                    });
                }
            }
        }
    }

    tracing::info!("Downloading Spotify Soloist from {url}");
    let mut get_req = client.get(&url);
    if !force && binary_exists {
        if let Some(ref etag) = state.etag {
            get_req = get_req.header(IF_NONE_MATCH, etag);
        }
        if let Some(ref lm) = state.last_modified {
            get_req = get_req.header(IF_MODIFIED_SINCE, lm);
        }
    }

    let resp = get_req
        .send()
        .await
        .with_context(|| format!("Failed to fetch {url}"))?;

    if resp.status() == StatusCode::NOT_MODIFIED && binary_exists {
        return Ok(UpdateOutcome::UpToDate {
            version: state.version,
        });
    }

    if !resp.status().is_success() {
        bail!("Download failed with HTTP {}", resp.status());
    }

    let etag = header_str(&resp, ETAG);
    let last_modified = header_str(&resp, LAST_MODIFIED);
    let bytes = resp
        .bytes()
        .await
        .context("Failed to read Soloist tarball response body")?;

    let staged_path = bin_dir.join(".soloist.staging");
    let changelog_staged = bin_dir.join(".CHANGELOG.md.staging");
    let bytes_vec = bytes.to_vec();
    let staged_clone = staged_path.clone();
    let changelog_clone = changelog_staged.clone();

    let found_changelog = tokio::task::spawn_blocking(move || -> Result<bool> {
        extract_tarball(&bytes_vec, &staged_clone, &changelog_clone)
    })
    .await
    .context("Tarball extraction task panicked")??;

    let version = match query_binary_version(&staged_path).await {
        Ok(v) => v,
        Err(err) => {
            let _ = tokio::fs::remove_file(&staged_path).await;
            if found_changelog {
                let _ = tokio::fs::remove_file(&changelog_staged).await;
            }
            return Err(err);
        }
    };

    tracing::info!("Staged verified Soloist binary: {version}");
    Ok(UpdateOutcome::Staged(StagedUpdate {
        staged_path,
        version,
        etag,
        last_modified,
        download_url: url,
        changelog_path: if found_changelog {
            Some(changelog_staged)
        } else {
            None
        },
    }))
}

fn extract_tarball(data: &[u8], out_bin: &Path, out_changelog: &Path) -> Result<bool> {
    let decoder = GzDecoder::new(Cursor::new(data));
    let mut archive = Archive::new(decoder);
    let mut found_bin = false;
    let mut found_changelog = false;

    for entry_res in archive.entries().context("Failed to read tar entries")? {
        let mut entry = entry_res.context("Invalid tar entry")?;
        let path = entry.path().context("Invalid path in tar entry")?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        if file_name == "soloist" {
            let mut file = std::fs::File::create(out_bin)
                .with_context(|| format!("Failed to create {}", out_bin.display()))?;
            std::io::copy(&mut entry, &mut file)
                .with_context(|| format!("Failed to extract soloist to {}", out_bin.display()))?;
            let perms = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(out_bin, perms)
                .with_context(|| format!("Failed to chmod 755 {}", out_bin.display()))?;
            found_bin = true;
        } else if file_name == "CHANGELOG.md" {
            let mut file = std::fs::File::create(out_changelog)
                .with_context(|| format!("Failed to create {}", out_changelog.display()))?;
            std::io::copy(&mut entry, &mut file)?;
            found_changelog = true;
        }
    }

    if !found_bin {
        bail!("Archive did not contain a 'soloist' executable");
    }

    Ok(found_changelog)
}

pub async fn commit_staged_update(cfg: &Config, staged: &StagedUpdate) -> Result<()> {
    let bin_path = &cfg.updater.binary_path;
    tokio::fs::rename(&staged.staged_path, bin_path)
        .await
        .with_context(|| {
            format!(
                "Failed to atomically move {} to {}",
                staged.staged_path.display(),
                bin_path.display()
            )
        })?;

    if let Some(ref ch) = staged.changelog_path {
        if let Some(parent) = bin_path.parent() {
            let target_ch = parent.join("CHANGELOG.md");
            let _ = tokio::fs::rename(ch, target_ch).await;
        }
    }

    let state = UpdaterState {
        etag: staged.etag.clone(),
        last_modified: staged.last_modified.clone(),
        version: Some(staged.version.clone()),
        updated_at: Some(Utc::now()),
        download_url: Some(staged.download_url.clone()),
    };
    state.save(&cfg.updater.state_path)?;
    tracing::info!("Installed Soloist {} at {}", staged.version, bin_path.display());
    Ok(())
}

pub async fn ensure_binary(cfg: &Config) -> Result<()> {
    if cfg.updater.binary_path.exists() {
        return Ok(());
    }
    tracing::info!(
        "Soloist binary not found at {}; downloading initial build",
        cfg.updater.binary_path.display()
    );
    match check_and_stage_update(cfg, true).await? {
        UpdateOutcome::Staged(staged) => commit_staged_update(cfg, &staged).await?,
        UpdateOutcome::UpToDate { .. } => {}
    }
    Ok(())
}

fn build_http_client() -> Result<Client> {
    Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .timeout(HTTP_REQUEST_TIMEOUT)
        .build()
        .context("Failed to build HTTP client")
}

fn header_str(resp: &reqwest::Response, name: reqwest::header::HeaderName) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_archive_name() {
        assert_eq!(
            detect_archive_name_for("x86_64").unwrap(),
            "soloist_release_x86_64.tar.gz"
        );
        assert_eq!(
            detect_archive_name_for("aarch64").unwrap(),
            "soloist_release_arm64.tar.gz"
        );
        assert_eq!(
            detect_archive_name_for("arm").unwrap(),
            "soloist_release_arm32.tar.gz"
        );
        assert!(detect_archive_name_for("riscv64").is_err());
    }

    #[test]
    fn test_user_agent_matches_package_version() {
        assert_eq!(
            USER_AGENT,
            format!("hqplayer-soloist/{}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn test_build_http_client_succeeds() {
        assert!(build_http_client().is_ok());
    }
}
