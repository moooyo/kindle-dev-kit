//! Single-thread background chapter pre-layout worker (`ChapterPrelayoutWorker`)
//! prioritizing `next_chapter` and `prev_chapter` with generation-based
//! cooperative cancellation so crossing chapter boundaries is instant.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kindle_text_layout::{
    CachedGlyphMeasurer, GlyphMeasurer, GlyphStyle, LaidOutPage, LayoutConfig, Paginator,
};

/// Scheduling priority for background chapter pagination (lower numeric rank
/// runs first).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum PrelayoutPriority {
    Immediate = 0,
    NextChapter = 1,
    PrevChapter = 2,
}

/// Cache identity for a pre-laid-out chapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PrelayoutKey {
    pub chapter_index: usize,
    pub layout_fingerprint: u64,
}

/// Input job queued onto [`ChapterPrelayoutWorker`].
#[derive(Clone, Debug)]
pub struct PrelayoutJob {
    pub key: PrelayoutKey,
    pub priority: PrelayoutPriority,
    pub text: Arc<str>,
    pub config: LayoutConfig,
}

/// Completed chapter layout ready for zero-copy installation into
/// [`crate::session::BookReaderController::set_chapter_arc_pages`].
#[derive(Clone, Debug)]
pub struct PrelayoutChapter {
    pub key: PrelayoutKey,
    pub pages: Vec<Arc<LaidOutPage>>,
    pub total_bytes: usize,
}

struct QueuedJob {
    generation: u64,
    job: PrelayoutJob,
}

struct SharedState {
    queue: Vec<QueuedJob>,
    ready: VecDeque<PrelayoutChapter>,
    max_cached_chapters: usize,
    shutdown: bool,
}

/// Background single-thread chapter pre-layout worker with priority scheduling,
/// page-granular generation cancellation, thread-local glyph advance caching,
/// and a bounded ready cache.
pub struct ChapterPrelayoutWorker {
    generation: Arc<AtomicU64>,
    font_epoch: Arc<AtomicU64>,
    state: Arc<Mutex<SharedState>>,
    wake_worker: Arc<Condvar>,
    wake_waiters: Arc<Condvar>,
    worker: Option<JoinHandle<()>>,
}

