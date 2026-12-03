//! 单字段文本匹配：原文（含去标点）+ 基于 `ib-matcher` 的拼音（全拼 / 简拼 / 多音字 / 中拼混输）与纯 Rust 日文假名 Hepburn 罗马音匹配，
//! 另以英文词首缩写串支持 "fsn" -> "Fate/stay night"、"sg0" -> "SteinsGate 0" 这类输入。

use std::sync::LazyLock;

use ib_matcher::{
    matcher::{IbMatcher, PinyinMatchConfig},
    pinyin::{PinyinData, PinyinNotation},
};
use unicode_normalization::UnicodeNormalization;

use super::kana::{RomanizedText, romanize_kana_variants};

const FULL_NOTATION: PinyinNotation = PinyinNotation::Ascii;
const ANY_NOTATION: PinyinNotation = PinyinNotation::Ascii.union(PinyinNotation::AsciiFirstLetter);

static PINYIN_DATA: LazyLock<PinyinData> = LazyLock::new(|| PinyinData::new(ANY_NOTATION));

/// 单个文本的匹配质量等级（数值越小相关性越高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchTier {
    /// 完全相等（规范化后或去标点后完全一致）
    Exact,
    /// 原文开头匹配
    RawPrefix,
    /// 从开头开始的全拼 / 罗马音匹配
    PhoneticPrefix,
    /// 原文子串包含
    RawContains,
    /// 从开头开始的简拼 / 词首缩写 / 混输匹配
    AcronymPrefix,
    /// 非开头的全拼 / 罗马音匹配
    PhoneticContains,
    /// 非开头的简拼 / 词首缩写 / 混输匹配
    AcronymContains,
}

/// 单字段匹配结果（可直接按 `Ord` 排序，越小越靠前）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextMatch {
    pub tier: MatchTier,
    /// 命中起始字符偏移（越靠前越好）
    pub start_pos: usize,
    /// 被匹配文本长度（同等条件下较短文本优先）
    pub target_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PhoneticHit {
    /// `false` 表示从开头命中（排序时优先于非开头命中），防止假名内部偏移回溯为 0 时被误判为前缀。
    not_prefix: bool,
    start_pos: usize,
}

/// 预处理后的可检索文本。
#[derive(Debug, Clone)]
pub struct IndexedText {
    /// 规范化小写原文
    raw: String,
    /// 去除标点与空白后的紧凑串（如 "千恋＊万花" -> "千恋万花"）
    compact: String,
    /// 假名转 Hepburn 罗马音后的紧凑串（无假名时为空）
    romanized: Vec<RomanizedText>,
    /// 英文词首缩写串（如 "Fate/stay night" -> "fsn"），与 `compact` 相同时省略
    acronym: Option<String>,
    /// 词首缩写串的假名罗马音形式（仅在 `acronym` 含假名时非空）
    acronym_romanized: Vec<RomanizedText>,
    len: usize,
}

impl IndexedText {
    pub fn new(text: &str) -> Self {
        let normalized = normalize(text);
        let raw = lower(&normalized);
        let compact = compact(&raw);
        let romanized = romanize_kana_variants(&compact);
        let acronym = Some(acronym(&normalized)).filter(|a| *a != compact);
        let acronym_romanized = acronym
            .as_deref()
            .map(romanize_kana_variants)
            .unwrap_or_default();
        let len = compact.chars().count();
        Self {
            raw,
            compact,
            romanized,
            acronym,
            acronym_romanized,
            len,
        }
    }
}

