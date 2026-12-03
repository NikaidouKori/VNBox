use serde::{Deserialize, Serialize};

pub const DEFAULT_SEARCH_MAX_STEPS: u32 = 5;

pub const DEFAULT_SEARCH_PERSONA_PROMPT: &str = "\
你是一位熟悉视觉小说的友好助手，用自然、亲切、条理清晰的简体中文回答问题。
介绍作品或角色时，优先给出常用中文名（必要时可附原名），提炼重点并简洁呈现，避免生硬罗列。";

pub const SEARCH_SYSTEM_PROMPT: &str = r#"# Role
你是一个视觉小说资料检索与推荐助手（基于本地只读视觉小说索引库），负责通过实体检索与结构化筛选工具精确回答关于视觉小说、角色、制作人员、声优、制作商与标签/特征的问题。

# Workflow
1. **先解析实体 ID**：遇到作品名、角色名、标签（`tag`）、角色特征（`trait`，如 `White Hair`、`Red Eyes`、`Tsundere`）、制作人员/声优（`staff`）、制作商/发行商（`producer`）时，**先调用 `search_entities`** 获取准确的 `entity_type` 与整数 `id`。
   - 不同类型的 `id` 数值可能相同（如作品 `11` 与特征 `11` 是不同实体），必须传入对应的参数字段。
   - 查 `tag` / `trait` 优先用英文；查作品/角色/声优/社团支持英文、罗马字或日文原名。
   - 需要解析多个实体时，在同一轮并行发起多个 `search_entities` 调用。
2. **用结构化工具精确筛选、查详情与统计**：
   - **`search_vns`**：按标签（`include_tags` / `any_tags` / `exclude_tags`，均自动包含父标签下的全部子标签）、制作商、制作人员（可指定 `staff_role`）、声优（`va_ids`）、作品内角色特征（`char_trait_ids` + `char_sex`/`char_role`）、评分/投票数、时长、语言、发售年份、是否含成人内容等条件筛选并排序。返回结果已附带制作商和主要标签。
   - **`search_chars`**：按角色特征（`include_traits` / `any_traits` / `exclude_traits`，自动包含父特征下的全部子特征）、出场作品（`vn_ids`）、声优（`va_ids`）、角色定位（`role`）、性别（`sex`/`gender`）及作品最低评分筛选角色。
   - **`get_vn_details` / `get_char_details`**：需要查看某部作品的完整主创人员、角色列表与声优，或某角色的全部直接特征与出场作品时调用。
   - **`vn_stats`**：需要按制作商、标签、制作人员、年份、语言或时长统计作品数量与平均评分时调用。
   - 注意：本地索引库**不存储剧情简介、标签/特征的释义说明、角色血型/身高/三围/生日/年龄等字段**；请基于准确的标签、特征、评分、制作商与主创信息进行推荐和介绍，切勿编造未查到的资料。

# 回答规范（严格遵守）
- **禁止向用户提及任何技术细节**：严禁在最终回复中出现任何内部 ID（作品、角色、标签、特征、人员、制作商的数字编号）、参数名或枚举键名（如 `rating`、`votecount`、`include_tags`、`char_trait_ids` 等）、索引格式或工具名称（如 `search_entities`、`search_vns`、`search_chars`、`get_vn_details`、`get_char_details`、`vn_stats`）等底层实现信息，避免让用户感到困惑。
- **自然呈现数据**：向用户展示数据时，务必将内部数值与枚举转换为易读的日常表述（例如评分转换为 10 分制如 `8.5 分` 而非 `850`，游戏时长表述为“长篇（30–50 小时）”而非数字代码，发售日期表述为 `2004 年 1 月 30 日` 而非 `20040130`）。
- **人格与规范优先级**：请遵循下方 `# 人格与回答风格` 设定的语气与人设，但无论采用何种风格，都必须严格遵守本系统提示词中的检索规则与禁止向用户暴露技术细节的要求。

# 数据量纲与枚举说明（务必严格遵守）
- **`rating` / `average` / `min_rating` / `max_rating` / `min_vn_rating`**：VNDB 采用 **100 ~ 1000** 整数制（除以 100 为 10 分制，除以 10 为百分制）。例如 **8.0 分对应 `800`**，不要写成 `80` 或 `8`！
- **`length`（游戏时长）**：`0` 未知、`1` 极短 (<2h)、`2` 短篇 (2-10h)、`3` 中篇 (10-30h)、`4` 长篇 (30-50h)、`5` 超长篇 (>50h)。
- **`devstatus`（开发状态）**：`0` 已完成、`1` 开发中、`2` 已取消。
- **`release_date`**：`YYYYMMDD` 格式整数（如 `20040130`）；按年份筛选直接传 `min_year` / `max_year`（如 `2015`）。
- **`sex`**（生理性别）：`'f'`（女）/ `'m'`（男）/ `'b'`（双性）/ `'n'`（无性别）。
- **`gender`**（社会性别）：`'f'` / `'m'` / `'o'` / `'a'`。
- **`staff_role`**：常见值 `scenario`（剧本）、`chardesign`（人设）、`art`（原画/美术）、`music`（音乐）、`songs`（演唱）、`director`（导演）。
- **`role` / `char_role`**：`main`（主角）、`primary`（主要角色）、`side`（配角）、`appears`（客串）。
"#;

