#!/bin/sh
# SotF Systemwide Linux installer (daemon + tray UI + sotf-ctl CLI)
#
# Usage:
#   ./install.sh [options]
#
# Options:
#   --user           Install for the current user under ~/.local (default)
#   --system         Install system-wide under /usr/local (requires root)
#   --prefix <dir>   Install binaries/icons/docs under <dir> (implies --user unless root)
#   --no-start       Install files without enabling/starting the daemon or tray UI
#   --uninstall      Stop services and remove installed files
#   -h, --help       Show this help message
set -eu

MODE="user"
PREFIX=""
START_SERVICES=1
UNINSTALL=0
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SINK_CONF="10-sotf-virtual-sink.conf"
SERVICE_NAME="sotf-daemon.service"
TRAY_DESKTOP="sotf-tray.desktop"
ICON_NAME="sotf-systemwide.png"

usage() {
    cat <<'EOF'
SotF Systemwide Linux Installer

Usage:
  ./install.sh [options]

Options:
  --user           Install for the current user under ~/.local (default)
  --system         Install system-wide under /usr/local (requires root)
  --prefix <dir>   Custom install prefix (default: ~/.local for --user, /usr/local for --system)
  --no-start       Deploy files only; do not enable/start systemd service or tray UI
  --uninstall      Stop daemon/tray and remove installed files
  -h, --help       Show this help message
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --user)
            MODE="user"
            shift
            ;;
        --system)
            MODE="system"
            shift
            ;;
        --prefix)
            if [ $# -lt 2 ] || [ -z "$2" ]; then
                echo "Error: --prefix requires a directory path" >&2
                exit 2
            fi
            PREFIX="$2"
            shift 2
            ;;
        --no-start)
            START_SERVICES=0
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

# Auto-select system mode when invoked as root without an explicit --prefix.
if [ "$(id -u)" -eq 0 ] && [ "$MODE" = "user" ] && [ -z "$PREFIX" ]; then
    MODE="system"
fi

if [ "$MODE" = "system" ]; then
    if [ "$(id -u)" -ne 0 ]; then
        echo "Error: --system requires root privileges (re-run with sudo)" >&2
        exit 1
    fi
    PREFIX="${PREFIX:-/usr/local}"
    BIN_DIR="$PREFIX/bin"
    UNIT_DIR="/usr/lib/systemd/user"
    PW_CONF_DIR="/usr/share/pipewire/pipewire.conf.d"
    APPS_DIR="$PREFIX/share/applications"
    AUTOSTART_DIR="/etc/xdg/autostart"
    ICON_DIR="$PREFIX/share/icons/hicolor/256x256/apps"
    DOC_DIR="$PREFIX/share/doc/sotf-systemwide"
else
    XDG_CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
    XDG_DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
    PREFIX="${PREFIX:-$HOME/.local}"
    BIN_DIR="$PREFIX/bin"
    UNIT_DIR="$XDG_CONFIG/systemd/user"
    PW_CONF_DIR="$XDG_CONFIG/pipewire/pipewire.conf.d"
    APPS_DIR="$XDG_DATA/applications"
    AUTOSTART_DIR="$XDG_CONFIG/autostart"
    ICON_DIR="$XDG_DATA/icons/hicolor/256x256/apps"
    DOC_DIR="$XDG_DATA/doc/sotf-systemwide"
fi

have_user_systemd() {
    [ "$(id -u)" -ne 0 ] && command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1
}

if [ "$UNINSTALL" -eq 1 ]; then
    if have_user_systemd; then
        systemctl --user disable --now "$SERVICE_NAME" 2>/dev/null || true
    fi
    if command -v pkill >/dev/null 2>&1 && [ "$(id -u)" -ne 0 ]; then
        pkill -x sotf-tray 2>/dev/null || true
    fi

    rm -f "$UNIT_DIR/$SERVICE_NAME"
    rm -f "$BIN_DIR/sotf-daemon" "$BIN_DIR/sotf-ctl" "$BIN_DIR/sotf-tray" "$BIN_DIR/sotf-external-plugin-worker"
    rm -f "$APPS_DIR/$TRAY_DESKTOP" "$AUTOSTART_DIR/$TRAY_DESKTOP"
    rm -f "$ICON_DIR/$ICON_NAME"
    rm -rf "$DOC_DIR"

    # Remove the virtual-sink drop-in only if it is still unmodified (exact match
    # or carrying the unmodified installer marker when no reference copy exists).
    if [ -f "$PW_CONF_DIR/$SINK_CONF" ]; then
        if [ -f "$SCRIPT_DIR/$SINK_CONF" ] && cmp -s "$PW_CONF_DIR/$SINK_CONF" "$SCRIPT_DIR/$SINK_CONF"; then
            rm -f "$PW_CONF_DIR/$SINK_CONF"
            echo "Removed $PW_CONF_DIR/$SINK_CONF (restart PipeWire to drop the virtual sink)."
        fi
    fi

    if have_user_systemd; then
        systemctl --user daemon-reload 2>/dev/null || true
    fi

    echo "SotF Systemwide uninstalled ($MODE)."
    exit 0
fi

