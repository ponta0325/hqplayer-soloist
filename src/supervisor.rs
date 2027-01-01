use crate::config::Config;
use crate::updater::{self, StagedUpdate, UpdateOutcome};
use crate::ws::{self, PlaybackStatus, SharedPlaybackStatus};
use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::{watch, RwLock};

const EXIT_CODE_EXPIRED: i32 = 10;

pub async fn run_supervisor(cfg: Config) -> Result<()> {
    updater::ensure_binary(&cfg).await?;
    tokio::fs::create_dir_all(&cfg.soloist.data_dir).await?;
    tokio::fs::create_dir_all(&cfg.soloist.cache_dir).await?;

    enforce_pipewire_settings(&cfg).await;

    let playback_status: SharedPlaybackStatus = Arc::new(RwLock::new(PlaybackStatus::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let ws_handle = ws::spawn_ws_monitor(
        cfg.soloist.data_dir.clone(),
        playback_status.clone(),
        shutdown_rx,
    );

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;

    let update_interval_secs = cfg.updater.check_interval_hours.max(1) * 3600;
    let mut update_tick = tokio::time::interval(Duration::from_secs(update_interval_secs));
    update_tick.tick().await; // skip immediate tick at startup

    let mut idle_check_tick = tokio::time::interval(Duration::from_secs(30));
    let mut pending_update: Option<StagedUpdate> = None;
    let mut backoff_secs: u64 = 2;

    'outer: loop {
        enforce_pipewire_settings(&cfg).await;

        let mut child = spawn_soloist(&cfg)?;
        let pid = child.id().unwrap_or(0);
        tracing::info!(
            pid,
            device_name = %cfg.soloist.device_name,
            audio_device = %cfg.soloist.audio_device,
            "Started Spotify Soloist"
        );

        let restart_reason = loop {
            tokio::select! {
                _ = sigterm.recv() => {
                    tracing::info!("Received SIGTERM; shutting down Soloist gracefully");
                    stop_child(&mut child).await;
                    break 'outer;
                }
                _ = sigint.recv() => {
                    tracing::info!("Received SIGINT; shutting down Soloist gracefully");
                    stop_child(&mut child).await;
                    break 'outer;
                }
                status_res = child.wait() => {
                    match status_res {
                        Ok(status) => {
                            let code = status.code().unwrap_or(-1);
                            if code == EXIT_CODE_EXPIRED {
                                tracing::warn!("Soloist exited with code 10 (build expired); triggering immediate update");
                                if cfg.updater.enabled {
                                    match updater::check_and_stage_update(&cfg, true).await {
                                        Ok(UpdateOutcome::Staged(staged)) => {
                                            if let Err(err) = updater::commit_staged_update(&cfg, &staged).await {
                                                tracing::error!("Failed to commit emergency update: {err:#}");
                                            } else {
                                                pending_update = None;
                                                backoff_secs = 2;
                                                break "expired_updated";
                                            }
                                        }
                                        Ok(UpdateOutcome::UpToDate { .. }) => {}
                                        Err(err) => {
                                            tracing::error!("Emergency update failed: {err:#}");
                                        }
                                    }
                                }
                                break "expired_retry";
                            }
                            tracing::warn!("Soloist exited with status {status}");
                            break "exited";
                        }
                        Err(err) => {
                            tracing::error!("Error waiting on Soloist child process: {err}");
                            break "wait_error";
                        }
                    }
                }
                _ = update_tick.tick(), if cfg.updater.enabled => {
                    tracing::info!("Checking Spotify Soloist CDN for updates");
                    match updater::check_and_stage_update(&cfg, false).await {
                        Ok(UpdateOutcome::Staged(staged)) => {
                            let playing = playback_status.read().await.is_playing;
                            if cfg.updater.defer_restart_while_playing && playing {
                                tracing::info!(
                                    version = %staged.version,
                                    "Update staged; deferring restart until playback stops"
                                );
                                pending_update = Some(staged);
                            } else {
                                tracing::info!(
                                    version = %staged.version,
                                    "Applying staged Soloist update now"
                                );
                                stop_child(&mut child).await;
                                if let Err(err) = updater::commit_staged_update(&cfg, &staged).await {
                                    tracing::error!("Failed to commit staged update: {err:#}");
                                }
                                backoff_secs = 2;
                                break "scheduled_update";
                            }
                        }
                        Ok(UpdateOutcome::UpToDate { version }) => {
                            tracing::debug!(?version, "Soloist is already up to date");
                        }
                        Err(err) => {
                            tracing::warn!("Periodic update check failed: {err:#}");
                        }
                    }
                }
                _ = idle_check_tick.tick(), if pending_update.is_some() => {
                    let playing = playback_status.read().await.is_playing;
                    if !playing {
                        if let Some(staged) = pending_update.take() {
                            tracing::info!(
                                version = %staged.version,
                                "Playback is idle; applying deferred Soloist update"
                            );
                            stop_child(&mut child).await;
                            if let Err(err) = updater::commit_staged_update(&cfg, &staged).await {
                                tracing::error!("Failed to commit deferred update: {err:#}");
                            }
                            backoff_secs = 2;
                            break "deferred_update";
                        }
                    }
                }
            }
        };

        if restart_reason == "scheduled_update"
            || restart_reason == "deferred_update"
            || restart_reason == "expired_updated"
        {
            continue;
        }

        tracing::info!("Restarting Soloist in {backoff_secs}s (reason: {restart_reason})");
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
            _ = sigterm.recv() => break 'outer,
            _ = sigint.recv() => break 'outer,
        }
        backoff_secs = (backoff_secs * 2).min(30);
    }

    let _ = shutdown_tx.send(true);
    let _ = ws_handle.await;
    Ok(())
}

