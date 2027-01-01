use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/hqplayer-soloist/config.toml";
pub const USER_CONFIG_REL_PATH: &str = "~/.config/hqplayer-soloist/config.toml";
pub const DEFAULT_AUDIO_DEVICE: &str = "alsa_output.platform-snd_aloop.0.analog-stereo";
pub const DEFAULT_CDN_BASE_URL: &str = "https://soloist-builds.spotifycdn.com";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub soloist: SoloistConfig,
    pub updater: UpdaterConfig,
    pub pipewire: PipeWireConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SoloistConfig {
    pub device_name: String,
    pub api_key: Option<String>,
    pub audio_device: String,
    pub exclusive: bool,
    pub initial_volume: u8,
    pub volume_normalization: String,
    pub volume_passthrough: bool,
    pub integrator_name: Option<String>,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub cache_size_mb: Option<u32>,
    pub verbose: bool,
}

impl Default for SoloistConfig {
    fn default() -> Self {
        Self {
            device_name: "HQPlayer".to_string(),
            api_key: None,
            audio_device: DEFAULT_AUDIO_DEVICE.to_string(),
            exclusive: true,
            initial_volume: 100,
            volume_normalization: "off".to_string(),
            volume_passthrough: true,
            integrator_name: Some("hqplayer-soloist".to_string()),
            data_dir: PathBuf::from("~/.local/share/hqplayer-soloist"),
            cache_dir: PathBuf::from("~/.cache/hqplayer-soloist"),
            cache_size_mb: Some(512),
            verbose: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterConfig {
    pub enabled: bool,
    pub binary_path: PathBuf,
    pub state_path: PathBuf,
    pub check_interval_hours: u64,
    pub cdn_base_url: String,
    pub defer_restart_while_playing: bool,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            binary_path: PathBuf::from("~/.local/share/hqplayer-soloist/bin/soloist"),
            state_path: PathBuf::from("~/.local/share/hqplayer-soloist/updater_state.json"),
            check_interval_hours: 6,
            cdn_base_url: DEFAULT_CDN_BASE_URL.to_string(),
            defer_restart_while_playing: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipeWireConfig {
    pub enforce_volume: bool,
    pub set_default_sink: bool,
    pub target_volume: f32,
}

impl Default for PipeWireConfig {
    fn default() -> Self {
        Self {
            enforce_volume: true,
            set_default_sink: true,
            target_volume: 1.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdaterState {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub version: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub download_url: Option<String>,
}

impl Config {
    pub fn user_config_path() -> PathBuf {
        expand_tilde(Path::new(USER_CONFIG_REL_PATH))
    }

    pub fn resolve_config_path(cli_path: Option<&Path>) -> PathBuf {
        if let Some(path) = cli_path {
            return expand_tilde(path);
        }
        if let Ok(env_path) = std::env::var("HQP_SOLOIST_CONFIG") {
            if !env_path.trim().is_empty() {
                return expand_tilde(Path::new(&env_path));
            }
        }
        let user_path = Self::user_config_path();
        if user_path.exists() {
            return user_path;
        }
        let system_path = PathBuf::from(DEFAULT_CONFIG_PATH);
        if system_path.exists() {
            return system_path;
        }
        user_path
    }

    pub fn resolve_write_config_path(cli_path: Option<&Path>) -> PathBuf {
        let env_path = std::env::var("HQP_SOLOIST_CONFIG").ok();
        resolve_write_config_path_with(cli_path, env_path.as_deref(), Self::user_config_path())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut cfg = if path.exists() {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("Failed to read config file {}", path.display()))?;
            toml::from_str::<Config>(&raw)
                .with_context(|| format!("Failed to parse TOML config {}", path.display()))?
        } else {
            tracing::warn!(
                "Config file {} not found; using built-in defaults",
                path.display()
            );
            Config::default()
        };
        cfg.expand_paths();
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create directory {}", parent.display()))?;
        }
        let body = toml::to_string_pretty(self).context("Failed to serialize config as TOML")?;
        std::fs::write(path, body)
            .with_context(|| format!("Failed to write config file {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn expand_paths(&mut self) {
        self.soloist.data_dir = expand_tilde(&self.soloist.data_dir);
        self.soloist.cache_dir = expand_tilde(&self.soloist.cache_dir);
        self.updater.binary_path = expand_tilde(&self.updater.binary_path);
        self.updater.state_path = expand_tilde(&self.updater.state_path);
    }
}

impl UpdaterState {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create directory {}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self)?;
        std::fs::write(path, body)
            .with_context(|| format!("Failed to write updater state {}", path.display()))?;
        Ok(())
    }
}

fn resolve_write_config_path_with(
    cli_path: Option<&Path>,
    env_path: Option<&str>,
    user_path: PathBuf,
) -> PathBuf {
    if let Some(path) = cli_path {
        return expand_tilde(path);
    }
    if let Some(env_path) = env_path {
        if !env_path.trim().is_empty() {
            return expand_tilde(Path::new(env_path));
        }
    }
    user_path
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_full_config_toml() {
        let sample = r#"
[soloist]
device_name = "LivingRoomHQP"
audio_device = "alsa_output.platform-snd_aloop.0.analog-stereo"
exclusive = true
initial_volume = 100
volume_normalization = "off"
volume_passthrough = true

[updater]
enabled = true
check_interval_hours = 12
defer_restart_while_playing = true

[pipewire]
enforce_volume = true
set_default_sink = true
target_volume = 1.0
"#;
        let cfg: Config = toml::from_str(sample).expect("config should parse");
        assert_eq!(cfg.soloist.device_name, "LivingRoomHQP");
        assert!(cfg.soloist.exclusive);
        assert_eq!(cfg.soloist.volume_normalization, "off");
        assert_eq!(cfg.updater.check_interval_hours, 12);
        assert!(cfg.pipewire.enforce_volume);
    }

    #[test]
    fn test_parse_empty_config_uses_defaults() {
        let cfg: Config = toml::from_str("").expect("empty config should use defaults");
        assert_eq!(cfg.soloist.device_name, "HQPlayer");
        assert_eq!(cfg.soloist.audio_device, DEFAULT_AUDIO_DEVICE);
        assert!(cfg.updater.enabled);
    }

    #[test]
    fn test_expand_tilde() {
        std::env::set_var("HOME", "/tmp/test-home");
        assert_eq!(
            expand_tilde(Path::new("~/.local/share/hqplayer-soloist")),
            PathBuf::from("/tmp/test-home/.local/share/hqplayer-soloist")
        );
        assert_eq!(
            expand_tilde(Path::new("/etc/hqplayer-soloist/config.toml")),
            PathBuf::from("/etc/hqplayer-soloist/config.toml")
        );
    }

    #[test]
    fn test_resolve_config_path_cli_override() {
        let resolved = Config::resolve_config_path(Some(Path::new("/tmp/custom-config.toml")));
        assert_eq!(resolved, PathBuf::from("/tmp/custom-config.toml"));
    }

    #[test]
    fn test_resolve_write_config_path_defaults_to_user_path() {
        let user_path = PathBuf::from("/tmp/test-home/.config/hqplayer-soloist/config.toml");
        let resolved = resolve_write_config_path_with(None, None, user_path.clone());
        assert_eq!(resolved, user_path);

        let resolved_blank_env =
            resolve_write_config_path_with(None, Some("   "), user_path.clone());
        assert_eq!(resolved_blank_env, user_path);
    }

    #[test]
    fn test_resolve_write_config_path_cli_override() {
        let user_path = PathBuf::from("/tmp/test-home/.config/hqplayer-soloist/config.toml");
        let resolved = resolve_write_config_path_with(
            Some(Path::new("/tmp/custom-write.toml")),
            Some("/tmp/env-write.toml"),
            user_path,
        );
        assert_eq!(resolved, PathBuf::from("/tmp/custom-write.toml"));
    }

    #[test]
    fn test_resolve_write_config_path_env_override() {
        let user_path = PathBuf::from("/tmp/test-home/.config/hqplayer-soloist/config.toml");
        let resolved =
            resolve_write_config_path_with(None, Some("/tmp/env-write.toml"), user_path);
        assert_eq!(resolved, PathBuf::from("/tmp/env-write.toml"));
    }
}
