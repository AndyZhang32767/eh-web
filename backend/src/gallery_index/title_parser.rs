//! Structured gallery TitleParser for the Universal Gallery Index (UGI).
//!
//! Extracts circle, artists, event, parody, series name, volume/chapter number,
//! chapter range, collection flag, language, translators, release/edition notes,
//! and multi-script title components (romanized, Chinese, Japanese, aliases)
//! without blindly stripping brackets or numbers. Reuses `downloads.rs` title
//! normalization helpers and optionally enriches entities with UTD Concept IDs.

use crate::downloads::{legacy_space_match_key, match_key, normalize_title, strip_duplicate_suffix};
use crate::utd::{UtdService, fold};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedTitle {
    pub raw: String,
    pub core_title: String,
    pub core_title_key: String,
    pub download_match_key: String,
    pub legacy_match_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub romanized_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chinese_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub japanese_title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circle: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parody: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_or_chapter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_range: Option<(u32, u32)>,
    pub is_collection: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translators: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_types: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edition_notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub author_concept_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub circle_concept_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parody_concept_ids: Vec<String>,
    pub truncated: bool,
}

fn event_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:C\d{2,3}|CT\d{1,3}|COMITIA\s*\d+|COMIC1☆?\d*|FF\d{2}|PF\d{2}|SC\d{2,3}|サンクリ\d*|例大祭\d*|紅楼夢\d*|Chou\s+Kami.*|Shikemoku.*|Comic\s+Market\s*\d+|Air\s+Comiket.*)$",
        )
        .unwrap()
    })
}

fn chapter_range_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s(\[【（])(\d{1,4})\s*[-~～]\s*(\d{1,4})(?:$|[\s)\]】）话話篇])")
            .unwrap()
    })
}

fn pages_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(\d{1,4})\s*(?:p|pages|页|頁)\b").unwrap())
}

fn vol_chapter_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|\s|\.)(?:vol\.?|volume|ep\.?|episode|ch\.?|chapter|part|pt\.?|#)\s*(\d+(?:\.\d+)?)\b|(?:第\s*(\d+)\s*[话話卷集篇部回])",
        )
        .unwrap()
    })
}

fn roman_suffix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:^|[\s.\-_])(XX|XIX|XVIII|XVII|XVI|XV|XIV|XIII|XII|XI|X|IX|VIII|VII|VI|IV|V|III|II)(?:$|[\s.\-_!?,])")
            .unwrap()
    })
}

fn trailing_number_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.*?)(?:[\s.\-_]+)(\d{1,3})$").unwrap())
}

fn trailing_cjk_part_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(.*?)[\s　]*(?:[（(]?(上|中|下|前篇|後篇|后篇|前編|後編|完結篇|完结篇|一|二|三|四|五|六|七|八|九|十)[）)]?)$")
            .unwrap()
    })
}

