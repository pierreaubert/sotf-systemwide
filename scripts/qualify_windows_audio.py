#!/usr/bin/env python3
"""Generate and recognize a gated tone in a recorded daemon output."""

import argparse
import math
from pathlib import Path
import struct
import sys
import wave

RATE = 48000
FREQUENCIES = (997, 1499)
SLOT = 0.4
PATTERN = (1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 1, 0, 0, 1, 1, 0, 1)


def generate(path):
    frames_per_slot = round(RATE * SLOT)
    with wave.open(str(path), 'wb') as output:
        output.setparams((2, 2, RATE, 0, 'NONE', 'not compressed'))
        samples = bytearray()
        for frame in range(frames_per_slot * len(PATTERN)):
            enabled = PATTERN[frame // frames_per_slot]
            edge = min(frame % frames_per_slot, frames_per_slot - 1 - frame % frames_per_slot)
            gain = min(1.0, edge / (RATE * 0.01))
            values = [round(32767 * 0.2 * enabled * gain * math.sin(2 * math.pi * frequency * frame / RATE))
                      for frequency in FREQUENCIES]
            samples.extend(struct.pack('<hh', *values))
        output.writeframes(samples)


def analyze(path):
    with wave.open(str(path), 'rb') as recording:
        channels, width, rate, frames, compression = (recording.getnchannels(), recording.getsampwidth(),
            recording.getframerate(), recording.getnframes(), recording.getcomptype())
        if width != 2 or compression != 'NONE' or channels != 2:
            raise ValueError('Export uncompressed stereo 16-bit PCM WAV')
        if not 8000 <= rate <= 192000:
            raise ValueError('Recording sample rate must be between 8000 and 192000 Hz')
        data = recording.readframes(frames)
    if len(data) != frames * channels * width:
        raise ValueError('Incomplete WAV data')
    values = struct.unpack('<' + 'h' * (len(data) // 2), data)
    window = round(rate * 0.2)
    hop = max(1, round(rate * 0.05))
    slot = round(rate * SLOT)
    if frames < slot * (len(PATTERN) - 1) + window:
        raise ValueError('Recording is shorter than the complete test pattern')
    kernels = [([math.cos(2 * math.pi * frequency * i / rate) for i in range(window)],
                [math.sin(2 * math.pi * frequency * i / rate) for i in range(window)])
               for frequency in FREQUENCIES]
    # At each common time, measure each channel at both identifying frequencies.
    measurements = []
    for start in range(0, frames - window + 1, hop):
        result = []
        for channel in range(2):
            segment = values[start * 2 + channel:(start + window) * 2:2]
            levels = []
            for cosines, sines in kernels:
                real = sum(v * c for v, c in zip(segment, cosines))
                imag = sum(v * s for v, s in zip(segment, sines))
                levels.append(2 * math.hypot(real, imag) / (window * 32768))
            result.append(levels)
        measurements.append(result)
    offsets = [round(i * slot / hop) for i in range(len(PATTERN))]
    best = None
    for start in range(len(measurements) - offsets[-1]):
        metrics = []
        for channel in range(2):
            on = [measurements[start + offset][channel][channel]
                  for offset, enabled in zip(offsets, PATTERN) if enabled]
            off = [measurements[start + offset][channel][channel]
                   for offset, enabled in zip(offsets, PATTERN) if not enabled]
            other = [measurements[start + offset][channel][1 - channel]
                     for offset, enabled in zip(offsets, PATTERN) if enabled]
            minimum_on, maximum_off, maximum_other = min(on), max(off), max(other)
            contrast = minimum_on / max(maximum_off, 1e-7)
            separation = minimum_on / max(maximum_other, 1e-7)
            metrics.append((minimum_on, maximum_off, contrast, separation))
        # Select only viable candidates: a silent spur must not mask a real match.
        if all(on >= 0.001 and contrast >= 5 and separation >= 3
               for on, _, contrast, separation in metrics):
            score = min(min(contrast, separation) for _, _, contrast, separation in metrics)
            if best is None or score > best[0]:
                best = (score, start * hop / rate, metrics)
    if best is None:
        raise ValueError('Stereo pattern not detected with sufficient level, contrast and channel separation')
    _, start, metrics = best
    print(f'first_window_seconds={start:.3f} sample_rate={rate}')
    for channel, (on, off, contrast, separation) in enumerate(metrics):
        print(f'channel={channel + 1} frequency={FREQUENCIES[channel]} '
              f'minimum_on_amplitude={on:.6f} maximum_off_amplitude={off:.6f} '
              f'contrast={contrast:.2f} separation={separation:.2f}')
    print('Stereo pattern detected; complete the manual routing and removal checks separately.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('generate', 'analyze'))
    parser.add_argument('wav', type=Path)
    args = parser.parse_args()
    if args.action == 'generate':
        if args.wav.exists():
            raise ValueError(f'Refusing to overwrite {args.wav}')
        generate(args.wav)
    else:
        analyze(args.wav)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, wave.Error) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
