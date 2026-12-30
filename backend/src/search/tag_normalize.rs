//! Unified Provider Tag Parser, Invalid Tag Sanitizer, and EH-Standard UTD Translator.
//!
//! Single source of truth across reading progress, explicit feedback, history backfill,
//! recommendation metadata enrichment, and visual preference profile visualization.
//!
//! Supported Provider Tag JSON formats:
//! 1. Flat string array (`["schoolgirl", "full color"]`)
//! 2. `namespace:name` string array (`["female:schoolgirl", "other:full color"]`)
//! 3. Namespace-keyed object (`{"female": ["schoolgirl", {"name": "elf"}]}`)
//! 4. Grouped object array — actual EH / EX / NH / HT / JM `gallery.tags` format:
//!    `[{"namespace": "female", "translation": "女性", "tags": [{"name": "schoolgirl", "ns": "female"}]}]`
//! 5. Flat tag object array (`[{"name": "schoolgirl", "ns": "female"}, {"tag": "elf", "female": 1}]`)

use crate::tags::Dictionary;
use crate::utd::{EvidenceKind, MatchKind, UtdService};
use serde_json::Value;
use std::collections::HashSet;

/// Returns `true` if a raw tag string is malformed or resulted from broken JS serialization
/// (e.g. `[object Object]`, `null`, `undefined`, empty, JSON blob, or broken `ns:` / `:name`).
pub fn is_invalid_tag_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if is_invalid_atom(&lower) {
        return true;
    }
    if lower.contains("[object ") && lower.contains(']') {
        return true;
    }
    if (lower.starts_with('{') && lower.ends_with('}'))
        || (lower.starts_with('[') && lower.ends_with(']'))
    {
        return true;
    }
    if let Some((ns, val)) = lower.split_once(':') {
        let ns_t = ns.trim();
        let val_t = val.trim();
        if ns_t.is_empty() || val_t.is_empty() || is_invalid_atom(ns_t) || is_invalid_atom(val_t) {
            return true;
        }
    }
    false
}

fn is_invalid_atom(lower: &str) -> bool {
    matches!(
        lower,
        "" | "null"
            | "undefined"
            | "nan"
            | "none"
            | "[object object]"
            | "[object array]"
            | "[object null]"
            | "[object undefined]"
    )
}

/// Formats an optional namespace + native tag name into a clean lowercase tag token,
/// rejecting invalid atoms and never stringifying objects.
fn format_clean_tag(ns_opt: Option<&str>, name_raw: &str) -> Option<String> {
    let name_trimmed = name_raw.trim();
    if name_trimmed.is_empty() || is_invalid_tag_token(name_trimmed) {
        return None;
    }
    // If `name_trimmed` already carries an explicit `ns:val`, keep it directly!
    if name_trimmed.contains(':') {
        return Some(name_trimmed.to_ascii_lowercase());
    }
    let ns_clean = ns_opt
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_invalid_atom(&s.to_ascii_lowercase()));
    let combined = match ns_clean {
        Some(ns) => format!("{}:{}", ns.to_ascii_lowercase(), name_trimmed.to_ascii_lowercase()),
        None => name_trimmed.to_ascii_lowercase(),
    };
    if is_invalid_tag_token(&combined) {
        None
    } else {
        Some(combined)
    }
}

