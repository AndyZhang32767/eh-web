//! Query normalization and cross-provider query adaptation.

use crate::models::{SearchCursor, SearchQuery};
use crate::{App, tags};
use std::collections::HashMap;

/// Normalized search intent created by the core search engine before dispatching to
/// one or more Providers.
#[derive(Clone, Debug)]
pub struct NormalizedQuery {
    pub source_site: String,
    pub raw_text: String,
    pub kind: String,
    pub languages: Vec<String>,
    pub categories: Vec<String>,
    pub sort: String,
    pub min_pages: Option<usize>,
    pub max_pages: Option<usize>,
    pub min_rating: Option<u8>,
}

impl NormalizedQuery {
    pub fn from_search_query(source_site: impl Into<String>, q: &SearchQuery) -> Self {
        Self {
            source_site: source_site.into(),
            raw_text: q.text.trim().to_owned(),
            kind: if q.kind.is_empty() {
                "home".into()
            } else {
                q.kind.clone()
            },
            languages: q.languages.clone(),
            categories: q.categories.clone(),
            sort: q.sort.clone(),
            min_pages: q.min_pages,
            max_pages: q.max_pages,
            min_rating: q.min_rating,
        }
    }

    /// Adapts this normalized query for a specific target provider via the central tag mapper.
    pub async fn adapt_for_provider(
        &self,
        app: &App,
        target_provider: &str,
        cursor: Option<String>,
    ) -> SearchQuery {
        let source_lang_param = app
            .providers
            .capabilities(&self.source_site)
            .and_then(|c| c.search.language_param);
        let countries = if source_lang_param.as_deref() == Some("countries") {
            self.languages.join(",")
        } else {
            String::new()
        };
        let mapped = tags::map_query(
            app,
            &self.source_site,
            target_provider,
            &self.raw_text,
            &countries,
        )
        .await;
        let query_text = mapped["query"].as_str().unwrap_or(&self.raw_text).trim().to_owned();
        let mapped_countries = mapped["countries"].as_str().unwrap_or("").trim().to_owned();
        let mapped_lang = mapped["lang"].as_str().unwrap_or("").trim().to_owned();

        let mut raw = HashMap::new();
        raw.insert("type".into(), self.kind.clone());
        // When UTD is loaded, pass raw user query directly so `execute_planned_search`
        // performs full capability-driven (`specified` / `detailed` / `fuzzy`) planning
        // without double-translating. Keep legacy `map_query` for language/country extraction
        // and offline fallback.
        let effective_query = if app.utd.is_loaded() && !self.raw_text.is_empty() {
            self.raw_text.clone()
        } else {
            query_text
        };
        if !effective_query.is_empty() {
            raw.insert("search".into(), effective_query.clone());
        }
        if !mapped_countries.is_empty() {
            raw.insert("countries".into(), mapped_countries);
        }
        if !mapped_lang.is_empty() {
            raw.insert("lang".into(), mapped_lang);
        } else if !self.languages.is_empty()
            && let Some(target_caps) = app.providers.capabilities(target_provider)
            && let Some(lang_param) = target_caps.search.language_param.as_deref()
            && lang_param != "countries"
        {
            let first = &self.languages[0];
            let mapped_val = target_caps
                .search
                .language_param_map
                .get(first)
                .cloned()
                .unwrap_or_else(|| first.clone());
            raw.insert(lang_param.to_owned(), mapped_val);
        }
        if !self.sort.is_empty() {
            raw.insert("sort".into(), self.sort.clone());
        }
        if let Some(min) = self.min_pages {
            raw.insert("minPages".into(), min.to_string());
        }
        if let Some(max) = self.max_pages {
            raw.insert("maxPages".into(), max.to_string());
        }
        if let Some(rating) = self.min_rating {
            raw.insert("minRating".into(), rating.to_string());
        }
        if let Some(next) = cursor.as_deref().filter(|s| !s.is_empty()) {
            raw.insert("next".into(), next.to_owned());
        }

        let mut adapted = SearchQuery::from_raw(raw);
        adapted.cursor = SearchCursor {
            next: cursor,
            prev: None,
            page: None,
        };
        adapted
    }
}