fn spawn_soloist(cfg: &Config) -> Result<Child> {
    let mut cmd = Command::new(&cfg.updater.binary_path);
    cmd.arg("-n")
        .arg(&cfg.soloist.device_name)
        .arg("-D")
        .arg(&cfg.soloist.data_dir)
        .arg("-C")
        .arg(&cfg.soloist.cache_dir)
        .arg("-d")
        .arg(&cfg.soloist.audio_device)
        .arg("-i")
        .arg(cfg.soloist.initial_volume.to_string())
        .arg("--volume-normalization")
        .arg(&cfg.soloist.volume_normalization)
        .arg("-w")
        .arg("127.0.0.1:0");

    if cfg.soloist.exclusive {
        cmd.arg("-e");
    }
    if cfg.soloist.volume_passthrough {
        cmd.arg("--volume-passthrough");
    }
    if let Some(ref integrator) = cfg.soloist.integrator_name {
        if !integrator.trim().is_empty() {
            cmd.arg("--integrator-name").arg(integrator);
        }
    }
    if let Some(cache_mb) = cfg.soloist.cache_size_mb {
        cmd.arg("-z").arg(cache_mb.to_string());
    }
    if let Some(ref api_key) = cfg.soloist.api_key {
        if !api_key.trim().is_empty() {
            cmd.arg("-k").arg(api_key);
        }
    }
    if cfg.soloist.verbose {
        cmd.arg("-v");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);

    cmd.spawn()
        .with_context(|| format!("Failed to spawn {}", cfg.updater.binary_path.display()))
}

async fn stop_child(child: &mut Child) {
    if let Some(pid) = child.id() {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status()
            .await;
    }
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(_)) => {}
        _ => {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

pub async fn enforce_pipewire_settings(cfg: &Config) {
    if !cfg.pipewire.enforce_volume && !cfg.pipewire.set_default_sink {
        return;
    }
    let Some(sink_id) = find_wpctl_sink_id(&cfg.soloist.audio_device).await else {
        tracing::debug!(
            "Could not resolve PipeWire sink ID for {}",
            cfg.soloist.audio_device
        );
        return;
    };

    if cfg.pipewire.set_default_sink {
        let _ = Command::new("wpctl")
            .args(["set-default", &sink_id])
            .status()
            .await;
    }
    if cfg.pipewire.enforce_volume {
        let vol = format!("{:.2}", cfg.pipewire.target_volume.clamp(0.0, 1.5));
        let _ = Command::new("wpctl")
            .args(["set-volume", &sink_id, &vol])
            .status()
            .await;
        let _ = Command::new("wpctl")
            .args(["set-mute", &sink_id, "0"])
            .status()
            .await;
    }
}

pub async fn find_wpctl_sink_id(target_node_name: &str) -> Option<String> {
    let out = Command::new("pw-dump").output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    let values: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).ok()?;
    for item in values {
        let node_name = item
            .get("info")
            .and_then(|i| i.get("props"))
            .and_then(|p| p.get("node.name"))
            .and_then(|n| n.as_str());
        if node_name == Some(target_node_name) {
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()) {
                return Some(id.to_string());
            }
        }
    }
    None
}
