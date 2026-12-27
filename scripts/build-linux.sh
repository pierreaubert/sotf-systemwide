#!/bin/bash
#
# Build script for SotF Systemwide on Linux (daemon + tray UI + sotf-ctl CLI).
# Creates a distributable tarball (.tar.gz), a self-extracting Linux installer
# (.run), and optionally a Debian/Ubuntu package (.deb).
#
# Usage:
#   ./build-linux.sh                    # Build binaries + tarball + .run installer
#   ./build-linux.sh --installer        # Explicitly enable .run installer (default)
#   ./build-linux.sh --no-installer     # Skip .run installer creation
#   ./build-linux.sh --deb              # Also create a .deb package (Debian/Ubuntu)
#   ./build-linux.sh --installer --deb  # All Linux artifacts (.tar.gz + .run + .deb)
#
# Cross-compiling from macOS is not supported by this script: use the Docker
# pattern from builds/cross.just (scripts/cross-docker.sh), mounting the whole
# all_of_sotf tree so the ../sotf-daw path dependencies resolve, then run this
# script natively inside the container.
#
# Prerequisites:
#   - Rust toolchain
#   - libasound2-dev + libpipewire-0.3-dev + libspa-0.2-dev + pkg-config
#   - For .deb: dpkg-deb (usually pre-installed on Debian/Ubuntu)
#

set -euo pipefail

# Configuration
# APP_NAME is used as the dist filename prefix (lowercase, hyphenated).
# BINARY_NAME must match the [[bin]] name in crates/daemon/Cargo.toml.
APP_NAME="sotf-systemwide"
BINARY_NAME="sotf-daemon"
CTL_BINARY_NAME="sotf-ctl"
TRAY_BINARY_NAME="sotf-tray"
WORKER_BINARY_NAME="sotf-external-plugin-worker"
PACKAGE_NAME="sotf-daemon"
SERVICE_NAME="sotf-daemon.service"
SINK_CONF_NAME="10-sotf-virtual-sink.conf"
TRAY_DESKTOP_NAME="sotf-tray.desktop"
INSTALLER_SCRIPT_NAME="install.sh"
ICON_SOURCE_NAME="sotf-daemon.png"
ICON_INSTALLED_NAME="sotf-systemwide.png"

# Paths
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

# shellcheck source=lib/common.sh
source "$SCRIPT_DIR/lib/common.sh"
source "$PROJECT_ROOT/../sotf-daw/scripts/lib/nnnoiseless_model_notices.sh"

# Extract version from root Cargo.toml
VERSION=$(sotf_version "$PROJECT_ROOT")
if [ -z "$VERSION" ]; then
    echo "ERROR: Could not extract version from Cargo.toml"
    exit 1
fi

# Build options
CREATE_INSTALLER=true
CREATE_DEB=false
CLEAN=false
TARGET=""
BUILD_DIR=""
DIST_DIR="$PROJECT_ROOT/dist"
ASSETS_DIR="$PROJECT_ROOT/builds/linux"

# The daemon has no font/toolkit notice payloads (unlike the GPUI app); the
# only staged third-party notices are the nnnoiseless model ones, matching
# what scripts/build-systemwide.sh embeds in the macOS bundle.
validate_linux_notice_sources() {
    validate_nnnoiseless_model_notice_sources "$PROJECT_ROOT/../sotf-daw"
}

stage_linux_notices() {
    local destination="$1"
    validate_linux_notice_sources || return 1
    stage_nnnoiseless_model_notices "$PROJECT_ROOT/../sotf-daw" "$destination"
}

