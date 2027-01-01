use crate::config::{expand_tilde, Config};
use crate::supervisor::find_wpctl_sink_id;
use crate::updater::query_binary_version;
use std::path::Path;
use tokio::process::Command;

pub async fn run_doctor(cfg: &Config) {
    println!("=== hqplayer-soloist doctor ===");
    let mut warns = 0usize;
    let mut fails = 0usize;

    // 1. snd-aloop loaded
    match tokio::fs::read_to_string("/proc/asound/cards").await {
        Ok(cards) if cards.contains("Loopback") => {
            println!("[OK]   ALSA snd-aloop Loopback card is loaded");
        }
        Ok(_) => {
            println!("[FAIL] ALSA Loopback card not found in /proc/asound/cards (try: sudo modprobe snd-aloop)");
            fails += 1;
        }
        Err(e) => {
            println!("[WARN] Could not read /proc/asound/cards: {e}");
            warns += 1;
        }
    }

    // 2. Legacy PipeWire full copy
    let legacy_pw = expand_tilde(Path::new("~/.config/pipewire/pipewire.conf"));
    if legacy_pw.exists() {
        println!(
            "[WARN] Legacy full PipeWire config found at {} (overrides system defaults)",
            legacy_pw.display()
        );
        warns += 1;
    } else {
        println!("[OK]   No legacy ~/.config/pipewire/pipewire.conf override");
    }

    // 3. WirePlumber 0.5 config
    let legacy_wp = expand_tilde(Path::new("~/.config/wireplumber/main.lua.d"));
    if legacy_wp.exists() {
        println!(
            "[WARN] Legacy WirePlumber 0.4 Lua directory found at {} (ignored by WirePlumber 0.5)",
            legacy_wp.display()
        );
        warns += 1;
    } else {
        println!("[OK]   No legacy ~/.config/wireplumber/main.lua.d directory");
    }

    let wp_dropins = [
        Path::new("/etc/wireplumber/wireplumber.conf.d/51-hqplayer-soloist-loopback.conf")
            .to_path_buf(),
        expand_tilde(Path::new("~/.config/wireplumber/wireplumber.conf.d/51-alsa-loopback.conf")),
    ];
    if let Some(found) = wp_dropins.iter().find(|p| p.exists()) {
        println!("[OK]   WirePlumber 0.5 SPA-JSON rule found: {}", found.display());
    } else {
        println!("[WARN] No WirePlumber 0.5 Loopback SPA-JSON rule found");
        warns += 1;
    }

    // 4. PipeWire live sink inspection
    if let Ok(out) = Command::new("pw-metadata")
        .args(["-n", "settings"])
        .output()
        .await
    {
        let text = String::from_utf8_lossy(&out.stdout);
        match clock_allowed_rates_includes_44100(&text) {
            Some(true) => {
                println!("[OK]   PipeWire clock.allowed-rates includes 44100 Hz (native 44.1 kHz graph clock)");
            }
            Some(false) => {
                println!("[WARN] PipeWire clock.allowed-rates excludes 44100 Hz (44.1 -> 48 -> 44.1 kHz resampling may occur)");
                warns += 1;
            }
            None => {}
        }
    }

    if let Some(sink_id) = find_wpctl_sink_id(&cfg.soloist.audio_device).await {
        println!(
            "[OK]   PipeWire sink {} found (id={sink_id})",
            cfg.soloist.audio_device
        );
        if let Ok(out) = Command::new("wpctl").args(["inspect", &sink_id]).output().await {
            let text = String::from_utf8_lossy(&out.stdout);
            for (label, needle) in [
                ("api.alsa.disable-mmap = true", "api.alsa.disable-mmap = \"true\""),
                ("audio.format = S32LE", "audio.format = \"S32LE\""),
                ("audio.rate = 44100", "audio.rate = \"44100\""),
                (
                    "session.suspend-timeout-seconds = 0",
                    "session.suspend-timeout-seconds = \"0\"",
                ),
            ] {
                if text.contains(needle) {
                    println!("[OK]   Sink property: {label}");
                } else {
                    println!("[WARN] Missing sink property: {label}");
                    warns += 1;
                }
            }
        }
    } else {
        println!(
            "[FAIL] PipeWire sink {} not found",
            cfg.soloist.audio_device
        );
        fails += 1;
    }

    // Loopback capture node should be disabled
    if find_wpctl_sink_id("alsa_input.platform-snd_aloop.0.analog-stereo")
        .await
        .is_some()
    {
        println!("[WARN] alsa_input.platform-snd_aloop.0.analog-stereo is still active in PipeWire");
        warns += 1;
    } else {
        println!("[OK]   Loopback capture node is disabled in PipeWire (dedicated to HQPlayer)");
    }

    // 5. Soloist binary check
    if cfg.updater.binary_path.exists() {
        match query_binary_version(&cfg.updater.binary_path).await {
            Ok(v) => println!(
                "[OK]   Managed soloist binary: {} ({v})",
                cfg.updater.binary_path.display()
            ),
            Err(e) => {
                println!(
                    "[FAIL] Managed soloist binary invalid at {}: {e}",
                    cfg.updater.binary_path.display()
                );
                fails += 1;
            }
        }
    } else if Path::new("/usr/local/bin/soloist").exists() {
        match query_binary_version(Path::new("/usr/local/bin/soloist")).await {
            Ok(v) => println!(
                "[WARN] Managed binary {} missing (will auto-download on run); system /usr/local/bin/soloist present ({v})",
                cfg.updater.binary_path.display()
            ),
            Err(_) => {
                println!(
                    "[WARN] Managed binary {} missing (will auto-download on run)",
                    cfg.updater.binary_path.display()
                );
            }
        }
        warns += 1;
    } else {
        println!(
            "[WARN] Soloist binary not yet downloaded at {} (run `hqplayer-soloist update`)",
            cfg.updater.binary_path.display()
        );
        warns += 1;
    }

    // 6. HQPlayer config check
    let hqp_xml = Path::new("/etc/hqplayer/hqplayerd.xml");
    if hqp_xml.exists() {
        match tokio::fs::read_to_string(hqp_xml).await {
            Ok(content) => {
                let has_card = content.contains("hw:CARD=Loopback,DEV=1");
                let has_short = content.contains("hw:Loopback,1");
                if has_card || has_short {
                    if has_card {
                        println!("[OK]   HQPlayer config has ALSA Loopback input (hw:CARD=Loopback,DEV=1)");
                    } else {
                        println!("[OK]   HQPlayer config has ALSA Loopback input (hw:Loopback,1)");
                        println!("       Tip: hw:CARD=Loopback,DEV=1 is safer across card index changes.");
                    }
                    let input_has_period = content
                        .lines()
                        .any(|line| {
                            line.contains("<input")
                                && (line.contains("Loopback,1") || line.contains("CARD=Loopback,DEV=1"))
                                && line.contains("period_time=")
                        });
                    if !input_has_period {
                        println!(
                            "[WARN] HQPlayer Loopback <input> is missing period_time (recommended: period_time=\"100\" nperiods=\"4\")"
                        );
                        warns += 1;
                    }
                } else {
                    println!("[WARN] /etc/hqplayer/hqplayerd.xml does not contain an ALSA Loopback <input>");
                    println!("       Add inside <engine>:");
                    println!("       <input channels=\"2\" device=\"hw:CARD=Loopback,DEV=1\" format=\"pcm\" name=\"ALSA Loopback\" nperiods=\"4\" period_time=\"100\" samplerate=\"44100\"/>");
                    warns += 1;
                }
            }
            Err(e) => {
                println!("[WARN] Could not read {}: {e}", hqp_xml.display());
                warns += 1;
            }
        }
    } else {
        println!("[WARN] /etc/hqplayer/hqplayerd.xml not found (ignore if HQPlayer runs elsewhere)");
        warns += 1;
    }

    println!("Summary: {fails} failed, {warns} warning(s)");
}

fn clock_allowed_rates_includes_44100(output: &str) -> Option<bool> {
    let line = output
        .lines()
        .find(|line| line.contains("key:'clock.allowed-rates'"))?;
    let start = line.find("value:'")? + "value:'".len();
    let rest = &line[start..];
    let end = rest.find('\'')?;
    let value = &rest[..end];
    let found = value
        .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | ','))
        .any(|token| token == "44100");
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clock_allowed_rates_excludes_44100() {
        let sample = "update: id:0 key:'clock.allowed-rates' value:'[ 48000 ]' type:''\n";
        assert_eq!(clock_allowed_rates_includes_44100(sample), Some(false));
    }

    #[test]
    fn test_clock_allowed_rates_includes_44100() {
        let sample = "update: id:0 key:'clock.allowed-rates' value:'[ 44100 48000 88200 96000 176400 192000 ]' type:''\n";
        assert_eq!(clock_allowed_rates_includes_44100(sample), Some(true));
    }

    #[test]
    fn test_clock_allowed_rates_missing_key() {
        let sample = "update: id:0 key:'clock.rate' value:'48000' type:''\n";
        assert_eq!(clock_allowed_rates_includes_44100(sample), None);
    }
}