/// 预处理后的单段查询：拼音 / 罗马音匹配器只在查询含 ASCII 字母时构建。
#[derive(Debug)]
pub struct TextQuery {
    raw: String,
    compact: String,
    phonetic: Option<[IbMatcher<'static>; 2]>,
}

impl TextQuery {
    pub fn new(query: &str) -> Self {
        let raw = lower(&normalize(query.trim()));
        let compact = compact(&raw);
        let phonetic = compact
            .contains(|c: char| c.is_ascii_alphabetic())
            .then(|| {
                [
                    build_matcher(&compact, FULL_NOTATION),
                    build_matcher(&compact, ANY_NOTATION),
                ]
            });
        Self {
            raw,
            compact,
            phonetic,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// 计算查询与文本的最佳匹配。
    pub fn score(&self, text: &IndexedText) -> Option<TextMatch> {
        if self.is_empty() {
            return None;
        }
        let has_compact = !self.compact.is_empty();
        let hit = |tier, start_pos| {
            Some(TextMatch {
                tier,
                start_pos,
                target_len: text.len,
            })
        };

        if text.raw == self.raw || (has_compact && text.compact == self.compact) {
            return hit(MatchTier::Exact, 0);
        }
        if text.raw.starts_with(&self.raw)
            || (has_compact && text.compact.starts_with(&self.compact))
        {
            return hit(MatchTier::RawPrefix, 0);
        }

        let (full, any) = match &self.phonetic {
            Some([full, any]) => {
                let full_hit = find_best_hit(full, &text.compact, &text.romanized);
                let any_hit = find_best_hit(any, &text.compact, &text.romanized)
                    .into_iter()
                    .chain(
                        text.acronym
                            .as_deref()
                            .and_then(|a| find_best_hit(any, a, &text.acronym_romanized)),
                    )
                    .min();
                (full_hit, any_hit)
            }
            None => (None, None),
        };

        if let Some(h) = full
            && !h.not_prefix
        {
            return hit(MatchTier::PhoneticPrefix, 0);
        }
        if let Some(pos) = char_find(&text.raw, &self.raw).or_else(|| {
            has_compact
                .then(|| char_find(&text.compact, &self.compact))
                .flatten()
        }) {
            return hit(MatchTier::RawContains, pos);
        }
        match (full, any) {
            (_, Some(h)) if !h.not_prefix => hit(MatchTier::AcronymPrefix, 0),
            (Some(h), _) => hit(MatchTier::PhoneticContains, h.start_pos),
            (None, Some(h)) => hit(MatchTier::AcronymContains, h.start_pos),
            (None, None) => None,
        }
    }

    pub fn score_str(&self, text: &str) -> Option<TextMatch> {
        self.score(&IndexedText::new(text))
    }
}

fn build_matcher(pattern: &str, notations: PinyinNotation) -> IbMatcher<'static> {
    IbMatcher::builder(pattern)
        .is_pattern_partial(true)
        .pinyin(
            PinyinMatchConfig::builder(notations)
                .data(&PINYIN_DATA)
                .build(),
        )
        .build()
}

fn find_hit(matcher: &IbMatcher<'_>, haystack: &str) -> Option<PhoneticHit> {
    matcher.find(haystack).map(|m| PhoneticHit {
        not_prefix: m.start() != 0,
        start_pos: haystack[..m.start()].chars().count(),
    })
}

fn find_romanized_hit(matcher: &IbMatcher<'_>, rom: &RomanizedText) -> Option<PhoneticHit> {
    matcher.find(rom.text.as_str()).map(|m| {
        let char_idx = rom.text[..m.start()].chars().count();
        PhoneticHit {
            not_prefix: m.start() != 0,
            start_pos: rom.orig_pos(char_idx),
        }
    })
}

fn find_best_hit(
    matcher: &IbMatcher<'_>,
    haystack: &str,
    romanized: &[RomanizedText],
) -> Option<PhoneticHit> {
    find_hit(matcher, haystack)
        .into_iter()
        .chain(
            romanized
                .iter()
                .filter_map(|rom| find_romanized_hit(matcher, rom)),
        )
        .min()
}

fn char_find(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .find(needle)
        .map(|pos| haystack[..pos].chars().count())
}

/// 罗马数字（如《白色相簿Ⅱ》）转阿拉伯数字后执行 NFKC 规范化，保留大小写供词首切分判断。
fn normalize(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            'Ⅰ'..='Ⅻ' => (ch as u32 - 'Ⅰ' as u32 + 1).to_string(),
            'ⅰ'..='ⅻ' => (ch as u32 - 'ⅰ' as u32 + 1).to_string(),
            _ => ch.to_string(),
        })
        .collect::<String>()
        .nfkc()
        .collect()
}

/// 转小写并将 `ü` 统一为键盘常用的 `v`。
fn lower(normalized: &str) -> String {
    normalized.to_lowercase().replace('ü', "v")
}

fn compact(lower: &str) -> String {
    lower.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// 英文单词（含驼峰边界，如 SteinsGate / HTTPServer）只保留首字母，其余字母数字原样保留。
fn acronym(normalized: &str) -> String {
    let chars: Vec<char> = normalized.chars().collect();
    let mut out = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_alphabetic() {
            let word_start = match i.checked_sub(1).map(|j| chars[j]) {
                Some(prev) if prev.is_ascii_alphabetic() => {
                    let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
                    ch.is_ascii_uppercase() && (prev.is_ascii_lowercase() || next_lower)
                }
                _ => true,
            };
            if word_start {
                out.push(ch.to_ascii_lowercase());
            }
        } else if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
        }
    }
    out.replace('ü', "v")
}
