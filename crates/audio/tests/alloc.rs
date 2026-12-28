//! The callback mixing path must not touch the heap: commands and clips are prepared by the main
//! thread, and the mix loop only reads preallocated state.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use audio::{Audio, AudioConfig, Clip, VoiceParams};

struct Counting;

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every method forwards to `System` with unchanged arguments; the counter is thread-local
// bookkeeping only.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACK.with(|track| {
            if track.get() {
                ALLOCS.with(|count| count.set(count.get() + 1));
            }
        });
        // SAFETY: the caller guarantees `layout` is valid for `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        TRACK.with(|track| {
            if track.get() {
                ALLOCS.with(|count| count.set(count.get() + 1));
            }
        });
        // SAFETY: the caller guarantees `layout` is valid for `System`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        TRACK.with(|track| {
            if track.get() {
                ALLOCS.with(|count| count.set(count.get() + 1));
            }
        });
        // SAFETY: `pointer` came from this allocator and `size` is the requested new size.
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from a matching allocation on this allocator.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn offline_mix_path_does_not_allocate_on_calling_thread() {
    let mut audio = Audio::new_offline(AudioConfig {
        max_voices: 64,
        max_clips: 4,
        max_streams: 1,
        sample_rate: 48_000,
    })
    .unwrap();
    let clip = audio
        .add_clip(Clip::from_samples(2, 48_000, vec![0.25; 48_000 * 2], None).unwrap())
        .unwrap();
    for _ in 0..64 {
        audio.play(clip, VoiceParams::default()).unwrap();
    }
    let mut warmup = vec![0.0f32; 512];
    audio.render_offline(&mut warmup).unwrap();

    let mut buffer = vec![0.0f32; 4_800 * 2];
    ALLOCS.with(|count| count.set(0));
    TRACK.with(|track| track.set(true));
    let rendered = audio.render_offline(&mut buffer);
    TRACK.with(|track| track.set(false));
    rendered.unwrap();
    let allocations = ALLOCS.with(Cell::get);
    assert_eq!(
        allocations, 0,
        "callback mix path allocated {allocations} times"
    );
    assert!(buffer.iter().all(|value| value.is_finite()));
}
