//! 纯 Rust `VNX1` 紧凑二进制索引格式读取器、Delta+ULEB128 倒排表、DAG 展开与位图集合运算。
//!
//! 负载布局与 VNBox-ETL `vnidx_export._serialize_vnidx` 逐段一一对应；所有下标在加载时一次性校验，
//! 运行时查询无需再做越界判断。

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use super::dataset::SCHEMA_VERSION;
use crate::error::{CoreError, CoreResult};

pub(crate) const VNX_MAGIC: &[u8; 4] = b"VNX1";
const HEADER_LEN: usize = 24;
const COMPRESSION_NONE: u8 = 0;
const COMPRESSION_ZSTD: u8 = 1;
/// 解压后负载上限（防止异常/损坏文件触发 OOM）。
const MAX_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
/// 标签/特征下标以 `u16` 存储。
const MAX_TAG_TRAIT_COUNT: usize = 1 << 16;

// ---------------------------------------------------------------------------
// 扁平 CSR 列表与 Delta+Varint 倒排表
// ---------------------------------------------------------------------------

/// 扁平化 CSR 列表（别名、DAG 子节点、正排/反向查询表等），避免每个 key 分配独立 `Vec`。
pub(crate) struct SliceCsr<T> {
    offsets: Vec<u32>,
    items: Vec<T>,
}

impl<T> SliceCsr<T> {
    fn new() -> Self {
        Self {
            offsets: vec![0],
            items: Vec::new(),
        }
    }

    /// 结束当前 key 的条目追加。
    fn close_key(&mut self) {
        self.offsets.push(self.items.len() as u32);
    }

    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    pub fn get(&self, idx: usize) -> &[T] {
        let start = self.offsets[idx] as usize;
        let end = self.offsets[idx + 1] as usize;
        &self.items[start..end]
    }
}

/// 两遍计数排序构建 CSR：`emit` 需两次以相同顺序产出 `(key, item)`，同一 key 下保持产出顺序。
fn build_csr<T: Copy + Default>(
    n_keys: usize,
    emit: impl Fn(&mut dyn FnMut(usize, T)),
) -> SliceCsr<T> {
    let mut counts = vec![0u32; n_keys];
    emit(&mut |key, _| counts[key] += 1);
    let mut offsets = Vec::with_capacity(n_keys + 1);
    let mut acc = 0u32;
    offsets.push(0);
    for c in counts {
        acc += c;
        offsets.push(acc);
    }
    let mut cursor = offsets[..n_keys].to_vec();
    let mut items = vec![T::default(); acc as usize];
    emit(&mut |key, item| {
        items[cursor[key] as usize] = item;
        cursor[key] += 1;
    });
    SliceCsr { offsets, items }
}

/// Delta+ULEB128 编码的倒排表（内存中保持压缩字节，按需流式解码），可选附带每条 1 字节属性（`role_id`）。
pub(crate) struct DeltaPostings {
    /// 每个 key 的条目前缀和（同时是 `attrs` 下标）。
    item_offsets: Vec<u32>,
    byte_offsets: Vec<u32>,
    data: Vec<u8>,
    attrs: Vec<u8>,
}

impl DeltaPostings {
    pub fn len(&self) -> usize {
        self.item_offsets.len() - 1
    }

    pub fn for_each(&self, key: usize, mut f: impl FnMut(u32)) {
        self.for_each_attr(key, |ord, _| f(ord));
    }

    pub fn for_each_attr(&self, key: usize, mut f: impl FnMut(u32, u8)) {
        let data = &self.data[self.byte_offsets[key] as usize..self.byte_offsets[key + 1] as usize];
        let mut pos = 0;
        let mut acc = 0u32;
        for i in self.item_offsets[key] as usize..self.item_offsets[key + 1] as usize {
            acc += read_varint_fast(data, &mut pos);
            f(acc, self.attrs.get(i).copied().unwrap_or(0));
        }
    }
}