# Parse arguments
parse_args() {
    while [[ $# -gt 0 ]]; do
        case $1 in
            --installer)
                CREATE_INSTALLER=true
                shift
                ;;
            --no-installer)
                CREATE_INSTALLER=false
                shift
                ;;
            --deb)
                CREATE_DEB=true
                shift
                ;;
            --appimage)
                echo "ERROR: AppImage is not supported for SotF Systemwide on Linux." >&2
                echo "Systemwide deploys a systemd user daemon, PipeWire virtual sink, tray UI, and sotf-ctl CLI." >&2
                echo "Use the self-extracting Linux installer (--installer, .run) or Debian package (--deb)." >&2
                exit 2
                ;;
            --clean)
                CLEAN=true
                shift
                ;;
            --help|-h)
                echo "Usage: $0 [options]"
                echo ""
                echo "Options:"
                echo "  --installer      Create self-extracting .run installer (default)"
                echo "  --no-installer   Skip .run installer creation"
                echo "  --deb            Create .deb package (Debian/Ubuntu)"
                echo "  --clean          Clean build directory before building"
                echo "  --help           Show this help message"
                exit 0
                ;;
            *)
                echo "Unknown option: $1" >&2
                exit 1
                ;;
        esac
    done
}

# Set build directory based on CARGO_TARGET_DIR / CARGO_BUILD_TARGET.
# Release cuts use the `dist` profile (fat LTO + codegen-units=1) — see
# [profile.dist] in the root Cargo.toml. Cargo emits to .../dist/ instead of
# .../release/. A Docker/CARGO_BUILD_TARGET triple keeps its subdirectory.
TARGET_DIR="${CARGO_TARGET_DIR:-$PROJECT_ROOT/target}"
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    # When CARGO_BUILD_TARGET is set (e.g. inside Docker), binaries go to <target_dir>/<triple>/dist
    TARGET="$CARGO_BUILD_TARGET"
    BUILD_DIR="$TARGET_DIR/$TARGET/dist"
else
    BUILD_DIR="$TARGET_DIR/dist"
fi

# Color output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

log_info() {
    echo -e "${BLUE}[INFO]${NC} $1"
}

log_success() {
    echo -e "${GREEN}[SUCCESS]${NC} $1"
}

log_warning() {
    echo -e "${YELLOW}[WARNING]${NC} $1"
}

log_error() {
    echo -e "${RED}[ERROR]${NC} $1"
}

linux_arch_label() {
    case "$(uname -m)" in
        x86_64)        echo "x86_64" ;;
        aarch64|arm64) echo "arm64" ;;
        *)             uname -m ;;
    esac
}

deb_arch_label() {
    case "$(uname -m)" in
        x86_64)        echo "amd64" ;;
        aarch64|arm64) echo "arm64" ;;
        *)             uname -m ;;
    esac
}

# Check prerequisites
check_prerequisites() {
    log_info "Checking prerequisites..."

    if ! command -v cargo &> /dev/null; then
        log_error "Rust/Cargo is not installed"
        exit 1
    fi

    if $CREATE_DEB; then
        if ! command -v dpkg-deb &> /dev/null; then
            log_warning "dpkg-deb not found. Will skip .deb creation."
            log_info "Install with: sudo apt install dpkg"
            CREATE_DEB=false
        fi
        if ! command -v fakeroot &> /dev/null; then
            log_warning "fakeroot not found (recommended for .deb creation)"
            log_info "Install with: sudo apt install fakeroot"
        fi
    fi

    log_success "Prerequisites check passed"
}

# Clean build artifacts
clean_build() {
    if $CLEAN; then
        log_info "Cleaning build directory..."
        cargo clean -p "$PACKAGE_NAME" -p "$CTL_BINARY_NAME" -p "$TRAY_BINARY_NAME"
    fi
}

