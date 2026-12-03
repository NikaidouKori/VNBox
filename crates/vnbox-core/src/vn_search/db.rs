use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};

use super::dataset;
use super::index::{
    BitSet, MetaCols, VnIndex, gender_code_to_str, parse_gender_code, parse_sex_code,
    sex_code_to_str,
};
use super::types::{
    CharDetailItem, CharDetailVnRef, CharSortBy, CharSummaryItem, CharVaRef, CharVnRef, EntityType,
    SearchCharsParams, SearchCharsResult, SearchEntitiesParams, SearchEntityItem, SearchVnsParams,
    SearchVnsResult, VnCharRef, VnDetailItem, VnSortBy, VnStaffRef, VnStatsBucket, VnStatsGroupBy,
    VnStatsParams, VnStatsResult, VnSummaryItem,
};
use crate::error::CoreResult;

pub const DEFAULT_ENTITY_LIMIT: usize = 8;
pub const MAX_ENTITY_LIMIT: usize = 30;
pub const DEFAULT_SEARCH_LIMIT: usize = 15;
pub const MAX_SEARCH_LIMIT: usize = 50;
pub const MAX_VN_DETAIL_IDS: usize = 10;
pub const MAX_CHAR_DETAIL_IDS: usize = 15;
const SUMMARY_MAX_TAGS: usize = 6;
const SUMMARY_MAX_TRAITS: usize = 8;
const SUMMARY_MAX_CHAR_VNS: usize = 3;
const DETAIL_MAX_STAFF: usize = 30;
const DETAIL_MAX_CHARS: usize = 30;

const ENTITY_TYPE_COUNT: usize = 6;

fn entity_type_index(et: EntityType) -> usize {
    match et {
        EntityType::Vn => 0,
        EntityType::Char => 1,
        EntityType::Tag => 2,
        EntityType::Trait => 3,
        EntityType::Staff => 4,
        EntityType::Producer => 5,
    }
}

// ---------------------------------------------------------------------------
// 协作式取消令牌
// ---------------------------------------------------------------------------

/// 查询取消令牌：由调用方在请求取消或 drop 时触发，供长耗时模糊检索快速中止。
#[derive(Default)]
pub struct QueryCancelToken {
    cancelled: AtomicBool,
}

impl QueryCancelToken {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// 异步任务丢弃时的取消守卫：正常完成后调用 [`Self::disarm`]，提前 drop 则自动取消查询。
pub struct QueryCancelGuard {
    token: Arc<QueryCancelToken>,
    armed: bool,
}

impl QueryCancelGuard {
    pub fn new(token: Arc<QueryCancelToken>) -> Self {
        Self { token, armed: true }
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for QueryCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.token.cancel();
        }
    }
}

// ---------------------------------------------------------------------------
// 内存实体模糊匹配索引（直接从 VnIndex 内存构建，零外部引擎依赖）
// ---------------------------------------------------------------------------

struct EntityRecord {
    entity_type: EntityType,
    ord: u32,
    id: u32,
    popularity: f64,
}

struct AliasRecord {
    entity_idx: u32,
    alias: String,
    alias_lower: String,
    char_len: usize,
}

struct EntityIndex {
    entities: Vec<EntityRecord>,
    buckets: [Vec<AliasRecord>; ENTITY_TYPE_COUNT],
}

impl EntityIndex {
    fn build(idx: &VnIndex) -> Self {
        let total = idx.vns.len()
            + idx.chars.len()
            + idx.tags.len()
            + idx.traits.len()
            + idx.staff.len()
            + idx.producers.len();
        let mut out = Self {
            entities: Vec::with_capacity(total),
            buckets: Default::default(),
        };

        // VNs
        for ord in 0..idx.vns.len() {
            let eidx = out.push_entity(
                EntityType::Vn,
                ord as u32,
                idx.vns.ids[ord],
                idx.vns.score(ord),
            );
            out.push_alias(EntityType::Vn, eidx, &idx.vns.titles[ord]);
            for a in idx.vns.extra_aliases.get(ord) {
                out.push_alias(EntityType::Vn, eidx, a);
            }
        }

        // Chars
        for ord in 0..idx.chars.len() {
            let eidx = out.push_entity(
                EntityType::Char,
                ord as u32,
                idx.chars.ids[ord],
                idx.chars.scores[ord] as f64,
            );
            out.push_alias(EntityType::Char, eidx, &idx.chars.names[ord]);
            if !idx.chars.latins[ord].is_empty() {
                out.push_alias(EntityType::Char, eidx, &idx.chars.latins[ord]);
            }
            for a in idx.chars.extra_aliases.get(ord) {
                out.push_alias(EntityType::Char, eidx, a);
            }
        }

        // Tags, Traits, Staff, Producers
        let meta_groups = [
            (EntityType::Tag, &idx.tags),
            (EntityType::Trait, &idx.traits),
            (EntityType::Staff, &idx.staff),
            (EntityType::Producer, &idx.producers),
        ];
        for (et, cols) in meta_groups {
            for ord in 0..cols.len() {
                let eidx = out.push_entity(et, ord as u32, cols.ids[ord], cols.scores[ord] as f64);
                out.push_alias(et, eidx, &cols.names[ord]);
                if let Some(latin) = cols.latins.get(ord)
                    && !latin.is_empty()
                {
                    out.push_alias(et, eidx, latin);
                }
                for a in cols.extra_aliases.get(ord) {
                    out.push_alias(et, eidx, a);
                }
            }
        }

        out
    }

    fn push_entity(&mut self, entity_type: EntityType, ord: u32, id: u32, popularity: f64) -> u32 {
        let idx = self.entities.len() as u32;
        self.entities.push(EntityRecord {
            entity_type,
            ord,
            id,
            popularity,
        });
        idx
    }

    fn push_alias(&mut self, et: EntityType, entity_idx: u32, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let alias_lower = trimmed.to_lowercase();
        let char_len = alias_lower.chars().count();
        self.buckets[entity_type_index(et)].push(AliasRecord {
            entity_idx,
            alias: trimmed.to_string(),
            alias_lower,
            char_len,
        });
    }

