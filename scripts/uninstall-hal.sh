#!/bin/bash
#
# Uninstall SotF HAL Driver
#
set -euo pipefail

TARGET_DIR="/Library/Audio/Plug-Ins/HAL"
HELPER_NAME="Core-Audio-Driver-Service.helper"
DRIVER_BUNDLES=(
    "${TARGET_DIR}/SotFHAL.driver"
    "${TARGET_DIR}/sotf.driver"
    "${TARGET_DIR}/sotf_hal.driver"
    "${TARGET_DIR}/AutoEQ.driver"
)

restart_coreaudio() {
    echo "Restarting CoreAudio..."
    if sudo /usr/bin/killall coreaudiod 2>/dev/null; then
        echo "CoreAudio restart requested; launchd will relaunch coreaudiod"
    else
        echo "coreaudiod was not running or could not be signalled"
    fi

    for _ in 1 2 3 4 5; do
        if /usr/bin/pgrep -x coreaudiod >/dev/null 2>&1; then
            echo "coreaudiod is running"
            return 0
        fi
        sleep 1
    done

    echo "Warning: coreaudiod has not relaunched yet"
}

echo "Uninstalling SotF HAL Driver..."

REMOVED=false
for bundle in "${DRIVER_BUNDLES[@]}"; do
    if [ -d "${bundle}" ] || [ -L "${bundle}" ]; then
        if [ "$REMOVED" = false ]; then
            sudo /usr/bin/killall "${HELPER_NAME}" 2>/dev/null || true
        fi
        echo "Removing driver bundle: ${bundle}"
        sudo /bin/rm -rf "${bundle}"
        REMOVED=true
    fi
done

if [ "$REMOVED" = false ]; then
    echo "HAL driver is not installed."
    exit 0
fi

# Restart CoreAudio
restart_coreaudio

echo ""
echo "HAL driver uninstalled successfully!"
