#!/bin/bash
#
# Focused tests for the release build scripts (scripts/build-release-local.sh,
# scripts/cross-docker.sh, scripts/build-windows-zip.sh, builds/cross.just).
#
# These cover the parts that run without Docker or a remote builder:
# syntax, hard failure on unknown targets/arch labels, zip packaging
# parity with build-windows.ps1, and the orchestrator's dry-run matrix.
#
# Run: bash scripts/tests/test_build_release_scripts.sh  (or: just test-release-scripts)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
cd "$PROJECT_ROOT"

failures=0
check() {
    local label="$1"
    shift
    if "$@" >/dev/null 2>&1; then
        echo "ok   $label"
    else
        echo "FAIL $label"
        failures=$((failures + 1))
    fi
}
check_fails() {
    local label="$1"
    shift
    if "$@" >/dev/null 2>&1; then
        echo "FAIL $label (expected failure)"
        failures=$((failures + 1))
    else
        echo "ok   $label"
    fi
}

for script in scripts/build-release-local.sh scripts/cross-docker.sh scripts/build-windows-zip.sh scripts/build-linux.sh; do
    check "bash -n $script" bash -n "$script"
done
check "sh -n builds/linux/install.sh" sh -n builds/linux/install.sh
if command -v shellcheck >/dev/null 2>&1; then
    check "shellcheck release scripts" shellcheck -S warning \
        scripts/build-release-local.sh scripts/cross-docker.sh scripts/build-windows-zip.sh scripts/build-linux.sh builds/linux/install.sh
fi

# Unknown targets/labels and removed AppImage mode are hard errors, never silent no-ops.
check_fails "cross-docker rejects unknown target" ./scripts/cross-docker.sh plan9-mips
check_fails "zip script rejects unknown arch" ./scripts/build-windows-zip.sh /dev/null sparc
check_fails "build-linux rejects --appimage" ./scripts/build-linux.sh --appimage

# Zip packaging parity with build-windows.ps1 (name + root contents).
workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT
printf 'MZ dummy\n' > "$workdir/sotf-daemon.exe"
printf 'MZ ctl\n' > "$workdir/sotf-ctl.exe"
version=$(grep -m1 '^version = ' Cargo.toml | sed -E 's/version = "(.*)"/\1/')
check "zip script packages dummy exe" \
    env SOTF_DIST_DIR="$workdir/out" ./scripts/build-windows-zip.sh "$workdir/sotf-daemon.exe" x64
zip_path="$workdir/out/sotf-systemwide-${version}-windows-x64.zip"
check "zip named for workspace version" test -s "$zip_path"
listing=$(unzip -Z1 "$zip_path" | sort)
check "zip contains sotf-daemon.exe at root" grep -qx 'sotf-daemon.exe' <<< "$listing"
check "zip contains sotf-ctl.exe at root" grep -qx 'sotf-ctl.exe' <<< "$listing"
check "zip contains README.txt at root" grep -qx 'README.txt' <<< "$listing"
check "zip stages third-party notices" grep -q '^notices/' <<< "$listing"
check "README is versioned" \
    sh -c "unzip -p '$zip_path' README.txt | grep -q 'SotF Systemwide v$version (Windows x64)'"

# Self-extracting Linux .run installer: build, extract, user install, and uninstall.
linux_bundle_name="sotf-systemwide-${version}-linux-x86_64"
linux_stage="$workdir/$linux_bundle_name"
mkdir -p "$linux_stage/share/doc/sotf"
printf '#!/bin/sh\necho daemon\n' > "$linux_stage/sotf-daemon"
printf '#!/bin/sh\necho ctl\n' > "$linux_stage/sotf-ctl"
printf '#!/bin/sh\necho tray\n' > "$linux_stage/sotf-tray"
chmod 755 "$linux_stage/sotf-daemon" "$linux_stage/sotf-ctl" "$linux_stage/sotf-tray"
cp builds/linux/sotf-daemon.service builds/linux/10-sotf-virtual-sink.conf \
    builds/linux/sotf-tray.desktop builds/linux/sotf-daemon.png builds/linux/install.sh "$linux_stage/"
chmod 755 "$linux_stage/install.sh"
printf 'notice\n' > "$linux_stage/share/doc/sotf/NOTICE.txt"
tar -czf "$workdir/${linux_bundle_name}.tar.gz" -C "$workdir" "$linux_bundle_name"
run_installer="$workdir/${linux_bundle_name}.run"
check "build-linux wraps tarball into .run installer" \
    bash -c "source scripts/build-linux.sh; create_installer_from_tarball '$workdir/${linux_bundle_name}.tar.gz' '$run_installer' '$version' '$linux_bundle_name'"
check ".run installer is executable" test -x "$run_installer"
check ".run --version reports version" \
    sh -c "'$run_installer' --version | grep -q 'sotf-systemwide-installer $version'"