# Build the binaries
build_binary() {
    log_info "Building release binaries..."

    cd "$PROJECT_ROOT"

    # No --features hal here: driver-hal is macOS-only (see
    # target.'cfg(target_os = "macos")' in crates/daemon/Cargo.toml). On Linux
    # the daemon captures through PipeWire (or cpal fallback).
    log_info "Building native Linux daemon, CLI, and tray binaries..."
    cargo build --profile dist --package "$PACKAGE_NAME" --package sotf-ctl --package sotf-tray

    if [ ! -f "$BUILD_DIR/$BINARY_NAME" ]; then
        log_error "Binary not found at $BUILD_DIR/$BINARY_NAME"
        exit 1
    fi
    if [ ! -f "$BUILD_DIR/$CTL_BINARY_NAME" ]; then
        log_error "CLI binary not found at $BUILD_DIR/$CTL_BINARY_NAME"
        exit 1
    fi
    if [ ! -f "$BUILD_DIR/$TRAY_BINARY_NAME" ]; then
        log_error "Tray binary not found at $BUILD_DIR/$TRAY_BINARY_NAME"
        exit 1
    fi

    # Build the isolated external-plugin worker into the same target directory.
    if [ -f "$PROJECT_ROOT/../sotf-daw/Cargo.toml" ]; then
        log_info "Building external plugin worker (CLAP + VST3)..."
        cargo build --manifest-path "$PROJECT_ROOT/../sotf-daw/Cargo.toml" \
            --profile dist --target-dir "$TARGET_DIR" \
            -p sotf-host --features external-plugin-clap,external-plugin-vst3 \
            --bin "$WORKER_BINARY_NAME"
    fi

    log_success "Daemon, CLI, and tray binaries built successfully"
}

# Wrap an existing .tar.gz payload into a self-extracting .run installer.
# Separated so unit tests can exercise the wrapper without a Linux cargo build.
create_installer_from_tarball() {
    local tarball_path="$1"
    local output_run="$2"
    local version="$3"
    local bundle_dir_name="$4"

    if [ ! -f "$tarball_path" ]; then
        log_error "Tarball not found for installer wrapping: $tarball_path"
        return 1
    fi

    {
        cat <<RUN_HEADER
#!/bin/sh
# Self-extracting Linux installer for SotF Systemwide v${version}
# Deploys sotf-daemon (systemd user service + PipeWire virtual sink),
# sotf-tray (tray UI + autostart), and sotf-ctl (configuration CLI).
set -eu

INSTALLER_VERSION="${version}"
BUNDLE_DIR_NAME="${bundle_dir_name}"
EXTRACT_ONLY=""

usage() {
    cat <<'EOF'
SotF Systemwide Linux Installer (v${version})

Usage:
  ./sotf-systemwide-${version}-linux-<arch>.run [options]

Options:
  --user                 Install for the current user under ~/.local (default)
  --system               Install system-wide under /usr/local (requires root)
  --prefix <dir>         Custom install prefix
  --no-start             Deploy files only; do not start systemd service or tray UI
  --uninstall            Stop daemon/tray and remove installed files
  --extract-only <dir>   Extract installer payload into <dir> and exit
  -V, --version          Print installer version and exit
  -h, --help             Show this help message
EOF
}

extract_archive() {
    dest="\$1"
    mkdir -p "\$dest"
    archive_line=\$(awk '/^__ARCHIVE_BELOW__\$/ {print NR + 1; exit 0}' "\$0")
    if [ -z "\$archive_line" ]; then
        echo "Error: corrupted installer (missing archive marker)" >&2
        exit 1
    fi
    tail -n +"\$archive_line" "\$0" | tar -xzf - -C "\$dest"
}
RUN_HEADER
        cat <<'RUN_BODY'
# Inspect wrapper-level flags before forwarding everything else to install.sh.
for arg in "$@"; do
    case "$arg" in
        -V|--version)
            echo "sotf-systemwide-installer $INSTALLER_VERSION"
            exit 0
            ;;
        -h|--help)
            usage
            exit 0
            ;;
    esac
done

if [ "${1:-}" = "--extract-only" ]; then
    if [ $# -lt 2 ] || [ -z "$2" ]; then
        echo "Error: --extract-only requires a destination directory" >&2
        exit 2
    fi
    EXTRACT_ONLY="$2"
    extract_archive "$EXTRACT_ONLY"
    echo "Extracted SotF Systemwide payload to $EXTRACT_ONLY/$BUNDLE_DIR_NAME"
    exit 0
fi

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/sotf-systemwide-install.XXXXXX")
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

extract_archive "$TMP_DIR"
exec "$TMP_DIR/$BUNDLE_DIR_NAME/install.sh" "$@"

__ARCHIVE_BELOW__
RUN_BODY
    } > "$output_run"

    cat "$tarball_path" >> "$output_run"
    chmod 755 "$output_run"
}