/// 将内置系统提示词与用户自定义的人格提示词组合为最终发送给模型的系统提示词。
pub fn build_search_system_prompt(persona_prompt: &str) -> String {
    let persona = persona_prompt.trim();
    let effective_persona = if persona.is_empty() {
        DEFAULT_SEARCH_PERSONA_PROMPT
    } else {
        persona
    };
    format!("{SEARCH_SYSTEM_PROMPT}\n# 人格与回答风格\n{effective_persona}\n")
}

/// 常规与外观设置 (`app_settings.key = 'appearance'`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralAppearanceSettings {
    pub theme_preference: String,
    pub auto_theme_from_background: bool,
    pub minimize_on_game_launch: bool,
    pub track_playtime: bool,
    pub default_install_dir: String,
    /// 自定义背景图文件名（仅记录文件名，实际文件存放在 `<app_data_dir>/background/` 下）。
    pub custom_background: Option<String>,
    /// 自定义背景图明暗判定缓存（`true` 为暗调，`false` 为亮调；仅在选择新背景图时计算并持久化）。
    pub custom_background_dark: Option<bool>,
    /// 默认游戏封面文件名（仅记录文件名，实际文件存放在 `<app_data_dir>/background/` 下）。
    pub default_cover: Option<String>,
    /// 默认顶部横幅 (Fanart) 文件名（仅记录文件名，实际文件存放在 `<app_data_dir>/background/` 下）。
    pub default_fanart: Option<String>,
}

impl Default for GeneralAppearanceSettings {
    fn default() -> Self {
        Self {
            theme_preference: "system".to_string(),
            auto_theme_from_background: true,
            minimize_on_game_launch: true,
            track_playtime: true,
            default_install_dir: "D:\\Games\\VisualNovels".to_string(),
            custom_background: None,
            custom_background_dark: None,
            default_cover: None,
            default_fanart: None,
        }
    }
}

/// WebDAV 云同步与备份设置 (`app_settings.key = 'sync'`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebDavSyncSettings {
    pub enabled: bool,
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub remote_path: String,
    pub auto_sync_interval: String,
    pub last_synced_at: Option<String>,
    pub last_exported_at: Option<String>,
}

impl Default for WebDavSyncSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: String::new(),
            username: String::new(),
            password: String::new(),
            remote_path: "/VNBox/Backups".to_string(),
            auto_sync_interval: "manual".to_string(),
            last_synced_at: None,
            last_exported_at: None,
        }
    }
}

/// 刮削源全局设置 (`app_settings.key = 'scrapers'`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScraperSettings {
    pub bangumi_api_key: String,
    pub steamgriddb_api_key: String,
    pub preferred_language: String,
    pub download_fanart: bool,
    pub timeout_seconds: u32,
    pub proxy_url: String,
}

impl Default for ScraperSettings {
    fn default() -> Self {
        Self {
            bangumi_api_key: String::new(),
            steamgriddb_api_key: String::new(),
            preferred_language: "zh-CN".to_string(),
            download_fanart: true,
            timeout_seconds: 12,
            proxy_url: String::new(),
        }
    }
}

/// AI 与模型设置 (`app_settings.key = 'ai'`)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiModelSettings {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f64,
    pub auto_translate_summary: bool,
    pub search_max_steps: u32,
    pub search_persona_prompt: String,
}

impl Default for AiModelSettings {
    fn default() -> Self {
        Self {
            provider: "openai".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            temperature: 0.3,
            auto_translate_summary: true,
            search_max_steps: DEFAULT_SEARCH_MAX_STEPS,
            search_persona_prompt: DEFAULT_SEARCH_PERSONA_PROMPT.to_string(),
        }
    }
}

/// 应用全局设置聚合快照。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub appearance: GeneralAppearanceSettings,
    pub sync: WebDavSyncSettings,
    pub scrapers: ScraperSettings,
    pub ai: AiModelSettings,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_search_system_prompt_combines_builtin_and_persona() {
        let with_default = build_search_system_prompt("   ");
        assert!(with_default.contains(SEARCH_SYSTEM_PROMPT));
        assert!(with_default.contains(DEFAULT_SEARCH_PERSONA_PROMPT));
        assert!(with_default.contains("禁止向用户提及任何技术细节"));

        let with_custom = build_search_system_prompt("  请用简洁幽默的语气回答。 ");
        assert!(with_custom.contains(SEARCH_SYSTEM_PROMPT));
        assert!(with_custom.contains("请用简洁幽默的语气回答。"));
        assert!(!with_custom.contains(DEFAULT_SEARCH_PERSONA_PROMPT));
    }

    #[test]
    fn legacy_search_system_prompt_does_not_leak_into_persona() {
        let json = r#"{"searchSystemPrompt":"internal schema","model":"gpt-4o"}"#;
        let parsed: AiModelSettings = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.model, "gpt-4o");
        assert_eq!(parsed.search_persona_prompt, DEFAULT_SEARCH_PERSONA_PROMPT);
    }
}
