mod config;
mod doctor;
mod init;
mod supervisor;
mod updater;
mod ws;

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::{Config, UpdaterState};
use std::path::PathBuf;
use updater::UpdateOutcome;

#[derive(Parser, Debug)]
#[command(
    name = "hqplayer-soloist",
    version,
    about = "Spotify Soloist supervisor, auto-updater, and PipeWire/ALSA Loopback client for HQPlayer"
)]
struct Cli {
    /// Path to TOML configuration file
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Interactive setup wizard (saves API key securely, configures PipeWire, starts user service)
    Init {
        /// Spotify Connect device name
        #[arg(long)]
        device_name: Option<String>,
        /// Read API key from stdin (for automation/scripting)
        #[arg(long)]
        api_key_stdin: bool,
        /// Skip API key prompt/storage
        #[arg(long)]
        skip_api_key: bool,
        /// Do not enable or start the systemd user service
        #[arg(long)]
        no_service: bool,
    },
    /// Run Soloist supervisor with auto-update and WebSocket playback monitoring
    Run,
    /// Check Spotify CDN and update the managed Soloist binary
    Update {
        /// Force download even if ETag matches
        #[arg(long)]
        force: bool,
    },
    /// Show current configuration, managed binary version, and updater state
    Status,
    /// Generate or update the configuration file
    Setup {
        #[arg(long)]
        device_name: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
    },
    /// Diagnose snd-aloop, PipeWire, WirePlumber 0.5, Soloist, and HQPlayer integration
    Doctor,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let config_path = Config::resolve_config_path(cli.config.as_deref());

    match cli.command {
        Commands::Init {
            device_name,
            api_key_stdin,
            skip_api_key,
            no_service,
        } => {
            let write_config_path = Config::resolve_write_config_path(cli.config.as_deref());
            init::run_init(
                &config_path,
                &write_config_path,
                init::InitOptions {
                    device_name,
                    api_key_stdin,
                    skip_api_key,
                    no_service,
                },
            )
            .await?;
        }
        Commands::Run => {
            let cfg = Config::load(&config_path)?;
            supervisor::run_supervisor(cfg).await?;
        }
        Commands::Update { force } => {
            let cfg = Config::load(&config_path)?;
            match updater::check_and_stage_update(&cfg, force).await? {
                UpdateOutcome::UpToDate { version } => {
                    println!(
                        "Soloist is up to date ({})",
                        version.unwrap_or_else(|| "unknown version".to_string())
                    );
                }
                UpdateOutcome::Staged(staged) => {
                    updater::commit_staged_update(&cfg, &staged).await?;
                    println!(
                        "Updated Soloist to {} at {}",
                        staged.version,
                        cfg.updater.binary_path.display()
                    );
                }
            }
        }
        Commands::Status => {
            let cfg = Config::load(&config_path)?;
            let state = UpdaterState::load(&cfg.updater.state_path);
            println!("Config file:      {}", config_path.display());
            println!("Device name:      {}", cfg.soloist.device_name);
            println!("Audio device:     {}", cfg.soloist.audio_device);
            println!("Exclusive:        {}", cfg.soloist.exclusive);
            println!("Normalization:    {}", cfg.soloist.volume_normalization);
            println!("Vol passthrough:  {}", cfg.soloist.volume_passthrough);
            println!("Binary path:      {}", cfg.updater.binary_path.display());
            if cfg.updater.binary_path.exists() {
                match updater::query_binary_version(&cfg.updater.binary_path).await {
                    Ok(v) => println!("Binary version:   {v}"),
                    Err(e) => println!("Binary version:   ERROR ({e})"),
                }
            } else {
                println!("Binary version:   (not installed yet)");
            }
            println!(
                "Updater state:    etag={:?} updated_at={:?}",
                state.etag, state.updated_at
            );
            println!(
                "Update URL:       {}",
                updater::download_url(&cfg).unwrap_or_else(|e| format!("ERROR: {e}"))
            );
        }
        Commands::Setup {
            device_name,
            api_key,
        } => {
            let write_config_path = Config::resolve_write_config_path(cli.config.as_deref());
            let mut cfg = Config::load(&config_path)?;
            if let Some(name) = device_name {
                cfg.soloist.device_name = name;
            }
            if let Some(key) = api_key {
                cfg.soloist.api_key = Some(key);
            }
            cfg.save(&write_config_path)?;
            println!("Saved configuration to {}", write_config_path.display());
        }
        Commands::Doctor => {
            let cfg = Config::load(&config_path)?;
            doctor::run_doctor(&cfg).await;
        }
    }

    Ok(())
}