check ".run --extract-only unpacks payload" \
    sh -c "'$run_installer' --extract-only '$workdir/extracted' && test -x '$workdir/extracted/$linux_bundle_name/install.sh'"
fake_home="$workdir/fake-home"
mkdir -p "$fake_home"
check ".run --no-start deploys daemon, CLI, tray UI, unit, PipeWire sink, and desktop files" \
    env HOME="$fake_home" XDG_CONFIG_HOME="$fake_home/.config" XDG_DATA_HOME="$fake_home/.local/share" \
    "$run_installer" --no-start
check "installed sotf-daemon" test -x "$fake_home/.local/bin/sotf-daemon"
check "installed sotf-ctl" test -x "$fake_home/.local/bin/sotf-ctl"
check "installed sotf-tray" test -x "$fake_home/.local/bin/sotf-tray"
check "installed systemd user unit with rewritten ExecStart" \
    grep -qF "ExecStart=$fake_home/.local/bin/sotf-daemon" "$fake_home/.config/systemd/user/sotf-daemon.service"
check "installed PipeWire virtual sink" test -f "$fake_home/.config/pipewire/pipewire.conf.d/10-sotf-virtual-sink.conf"
check "installed tray desktop entry" \
    grep -qF "Exec=$fake_home/.local/bin/sotf-tray" "$fake_home/.local/share/applications/sotf-tray.desktop"
check "installed tray autostart entry" test -f "$fake_home/.config/autostart/sotf-tray.desktop"
check "installed tray icon" test -f "$fake_home/.local/share/icons/hicolor/256x256/apps/sotf-systemwide.png"
check ".run --uninstall removes deployed files" \
    env HOME="$fake_home" XDG_CONFIG_HOME="$fake_home/.config" XDG_DATA_HOME="$fake_home/.local/share" \
    "$run_installer" --uninstall
check "uninstalled sotf-daemon" test ! -e "$fake_home/.local/bin/sotf-daemon"
check "uninstalled sotf-tray" test ! -e "$fake_home/.local/bin/sotf-tray"
check "uninstalled sotf-ctl" test ! -e "$fake_home/.local/bin/sotf-ctl"
check "uninstalled systemd unit" test ! -e "$fake_home/.config/systemd/user/sotf-daemon.service"
check "uninstalled unmodified PipeWire sink" test ! -e "$fake_home/.config/pipewire/pipewire.conf.d/10-sotf-virtual-sink.conf"

# Orchestrator dry-run prints the full expected matrix and exits 0.
dry_out=$(./scripts/build-release-local.sh --dry-run 2>&1)
for artifact in \
    "sotf-systemwide-${version}-macos-arm64.pkg" \
    "sotf-systemwide-${version}-linux-arm64.run" \
    "sotf-systemwide-${version}-windows-arm64.zip" \
    "sotf-systemwide-${version}-linux-x86_64.run" \
    "sotf-systemwide-${version}-windows-x64.zip" \
    "sotf-systemwide_${version}_amd64.deb"; do
    check "dry-run expects $artifact" sh -c "echo \"\$0\" | grep -q '$artifact'" "$dry_out"
done

# The notarization gate in sign-macos.sh must reject payloads that are not
# Developer ID signed (the exact status-4000 failure, caught locally).
# /bin/echo is platform-signed, not Developer ID, so it must fail.
if [ "$(uname -s)" = "Darwin" ]; then
    gate_dir="$workdir/gate"
    mkdir -p "$gate_dir"
    cp /bin/echo "$gate_dir/echo"
    check "payload gate rejects non-Developer-ID binary" \
        bash -c "source scripts/sign-macos.sh >/dev/null 2>&1; ! verify_payload_signatures '$gate_dir'"
    empty_dir="$workdir/empty"
    mkdir -p "$empty_dir"
    check "payload gate passes an empty tree" \
        bash -c "source scripts/sign-macos.sh >/dev/null 2>&1; verify_payload_signatures '$empty_dir'"
fi

# The no-argument sign-macos scan must not sweep stale version variants
# (e.g. a rejected -0.7.19b- pkg) into a signing/notarization run.
check "sign-macos scan glob excludes version variants" \
    grep -qF '/*-"$VERSION"-*.pkg' scripts/sign-macos.sh

# cross.just is imported and exposes the release recipes.
if command -v just >/dev/null 2>&1; then
    check "just lists cross-arm" sh -c "just --list 2>/dev/null | grep -q 'cross-arm'"
    check "just lists release-local" sh -c "just --list 2>/dev/null | grep -q 'release-local'"
fi

if [ "$failures" -gt 0 ]; then
    echo "$failures check(s) FAILED"
    exit 1
fi
echo "All release-script checks passed"
