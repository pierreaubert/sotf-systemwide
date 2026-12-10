use crate::allocation::Window;
use crate::cpal_capture::{CaptureQueue, drain_frames};
use crate::pipewire_pcm::StreamData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

fn stereo_queue() -> StreamData {
    StreamData {
        queue: Arc::new(CaptureQueue::with_capacity_samples(8)),
        capacity: Arc::new(AtomicUsize::new(8)),
        drops: Arc::new(AtomicU64::new(0)),
        channels: 2,
    }
}

fn drain(stream: &StreamData, capacity: usize) -> Vec<f32> {
    let mut buffer = vec![f32::NAN; capacity];
    let frames = drain_frames(&stream.queue, 2, &mut buffer);
    buffer.truncate(frames * 2);
    buffer
}

#[test]
fn packed_frames_reach_the_queue_without_callback_allocations() {
    let stream = stereo_queue();
    let bytes: Vec<_> = (1..=12).flat_map(|n| (n as f32).to_le_bytes()).collect();
    let window = Window::begin();
    // One 6-frame block into an 8-sample ring: dropped whole and counted.
    stream.push_chunk(&bytes, 0, bytes.len(), 0, false);
    let counts = window.finish();
    assert_eq!((counts.allocations, counts.deallocations), (0, 0));
    assert_eq!(stream.drops.load(Ordering::Relaxed), 6);
    assert!(stream.queue.len_samples() == 0);
    // A fitting 4-frame block reaches the queue intact.
    let window = Window::begin();
    stream.push_chunk(&bytes, 0, 32, 0, false);
    let counts = window.finish();
    assert_eq!((counts.allocations, counts.deallocations), (0, 0));
    assert_eq!(
        drain(&stream, 8),
        (1..=8).map(|n| n as f32).collect::<Vec<_>>()
    );
}

#[test]
fn wrapped_padded_frames_keep_channel_order_and_ignore_a_partial_frame() {
    let stream = stereo_queue();
    let mut payload = Vec::new();
    for frame in [[1.0_f32, -1.0], [2.0, -2.0]] {
        payload.extend(frame.into_iter().flat_map(f32::to_le_bytes));
        payload.extend([0xff; 3]);
    }
    payload.extend(3.0_f32.to_le_bytes());
    let len = payload.len();
    // Start two bytes from the end of the mapped buffer, splitting a sample.
    payload.rotate_left(2);
    let window = Window::begin();
    stream.push_chunk(&payload, 2 * len - 2, len + 99, 11, false);
    let counts = window.finish();
    assert_eq!((counts.allocations, counts.deallocations), (0, 0));
    assert_eq!(drain(&stream, 8), [1.0, -1.0, 2.0, -2.0]);
}

#[test]
fn silent_chunks_preserve_time_and_invalid_strides_do_not_emit_audio() {
    let stream = stereo_queue();
    let bytes = [0x33; 17];
    for stride in [-8, 4] {
        stream.push_chunk(&bytes, 1, 16, stride, false);
    }
    stream.push_chunk(&[], 8, 100, 8, false);
    stream.push_chunk(&bytes, 4, 16, 8, true);
    assert_eq!(drain(&stream, 8), [0.0; 4]);
}