fn normalize_fullwidth(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '【' => out.push('['),
            '】' => out.push(']'),
            '（' => out.push('('),
            '）' => out.push(')'),
            '｜' => out.push('|'),
            '～' => out.push('~'),
            '　' => out.push(' '),
            '\u{FF01}'..='\u{FF5E}' => {
                if let Some(c) = char::from_u32((ch as u32) - 0xFEE0) {
                    out.push(c);
                } else {
                    out.push(ch);
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

fn has_hiragana_or_katakana(s: &str) -> bool {
    s.chars()
        .any(|c| ('\u{3040}'..='\u{30FF}').contains(&c) || ('\u{FF66}'..='\u{FF9D}').contains(&c))
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn is_mostly_latin(s: &str) -> bool {
    let latin = s.chars().filter(|c| c.is_ascii_alphabetic()).count();
    let cjk = s
        .chars()
        .filter(|c| ('\u{3040}'..='\u{9FFF}').contains(c))
        .count();
    latin > 0 && latin >= cjk
}

fn roman_to_num(s: &str) -> Option<u32> {
    match s {
        "II" => Some(2),
        "III" => Some(3),
        "IV" => Some(4),
        "V" => Some(5),
        "VI" => Some(6),
        "VII" => Some(7),
        "VIII" => Some(8),
        "IX" => Some(9),
        "X" => Some(10),
        "XI" => Some(11),
        "XII" => Some(12),
        "XIII" => Some(13),
        "XIV" => Some(14),
        "XV" => Some(15),
        "XVI" => Some(16),
        "XVII" => Some(17),
        "XVIII" => Some(18),
        "XIX" => Some(19),
        "XX" => Some(20),
        _ => None,
    }
}

fn cjk_part_to_canonical(s: &str) -> Option<String> {
    match s {
        "一" => Some("1".into()),
        "二" => Some("2".into()),
        "三" => Some("3".into()),
        "四" => Some("4".into()),
        "五" => Some("5".into()),
        "六" => Some("6".into()),
        "七" => Some("7".into()),
        "八" => Some("8".into()),
        "九" => Some("9".into()),
        "十" => Some("10".into()),
        "上" | "前篇" | "前編" => Some("part1".into()),
        "中" => Some("part2".into()),
        "下" | "後篇" | "后篇" | "後編" => Some("part2_end".into()),
        "完結篇" | "完结篇" => Some("final".into()),
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct BracketSpan {
    open: char,
    start: usize,
    end: usize,
    content: String,
    unclosed: bool,
}

fn extract_top_level_brackets(s: &str) -> Vec<BracketSpan> {
    let mut spans = Vec::new();
    let mut stack: Vec<(char, usize)> = Vec::new();

    for (idx, ch) in s.char_indices() {
        match ch {
            '[' | '(' => stack.push((ch, idx)),
            ']' => {
                if let Some(pos) = stack.iter().rposition(|(c, _)| *c == '[') {
                    let (_, start) = stack.remove(pos);
                    if stack.is_empty() {
                        spans.push(BracketSpan {
                            open: '[',
                            start,
                            end: idx + 1,
                            content: s[start + 1..idx].trim().to_owned(),
                            unclosed: false,
                        });
                    }
                }
            }
            ')' => {
                if let Some(pos) = stack.iter().rposition(|(c, _)| *c == '(') {
                    let (_, start) = stack.remove(pos);
                    if stack.is_empty() {
                        spans.push(BracketSpan {
                            open: '(',
                            start,
                            end: idx + 1,
                            content: s[start + 1..idx].trim().to_owned(),
                            unclosed: false,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // Handle truncated trailing brackets (e.g. `[Digita`, `[Temp個` caused by path length limits)
    if let Some((open, start)) = stack.first().copied() {
        spans.push(BracketSpan {
            open,
            start,
            end: s.len(),
            content: s[start + 1..].trim().to_owned(),
            unclosed: true,
        });
    }

    spans.sort_by_key(|sp| sp.start);
    spans
}

fn classify_language(tag: &str) -> Option<&'static str> {
    let low = tag.trim().to_ascii_lowercase();
    let f = fold(tag);
    if matches!(
        low.as_str(),
        "chinese" | "chinese translated" | "cn" | "zh" | "zh-cn" | "zh-tw"
    ) || matches!(
        f.as_str(),
        "中国翻译" | "中文" | "汉化" | "中文翻译" | "中文字幕"
    ) || f.contains("中国翻译")
        || f.contains("中文翻译")
    {
        return Some("chinese");
    }
    if matches!(low.as_str(), "english" | "en" | "eng") || f == "英语" || f == "英文" {
        return Some("english");
    }
    if matches!(low.as_str(), "japanese" | "jp" | "ja" | "raw") || f == "日语" || f == "日文" {
        return Some("japanese");
    }
    if matches!(low.as_str(), "korean" | "kr" | "ko") || f == "韩语" || f == "韩文" {
        return Some("korean");
    }
    None
}

fn is_release_or_edition_tag(tag: &str) -> Option<&'static str> {
    let low = tag.trim().to_ascii_lowercase();
    let f = fold(tag);
    if matches!(low.as_str(), "digital" | "dl" | "dl版" | "dlsite" | "fanza")
        || low.starts_with("digita")
        || f == "dl版"
    {
        return Some("Digital");
    }
    if matches!(low.as_str(), "decensored" | "uncensored")
        || f == "无修正"
        || f == "无码"
        || f == "去码"
    {
        return Some("Decensored");
    }
    if low == "ongoing" || f == "连载中" {
        return Some("Ongoing");
    }
    if low.contains("ai translated") || low == "mtl" || f.contains("机翻") || f.contains("ai翻译")
    {
        return Some("Machine/AI Translated");
    }
    if low == "colorized" || low == "full color" || f == "全彩" {
        return Some("Full Color");
    }
    if low == "incomplete" || f == "残本" || f == "试阅" || low == "sample" {
        return Some("Incomplete/Sample");
    }
    None
}

fn looks_like_translator(tag: &str) -> bool {
    let f = fold(tag);
    let low = tag.trim().to_ascii_lowercase();
    f.contains("汉化")
        || f.contains("翻译")
        || f.contains("嵌字")
        || f.contains("扫图")
        || f.contains("个人")
        || f.contains("润色")
        || f.contains("自用")
        || f.contains("汉化组")
        || low.contains("translation")
        || low.contains("scan")
        || low.contains("tl")
}

fn parse_circle_and_artists(raw_author: &str) -> (Option<String>, Vec<String>, Option<String>) {
    let mut text = raw_author.trim().to_owned();
    let mut embedded_event = None;

    // Handle `[(C106) 吉田Killy]` where event is inside author bracket
    if text.starts_with('(')
        && let Some(close) = text.find(')')
    {
        let inside = text[1..close].trim();
        if event_regex().is_match(inside) {
            embedded_event = Some(inside.to_owned());
            text = text[close + 1..].trim().to_owned();
        }
    }

    // Handle `Circle (Artist1, Artist2)`
    if let Some(open) = text.rfind('(')
        && text.ends_with(')')
        && open > 0
    {
        let circle = text[..open].trim().to_owned();
        let inner = text[open + 1..text.len() - 1].trim();
        let artists: Vec<String> = inner
            .split([',', '、', '&', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("various"))
            .map(ToOwned::to_owned)
            .collect();
        return (
            (!circle.is_empty()).then_some(circle),
            artists,
            embedded_event,
        );
    }

    // Single author or circle name `[Artist]`
    let artists: Vec<String> = text
        .split([',', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("various"))
        .map(ToOwned::to_owned)
        .collect();
    (None, artists, embedded_event)
}

fn split_bilingual_title(body: &str) -> Vec<String> {
    // Priority separators used by EH / download folder sanitizers:
    // ` | `, ` _ ` (Windows sanitized ` | `), or triple spaces `   ` (legacy sanitized ` | `).
    let mut parts: Vec<String> = Vec::new();
    for sep in [" | ", " _ ", "   "] {
        if body.contains(sep) {
            for seg in body.split(sep) {
                let t = seg.trim().trim_matches(['_', '|', '-', ' ']).trim();
                if !t.is_empty() {
                    parts.push(t.to_owned());
                }
            }
            if parts.len() >= 2 {
                return parts;
            }
            parts.clear();
        }
    }
    let clean = body.trim();
    if !clean.is_empty() {
        parts.push(clean.to_owned());
    }
    parts
}

fn canonicalize_core_key(s: &str) -> String {
    let folded = fold(&normalize_fullwidth(s));
    let mut out = String::with_capacity(folded.len());
    for ch in folded.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

pub fn parse_title(raw: &str) -> ParsedTitle {
    let trimmed = strip_duplicate_suffix(raw.trim());
    let norm = normalize_fullwidth(trimmed);
    let mut parsed = ParsedTitle {
        raw: raw.to_owned(),
        download_match_key: match_key(trimmed),
        legacy_match_key: legacy_space_match_key(trimmed),
        ..Default::default()
    };

    let spans = extract_top_level_brackets(&norm);
    let mut remove_ranges: Vec<(usize, usize)> = Vec::new();
    let mut found_author_bracket = false;

    // Identify where the main title text begins/ends.
    let first_non_bracket_idx = {
        let mut cursor = 0usize;
        for sp in &spans {
            if norm[cursor..sp.start].trim().is_empty() {
                cursor = sp.end;
            } else {
                break;
            }
        }
        cursor
    };

    for sp in &spans {
        if sp.unclosed {
            parsed.truncated = true;
        }
        let content = sp.content.trim();
        if content.is_empty() {
            remove_ranges.push((sp.start, sp.end));
            continue;
        }

        // Check page count embedded in brackets (e.g. `[6P+3P]` or `(24p)`)
        if let Some(cap) = pages_regex().captures(content)
            && parsed.pages.is_none()
        {
            parsed.pages = cap[1].parse::<u32>().ok();
        }

        // Check chapter range inside parentheses `(1-50)`
        if sp.open == '('
            && let Some(cap) = chapter_range_regex().captures(content)
            && let (Ok(a), Ok(b)) = (cap[1].parse::<u32>(), cap[2].parse::<u32>())
            && a < b
            && b <= 2000
        {
            parsed.chapter_range = Some((a, b));
            if b - a >= 1 {
                parsed.is_collection = true;
            }
            remove_ranges.push((sp.start, sp.end));
            continue;
        }

        // Leading brackets (before main title text)
        if sp.end <= first_non_bracket_idx {
            if sp.open == '(' && parsed.event.is_none() && event_regex().is_match(content) {
                parsed.event = Some(content.to_owned());
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
            if sp.open == '[' {
                if let Some(lang) = classify_language(content) {
                    parsed.language = Some(lang.into());
                    remove_ranges.push((sp.start, sp.end));
                    continue;
                }
                if looks_like_translator(content) && !found_author_bracket {
                    // `[翻译组] (活动) [作者] Title`
                    parsed.translators.push(content.to_owned());
                    remove_ranges.push((sp.start, sp.end));
                    continue;
                }
                if !found_author_bracket {
                    let (circle, artists, emb_ev) = parse_circle_and_artists(content);
                    if emb_ev.is_some() && parsed.event.is_none() {
                        parsed.event = emb_ev;
                    }
                    parsed.circle = circle;
                    parsed.artists = artists;
                    found_author_bracket = true;
                    remove_ranges.push((sp.start, sp.end));
                    continue;
                }
            }
        }

        // Trailing / mid metadata brackets
        if sp.open == '[' {
            if let Some(lang) = classify_language(content) {
                if parsed.language.is_none() {
                    parsed.language = Some(lang.into());
                }
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
            if let Some(rel) = is_release_or_edition_tag(content) {
                if !parsed.release_types.iter().any(|r| r == rel) {
                    parsed.release_types.push(rel.into());
                }
                parsed.edition_notes.push(content.to_owned());
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
            if looks_like_translator(content) || sp.start >= first_non_bracket_idx {
                if looks_like_translator(content) {
                    parsed.translators.push(content.to_owned());
                } else {
                    parsed.edition_notes.push(content.to_owned());
                }
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
        } else if sp.open == '(' && sp.start >= first_non_bracket_idx {
            // Check CJK part marker `(下)` / `(上)` before treating as parody
            if let Some(part) = cjk_part_to_canonical(content) {
                if parsed.volume_or_chapter.is_none() {
                    parsed.volume_or_chapter = Some(part);
                }
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
            if content.to_ascii_lowercase().starts_with("comic ") {
                parsed.edition_notes.push(content.to_owned());
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
            if parsed.parody.is_none() {
                parsed.parody = Some(content.to_owned());
                remove_ranges.push((sp.start, sp.end));
                continue;
            }
        }
    }

    // Reconstruct main title body excluding extracted metadata spans.
    let mut body = String::with_capacity(norm.len());
    let mut pos = 0usize;
    remove_ranges.sort_by_key(|(s, _)| *s);
    for (s, e) in remove_ranges {
        if s > pos {
            body.push_str(&norm[pos..s]);
        }
        pos = pos.max(e);
    }
    if pos < norm.len() {
        body.push_str(&norm[pos..]);
    }
    let body = body.trim().to_owned();

    // Detect collection keywords in body
    let body_fold = fold(&body).to_ascii_lowercase();
    if body_fold.contains("soushuuhen")
        || body_fold.contains("总集篇")
        || body_fold.contains("全集")
        || body_fold.contains("matome")
        || body_fold.contains("まとめ")
        || body_fold.contains("omnibus")
    {
        parsed.is_collection = true;
    }

    // Check bare chapter range in body
    if parsed.chapter_range.is_none()
        && let Some(cap) = chapter_range_regex().captures(&body)
        && let (Ok(a), Ok(b)) = (cap[1].parse::<u32>(), cap[2].parse::<u32>())
        && a < b
        && b <= 2000
    {
        parsed.chapter_range = Some((a, b));
        parsed.is_collection = true;
    }

    // Split bilingual/multi-script titles (`Oideyo! ... _ 快來吧！...`)
    let segments = split_bilingual_title(&body);
    for seg in &segments {
        if has_hiragana_or_katakana(seg) {
            if parsed.japanese_title.is_none() {
                parsed.japanese_title = Some(seg.clone());
            } else {
                parsed.aliases.push(seg.clone());
            }
        } else if has_cjk(seg) {
            if parsed.chinese_title.is_none() {
                parsed.chinese_title = Some(seg.clone());
            } else {
                parsed.aliases.push(seg.clone());
            }
        } else if is_mostly_latin(seg) {
            if parsed.romanized_title.is_none() {
                parsed.romanized_title = Some(seg.clone());
            } else {
                parsed.aliases.push(seg.clone());
            }
        } else {
            parsed.aliases.push(seg.clone());
        }
    }

    let primary = parsed
        .romanized_title
        .clone()
        .or_else(|| parsed.japanese_title.clone())
        .or_else(|| parsed.chinese_title.clone())
        .unwrap_or_else(|| body.clone());

    // Extract volume/chapter number & series stem from primary title (without destroying identity)
    let mut series_stem = primary.clone();
    if parsed.volume_or_chapter.is_none() {
        if let Some(cap) = vol_chapter_regex().captures(&primary) {
            let num = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str().to_owned());
            if let Some(n) = num {
                parsed.volume_or_chapter = Some(n);
                series_stem = vol_chapter_regex().replace(&primary, "").trim().to_owned();
            }
        } else if let Some(cap) = roman_suffix_regex().captures(&primary) {
            if let Some(n) = roman_to_num(&cap[1]) {
                parsed.volume_or_chapter = Some(n.to_string());
                series_stem = roman_suffix_regex().replace(&primary, " ").trim().to_owned();
            }
        } else if let Some(cap) = trailing_number_regex().captures(&primary) {
            let stem = cap[1].trim();
            if stem.chars().count() >= 4 {
                parsed.volume_or_chapter = Some(cap[2].to_owned());
                series_stem = stem.to_owned();
            }
        } else if let Some(cap) = trailing_cjk_part_regex().captures(&primary) {
            let stem = cap[1].trim();
            if stem.chars().count() >= 2
                && let Some(canon) = cjk_part_to_canonical(&cap[2])
            {
                parsed.volume_or_chapter = Some(canon);
                series_stem = stem.to_owned();
            }
        }
    }

    // Also inspect Chinese segment if primary didn't reveal a chapter number
    if parsed.volume_or_chapter.is_none()
        && let Some(ref cn) = parsed.chinese_title
    {
        if let Some(cap) = vol_chapter_regex().captures(cn) {
            parsed.volume_or_chapter = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str().to_owned());
        } else if let Some(cap) = trailing_cjk_part_regex().captures(cn)
            && cap[1].trim().chars().count() >= 2
        {
            parsed.volume_or_chapter = cjk_part_to_canonical(&cap[2]);
        }
    }

    parsed.core_title = normalize_title(&primary);
    parsed.core_title_key = canonicalize_core_key(&primary);
    let clean_series = series_stem
        .trim_end_matches(['.', '-', '_', '~', ':', ' '])
        .trim()
        .to_owned();
    if !clean_series.is_empty() {
        let sk = canonicalize_core_key(&clean_series);
        if !sk.is_empty() {
            parsed.series_name = Some(clean_series);
            parsed.series_key = Some(sk);
        }
    }

    parsed
}

/// Enriches a parsed title with canonical UTD Concept IDs for artists, circle, and parody.
pub fn enrich_with_utd(parsed: &mut ParsedTitle, utd: &UtdService) {
    if !utd.is_loaded() {
        return;
    }
    for artist in &parsed.artists {
        let res = utd.resolve("eh", "eh", &format!("artist:{artist}"));
        for c in res.concepts {
            if c.namespace == "artist" && !parsed.author_concept_ids.contains(&c.id) {
                parsed.author_concept_ids.push(c.id);
            }
        }
    }
    if let Some(ref circle) = parsed.circle {
        let res = utd.resolve("eh", "eh", &format!("group:{circle}"));
        for c in res.concepts {
            if c.namespace == "group" && !parsed.circle_concept_ids.contains(&c.id) {
                parsed.circle_concept_ids.push(c.id);
            }
        }
    }
    if let Some(ref parody) = parsed.parody {
        let res = utd.resolve("eh", "eh", &format!("parody:{parody}"));
        for c in res.concepts {
            if c.namespace == "parody" && !parsed.parody_concept_ids.contains(&c.id) {
                parsed.parody_concept_ids.push(c.id);
            }
        }
    }
}

/// Computes normalized token-level Jaccard + bigram Dice similarity in `[0.0, 1.0]`
/// between two title strings for UGI candidate comparison (never used alone to confirm identity!).
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let ka = canonicalize_core_key(a);
    let kb = canonicalize_core_key(b);
    if ka.is_empty() || kb.is_empty() {
        return 0.0;
    }
    if ka == kb {
        return 1.0;
    }
    let ca: Vec<char> = ka.chars().collect();
    let cb: Vec<char> = kb.chars().collect();
    if ca.len() < 2 || cb.len() < 2 {
        return 0.0;
    }
    // Check prefix truncation match (e.g. Windows max-path truncated folder name)
    let min_len = ca.len().min(cb.len());
    if min_len >= 12 && ca[..min_len] == cb[..min_len] {
        return 0.94;
    }
    let mut bigrams_a = std::collections::HashSet::with_capacity(ca.len());
    for w in ca.windows(2) {
        bigrams_a.insert((w[0], w[1]));
    }
    let mut bigrams_b = std::collections::HashSet::with_capacity(cb.len());
    for w in cb.windows(2) {
        bigrams_b.insert((w[0], w[1]));
    }
    let inter = bigrams_a.intersection(&bigrams_b).count();
    (2.0 * inter as f64) / ((bigrams_a.len() + bigrams_b.len()) as f64)
}
