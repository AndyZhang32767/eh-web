//! Unified search layer owned by the core application.
//!
//! Search query normalization, cross-site tag mapping, per-provider cursors,
//! ranking weights, Weighted Reciprocal Rank Fusion (WRRF), deduplication,
//! and concurrent federated search orchestration all live here—never inside
//! individual Providers.

pub mod federated;
pub mod pagination;
pub mod query;
pub mod ranking;

pub use federated::{FederatedRequest, FederatedResponse, ProviderSearchOutcome, search_federated};
pub use pagination::FederatedCursor;
pub use query::NormalizedQuery;
pub use ranking::{RankedItem, WrrfConfig, fuse_weighted_rrf};
