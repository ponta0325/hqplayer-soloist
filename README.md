[English](README.md) | [日本語](README.ja.md)

# hqplayer-soloist

`hqplayer-soloist` is an all-in-one package for adding Spotify Connect to HQPlayer on Linux. It bundles audio routing, automatic Soloist updates, and service management so you can set everything up in one command after installation.

- **Guided setup**: `hqplayer-soloist init` configures the device name, stores your API key securely without leaving it in plaintext config, downloads the Soloist binary, configures PipeWire/WirePlumber, starts the user service, and runs diagnostics.
- **Automatic updates**: Keeps the Spotify Soloist binary up to date, defers restarts while audio is playing, and automatically recovers from 90-day build expiration.
- **Isolated 44.1 kHz audio routing**: Outputs native 44.1 kHz audio over ALSA Loopback without resampling, while leaving other desktop audio devices (HDMI, built-in audio, etc.) unaffected.

## Installation

### Prerequisites

- Debian/Ubuntu-based Linux with `pipewire`, `wireplumber` (0.5), `alsa-utils`, and `systemd`
- HQPlayer Embedded (`hqplayerd`)
- A Spotify Soloist API key

### Install from a `.deb` package

Download the latest `.deb` package from [GitHub Releases](https://github.com/ponta0325/hqplayer-soloist/releases), then install it:

```bash
sudo apt install ./hqplayer-soloist_0.3.0_amd64.deb
```

### Build the `.deb` package from source

```bash
./packaging/build-deb.sh
```

The package is written to `target/deb/hqplayer-soloist_0.3.0_amd64.deb`.

## Quick Start & Usage

Run the interactive setup wizard as your normal user (no `sudo` required):

```bash
hqplayer-soloist init
```

The wizard prompts for your Spotify Connect device name and API key, stores the API key via `soloist setup-api-key`, downloads the Soloist binary, restarts PipeWire/WirePlumber, sets the Loopback sink as default at volume `1.00`, enables and starts `hqplayer-soloist.service`, and runs `doctor` checks.

For non-interactive or scripted setup, pass the API key via standard input:

```bash
printf '%s\n' "$SOLOIST_API_KEY" | hqplayer-soloist init --device-name "HQPlayer" --api-key-stdin
```

Next, add the ALSA Loopback input to HQPlayer as described in [HQPlayer Input](#hqplayer-input-etchqplayerhqplayerdxml), then select **ALSA Loopback** (44.1 kHz) as the input source in the HQPlayer Web UI or Client.

### Common Commands

```bash
hqplayer-soloist status                      # Show config, Soloist binary version, and update state
hqplayer-soloist doctor                      # Run environment diagnostics
hqplayer-soloist update                      # Check for and apply Soloist updates (--force to re-download)
systemctl --user status hqplayer-soloist     # Check the user service status
journalctl --user -u hqplayer-soloist -f     # Follow service logs
```

Pass `--config <path>` to any command to use a custom configuration file.

## Configuration

### HQPlayer Input (`/etc/hqplayer/hqplayerd.xml`)

Add an ALSA Loopback input inside the `<engine>` element of `/etc/hqplayer/hqplayerd.xml`:

```bash
# 1. Stop HQPlayer before editing
sudo systemctl stop hqplayerd

# 2. Back up and edit the config
sudo cp -a /etc/hqplayer/hqplayerd.xml /etc/hqplayer/hqplayerd.xml.bak.$(date +%Y%m%d)
sudo vi /etc/hqplayer/hqplayerd.xml
```

Add the following line inside `<engine>`:

```xml
<input channels="2" device="hw:CARD=Loopback,DEV=1" format="pcm" name="ALSA Loopback" nperiods="4" period_time="100" samplerate="44100"/>
```

```bash
# 3. Ensure file ownership remains hqplayer:audio
sudo chown hqplayer:audio /etc/hqplayer/hqplayerd.xml

# 4. Restart HQPlayer
sudo systemctl start hqplayerd
```

### `hqplayer-soloist` Configuration (`config.toml`)

Configuration files are resolved in this order:

1. `--config <path>` CLI option
2. `HQP_SOLOIST_CONFIG` environment variable
3. `~/.config/hqplayer-soloist/config.toml`
4. `/etc/hqplayer-soloist/config.toml`

Default configuration (`config/config.toml.example`):

```toml
[soloist]
device_name = "HQPlayer"
# Leave api_key unset when using `hqplayer-soloist init` (recommended).
# api_key = "spak_..."
audio_device = "alsa_output.platform-snd_aloop.0.analog-stereo"
exclusive = true
initial_volume = 100
volume_normalization = "off"
volume_passthrough = true
integrator_name = "hqplayer-soloist"
data_dir = "~/.local/share/hqplayer-soloist"
cache_dir = "~/.cache/hqplayer-soloist"
cache_size_mb = 512
verbose = false

[updater]
enabled = true
binary_path = "~/.local/share/hqplayer-soloist/bin/soloist"
state_path = "~/.local/share/hqplayer-soloist/updater_state.json"
check_interval_hours = 6
cdn_base_url = "https://soloist-builds.spotifycdn.com"
defer_restart_while_playing = true

[pipewire]
enforce_volume = true
set_default_sink = true
target_volume = 1.0
```

## License

This project is licensed under the [MIT License](LICENSE).

Third-party dependency licenses and notices are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
