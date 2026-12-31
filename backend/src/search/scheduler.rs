//! Generic concurrent multi-branch search scheduler and intra-provider result fusion.
//!
//! Used by `fuzzy` providers (such as JM) as well as any multi-branch `specified` / `detailed`
//! query plan. Enforces per-provider pacing (>= 1s launch stagger, first task immediate),
//! bounded concurrency (default 3), query deduplication, in-flight request coalescing,
//! TTL caching, cancellation, HTTP 429 Retry-After backoff, HTTP 403 sibling abort,
//! and intra-provider deduplication before WRRF cross-provider ranking.

use crate::models::{GallerySummary, ProviderError, SearchCursor, SearchResult};
use crate::search::planner::{SearchBranch, SearchBranchCursor};
use crate::{Error, Result};
use base64::Engine as _;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, Semaphore, watch};

#[derive(Clone, Copy, Debug)]
pub struct SchedulerConfig {
    pub max_concurrency: usize,
    pub min_interval: Duration,
    pub timeout: Duration,
    pub cache_ttl: Duration,
    pub max_retries_429: u32,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 3,
            min_interval: Duration::from_secs(1),
            timeout: Duration::from_secs(20),
            cache_ttl: Duration::from_secs(45),
            max_retries_429: 1,
        }
    }
}

#[derive(Clone, Debug)]
pub enum BranchFetchError {
    RateLimited { retry_after_secs: u64, message: String },
    Forbidden { message: String },
    Failed { status: u16, message: String },
}

impl BranchFetchError {
    pub fn from_http_error(err: &Error) -> Self {
        match err.0 {
            429 => Self::RateLimited {
                retry_after_secs: parse_retry_after_from_msg(&err.1).unwrap_or(2),
                message: err.1.clone(),
            },
            403 => Self::Forbidden {
                message: err.1.clone(),
            },
            code => Self::Failed {
                status: code,
                message: err.1.clone(),
            },
        }
    }

    pub fn into_error(self) -> Error {
        match self {
            Self::RateLimited { message, .. } => Error(429, message),
            Self::Forbidden { message } => Error(403, message),
            Self::Failed { status, message } => Error(status, message),
        }
    }
}