# Create distribution tarball (always built) and self-extracting .run installer
create_tarball() {
    log_info "Creating distribution tarball..."

    local arch
    arch=$(linux_arch_label)

    local tarball_name="${APP_NAME}-${VERSION}-linux-${arch}"
    local staging_dir="$DIST_DIR/$tarball_name"

    mkdir -p "$DIST_DIR"
    rm -rf "$staging_dir"
    mkdir -p "$staging_dir"

    # Daemon, CLI, tray UI, and external-plugin worker binaries
    cp "$BUILD_DIR/$BINARY_NAME" "$staging_dir/"
    chmod +x "$staging_dir/$BINARY_NAME"
    cp "$BUILD_DIR/$CTL_BINARY_NAME" "$staging_dir/"
    chmod +x "$staging_dir/$CTL_BINARY_NAME"
    cp "$BUILD_DIR/$TRAY_BINARY_NAME" "$staging_dir/"
    chmod +x "$staging_dir/$TRAY_BINARY_NAME"
    if [ -f "$BUILD_DIR/$WORKER_BINARY_NAME" ]; then
        cp "$BUILD_DIR/$WORKER_BINARY_NAME" "$staging_dir/"
        chmod +x "$staging_dir/$WORKER_BINARY_NAME"
    fi

    # Desktop entry and icon for sotf-tray
    if [ -f "$ASSETS_DIR/$TRAY_DESKTOP_NAME" ]; then
        cp "$ASSETS_DIR/$TRAY_DESKTOP_NAME" "$staging_dir/"
    fi
    if [ -f "$ASSETS_DIR/$ICON_SOURCE_NAME" ]; then
        cp "$ASSETS_DIR/$ICON_SOURCE_NAME" "$staging_dir/$ICON_SOURCE_NAME"
    fi

    # systemd user unit
    if [ ! -f "$ASSETS_DIR/$SERVICE_NAME" ]; then
        log_error "Service file not found: $ASSETS_DIR/$SERVICE_NAME"
        exit 1
    fi
    cp "$ASSETS_DIR/$SERVICE_NAME" "$staging_dir/"

    # PipeWire virtual sink drop-in (installer-provisioned system-audio tap)
    if [ ! -f "$ASSETS_DIR/$SINK_CONF_NAME" ]; then
        log_error "Virtual sink config not found: $ASSETS_DIR/$SINK_CONF_NAME"
        exit 1
    fi
    cp "$ASSETS_DIR/$SINK_CONF_NAME" "$staging_dir/"

    # Third-party notices, next to the payload like the macOS bundle's
    # Resources directory.
    stage_linux_notices "$staging_dir/share/doc/sotf"

    # Canonical Linux installer script (daemon + tray UI + CLI)
    if [ ! -f "$ASSETS_DIR/$INSTALLER_SCRIPT_NAME" ]; then
        log_error "Installer script not found: $ASSETS_DIR/$INSTALLER_SCRIPT_NAME"
        exit 1
    fi
    cp "$ASSETS_DIR/$INSTALLER_SCRIPT_NAME" "$staging_dir/install.sh"
    chmod 755 "$staging_dir/install.sh"

    # Compatibility shim for older docs/scripts referencing install-daemon.sh
    cat > "$staging_dir/install-daemon.sh" << 'COMPAT_EOF'
#!/bin/sh
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
exec "$SCRIPT_DIR/install.sh" "$@"
COMPAT_EOF
    chmod 755 "$staging_dir/install-daemon.sh"

    # Create README
    cat > "$staging_dir/README.txt" << EOF
$APP_NAME v${VERSION}
========================

System-wide audio processing daemon, tray UI, and configuration CLI for Linux:
captures system audio through a PipeWire virtual sink, runs it through the SOTF
plugin chain, and outputs to physical devices.

Components
----------
- sotf-daemon : background audio processing service (systemd user unit)
- sotf-tray   : system tray icon and on-demand GPUI configuration window
- sotf-ctl    : command-line tool to inspect and configure the daemon

Install (user-level, default)
-----------------------------
    ./install.sh

Installs binaries to ~/.local/bin, the systemd user unit to
~/.config/systemd/user, the PipeWire virtual sink drop-in to
~/.config/pipewire/pipewire.conf.d, and the tray UI desktop/autostart files.

Install (system-wide)
---------------------
    sudo ./install.sh --system

Uninstall
---------
    ./install.sh --uninstall

Configure via CLI
-----------------
    sotf-ctl status
    sotf-ctl devices
    sotf-ctl config --output-device "<your DAC>" --sample-rate 48000
    sotf-ctl --help

Requirements
------------
- Linux x86_64 or ARM64 (Ubuntu 24.04 / glibc 2.39+ floor)
- PipeWire (or PulseAudio/ALSA) for audio capture/playback
- systemd user session for the background service unit

For more information, visit: https://github.com/pierreaubert/all_of_sotf
EOF

    # Create tarball
    cd "$DIST_DIR"
    tar -czvf "${tarball_name}.tar.gz" "$tarball_name"
    rm -rf "$staging_dir"

    log_success "Tarball created: $DIST_DIR/${tarball_name}.tar.gz"

    if $CREATE_INSTALLER; then
        local run_file="$DIST_DIR/${tarball_name}.run"
        log_info "Creating self-extracting installer..."
        create_installer_from_tarball \
            "$DIST_DIR/${tarball_name}.tar.gz" \
            "$run_file" \
            "$VERSION" \
            "$tarball_name"
        log_success "Installer created: $run_file"
    fi
}

