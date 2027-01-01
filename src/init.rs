use crate::config::Config;
use crate::doctor;
use crate::supervisor;
use crate::updater;
use anyhow::{bail, Context, Result};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct InitOptions {
    pub device_name: Option<String>,
    pub api_key_stdin: bool,
    pub skip_api_key: bool,
    pub no_service: bool,
}

pub async fn run_init(
    read_config_path: &Path,
    write_config_path: &Path,
    opts: InitOptions,
) -> Result<()> {
    println!("=== hqplayer-soloist init ===");
    let mut cfg = Config::load(read_config_path)?;

    // 1. Device name
    if let Some(name) = opts.device_name {
        if !name.trim().is_empty() {
            cfg.soloist.device_name = name.trim().to_string();
        }
    } else {
        print!(
            "Spotify Connect device name [{}]: ",
            cfg.soloist.device_name
        );
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            cfg.soloist.device_name = trimmed.to_string();
        }
    }

    // 2. API key input (hidden prompt or stdin)
    let api_key = if opts.skip_api_key {
        None
    } else if opts.api_key_stdin {
        let mut line = String::new();
        io::stdin()
            .lock()
            .read_line(&mut line)
            .context("Failed to read API key from stdin")?;
        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    } else {
        let input = rpassword::prompt_password(
            "Spotify Soloist API key (hidden, leave empty to skip): ",
        )
        .context("Failed to read API key")?;
        let trimmed = input.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    };

    // Keep plaintext API key out of config.toml; store via `soloist setup-api-key`
    cfg.soloist.api_key = None;
    cfg.save(write_config_path)?;
    println!("Saved config to {}", write_config_path.display());

    // 3. Ensure latest Soloist binary
    updater::ensure_binary(&cfg).await?;

    // 4. Store API key securely using `soloist setup-api-key`
    if let Some(key) = api_key {
        tokio::fs::create_dir_all(&cfg.soloist.data_dir).await?;
        let mut child = Command::new(&cfg.updater.binary_path)
            .args([
                "setup-api-key",
                "--data-dir",
                &cfg.soloist.data_dir.to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| {
                format!(
                    "Failed to run {} setup-api-key",
                    cfg.updater.binary_path.display()
                )
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(key.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await?;
        }

        let status = child.wait().await?;
        if !status.success() {
            bail!("`soloist setup-api-key` failed with exit status {status}");
        }
        println!("API key stored securely in {}", cfg.soloist.data_dir.display());
    } else {
        println!("Skipped API key setup (you can re-run `hqplayer-soloist init` later)");
    }

    // 5. Restart PipeWire / WirePlumber and apply Loopback sink settings
    println!("Restarting PipeWire and WirePlumber user services...");
    let pw_status = Command::new("systemctl")
        .args(["--user", "restart", "pipewire", "pipewire-pulse", "wireplumber"])
        .status()
        .await;
    match pw_status {
        Ok(s) if s.success() => {
            tokio::time::sleep(Duration::from_secs(2)).await;
            supervisor::enforce_pipewire_settings(&cfg).await;
        }
        Ok(s) => {
            eprintln!("Warning: restarting PipeWire/WirePlumber exited with {s}");
        }
        Err(e) => {
            eprintln!("Warning: failed to restart PipeWire/WirePlumber: {e}");
        }
    }

    // 6. Enable & start user systemd service
    if !opts.no_service {
        println!("Enabling and starting hqplayer-soloist.service (user)...");
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()
            .await;

        let enable_status = Command::new("systemctl")
            .args(["--user", "enable", "--now", "hqplayer-soloist.service"])
            .status()
            .await
            .context("Failed to execute systemctl --user enable --now hqplayer-soloist.service")?;
        if !enable_status.success() {
            eprintln!(
                "Warning: `systemctl --user enable --now hqplayer-soloist.service` exited with {enable_status}"
            );
        }

        if let Ok(user) = std::env::var("USER") {
            if let Ok(out) = Command::new("loginctl")
                .args(["show-user", &user, "-p", "Linger"])
                .output()
                .await
            {
                let text = String::from_utf8_lossy(&out.stdout);
                if !text.contains("Linger=yes") {
                    println!(
                        "Note: Linger is not enabled. To keep Soloist running after logout, run:\n  sudo loginctl enable-linger {user}"
                    );
                }
            }
        }
    } else {
        println!("Skipped systemd user service activation (--no-service)");
    }

    // 7. Run diagnostics
    println!();
    doctor::run_doctor(&cfg).await;
    Ok(())
}