    fn search(
        &self,
        query_raw: &str,
        entity_type: Option<EntityType>,
        limit: usize,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<Vec<(u32, String, f64)>> {
        let query_trimmed = query_raw.trim();
        let query_lower = query_trimmed.to_lowercase();
        let query_char_len = query_lower.chars().count();

        let all_buckets: [usize; ENTITY_TYPE_COUNT] = std::array::from_fn(|i| i);
        let single_bucket;
        let bucket_indices: &[usize] = match entity_type {
            Some(et) => {
                single_bucket = [entity_type_index(et)];
                &single_bucket
            }
            None => &all_buckets,
        };

        // 第一阶段：nucleo-matcher（支持精确/前缀/子串/多词/漏字模糊匹配）
        let pattern = Pattern::new(
            query_trimmed,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
        let mut utf32_buf = Vec::new();
        let mut best_by_entity: HashMap<u32, (f64, &str)> = HashMap::new();

        for &bidx in bucket_indices {
            for (i, rec) in self.buckets[bidx].iter().enumerate() {
                if i & 0x3FFF == 0 {
                    check_cancelled(cancel_token)?;
                }
                let haystack = Utf32Str::new(&rec.alias, &mut utf32_buf);
                let Some(nucleo_score) = pattern.score(haystack, &mut matcher) else {
                    continue;
                };
                let raw_score = if rec.alias_lower == query_lower {
                    100.0
                } else if rec.alias_lower.starts_with(&query_lower) {
                    70.0 + 15.0 * (query_char_len as f64) / (rec.char_len.max(1) as f64)
                } else if rec.alias_lower.contains(&query_lower) {
                    45.0 + 20.0 * (query_char_len as f64) / (rec.char_len.max(1) as f64)
                } else {
                    let norm = (nucleo_score as f64 / (nucleo_score as f64 + 120.0)) * 40.0;
                    25.0 + norm
                };

                best_by_entity
                    .entry(rec.entity_idx)
                    .and_modify(|cur| {
                        if raw_score > cur.0 {
                            *cur = (raw_score, &rec.alias);
                        }
                    })
                    .or_insert((raw_score, &rec.alias));
            }
        }

        if !best_by_entity.is_empty() {
            return Ok(self.rank_top_k(best_by_entity, 2.5, limit));
        }

        // 第二阶段：strsim::jaro_winkler 拼写容错回退（覆盖字符替换/邻位互换等 typo）
        let min_len = (query_char_len * 2) / 3;
        let max_len = query_char_len * 2 + 4;
        for &bidx in bucket_indices {
            for (i, rec) in self.buckets[bidx].iter().enumerate() {
                if i & 0x3FFF == 0 {
                    check_cancelled(cancel_token)?;
                }
                if rec.char_len < min_len || rec.char_len > max_len {
                    continue;
                }
                let sim = strsim::jaro_winkler(&rec.alias_lower, &query_lower);
                if sim < 0.78 {
                    continue;
                }
                let raw_score = sim * 80.0;
                best_by_entity
                    .entry(rec.entity_idx)
                    .and_modify(|cur| {
                        if raw_score > cur.0 {
                            *cur = (raw_score, &rec.alias);
                        }
                    })
                    .or_insert((raw_score, &rec.alias));
            }
        }

        Ok(self.rank_top_k(best_by_entity, 2.0, limit))
    }

    fn rank_top_k(
        &self,
        candidates: HashMap<u32, (f64, &str)>,
        pop_weight: f64,
        limit: usize,
    ) -> Vec<(u32, String, f64)> {
        let mut ranked: Vec<(u32, &str, f64)> = candidates
            .into_iter()
            .map(|(eidx, (match_score, alias))| {
                let pop = self.entities[eidx as usize].popularity.max(0.0);
                let final_score = match_score + pop.ln_1p() * pop_weight;
                (eidx, alias, final_score)
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.2.total_cmp(&a.2)
                .then_with(|| {
                    self.entities[b.0 as usize]
                        .popularity
                        .total_cmp(&self.entities[a.0 as usize].popularity)
                })
                .then_with(|| {
                    self.entities[a.0 as usize]
                        .id
                        .cmp(&self.entities[b.0 as usize].id)
                })
        });
        ranked.truncate(limit);
        ranked
            .into_iter()
            .map(|(eidx, alias, score)| (eidx, alias.to_string(), (score * 100.0).round() / 100.0))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// VnDatabase：只读纯 Rust 倒排检索数据库
// ---------------------------------------------------------------------------

pub struct VnDatabase {
    index: VnIndex,
    entity_index: OnceLock<EntityIndex>,
}

impl VnDatabase {
    /// 打开 VNDB 紧凑二进制索引目录（校验 `manifest.json` 版本后加载 `vndb.vnidx`）。
    pub fn open(dir: impl AsRef<Path>) -> CoreResult<Self> {
        let dir = dir.as_ref();
        let manifest = dataset::read_manifest(dir)?;
        let index_path = dir.join(&manifest.index.file);
        let index = VnIndex::load(&index_path)?;
        Ok(Self {
            index,
            entity_index: OnceLock::new(),
        })
    }

    #[cfg(test)]
    fn from_index(index: VnIndex) -> Self {
        Self {
            index,
            entity_index: OnceLock::new(),
        }
    }

    /// 校验核心实体集合非空（用于下载替换前的健康检查）。
    pub fn verify_schema(&self) -> CoreResult<()> {
        if self.index.vns.len() == 0
            || self.index.chars.len() == 0
            || self.index.tags.len() == 0
            || self.index.traits.len() == 0
        {
            return Err("检索索引缺少核心作品/角色/标签/特征数据".into());
        }
        Ok(())
    }

    fn entity_index(&self) -> &EntityIndex {
        self.entity_index
            .get_or_init(|| EntityIndex::build(&self.index))
    }

    pub fn search_entities(
        &self,
        params: &SearchEntitiesParams,
    ) -> CoreResult<Vec<SearchEntityItem>> {
        self.search_entities_cancellable(params, None)
    }

    pub fn search_entities_cancellable(
        &self,
        params: &SearchEntitiesParams,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<Vec<SearchEntityItem>> {
        check_cancelled(cancel_token)?;
        let query = params.query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = params
            .limit
            .unwrap_or(DEFAULT_ENTITY_LIMIT)
            .clamp(1, MAX_ENTITY_LIMIT);

        let eidx = self.entity_index();
        let hits = eidx.search(query, params.entity_type, limit, cancel_token)?;
        let mut results = Vec::with_capacity(hits.len());
        for (entity_idx, matched_alias, match_score) in hits {
            let rec = &eidx.entities[entity_idx as usize];
            let ord = rec.ord as usize;
            let (primary_name, latin_name, hint) = match rec.entity_type {
                EntityType::Vn => (
                    self.index.vns.titles[ord].clone(),
                    None,
                    self.index.vn_hint(ord),
                ),
                EntityType::Char => (
                    self.index.chars.names[ord].clone(),
                    non_empty(&self.index.chars.latins[ord]),
                    self.index.char_hint(ord),
                ),
                EntityType::Tag => (self.index.tags.names[ord].clone(), None, String::new()),
                EntityType::Trait => (self.index.traits.names[ord].clone(), None, String::new()),
                EntityType::Staff => (
                    self.index.staff.names[ord].clone(),
                    non_empty(&self.index.staff.latins[ord]),
                    String::new(),
                ),
                EntityType::Producer => (
                    self.index.producers.names[ord].clone(),
                    non_empty(&self.index.producers.latins[ord]),
                    String::new(),
                ),
            };
            results.push(SearchEntityItem {
                id: rec.id,
                entity_type: rec.entity_type.as_str().to_string(),
                primary_name,
                latin_name,
                matched_alias,
                popularity_score: rec.popularity,
                match_score,
                hint,
            });
        }
        Ok(results)
    }

    /// 核心位图过滤器（供 `search_vns` 与 `vn_stats` 共享）。
    fn filter_vns_bitset(
        &self,
        params: &SearchVnsParams,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<BitSet> {
        check_cancelled(cancel_token)?;
        let idx = &self.index;
        let n_vns = idx.vns.len();
        let empty = || -> CoreResult<BitSet> { Ok(BitSet::empty(n_vns)) };
        let mut mask = BitSet::full(n_vns);

        // 1. include_tags (AND) / 2. any_tags (OR) / 3. exclude_tags (AND NOT)，均自动展开子标签
        for &tag_id in &params.include_tags {
            let Some(ord) = idx.tags.ord_by_id(tag_id) else {
                return empty();
            };
            mask.and_with(&idx.tag_vn_bitset([ord]));
        }
        if !params.any_tags.is_empty() {
            mask.and_with(&idx.tag_vn_bitset(ords_by_id(&idx.tags, &params.any_tags)));
        }
        if !params.exclude_tags.is_empty() {
            mask.and_not_with(&idx.tag_vn_bitset(ords_by_id(&idx.tags, &params.exclude_tags)));
        }

        // 4. producer_ids (OR) / 5. exclude_producer_ids (AND NOT)
        let producer_vns = |ids: &[u32]| {
            let mut set = BitSet::empty(n_vns);
            for po in ords_by_id(&idx.producers, ids) {
                idx.producer_vns.for_each(po, |vo| set.set(vo as usize));
            }
            set
        };
        if !params.producer_ids.is_empty() {
            mask.and_with(&producer_vns(&params.producer_ids));
        }
        if !params.exclude_producer_ids.is_empty() {
            mask.and_not_with(&producer_vns(&params.exclude_producer_ids));
        }
        if mask.is_empty() {
            return Ok(mask);
        }

        // 6. staff_ids (AND, optional staff_role)
        if !params.staff_ids.is_empty() {
            let Some(role_filter) =
                parse_filter(params.staff_role.as_deref(), |r| idx.find_staff_role_id(r))
            else {
                return empty();
            };
            for &sid in &params.staff_ids {
                let Some(so) = idx.staff.ord_by_id(sid) else {
                    return empty();
                };
                let mut s_set = BitSet::empty(n_vns);
                idx.staff_vns.for_each_attr(so, |vo, role_id| {
                    if role_filter.is_none_or(|want| want == role_id) {
                        s_set.set(vo as usize);
                    }
                });
                mask.and_with(&s_set);
            }
        }

        // 7. va_ids (AND)
        for &va_id in &params.va_ids {
            let Some(so) = idx.staff.ord_by_id(va_id) else {
                return empty();
            };
            let mut v_set = BitSet::empty(n_vns);
            for &(_, vo) in idx.va_chars.get(so) {
                v_set.set(vo as usize);
            }
            mask.and_with(&v_set);
        }
        if mask.is_empty() {
            return Ok(mask);
        }

        // 8. char_trait_ids (+ optional char_sex / char_role): VN has at least one matching char
        if !params.char_trait_ids.is_empty() {
            let (Some(sex_filter), Some(role_filter)) = (
                parse_filter(params.char_sex.as_deref(), parse_sex_code),
                parse_filter(params.char_role.as_deref(), |r| idx.find_char_role_id(r)),
            ) else {
                return empty();
            };
            let mut char_mask = BitSet::full(idx.chars.len());
            for &trait_id in &params.char_trait_ids {
                let Some(ord) = idx.traits.ord_by_id(trait_id) else {
                    return empty();
                };
                char_mask.and_with(&idx.trait_char_bitset([ord]));
            }
            let mut vn_from_chars = BitSet::empty(n_vns);
            for co in char_mask.iter_ones() {
                let co = co as usize;
                if sex_filter.is_some_and(|want| idx.chars.sex_code(co) != want) {
                    continue;
                }
                for &(vo, role_id) in idx.char_vns.get(co) {
                    if role_filter.is_none_or(|want| want == role_id) {
                        vn_from_chars.set(vo as usize);
                    }
                }
            }
            mask.and_with(&vn_from_chars);
            if mask.is_empty() {
                return Ok(mask);
            }
        }

        // 9. Scalar column filters
        let Some(olang_filter) = parse_filter(params.olang.as_deref(), |c| idx.find_olang_id(c))
        else {
            return empty();
        };
        let has_scalar = params.min_rating.is_some()
            || params.max_rating.is_some()
            || params.min_votecount.is_some()
            || !params.lengths.is_empty()
            || params.devstatus.is_some()
            || olang_filter.is_some()
            || params.min_year.is_some()
            || params.max_year.is_some()
            || params.has_ero.is_some()
            || params.is_uncensored.is_some();

        if has_scalar {
            let mut len_mask = 0u8;
            for &l in &params.lengths {
                if l < 8 {
                    len_mask |= 1u8 << l;
                }
            }
            let mut filtered = BitSet::empty(n_vns);
            for vo in mask.iter_ones() {
                let o = vo as usize;
                if let Some(min_r) = params.min_rating
                    && idx.vns.ratings[o] < min_r
                {
                    continue;
                }
                if let Some(max_r) = params.max_rating
                    && (idx.vns.ratings[o] == 0 || idx.vns.ratings[o] > max_r)
                {
                    continue;
                }
                if let Some(min_v) = params.min_votecount
                    && idx.vns.votecounts[o] < min_v
                {
                    continue;
                }
                if len_mask != 0 && (len_mask & (1u8 << idx.vns.length(o))) == 0 {
                    continue;
                }
                if let Some(ds) = params.devstatus
                    && idx.vns.devstatus(o) != ds
                {
                    continue;
                }
                if let Some(ol) = olang_filter
                    && idx.vns.olang_ids[o] != ol
                {
                    continue;
                }
                if params.min_year.is_some() || params.max_year.is_some() {
                    let Some(year) = idx.vns.year(o) else {
                        continue;
                    };
                    if params.min_year.is_some_and(|min_y| year < min_y)
                        || params.max_year.is_some_and(|max_y| year > max_y)
                    {
                        continue;
                    }
                }
                if let Some(ero) = params.has_ero
                    && idx.vns.has_ero(o) != ero
                {
                    continue;
                }
                if let Some(unc) = params.is_uncensored
                    && idx.vns.is_uncensored(o) != unc
                {
                    continue;
                }
                filtered.set(o);
            }
            mask = filtered;
        }

        Ok(mask)
    }

    pub fn search_vns(&self, params: &SearchVnsParams) -> CoreResult<SearchVnsResult> {
        self.search_vns_cancellable(params, None)
    }

    pub fn search_vns_cancellable(
        &self,
        params: &SearchVnsParams,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<SearchVnsResult> {
        let mask = self.filter_vns_bitset(params, cancel_token)?;
        let total_matched = mask.count_ones();
        if total_matched == 0 {
            return Ok(SearchVnsResult::default());
        }

        let limit = params
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT);
        let offset = params.offset.unwrap_or(0);

        let selected: Vec<usize> = match params.sort_by {
            // 稠密下标 0..n_vns 已按 score DESC, id ASC 预排序，直接零排序切片！
            VnSortBy::Score => mask
                .iter_ones()
                .skip(offset)
                .take(limit)
                .map(|o| o as usize)
                .collect(),
            sort => {
                let mut ords: Vec<usize> = mask.iter_ones().map(|o| o as usize).collect();
                let vns = &self.index.vns;
                match sort {
                    VnSortBy::Rating => ords.sort_unstable_by(|&a, &b| {
                        vns.ratings[b]
                            .cmp(&vns.ratings[a])
                            .then_with(|| vns.votecounts[b].cmp(&vns.votecounts[a]))
                            .then_with(|| a.cmp(&b))
                    }),
                    VnSortBy::Votecount => ords.sort_unstable_by(|&a, &b| {
                        vns.votecounts[b]
                            .cmp(&vns.votecounts[a])
                            .then_with(|| a.cmp(&b))
                    }),
                    VnSortBy::ReleaseDateDesc => ords.sort_unstable_by(|&a, &b| {
                        vns.release_dates[b]
                            .cmp(&vns.release_dates[a])
                            .then_with(|| a.cmp(&b))
                    }),
                    VnSortBy::ReleaseDateAsc => ords.sort_unstable_by(|&a, &b| {
                        let da = if vns.release_dates[a] == 0 {
                            u32::MAX
                        } else {
                            vns.release_dates[a]
                        };
                        let db = if vns.release_dates[b] == 0 {
                            u32::MAX
                        } else {
                            vns.release_dates[b]
                        };
                        da.cmp(&db).then_with(|| a.cmp(&b))
                    }),
                    VnSortBy::Score => unreachable!(),
                }
                ords.into_iter().skip(offset).take(limit).collect()
            }
        };

        let rev = self.index.reverse();
        let items = selected
            .into_iter()
            .map(|o| {
                let producers = rev
                    .vn_producers
                    .get(o)
                    .iter()
                    .take(4)
                    .map(|&po| self.index.producers.names[po as usize].clone())
                    .collect();
                let top_tags = self
                    .index
                    .vn_tags
                    .get(o)
                    .iter()
                    .take(SUMMARY_MAX_TAGS)
                    .map(|&to| self.index.tags.names[to as usize].clone())
                    .collect();
                VnSummaryItem {
                    id: self.index.vns.ids[o],
                    title: self.index.vns.titles[o].clone(),
                    rating: non_zero_u16(self.index.vns.ratings[o]),
                    average: non_zero_u16(self.index.vns.averages[o]),
                    votecount: self.index.vns.votecounts[o],
                    score: self.index.vns.score(o),
                    length: self.index.vns.length(o),
                    devstatus: self.index.vns.devstatus(o),
                    olang: self
                        .index
                        .olang_str(self.index.vns.olang_ids[o])
                        .to_string(),
                    release_date: non_zero_u32(self.index.vns.release_dates[o]),
                    has_ero: self.index.vns.has_ero(o),
                    is_uncensored: self.index.vns.is_uncensored(o),
                    producers,
                    top_tags,
                }
            })
            .collect();

        Ok(SearchVnsResult {
            total_matched,
            items,
        })
    }

    pub fn search_chars(&self, params: &SearchCharsParams) -> CoreResult<SearchCharsResult> {
        self.search_chars_cancellable(params, None)
    }

    /// 角色位图过滤器。
    fn filter_chars_bitset(&self, params: &SearchCharsParams) -> BitSet {
        let idx = &self.index;
        let n_chars = idx.chars.len();
        let empty = || BitSet::empty(n_chars);
        let mut mask = BitSet::full(n_chars);

        // 1. include_traits (AND) / 2. any_traits (OR) / 3. exclude_traits (AND NOT)，均自动展开子特征
        for &trait_id in &params.include_traits {
            let Some(ord) = idx.traits.ord_by_id(trait_id) else {
                return empty();
            };
            mask.and_with(&idx.trait_char_bitset([ord]));
        }
        if !params.any_traits.is_empty() {
            mask.and_with(&idx.trait_char_bitset(ords_by_id(&idx.traits, &params.any_traits)));
        }
        if !params.exclude_traits.is_empty() {
            mask.and_not_with(
                &idx.trait_char_bitset(ords_by_id(&idx.traits, &params.exclude_traits)),
            );
        }

        let (Some(role_filter), Some(sex_filter), Some(gender_filter)) = (
            parse_filter(params.role.as_deref(), |r| idx.find_char_role_id(r)),
            parse_filter(params.sex.as_deref(), parse_sex_code),
            parse_filter(params.gender.as_deref(), parse_gender_code),
        ) else {
            return empty();
        };

        // 4. vn_ids (OR, optionally combined with role)
        if !params.vn_ids.is_empty() {
            let mut v_set = BitSet::empty(n_chars);
            for vo in params.vn_ids.iter().filter_map(|&id| idx.vn_ord_by_id(id)) {
                idx.vn_chars.for_each_attr(vo, |co, role_id| {
                    if role_filter.is_none_or(|want| want == role_id) {
                        v_set.set(co as usize);
                    }
                });
            }
            mask.and_with(&v_set);
        }

        // 5. va_ids (OR)
        if !params.va_ids.is_empty() {
            let mut va_set = BitSet::empty(n_chars);
            for so in ords_by_id(&idx.staff, &params.va_ids) {
                for &(co, _) in idx.va_chars.get(so) {
                    va_set.set(co as usize);
                }
            }
            mask.and_with(&va_set);
        }

        // 6. Scalar & cross-VN filters (sex, gender, standalone role, min_vn_rating)
        let need_standalone_role = params.vn_ids.is_empty() && role_filter.is_some();
        let need_vn_check = need_standalone_role || params.min_vn_rating.is_some();
        if sex_filter.is_none() && gender_filter.is_none() && !need_vn_check {
            return mask;
        }
        let mut filtered = BitSet::empty(n_chars);
        for co in mask.iter_ones() {
            let o = co as usize;
            if sex_filter.is_some_and(|want| idx.chars.sex_code(o) != want)
                || gender_filter.is_some_and(|want| idx.chars.gender_code(o) != want)
            {
                continue;
            }
            if need_vn_check
                && !idx.char_vns.get(o).iter().any(|&(vo, role_id)| {
                    (!need_standalone_role || role_filter.is_none_or(|want| want == role_id))
                        && params
                            .min_vn_rating
                            .is_none_or(|min_r| idx.vns.ratings[vo as usize] >= min_r)
                })
            {
                continue;
            }
            filtered.set(o);
        }
        filtered
    }

    pub fn search_chars_cancellable(
        &self,
        params: &SearchCharsParams,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<SearchCharsResult> {
        check_cancelled(cancel_token)?;
        let idx = &self.index;
        let mask = self.filter_chars_bitset(params);
        let total_matched = mask.count_ones();
        if total_matched == 0 {
            return Ok(SearchCharsResult::default());
        }

        let limit = params
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT);
        let offset = params.offset.unwrap_or(0);

        let selected: Vec<usize> = match params.sort_by {
            CharSortBy::Score => mask
                .iter_ones()
                .skip(offset)
                .take(limit)
                .map(|o| o as usize)
                .collect(),
            CharSortBy::Id => {
                let mut ords: Vec<usize> = mask.iter_ones().map(|o| o as usize).collect();
                ords.sort_unstable_by_key(|&o| idx.chars.ids[o]);
                ords.into_iter().skip(offset).take(limit).collect()
            }
        };

        let rev = idx.reverse();
        let items = selected
            .into_iter()
            .map(|o| {
                let mut vns = Vec::with_capacity(SUMMARY_MAX_CHAR_VNS);
                let mut seen_vo = Vec::new();
                for &(vo, role_id) in idx.char_vns.get(o) {
                    if seen_vo.contains(&vo) {
                        continue;
                    }
                    seen_vo.push(vo);
                    vns.push(CharVnRef {
                        vn_id: idx.vns.ids[vo as usize],
                        title: idx.vns.titles[vo as usize].clone(),
                        role: idx.char_role_str(role_id).to_string(),
                    });
                    if vns.len() >= SUMMARY_MAX_CHAR_VNS {
                        break;
                    }
                }
                let mut vas = Vec::new();
                let mut seen_va = Vec::new();
                for &(so, _) in rev.char_vas.get(o) {
                    if seen_va.contains(&so) {
                        continue;
                    }
                    seen_va.push(so);
                    vas.push(CharVaRef {
                        va_id: idx.staff.ids[so as usize],
                        name: idx.staff.names[so as usize].clone(),
                    });
                    if vas.len() >= 3 {
                        break;
                    }
                }
                let traits = rev
                    .char_traits
                    .get(o)
                    .iter()
                    .take(SUMMARY_MAX_TRAITS)
                    .map(|&to| idx.traits.names[to as usize].clone())
                    .collect();

                CharSummaryItem {
                    id: idx.chars.ids[o],
                    primary_name: idx.chars.names[o].clone(),
                    latin_name: non_empty(&idx.chars.latins[o]),
                    sex: sex_code_to_str(idx.chars.sex_code(o)).to_string(),
                    gender: gender_code_to_str(idx.chars.gender_code(o)).to_string(),
                    score: idx.chars.scores[o],
                    vns,
                    vas,
                    traits,
                }
            })
            .collect();

        Ok(SearchCharsResult {
            total_matched,
            items,
        })
    }

    pub fn get_vn_details(&self, ids: &[u32]) -> CoreResult<Vec<VnDetailItem>> {
        let idx = &self.index;
        let rev = idx.reverse();
        let mut out = Vec::new();
        for &vid in ids.iter().take(MAX_VN_DETAIL_IDS) {
            let Some(vo) = idx.vn_ord_by_id(vid) else {
                continue;
            };
            let producers = rev
                .vn_producers
                .get(vo)
                .iter()
                .map(|&po| idx.producers.names[po as usize].clone())
                .collect();
            let tags = self
                .index
                .vn_tags
                .get(vo)
                .iter()
                .map(|&to| idx.tags.names[to as usize].clone())
                .collect();

            // 按人员聚合职位，核心创作职位优先展示
            let mut staff_map: BTreeMap<u32, (u8, Vec<String>)> = BTreeMap::new();
            for &(so, role_id) in rev.vn_staff.get(vo) {
                let role_str = idx.staff_role_str(role_id);
                let prio = staff_role_priority(role_str);
                let entry = staff_map.entry(so).or_insert_with(|| (prio, Vec::new()));
                entry.0 = entry.0.min(prio);
                if !role_str.is_empty() && !entry.1.iter().any(|r| r == role_str) {
                    entry.1.push(role_str.to_string());
                }
            }
            let mut staff_list: Vec<(u8, u32, Vec<String>)> = staff_map
                .into_iter()
                .map(|(so, (prio, roles))| (prio, so, roles))
                .collect();
            staff_list.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| {
                        idx.staff.scores[b.1 as usize].cmp(&idx.staff.scores[a.1 as usize])
                    })
                    .then_with(|| a.1.cmp(&b.1))
            });
            staff_list.truncate(DETAIL_MAX_STAFF);
            let staff = staff_list
                .into_iter()
                .map(|(_, so, roles)| VnStaffRef {
                    staff_id: idx.staff.ids[so as usize],
                    name: idx.staff.names[so as usize].clone(),
                    roles,
                })
                .collect();

            // 角色按定位优先级 (main > primary > side > appears) 与热度排序，并附该作声优
            let mut char_entries: Vec<(u8, u32, u8)> = Vec::new();
            idx.vn_chars.for_each_attr(vo, |co, role_id| {
                let prio = char_role_priority(idx.char_role_str(role_id));
                char_entries.push((prio, co, role_id));
            });
            char_entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut characters = Vec::new();
            let mut seen_chars = Vec::new();
            for (_, co, role_id) in char_entries {
                if seen_chars.contains(&co) {
                    continue;
                }
                seen_chars.push(co);
                let mut vas = Vec::new();
                for &(va_ord, va_vo) in rev.char_vas.get(co as usize) {
                    if va_vo as usize == vo {
                        let name = &idx.staff.names[va_ord as usize];
                        if !vas.iter().any(|n| n == name) {
                            vas.push(name.clone());
                        }
                    }
                }
                characters.push(VnCharRef {
                    char_id: idx.chars.ids[co as usize],
                    name: idx.chars.names[co as usize].clone(),
                    role: idx.char_role_str(role_id).to_string(),
                    sex: sex_code_to_str(idx.chars.sex_code(co as usize)).to_string(),
                    vas,
                });
                if characters.len() >= DETAIL_MAX_CHARS {
                    break;
                }
            }

            out.push(VnDetailItem {
                id: idx.vns.ids[vo],
                title: idx.vns.titles[vo].clone(),
                aliases: idx.vns.extra_aliases.get(vo).to_vec(),
                rating: non_zero_u16(idx.vns.ratings[vo]),
                average: non_zero_u16(idx.vns.averages[vo]),
                votecount: idx.vns.votecounts[vo],
                score: idx.vns.score(vo),
                length: idx.vns.length(vo),
                devstatus: idx.vns.devstatus(vo),
                olang: idx.olang_str(idx.vns.olang_ids[vo]).to_string(),
                release_date: non_zero_u32(idx.vns.release_dates[vo]),
                has_ero: idx.vns.has_ero(vo),
                is_uncensored: idx.vns.is_uncensored(vo),
                producers,
                tags,
                staff,
                characters,
            });
        }
        Ok(out)
    }

    pub fn get_char_details(&self, ids: &[u32]) -> CoreResult<Vec<CharDetailItem>> {
        let idx = &self.index;
        let rev = idx.reverse();
        let mut out = Vec::new();
        for &cid in ids.iter().take(MAX_CHAR_DETAIL_IDS) {
            let Some(co) = idx.char_ord_by_id(cid) else {
                continue;
            };
            let traits = rev
                .char_traits
                .get(co)
                .iter()
                .map(|&to| idx.traits.names[to as usize].clone())
                .collect();

            let mut vns = Vec::new();
            let mut seen_vo = Vec::new();
            for &(vo, role_id) in idx.char_vns.get(co) {
                if seen_vo.contains(&vo) {
                    continue;
                }
                seen_vo.push(vo);
                let mut vas = Vec::new();
                let mut seen_va = Vec::new();
                for &(va_ord, va_vo) in rev.char_vas.get(co) {
                    if va_vo == vo && !seen_va.contains(&va_ord) {
                        seen_va.push(va_ord);
                        vas.push(CharVaRef {
                            va_id: idx.staff.ids[va_ord as usize],
                            name: idx.staff.names[va_ord as usize].clone(),
                        });
                    }
                }
                vns.push(CharDetailVnRef {
                    vn_id: idx.vns.ids[vo as usize],
                    title: idx.vns.titles[vo as usize].clone(),
                    role: idx.char_role_str(role_id).to_string(),
                    rating: non_zero_u16(idx.vns.ratings[vo as usize]),
                    release_date: non_zero_u32(idx.vns.release_dates[vo as usize]),
                    vas,
                });
            }

            out.push(CharDetailItem {
                id: idx.chars.ids[co],
                primary_name: idx.chars.names[co].clone(),
                latin_name: non_empty(&idx.chars.latins[co]),
                aliases: idx.chars.extra_aliases.get(co).to_vec(),
                sex: sex_code_to_str(idx.chars.sex_code(co)).to_string(),
                gender: gender_code_to_str(idx.chars.gender_code(co)).to_string(),
                score: idx.chars.scores[co],
                traits,
                vns,
            });
        }
        Ok(out)
    }

    pub fn vn_stats(&self, params: &VnStatsParams) -> CoreResult<VnStatsResult> {
        self.vn_stats_cancellable(params, None)
    }

    pub fn vn_stats_cancellable(
        &self,
        params: &VnStatsParams,
        cancel_token: Option<&QueryCancelToken>,
    ) -> CoreResult<VnStatsResult> {
        let mask = self.filter_vns_bitset(&params.filter, cancel_token)?;
        let total_matched = mask.count_ones();
        if total_matched == 0 {
            return Ok(VnStatsResult::default());
        }

        let idx = &self.index;
        let rev = idx.reverse();
        // key -> (count, rating_sum, rating_cnt)
        let mut agg: HashMap<u32, (usize, u64, usize)> = HashMap::new();
        let add = |agg: &mut HashMap<u32, (usize, u64, usize)>, key: u32, rating: u16| {
            let e = agg.entry(key).or_insert((0, 0, 0));
            e.0 += 1;
            if rating > 0 {
                e.1 += rating as u64;
                e.2 += 1;
            }
        };

        for vo in mask.iter_ones() {
            let o = vo as usize;
            let rating = idx.vns.ratings[o];
            match params.group_by {
                VnStatsGroupBy::Producer => {
                    for &po in rev.vn_producers.get(o) {
                        add(&mut agg, po, rating);
                    }
                }
                VnStatsGroupBy::Tag => {
                    for &to in idx.vn_tags.get(o) {
                        add(&mut agg, to as u32, rating);
                    }
                }
                VnStatsGroupBy::Staff => {
                    let mut prev = None;
                    for &(so, _) in rev.vn_staff.get(o) {
                        if prev != Some(so) {
                            prev = Some(so);
                            add(&mut agg, so, rating);
                        }
                    }
                }
                VnStatsGroupBy::Year => {
                    if let Some(y) = idx.vns.year(o) {
                        add(&mut agg, y, rating);
                    }
                }
                VnStatsGroupBy::Olang => {
                    add(&mut agg, idx.vns.olang_ids[o] as u32, rating);
                }
                VnStatsGroupBy::Length => {
                    add(&mut agg, idx.vns.length(o) as u32, rating);
                }
            }
        }

        let limit = params
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT);

        let mut buckets: Vec<VnStatsBucket> = agg
            .into_iter()
            .map(|(k, (count, rsum, rcnt))| {
                let avg_rating = (rcnt > 0).then(|| (rsum / rcnt as u64) as u16);
                let (id, label) = match params.group_by {
                    VnStatsGroupBy::Producer => (
                        Some(idx.producers.ids[k as usize]),
                        idx.producers.names[k as usize].clone(),
                    ),
                    VnStatsGroupBy::Tag => (
                        Some(idx.tags.ids[k as usize]),
                        idx.tags.names[k as usize].clone(),
                    ),
                    VnStatsGroupBy::Staff => (
                        Some(idx.staff.ids[k as usize]),
                        idx.staff.names[k as usize].clone(),
                    ),
                    VnStatsGroupBy::Year => (None, k.to_string()),
                    VnStatsGroupBy::Olang => {
                        let s = idx.olang_str(k as u16);
                        (
                            None,
                            if s.is_empty() {
                                "unknown".to_string()
                            } else {
                                s.to_string()
                            },
                        )
                    }
                    VnStatsGroupBy::Length => (None, length_label(k as u8).to_string()),
                };
                VnStatsBucket {
                    id,
                    label,
                    count,
                    avg_rating,
                }
            })
            .collect();

        buckets.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| b.avg_rating.cmp(&a.avg_rating))
                .then_with(|| a.label.cmp(&b.label))
        });
        buckets.truncate(limit);