fn parse_retry_after_from_msg(msg: &str) -> Option<u64> {
    let lower = msg.to_ascii_lowercase();
    let idx = lower.find("retry-after")?;
    let tail = &lower[idx + "retry-after".len()..];
    let digits: String = tail
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok().map(|s| s.clamp(1, 30))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchExecutionState {
    pub branch_id: String,
    pub native_query: String,
    pub matched_terms: Vec<String>,
    pub cursor: SearchBranchCursor,
    pub count: usize,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FusedBranchResult {
    pub result: SearchResult,
    pub branches: Vec<BranchExecutionState>,
    pub forbidden_aborted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiBranchCursor {
    pub branches: HashMap<String, SearchBranchCursor>,
}

impl MultiBranchCursor {
    pub fn encode(&self) -> Option<String> {
        if self.branches.values().all(|b| b.exhausted || b.next.is_none()) {
            return None;
        }
        let raw = serde_json::to_vec(self).ok()?;
        Some(format!(
            "mb:{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
        ))
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let b64 = raw.strip_prefix("mb:")?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(b64)
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

struct InFlightEntry {
    notify: Arc<Notify>,
    result: Mutex<Option<std::result::Result<SearchResult, BranchFetchError>>>,
}

struct ProviderState {
    semaphore: Arc<Semaphore>,
    max_concurrency: usize,
    next_launch_at: Mutex<Option<Instant>>,
    cache: Mutex<HashMap<String, (Instant, SearchResult)>>,
    inflight: Mutex<HashMap<String, Arc<InFlightEntry>>>,
}

impl ProviderState {
    fn new(max_concurrency: usize) -> Self {
        let cap = max_concurrency.clamp(1, 16);
        Self {
            semaphore: Arc::new(Semaphore::new(cap)),
            max_concurrency: cap,
            next_launch_at: Mutex::new(None),
            cache: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
        }
    }

    /// Reserves the next staggered launch instant without blocking until task completion.
    /// First task returns immediately; each subsequent task is spaced by at least `min_interval`.
    async fn reserve_launch_slot(&self, min_interval: Duration) -> Duration {
        let mut guard = self.next_launch_at.lock().await;
        let now = Instant::now();
        match *guard {
            None => {
                *guard = Some(now + min_interval);
                Duration::ZERO
            }
            Some(slot) if slot <= now => {
                *guard = Some(now + min_interval);
                Duration::ZERO
            }
            Some(slot) => {
                let wait = slot.saturating_duration_since(now);
                *guard = Some(slot + min_interval);
                wait
            }
        }
    }

    async fn push_backoff(&self, delay: Duration) {
        let mut guard = self.next_launch_at.lock().await;
        let target = Instant::now() + delay;
        match *guard {
            Some(cur) if cur >= target => {}
            _ => *guard = Some(target),
        }
    }
}

/// Centralized concurrent search scheduler shared across all Providers.
///
/// Each provider gets its own independent `ProviderState` (rate limiter, concurrency semaphore,
/// cache, and in-flight deduplication table), so distinct providers never block one another.
pub struct SearchScheduler {
    providers: Mutex<HashMap<String, Arc<ProviderState>>>,
}

impl Default for SearchScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchScheduler {
    pub fn new() -> Self {
        Self {
            providers: Mutex::new(HashMap::new()),
        }
    }

    async fn provider_state(&self, provider_id: &str, max_concurrency: usize) -> Arc<ProviderState> {
        let mut map = self.providers.lock().await;
        let desired = max_concurrency.clamp(1, 16);
        if let Some(existing) = map.get(provider_id)
            && existing.max_concurrency == desired
        {
            return existing.clone();
        }
        let state = Arc::new(ProviderState::new(desired));
        map.insert(provider_id.to_owned(), state.clone());
        state
    }

    /// Executes multiple `SearchBranch`es for one provider concurrently under strict pacing,
    /// concurrency limits, singleflight deduplication, HTTP 429 backoff, HTTP 403 sibling abort,
    /// and cancellation support, then fuses & deduplicates intra-provider results.
    pub async fn execute_branches<F, Fut>(
        &self,
        provider_id: &str,
        branches: Vec<SearchBranch>,
        incoming_cursor: Option<&MultiBranchCursor>,
        config: SchedulerConfig,
        cancel_rx: Option<watch::Receiver<bool>>,
        exec: F,
    ) -> Result<FusedBranchResult>
    where
        F: Fn(String, Option<String>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<SearchResult, BranchFetchError>> + Send,
    {
        let pstate = self
            .provider_state(provider_id, config.max_concurrency)
            .await;
        let exec = Arc::new(exec);

        // Internal abort channel triggered immediately on HTTP 403 or external cancellation.
        let (abort_tx, abort_rx) = watch::channel(false);
        let abort_tx = Arc::new(abort_tx);

        // Deduplicate branches with identical `(native_query, cursor)` before scheduling.
        let mut scheduled_branches = Vec::new();
        let mut seen_keys = HashSet::new();
        for mut b in branches {
            if let Some(prev) = incoming_cursor.and_then(|c| c.branches.get(&b.branch_id)) {
                if prev.exhausted {
                    continue;
                }
                b.cursor = prev.clone();
            }
            let key = format!(
                "{}::{}",
                b.native_query.to_lowercase(),
                b.cursor.next.as_deref().unwrap_or("")
            );
            if seen_keys.insert(key) {
                scheduled_branches.push(b);
            }
        }

        let tasks = scheduled_branches.into_iter().map(|branch| {
            let pstate = pstate.clone();
            let exec = exec.clone();
            let abort_tx = abort_tx.clone();
            let mut abort_rx = abort_rx.clone();
            let mut ext_cancel = cancel_rx.clone();
            let provider_id = provider_id.to_owned();
            async move {
                let is_cancelled = |a: &watch::Receiver<bool>, e: &Option<watch::Receiver<bool>>| {
                    *a.borrow() || e.as_ref().is_some_and(|r| *r.borrow())
                };
                if is_cancelled(&abort_rx, &ext_cancel) {
                    return (
                        branch,
                        Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        }),
                    );
                }

                let cache_key = format!(
                    "{provider_id}::{}::{}",
                    branch.native_query.to_lowercase(),
                    branch.cursor.next.as_deref().unwrap_or("")
                );

                // 1. Check short-TTL cache
                if config.cache_ttl > Duration::ZERO {
                    let guard = pstate.cache.lock().await;
                    if let Some((ts, cached)) = guard.get(&cache_key)
                        && ts.elapsed() < config.cache_ttl
                    {
                        return (branch, Ok(cached.clone()));
                    }
                }

                // 2. Singleflight in-flight deduplication: coalesce identical concurrent requests!
                let (entry, is_leader) = {
                    let mut inflight = pstate.inflight.lock().await;
                    if let Some(existing) = inflight.get(&cache_key) {
                        (existing.clone(), false)
                    } else {
                        let e = Arc::new(InFlightEntry {
                            notify: Arc::new(Notify::new()),
                            result: Mutex::new(None),
                        });
                        inflight.insert(cache_key.clone(), e.clone());
                        (e, true)
                    }
                };

                if !is_leader {
                    // Wait for the leader's result or cancellation
                    loop {
                        if let Some(res) = entry.result.lock().await.clone() {
                            return (branch, res);
                        }
                        if is_cancelled(&abort_rx, &ext_cancel) {
                            return (
                                branch,
                                Err(BranchFetchError::Failed {
                                    status: 499,
                                    message: "搜索任务已取消".into(),
                                }),
                            );
                        }
                        tokio::select! {
                            _ = entry.notify.notified() => {}
                            _ = abort_rx.changed() => {}
                            _ = async {
                                if let Some(ref mut rx) = ext_cancel {
                                    let _ = rx.changed().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => {}
                        }
                    }
                }

                // Leader executes the paced, concurrency-limited fetch (with 429 retry).
                let mut attempt = 0u32;
                let final_res = loop {
                    if is_cancelled(&abort_rx, &ext_cancel) {
                        break Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        });
                    }

                    // Reserve staggered launch slot BEFORE acquiring completion of prior tasks!
                    let wait = pstate.reserve_launch_slot(config.min_interval).await;
                    if !wait.is_zero() {
                        let slept = tokio::select! {
                            _ = tokio::time::sleep(wait) => true,
                            _ = abort_rx.changed() => false,
                            _ = async {
                                if let Some(ref mut rx) = ext_cancel {
                                    let _ = rx.changed().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => false,
                        };
                        if !slept || is_cancelled(&abort_rx, &ext_cancel) {
                            break Err(BranchFetchError::Failed {
                                status: 499,
                                message: "搜索任务已取消".into(),
                            });
                        }
                    }

                    // Acquire bounded concurrency permit
                    let permit = tokio::select! {
                        p = pstate.semaphore.clone().acquire_owned() => match p {
                            Ok(permit) => permit,
                            Err(_) => break Err(BranchFetchError::Failed {
                                status: 500,
                                message: "调度器信号量已关闭".into(),
                            }),
                        },
                        _ = abort_rx.changed() => break Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        }),
                        _ = async {
                            if let Some(ref mut rx) = ext_cancel {
                                let _ = rx.changed().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => break Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        }),
                    };

                    let call_fut = exec(branch.native_query.clone(), branch.cursor.next.clone());
                    let outcome = tokio::select! {
                        res = tokio::time::timeout(config.timeout, call_fut) => match res {
                            Ok(inner) => inner,
                            Err(_) => Err(BranchFetchError::Failed {
                                status: 504,
                                message: format!("分支 {} 搜索超时", branch.branch_id),
                            }),
                        },
                        _ = abort_rx.changed() => Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        }),
                        _ = async {
                            if let Some(ref mut rx) = ext_cancel {
                                let _ = rx.changed().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => Err(BranchFetchError::Failed {
                            status: 499,
                            message: "搜索任务已取消".into(),
                        }),
                    };
                    drop(permit);

                    match outcome {
                        Ok(res) => break Ok(res),
                        Err(BranchFetchError::Forbidden { message }) => {
                            // HTTP 403: immediately abort all sibling tasks — do NOT switch nodes!
                            let _ = abort_tx.send(true);
                            break Err(BranchFetchError::Forbidden { message });
                        }
                        Err(BranchFetchError::RateLimited {
                            retry_after_secs,
                            message,
                        }) => {
                            let delay = Duration::from_secs(retry_after_secs.max(1));
                            pstate.push_backoff(delay).await;
                            if attempt < config.max_retries_429 {
                                attempt += 1;
                                continue;
                            }
                            break Err(BranchFetchError::RateLimited {
                                retry_after_secs,
                                message,
                            });
                        }
                        Err(other) => break Err(other),
                    }
                };

                if let Ok(ref ok_res) = final_res
                    && config.cache_ttl > Duration::ZERO
                {
                    let mut cache = pstate.cache.lock().await;
                    if cache.len() >= 128 {
                        cache.retain(|_, (ts, _)| ts.elapsed() < config.cache_ttl);
                    }
                    cache.insert(cache_key.clone(), (Instant::now(), ok_res.clone()));
                }

                *entry.result.lock().await = Some(final_res.clone());
                entry.notify.notify_waiters();
                pstate.inflight.lock().await.remove(&cache_key);

                (branch, final_res)
            }
        });

        let outcomes = join_all(tasks).await;
        fuse_branch_outcomes(provider_id, outcomes, incoming_cursor)
    }
}

/// Fuses results from all branches of a SINGLE provider into one deduplicated `SearchResult`
/// (deduplicating by `(provider_id, gid)` and merging matched hit terms onto a single entry)
/// so the provider participates as ONE ranker in cross-provider WRRF.
pub fn fuse_branch_outcomes(
    provider_id: &str,
    outcomes: Vec<(SearchBranch, std::result::Result<SearchResult, BranchFetchError>)>,
    incoming_cursor: Option<&MultiBranchCursor>,
) -> Result<FusedBranchResult> {
    let mut fused_galleries: Vec<GallerySummary> = Vec::new();
    let mut index_by_gid: HashMap<String, usize> = HashMap::new();
    let mut hit_terms_by_gid: HashMap<String, Vec<String>> = HashMap::new();
    let mut branch_states = Vec::with_capacity(outcomes.len());
    let mut next_multi = incoming_cursor.cloned().unwrap_or_default();
    let mut any_ok = false;
    let mut forbidden_aborted = false;
    let mut first_err: Option<Error> = None;

    // Interleave round-robin across branches so top-ranked hits from every synonym surface fairly
    // without letting the first branch monopolize the top slots!
    let mut per_branch_items: Vec<(usize, Vec<GallerySummary>, Vec<String>)> = Vec::new();

    for (b_idx, (branch, outcome)) in outcomes.into_iter().enumerate() {
        match outcome {
            Ok(res) => {
                any_ok = true;
                let exhausted = res.cursor.next.is_none();
                let next_cur = SearchBranchCursor {
                    branch_id: branch.branch_id.clone(),
                    next: res.cursor.next.clone(),
                    exhausted,
                };
                next_multi
                    .branches
                    .insert(branch.branch_id.clone(), next_cur.clone());
                branch_states.push(BranchExecutionState {
                    branch_id: branch.branch_id.clone(),
                    native_query: branch.native_query.clone(),
                    matched_terms: branch.matched_terms.clone(),
                    cursor: next_cur,
                    count: res.galleries.len(),
                    ok: true,
                    error: None,
                });
                per_branch_items.push((b_idx, res.galleries, branch.matched_terms));
            }
            Err(err) => {
                if matches!(err, BranchFetchError::Forbidden { .. }) {
                    forbidden_aborted = true;
                }
                let e = err.into_error();
                let msg = e.1.clone();
                if first_err.is_none() {
                    first_err = Some(e);
                }
                let err_cur = SearchBranchCursor {
                    branch_id: branch.branch_id.clone(),
                    next: branch.cursor.next.clone(),
                    exhausted: true,
                };
                next_multi
                    .branches
                    .insert(branch.branch_id.clone(), err_cur.clone());
                branch_states.push(BranchExecutionState {
                    branch_id: branch.branch_id.clone(),
                    native_query: branch.native_query.clone(),
                    matched_terms: branch.matched_terms.clone(),
                    cursor: err_cur,
                    count: 0,
                    ok: false,
                    error: Some(msg),
                });
            }
        }
    }

    if !any_ok
        && let Some(err) = first_err
    {
        return Err(err);
    }

    let max_len = per_branch_items
        .iter()
        .map(|(_, items, _)| items.len())
        .max()
        .unwrap_or(0);

    for rank in 0..max_len {
        for (_, items, terms) in &per_branch_items {
            let Some(item) = items.get(rank) else {
                continue;
            };
            if let Some(&existing_idx) = index_by_gid.get(&item.gid) {
                let hits = hit_terms_by_gid.entry(item.gid.clone()).or_default();
                for t in terms {
                    if !hits.contains(t) {
                        hits.push(t.clone());
                    }
                }
                fused_galleries[existing_idx]
                    .extra
                    .insert("matchedTerms".into(), json!(hits));
            } else {
                let mut cloned = item.clone();
                cloned.native_rank = fused_galleries.len();
                let hits = terms.clone();
                if !hits.is_empty() {
                    cloned
                        .extra
                        .insert("matchedTerms".into(), json!(&hits));
                }
                hit_terms_by_gid.insert(cloned.gid.clone(), hits);
                index_by_gid.insert(cloned.gid.clone(), fused_galleries.len());
                fused_galleries.push(cloned);
            }
        }
    }

    let next_cursor_str = next_multi.encode();
    let mut extra = serde_json::Map::new();
    extra.insert("favCats".into(), json!([]));
    extra.insert("branches".into(), json!(&branch_states));
    if forbidden_aborted {
        extra.insert(
            "notice".into(),
            json!("上游返回 403 访问限制，已停止剩余并发子任务"),
        );
    } else if fused_galleries.is_empty() {
        extra.insert("notice".into(), json!("没有找到符合条件的画廊"));
    }

    let result = SearchResult {
        provider_id: provider_id.to_owned(),
        galleries: fused_galleries,
        cursor: SearchCursor {
            next: next_cursor_str,
            prev: None,
            page: None,
        },
        total: None,
        notice: extra
            .get("notice")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        extra,
    };

    Ok(FusedBranchResult {
        result,
        branches: branch_states,
        forbidden_aborted,
    })
}

#[allow(dead_code)]
fn _assert_error_compat(_: ProviderError) {}
