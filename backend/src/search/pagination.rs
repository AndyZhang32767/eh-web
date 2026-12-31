//! Per-provider pagination cursor state for federated search.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tracks independent pagination cursors across multiple Providers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FederatedCursor {
    /// Map of `provider_id -> next_cursor` (`None` means that provider is exhausted).
    pub cursors: BTreeMap<String, Option<String>>,
}

impl FederatedCursor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, provider_id: impl Into<String>, next: Option<String>) {
        self.cursors.insert(provider_id.into(), next);
    }

    pub fn get(&self, provider_id: &str) -> Option<&str> {
        self.cursors.get(provider_id).and_then(|v| v.as_deref())
    }

    pub fn has_more(&self) -> bool {
        self.cursors.values().any(Option::is_some)
    }

    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Some(Self::default());
        }
        serde_json::from_str(trimmed).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_federated_cursors() {
        let mut cursor = FederatedCursor::new();
        cursor.set("eh", Some("next-123".into()));
        cursor.set("first", Some("2".into()));
        cursor.set("second", None);
        assert!(cursor.has_more());
        let encoded = cursor.encode();
        let decoded = FederatedCursor::decode(&encoded).unwrap();
        assert_eq!(decoded, cursor);
        assert_eq!(decoded.get("eh"), Some("next-123"));
        assert_eq!(decoded.get("second"), None);
    }
}