        Ok(VnStatsResult {
            total_matched,
            buckets,
        })
    }
}

fn check_cancelled(token: Option<&QueryCancelToken>) -> CoreResult<()> {
    if token.is_some_and(QueryCancelToken::is_cancelled) {
        return Err("Search query was cancelled".into());
    }
    Ok(())
}

/// 解析可选的枚举过滤参数：未提供返回 `Some(None)`，无法识别返回 `None`（调用方应返回空结果）。
fn parse_filter<T>(raw: Option<&str>, parse: impl FnOnce(&str) -> Option<T>) -> Option<Option<T>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => parse(s).map(Some),
        None => Some(None),
    }
}

fn ords_by_id<'a>(cols: &'a MetaCols, ids: &'a [u32]) -> impl Iterator<Item = usize> + 'a {
    ids.iter().filter_map(|&id| cols.ord_by_id(id))
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn non_zero_u16(v: u16) -> Option<u16> {
    (v > 0).then_some(v)
}

fn non_zero_u32(v: u32) -> Option<u32> {
    (v > 0).then_some(v)
}

fn staff_role_priority(role: &str) -> u8 {
    match role {
        "scenario" => 0,
        "chardesign" => 1,
        "art" => 2,
        "director" => 3,
        "music" => 4,
        "songs" => 5,
        _ => 10,
    }
}

fn char_role_priority(role: &str) -> u8 {
    match role {
        "main" => 0,
        "primary" => 1,
        "side" => 2,
        "appears" => 3,
        _ => 4,
    }
}

fn length_label(code: u8) -> &'static str {
    match code {
        1 => "very_short (<2h)",
        2 => "short (2-10h)",
        3 => "medium (10-30h)",
        4 => "long (30-50h)",
        5 => "very_long (>50h)",
        _ => "unknown",
    }
}