# Create .deb package (Debian/Ubuntu)
create_deb() {
    if ! $CREATE_DEB; then
        return
    fi

    log_info "Creating .deb package..."

    local deb_arch
    deb_arch=$(deb_arch_label)

    local deb_name="sotf-systemwide_${VERSION}_${deb_arch}"
    local deb_dir="$DIST_DIR/${deb_name}"

    rm -rf "$deb_dir"
    mkdir -p "$deb_dir/DEBIAN"
    mkdir -p "$deb_dir/usr/bin"
    mkdir -p "$deb_dir/usr/lib/systemd/user"
    mkdir -p "$deb_dir/usr/share/pipewire/pipewire.conf.d"
    mkdir -p "$deb_dir/usr/share/applications"
    mkdir -p "$deb_dir/etc/xdg/autostart"
    mkdir -p "$deb_dir/usr/share/icons/hicolor/256x256/apps"
    mkdir -p "$deb_dir/usr/share/doc/sotf-systemwide"

    # Daemon, CLI, tray UI, and external-plugin worker binaries
    cp "$BUILD_DIR/$BINARY_NAME" "$deb_dir/usr/bin/sotf-daemon"
    chmod 755 "$deb_dir/usr/bin/sotf-daemon"
    cp "$BUILD_DIR/$CTL_BINARY_NAME" "$deb_dir/usr/bin/sotf-ctl"
    chmod 755 "$deb_dir/usr/bin/sotf-ctl"
    cp "$BUILD_DIR/$TRAY_BINARY_NAME" "$deb_dir/usr/bin/sotf-tray"
    chmod 755 "$deb_dir/usr/bin/sotf-tray"
    if [ -f "$BUILD_DIR/$WORKER_BINARY_NAME" ]; then
        cp "$BUILD_DIR/$WORKER_BINARY_NAME" "$deb_dir/usr/bin/$WORKER_BINARY_NAME"
        chmod 755 "$deb_dir/usr/bin/$WORKER_BINARY_NAME"
    fi
    if [ -f "$ASSETS_DIR/$TRAY_DESKTOP_NAME" ]; then
        cp "$ASSETS_DIR/$TRAY_DESKTOP_NAME" "$deb_dir/usr/share/applications/$TRAY_DESKTOP_NAME"
        cp "$ASSETS_DIR/$TRAY_DESKTOP_NAME" "$deb_dir/etc/xdg/autostart/$TRAY_DESKTOP_NAME"
        chmod 644 "$deb_dir/usr/share/applications/$TRAY_DESKTOP_NAME" \
            "$deb_dir/etc/xdg/autostart/$TRAY_DESKTOP_NAME"
    fi
    if [ -f "$ASSETS_DIR/$ICON_SOURCE_NAME" ]; then
        cp "$ASSETS_DIR/$ICON_SOURCE_NAME" "$deb_dir/usr/share/icons/hicolor/256x256/apps/$ICON_INSTALLED_NAME"
        chmod 644 "$deb_dir/usr/share/icons/hicolor/256x256/apps/$ICON_INSTALLED_NAME"
    fi

    # systemd user unit (.deb installs sotf-daemon to /usr/bin, not ~/.local/bin)
    if [ ! -f "$ASSETS_DIR/$SERVICE_NAME" ]; then
        log_error "Service file not found: $ASSETS_DIR/$SERVICE_NAME"
        exit 1
    fi
    sed 's|^ExecStart=.*|ExecStart=/usr/bin/sotf-daemon|' \
        "$ASSETS_DIR/$SERVICE_NAME" > "$deb_dir/usr/lib/systemd/user/$SERVICE_NAME"
    chmod 644 "$deb_dir/usr/lib/systemd/user/$SERVICE_NAME"

    # PipeWire virtual sink (system drop-in; appears after a PipeWire
    # restart or next login)
    if [ ! -f "$ASSETS_DIR/$SINK_CONF_NAME" ]; then
        log_error "Virtual sink config not found: $ASSETS_DIR/$SINK_CONF_NAME"
        exit 1
    fi
    cp "$ASSETS_DIR/$SINK_CONF_NAME" "$deb_dir/usr/share/pipewire/pipewire.conf.d/$SINK_CONF_NAME"
    chmod 644 "$deb_dir/usr/share/pipewire/pipewire.conf.d/$SINK_CONF_NAME"

    # Strip DWARF debug info while keeping symbol names (.symtab) so crash
    # reports and check-linux-artifact.sh CPUID-dispatched SIMD checks work.
    strip --strip-debug "$deb_dir/usr/bin/sotf-daemon" "$deb_dir/usr/bin/sotf-ctl" "$deb_dir/usr/bin/sotf-tray" || true
    if [ -f "$deb_dir/usr/bin/$WORKER_BINARY_NAME" ]; then
        strip --strip-debug "$deb_dir/usr/bin/$WORKER_BINARY_NAME" || true
    fi

    # Third-party notices
    stage_linux_notices "$deb_dir/usr/share/doc/sotf-systemwide"

    # Create copyright file
    cat > "$deb_dir/usr/share/doc/sotf-systemwide/copyright" << EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: SotF Systemwide
Source: https://github.com/pierreaubert/all_of_sotf

Files: *
Copyright: $(date +%Y) SotF Authors
License: GPL-3.0-or-later
EOF

    # Create changelog (minimal)
    cat > "$deb_dir/usr/share/doc/sotf-systemwide/changelog" << EOF
sotf-systemwide (${VERSION}) stable; urgency=medium

  * Release ${VERSION}

 -- Pierre Aubert <pierre@spinorama.org>  $(date -R)
EOF
    gzip -9 -n "$deb_dir/usr/share/doc/sotf-systemwide/changelog"

    # Calculate installed size (in KB)
    local installed_size
    installed_size=$(du -sk "$deb_dir" | cut -f1)

    # Create control file
    cat > "$deb_dir/DEBIAN/control" << EOF
Package: sotf-systemwide
Version: ${VERSION}
Section: sound
Priority: optional
Architecture: ${deb_arch}
Installed-Size: ${installed_size}
Depends: libasound2t64 | libasound2 (>= 1.0.16), libpipewire-0.3-0t64 | libpipewire-0.3-0
Recommends: pipewire | pulseaudio
Maintainer: Pierre Aubert <pierre@spinorama.org>
Homepage: https://github.com/pierreaubert/sotf-systemwide
Description: System-wide audio processing daemon, tray UI, and CLI
 SotF Systemwide captures system audio, runs it through the SOTF plugin
 chain, and outputs to physical devices. Includes sotf-daemon (systemd user
 service), sotf-tray (system tray and configuration UI), and sotf-ctl (CLI).
 .
 After installing, enable the user service with:
   systemctl --user enable --now sotf-daemon.service
EOF

    cat > "$deb_dir/DEBIAN/postinst" << 'DEB_POSTINST'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
    echo "SotF Systemwide installed (sotf-daemon, sotf-tray, sotf-ctl)."
    echo "Enable the user service:  systemctl --user enable --now sotf-daemon.service"
    echo "Activate virtual sink:    systemctl --user restart pipewire.service (or log in again)"
    echo "Start tray UI:            sotf-tray & (auto-starts on next login)"
    echo "Configure via CLI:        sotf-ctl status / sotf-ctl config --help"
fi
exit 0
DEB_POSTINST
    chmod 755 "$deb_dir/DEBIAN/postinst"

    cat > "$deb_dir/DEBIAN/prerm" << 'DEB_PRERM'
#!/bin/sh
set -e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
    echo "Stop the per-user service in your session: systemctl --user disable --now sotf-daemon.service"
fi
exit 0
DEB_PRERM
    chmod 755 "$deb_dir/DEBIAN/prerm"

    # Normalize permissions (staging inherits the caller's umask; lintian
    # expects 0755 dirs and 0644 doc files).
    find "$deb_dir" -type d -exec chmod 755 {} +
    find "$deb_dir/usr/share/doc" -type f -exec chmod 644 {} +

    # Build the .deb package
    local deb_file="$DIST_DIR/${deb_name}.deb"

    if command -v fakeroot &> /dev/null; then
        fakeroot dpkg-deb --build "$deb_dir" "$deb_file"
    else
        dpkg-deb --build "$deb_dir" "$deb_file"
    fi

    # Clean up
    rm -rf "$deb_dir"

    # Verify the package
    if command -v lintian &> /dev/null; then
        log_info "Running lintian checks..."
        lintian "$deb_file" || true
    fi

    log_success ".deb package created: $deb_file"
}

