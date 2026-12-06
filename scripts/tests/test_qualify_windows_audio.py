"""The hardware verifier checks stereo identity and the complete gated signal."""

from array import array
import importlib.util
import math
from pathlib import Path
import sys
import tempfile
import unittest
import wave

SCRIPT = Path(__file__).resolve().parents[1] / 'qualify_windows_audio.py'
spec = importlib.util.spec_from_file_location('qualify_windows_audio', SCRIPT)
audio = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audio)


class SignalTest(unittest.TestCase):
    def test_stereo_qualification(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'signal.wav'
            audio.generate(path)
            with wave.open(str(path), 'rb') as source:
                samples = array('h', source.readframes(source.getnframes()))
            if sys.byteorder != 'little':
                samples.byteswap()

            def write(values, channels=2):
                values = array('h', values)
                if sys.byteorder != 'little':
                    values.byteswap()
                with wave.open(str(path), 'wb') as target:
                    target.setparams((channels, 2, audio.RATE, 0, 'NONE', 'not compressed'))
                    target.writeframes(values.tobytes())

            def fails(values, channels=2):
                write(values, channels)
                with self.assertRaises(ValueError):
                    audio.analyze(path)

            # The quieter, higher-contrast pattern must not mask the real one.
            quiet = array('h', (round(value / 1000) for value in samples))
            silence = array('h', [0]) * (audio.RATE * 2)
            write(silence + quiet + silence + samples + silence)
            audio.analyze(path)
            fails(silence * 8)
            fails(array('h', (v for i in range(0, len(samples), 2)
                               for v in (samples[i], 0))))
            fails(array('h', (v for i in range(0, len(samples), 2)
                               for v in (samples[i], samples[i]))))
            fails(array('h', (v for i in range(0, len(samples), 2)
                               for v in (samples[i + 1], samples[i]))))
            fails(samples[::2], channels=1)
            delayed = array('h', samples)
            shift = round(audio.RATE * audio.SLOT)
            delayed[1::2] = array('h', [0]) * shift + samples[1:-2 * shift:2]
            fails(delayed)
            fails(quiet)
            # Complementary gating must not correlate with the known pattern.
            slot = round(audio.SLOT * audio.RATE)
            inverted = array('h')
            continuous = array('h')
            for frame in range(slot * len(audio.PATTERN)):
                values = [round(6000 * math.sin(2 * math.pi * f * frame / audio.RATE))
                          for f in audio.FREQUENCIES]
                continuous.extend(values)
                inverted.extend(v if not audio.PATTERN[frame // slot] else 0 for v in values)
            fails(inverted)
            fails(continuous)


if __name__ == '__main__':
    unittest.main()
