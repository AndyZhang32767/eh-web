//! Concurrent federated search interface reserved for unified multi-provider search.
//!
//! Executes per-provider searches in parallel with individual timeouts, isolates partial
//! failures, preserves native rankings & independent cursors, and fuses results with WRRF.

use crate::models::{ProviderError, ProviderErrorKind, SearchQuery};
use crate::search::{FederatedCursor, NormalizedQuery, RankedItem, WrrfConfig, fuse_weighted_rrf};
use crate::App;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct FederatedRequest {
    pub query: NormalizedQuery,
    pub providers: Vec<String>,
    pub cursor: FederatedCursor,
    pub timeout: Duration,
    pub wrrf: WrrfConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSearchOutcome {
    pub provider_id: String,
    pub ok: bool,
    pub weight: f64,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderError>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FederatedResponse {
    pub items: Vec<RankedItem>,
    pub cursor: FederatedCursor,
    pub has_more: bool,
    pub providers: Vec<ProviderSearchOutcome>,
}

/// Runs a normalized search concurrently across the requested providers, tolerating
/// individual provider timeouts or errors without failing the entire federated response.
pub async fn search_federated(app: &App, req: FederatedRequest) -> FederatedResponse {
    let cfg = app.config();
    let tasks = req.providers.iter().map(|provider_id| {
        let app = app.clone();
        let provider_id = provider_id.clone();
        let norm = req.query.clone();
        let cursor = req.cursor.get(&provider_id).map(ToOwned::to_owned);
        let weight = app.providers.search_weight(&cfg, &provider_id);
        let timeout = req.timeout;
        async move {
            let start = Instant::now();
            let adapted: SearchQuery = norm.adapt_for_provider(&app, &provider_id, cursor).await;
            let result = tokio::time::timeout(
                timeout,
                crate::search::execute_planned_search(
                    &app,
                    &provider_id,
                    &adapted,
                    &norm.source_site,
                ),
            )
            .await;
            let latency_ms = start.elapsed().as_millis() as u64;
            match result {
                Ok(Ok(res)) => (
                    provider_id.clone(),
                    weight,
                    res.galleries.clone(),
                    ProviderSearchOutcome {
                        provider_id,
                        ok: true,
                        weight,
                        count: res.galleries.len(),
                        total: res.total,
                        next_cursor: res.cursor.next,
                        latency_ms,
                        error: None,
                    },
                ),
                Ok(Err(err)) => {
                    let pe = ProviderError::from_http_error(&provider_id, &err);
                    (
                        provider_id.clone(),
                        weight,
                        Vec::new(),
                        ProviderSearchOutcome {
                            provider_id,
                            ok: false,
                            weight,
                            count: 0,
                            total: None,
                            next_cursor: None,
                            latency_ms,
                            error: Some(pe),
                        },
                    )
                }
                Err(_) => {
                    let pe = ProviderError::new(
                        &provider_id,
                        ProviderErrorKind::Timeout,
                        504,
                        format!("站点 {provider_id} 搜索超时"),
                    );
                    (
                        provider_id.clone(),
                        weight,
                        Vec::new(),
                        ProviderSearchOutcome {
                            provider_id,
                            ok: false,
                            weight,
                            count: 0,
                            total: None,
                            next_cursor: None,
                            latency_ms,
                            error: Some(pe),
                        },
                    )
                }
            }
        }
    });

    let completed = join_all(tasks).await;
    let mut next_cursor = FederatedCursor::new();
    let mut batches = Vec::with_capacity(completed.len());
    let mut outcomes = Vec::with_capacity(completed.len());

    for (provider_id, weight, galleries, outcome) in completed {
        next_cursor.set(&provider_id, outcome.next_cursor.clone());
        if outcome.ok && !galleries.is_empty() {
            batches.push((provider_id, weight, galleries));
        }
        outcomes.push(outcome);
    }

    let items = fuse_weighted_rrf(&batches, req.wrrf);
    let has_more = next_cursor.has_more();

    FederatedResponse {
        items,
        cursor: next_cursor,
        has_more,
        providers: outcomes,
    }
}
