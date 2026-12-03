use serde::{Deserialize, Serialize};

use crate::util::null_default;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntityType {
    Vn,
    #[serde(alias = "character")]
    Char,
    Tag,
    Trait,
    Staff,
    Producer,
}

impl EntityType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vn => "vn",
            Self::Char => "char",
            Self::Tag => "tag",
            Self::Trait => "trait",
            Self::Staff => "staff",
            Self::Producer => "producer",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchEntitiesParams {
    pub query: String,
    #[serde(default)]
    pub entity_type: Option<EntityType>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchEntityItem {
    pub id: u32,
    pub entity_type: String,
    pub primary_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latin_name: Option<String>,
    pub matched_alias: String,
    pub popularity_score: f64,
    pub match_score: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VnSortBy {
    #[default]
    Score,
    Rating,
    Votecount,
    ReleaseDateDesc,
    ReleaseDateAsc,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchVnsParams {
    /// 必须同时包含全部标签 ID（自动包含父标签的后代子标签）。
    #[serde(default, deserialize_with = "null_default")]
    pub include_tags: Vec<u32>,
    /// 至少包含其中任一标签 ID（自动包含后代子标签）。
    #[serde(default, deserialize_with = "null_default")]
    pub any_tags: Vec<u32>,
    /// 排除包含任一标签 ID 的作品（自动包含后代子标签）。
    #[serde(default, deserialize_with = "null_default")]
    pub exclude_tags: Vec<u32>,
    /// 制作商/发行商 ID（命中任一即可）。
    #[serde(default, deserialize_with = "null_default")]
    pub producer_ids: Vec<u32>,
    /// 排除指定制作商/发行商。
    #[serde(default, deserialize_with = "null_default")]
    pub exclude_producer_ids: Vec<u32>,
    /// 制作人员 ID（必须全部参与）。
    #[serde(default, deserialize_with = "null_default")]
    pub staff_ids: Vec<u32>,
    /// 可选：限定 `staff_ids` 的职位（如 `scenario`/`art`/`chardesign`/`music`/`songs`/`director`）。
    #[serde(default)]
    pub staff_role: Option<String>,
    /// 声优（staff ID，必须全部在该作品中配音）。
    #[serde(default, deserialize_with = "null_default")]
    pub va_ids: Vec<u32>,
    /// 作品内至少存在一名同时具备全部指定特征 ID 的角色（自动包含后代特征）。
    #[serde(default, deserialize_with = "null_default")]
    pub char_trait_ids: Vec<u32>,
    /// 可选：配合 `char_trait_ids` 限定角色生理性别（`f`/`m`/`b`/`n`）。
    #[serde(default)]
    pub char_sex: Option<String>,
    /// 可选：配合 `char_trait_ids` 限定角色定位（`main`/`primary`/`side`/`appears`）。
    #[serde(default)]
    pub char_role: Option<String>,
    /// 最低评分（100~1000 整数制，如 8.0 分填 800）。
    #[serde(default)]
    pub min_rating: Option<u16>,
    /// 最高评分（100~1000 整数制）。
    #[serde(default)]
    pub max_rating: Option<u16>,
    /// 最低投票人数。
    #[serde(default)]
    pub min_votecount: Option<u32>,
    /// 时长枚举过滤（1=<2h, 2=2-10h, 3=10-30h, 4=30-50h, 5=>50h）。
    #[serde(default, deserialize_with = "null_default")]
    pub lengths: Vec<u8>,
    /// 开发状态（0=已完成, 1=开发中, 2=已取消）。
    #[serde(default)]
    pub devstatus: Option<u8>,
    /// 原始语言代码（如 `ja`/`en`/`zh-Hans`）。
    #[serde(default)]
    pub olang: Option<String>,
    /// 最早发售年份（含，例如 2015）。
    #[serde(default)]
    pub min_year: Option<u32>,
    /// 最晚发售年份（含，例如 2025）。
    #[serde(default)]
    pub max_year: Option<u32>,
    #[serde(default)]
    pub has_ero: Option<bool>,
    #[serde(default)]
    pub is_uncensored: Option<bool>,
    #[serde(default)]
    pub sort_by: VnSortBy,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnSummaryItem {
    pub id: u32,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub average: Option<u16>,
    pub votecount: u32,
    pub score: f64,
    pub length: u8,
    pub devstatus: u8,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub olang: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<u32>,
    pub has_ero: bool,
    pub is_uncensored: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub producers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub top_tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchVnsResult {
    pub total_matched: usize,
    pub items: Vec<VnSummaryItem>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CharSortBy {
    #[default]
    Score,
    Id,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchCharsParams {
    /// 必须同时具备全部特征 ID（自动包含后代子特征）。
    #[serde(default, deserialize_with = "null_default")]
    pub include_traits: Vec<u32>,
    /// 至少具备其中任一特征 ID（自动包含后代子特征）。
    #[serde(default, deserialize_with = "null_default")]
    pub any_traits: Vec<u32>,
    /// 排除具备任一特征 ID 的角色（自动包含后代子特征）。
    #[serde(default, deserialize_with = "null_default")]
    pub exclude_traits: Vec<u32>,
    /// 仅限在指定作品 ID 中出场的角色（命中任一即可）。
    #[serde(default, deserialize_with = "null_default")]
    pub vn_ids: Vec<u32>,
    /// 仅限由指定声优（staff ID）配音的角色（命中任一即可）。
    #[serde(default, deserialize_with = "null_default")]
    pub va_ids: Vec<u32>,
    /// 角色定位过滤（`main`/`primary`/`side`/`appears`）。
    #[serde(default)]
    pub role: Option<String>,
    /// 生理性别（`f`/`m`/`b`/`n`）。
    #[serde(default)]
    pub sex: Option<String>,
    /// 社会性别（`f`/`m`/`o`/`a`）。
    #[serde(default)]
    pub gender: Option<String>,
    /// 仅限在评分 >= 此值的作品中出场的角色（100~1000 整数制）。
    #[serde(default)]
    pub min_vn_rating: Option<u16>,
    #[serde(default)]
    pub sort_by: CharSortBy,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharVnRef {
    pub vn_id: u32,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharVaRef {
    pub va_id: u32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharSummaryItem {
    pub id: u32,
    pub primary_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latin_name: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sex: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gender: String,
    pub score: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vns: Vec<CharVnRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vas: Vec<CharVaRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchCharsResult {
    pub total_matched: usize,
    pub items: Vec<CharSummaryItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GetDetailsParams {
    #[serde(default, deserialize_with = "null_default")]
    pub ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnStaffRef {
    pub staff_id: u32,
    pub name: String,
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnCharRef {
    pub char_id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sex: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vas: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnDetailItem {
    pub id: u32,
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub average: Option<u16>,
    pub votecount: u32,
    pub score: f64,
    pub length: u8,
    pub devstatus: u8,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub olang: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<u32>,
    pub has_ero: bool,
    pub is_uncensored: bool,
    pub producers: Vec<String>,
    pub tags: Vec<String>,
    pub staff: Vec<VnStaffRef>,
    pub characters: Vec<VnCharRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharDetailVnRef {
    pub vn_id: u32,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vas: Vec<CharVaRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharDetailItem {
    pub id: u32,
    pub primary_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latin_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sex: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gender: String,
    pub score: u32,
    pub traits: Vec<String>,
    pub vns: Vec<CharDetailVnRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VnStatsGroupBy {
    Producer,
    Tag,
    Staff,
    Year,
    Olang,
    Length,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VnStatsParams {
    #[serde(flatten)]
    pub filter: SearchVnsParams,
    pub group_by: VnStatsGroupBy,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnStatsBucket {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    pub label: String,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_rating: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VnStatsResult {
    pub total_matched: usize,
    pub buckets: Vec<VnStatsBucket>,
}