impl ChapterPrelayoutWorker {
    /// Spawn a dedicated background pre-layout thread using `measurer`.
    pub fn new<M: GlyphMeasurer + Send + Sync + 'static>(
        measurer: Arc<M>,
        max_cached_chapters: usize,
    ) -> Self {
        let generation = Arc::new(AtomicU64::new(1));
        let font_epoch = Arc::new(AtomicU64::new(0));
        let state = Arc::new(Mutex::new(SharedState {
            queue: Vec::new(),
            ready: VecDeque::new(),
            max_cached_chapters: max_cached_chapters.max(1),
            shutdown: false,
        }));
        let wake_worker = Arc::new(Condvar::new());
        let wake_waiters = Arc::new(Condvar::new());

        let t_gen = Arc::clone(&generation);
        let t_font_epoch = Arc::clone(&font_epoch);
        let t_state = Arc::clone(&state);
        let t_wake_worker = Arc::clone(&wake_worker);
        let t_wake_waiters = Arc::clone(&wake_waiters);

        let handle = thread::Builder::new()
            .name("book-prelayout".into())
            .spawn(move || {
                worker_loop(
                    measurer,
                    t_gen,
                    t_font_epoch,
                    t_state,
                    t_wake_worker,
                    t_wake_waiters,
                );
            })
            .expect("spawn book-prelayout worker thread");

        Self {
            generation,
            font_epoch,
            state,
            wake_worker,
            wake_waiters,
            worker: Some(handle),
        }
    }

    /// Current cancellation generation.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Cancel all queued and in-flight work by advancing the generation counter
    /// and dropping stale pending jobs.
    pub fn cancel_pending(&self) -> u64 {
        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.state.lock() {
            guard.queue.clear();
        }
        next_gen
    }

    /// Enqueue a single pre-layout job at the active generation. If the key is
    /// already cached as ready, does nothing. If already queued, upgrades its
    /// priority when the new job is higher priority.
    pub fn enqueue(&self, job: PrelayoutJob) {
        let active_gen = self.generation.load(Ordering::Acquire);
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if guard.ready.iter().any(|item| item.key == job.key) {
            return;
        }
        if let Some(existing) = guard.queue.iter_mut().find(|q| q.job.key == job.key) {
            existing.generation = active_gen;
            if job.priority < existing.job.priority {
                existing.job = job;
            }
        } else {
            guard.queue.push(QueuedJob {
                generation: active_gen,
                job,
            });
        }
        guard
            .queue
            .sort_by_key(|entry| (entry.job.priority, entry.job.key.chapter_index));
        self.wake_worker.notify_one();
    }

    /// Cancel stale work and enqueue neighboring chapters with strict priority
    /// (`next_chapter` before `prev_chapter`).
    pub fn enqueue_neighbors(
        &self,
        current_chapter: usize,
        next_text: Option<Arc<str>>,
        prev_text: Option<Arc<str>>,
        config: LayoutConfig,
        layout_fingerprint: u64,
    ) -> u64 {
        let active_gen = self.cancel_pending();
        if let Some(text) = next_text {
            self.enqueue(PrelayoutJob {
                key: PrelayoutKey {
                    chapter_index: current_chapter.saturating_add(1),
                    layout_fingerprint,
                },
                priority: PrelayoutPriority::NextChapter,
                text,
                config,
            });
        }
        if current_chapter > 0
            && let Some(text) = prev_text
        {
            self.enqueue(PrelayoutJob {
                key: PrelayoutKey {
                    chapter_index: current_chapter - 1,
                    layout_fingerprint,
                },
                priority: PrelayoutPriority::PrevChapter,
                text,
                config,
            });
        }
        active_gen
    }

    /// Clone a completed chapter out of the ready cache without removing it.
    pub fn peek_ready(&self, key: PrelayoutKey) -> Option<PrelayoutChapter> {
        let guard = self.state.lock().ok()?;
        guard.ready.iter().find(|c| c.key == key).cloned()
    }

    /// Remove and return a completed chapter from the ready cache.
    pub fn take_ready(&self, key: PrelayoutKey) -> Option<PrelayoutChapter> {
        let mut guard = self.state.lock().ok()?;
        let pos = guard.ready.iter().position(|c| c.key == key)?;
        guard.ready.remove(pos)
    }

    /// Block up to `timeout` waiting for `key` to appear in the ready cache.
    pub fn wait_for(&self, key: PrelayoutKey, timeout: Duration) -> Option<PrelayoutChapter> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(found) = guard.ready.iter().find(|c| c.key == key) {
                return Some(found.clone());
            }
            let now = Instant::now();
            if now >= deadline || guard.shutdown {
                return None;
            }
            let rem = deadline.saturating_duration_since(now);
            let (next_guard, wait_res) = self.wake_waiters.wait_timeout(guard, rem).ok()?;
            guard = next_guard;
            if wait_res.timed_out() {
                return guard.ready.iter().find(|c| c.key == key).cloned();
            }
        }
    }

    /// Clear all cached ready chapters (e.g. after a font-size change).
    pub fn clear_ready(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.ready.clear();
        }
    }

    /// Invalidate the worker thread's local [`CachedGlyphMeasurer`] and clear
    /// cached ready chapters (e.g. after swapping font faces).
    pub fn clear_font_cache(&self) {
        self.font_epoch.fetch_add(1, Ordering::AcqRel);
        self.clear_ready();
    }
}

impl Drop for ChapterPrelayoutWorker {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown = true;
            guard.queue.clear();
        }
        self.wake_worker.notify_all();
        self.wake_waiters.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

struct ArcMeasurer<M>(Arc<M>);