# Main build process
main() {
    parse_args "$@"
    validate_linux_notice_sources

    log_info "=========================================="
    log_info "Building $APP_NAME v$VERSION for Linux"
    log_info "=========================================="

    check_prerequisites
    clean_build
    build_binary
    create_tarball

    if $CREATE_DEB; then
        create_deb
    fi

    log_info "=========================================="
    log_success "Build complete!"
    log_info "=========================================="

    local arch deb_arch
    arch=$(linux_arch_label)
    deb_arch=$(deb_arch_label)

    local tarball_name="${APP_NAME}-${VERSION}-linux-${arch}"
    if [ -f "$DIST_DIR/${tarball_name}.tar.gz" ]; then
        log_info "Tarball:   $DIST_DIR/${tarball_name}.tar.gz ($(du -h "$DIST_DIR/${tarball_name}.tar.gz" | cut -f1))"
    fi

    if $CREATE_INSTALLER && [ -f "$DIST_DIR/${tarball_name}.run" ]; then
        log_info "Installer: $DIST_DIR/${tarball_name}.run ($(du -h "$DIST_DIR/${tarball_name}.run" | cut -f1))"
        log_info "  User install:   ./${tarball_name}.run"
        log_info "  System install: sudo ./${tarball_name}.run --system"
    fi

    local deb_file="$DIST_DIR/sotf-systemwide_${VERSION}_${deb_arch}.deb"
    if $CREATE_DEB && [ -f "$deb_file" ]; then
        log_info ".deb:      $deb_file ($(du -h "$deb_file" | cut -f1))"
        log_info "  Install with: sudo dpkg -i $deb_file"
        log_info "  Then enable:  systemctl --user enable --now sotf-daemon.service"
    fi
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