/// Extracts a single tag object (`{ name / tag / raw, ns / namespace / female / male }`)
/// using an optional enclosing group namespace.
fn extract_tag_object(obj: &serde_json::Map<String, Value>, group_ns: Option<&str>) -> Option<String> {
    let name = obj
        .get("name")
        .or_else(|| obj.get("tag"))
        .or_else(|| obj.get("raw"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let mut ns = obj
        .get("ns")
        .or_else(|| obj.get("namespace"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(group_ns);

    // Hitomi raw tag objects encode gender via `female: 1` / `male: 1`
    if ns.is_none() || ns == Some("tag") {
        let is_female = obj
            .get("female")
            .is_some_and(|v| v.as_i64() == Some(1) || v.as_str() == Some("1") || v.as_bool() == Some(true));
        let is_male = obj
            .get("male")
            .is_some_and(|v| v.as_i64() == Some(1) || v.as_str() == Some("1") || v.as_bool() == Some(true));
        if is_female {
            ns = Some("female");
        } else if is_male {
            ns = Some("male");
        }
    }

    format_clean_tag(ns, name)
}

/// Unified Provider Tag JSON parser supporting ALL 5 provider formats cleanly without ever
/// converting objects into `[object Object]` strings.
pub fn parse_provider_tags_value(val: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push = |tag: String| {
        if !tag.is_empty() && !is_invalid_tag_token(&tag) && seen.insert(tag.clone()) {
            out.push(tag);
        }
    };

    match val {
        Value::String(s) => {
            if let Some(clean) = format_clean_tag(None, s) {
                push(clean);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(s) => {
                        if let Some(clean) = format_clean_tag(None, s) {
                            push(clean);
                        }
                    }
                    Value::Object(obj) => {
                        // Format 4: Grouped object `{ namespace, translation?, tags: [...] }`
                        if let Some(sub_arr) = obj.get("tags").and_then(|v| v.as_array()) {
                            let group_ns = obj
                                .get("namespace")
                                .or_else(|| obj.get("ns"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            for sub in sub_arr {
                                match sub {
                                    Value::String(s) => {
                                        if let Some(clean) = format_clean_tag(group_ns, s) {
                                            push(clean);
                                        }
                                    }
                                    Value::Object(sub_obj) => {
                                        if let Some(clean) = extract_tag_object(sub_obj, group_ns) {
                                            push(clean);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else if let Some(clean) = extract_tag_object(obj, None) {
                            // Format 5: Flat tag object `{ name, ns?, namespace? }`
                            push(clean);
                        }
                    }
                    _ => {}
                }
            }
        }
        Value::Object(map) => {
            // Check if the object itself is a single group `{ namespace, tags: [...] }` or single tag `{ name, ns }`
            if map.get("tags").and_then(|v| v.as_array()).is_some()
                && map.get("namespace").and_then(|v| v.as_str()).is_some()
            {
                return parse_provider_tags_value(&Value::Array(vec![val.clone()]));
            }
            if map.get("name").and_then(|v| v.as_str()).is_some()
                && (map.get("ns").is_some() || map.get("namespace").is_some())
            {
                if let Some(clean) = extract_tag_object(map, None) {
                    push(clean);
                }
                return out;
            }
            // Format 3: Namespace-keyed map `{ "female": ["schoolgirl", { "name": "elf" }] }`
            for (ns, vals) in map {
                let ns_clean = ns.trim();
                let ns_opt = (!ns_clean.is_empty()).then_some(ns_clean);
                match vals {
                    Value::Array(arr) => {
                        for item in arr {
                            match item {
                                Value::String(s) => {
                                    if let Some(clean) = format_clean_tag(ns_opt, s) {
                                        push(clean);
                                    }
                                }
                                Value::Object(sub_obj) => {
                                    if let Some(clean) = extract_tag_object(sub_obj, ns_opt) {
                                        push(clean);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Value::String(s) => {
                        if let Some(clean) = format_clean_tag(ns_opt, s) {
                            push(clean);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    out
}

/// Sanitizes an existing list of tag strings, returning `(clean_unique_tags, invalid_removed_count)`.
pub fn sanitize_tag_list(raw: &[String]) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut removed = 0usize;
    for t in raw {
        if is_invalid_tag_token(t) {
            removed += 1;
            continue;
        }
        let clean = t.trim().to_ascii_lowercase();
        if seen.insert(clean.clone()) {
            out.push(clean);
        }
    }
    (out, removed)
}

/// Returns `true` if a tag list is empty, contains any invalid token (`[object Object]`, `null`, etc.),
/// or yields zero valid tags after sanitization.
pub fn tags_need_repair_or_backfill(raw: &[String]) -> bool {
    if raw.is_empty() {
        return true;
    }
    let (clean, removed) = sanitize_tag_list(raw);
    removed > 0 || clean.is_empty()
}

/// Canonical EH-standardized tag resolution returned by the single shared tag formatter
/// used across all visualization, TF-IDF clustering, timeline, and tag distribution views.
#[derive(Clone, Debug)]
pub struct ResolvedEhTag {
    pub provider_id: String,
    pub native_tag: String,
    /// UTD Concept ID when unambiguously mapped (`None` when unmapped or ambiguous).
    pub concept_id: Option<String>,
    pub eh_namespace: Option<String>,
    pub eh_name: Option<String>,
    /// Stable cross-language identity key (`concept_id` if mapped, else `unmapped:<native>`).
    pub canonical_key: String,
    pub mapped: bool,
    pub ambiguous: bool,
    /// Display text strictly formatted via EH translation for `ui_lang` (`zh-CN` / `zh-TW` / `en`).
    pub label: String,
    pub reliability: f64,
}

fn eh_dict_translate(eh_dict: Option<&Dictionary>, ns: &str, name: &str) -> Option<String> {
    eh_dict?
        .translate_eh_tag(ns, name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Formats an EH concept `(eh_ns, eh_name, cn, tw)` into the exact UI language using EH translations:
/// - `zh-CN`: EH 简体翻译 (UTD `cn` -> EH `Dictionary` -> `tw` -> `eh_name`)
/// - `zh-TW`: EH 繁体翻译 (UTD `tw` -> `cn` -> EH `Dictionary` -> `eh_name`)
/// - `en`: EH 英文标准名称 (`eh_name`)
fn format_eh_label(
    eh_dict: Option<&Dictionary>,
    eh_ns: &str,
    eh_name: &str,
    cn: Option<&str>,
    tw: Option<&str>,
    ui_lang: &str,
) -> String {
    match ui_lang {
        "en" => eh_name.to_owned(),
        "zh-TW" => tw
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| cn.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
            .or_else(|| eh_dict_translate(eh_dict, eh_ns, eh_name))
            .unwrap_or_else(|| eh_name.to_owned()),
        _ => cn
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| eh_dict_translate(eh_dict, eh_ns, eh_name))
            .or_else(|| tw.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
            .unwrap_or_else(|| eh_name.to_owned()),
    }
}

/// Resolves any provider's native tag (or stored UTD Concept ID) through UTD using the source
/// provider identity, maps to the EH standard concept, and formats strictly with EH translations.
///
/// Guarantees:
/// - Rejects invalid/garbage tokens (`[object Object]`, `null`, etc.) returning `None`.
/// - Resolves with `provider_id` as UTD source (`ex` -> `eh`, empty -> `auto`) and `"eh"` as target.
/// - Never guesses or picks the first concept on `MatchKind::Ambiguous`.
/// - Marks unmapped tags independently (`mapped: false`, `canonical_key: "unmapped:<native>"`).
/// - Language switches ONLY alter `label`; `canonical_key` / `concept_id` remain invariant!
pub fn resolve_tag_to_eh(
    utd: &UtdService,
    eh_dict: Option<&Dictionary>,
    provider_id: &str,
    raw_tag: &str,
    ui_lang: &str,
) -> Option<ResolvedEhTag> {
    if is_invalid_tag_token(raw_tag) {
        return None;
    }
    let clean = raw_tag.trim().to_ascii_lowercase();
    let src_provider = {
        let p = provider_id.trim().to_ascii_lowercase();
        match p.as_str() {
            "" | "ugi" => "auto".to_owned(),
            "ex" => "eh".to_owned(),
            _ => p,
        }
    };

    let (raw_ns_opt, raw_name) = clean
        .split_once(':')
        .map(|(n, v)| (Some(n.trim().to_owned()), v.trim().to_owned()))
        .unwrap_or((None, clean.clone()));

    if utd.is_loaded() {
        let mut res = utd.resolve(&src_provider, "eh", &clean);
        // If provider-scoped lookup missed and tag already carries a namespace (e.g. EH canonical key
        // stored in `tag_weights`), fall back to `"auto"` -> `"eh"`.
        if matches!(res.status, MatchKind::Unknown | MatchKind::JmOnly) && src_provider != "auto" {
            let auto_res = utd.resolve("auto", "eh", &clean);
            if !matches!(auto_res.status, MatchKind::Unknown) {
                res = auto_res;
            }
        }

        // Strict ambiguity guard (Section 3): NEVER blindly pick `res.concepts.first()` when ambiguous!
        if res.status == MatchKind::Ambiguous || res.concepts.len() > 1 {
            return Some(ResolvedEhTag {
                provider_id: src_provider,
                native_tag: clean.clone(),
                concept_id: None,
                eh_namespace: raw_ns_opt,
                eh_name: None,
                canonical_key: format!("unmapped:{clean}"),
                mapped: false,
                ambiguous: true,
                label: raw_name,
                reliability: 0.50,
            });
        }

        if matches!(
            res.status,
            MatchKind::Exact | MatchKind::Variant | MatchKind::Unsupported
        ) && let Some(c) = res.concepts.first()
            && !c.id.is_empty()
        {
            let eh_target = c.targets.first();
            let eh_ns = eh_target
                .map(|t| t.namespace.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| c.namespace.trim().to_ascii_lowercase());
            let eh_name = eh_target
                .map(|t| t.name.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| c.en.trim().to_owned());

            let best_kind = c
                .targets
                .iter()
                .map(|t| t.kind)
                .min_by_key(|k| k.priority())
                .unwrap_or(EvidenceKind::Source);
            let reliability = match best_kind {
                EvidenceKind::Reviewed => 1.0,
                EvidenceKind::Translation => 0.95,
                EvidenceKind::Source => 0.90,
                EvidenceKind::Semantic => 0.88,
                EvidenceKind::Projected => 0.75,
                EvidenceKind::Candidate => 0.60,
            };

            let label = format_eh_label(
                eh_dict,
                &eh_ns,
                &eh_name,
                c.cn.as_deref(),
                c.tw.as_deref(),
                ui_lang,
            );
            return Some(ResolvedEhTag {
                provider_id: src_provider,
                native_tag: clean,
                concept_id: Some(c.id.clone()),
                eh_namespace: (!eh_ns.is_empty()).then_some(eh_ns),
                eh_name: (!eh_name.is_empty()).then_some(eh_name),
                canonical_key: c.id.clone(),
                mapped: true,
                ambiguous: false,
                label,
                reliability,
            });
        }
    }

    // Fallback when UTD is not loaded yet or tag is not in UTD:
    // If the tag already looks like an EH `ns:name` and EH dictionary has a translation, use it;
    // otherwise retain as an independently marked unmapped native tag.
    if let Some(ref ns) = raw_ns_opt
        && matches!(
            ns.as_str(),
            "female" | "male" | "other" | "mixed" | "artist" | "group" | "parody" | "character" | "language" | "reclass" | "cosplayer" | "location"
        )
    {
        if let Some(dict_label) = eh_dict_translate(eh_dict, ns, &raw_name) {
            let label = if ui_lang == "en" {
                raw_name.clone()
            } else {
                dict_label
            };
            return Some(ResolvedEhTag {
                provider_id: src_provider,
                native_tag: clean.clone(),
                concept_id: Some(clean.clone()),
                eh_namespace: Some(ns.clone()),
                eh_name: Some(raw_name),
                canonical_key: clean,
                mapped: true,
                ambiguous: false,
                label,
                reliability: 0.85,
            });
        }
    }

    Some(ResolvedEhTag {
        provider_id: src_provider,
        native_tag: clean.clone(),
        concept_id: None,
        eh_namespace: raw_ns_opt,
        eh_name: None,
        canonical_key: format!("unmapped:{clean}"),
        mapped: false,
        ambiguous: false,
        label: raw_name,
        reliability: 0.55,
    })
}