impl<M: GlyphMeasurer> GlyphMeasurer for ArcMeasurer<M> {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        self.0.advance(ch, font_size)
    }

    #[inline]
    fn advance_styled(&self, ch: char, font_size: f32, style: GlyphStyle) -> f32 {
        self.0.advance_styled(ch, font_size, style)
    }

    #[inline]
    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        self.0.kerning(left, right, font_size)
    }
}

fn worker_loop<M: GlyphMeasurer>(
    measurer: Arc<M>,
    generation: Arc<AtomicU64>,
    font_epoch: Arc<AtomicU64>,
    state: Arc<Mutex<SharedState>>,
    wake_worker: Arc<Condvar>,
    wake_waiters: Arc<Condvar>,
) {
    // Wrap the shared measurer in a thread-local O(1) CachedGlyphMeasurer so
    // background chapter pagination never contends on UI-thread font locks per char.
    let cached_measurer = CachedGlyphMeasurer::new(ArcMeasurer(measurer));
    let mut last_layout_fingerprint: Option<u64> = None;
    let mut last_font_epoch = font_epoch.load(Ordering::Acquire);

    loop {
        let next_item = {
            let Ok(mut guard) = state.lock() else {
                return;
            };
            while guard.queue.is_empty() && !guard.shutdown {
                let Ok(next_guard) = wake_worker.wait(guard) else {
                    return;
                };
                guard = next_guard;
            }
            if guard.shutdown {
                return;
            }
            guard.queue.remove(0)
        };

        if generation.load(Ordering::Acquire) != next_item.generation {
            continue;
        }

        // Flush worker-local glyph cache whenever the font epoch or layout/font
        // fingerprint changes so stale widths from a previous face are never reused.
        let cur_font_epoch = font_epoch.load(Ordering::Acquire);
        if cur_font_epoch != last_font_epoch
            || last_layout_fingerprint
                .is_some_and(|fp| fp != next_item.job.key.layout_fingerprint)
        {
            cached_measurer.clear_cache();
            last_font_epoch = cur_font_epoch;
        }
        last_layout_fingerprint = Some(next_item.job.key.layout_fingerprint);

        // Incremental page-by-page pagination with generation cancellation check
        // between every page so rapid chapter jumps abort within ~1 page.
        let mut pages: Vec<Arc<LaidOutPage>> = Vec::new();
        let mut cancelled = false;
        let paginator = Paginator::new(&next_item.job.text, next_item.job.config, &cached_measurer);
        for page in paginator {
            if generation.load(Ordering::Acquire) != next_item.generation {
                cancelled = true;
                break;
            }
            pages.push(Arc::new(page));
        }

        if cancelled || generation.load(Ordering::Acquire) != next_item.generation {
            continue;
        }

        let completed = PrelayoutChapter {
            key: next_item.job.key,
            pages,
            total_bytes: next_item.job.text.len(),
        };

        if let Ok(mut guard) = state.lock() {
            if let Some(pos) = guard.ready.iter().position(|c| c.key == completed.key) {
                guard.ready.remove(pos);
            }
            while guard.ready.len() >= guard.max_cached_chapters {
                guard.ready.pop_front();
            }
            guard.ready.push_back(completed);
            wake_waiters.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kindle_text_layout::EstimateMeasurer;

    #[test]
    fn worker_prelayouts_next_and_prev_chapters_and_cancels_stale_generation() {
        let worker = ChapterPrelayoutWorker::new(Arc::new(EstimateMeasurer), 4);
        let cfg = LayoutConfig {
            width: 300.0,
            height: 200.0,
            font_size: 20.0,
            ..LayoutConfig::default()
        };
        let fp = 0x1234_5678u64;
        let next_text: Arc<str> = Arc::from("下一章正文内容，测试后台单线程预排版队列。".repeat(20));
        let prev_text: Arc<str> = Arc::from("上一章正文内容，测试回退章节即时命中缓存。".repeat(20));

        worker.enqueue_neighbors(5, Some(next_text), Some(prev_text), cfg, fp);

        let next_key = PrelayoutKey {
            chapter_index: 6,
            layout_fingerprint: fp,
        };
        let prev_key = PrelayoutKey {
            chapter_index: 4,
            layout_fingerprint: fp,
        };

        let next_ready = worker
            .wait_for(next_key, Duration::from_secs(2))
            .expect("next chapter pre-laid out");
        assert!(!next_ready.pages.is_empty());

        let prev_ready = worker
            .wait_for(prev_key, Duration::from_secs(2))
            .expect("prev chapter pre-laid out");
        assert!(!prev_ready.pages.is_empty());

        let taken = worker.take_ready(next_key).expect("take_ready hit");
        assert_eq!(taken.pages.len(), next_ready.pages.len());
        assert!(worker.peek_ready(next_key).is_none());

        // Cancelling advances generation cleanly.
        let before = worker.generation();
        let after = worker.cancel_pending();
        assert!(after > before);
    }

    #[test]
    fn worker_caches_glyph_advances_thread_locally_and_clears_on_fingerprint_change() {
        use std::sync::atomic::AtomicUsize;

        struct CountingAtomicMeasurer {
            calls: AtomicUsize,
        }

        impl GlyphMeasurer for CountingAtomicMeasurer {
            fn advance(&self, ch: char, font_size: f32) -> f32 {
                self.calls.fetch_add(1, Ordering::Relaxed);
                EstimateMeasurer.advance(ch, font_size)
            }
        }

        let measurer = Arc::new(CountingAtomicMeasurer {
            calls: AtomicUsize::new(0),
        });
        let worker = ChapterPrelayoutWorker::new(Arc::clone(&measurer), 4);
        let cfg = LayoutConfig {
            width: 280.0,
            height: 200.0,
            font_size: 20.0,
            ..LayoutConfig::default()
        };
        let text: Arc<str> = Arc::from("甲乙丙丁戊己庚辛壬癸。".repeat(40));

        // Chapter 1 warms the worker-local CachedGlyphMeasurer (only unique glyphs measured).
        let k1 = PrelayoutKey {
            chapter_index: 1,
            layout_fingerprint: 0xAA,
        };
        worker.enqueue(PrelayoutJob {
            key: k1,
            priority: PrelayoutPriority::Immediate,
            text: Arc::clone(&text),
            config: cfg,
        });
        worker.wait_for(k1, Duration::from_secs(2)).expect("ch1 ready");
        let calls_after_ch1 = measurer.calls.load(Ordering::Relaxed);
        assert!(
            calls_after_ch1 <= 20,
            "expected thread-local cache to measure only unique glyphs, got {calls_after_ch1} calls"
        );

        // Chapter 2 with the same fingerprint hits the worker cache with zero new underlying calls.
        let k2 = PrelayoutKey {
            chapter_index: 2,
            layout_fingerprint: 0xAA,
        };
        worker.enqueue(PrelayoutJob {
            key: k2,
            priority: PrelayoutPriority::NextChapter,
            text: Arc::clone(&text),
            config: cfg,
        });
        worker.wait_for(k2, Duration::from_secs(2)).expect("ch2 ready");
        assert_eq!(
            measurer.calls.load(Ordering::Relaxed),
            calls_after_ch1,
            "same fingerprint should incur zero underlying measurer calls"
        );

        // Chapter 3 with a new font/layout fingerprint clears the worker cache and re-measures.
        let k3 = PrelayoutKey {
            chapter_index: 3,
            layout_fingerprint: 0xBB,
        };
        worker.enqueue(PrelayoutJob {
            key: k3,
            priority: PrelayoutPriority::Immediate,
            text: Arc::clone(&text),
            config: cfg,
        });
        worker.wait_for(k3, Duration::from_secs(2)).expect("ch3 ready");
        assert!(
            measurer.calls.load(Ordering::Relaxed) > calls_after_ch1,
            "fingerprint change must clear worker glyph cache"
        );
    }
}