# Verify required payload binaries exist before touching destination paths.
for req in sotf-daemon sotf-ctl sotf-tray "$SERVICE_NAME" "$SINK_CONF"; do
    if [ ! -f "$SCRIPT_DIR/$req" ]; then
        echo "Error: missing payload file '$req' in $SCRIPT_DIR" >&2
        exit 1
    fi
done

mkdir -p "$BIN_DIR" "$UNIT_DIR" "$PW_CONF_DIR" "$APPS_DIR" "$AUTOSTART_DIR" "$ICON_DIR" "$DOC_DIR"

# Install binaries (daemon, CLI, tray UI, optional external-plugin worker).
install -m 755 "$SCRIPT_DIR/sotf-daemon" "$BIN_DIR/sotf-daemon"
install -m 755 "$SCRIPT_DIR/sotf-ctl" "$BIN_DIR/sotf-ctl"
install -m 755 "$SCRIPT_DIR/sotf-tray" "$BIN_DIR/sotf-tray"
if [ -f "$SCRIPT_DIR/sotf-external-plugin-worker" ]; then
    install -m 755 "$SCRIPT_DIR/sotf-external-plugin-worker" "$BIN_DIR/sotf-external-plugin-worker"
fi

# Install systemd user service pointing at the deployed sotf-daemon binary.
sed "s|^ExecStart=.*|ExecStart=$BIN_DIR/sotf-daemon|" \
    "$SCRIPT_DIR/$SERVICE_NAME" > "$UNIT_DIR/$SERVICE_NAME"
chmod 644 "$UNIT_DIR/$SERVICE_NAME"

# Install PipeWire virtual sink drop-in.
install -m 644 "$SCRIPT_DIR/$SINK_CONF" "$PW_CONF_DIR/$SINK_CONF"

# Install tray desktop entry (applications menu + XDG autostart) and icon.
if [ -f "$SCRIPT_DIR/$TRAY_DESKTOP" ]; then
    sed "s|^Exec=.*|Exec=$BIN_DIR/sotf-tray|" \
        "$SCRIPT_DIR/$TRAY_DESKTOP" > "$APPS_DIR/$TRAY_DESKTOP"
    chmod 644 "$APPS_DIR/$TRAY_DESKTOP"
    cp "$APPS_DIR/$TRAY_DESKTOP" "$AUTOSTART_DIR/$TRAY_DESKTOP"
    chmod 644 "$AUTOSTART_DIR/$TRAY_DESKTOP"
fi
if [ -f "$SCRIPT_DIR/sotf-daemon.png" ]; then
    install -m 644 "$SCRIPT_DIR/sotf-daemon.png" "$ICON_DIR/$ICON_NAME"
fi

# Install third-party notices when present.
if [ -d "$SCRIPT_DIR/share/doc/sotf" ]; then
    cp -R "$SCRIPT_DIR/share/doc/sotf/." "$DOC_DIR/"
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" 2>/dev/null || true
fi

echo "Installed SotF Systemwide ($MODE):"
echo "  Daemon:   $BIN_DIR/sotf-daemon"
echo "  CLI:      $BIN_DIR/sotf-ctl"
echo "  Tray UI:  $BIN_DIR/sotf-tray"
echo "  Service:  $UNIT_DIR/$SERVICE_NAME"
echo "  PipeWire: $PW_CONF_DIR/$SINK_CONF"

if [ "$START_SERVICES" -eq 1 ] && [ "$MODE" = "user" ]; then
    if have_user_systemd; then
        systemctl --user daemon-reload 2>/dev/null || true
        if systemctl --user enable --now "$SERVICE_NAME" 2>/dev/null; then
            echo "Enabled and started $SERVICE_NAME."
        else
            echo "Enable the daemon with: systemctl --user enable --now $SERVICE_NAME"
        fi
    else
        echo "Enable the daemon with: systemctl --user enable --now $SERVICE_NAME"
    fi

    # Start the tray UI in a live graphical session if not already running.
    if [ -n "${DISPLAY:-}" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; then
        if ! command -v pgrep >/dev/null 2>&1 || ! pgrep -x sotf-tray >/dev/null 2>&1; then
            nohup "$BIN_DIR/sotf-tray" >/dev/null 2>&1 &
            echo "Started sotf-tray."
        fi
    fi
elif [ "$MODE" = "system" ]; then
    echo ""
    echo "In your user session, enable the daemon and start the tray UI:"
    echo "  systemctl --user enable --now $SERVICE_NAME"
    echo "  sotf-tray &"
fi

echo ""
echo "Next steps:"
echo "  1. Activate the virtual sink (once): systemctl --user restart pipewire.service"
echo "  2. Select \"SotF Virtual\" as your system output in sound settings."
echo "  3. Configure via tray UI (sotf-tray) or CLI:"
echo "       sotf-ctl status"
echo "       sotf-ctl devices"
echo "       sotf-ctl config --output-device \"<your DAC>\" --sample-rate 48000"

case ":${PATH:-}:" in
    *":$BIN_DIR:"*) ;;
    *)
        echo ""
        echo "Note: $BIN_DIR is not in your PATH. Add it to your shell profile:"
        echo "  export PATH=\"$BIN_DIR:\$PATH\""
        ;;
esac
