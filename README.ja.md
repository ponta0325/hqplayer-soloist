[English](README.md) | [日本語](README.ja.md)

# hqplayer-soloist

`hqplayer-soloist` は、Linux 上の HQPlayer 向け Spotify Soloist スーパーバイザ／自動アップデータです。ALSA Loopback（`snd-aloop`）、ノード単位で 44.1 kHz に固定する WirePlumber 0.5 ルール、`systemd` ユーザーサービスを 1 パッケージに同梱しており、2 コマンドで HQPlayer の Spotify Connect 環境を構築できます。

- **対話セットアップ**: `hqplayer-soloist init` でデバイス名の設定、平文を残さない API キーの安全な保存、Soloist バイナリの取得、PipeWire/WirePlumber の設定、ユーザーサービスの起動、診断を一括で実行します。
- **自動更新**: Spotify Soloist バイナリを最新の状態に保ち、再生中は再起動を保留し、90 日期限切れからの自動復旧を行います。
- **独立したオーディオルーティング**: PipeWire の `default.clock.allowed-rates` に 44.1 kHz を許可したうえで ALSA Loopback ノードのみを 44.1 kHz に固定し、グローバルの PipeWire クロックを制限せずデスクトップ兼用機の他のオーディオデバイス（HDMI、内蔵オーディオなど）に影響を与えずにネイティブ 44.1 kHz 再生を行います。

## インストール

### 前提条件

- `pipewire`、`wireplumber`（0.5）、`alsa-utils`、`systemd` を備えた Debian/Ubuntu 系 Linux
- HQPlayer Embedded（`hqplayerd`）
- Spotify Soloist の API キー

### `.deb` パッケージからのインストール

```bash
sudo apt install ./hqplayer-soloist_0.3.0_amd64.deb
```

### ソースからの `.deb` パッケージビルド

```bash
./packaging/build-deb.sh
```

パッケージは `target/deb/hqplayer-soloist_0.3.0_amd64.deb` に出力されます。

## クイックスタート・使い方

通常ユーザー権限（`sudo` 不要）で対話セットアップウィザードを実行します。

```bash
hqplayer-soloist init
```

ウィザードは Spotify Connect デバイス名と API キーの入力を求め、`soloist setup-api-key` で API キーを保存したうえで、Soloist バイナリの取得、PipeWire/WirePlumber の再起動、Loopback シンクのデフォルト設定および音量 `1.00` 設定、`hqplayer-soloist.service` の有効化・起動、`doctor` 診断を実行します。

非対話・自動化環境では、標準入力で API キーを渡せます。

```bash
printf '%s\n' "$SOLOIST_API_KEY" | hqplayer-soloist init --device-name "HQPlayer" --api-key-stdin
```

続いて [HQPlayer 側の入力設定](#hqplayer-側の入力設定-etchqplayerhqplayerdxml) の手順で HQPlayer に ALSA Loopback 入力を追加し、HQPlayer Web UI または Client の入力ソースから **ALSA Loopback**（44.1 kHz）を選択します。

### よく使うコマンド

```bash
hqplayer-soloist status                      # 設定・Soloist バイナリバージョン・更新状態を表示
hqplayer-soloist doctor                      # 環境診断を実行
hqplayer-soloist update                      # 更新チェック・適用（--force で強制再取得）
systemctl --user status hqplayer-soloist     # ユーザーサービスの稼働状態を確認
journalctl --user -u hqplayer-soloist -f     # サービスログを追跡
```

すべてのコマンドで `--config <path>` を指定すると、任意の設定ファイルを使用できます。

## 設定

### HQPlayer 側の入力設定 (`/etc/hqplayer/hqplayerd.xml`)

`/etc/hqplayer/hqplayerd.xml` の `<engine>` 要素内に ALSA Loopback 入力を追加します。

```bash
# 1. 編集前に HQPlayer を停止
sudo systemctl stop hqplayerd

# 2. バックアップを作成して編集
sudo cp -a /etc/hqplayer/hqplayerd.xml /etc/hqplayer/hqplayerd.xml.bak.$(date +%Y%m%d)
sudo vi /etc/hqplayer/hqplayerd.xml
```

`<engine>` 内に以下を追加します。

```xml
<input channels="2" device="hw:CARD=Loopback,DEV=1" format="pcm" name="ALSA Loopback" nperiods="4" period_time="100" samplerate="44100"/>
```

```bash
# 3. ファイルの所有者を hqplayer:audio のまま維持
sudo chown hqplayer:audio /etc/hqplayer/hqplayerd.xml

# 4. HQPlayer を再起動
sudo systemctl start hqplayerd
```

#### 長時間再生で途切れる場合の調整目安

長時間再生で音切れが発生する場合は、`hqplayerd.xml` の `<engine>` で以下の設定を検討してください。

- `short_buffer="0"`: 非同期の `snd-aloop` 経路でバッファ余裕を確保します。
- `idle_time`: 無音で自動停止するまでのミリ秒（例: `30000` = 30 秒、`0` で自動停止なし）。
- `<log enabled="1" file="/tmp/hqplayerd.log"/>`: 問題切り分け時のみ一時的に有効化します。

### `hqplayer-soloist` の設定 (`config.toml`)

設定ファイルは以下の順序で解決されます。

1. `--config <path>` CLI オプション
2. `HQP_SOLOIST_CONFIG` 環境変数
3. `~/.config/hqplayer-soloist/config.toml`
4. `/etc/hqplayer-soloist/config.toml`

デフォルト設定（`config/config.toml.example`）:

```toml
[soloist]
device_name = "HQPlayer"
# `hqplayer-soloist init` を使う場合は api_key を未設定のままにすることを推奨します。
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

## ライセンス

このプロジェクトは [MIT License](LICENSE) の下で公開されています。

サードパーティ依存クレートのライセンスおよび著作権表示は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) に記載しています。