/// 读取已在加载阶段校验过的 varint。
#[inline]
fn read_varint_fast(slice: &[u8], pos: &mut usize) -> u32 {
    let mut val = 0u32;
    let mut shift = 0u32;
    while let Some(&b) = slice.get(*pos) {
        *pos += 1;
        val |= ((b & 0x7F) as u32) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    val
}

// ---------------------------------------------------------------------------
// 高速紧凑位图（VN 仅 ~8.4 KB，Char 仅 ~21 KB，全放 L1/L2 Cache）
// ---------------------------------------------------------------------------

pub(crate) struct BitSet {
    len: usize,
    words: Vec<u64>,
}

impl BitSet {
    pub fn empty(len: usize) -> Self {
        Self {
            len,
            words: vec![0; len.div_ceil(64)],
        }
    }

    pub fn full(len: usize) -> Self {
        let mut words = vec![!0u64; len.div_ceil(64)];
        let rem = len % 64;
        if rem != 0
            && let Some(last) = words.last_mut()
        {
            *last = (1u64 << rem) - 1;
        }
        Self { len, words }
    }

    #[inline]
    pub fn set(&mut self, idx: usize) {
        if idx < self.len {
            self.words[idx >> 6] |= 1u64 << (idx & 63);
        }
    }

    pub fn and_with(&mut self, other: &BitSet) {
        for (a, &b) in self.words.iter_mut().zip(&other.words) {
            *a &= b;
        }
    }

    pub fn and_not_with(&mut self, other: &BitSet) {
        for (a, &b) in self.words.iter_mut().zip(&other.words) {
            *a &= !b;
        }
    }

    pub fn count_ones(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    pub fn iter_ones(&self) -> impl Iterator<Item = u32> + '_ {
        self.words
            .iter()
            .enumerate()
            .flat_map(|(wi, &word)| BitWordIter {
                base: (wi as u32) << 6,
                word,
            })
    }
}

struct BitWordIter {
    base: u32,
    word: u64,
}

impl Iterator for BitWordIter {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<u32> {
        if self.word == 0 {
            return None;
        }
        let tz = self.word.trailing_zeros();
        self.word &= self.word - 1;
        Some(self.base + tz)
    }
}

// ---------------------------------------------------------------------------
// 实体列存与主索引结构
// ---------------------------------------------------------------------------

pub(crate) struct VnCols {
    pub ids: Vec<u32>,
    pub ratings: Vec<u16>,
    pub averages: Vec<u16>,
    pub votecounts: Vec<u32>,
    pub scores_x100: Vec<u32>,
    pub release_dates: Vec<u32>,
    /// bits 0..3: length, bits 3..5: devstatus, bit 5: has_ero, bit 6: is_uncensored
    pub packed_meta: Vec<u8>,
    pub olang_ids: Vec<u16>,
    pub titles: Vec<String>,
    pub extra_aliases: SliceCsr<String>,
}

impl VnCols {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[inline]
    pub fn length(&self, ord: usize) -> u8 {
        self.packed_meta[ord] & 0x07
    }

    #[inline]
    pub fn devstatus(&self, ord: usize) -> u8 {
        (self.packed_meta[ord] >> 3) & 0x03
    }

    #[inline]
    pub fn has_ero(&self, ord: usize) -> bool {
        (self.packed_meta[ord] & (1 << 5)) != 0
    }

    #[inline]
    pub fn is_uncensored(&self, ord: usize) -> bool {
        (self.packed_meta[ord] & (1 << 6)) != 0
    }

    #[inline]
    pub fn score(&self, ord: usize) -> f64 {
        self.scores_x100[ord] as f64 / 100.0
    }

    #[inline]
    pub fn year(&self, ord: usize) -> Option<u32> {
        let d = self.release_dates[ord];
        (d >= 10_000_000).then_some(d / 10_000)
    }
}

pub(crate) struct CharCols {
    pub ids: Vec<u32>,
    pub scores: Vec<u32>,
    /// low 4 bits: sex (0="", 1="f", 2="m", 3="b", 4="n"); high 4 bits: gender (0="", 1="f", 2="m", 3="o", 4="a")
    pub sex_gender: Vec<u8>,
    pub names: Vec<String>,
    pub latins: Vec<String>,
    pub extra_aliases: SliceCsr<String>,
}

impl CharCols {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[inline]
    pub fn sex_code(&self, ord: usize) -> u8 {
        self.sex_gender[ord] & 0x0F
    }

    #[inline]
    pub fn gender_code(&self, ord: usize) -> u8 {
        self.sex_gender[ord] >> 4
    }
}

pub(crate) fn sex_code_to_str(code: u8) -> &'static str {
    match code {
        1 => "f",
        2 => "m",
        3 => "b",
        4 => "n",
        _ => "",
    }
}

pub(crate) fn parse_sex_code(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "f" | "female" => Some(1),
        "m" | "male" => Some(2),
        "b" | "both" => Some(3),
        "n" | "none" => Some(4),
        _ => None,
    }
}

pub(crate) fn gender_code_to_str(code: u8) -> &'static str {
    match code {
        1 => "f",
        2 => "m",
        3 => "o",
        4 => "a",
        _ => "",
    }
}

pub(crate) fn parse_gender_code(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "f" | "female" => Some(1),
        "m" | "male" => Some(2),
        "o" | "other" | "nonbinary" => Some(3),
        "a" | "ambiguous" => Some(4),
        _ => None,
    }
}

/// tag / trait / staff / producer 列存（tag 与 trait 无拉丁名，`latins` 为空）。
pub(crate) struct MetaCols {
    /// 升序排列的 VNDB 整数 ID，支持 O(log N) 二分查找。
    pub ids: Vec<u32>,
    pub scores: Vec<u32>,
    pub names: Vec<String>,
    pub latins: Vec<String>,
    pub extra_aliases: SliceCsr<String>,
}

impl MetaCols {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn ord_by_id(&self, id: u32) -> Option<usize> {
        self.ids.binary_search(&id).ok()
    }
}

/// 懒构建的反向查询表（仅在调用详情/摘要展示时首次构建，不占磁盘体积）。
pub(crate) struct ReverseIndexes {
    /// `vn_ord -> [producer_ord]`
    pub vn_producers: SliceCsr<u32>,
    /// `vn_ord -> [(staff_ord, role_id)]`
    pub vn_staff: SliceCsr<(u32, u8)>,
    /// `char_ord -> [trait_ord]`
    pub char_traits: SliceCsr<u16>,
    /// `char_ord -> [(va_ord, vn_ord)]`
    pub char_vas: SliceCsr<(u32, u32)>,
}

pub(crate) struct VnIndex {
    pub olangs: Vec<String>,
    pub staff_roles: Vec<String>,
    pub char_roles: Vec<String>,

    pub vns: VnCols,
    pub chars: CharCols,
    pub tags: MetaCols,
    pub traits: MetaCols,
    pub staff: MetaCols,
    pub producers: MetaCols,

    /// `(vndb_id, dense_ord)` 按 `vndb_id` 升序排列，O(log N) 映射外部 ID 到稠密下标。
    vn_id_sorted: Vec<(u32, u32)>,
    char_id_sorted: Vec<(u32, u32)>,

    pub tag_children: SliceCsr<u32>,
    pub trait_children: SliceCsr<u32>,

    /// `vn_ord -> [tag_ord]`（按 rank 升序，仅直接标签）
    pub vn_tags: SliceCsr<u16>,
    /// `tag_ord -> [vn_ord]`（升序）
    pub tag_vns: SliceCsr<u32>,
    pub trait_chars: DeltaPostings,
    pub staff_vns: DeltaPostings,
    pub producer_vns: DeltaPostings,
    pub vn_chars: DeltaPostings,
    /// `char_ord -> [(vn_ord, role_id)]`（按 vn_ord 升序即作品热度降序）
    pub char_vns: SliceCsr<(u32, u8)>,
    /// `staff_ord -> [(char_ord, vn_ord)]`（声优出演）
    pub va_chars: SliceCsr<(u32, u32)>,