/// 解析当前生效的检索数据集目录。
pub(crate) fn resolve_data_dir(resource_dir: Option<&Path>) -> Option<PathBuf> {
    let (dir, _) = crate::data_files::resolve_database_path(
        crate::data_files::ManagedDatabase::VnSearch,
        None,
        resource_dir,
    )?;
    Some(dir)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::vn_search::index::test_builder::{CharSpec, MetaSpec, VnSpec, VnxBuilder};

    fn real_db() -> Option<VnDatabase> {
        let dir = resolve_data_dir(None)?;
        Some(VnDatabase::open(dir).expect("failed to open workspace vn_search dataset"))
    }

    fn fixture_bytes() -> Vec<u8> {
        VnxBuilder {
            vns: vec![
                VnSpec {
                    id: 1,
                    title: "!Kanojo",
                    extra_aliases: vec!["Kanojo Ex"],
                    rating: 850,
                    average: 840,
                    votecount: 2000,
                    score_x100: 78000,
                    length: 4,
                    devstatus: 0,
                    olang: "ja",
                    release_date: 20040130,
                    has_ero: true,
                    is_uncensored: false,
                },
                VnSpec {
                    id: 2,
                    title: "Popular Game",
                    extra_aliases: vec!["PG"],
                    rating: 700,
                    average: 710,
                    votecount: 500,
                    score_x100: 85000,
                    length: 2,
                    devstatus: 0,
                    olang: "en",
                    release_date: 20200510,
                    has_ero: false,
                    is_uncensored: false,
                },
            ],
            chars: vec![
                CharSpec {
                    id: 1,
                    name: "Kanojo",
                    latin: "",
                    extra_aliases: vec!["Heroine A"],
                    score: 5000,
                    sex: 1, // f
                    gender: 0,
                },
                CharSpec {
                    id: 2,
                    name: "Hero B",
                    latin: "Hero B",
                    extra_aliases: vec![],
                    score: 3000,
                    sex: 2, // m
                    gender: 0,
                },
            ],
            tags: vec![
                MetaSpec {
                    id: 100,
                    name: "Drama",
                    latin: "",
                    score: 2,
                    extra_aliases: vec![],
                },
                MetaSpec {
                    id: 7,
                    name: "Nakige",
                    latin: "",
                    score: 1,
                    extra_aliases: vec!["Utsuge"],
                },
            ],
            traits: vec![
                MetaSpec {
                    id: 20,
                    name: "Hair",
                    latin: "",
                    score: 1,
                    extra_aliases: vec![],
                },
                MetaSpec {
                    id: 11,
                    name: "White Hair",
                    latin: "",
                    score: 1,
                    extra_aliases: vec!["Silver Hair"],
                },
            ],
            staff: vec![MetaSpec {
                id: 5,
                name: "Writer San",
                latin: "Writer San",
                score: 1,
                extra_aliases: vec!["WS"],
            }],
            producers: vec![MetaSpec {
                id: 3,
                name: "Studio Alpha",
                latin: "",
                score: 1,
                extra_aliases: vec![],
            }],
            // Drama (100) -> Nakige (7); Hair (20) -> White Hair (11)
            tag_children: vec![(100, 7)],
            trait_children: vec![(20, 11)],
            vn_tags: vec![(7, 1, 1)],
            char_traits: vec![(11, 1)],
            vn_staff: vec![(5, 1, "scenario")],
            vn_producers: vec![(3, 1)],
            char_vns: vec![(1, 1, "main"), (2, 2, "main")],
            // (5, 2, 1): char 2 is not linked to VN 1 -> exercises the raw vn escape path
            char_vas: vec![(5, 1, 1), (5, 2, 1)],
        }
        .build()
    }

    fn fixture_db() -> VnDatabase {
        VnDatabase::from_index(VnIndex::from_bytes(&fixture_bytes()).unwrap())
    }

    fn search(db: &VnDatabase, query: &str, entity_type: EntityType) -> Vec<SearchEntityItem> {
        db.search_entities(&SearchEntitiesParams {
            query: query.into(),
            entity_type: Some(entity_type),
            limit: Some(5),
        })
        .unwrap()
    }

    #[test]
    fn fixture_entity_search_and_hints() {
        let db = fixture_db();
        let hits = search(&db, "!Kanojo", EntityType::Vn);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, 1);
        assert!(hits[0].hint.contains("2004"));
        assert!(hits[0].hint.contains("8.50"));

        assert_eq!(search(&db, "PG", EntityType::Vn)[0].id, 2);
        let trait_hit = &search(&db, "Silver Hair", EntityType::Trait)[0];
        assert_eq!(
            (trait_hit.id, trait_hit.primary_name.as_str()),
            (11, "White Hair")
        );
        let char_hit = &search(&db, "Heroine A", EntityType::Char)[0];
        assert_eq!(char_hit.id, 1);
        assert_eq!(char_hit.hint, "!Kanojo");

        let token = QueryCancelToken::new();
        token.cancel();
        let err = db
            .search_entities_cancellable(
                &SearchEntitiesParams {
                    query: "test".into(),
                    entity_type: None,
                    limit: None,
                },
                Some(&token),
            )
            .unwrap_err();
        assert!(err.into_message().contains("cancelled"));
    }

    #[test]
    fn fixture_structured_filters_dag_details_and_stats() {
        let db = fixture_db();

        // Parent tag DAG expansion: Drama (100) matches Nakige (7) -> VN 1
        let by_parent_tag = db
            .search_vns(&SearchVnsParams {
                include_tags: vec![100],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_parent_tag.total_matched, 1);
        assert_eq!(by_parent_tag.items[0].id, 1);
        assert_eq!(by_parent_tag.items[0].top_tags, vec!["Nakige"]);
        assert_eq!(by_parent_tag.items[0].producers, vec!["Studio Alpha"]);

        // Exclude tag with DAG expansion
        let excluded = db
            .search_vns(&SearchVnsParams {
                exclude_tags: vec![100],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(excluded.total_matched, 1);
        assert_eq!(excluded.items[0].id, 2);

        // Cross-entity filter: VN having a female main char with Hair (20 -> White Hair 11)
        let by_char_trait = db
            .search_vns(&SearchVnsParams {
                char_trait_ids: vec![20],
                char_sex: Some("f".into()),
                char_role: Some("main".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_char_trait.total_matched, 1);
        assert_eq!(by_char_trait.items[0].id, 1);

        // Staff + role filter & VA filter
        let by_staff = db
            .search_vns(&SearchVnsParams {
                staff_ids: vec![5],
                staff_role: Some("scenario".into()),
                va_ids: vec![5],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_staff.items[0].id, 1);

        // Wrong staff role -> 0 matches
        let wrong_role = db
            .search_vns(&SearchVnsParams {
                staff_ids: vec![5],
                staff_role: Some("music".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(wrong_role.total_matched, 0);

        // Sort by rating vs default score
        let by_score = db.search_vns(&SearchVnsParams::default()).unwrap();
        assert_eq!(by_score.items[0].id, 2);
        let by_rating = db
            .search_vns(&SearchVnsParams {
                sort_by: VnSortBy::Rating,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_rating.items[0].id, 1);

        // Char search with parent trait DAG expansion & min_vn_rating
        let chars = db
            .search_chars(&SearchCharsParams {
                include_traits: vec![20],
                sex: Some("f".into()),
                min_vn_rating: Some(800),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(chars.total_matched, 1);
        assert_eq!(chars.items[0].id, 1);
        assert_eq!(chars.items[0].traits, vec!["White Hair"]);

        let by_va = db
            .search_chars(&SearchCharsParams {
                va_ids: vec![5],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_va.total_matched, 2);
        let hero_b = by_va.items.iter().find(|c| c.id == 2).unwrap();
        assert_eq!(hero_b.vas[0].name, "Writer San");

        // Details
        let vn_det = db.get_vn_details(&[1]).unwrap();
        assert_eq!(vn_det.len(), 1);
        assert_eq!(vn_det[0].staff[0].roles, vec!["scenario"]);
        assert_eq!(vn_det[0].characters[0].vas, vec!["Writer San"]);

        let char_det = db.get_char_details(&[1]).unwrap();
        assert_eq!(char_det.len(), 1);
        assert_eq!(char_det[0].traits, vec!["White Hair"]);
        assert_eq!(char_det[0].vns[0].vas[0].name, "Writer San");

        // Stats
        let stats = db
            .vn_stats(&VnStatsParams {
                filter: SearchVnsParams::default(),
                group_by: VnStatsGroupBy::Producer,
                limit: Some(5),
            })
            .unwrap();
        assert_eq!(stats.total_matched, 2);
        assert_eq!(stats.buckets[0].label, "Studio Alpha");
        assert_eq!(stats.buckets[0].count, 1);
        assert_eq!(stats.buckets[0].avg_rating, Some(850));
    }

    #[test]
    fn rejects_corrupt_vnx_headers() {
        assert!(VnIndex::from_bytes(b"short").is_err());
        let mut bad_magic = vec![0u8; 24];
        bad_magic[0..4].copy_from_slice(b"PAR1");
        assert!(VnIndex::from_bytes(&bad_magic).is_err());

        // Drop the trailing NUL of the last string and patch the header sizes: must fail cleanly.
        let mut truncated = fixture_bytes();
        truncated.pop();
        let payload_len = (truncated.len() - 24) as u32;
        truncated[12..16].copy_from_slice(&payload_len.to_le_bytes());
        truncated[16..20].copy_from_slice(&payload_len.to_le_bytes());
        assert!(VnIndex::from_bytes(&truncated).is_err());

        // Trailing garbage after the string blob is rejected as well.
        let mut padded = fixture_bytes();
        padded.push(b'x');
        let payload_len = (padded.len() - 24) as u32;
        padded[12..16].copy_from_slice(&payload_len.to_le_bytes());
        padded[16..20].copy_from_slice(&payload_len.to_le_bytes());
        assert!(VnIndex::from_bytes(&padded).is_err());
    }

    #[test]
    fn real_dataset_search_and_benchmarks() {
        let Some(db) = real_db() else { return };

        let t0 = Instant::now();
        assert_eq!(
            search(&db, "White Hair", EntityType::Trait)[0].primary_name,
            "White Hair"
        );
        let t1 = Instant::now();
        assert_eq!(search(&db, "Fate stay night", EntityType::Vn)[0].id, 11);
        let t2 = Instant::now();
        assert!(
            search(&db, "釘宮", EntityType::Staff)[0]
                .primary_name
                .contains("釘宮")
        );
        let t3 = Instant::now();
        assert_eq!(
            search(&db, "Whte Hair", EntityType::Trait)[0].primary_name,
            "White Hair"
        );
        let t4 = Instant::now();
        assert_eq!(
            search(&db, "Whitr Hair", EntityType::Trait)[0].primary_name,
            "White Hair"
        );
        let t5 = Instant::now();

        let vn_res = db
            .search_vns(&SearchVnsParams {
                include_tags: vec![7],
                min_rating: Some(750),
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        let t6 = Instant::now();
        assert!(vn_res.total_matched > 0 && !vn_res.items.is_empty());

        let char_res = db
            .search_chars(&SearchCharsParams {
                include_traits: vec![11],
                sex: Some("f".into()),
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        let t7 = Instant::now();
        assert!(char_res.total_matched > 0 && !char_res.items.is_empty());

        let det = db.get_vn_details(&[11]).unwrap();
        let t8 = Instant::now();
        assert_eq!(det.len(), 1);
        assert!(!det[0].tags.is_empty());
        assert!(!det[0].characters.is_empty());

        eprintln!(
            "[VNX1 benchmark] entity_first(incl. build): {:?}, vn: {:?}, staff: {:?}, typo_drop: {:?}, typo_sub: {:?}, search_vns: {:?} ({} hits), search_chars: {:?} ({} hits), vn_detail: {:?}",
            t1 - t0,
            t2 - t1,
            t3 - t2,
            t4 - t3,
            t5 - t4,
            t6 - t5,
            vn_res.total_matched,
            t7 - t6,
            char_res.total_matched,
            t8 - t7,
        );
    }
}
