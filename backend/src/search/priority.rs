//! 6-Level Cooperative Task Priority Coordinator (Section 29.3).
//!
//! Resource priority ordering (highest to lowest):
//! 1. `ActiveReading`            — user reading & image loading
//! 2. `ActiveSearch`             — user-initiated search
//! 3. `ManualRecommendation`     — user-initiated recommendation refresh
//! 4. `EnrichmentPrefetch`       — current-page enrichment & next-page prefetch
//! 5. `BackgroundRecommendation` — background startup / scheduled recommendation refresh
//! 6. `LowMaintenance`           — index maintenance & optional visual analysis
//!
//! Guarantees:
//! - Background recommendation & maintenance tasks cooperatively pause/yield whenever
//!   high-priority user reading or active search tasks are running.
//! - Background tasks share a bounded concurrency permit so they can NEVER monopolize
//!   all provider network slots.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskPriority {
    ActiveReading = 1,
    ActiveSearch = 2,
    ManualRecommendation = 3,
    EnrichmentPrefetch = 4,
    BackgroundRecommendation = 5,
    LowMaintenance = 6,
}

pub struct TaskPriorityCoordinator {
    active_high: AtomicUsize,
    idle_notify: Notify,
    bg_slots: Arc<Semaphore>,
}

impl Default for TaskPriorityCoordinator {
    fn default() -> Self {
        Self::new(2)
    }
}

impl TaskPriorityCoordinator {
    pub fn new(max_bg_concurrency: usize) -> Self {
        Self {
            active_high: AtomicUsize::new(0),
            idle_notify: Notify::new(),
            bg_slots: Arc::new(Semaphore::new(max_bg_concurrency.max(1))),
        }
    }

    /// Marks a Tier 1–2 user task (active reading or active search) as running.
    /// Background tasks (Tiers 5–6) will cooperatively pause until the returned guard drops.
    pub fn enter_high_priority(self: &Arc<Self>) -> HighPriorityGuard {
        self.active_high.fetch_add(1, Ordering::AcqRel);
        HighPriorityGuard {
            coord: self.clone(),
        }
    }

    pub fn active_high_priority_count(&self) -> usize {
        self.active_high.load(Ordering::Acquire)
    }

    /// Cooperatively yields/pauses low-priority tasks (Tiers 5–6) while any Tier 1–2
    /// user task is active. Returns `false` if cancelled while waiting.
    pub async fn wait_if_preempted(
        &self,
        priority: TaskPriority,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> bool {
        if priority < TaskPriority::BackgroundRecommendation {
            return true;
        }
        let mut cancel_opt = cancel;
        while self.active_high.load(Ordering::Acquire) > 0 {
            let notified = self.idle_notify.notified();
            if self.active_high.load(Ordering::Acquire) == 0 {
                break;
            }
            if let Some(ref mut rx) = cancel_opt {
                if *rx.borrow() {
                    return false;
                }
                tokio::select! {
                    _ = notified => {}
                    changed = rx.changed() => {
                        if changed.is_err() || *rx.borrow() {
                            return false;
                        }
                    }
                }
            } else {
                notified.await;
            }
        }
        true
    }

    /// Acquires a bounded background execution slot for Tier 5–6 tasks so they never
    /// starve active searches or reading requests.
    pub async fn acquire_background_slot(&self) -> Option<OwnedSemaphorePermit> {
        self.bg_slots.clone().acquire_owned().await.ok()
    }
}

pub struct HighPriorityGuard {
    coord: Arc<TaskPriorityCoordinator>,
}

impl Drop for HighPriorityGuard {
    fn drop(&mut self) {
        let prev = self.coord.active_high.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            self.coord.idle_notify.notify_waiters();
        }
    }
}