    reverse: OnceLock<ReverseIndexes>,
}

impl VnIndex {
    pub fn load(path: &Path) -> CoreResult<Self> {
        let raw = std::fs::read(path).map_err(|e| {
            CoreError::from(format!("读取检索索引文件失败（{}）：{e}", path.display()))
        })?;
        Self::from_bytes(&raw)
    }

    pub fn from_bytes(raw: &[u8]) -> CoreResult<Self> {
        let decompressed = decode_payload(raw)?;
        let mut r = BinReader::new(&decompressed);

        let [
            n_vns,
            n_chars,
            n_tags,
            n_traits,
            n_staff,
            n_producers,
            n_olangs,
            n_staff_roles,
            n_char_roles,
        ] = r.read_usizes::<9>()?;
        if n_tags > MAX_TAG_TRAIT_COUNT || n_traits > MAX_TAG_TRAIT_COUNT {
            return Err("检索索引标签/特征数量超出上限".into());
        }

        // VNs
        let vn_scores_x100 = r.read_desc_delta(n_vns)?;
        let vn_ids = r.read_tie_delta_ids(&vn_scores_x100)?;
        let vn_ratings = r.read_ints(n_vns)?;
        let vn_averages = r.read_ints(n_vns)?;
        let vn_votecounts = r.read_ints(n_vns)?;
        let vn_release_dates = r.read_ints(n_vns)?;
        let vn_packed_meta = r.read_slice(n_vns)?.to_vec();
        let vn_olangs = r.read_ints(n_vns)?;
        let vn_alias_counts: Vec<u32> = r.read_ints(n_vns)?;

        // Chars
        let char_scores = r.read_desc_delta(n_chars)?;
        let char_ids = r.read_tie_delta_ids(&char_scores)?;
        let char_sex_gender = r.read_slice(n_chars)?.to_vec();
        let char_alias_counts: Vec<u32> = r.read_ints(n_chars)?;

        // tag / trait / staff / producer: (ids, scores, alias_counts)
        let tag_nums = r.read_meta_nums(n_tags)?;
        let trait_nums = r.read_meta_nums(n_traits)?;
        let staff_nums = r.read_meta_nums(n_staff)?;
        let producer_nums = r.read_meta_nums(n_producers)?;

        let tag_children = r.read_dag(n_tags)?;
        let trait_children = r.read_dag(n_traits)?;

        // Relations
        let vn_tags = r.read_u16_lists(n_vns, n_tags)?;
        let trait_chars = r.read_postings(n_traits, n_chars, false)?;
        let staff_vns = r.read_postings(n_staff, n_vns, true)?;
        let producer_vns = r.read_postings(n_producers, n_vns, false)?;
        let vn_chars = r.read_postings(n_vns, n_chars, true)?;
        let char_vns = build_csr(n_chars, |push| {
            for vo in 0..n_vns {
                vn_chars.for_each_attr(vo, |co, role| push(co as usize, (vo as u32, role)));
            }
        });
        let va_chars = r.read_va(n_staff, n_chars, n_vns, &char_vns)?;
        let tag_vns = build_csr(n_tags, |push| {
            for vo in 0..n_vns {
                for &to in vn_tags.get(vo) {
                    push(to as usize, vo as u32);
                }
            }
        });

        // Strings (NUL-terminated, grouped per entity)
        let olangs = r.read_cstrs(n_olangs)?;
        let staff_roles = r.read_cstrs(n_staff_roles)?;
        let char_roles = r.read_cstrs(n_char_roles)?;
        let ([vn_titles], vn_extra_aliases) = r.read_entity_strings(&vn_alias_counts)?;
        let ([char_names, char_latins], char_extra_aliases) =
            r.read_entity_strings(&char_alias_counts)?;
        let tags = r.read_meta_strings(tag_nums, false)?;
        let traits = r.read_meta_strings(trait_nums, false)?;
        let staff = r.read_meta_strings(staff_nums, true)?;
        let producers = r.read_meta_strings(producer_nums, true)?;

        if !r.is_eof() {
            return Err(
                format!("检索索引存在未消费尾部字节（剩余 {} 字节）", r.remaining()).into(),
            );
        }

        Ok(Self {
            olangs,
            staff_roles,
            char_roles,
            vn_id_sorted: sorted_id_map(&vn_ids),
            char_id_sorted: sorted_id_map(&char_ids),
            vns: VnCols {
                ids: vn_ids,
                ratings: vn_ratings,
                averages: vn_averages,
                votecounts: vn_votecounts,
                scores_x100: vn_scores_x100,
                release_dates: vn_release_dates,
                packed_meta: vn_packed_meta,
                olang_ids: vn_olangs,
                titles: vn_titles,
                extra_aliases: vn_extra_aliases,
            },
            chars: CharCols {
                ids: char_ids,
                scores: char_scores,
                sex_gender: char_sex_gender,
                names: char_names,
                latins: char_latins,
                extra_aliases: char_extra_aliases,
            },
            tags,
            traits,
            staff,
            producers,
            tag_children,
            trait_children,
            vn_tags,
            tag_vns,
            trait_chars,
            staff_vns,
            producer_vns,
            vn_chars,
            char_vns,
            va_chars,
            reverse: OnceLock::new(),
        })
    }

    pub fn vn_ord_by_id(&self, id: u32) -> Option<usize> {
        lookup_id(&self.vn_id_sorted, id)
    }

    pub fn char_ord_by_id(&self, id: u32) -> Option<usize> {
        lookup_id(&self.char_id_sorted, id)
    }

    pub fn olang_str(&self, olang_id: u16) -> &str {
        dict_str(&self.olangs, olang_id as usize)
    }

    pub fn staff_role_str(&self, role_id: u8) -> &str {
        dict_str(&self.staff_roles, role_id as usize)
    }

    pub fn char_role_str(&self, role_id: u8) -> &str {
        dict_str(&self.char_roles, role_id as usize)
    }

    pub fn find_olang_id(&self, code: &str) -> Option<u16> {
        dict_find(&self.olangs, code).map(|i| i as u16)
    }

    pub fn find_staff_role_id(&self, role: &str) -> Option<u8> {
        dict_find(&self.staff_roles, role).map(|i| i as u8)
    }

    pub fn find_char_role_id(&self, role: &str) -> Option<u8> {
        dict_find(&self.char_roles, role).map(|i| i as u8)
    }

    /// 给定标签（自动包含全部后代子标签）命中作品的并集位图。
    pub fn tag_vn_bitset(&self, tag_ords: impl IntoIterator<Item = usize>) -> BitSet {
        let mut set = BitSet::empty(self.vns.len());
        for to in expand_dag(&self.tag_children, tag_ords) {
            for &vo in self.tag_vns.get(to) {
                set.set(vo as usize);
            }
        }
        set
    }

    /// 给定特征（自动包含全部后代子特征）命中角色的并集位图。
    pub fn trait_char_bitset(&self, trait_ords: impl IntoIterator<Item = usize>) -> BitSet {
        let mut set = BitSet::empty(self.chars.len());
        for to in expand_dag(&self.trait_children, trait_ords) {
            self.trait_chars.for_each(to, |co| set.set(co as usize));
        }
        set
    }

    /// 懒构建并缓存反向查询表。
    pub fn reverse(&self) -> &ReverseIndexes {
        self.reverse.get_or_init(|| self.build_reverse_indexes())
    }

    fn build_reverse_indexes(&self) -> ReverseIndexes {
        let n_vns = self.vns.len();
        let n_chars = self.chars.len();
        ReverseIndexes {
            vn_producers: build_csr(n_vns, |push| {
                for po in 0..self.producer_vns.len() {
                    self.producer_vns
                        .for_each(po, |vo| push(vo as usize, po as u32));
                }
            }),
            vn_staff: build_csr(n_vns, |push| {
                for so in 0..self.staff_vns.len() {
                    self.staff_vns
                        .for_each_attr(so, |vo, role| push(vo as usize, (so as u32, role)));
                }
            }),
            char_traits: build_csr(n_chars, |push| {
                for to in 0..self.trait_chars.len() {
                    self.trait_chars
                        .for_each(to, |co| push(co as usize, to as u16));
                }
            }),
            char_vas: build_csr(n_chars, |push| {
                for so in 0..self.va_chars.len() {
                    for &(co, vo) in self.va_chars.get(so) {
                        push(co as usize, (so as u32, vo));
                    }
                }
            }),
        }
    }

    /// 动态生成 VN 提示信息（年份 | 评分 | 投票数，不占磁盘空间）。
    pub fn vn_hint(&self, ord: usize) -> String {
        let mut parts = Vec::with_capacity(3);
        if let Some(year) = self.vns.year(ord) {
            parts.push(year.to_string());
        }
        let rating = self.vns.ratings[ord];
        if rating > 0 {
            parts.push(format!("rating {:.2}", rating as f64 / 100.0));
        }
        let votes = self.vns.votecounts[ord];
        if votes > 0 {
            parts.push(format!("{votes} votes"));
        }
        parts.join(" | ")
    }

    /// 动态生成角色提示信息（取热度最高的前 2 部出场作品标题）。
    pub fn char_hint(&self, ord: usize) -> String {
        let mut titles: Vec<&str> = Vec::with_capacity(2);
        let mut prev_vo = None;
        for &(vo, _) in self.char_vns.get(ord) {
            if prev_vo.replace(vo) == Some(vo) {
                continue;
            }
            titles.push(&self.vns.titles[vo as usize]);
            if titles.len() == 2 {
                break;
            }
        }
        titles.join(", ")
    }
}

fn decode_payload(raw: &[u8]) -> CoreResult<Vec<u8>> {
    if raw.len() < HEADER_LEN {
        return Err("检索索引文件头不完整".into());
    }
    if &raw[0..4] != VNX_MAGIC {
        return Err("检索索引文件格式魔数无效（非 VNX1）".into());
    }
    let header_u32 = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
    let schema_version = header_u32(4);
    if schema_version != SCHEMA_VERSION {
        return Err(format!("检索索引 schema 版本无效：{schema_version}").into());
    }
    let compression = raw[8];
    let uncompressed_size = header_u32(12) as usize;
    let compressed_size = header_u32(16) as usize;
    if uncompressed_size > MAX_UNCOMPRESSED_BYTES {
        return Err("检索索引解压大小超出安全上限".into());
    }
    if raw.len() != HEADER_LEN + compressed_size {
        return Err(format!(
            "检索索引长度不匹配（文件 {} 字节，头声明 {} 字节）",
            raw.len(),
            HEADER_LEN + compressed_size
        )
        .into());
    }

    let payload = &raw[HEADER_LEN..];
    let out = match compression {
        COMPRESSION_NONE => payload.to_vec(),
        COMPRESSION_ZSTD => {
            let mut decoder = ruzstd::StreamingDecoder::new(payload)
                .map_err(|e| CoreError::from(format!("初始化 Zstd 解码器失败：{e}")))?;
            let mut out = Vec::with_capacity(uncompressed_size);
            decoder
                .by_ref()
                .take((MAX_UNCOMPRESSED_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| CoreError::from(format!("解压检索索引失败：{e}")))?;
            out
        }
        other => return Err(format!("不支持的索引压缩方式：{other}").into()),
    };
    if out.len() != uncompressed_size {
        return Err(format!(
            "解压后索引长度不匹配（实际 {}，预期 {uncompressed_size}）",
            out.len()
        )
        .into());
    }
    Ok(out)
}

fn sorted_id_map(ids: &[u32]) -> Vec<(u32, u32)> {
    let mut map: Vec<(u32, u32)> = ids
        .iter()
        .enumerate()
        .map(|(ord, &id)| (id, ord as u32))
        .collect();
    map.sort_unstable_by_key(|&(id, _)| id);
    map
}

fn lookup_id(map: &[(u32, u32)], id: u32) -> Option<usize> {
    map.binary_search_by_key(&id, |&(k, _)| k)
        .ok()
        .map(|i| map[i].1 as usize)
}

fn dict_str(dict: &[String], idx: usize) -> &str {
    dict.get(idx).map(String::as_str).unwrap_or("")
}

fn dict_find(dict: &[String], value: &str) -> Option<usize> {
    let target = value.trim();
    dict.iter().position(|s| s.eq_ignore_ascii_case(target))
}

/// 展开多个根节点及其全部后代的稠密下标（共享 visited 防环 BFS）。
fn expand_dag(children: &SliceCsr<u32>, roots: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let n = children.len();
    let mut visited = vec![false; n];
    let mut queue = VecDeque::new();
    for root in roots {
        if root < n && !visited[root] {
            visited[root] = true;
            queue.push_back(root);
        }
    }
    let mut result = Vec::new();
    while let Some(curr) = queue.pop_front() {
        result.push(curr);
        for &child in children.get(curr) {
            let c = child as usize;
            if !visited[c] {
                visited[c] = true;
                queue.push_back(c);
            }
        }
    }
    result
}

/// 第 `n` 个（从 0 开始）不重复的作品下标（`list` 按 vn_ord 升序）。
fn nth_distinct_vn(list: &[(u32, u8)], n: u32) -> Option<u32> {
    let mut prev = None;
    let mut idx = 0;
    for &(vo, _) in list {
        if prev.replace(vo) != Some(vo) {
            if idx == n {
                return Some(vo);
            }
            idx += 1;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 二进制流读取辅助（所有读取都做截断/溢出/越界校验）
// ---------------------------------------------------------------------------

struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

type MetaNums = (Vec<u32>, Vec<u32>, Vec<u32>);

impl<'a> BinReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos == self.buf.len()
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn read_varint_u64(&mut self) -> CoreResult<u64> {
        let mut val = 0u64;
        let mut shift = 0u32;
        loop {
            let &b = self
                .buf
                .get(self.pos)
                .ok_or_else(|| CoreError::from("检索索引意外截断（varint）"))?;
            self.pos += 1;
            if shift >= 64 {
                return Err("检索索引 varint 溢出".into());
            }
            val |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(val);
            }
            shift += 7;
        }
    }

    fn read_int<T: TryFrom<u64>>(&mut self) -> CoreResult<T> {
        T::try_from(self.read_varint_u64()?).map_err(|_| CoreError::from("检索索引整数超出范围"))
    }

    fn read_u32(&mut self) -> CoreResult<u32> {
        self.read_int()
    }

    fn read_ints<T: TryFrom<u64>>(&mut self, count: usize) -> CoreResult<Vec<T>> {
        let mut out = Vec::with_capacity(count.min(self.remaining()));
        for _ in 0..count {
            out.push(self.read_int()?);
        }
        Ok(out)
    }

    fn read_usizes<const N: usize>(&mut self) -> CoreResult<[usize; N]> {
        let mut out = [0usize; N];
        for v in &mut out {
            *v = self.read_int()?;
        }
        Ok(out)
    }

    fn read_slice(&mut self, len: usize) -> CoreResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| CoreError::from("检索索引意外截断（bytes）"))?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// 读取下一个递增差分下标并校验 `< n`。
    fn read_ord_delta(&mut self, prev: u32, n: usize) -> CoreResult<u32> {
        prev.checked_add(self.read_u32()?)
            .filter(|&v| (v as usize) < n)
            .ok_or_else(|| CoreError::from("检索索引下标越界"))
    }

    fn read_desc_delta(&mut self, count: usize) -> CoreResult<Vec<u32>> {
        let mut out: Vec<u32> = Vec::with_capacity(count.min(self.remaining()));
        for i in 0..count {
            let delta = self.read_u32()?;
            out.push(if i == 0 {
                delta
            } else {
                out[i - 1]
                    .checked_sub(delta)
                    .ok_or_else(|| CoreError::from("检索索引递减差分下溢"))?
            });
        }
        Ok(out)
    }

    /// 按 (score DESC, id ASC) 排列的 ID：同分区间内差分，否则为绝对值。
    fn read_tie_delta_ids(&mut self, scores: &[u32]) -> CoreResult<Vec<u32>> {
        let mut out: Vec<u32> = Vec::with_capacity(scores.len());
        for i in 0..scores.len() {
            let v = self.read_u32()?;
            out.push(if i > 0 && scores[i] == scores[i - 1] {
                out[i - 1]
                    .checked_add(v)
                    .ok_or_else(|| CoreError::from("检索索引 ID 差分溢出"))?
            } else {
                v
            });
        }
        Ok(out)
    }

    fn read_meta_nums(&mut self, count: usize) -> CoreResult<MetaNums> {
        let mut ids = Vec::with_capacity(count.min(self.remaining()));
        let mut acc = 0u32;
        for _ in 0..count {
            acc = acc
                .checked_add(self.read_u32()?)
                .ok_or_else(|| CoreError::from("检索索引递增差分溢出"))?;
            ids.push(acc);
        }
        Ok((ids, self.read_ints(count)?, self.read_ints(count)?))
    }

    fn read_dag(&mut self, count: usize) -> CoreResult<SliceCsr<u32>> {
        let mut csr = SliceCsr::new();
        for _ in 0..count {
            let n = self.read_u32()?;
            let mut acc = 0;
            for _ in 0..n {
                acc = self.read_ord_delta(acc, count)?;
                csr.items.push(acc);
            }
            csr.close_key();
        }
        Ok(csr)
    }

    /// counts 流 + 非差分 `u16` 下标流（如按 rank 排序的作品标签）。
    fn read_u16_lists(&mut self, keys: usize, n_targets: usize) -> CoreResult<SliceCsr<u16>> {
        let counts: Vec<u32> = self.read_ints(keys)?;
        let mut csr = SliceCsr::new();
        for c in counts {
            for _ in 0..c {
                csr.items.push(self.read_ord_delta(0, n_targets)? as u16);
            }
            csr.close_key();
        }
        Ok(csr)
    }

    /// 拆分流倒排表：counts 流 + 递增差分下标流 + （可选）1 字节属性流。
    fn read_postings(
        &mut self,
        keys: usize,
        n_targets: usize,
        with_attrs: bool,
    ) -> CoreResult<DeltaPostings> {
        let counts: Vec<u32> = self.read_ints(keys)?;
        let start = self.pos;
        let mut item_offsets = Vec::with_capacity(keys + 1);
        let mut byte_offsets = Vec::with_capacity(keys + 1);
        item_offsets.push(0);
        byte_offsets.push(0);
        let mut total = 0u32;
        for c in counts {
            let mut acc = 0;
            for _ in 0..c {
                acc = self.read_ord_delta(acc, n_targets)?;
            }
            // 每个条目至少占 1 字节，总数受负载大小约束，不会溢出。
            total += c;
            item_offsets.push(total);
            byte_offsets.push((self.pos - start) as u32);
        }
        let data = self.buf[start..self.pos].to_vec();
        let attrs = if with_attrs {
            self.read_slice(total as usize)?.to_vec()
        } else {
            Vec::new()
        };
        Ok(DeltaPostings {
            item_offsets,
            byte_offsets,
            data,
            attrs,
        })
    }

    /// 声优出演：counts 流 + 递增差分 char 下标流 + vn 引用流
    /// （`k + 1` 为该角色第 k 个不重复出场作品，`0` 为转义后跟原始 vn 下标）。
    fn read_va(
        &mut self,
        keys: usize,
        n_chars: usize,
        n_vns: usize,
        char_vns: &SliceCsr<(u32, u8)>,
    ) -> CoreResult<SliceCsr<(u32, u32)>> {
        let counts: Vec<u32> = self.read_ints(keys)?;
        let mut csr = SliceCsr::new();
        for c in counts {
            let mut acc = 0;
            for _ in 0..c {
                acc = self.read_ord_delta(acc, n_chars)?;
                csr.items.push((acc, 0));
            }
            csr.close_key();
        }
        for item in &mut csr.items {
            item.1 = match self.read_u32()? {
                0 => self.read_ord_delta(0, n_vns)?,
                k => nth_distinct_vn(char_vns.get(item.0 as usize), k - 1)
                    .ok_or_else(|| CoreError::from("检索索引声优作品引用越界"))?,
            };
        }
        Ok(csr)
    }

    fn read_cstr(&mut self) -> CoreResult<String> {
        let rest = &self.buf[self.pos..];
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| CoreError::from("检索索引意外截断（string）"))?;
        let s = std::str::from_utf8(&rest[..len])
            .map_err(|e| CoreError::from(format!("检索索引 UTF-8 损坏：{e}")))?
            .to_owned();
        self.pos += len + 1;
        Ok(s)
    }

    fn read_cstrs(&mut self, count: usize) -> CoreResult<Vec<String>> {
        let mut out = Vec::with_capacity(count.min(self.remaining()));
        for _ in 0..count {
            out.push(self.read_cstr()?);
        }
        Ok(out)
    }

    /// 按实体分组读取字符串：每个实体依次为 `N` 个定长字段与 `alias_counts[i]` 个别名。
    fn read_entity_strings<const N: usize>(
        &mut self,
        alias_counts: &[u32],
    ) -> CoreResult<([Vec<String>; N], SliceCsr<String>)> {
        let mut fields: [Vec<String>; N] =
            std::array::from_fn(|_| Vec::with_capacity(alias_counts.len()));
        let mut aliases = SliceCsr::new();
        for &c in alias_counts {
            for field in &mut fields {
                field.push(self.read_cstr()?);
            }
            for _ in 0..c {
                aliases.items.push(self.read_cstr()?);
            }
            aliases.close_key();
        }
        Ok((fields, aliases))
    }

    fn read_meta_strings(
        &mut self,
        (ids, scores, alias_counts): MetaNums,
        has_latin: bool,
    ) -> CoreResult<MetaCols> {
        let (names, latins, extra_aliases) = if has_latin {
            let ([names, latins], aliases) = self.read_entity_strings(&alias_counts)?;
            (names, latins, aliases)
        } else {
            let ([names], aliases) = self.read_entity_strings(&alias_counts)?;
            (names, Vec::new(), aliases)
        };
        Ok(MetaCols {
            ids,
            scores,
            names,
            latins,
            extra_aliases,
        })
    }
}

// ---------------------------------------------------------------------------
// 测试用纯 Rust VNX1 构造器（与 VNBox-ETL `_serialize_vnidx` 一一对应）
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_builder {
    use std::collections::{BTreeSet, HashMap};

    use super::*;

    pub struct VnSpec {
        pub id: u32,
        pub title: &'static str,
        pub extra_aliases: Vec<&'static str>,
        pub rating: u16,
        pub average: u16,
        pub votecount: u32,
        pub score_x100: u32,
        pub length: u8,
        pub devstatus: u8,
        pub olang: &'static str,
        pub release_date: u32,
        pub has_ero: bool,
        pub is_uncensored: bool,
    }

    pub struct CharSpec {
        pub id: u32,
        pub name: &'static str,
        pub latin: &'static str,
        pub extra_aliases: Vec<&'static str>,
        pub score: u32,
        pub sex: u8,
        pub gender: u8,
    }

    pub struct MetaSpec {
        pub id: u32,
        pub name: &'static str,
        pub latin: &'static str,
        pub score: u32,
        pub extra_aliases: Vec<&'static str>,
    }

    #[derive(Default)]
    pub struct VnxBuilder {
        pub vns: Vec<VnSpec>,
        pub chars: Vec<CharSpec>,
        pub tags: Vec<MetaSpec>,
        pub traits: Vec<MetaSpec>,
        pub staff: Vec<MetaSpec>,
        pub producers: Vec<MetaSpec>,
        pub tag_children: Vec<(u32, u32)>,
        pub trait_children: Vec<(u32, u32)>,
        pub vn_tags: Vec<(u32, u32, u8)>, // (tag_id, vn_id, rank)
        pub char_traits: Vec<(u32, u32)>, // (trait_id, char_id)
        pub vn_staff: Vec<(u32, u32, &'static str)>, // (staff_id, vn_id, role)
        pub vn_producers: Vec<(u32, u32)>, // (producer_id, vn_id)
        pub char_vns: Vec<(u32, u32, &'static str)>, // (vn_id, char_id, role)
        pub char_vas: Vec<(u32, u32, u32)>, // (va_id, char_id, vn_id)
    }

    fn varint(buf: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            buf.push(((v as u8) & 0x7F) | 0x80);
            v >>= 7;
        }
        buf.push(v as u8);
    }

    fn varints<T: Into<u64>>(buf: &mut Vec<u8>, vals: impl IntoIterator<Item = T>) {
        for v in vals {
            varint(buf, v.into());
        }
    }

    fn asc_delta(buf: &mut Vec<u8>, vals: impl IntoIterator<Item = u32>) {
        let mut prev = 0;
        for v in vals {
            varint(buf, (v - prev) as u64);
            prev = v;
        }
    }

    fn desc_delta(buf: &mut Vec<u8>, vals: &[u32]) {
        for (i, &v) in vals.iter().enumerate() {
            varint(buf, if i == 0 { v } else { vals[i - 1] - v } as u64);
        }
    }

    fn tie_ids(buf: &mut Vec<u8>, ids: &[u32], scores: &[u32]) {
        for i in 0..ids.len() {
            let tie = i > 0 && scores[i] == scores[i - 1];
            varint(buf, if tie { ids[i] - ids[i - 1] } else { ids[i] } as u64);
        }
    }

    fn postings(buf: &mut Vec<u8>, lists: &[BTreeSet<(u32, u8)>], with_attrs: bool) {
        varints(buf, lists.iter().map(|l| l.len() as u64));
        for l in lists {
            asc_delta(buf, l.iter().map(|&(o, _)| o));
        }
        if with_attrs {
            for l in lists {
                buf.extend(l.iter().map(|&(_, a)| a));
            }
        }
    }

    fn cstr(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    fn ord_map(ids: impl Iterator<Item = u32>) -> HashMap<u32, u32> {
        ids.enumerate().map(|(i, id)| (id, i as u32)).collect()
    }

    fn build_dict(
        vals: impl IntoIterator<Item = &'static str>,
    ) -> (Vec<String>, HashMap<String, u8>) {
        let uniq: BTreeSet<String> = vals
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut list = vec![String::new()];
        list.extend(uniq);
        let map = list
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), i as u8))
            .collect();
        (list, map)
    }

    impl VnxBuilder {
        pub fn build(mut self) -> Vec<u8> {
            self.vns
                .sort_by(|a, b| b.score_x100.cmp(&a.score_x100).then(a.id.cmp(&b.id)));
            self.chars
                .sort_by(|a, b| b.score.cmp(&a.score).then(a.id.cmp(&b.id)));
            for list in [
                &mut self.tags,
                &mut self.traits,
                &mut self.staff,
                &mut self.producers,
            ] {
                list.sort_by_key(|m| m.id);
            }

            let vn_ord = ord_map(self.vns.iter().map(|v| v.id));
            let char_ord = ord_map(self.chars.iter().map(|c| c.id));
            let metas = [&self.tags, &self.traits, &self.staff, &self.producers];
            let [tag_ord, trait_ord, staff_ord, prod_ord] =
                metas.map(|list| ord_map(list.iter().map(|m| m.id)));
            let (nv, nc) = (self.vns.len(), self.chars.len());

            let (olangs, olang_map) = build_dict(self.vns.iter().map(|v| v.olang));
            let (sroles, srole_map) = build_dict(self.vn_staff.iter().map(|r| r.2));
            let (croles, crole_map) = build_dict(self.char_vns.iter().map(|r| r.2));

            let mut buf = Vec::new();
            varints(
                &mut buf,
                [
                    nv,
                    nc,
                    self.tags.len(),
                    self.traits.len(),
                    self.staff.len(),
                    self.producers.len(),
                    olangs.len(),
                    sroles.len(),
                    croles.len(),
                ]
                .map(|n| n as u64),
            );

            // VNs
            let vn_scores: Vec<u32> = self.vns.iter().map(|v| v.score_x100).collect();
            let vn_ids: Vec<u32> = self.vns.iter().map(|v| v.id).collect();
            desc_delta(&mut buf, &vn_scores);
            tie_ids(&mut buf, &vn_ids, &vn_scores);
            varints(&mut buf, self.vns.iter().map(|v| v.rating));
            varints(&mut buf, self.vns.iter().map(|v| v.average));
            varints(&mut buf, self.vns.iter().map(|v| v.votecount));
            varints(&mut buf, self.vns.iter().map(|v| v.release_date));
            buf.extend(self.vns.iter().map(|v| {
                (v.length & 7)
                    | ((v.devstatus & 3) << 3)
                    | ((v.has_ero as u8) << 5)
                    | ((v.is_uncensored as u8) << 6)
            }));
            varints(&mut buf, self.vns.iter().map(|v| olang_map[v.olang]));
            varints(
                &mut buf,
                self.vns.iter().map(|v| v.extra_aliases.len() as u64),
            );

            // Chars
            let ch_scores: Vec<u32> = self.chars.iter().map(|c| c.score).collect();
            let ch_ids: Vec<u32> = self.chars.iter().map(|c| c.id).collect();
            desc_delta(&mut buf, &ch_scores);
            tie_ids(&mut buf, &ch_ids, &ch_scores);
            buf.extend(
                self.chars
                    .iter()
                    .map(|c| (c.sex & 0x0F) | ((c.gender & 0x0F) << 4)),
            );
            varints(
                &mut buf,
                self.chars.iter().map(|c| c.extra_aliases.len() as u64),
            );

            // tag / trait / staff / producer
            for list in metas {
                asc_delta(&mut buf, list.iter().map(|m| m.id));
                varints(&mut buf, list.iter().map(|m| m.score));
                varints(&mut buf, list.iter().map(|m| m.extra_aliases.len() as u64));
            }

            // DAGs
            for (edges, map) in [
                (&self.tag_children, &tag_ord),
                (&self.trait_children, &trait_ord),
            ] {
                let mut adj = vec![BTreeSet::<u32>::new(); map.len()];
                for &(p, c) in edges {
                    if let (Some(&po), Some(&co)) = (map.get(&p), map.get(&c)) {
                        adj[po as usize].insert(co);
                    }
                }
                for set in adj {
                    varint(&mut buf, set.len() as u64);
                    asc_delta(&mut buf, set);
                }
            }

            // vn -> tags in rank order
            let mut vn_t = vec![BTreeSet::<(u8, u32)>::new(); nv];
            for &(tid, vid, rk) in &self.vn_tags {
                if let (Some(&to), Some(&vo)) = (tag_ord.get(&tid), vn_ord.get(&vid)) {
                    vn_t[vo as usize].insert((rk, to));
                }
            }
            varints(&mut buf, vn_t.iter().map(|s| s.len() as u64));
            for set in &vn_t {
                varints(&mut buf, set.iter().map(|&(_, to)| to));
            }

            // trait -> char
            let mut trait_p = vec![BTreeSet::new(); self.traits.len()];
            for &(tid, cid) in &self.char_traits {
                if let (Some(&to), Some(&co)) = (trait_ord.get(&tid), char_ord.get(&cid)) {
                    trait_p[to as usize].insert((co, 0));
                }
            }
            postings(&mut buf, &trait_p, false);

            // staff -> (vn, role)
            let mut staff_p = vec![BTreeSet::new(); self.staff.len()];
            for &(sid, vid, role) in &self.vn_staff {
                if let (Some(&so), Some(&vo)) = (staff_ord.get(&sid), vn_ord.get(&vid)) {
                    staff_p[so as usize].insert((vo, srole_map[role]));
                }
            }
            postings(&mut buf, &staff_p, true);

            // producer -> vn
            let mut prod_p = vec![BTreeSet::new(); self.producers.len()];
            for &(pid, vid) in &self.vn_producers {
                if let (Some(&po), Some(&vo)) = (prod_ord.get(&pid), vn_ord.get(&vid)) {
                    prod_p[po as usize].insert((vo, 0));
                }
            }
            postings(&mut buf, &prod_p, false);

            // vn -> (char, role)
            let mut vn_c = vec![BTreeSet::new(); nv];
            let mut char_v = vec![BTreeSet::<u32>::new(); nc];
            for &(vid, cid, role) in &self.char_vns {
                if let (Some(&vo), Some(&co)) = (vn_ord.get(&vid), char_ord.get(&cid)) {
                    vn_c[vo as usize].insert((co, crole_map[role]));
                    char_v[co as usize].insert(vo);
                }
            }
            postings(&mut buf, &vn_c, true);

            // va -> (char, vn)
            let mut va_p = vec![BTreeSet::<(u32, u32)>::new(); self.staff.len()];
            for &(sid, cid, vid) in &self.char_vas {
                if let (Some(&so), Some(&co), Some(&vo)) =
                    (staff_ord.get(&sid), char_ord.get(&cid), vn_ord.get(&vid))
                {
                    va_p[so as usize].insert((co, vo));
                }
            }
            varints(&mut buf, va_p.iter().map(|s| s.len() as u64));
            for set in &va_p {
                asc_delta(&mut buf, set.iter().map(|&(co, _)| co));
            }
            for &(co, vo) in va_p.iter().flatten() {
                match char_v[co as usize].iter().position(|&v| v == vo) {
                    Some(k) => varint(&mut buf, k as u64 + 1),
                    None => {
                        buf.push(0);
                        varint(&mut buf, vo as u64);
                    }
                }
            }

            // Strings
            for s in olangs.iter().chain(&sroles).chain(&croles) {
                cstr(&mut buf, s);
            }
            for v in &self.vns {
                cstr(&mut buf, v.title);
                v.extra_aliases.iter().for_each(|a| cstr(&mut buf, a));
            }
            for c in &self.chars {
                cstr(&mut buf, c.name);
                cstr(&mut buf, c.latin);
                c.extra_aliases.iter().for_each(|a| cstr(&mut buf, a));
            }
            for (i, list) in metas.iter().enumerate() {
                for m in list.iter() {
                    cstr(&mut buf, m.name);
                    if i >= 2 {
                        cstr(&mut buf, m.latin);
                    }
                    m.extra_aliases.iter().for_each(|a| cstr(&mut buf, a));
                }
            }

            let mut out = Vec::with_capacity(HEADER_LEN + buf.len());
            out.extend_from_slice(VNX_MAGIC);
            out.extend_from_slice(&SCHEMA_VERSION.to_le_bytes());
            out.push(COMPRESSION_NONE);
            out.extend_from_slice(&[0u8; 3]);
            out.extend_from_slice(&(buf.len() as u32).to_le_bytes());
            out.extend_from_slice(&(buf.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&buf);
            out
        }
    }
}
