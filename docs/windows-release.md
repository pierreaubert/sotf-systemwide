# Windows Release & Qualification Guide (SotF Systemwide)

## Distribution Strategy

SotF Systemwide ships on Windows in two formats:

1. **Microsoft Store MSIX** (`dist/sotf-systemwide-<version>-windows-<arch>.msix`, built via [`scripts/build-windows-msix.ps1`](../scripts/build-windows-msix.ps1) or `just dist-windows-msix`):
   - Primary end-user distribution channel (signed by Microsoft upon Partner Center submission — no third-party Authenticode certificate required).
   - Bundles `sotf-daemon.exe`, `sotf-tray.exe`, `sotf-ctl.exe`, `sotf-external-plugin-worker.exe`, Store icons, and third-party notices.
   - Declares `windows.startupTask` entries for both `sotf-tray.exe` and `sotf-daemon.exe` and a `windows.appExecutionAlias` exposing `sotf-ctl.exe` on `PATH`.
   - Uses `PrivateAcl`-protected Windows Named Pipes (`\\.\pipe\sotf-<sid>-daemon`) so IPC works seamlessly across the MSIX `%LOCALAPPDATA%` filesystem boundary while enforcing per-SID kernel access control (`PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE`).

2. **Portable ZIP** (`dist/sotf-systemwide-<version>-windows-<arch>.zip`, built via `scripts/cross-docker.sh windows-x86|windows-arm64` or `scripts/build-windows.ps1`):
   - Standalone archive for CI, testing, and power users. Verified via `SHA256SUMS-<version>.txt` (+ cosign bundle).

## System Audio Capture Setup (Virtual Cable)

Windows does not ship a built-in user-space system-wide audio tap equivalent to macOS CoreAudio HAL or Linux PipeWire virtual sinks. SotF Systemwide captures system audio through a virtual audio cable (e.g., VB-Audio Virtual Cable):

1. Install a virtual audio cable driver (e.g., VB-Cable).
2. In Windows **Sound Settings**, set the virtual cable playback endpoint (e.g., `CABLE Input (VB-Audio Virtual Cable)`) as the default system output device.
3. Open **SotF Systemwide** from the system tray (`sotf-tray.exe`) — or run `sotf-ctl capture-devices` and `sotf-ctl set-capture-device "CABLE Output (VB-Audio Virtual Cable)"`:
   - Select the virtual cable recording endpoint under **System Capture Source** (persisted in `%LOCALAPPDATA%\sotf\systemwide-state.json`).
   - Select your physical speakers/headphones/DAC under **Physical Output Device**.

## Native Windows 11 Release Qualification Checklist

Before publishing a release to Microsoft Store Partner Center, run the following on native Windows 11 (x64 and ARM64):

1. **Automated Windows gate**:
   ```powershell
   python scripts/test_systemwide_windows.py
   ```
2. **Named Pipe `PrivateAcl` isolation test** (two distinct local Windows accounts):
   - Start `sotf-daemon.exe` under Account A.
   - Attempt `sotf-ctl.exe ping` under Account B against Account A's pipe (`\\.\pipe\sotf-<AccountA-SID>-daemon`) — must fail with `ERROR_ACCESS_DENIED`.
3. **Device hot-plug & sleep/resume**:
   - Unplug and replug a USB DAC while audio is playing; verify `IMMNotificationClient` invalidates cached enumeration and playback recovers cleanly without restarting `sotf-daemon.exe`.
4. **MSIX sideload & external plugin worker check**:
   - Build MSIX with a local test cert (`.\scripts\build-windows-msix.ps1 -SignCert test.pfx`), install via `Add-AppxPackage`, verify `sotf-tray.exe` tray menu + GPUI window, verify `sotf-ctl.exe status` via AppExecutionAlias, and load a VST3/CLAP plugin via `sotf-external-plugin-worker.exe` under `runFullTrust`.
5. **Store submission**:
   - Build unsigned MSIX (`just dist-windows-msix`) for x64 and ARM64 and upload to Microsoft Partner Center.
