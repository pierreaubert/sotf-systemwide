# Windows capture and recovery qualification

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


This manual hardware acceptance procedure runs on native Windows, separate from the simulated Windows component gate. It requires Python 3.11 or later, the actual release daemon, a virtual cable, a separate output endpoint, and a recorder that captures that endpoint's WASAPI loopback. Audacity is one recorder that fits. Keep headphones disconnected or volume low while setting up. Keep the default microphone enabled so the negative test stays meaningful. Disable sound effects and unrelated audio. Record the Windows version, daemon build, cable and output endpoint names, settings, logs, WAV files, and analyzer output with the results.

Run a direct control in the same Windows logon session as the daemon test. With the daemon stopped, play the tagged WAV to the speaker and analyze its WASAPI loopback. Then play it to the cable and analyze the recording endpoint. Both recordings must contain the stereo pattern before testing the daemon. On the Windows 11 ARM test machine the remote shell produced silent packets in both controls. The same endpoints passed from the signed-in desktop.

## Test signal and setup

1. Generate the test signal in PowerShell:

   ```powershell
   py -3 scripts/qualify_windows_audio.py generate windows-capture-test.wav
   ```

   This creates a gated stereo pattern: 997 Hz on the left and 1499 Hz on the right. Do not use this file as the recording to analyze.
2. In Windows sound settings, route only the player application to the cable's playback endpoint. Set `SOTF_CAPTURE_DEVICE` in the daemon's process environment to the cable's exact recording endpoint name. Start the daemon from that environment and select a different output endpoint in SotF. Set unity volume and bypass processing for this check. The daemon log must identify the configured recording endpoint. Note its actual rate and channels.

## Positive and negative checks

3. In the recorder choose Windows WASAPI and the daemon output endpoint's loopback input. Start recording before playing the entire generated WAV to the cable. Stop after the pattern, export the recording as uncompressed 16-bit PCM WAV, then run:

   ```powershell
   py -3 scripts/qualify_windows_audio.py analyze recorded-output.wav
   ```

   Export stereo, preserving the original left and right channels. The analyzer allows an arbitrary start delay and requires both channels to match at the same time. Each tone slot must exceed 0.001 full scale, be at least five times its silent slots and three times the other channel's identifying frequency. Muted, duplicated, and swapped channels fail. Save its output and exit status. A pass establishes that the pattern is present in the recording. It does not prove routing on its own. Check the selected endpoints and controls.
4. With the player silent, make a distinct sound near the enabled microphone. The recorded daemon output must not contain it. With the cable disabled or removed, play the pattern again and confirm it is absent from the daemon output and the daemon reports capture unavailable. Also start the daemon without `SOTF_CAPTURE_DEVICE` on a microphone-only configuration. Capture must remain unavailable, including when the explicit cpal driver is selected.

## Removal and recovery

5. If Windows requires a reboot to disable the entire cable driver, use Sound settings to disable the cable's recording endpoint. Confirm it disappears from the active recording list and that the cable's playback endpoint can still receive the full test signal. Save the daemon status and the separate speaker recording during this outage.
6. Restore the same cable without restarting the daemon. Wait for recovery, confirm the configured endpoint is reported, and repeat step 3 with a new recording. Restart the daemon and repeat once more. Test a default playback device change while retaining the separate SotF output, and verify the cable is not selected as the daemon output. If the cable implementation cannot be disabled and restored independently, mark removal and recovery unverified, not passed.

Use separate recorded WAV files for positive, disconnected, and recovered runs. Check that the negative recording fails analysis. A loopback recording checks the software output endpoint. A physical DAC and external recorder are needed to qualify the physical output path. Capture callback timing, device-event storms, and two-account security remain separate release checks.

## Annex A: Original qualification procedure

This is a manual hardware acceptance procedure, separate from the simulated
Windows component gate. It requires native Windows, Python 3.11+, the actual
release daemon, a virtual cable, a separate output endpoint, and a recorder
that can capture that endpoint's WASAPI loopback (for example Audacity). Keep
headphones disconnected or volume low while setting up; the default microphone
must remain enabled so the negative test is meaningful. Disable sound effects
and unrelated audio. Record the Windows version, daemon build, cable and output
endpoint names, settings, logs, WAV files, and analyzer output with the results.

Run a direct control in the same Windows logon session as the daemon test.
With the daemon stopped, play the tagged WAV to the speaker and analyze its
WASAPI loopback. Then play it to the cable and analyze the recording endpoint.
Both recordings must contain the stereo pattern before testing the daemon.
On the Windows 11 ARM test machine the remote shell produced silent packets
in both controls. The same endpoints passed from the signed-in desktop.

1. Generate the test signal in PowerShell:

   ```powershell
   py -3 scripts/qualify_windows_audio.py generate windows-capture-test.wav
   ```

   This creates a gated stereo pattern: 997 Hz on the left and 1499 Hz on the right. Do not
   use this file as the recording to analyze.
2. In Windows sound settings, route only the player application to the cable's
   **playback** endpoint. Set `SOTF_CAPTURE_DEVICE` in the daemon's process
   environment to the cable's exact **recording** endpoint name. Start the
   daemon from that environment and select a different output endpoint in SotF.
   Set unity volume and bypass processing for this check. The daemon log must
   identify the configured recording endpoint; note its actual rate and channels.
3. In the recorder choose Windows WASAPI and the daemon output endpoint's
   loopback input. Start recording before playing the entire generated WAV to
   the cable. Stop after the pattern, export the recording as uncompressed
   16-bit PCM WAV, then run:

   ```powershell
   py -3 scripts/qualify_windows_audio.py analyze recorded-output.wav
   ```

   Export stereo, preserving the original left and right channels. The analyzer
   allows an arbitrary start delay and requires both channels to match at the
   same time. Each tone slot must exceed 0.001 full scale, be at least five
   times its silent slots and three times the other channel's identifying
   frequency. Muted, duplicated and swapped channels fail. Save its output and exit status.
   A pass establishes that the pattern is present in the recording; it does
   not prove routing on its own. Check the selected endpoints and controls.
4. With the player silent, make a distinct sound near the enabled microphone;
   the recorded daemon output must not contain it. With the cable disabled or
   removed, play the pattern again and confirm it is absent from the daemon
   output and the daemon reports capture unavailable. Also start the daemon
   without `SOTF_CAPTURE_DEVICE` on a microphone-only configuration: capture
   must remain unavailable, including when the explicit cpal driver is selected.
5. If Windows requires a reboot to disable the entire cable driver, use Sound
   settings to disable the cable's recording endpoint. Confirm it disappears
   from the active recording list and that the cable's playback endpoint can
   still receive the full test signal. Save the daemon status and the separate
   speaker recording during this outage.
6. Restore the same cable without restarting the daemon. Wait for recovery,
   confirm the configured endpoint is reported, and repeat step 3 with a new
   recording. Restart the daemon and repeat once more. Test a default playback
   device change while retaining the separate SotF output, and verify the
   cable is not selected as the daemon output. If the cable implementation
   cannot be disabled and restored independently, mark removal/recovery
   **unverified**, not passed.

Use separate recorded WAV files for positive, disconnected and recovered runs.
Check that the negative recording fails analysis. A loopback recording checks
the software output endpoint; a physical DAC and external recorder are needed
to qualify the physical output path. Capture callback timing, device-event
storms and two-account security remain separate release checks.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-wasapi"></a>WASAPI | Windows Audio Session API. Windows capture and loopback recording go through WASAPI endpoints. |
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |

