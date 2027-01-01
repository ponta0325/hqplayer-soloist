use futures_util::StreamExt;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, RwLock};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Default)]
pub struct PlaybackStatus {
    pub is_playing: bool,
    pub audio_quality: Option<String>,
    pub track: Option<String>,
    pub ws_connected: bool,
}

pub type SharedPlaybackStatus = Arc<RwLock<PlaybackStatus>>;

pub fn parse_playback_event(text: &str) -> Option<(Option<bool>, Option<String>, Option<String>)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let event = v
        .get("event")
        .or_else(|| v.get("type"))
        .and_then(|e| e.as_str())
        .unwrap_or("");

    let data = v.get("data").unwrap_or(&v);

    let is_playing = data
        .get("is_playing")
        .and_then(|b| b.as_bool())
        .or_else(|| data.get("playing").and_then(|b| b.as_bool()))
        .or_else(|| {
            data.get("paused")
                .and_then(|b| b.as_bool())
                .map(|paused| !paused)
        })
        .or_else(|| {
            data.get("status")
                .or_else(|| data.get("state"))
                .and_then(|s| s.as_str())
                .and_then(|s| match s.to_ascii_lowercase().as_str() {
                    "playing" => Some(true),
                    "paused" | "stopped" | "idle" | "inactive" | "none" => Some(false),
                    _ => None,
                })
        })
        .or_else(|| {
            if event == "auth_state" && data.get("is_active").and_then(|b| b.as_bool()) == Some(false) {
                Some(false)
            } else {
                None
            }
        });

    let audio_quality = data.get("audio_quality").map(|aq| {
        if let Some(s) = aq.as_str() {
            s.to_string()
        } else {
            aq.to_string()
        }
    });

    let track = data
        .get("item")
        .or_else(|| data.get("track"))
        .and_then(|t| {
            let name = t
                .get("decorations")
                .and_then(|d| d.get("identity"))
                .and_then(|id| id.get("name"))
                .or_else(|| t.get("name"))
                .or_else(|| t.get("title"))?
                .as_str()?;
            Some(name.to_string())
        });

    if event.contains("playback")
        || is_playing.is_some()
        || audio_quality.is_some()
        || track.is_some()
    {
        Some((is_playing, audio_quality, track))
    } else {
        None
    }
}

pub fn spawn_ws_monitor(
    data_dir: PathBuf,
    status: SharedPlaybackStatus,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let port_file = data_dir.join("ws.port");

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let port_opt = match tokio::fs::read_to_string(&port_file).await {
                Ok(raw) => raw.trim().parse::<u16>().ok(),
                Err(_) => None,
            };

            let Some(port) = port_opt else {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                    _ = shutdown_rx.changed() => break,
                }
            };

            let url = format!("ws://127.0.0.1:{port}");
            let connect_res = connect_async(&url).await;
            let (mut ws_stream, _) = match connect_res {
                Ok(ok) => ok,
                Err(_) => {
                    status.write().await.ws_connected = false;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
                        _ = shutdown_rx.changed() => break,
                    }
                }
            };

            tracing::info!("Connected to Soloist WebSocket API at {url}");
            status.write().await.ws_connected = true;

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            return;
                        }
                    }
                    msg_opt = ws_stream.next() => {
                        match msg_opt {
                            Some(Ok(Message::Text(text))) => {
                                if let Some((playing_opt, quality_opt, track_opt)) = parse_playback_event(&text) {
                                    let mut guard = status.write().await;
                                    let prev_playing = guard.is_playing;
                                    let prev_quality = guard.audio_quality.clone();
                                    if let Some(p) = playing_opt {
                                        guard.is_playing = p;
                                    }
                                    if let Some(ref q) = quality_opt {
                                        guard.audio_quality = Some(q.clone());
                                    }
                                    if let Some(ref t) = track_opt {
                                        guard.track = Some(t.clone());
                                    }
                                    if prev_playing != guard.is_playing || prev_quality != guard.audio_quality {
                                        tracing::info!(
                                            is_playing = guard.is_playing,
                                            audio_quality = ?guard.audio_quality,
                                            track = ?guard.track,
                                            "Soloist playback state updated"
                                        );
                                    }
                                }
                            }
                            Some(Ok(_)) => {}
                            Some(Err(err)) => {
                                tracing::debug!("WebSocket read error: {err}");
                                break;
                            }
                            None => {
                                tracing::debug!("WebSocket stream closed");
                                break;
                            }
                        }
                    }
                }
            }

            {
                let mut guard = status.write().await;
                guard.ws_connected = false;
                guard.is_playing = false;
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_playback_state_with_audio_quality() {
        let json = r#"{
            "event": "playback_state",
            "data": {
                "is_playing": true,
                "audio_quality": { "tier": "LOSSLESS", "bit_depth": 24, "sample_rate": 44100 },
                "track": { "name": "Test Track" }
            }
        }"#;
        let parsed = parse_playback_event(json).expect("should parse playback_state");
        assert_eq!(parsed.0, Some(true));
        assert!(parsed.1.unwrap().contains("LOSSLESS"));
        assert_eq!(parsed.2.as_deref(), Some("Test Track"));
    }

    #[test]
    fn test_parse_paused_event() {
        let json = r#"{"type": "playback_state", "paused": true}"#;
        let parsed = parse_playback_event(json).expect("should parse paused");
        assert_eq!(parsed.0, Some(false));
    }

    #[test]
    fn test_parse_state_string() {
        let json = r#"{"event": "playback_state", "state": "stopped"}"#;
        let parsed = parse_playback_event(json).expect("should parse state");
        assert_eq!(parsed.0, Some(false));
    }

    #[test]
    fn test_parse_real_soloist_playback_state_playing() {
        let json = r#"{
            "type": "playback_state",
            "status": "playing",
            "item": {
                "uri": "spotify:track:55zJIPPOOaGmbopL6y78HV",
                "entity_type": "track",
                "decorations": {
                    "identity": {
                        "name": "Full Moon Full Life"
                    }
                }
            },
            "audio_quality": { "tier": "lossless", "source_bit_depth": 16 },
            "is_active": true
        }"#;
        let parsed = parse_playback_event(json).expect("should parse real playback_state");
        assert_eq!(parsed.0, Some(true));
        assert!(parsed.1.unwrap().contains("lossless"));
        assert_eq!(parsed.2.as_deref(), Some("Full Moon Full Life"));
    }

    #[test]
    fn test_parse_real_soloist_status_paused_and_stopped() {
        let paused = r#"{"type": "playback_state", "status": "paused"}"#;
        assert_eq!(parse_playback_event(paused).unwrap().0, Some(false));

        let stopped = r#"{"type": "playback_state", "status": "stopped"}"#;
        assert_eq!(parse_playback_event(stopped).unwrap().0, Some(false));
    }

    #[test]
    fn test_parse_auth_state_inactive() {
        let json = r#"{"type":"auth_state","logged_in":true,"is_active":false,"device_name":"HQPlayer"}"#;
        let parsed = parse_playback_event(json).expect("should parse inactive auth_state");
        assert_eq!(parsed.0, Some(false));
    }
}
