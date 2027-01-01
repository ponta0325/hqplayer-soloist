#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

PKG_NAME="hqplayer-soloist"
PKG_VERSION="$(grep -m1 '^version = ' Cargo.toml | sed 's/version = "\(.*\)"/\1/')"
ARCH="$(dpkg --print-architecture)"
STAGE_DIR="$ROOT_DIR/target/deb-stage/${PKG_NAME}_${PKG_VERSION}_${ARCH}"
OUT_DIR="$ROOT_DIR/target/deb"
OUT_DEB="${OUT_DIR}/${PKG_NAME}_${PKG_VERSION}_${ARCH}.deb"

echo "==> Building release binary"
cargo build --release

echo "==> Preparing package staging tree: $STAGE_DIR"
rm -rf "$STAGE_DIR"
mkdir -p \
  "$STAGE_DIR/DEBIAN" \
  "$STAGE_DIR/usr/bin" \
  "$STAGE_DIR/etc/hqplayer-soloist" \
  "$STAGE_DIR/etc/modules-load.d" \
  "$STAGE_DIR/etc/pipewire/pipewire.conf.d" \
  "$STAGE_DIR/etc/wireplumber/wireplumber.conf.d" \
  "$STAGE_DIR/usr/lib/systemd/user" \
  "$STAGE_DIR/usr/share/doc/${PKG_NAME}" \
  "$OUT_DIR"

install -m 755 "$ROOT_DIR/target/release/${PKG_NAME}" "$STAGE_DIR/usr/bin/${PKG_NAME}"
install -m 644 "$ROOT_DIR/config/config.toml.example" "$STAGE_DIR/etc/hqplayer-soloist/config.toml"
install -m 644 "$ROOT_DIR/config/hqplayer-soloist-aloop.conf" "$STAGE_DIR/etc/modules-load.d/hqplayer-soloist-aloop.conf"
install -m 644 "$ROOT_DIR/config/51-hqplayer-soloist-rates.conf" "$STAGE_DIR/etc/pipewire/pipewire.conf.d/51-hqplayer-soloist-rates.conf"
install -m 644 "$ROOT_DIR/config/51-hqplayer-soloist-loopback.conf" "$STAGE_DIR/etc/wireplumber/wireplumber.conf.d/51-hqplayer-soloist-loopback.conf"
install -m 644 "$ROOT_DIR/config/hqplayer-soloist.service" "$STAGE_DIR/usr/lib/systemd/user/hqplayer-soloist.service"
install -m 644 "$ROOT_DIR/README.md" "$STAGE_DIR/usr/share/doc/${PKG_NAME}/README.md"

cat > "$STAGE_DIR/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${PKG_VERSION}
Section: sound
Priority: optional
Architecture: ${ARCH}
Depends: pipewire, wireplumber, alsa-utils, systemd
Maintainer: ponta0325 <ponta0325@users.noreply.github.com>
Description: Spotify Soloist supervisor and auto-updater for HQPlayer
 Single-package client bundling ALSA Loopback (snd-aloop), WirePlumber 0.5
 SPA-JSON rules (per-node 44.1kHz Loopback pinning), a systemd user service,
 an interactive CLI setup wizard (hqplayer-soloist init), and a Rust supervisor
 with automatic Spotify Soloist binary updates (including immediate recovery
 on exit code 10 build expiration) and WebSocket monitoring.
EOF

cat > "$STAGE_DIR/DEBIAN/conffiles" <<EOF
/etc/hqplayer-soloist/config.toml
EOF

cat > "$STAGE_DIR/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e

if command -v modprobe >/dev/null 2>&1; then
    modprobe snd-aloop || true
fi

if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ] && command -v loginctl >/dev/null 2>&1; then
    loginctl enable-linger "$SUDO_USER" || true
fi

cat <<'MSG'
hqplayer-soloist installed.

Run the setup wizard as your normal user (no sudo required):
  hqplayer-soloist init
MSG

exit 0
EOF
chmod 755 "$STAGE_DIR/DEBIAN/postinst"

cat > "$STAGE_DIR/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
exit 0
EOF
chmod 755 "$STAGE_DIR/DEBIAN/prerm"

echo "==> Building .deb package"
dpkg-deb --build --root-owner-group "$STAGE_DIR" "$OUT_DEB"
echo "==> Built: $OUT_DEB"
