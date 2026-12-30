//! Unified UTD-backed query planner for `specified`, `detailed`, and `fuzzy` tag search modes.
//!
//! All query planning, tag resolution, operator preservation, combinatorial capping, and
//! compatibility fallback live here — keeping individual Providers free of hardcoded cross-site logic.

use crate::providers::capabilities::{
    CompiledConversionRule, FallbackPolicy, LanguageFilterMode, SearchCapabilities,
    TagOperatorSupport, TagSearchCapabilities, TagSearchType,
};
use crate::utd::{
    EvidenceKind, MatchKind, UtdResolution, UtdService, normalize_namespace, sanitize_fuzzy_term,
};
use crate::{Result, error, token_regex};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueryOperator {
    And,
    Or,
    Exclude,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedTag {
    pub raw: String,
    pub operator: QueryOperator,
    pub weak: bool,
    pub namespace: Option<String>,
    pub value: String,
    pub concept_ids: Vec<String>,
    pub match_status: MatchKind,
    pub evidence: Vec<EvidenceKind>,
    /// Expanded native tag/keyword candidates for this single token (OR within this token).
    pub expanded_terms: Vec<String>,
    pub mapping_missing: bool,
    /// True in fuzzy mode (e.g. JM) when UTD has no native binding for this tag and we fell back
    /// to a sanitized tag translation, which must be formatted as `+<TRANSLATION>` per JM rules.
    #[serde(default)]
    pub fallback_translation: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchBranchCursor {
    pub branch_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    pub exhausted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchBranch {
    pub branch_id: String,
    pub native_query: String,
    pub cursor: SearchBranchCursor,
    pub matched_terms: Vec<String>,
    pub evidence: Vec<EvidenceKind>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQueryPlan {
    pub provider_id: String,
    pub mode: TagSearchType,
    pub raw_query: String,
    pub resolved_tags: Vec<ResolvedTag>,
    pub branches: Vec<SearchBranch>,
    /// Auto-configured native advanced search parameters extracted from query tokens
    /// (e.g. `countries=cn` for NH or `lang=chinese` for HT when `languageFilterMode == "advanced"`).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub advanced_params: HashMap<String, String>,
    pub limitations: Vec<String>,
    pub legacy_compat: bool,
}

#[derive(Clone, Debug)]
struct ParsedToken {
    raw: String,
    operator: QueryOperator,
    weak: bool,
    namespace: Option<String>,
    value: String,
    #[allow(dead_code)]
    exact: bool,
}

/// Resolves effective `TagSearchCapabilities`, falling back cleanly for legacy plugins
/// that did not declare `capabilities.search.tagSearch`.
pub fn effective_tag_search(
    provider_id: &str,
    search_caps: &SearchCapabilities,
) -> (TagSearchCapabilities, bool) {
    if let Some(ref ts) = search_caps.tag_search {
        return (ts.clone(), false);
    }
    // Backward compatibility for legacy plugins without `tagSearch`.
    if search_caps.syntax_mode == "jm" {
        let mut ts = TagSearchCapabilities::specified(provider_id);
        ts.fallback_policy = FallbackPolicy::UseSanitizedTranslation;
        ts.operators = TagOperatorSupport {
            and: true,
            or: true,
            exclude: true,
            exact: false,
            include_namespace: false,
            quote_spaces: false,
            and_prefix: Some("+".into()),
            or_prefix: None,
            exclude_prefix: "-".into(),
            max_branches: 12,
            max_terms_per_concept: 4,
        };
        (ts, true)
    } else {
        let src = if provider_id == "ex" { "eh" } else { provider_id };
        let mut ts = TagSearchCapabilities::specified(src);
        ts.operators.or = search_caps.or_tags;
        ts.operators.exclude = search_caps.exclude_tags;
        ts.operators.or_prefix = search_caps.or_tags.then(|| "~".into());
        ts.operators.exact = src == "eh";
        (ts, true)
    }
}

fn parse_query_tokens(raw_query: &str, source_site: &str) -> Vec<ParsedToken> {
    let mut tokens: Vec<ParsedToken> = Vec::new();
    let mut next_is_or = false;

    for m in token_regex().find_iter(raw_query) {
        let raw = m.as_str();
        if raw.eq_ignore_ascii_case("OR") {
            if let Some(prev) = tokens.last_mut()
                && matches!(prev.operator, QueryOperator::And)
            {
                prev.operator = QueryOperator::Or;
            }
            next_is_or = true;
            continue;
        }

        let mut rest = raw;
        let mut operator = if next_is_or {
            next_is_or = false;
            QueryOperator::Or
        } else {
            QueryOperator::And
        };

        loop {
            if let Some(r) = rest.strip_prefix('~') {
                operator = QueryOperator::Or;
                rest = r;
            } else if let Some(r) = rest.strip_prefix('-') {
                operator = QueryOperator::Exclude;
                rest = r;
            } else if let Some(r) = rest.strip_prefix('+') {
                operator = QueryOperator::And;
                rest = r;
            } else {
                break;
            }
        }

        let (weak, bare) = match rest.strip_prefix("weak:") {
            Some(r) => (true, r),
            None => (false, rest),
        };

        let (ns, val_raw) = match bare.split_once(':') {
            Some((n, v)) if !n.is_empty() && !n.contains('"') => {
                let norm_ns = normalize_namespace(n, source_site);
                (Some(norm_ns), v)
            }
            _ => (None, bare),
        };

        let exact = val_raw.trim_matches('"').ends_with('$') || val_raw.ends_with('$');
        let value = val_raw
            .replace('"', "")
            .trim()
            .trim_end_matches('$')
            .trim()
            .to_owned();
        if value.is_empty() {
            continue;
        }

        tokens.push(ParsedToken {
            raw: raw.to_owned(),
            operator,
            weak,
            namespace: ns,
            value,
            exact,
        });
    }

    tokens
}

/// Coalesces adjacent plain AND tokens (up to 4 words) when their space-joined
/// phrase is a recognized UTD concept/alias (e.g. `big breasts`, `one piece`),
/// without merging tokens that have explicit namespaces, operators, or quotes.
fn coalesce_phrase_tokens(
    tokens: Vec<ParsedToken>,
    utd: &UtdService,
    source_site: &str,
) -> Vec<ParsedToken> {
    if tokens.len() < 2 || !utd.is_loaded() {
        return tokens;
    }
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let can_start = tokens[i].operator == QueryOperator::And
            && !tokens[i].weak
            && tokens[i].namespace.is_none()
            && !tokens[i].raw.contains('"')
            && !tokens[i].raw.starts_with('+')
            && !tokens[i].raw.starts_with('-')
            && !tokens[i].raw.starts_with('~');
        if can_start {
            let max_len = (tokens.len() - i).min(4);
            let mut matched_span = None;
            for len in (2..=max_len).rev() {
                let slice = &tokens[i..i + len];
                let all_plain = slice.iter().all(|t| {
                    t.operator == QueryOperator::And
                        && !t.weak
                        && t.namespace.is_none()
                        && !t.raw.contains('"')
                        && !t.raw.starts_with('+')
                        && !t.raw.starts_with('-')
                        && !t.raw.starts_with('~')
                });
                if !all_plain {
                    continue;
                }
                let phrase = slice
                    .iter()
                    .map(|t| t.value.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let res = utd.resolve(source_site, "eh", &phrase);
                if !res.concepts.is_empty() {
                    matched_span = Some((len, phrase));
                    break;
                }
            }
            if let Some((len, phrase)) = matched_span {
                out.push(ParsedToken {
                    raw: phrase.clone(),
                    operator: QueryOperator::And,
                    weak: false,
                    namespace: None,
                    value: phrase,
                    exact: false,
                });
                i += len;
                continue;
            }
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

fn format_specified_target(
    target_site: &str,
    ns: &str,
    name: &str,
    ops: &TagOperatorSupport,
) -> String {
    let val = name.trim();
    let exact_suffix = if ops.exact || (target_site == "eh" && ops.include_namespace) {
        "$"
    } else {
        ""
    };
    let formatted_val = if ops.quote_spaces && val.contains(char::is_whitespace) {
        format!("\"{val}{exact_suffix}\"")
    } else {
        format!("{val}{exact_suffix}")
    };
    if !ops.include_namespace || ns.is_empty() {
        formatted_val
    } else {
        format!("{ns}:{formatted_val}")
    }
}

fn apply_detailed_rule(
    rule: &CompiledConversionRule,
    concept_ns: &str,
    tag_value: &str,
    utd_res: &UtdResolution,
) -> Option<String> {
    if rule.rule.exclude {
        return None;
    }

    let chosen_val = if let Some(ref lang) = rule.rule.language {
        utd_res
            .concepts
            .first()
            .and_then(|c| match lang.as_str() {
                "zh-CN" | "cn" => c.cn.as_deref(),
                "zh-TW" | "tw" => c.tw.as_deref(),
                "ja" | "jp" => c.ja.as_deref(),
                "en" => Some(c.en.as_str()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .unwrap_or(tag_value)
    } else {
        tag_value
    };

    let mut escaped = chosen_val.to_owned();
    if let Some(ref chars) = rule.rule.escape_chars {
        for ch in chars.chars() {
            escaped = escaped.replace(ch, &format!("\\{ch}"));
        }
    }

    let input = format!("{concept_ns}:{escaped}");
    if !rule.regex.is_match(&input) {
        return None;
    }
    let replaced = rule
        .regex
        .replace(&input, rule.rule.replacement.as_str())
        .into_owned();

    let (r_ns, r_val) = match replaced.split_once(':') {
        Some((n, v)) => (Some(n), v),
        None => (None, replaced.as_str()),
    };

    let exact_sfx = rule.rule.exact_suffix.as_deref().unwrap_or("");
    let val_out = if rule.rule.quote_spaces && r_val.contains(char::is_whitespace) {
        format!("\"{r_val}{exact_sfx}\"")
    } else {
        format!("{r_val}{exact_sfx}")
    };

    let core = match r_ns {
        Some(n) => format!("{n}:{val_out}"),
        None => val_out,
    };

    let prefix = rule.rule.prefix.as_deref().unwrap_or("");
    let suffix = rule.rule.suffix.as_deref().unwrap_or("");
    Some(format!("{prefix}{core}{suffix}"))
}

fn format_term_with_op(
    term: &str,
    op: QueryOperator,
    ops: &TagOperatorSupport,
    quote_spaces: bool,
) -> String {
    let clean = term.trim();
    let body = if quote_spaces && clean.contains(char::is_whitespace) && !clean.contains('"') {
        format!("\"{clean}\"")
    } else {
        clean.to_owned()
    };
    match op {
        QueryOperator::And => {
            if let Some(ref p) = ops.and_prefix {
                format!("{p}{body}")
            } else {
                body
            }
        }
        QueryOperator::Or => {
            if let Some(ref p) = ops.or_prefix {
                format!("{p}{body}")
            } else {
                body
            }
        }
        QueryOperator::Exclude => format!("{}{body}", ops.exclude_prefix),
    }
}

fn normalize_canonical_language(raw: &str) -> Option<&'static str> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "chinese" | "cn" | "zh" | "zh-cn" | "zh-tw" | "中文" | "汉语" | "漢語" | "繁體中文" | "简体中文" => Some("chinese"),
        "japanese" | "jp" | "ja" | "日语" | "日語" | "日文" | "日本語" => Some("japanese"),
        "english" | "en" | "us" | "英语" | "英語" | "英文" => Some("english"),
        "korean" | "kr" | "ko" | "韩语" | "韓語" | "韩文" | "韓文" => Some("korean"),
        _ => None,
    }
}

fn map_language_for_advanced(
    canon_lang: &str,
    search_caps: &SearchCapabilities,
) -> Option<String> {
    if let Some(mapped) = search_caps.language_param_map.get(canon_lang) {
        return Some(mapped.clone());
    }
    // Fallback to matching declared `languages` option values
    for opt in &search_caps.languages {
        if opt.value.eq_ignore_ascii_case(canon_lang) {
            return Some(opt.value.clone());
        }
        if let Some(opt_canon) = normalize_canonical_language(&opt.value)
            && opt_canon == canon_lang
        {
            return Some(opt.value.clone());
        }
    }
    None
}

/// Plans a search query for a single provider according to its declared `tagSearch`
/// and `languageFilterMode` capabilities.
pub fn plan_query(
    utd: &UtdService,
    provider_id: &str,
    search_caps: &SearchCapabilities,
    raw_query: &str,
    source_site: &str,
) -> Result<ProviderQueryPlan> {
    let (ts, legacy_compat) = effective_tag_search(provider_id, search_caps);
    let compiled_rules = ts.validate_and_compile()?;
    let trimmed = raw_query.trim();
    let mut limitations = Vec::new();
    let mut advanced_params: HashMap<String, String> = HashMap::new();
    if legacy_compat {
        limitations.push(format!(
            "插件 {provider_id} 未声明 tagSearch，已按兼容模式（{:?}）执行",
            ts.search_type
        ));
    }

    if trimmed.is_empty() {
        return Ok(ProviderQueryPlan {
            provider_id: provider_id.to_owned(),
            mode: ts.search_type,
            raw_query: String::new(),
            resolved_tags: Vec::new(),
            branches: vec![SearchBranch {
                branch_id: "b0".into(),
                native_query: String::new(),
                cursor: SearchBranchCursor {
                    branch_id: "b0".into(),
                    next: None,
                    exhausted: false,
                },
                matched_terms: Vec::new(),
                evidence: Vec::new(),
            }],
            advanced_params,
            limitations,
            legacy_compat,
        });
    }

    let raw_tokens =
        coalesce_phrase_tokens(parse_query_tokens(trimmed, source_site), utd, source_site);

    // Language Filter Mode handling:
    // - `Tag` (EH/EX): language stays inline with tags.
    // - `Advanced` (NH/HT): extract language tokens out of tag query & configure native advanced param.
    // - `Unsupported` (JM): strip language tokens automatically so upstream search is not polluted.
    let lang_mode = search_caps.effective_language_filter_mode();
    let mut tokens = Vec::with_capacity(raw_tokens.len());
    let mut extracted_adv_langs: Vec<String> = Vec::new();

    for tok in raw_tokens {
        let is_explicit_lang = tok.namespace.as_deref() == Some("language");
        let canon_lang = if is_explicit_lang {
            normalize_canonical_language(&tok.value)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    if utd.is_loaded() {
                        let r = utd.resolve(source_site, "eh", &format!("language:{}", tok.value));
                        r.concepts
                            .first()
                            .and_then(|c| normalize_canonical_language(&c.en).map(ToOwned::to_owned))
                    } else {
                        None
                    }
                })
                .or_else(|| Some(tok.value.to_ascii_lowercase()))
        } else if tok.namespace.is_none() && utd.is_loaded() {
            let r = utd.resolve(source_site, "eh", &tok.value);
            if !r.concepts.is_empty() && r.concepts.iter().all(|c| c.namespace == "language") {
                normalize_canonical_language(&r.concepts[0].en).map(ToOwned::to_owned)
            } else {
                None
            }
        } else {
            None
        };

        let is_lang_token = is_explicit_lang || canon_lang.is_some();
        if !is_lang_token {
            tokens.push(tok);
            continue;
        }

        match lang_mode {
            LanguageFilterMode::Tag => {
                tokens.push(tok);
            }
            LanguageFilterMode::Advanced => {
                if tok.operator == QueryOperator::Exclude {
                    limitations.push(format!(
                        "站点 {provider_id} 的独立语言高级搜索不支持排除语言条件（{}）",
                        tok.raw
                    ));
                    continue;
                }
                if let (Some(param_name), Some(cl)) = (&search_caps.language_param, canon_lang) {
                    if let Some(mapped) = map_language_for_advanced(&cl, search_caps) {
                        if !extracted_adv_langs.contains(&mapped) {
                            extracted_adv_langs.push(mapped);
                        }
                        // For select-style single language params (`lang`), keep the first;
                        // for multi-chip params (`countries`), comma-join cleanly!
                        let value = if search_caps.language_ui.as_deref() == Some("chips") {
                            extracted_adv_langs.join(",")
                        } else {
                            extracted_adv_langs[0].clone()
                        };
                        advanced_params.insert(param_name.clone(), value);
                    } else {
                        limitations.push(format!(
                            "站点 {provider_id} 的高级语言筛选不支持语言「{}」",
                            tok.value
                        ));
                    }
                } else {
                    limitations.push(format!(
                        "站点 {provider_id} 未配置独立语言参数，已跳过语言标签「{}」",
                        tok.raw
                    ));
                }
            }
            LanguageFilterMode::Unsupported => {
                limitations.push(format!(
                    "站点 {provider_id} 不接受语言标签，搜索时已自动排除语言条件（{}）",
                    tok.raw
                ));
            }
        }
    }

    let ops = &ts.operators;

    // Validate operator support explicitly — never silently flip AND->OR or drop exclusions!
    let has_exclude = tokens.iter().any(|t| t.operator == QueryOperator::Exclude);
    let has_or = tokens.iter().any(|t| t.operator == QueryOperator::Or);
    let and_count = tokens
        .iter()
        .filter(|t| t.operator == QueryOperator::And)
        .count();
    if has_exclude && !ops.exclude {
        limitations.push(format!("站点 {provider_id} 不支持排除 (-) 运算符"));
    }
    if has_or && !ops.or {
        limitations.push(format!(
            "站点 {provider_id} 原生不支持 OR 运算符，将拆分为独立并发分支执行"
        ));
    }
    if and_count > 1 && !ops.and {
        limitations.push(format!("站点 {provider_id} 不支持多条件 AND 交集查询"));
    }

    let mut resolved_tags = Vec::with_capacity(tokens.len());

    match ts.search_type {
        TagSearchType::Specified => {
            let utd_source = ts.source.as_deref().unwrap_or("eh");
            let max_terms = ops.max_terms_per_concept.clamp(1, 16);
            for tok in &tokens {
                let lookup_input = match &tok.namespace {
                    Some(ns) => format!("{ns}:{}", tok.value),
                    None => tok.value.clone(),
                };
                let res = utd.resolve(source_site, utd_source, &lookup_input);
                let mut expanded = Vec::new();
                let mut evidence = Vec::new();
                let mut concept_ids = Vec::new();
                let mut seen = HashSet::new();

                for c in &res.concepts {
                    concept_ids.push(c.id.clone());
                    for t in &c.targets {
                        if !ops.include_namespace && expanded.len() >= max_terms {
                            break;
                        }
                        let formatted = format_specified_target(utd_source, &t.namespace, &t.name, ops);
                        let dedup_key = if ops.include_namespace {
                            formatted.clone()
                        } else {
                            formatted.to_lowercase()
                        };
                        if seen.insert(dedup_key) {
                            expanded.push(formatted);
                        }
                        if !evidence.contains(&t.kind) {
                            evidence.push(t.kind);
                        }
                    }
                }

                let mapping_missing = expanded.is_empty();
                let mut fallback_translation = false;
                if mapping_missing {
                    if !concept_ids.is_empty() {
                        limitations.push(format!(
                            "标签「{}」在 UTD 来源 `{utd_source}` 中缺少原生映射",
                            tok.raw
                        ));
                    }
                    match ts.fallback_policy {
                        FallbackPolicy::KeepOriginal => {
                            let fallback = match &tok.namespace {
                                Some(ns) => format_specified_target(utd_source, ns, &tok.value, ops),
                                None => tok.value.clone(),
                            };
                            expanded.push(fallback);
                        }
                        FallbackPolicy::UseEhCanonical => {
                            if let Some(c) = res.concepts.first() {
                                expanded.push(format_specified_target("eh", &c.namespace, &c.en, ops));
                            } else {
                                expanded.push(tok.value.clone());
                            }
                        }
                        FallbackPolicy::UseSanitizedTranslation => {
                            fallback_translation = true;
                            let fuzzy_terms =
                                utd.extract_fuzzy_terms(&res, &ts.language_preferences, max_terms);
                            for ft in fuzzy_terms {
                                if seen.insert(ft.term.to_lowercase()) {
                                    expanded.push(ft.term);
                                    if !evidence.contains(&ft.kind) {
                                        evidence.push(ft.kind);
                                    }
                                }
                            }
                            if expanded.is_empty() {
                                let cleaned = sanitize_fuzzy_term(&tok.value);
                                if !cleaned.is_empty() {
                                    expanded.push(cleaned);
                                } else {
                                    expanded.push(tok.value.clone());
                                }
                            }
                        }
                        FallbackPolicy::SkipTerm => {}
                        FallbackPolicy::ErrorOnMissing => {
                            return Err(error(
                                422,
                                format!("标签「{}」在来源 `{utd_source}` 中没有可用映射", tok.raw),
                            ));
                        }
                    }
                }

                resolved_tags.push(ResolvedTag {
                    raw: tok.raw.clone(),
                    operator: tok.operator,
                    weak: tok.weak,
                    namespace: tok.namespace.clone(),
                    value: tok.value.clone(),
                    concept_ids,
                    match_status: res.status,
                    evidence,
                    expanded_terms: expanded,
                    mapping_missing,
                    fallback_translation,
                });
            }
        }

        TagSearchType::Detailed => {
            let base_source = ts.source.as_deref().unwrap_or("eh");
            for tok in &tokens {
                let lookup_input = match &tok.namespace {
                    Some(ns) => format!("{ns}:{}", tok.value),
                    None => tok.value.clone(),
                };
                let res = utd.resolve(source_site, base_source, &lookup_input);
                let mut expanded = Vec::new();
                let mut evidence = Vec::new();
                let mut concept_ids = Vec::new();
                let mut seen = HashSet::new();
                let mut excluded_by_rule = false;
                let mut uncovered_ns = false;

                if !res.concepts.is_empty() {
                    for c in &res.concepts {
                        concept_ids.push(c.id.clone());
                        let matching_rules: Vec<&CompiledConversionRule> = compiled_rules
                            .iter()
                            .filter(|r| r.rule.namespace == c.namespace || r.rule.namespace == "*")
                            .collect();
                        if matching_rules.is_empty() {
                            uncovered_ns = true;
                            limitations.push(format!(
                                "命名空间 `{}` 未被插件 {provider_id} 的 detailed 转换规则覆盖",
                                c.namespace
                            ));
                            continue;
                        }
                        for r in matching_rules {
                            if r.rule.exclude {
                                excluded_by_rule = true;
                                continue;
                            }
                            if let Some(converted) = apply_detailed_rule(r, &c.namespace, &c.en, &res) {
                                if seen.insert(converted.clone()) {
                                    expanded.push(converted);
                                    if !evidence.contains(&EvidenceKind::Projected) {
                                        evidence.push(EvidenceKind::Projected);
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(ref ns) = tok.namespace {
                    let matching_rules: Vec<&CompiledConversionRule> = compiled_rules
                        .iter()
                        .filter(|r| r.rule.namespace == *ns || r.rule.namespace == "*")
                        .collect();
                    if matching_rules.is_empty() {
                        uncovered_ns = true;
                        limitations.push(format!(
                            "命名空间 `{ns}` 未被插件 {provider_id} 的 detailed 转换规则覆盖"
                        ));
                    } else {
                        for r in matching_rules {
                            if r.rule.exclude {
                                excluded_by_rule = true;
                                continue;
                            }
                            if let Some(converted) = apply_detailed_rule(r, ns, &tok.value, &res) {
                                if seen.insert(converted.clone()) {
                                    expanded.push(converted);
                                }
                            }
                        }
                    }
                } else {
                    // Bare keyword not in UTD: preserve as original keyword
                    expanded.push(tok.value.clone());
                }

                let mapping_missing = expanded.is_empty() && !excluded_by_rule;
                if mapping_missing && !uncovered_ns {
                    match ts.fallback_policy {
                        FallbackPolicy::KeepOriginal => expanded.push(tok.value.clone()),
                        FallbackPolicy::UseEhCanonical => {
                            if let Some(c) = res.concepts.first() {
                                expanded.push(format!("{}:{}", c.namespace, c.en));
                            } else {
                                expanded.push(tok.value.clone());
                            }
                        }
                        FallbackPolicy::UseSanitizedTranslation => {
                            let cleaned = sanitize_fuzzy_term(&tok.value);
                            expanded.push(if cleaned.is_empty() { tok.value.clone() } else { cleaned });
                        }
                        FallbackPolicy::SkipTerm => {}
                        FallbackPolicy::ErrorOnMissing => {
                            return Err(error(
                                422,
                                format!("标签「{}」无法通过插件 {provider_id} 的转换规则", tok.raw),
                            ));
                        }
                    }
                } else if mapping_missing && uncovered_ns {
                    if ts.fallback_policy == FallbackPolicy::ErrorOnMissing {
                        return Err(error(
                            422,
                            format!("标签「{}」的命名空间未被插件规则覆盖", tok.raw),
                        ));
                    }
                }

                resolved_tags.push(ResolvedTag {
                    raw: tok.raw.clone(),
                    operator: tok.operator,
                    weak: tok.weak,
                    namespace: tok.namespace.clone(),
                    value: tok.value.clone(),
                    concept_ids,
                    match_status: res.status,
                    evidence,
                    expanded_terms: expanded,
                    mapping_missing,
                    fallback_translation: false,
                });
            }
        }

        TagSearchType::Fuzzy => {
            let max_terms = ops.max_terms_per_concept.clamp(1, 12);
            let target_site = ts.source.as_deref().unwrap_or(provider_id);
            for tok in &tokens {
                let lookup_input = match &tok.namespace {
                    Some(ns) => format!("{ns}:{}", tok.value),
                    None => tok.value.clone(),
                };
                let res = utd.resolve(source_site, target_site, &lookup_input);
                let has_native = res
                    .concepts
                    .iter()
                    .any(|c| c.targets.iter().any(|t| t.kind != EvidenceKind::Candidate));
                let fuzzy_terms = utd.extract_fuzzy_terms(&res, &ts.language_preferences, max_terms);

                let concept_ids: Vec<String> = res.concepts.iter().map(|c| c.id.clone()).collect();
                let mut expanded = Vec::new();
                let mut evidence = Vec::new();
                for ft in fuzzy_terms {
                    expanded.push(ft.term);
                    if !evidence.contains(&ft.kind) {
                        evidence.push(ft.kind);
                    }
                }

                let mapping_missing = expanded.is_empty();
                if mapping_missing {
                    let cleaned = sanitize_fuzzy_term(&tok.value);
                    if !cleaned.is_empty() {
                        expanded.push(cleaned);
                    } else {
                        expanded.push(tok.value.clone());
                    }
                }

                resolved_tags.push(ResolvedTag {
                    raw: tok.raw.clone(),
                    operator: tok.operator,
                    weak: tok.weak,
                    namespace: tok.namespace.clone(),
                    value: tok.value.clone(),
                    concept_ids,
                    match_status: res.status,
                    evidence,
                    expanded_terms: expanded,
                    mapping_missing,
                    fallback_translation: !has_native,
                });
            }
        }
    }

    let branches = build_branches(&resolved_tags, &ts, &mut limitations);

    Ok(ProviderQueryPlan {
        provider_id: provider_id.to_owned(),
        mode: ts.search_type,
        raw_query: trimmed.to_owned(),
        resolved_tags,
        branches,
        advanced_params,
        limitations,
        legacy_compat,
    })
}

/// Converts resolved tokens (each carrying 1..N OR-equivalent expanded terms) into
/// deduplicated `SearchBranch`es while preserving user AND / OR / Exclude semantics
/// and guarding against combinatorial explosion.
fn build_branches(
    tags: &[ResolvedTag],
    ts: &TagSearchCapabilities,
    limitations: &mut Vec<String>,
) -> Vec<SearchBranch> {
    let ops = &ts.operators;
    let max_branches = ops.max_branches.clamp(1, 24);
    // Providers with `quote_spaces == false` (e.g. JM) treat `"` as a literal character, NOT a phrase quote!
    let quote_spaces = ts.search_type != TagSearchType::Fuzzy && ops.quote_spaces;
    let bare_single_term =
        ts.search_type == TagSearchType::Fuzzy || (!ops.include_namespace && ops.and_prefix.is_some());

    // Collect excluded terms (always attached to every branch when exclude is supported).
    let mut exclude_parts = Vec::new();
    let mut and_groups: Vec<&ResolvedTag> = Vec::new();
    let mut or_groups: Vec<&ResolvedTag> = Vec::new();

    for t in tags {
        if t.expanded_terms.is_empty() {
            continue;
        }
        match t.operator {
            QueryOperator::Exclude => {
                if ops.exclude {
                    for term in &t.expanded_terms {
                        exclude_parts.push(format_term_with_op(
                            term,
                            QueryOperator::Exclude,
                            ops,
                            quote_spaces,
                        ));
                    }
                }
            }
            QueryOperator::Or => or_groups.push(t),
            QueryOperator::And => and_groups.push(t),
        }
    }

    // Fast path for native-OR syntax (`specified` / `detailed` when provider supports `or_prefix`, e.g. `~tag`):
    // keep a single query unless multi-concept expansion or lack of native OR requires branching.
    let can_inline_or = ts.search_type != TagSearchType::Fuzzy
        && ops.or
        && ops.or_prefix.is_some();

    if can_inline_or {
        let mut parts = Vec::new();
        let mut matched = Vec::new();
        let mut evidence = Vec::new();
        let multi_and = and_groups.len() > 1;
        let has_single_multi_mapping =
            and_groups.len() == 1 && and_groups[0].expanded_terms.len() > 1 && or_groups.is_empty();

        // Only inline single-concept 1->N OR when there aren't conflicting AND groups;
        // otherwise expand cleanly into separate branches so `(A1 OR A2) AND B` never breaks!
        let needs_branching = multi_and && and_groups.iter().any(|g| g.expanded_terms.len() > 1);
        if !needs_branching {
            if has_single_multi_mapping {
                for term in &and_groups[0].expanded_terms {
                    parts.push(format_term_with_op(term, QueryOperator::Or, ops, false));
                    matched.push(term.clone());
                }
                evidence.extend(and_groups[0].evidence.iter().copied());
            } else {
                for g in &and_groups {
                    for term in &g.expanded_terms {
                        let op = if g.expanded_terms.len() > 1 {
                            QueryOperator::Or
                        } else {
                            QueryOperator::And
                        };
                        parts.push(format_term_with_op(term, op, ops, false));
                        matched.push(term.clone());
                    }
                    for e in &g.evidence {
                        if !evidence.contains(e) {
                            evidence.push(*e);
                        }
                    }
                }
                for g in &or_groups {
                    for term in &g.expanded_terms {
                        parts.push(format_term_with_op(term, QueryOperator::Or, ops, false));
                        matched.push(term.clone());
                    }
                    for e in &g.evidence {
                        if !evidence.contains(e) {
                            evidence.push(*e);
                        }
                    }
                }
            }
            parts.extend(exclude_parts);
            let native_query = parts.join(" ");
            return vec![SearchBranch {
                branch_id: "b0".into(),
                native_query,
                cursor: SearchBranchCursor {
                    branch_id: "b0".into(),
                    next: None,
                    exhausted: false,
                },
                matched_terms: matched,
                evidence,
            }];
        }
    }

    // Multi-branch expansion (fuzzy mode, or sites without native OR, or `(A1 OR A2) AND (B1 OR B2)`):
    // 1. Expand AND groups via priority-ordered Cartesian product (`T1 × T2 × ... × Tk`) so
    //    every EH tag with multiple JM terms produces separate clean combinations — NEVER cramming
    //    synonym variants of the same concept into one single query string!
    let mut and_combos: Vec<(usize, Vec<String>, Vec<String>, Vec<EvidenceKind>)> =
        vec![(0, Vec::new(), Vec::new(), Vec::new())];
    let mut truncated = false;
    // Allow generating up to `max_branches * 4` intermediate combinations before rank-sorting,
    // so higher-priority combinations across ALL variants of every tag are preserved fairly!
    let intermediate_cap = (max_branches * 4).max(48);

    for g in &and_groups {
        let mut next_combos = Vec::new();
        for (rank_sum, parts, matched, ev) in &and_combos {
            for (t_idx, term) in g.expanded_terms.iter().enumerate() {
                let mut np = parts.clone();
                let formatted = if bare_single_term
                    && and_groups.len() == 1
                    && or_groups.is_empty()
                    && !g.fallback_translation
                {
                    term.trim().replace('"', "")
                } else {
                    format_term_with_op(term, QueryOperator::And, ops, quote_spaces)
                };
                np.push(formatted);

                let mut nm = matched.clone();
                nm.push(term.clone());

                let mut ne = ev.clone();
                for e in &g.evidence {
                    if !ne.contains(e) {
                        ne.push(*e);
                    }
                }
                next_combos.push((rank_sum + t_idx, np, nm, ne));
            }
        }
        // Sort by combined priority rank ascending so top-ranked combinations across all tags come first!
        next_combos.sort_by_key(|(r, _, _, _)| *r);
        if next_combos.len() > intermediate_cap {
            next_combos.truncate(intermediate_cap);
            truncated = true;
        }
        and_combos = next_combos;
    }

    if and_combos.len() > max_branches {
        and_combos.truncate(max_branches);
        truncated = true;
    }

    // 2. Append OR groups as independent union branches.
    let mut raw_branches: Vec<(Vec<String>, Vec<String>, Vec<EvidenceKind>)> = Vec::new();
    if !and_groups.is_empty() {
        for (_, parts, matched, ev) in and_combos {
            raw_branches.push((parts, matched, ev));
        }
    }
    for g in &or_groups {
        for term in &g.expanded_terms {
            if raw_branches.len() >= max_branches {
                truncated = true;
                break;
            }
            let formatted = if bare_single_term && !g.fallback_translation {
                term.trim().replace('"', "")
            } else {
                format_term_with_op(term, QueryOperator::And, ops, quote_spaces)
            };
            raw_branches.push((vec![formatted], vec![term.clone()], g.evidence.clone()));
        }
    }

    if raw_branches.is_empty() && !exclude_parts.is_empty() {
        raw_branches.push((Vec::new(), Vec::new(), Vec::new()));
    }

    if truncated {
        limitations.push(format!(
            "多词条组合已达分支上限（最多 {max_branches} 个并发分支），已按优先级截断其余组合"
        ));
    }

    // 3. Attach exclude terms to every branch and deduplicate identical native queries!
    let mut seen_queries = HashSet::new();
    let mut branches = Vec::new();
    for (mut parts, matched, ev) in raw_branches {
        parts.extend(exclude_parts.iter().cloned());
        let native_query = parts.join(" ").trim().to_owned();
        let dedup_key = native_query.to_lowercase();
        if !seen_queries.insert(dedup_key) {
            continue;
        }
        let branch_id = format!("b{}", branches.len());
        branches.push(SearchBranch {
            branch_id: branch_id.clone(),
            native_query,
            cursor: SearchBranchCursor {
                branch_id,
                next: None,
                exhausted: false,
            },
            matched_terms: matched,
            evidence: ev,
        });
    }

    branches
}
