use crate::cpal_capture::{CaptureQueue, push_samples};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};

pub(super) struct StreamData {
    pub(super) queue: Arc<CaptureQueue>,
    pub(super) capacity: Arc<AtomicUsize>,
    pub(super) drops: Arc<AtomicU64>,
    pub(super) channels: usize,
}

impl StreamData {
    pub(super) fn push_chunk(
        &self,
        bytes: &[u8],
        offset: usize,
        size: usize,
        stride: i32,
        silent: bool,
    ) {
        let frame_bytes = self.channels * size_of::<f32>();
        let size = size.min(bytes.len());
        if frame_bytes == 0 || size < frame_bytes {
            return;
        }
        let stride = match usize::try_from(stride) {
            Ok(0) => frame_bytes,
            Ok(stride) if stride >= frame_bytes => stride,
            _ => return,
        };
        let frames = 1 + (size - frame_bytes) / stride;
        let samples = frames * self.channels;
        if silent {
            self.push(std::iter::repeat_n(0.0, samples));
            return;
        }

        let (prefix, suffix) = bytes.split_at(offset % bytes.len());
        if stride == frame_bytes && size <= suffix.len() {
            let (words, _) = suffix[..size].as_chunks::<4>();
            self.push(words.iter().copied().map(f32::from_le_bytes));
            return;
        }

        // SPA permits the valid region to wrap around the end of the mapping.
        let byte_at = |index: usize| {
            if index < suffix.len() {
                suffix[index]
            } else {
                prefix[index - suffix.len()]
            }
        };
        self.push((0..samples).map(|index| {
            let start =
                (index / self.channels) * stride + (index % self.channels) * size_of::<f32>();
            f32::from_le_bytes(std::array::from_fn(|i| byte_at(start + i)))
        }));
    }

    fn push(&self, samples: impl ExactSizeIterator<Item = f32>) {
        push_samples(
            &self.queue,
            &self.capacity,
            &self.drops,
            self.channels,
            samples,
        );
    }
}
