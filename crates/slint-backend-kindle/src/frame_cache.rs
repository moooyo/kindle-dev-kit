//! Bounded LRU cache of pre-rendered Gray8 frames with automatic offscreen
//! buffer recycling back into `slint-backend-kindle`'s thread-local pool.

use std::hash::Hash;
use std::sync::Arc;

use kindle_hw::epdc::PreRenderedGrayFrame;
use kindle_hw::weighted_lru::{OversizePolicy, WeightedLru};

use crate::recycle_offscreen_gray_buffer;

/// Bounded LRU cache of `Arc<PreRenderedGrayFrame>` entries that automatically
/// recycles evicted or cleared pixel buffers to avoid per-turn musl `mmap`
/// page faults.
pub struct PrerenderedFrameCache<K: Eq + Hash + Clone> {
    lru: WeightedLru<K, Arc<PreRenderedGrayFrame>>,
    generation: u64,
}

fn recycle_frame(frame: Arc<PreRenderedGrayFrame>) {
    if let Ok(inner) = Arc::try_unwrap(frame) {
        recycle_offscreen_gray_buffer(inner.pixels);
    }
}

impl<K: Eq + Hash + Clone> PrerenderedFrameCache<K> {
    /// Create a cache bounded by maximum entry count and optional byte ceiling.
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            lru: WeightedLru::new(max_bytes, Some(max_entries)),
            generation: 0,
        }
    }

    /// Monotonically advance and return the next generation token.
    pub fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.lru.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.lru.total_bytes()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.lru.peek(key).is_some()
    }

    pub fn peek(&self, key: &K) -> Option<&Arc<PreRenderedGrayFrame>> {
        self.lru.peek(key)
    }

    pub fn get(&mut self, key: &K) -> Option<Arc<PreRenderedGrayFrame>> {
        self.lru.get(key).cloned()
    }

    /// Insert a pre-rendered frame weighted by its pixel buffer length,
    /// recycling any replaced or evicted frame's Gray8 buffer immediately.
    pub fn insert(&mut self, key: K, frame: Arc<PreRenderedGrayFrame>) -> bool {
        let weight = frame.pixels.len().max(1);
        let outcome = self
            .lru
            .insert(key, frame, weight, OversizePolicy::RemoveExisting);
        if let Some(old) = outcome.replaced {
            recycle_frame(old);
        }
        for (_, evicted) in outcome.evicted {
            recycle_frame(evicted);
        }
        outcome.inserted
    }

    pub fn remove(&mut self, key: &K) -> Option<Arc<PreRenderedGrayFrame>> {
        self.lru.remove(key).map(|(frame, _)| frame)
    }

    /// Clear all cached frames and recycle their exclusive pixel buffers.
    pub fn clear(&mut self) {
        for (_, frame) in self.lru.drain_all() {
            recycle_frame(frame);
        }
    }
}

impl<K: Eq + Hash + Clone> Drop for PrerenderedFrameCache<K> {
    fn drop(&mut self) {
        for (_, frame) in self.lru.drain_all() {
            recycle_frame(frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kindle_hw::epdc::FrameRenderSpec;

    fn sample_frame(fill: u8, bytes: usize) -> Arc<PreRenderedGrayFrame> {
        Arc::new(PreRenderedGrayFrame {
            spec: FrameRenderSpec {
                width: bytes as u32,
                height: 1,
                rotation: 0,
                invert: false,
                black_and_white: false,
            },
            pixels: Arc::new(vec![fill; bytes]),
            paper_gray: 0xFF,
        })
    }

    #[test]
    fn evicts_and_recycles_oldest_frames_under_entry_and_byte_caps() {
        let mut cache = PrerenderedFrameCache::new(2, 2048);
        assert_eq!(cache.next_generation(), 1);
        assert_eq!(cache.next_generation(), 2);

        assert!(cache.insert(1u32, sample_frame(0x10, 512)));
        assert!(cache.insert(2u32, sample_frame(0x20, 512)));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 1024);

        // Promote key 1 so key 2 is evicted on inserting key 3.
        assert!(cache.get(&1).is_some());
        assert!(cache.insert(3u32, sample_frame(0x30, 512)));
        assert!(cache.contains(&1));
        assert!(!cache.contains(&2));
        assert!(cache.contains(&3));

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
    }
}
