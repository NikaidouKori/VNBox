//! 视觉小说库多语言拼音 / 罗马音 / 首字母检索。
//!
//! - 单字段匹配见 [`TextQuery`]：原文（含忽略标点）、全拼、简拼、多音字、中拼混输、日文罗马音、英文词首缩写与罗马数字兼容。
//! - 多字段：跨标题、原名、别名、会社、标签做整串与空格分词 AND 检索，并按字段与匹配质量排序。

mod kana;
mod text;

use std::collections::HashMap;

pub use text::{IndexedText, MatchTier, TextMatch, TextQuery};

use crate::services::library::GameWithTags;

/// 命中字段优先级（数值越小权重越高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SearchField {
    Title,
    OriginalTitle,
    Alias,
    Developer,
    Tag,
}

impl SearchField {
    /// 字段分组：名称类（标题 / 原名 / 别名）> 会社 > 标签，避免标签偶然子串命中排在标题拼音命中之前。
    fn group(self) -> u8 {
        match self {
            Self::Title | Self::OriginalTitle | Self::Alias => 0,
            Self::Developer => 1,
            Self::Tag => 2,
        }
    }
}

/// 游戏级别匹配得分（越小相关性越高，字段顺序即排序优先级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GameMatchScore {
    /// 是否为空格拆词跨字段组合匹配（如 "qlwh 柚子"），整串匹配优先
    pub multi_term: bool,
    /// 是否非精确命中（保证精确搜会社或标签名时也能置顶）
    pub non_exact: bool,
    /// 字段分组：名称类 (0) > 会社 (1) > 标签 (2)
    pub field_group: u8,
    pub tier: MatchTier,
    pub field: SearchField,
    pub start_pos: usize,
    pub target_len: usize,
}

impl GameMatchScore {
    fn new(field: SearchField, m: TextMatch) -> Self {
        Self {
            multi_term: false,
            non_exact: m.tier != MatchTier::Exact,
            field_group: field.group(),
            tier: m.tier,
            field,
            start_pos: m.start_pos,
            target_len: m.target_len,
        }
    }
}

/// 单部游戏的内存搜索索引条目。
#[derive(Debug, Clone)]
pub struct GameSearchEntry {
    fields: Vec<(SearchField, IndexedText)>,
}

impl GameSearchEntry {
    pub fn from_game(item: &GameWithTags) -> Self {
        let game = &item.game;
        let fields = [(SearchField::Title, Some(game.title.as_str()))]
            .into_iter()
            .chain([
                (SearchField::OriginalTitle, game.original_title.as_deref()),
                (SearchField::Developer, game.developer.as_deref()),
            ])
            .chain(
                item.aliases
                    .iter()
                    .map(|s| (SearchField::Alias, Some(s.as_str()))),
            )
            .chain(
                item.tags
                    .iter()
                    .map(|s| (SearchField::Tag, Some(s.as_str()))),
            )
            .filter_map(|(field, text)| {
                let text = text?.trim();
                (field == SearchField::Title || !text.is_empty())
                    .then(|| (field, IndexedText::new(text)))
            })
            .collect();
        Self { fields }
    }

    fn score(&self, query: &LibraryQuery) -> Option<GameMatchScore> {
        // 1. 优先整串匹配（同时覆盖 "qian lian" 这类拼音间带空格的输入）
        if let Some(best) = self.score_term(&query.full) {
            return Some(best);
        }
        // 2. 空格分隔的多个子词（如 "fate night" / "qlwh yuzu"）要求全部命中，取最优字段，位置累加
        if query.terms.is_empty() {
            return None;
        }
        let mut sum_pos = 0usize;
        let mut best: Option<GameMatchScore> = None;
        for term in &query.terms {
            let hit = self.score_term(term)?;
            sum_pos = sum_pos.saturating_add(hit.start_pos);
            best = Some(best.map_or(hit, |b| b.min(hit)));
        }
        best.map(|b| GameMatchScore {
            multi_term: true,
            start_pos: sum_pos,
            ..b
        })
    }

    fn score_term(&self, query: &TextQuery) -> Option<GameMatchScore> {
        self.fields
            .iter()
            .filter_map(|(field, text)| Some(GameMatchScore::new(*field, query.score(text)?)))
            .min()
    }
}

/// 预处理后的游戏库查询，避免扫描全库时重复规范化与构建匹配器。
#[derive(Debug)]
pub struct LibraryQuery {
    full: TextQuery,
    /// 仅当查询含 2 个及以上空格分隔子词时非空
    terms: Vec<TextQuery>,
}

impl LibraryQuery {
    pub fn new(raw: &str) -> Self {
        let words: Vec<&str> = raw.split_whitespace().collect();
        let terms = if words.len() >= 2 {
            words
                .into_iter()
                .map(TextQuery::new)
                .filter(|q| !q.is_empty())
                .collect()
        } else {
            Vec::new()
        };
        Self {
            full: TextQuery::new(raw),
            terms,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.full.is_empty()
    }
}

/// 游戏库内存搜索索引，按 `game_id` 维护条目，支持全量构建与单条增量增删改。
#[derive(Debug, Clone, Default)]
pub struct LibrarySearchIndex {
    entries: HashMap<String, GameSearchEntry>,
}

impl LibrarySearchIndex {
    pub fn from_games(games: &[GameWithTags]) -> Self {
        let entries = games
            .iter()
            .map(|item| (item.game.id.clone(), GameSearchEntry::from_game(item)))
            .collect();
        Self { entries }
    }

    pub fn upsert(&mut self, item: &GameWithTags) {
        self.entries
            .insert(item.game.id.clone(), GameSearchEntry::from_game(item));
    }

    pub fn remove(&mut self, game_id: &str) {
        self.entries.remove(game_id);
    }

    pub fn score_game(&self, game_id: &str, query: &LibraryQuery) -> Option<GameMatchScore> {
        if query.is_empty() {
            return None;
        }
        self.entries.get(game_id)?.score(query)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Game, GameStatus};

    impl IndexedText {
        fn match_query(&self, query: &str) -> Option<TextMatch> {
            TextQuery::new(query).score(self)
        }
    }

    fn matches_text(text: &str, query: &str) -> bool {
        TextQuery::new(query).score_str(text).is_some()
    }

    fn sample_game_with_tags(
        id: &str,
        title: &str,
        original_title: Option<&str>,
        aliases: &[&str],
        developer: Option<&str>,
        tags: &[&str],
    ) -> GameWithTags {
        GameWithTags {
            game: Game {
                id: id.to_string(),
                title: title.to_string(),
                original_title: original_title.map(ToString::to_string),
                developer: developer.map(ToString::to_string),
                vndb_id: None,
                bangumi_id: None,
                install_dir: String::new(),
                exe_rel_path: String::new(),
                launch_args: None,
                launch_config_json: None,
                save_dir: None,
                save_config_json: None,
                disk_size_bytes: 0,
                status: GameStatus::Unplayed,
                total_play_seconds: 0,
                last_played_at: None,
                cover_path: None,
                bg_path: None,
                favorite: false,
                release_date: None,
                engine: None,
                language: None,
                length_minutes: None,
                external_rating: None,
                user_rating: None,
                description: None,
                extra_json: None,
                created_at: 0,
                updated_at: 0,
            },
            tags: tags.iter().map(|s| s.to_string()).collect(),
            aliases: aliases.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn chinese_pinyin_initial_mixed_and_punctuation_skip() {
        let idx = IndexedText::new("千恋＊万花");
        // 原文与忽略装饰符号
        assert!(idx.match_query("千恋＊万花").is_some());
        assert!(idx.match_query("千恋万花").is_some());
        // 纯首字母 / 纯全拼 / 全拼+首字母混输 / 中拼混输 / 实时未打完前缀 / 子串
        for q in [
            "qlwh",
            "QLWH",
            "qianlianwanhua",
            "qian lian wan hua",
            "qianlianwh",
            "qlwanhua",
            "qianli",
            "qianl",
            "千恋wh",
            "千恋wan",
            "wanhua",
            "wh",
        ] {
            assert!(
                idx.match_query(q).is_some(),
                "expected '{q}' to match 千恋＊万花"
            );
        }
        assert!(idx.match_query("qlwz").is_none());
    }

    #[test]
    fn match_tiers_rank_full_pinyin_above_acronym() {
        let idx = IndexedText::new("千恋＊万花");
        let tier = |q: &str| idx.match_query(q).map(|m| m.tier);
        assert_eq!(tier("千恋万花"), Some(MatchTier::Exact));
        assert_eq!(tier("千恋"), Some(MatchTier::RawPrefix));
        assert_eq!(tier("qianlian"), Some(MatchTier::PhoneticPrefix));
        assert_eq!(tier("万花"), Some(MatchTier::RawContains));
        assert_eq!(tier("qlwh"), Some(MatchTier::AcronymPrefix));
        assert_eq!(tier("wanhua"), Some(MatchTier::PhoneticContains));
        assert_eq!(tier("wh"), Some(MatchTier::AcronymContains));
        assert_eq!(
            IndexedText::new("Fate/stay night")
                .match_query("fsn")
                .map(|m| m.tier),
            Some(MatchTier::AcronymPrefix)
        );
    }

    #[test]
    fn polyphone_matches_all_readings_without_cartesian_explosion() {
        // 多音字："重"(chong/zhong)、"长"(chang/zhang)、"乐"(le/yue)、"行"(hang/xing)
        let chong = IndexedText::new("重返未来");
        assert!(chong.match_query("cfwl").is_some());
        assert!(chong.match_query("zfwl").is_some());
        assert!(chong.match_query("chongfan").is_some());
        assert!(chong.match_query("zhongfan").is_some());

        let yue = IndexedText::new("星之乐章");
        assert!(yue.match_query("xzyz").is_some());
        assert!(yue.match_query("xzlz").is_some());
        assert!(yue.match_query("xingzhiyuezhang").is_some());

        // 超长全多音字标题（34 个高频多音字，笛卡尔积会超过 2^34 = 170 亿）应在毫秒级完成
        let long_poly = "长乐重行还为都发空间相觉恶弹传调落长乐重行还为都发空间相觉恶弹传调落";
        let idx = IndexedText::new(long_poly);
        // 长(c)乐(y)重(z)行(x)还(h)为(w)都(d)发(f)空(k)间(j)相(x)觉(j)恶(e)弹(t)传(c)调(d)落(l)
        assert!(idx.match_query("cyzxhwdfkjxjetcdl").is_some());
        assert!(idx.match_query("zlchhwdfkjxjetcdl").is_some());
        assert!(idx.match_query("zhangyuebing").is_none());
    }

    #[test]
    fn english_words_camel_case_and_numbers() {
        let fsn = IndexedText::new("Fate/stay night");
        for q in [
            "fsn",
            "fate",
            "stay",
            "night",
            "fatestay",
            "fatest",
            "Fate/stay",
        ] {
            assert!(
                fsn.match_query(q).is_some(),
                "expected '{q}' to match Fate/stay night"
            );
        }

        let sg = IndexedText::new("SteinsGate 0");
        for q in ["sg0", "steinsgate0", "steins", "gate", "sg"] {
            assert!(
                sg.match_query(q).is_some(),
                "expected '{q}' to match SteinsGate 0"
            );
        }

        let wa2 = IndexedText::new("WHITE ALBUM 2");
        for q in ["wa2", "whitealbum2", "white", "album"] {
            assert!(
                wa2.match_query(q).is_some(),
                "expected '{q}' to match WHITE ALBUM 2"
            );
        }

        // 罗马数字兼容阿拉伯数字
        let bsxb = IndexedText::new("白色相簿Ⅱ");
        for q in ["bsxb2", "baisexiangbu2", "白色相簿2", "白色相簿Ⅱ"] {
            assert!(
                bsxb.match_query(q).is_some(),
                "expected '{q}' to match 白色相簿Ⅱ"
            );
        }

        // 数字词不应被首字母截断误匹配
        let cyberpunk = IndexedText::new("2077 赛博");
        assert!(cyberpunk.match_query("2077sb").is_some());
        assert!(cyberpunk.match_query("207").is_some());
        assert!(cyberpunk.match_query("2sb").is_none());
    }

    #[test]
    fn u_umlaut_uses_v_input() {
        let idx = IndexedText::new("绿色的少女之旅");
        assert!(idx.match_query("lvsedeshaonvzhilv").is_some());
        assert!(idx.match_query("lsdsnzlv").is_some());
        assert!(idx.match_query("lsdsnzl").is_some());
    }

    #[test]
    fn japanese_kanji_fallback_and_kana_romaji() {
        // 日文新字体 + 片假名组合
        let sakura = IndexedText::new("サクラノ詩");
        assert!(sakura.match_query("sakura").is_some());
        assert!(sakura.match_query("sakuranoshi").is_some());
        assert!(sakura.match_query("sakuranos").is_some());

        let sabbat = IndexedText::new("サノバウィッチ");
        assert!(sabbat.match_query("sanoba").is_some());
        assert!(sabbat.match_query("sanobauitchi").is_some());

        let lb = IndexedText::new("リトル・バスターズ");
        assert!(lb.match_query("ritoru").is_some());

        // 含日文新字体 桜 / 黒 / 暁
        let jp_kanji = IndexedText::new("桜之詩");
        assert!(jp_kanji.match_query("yzs").is_some());
        assert!(jp_kanji.match_query("yingzhishi").is_some());
    }

    #[test]
    fn kana_romaji_hiragana_yoon_sokuon_prolonged_and_start_pos() {
        // 平假名、拨音 ん、原文精确/前缀/子串匹配
        let senren = IndexedText::new("せんれんばんか");
        assert_eq!(
            senren.match_query("せんれんばんか").map(|m| m.tier),
            Some(MatchTier::Exact)
        );
        assert_eq!(
            senren.match_query("せんれん").map(|m| m.tier),
            Some(MatchTier::RawPrefix)
        );
        assert_eq!(
            senren.match_query("ばんか"),
            Some(TextMatch {
                tier: MatchTier::RawContains,
                start_pos: 4,
                target_len: 7,
            })
        );
        assert_eq!(
            senren.match_query("senrenbanka").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        assert_eq!(
            senren.match_query("banka"),
            Some(TextMatch {
                tier: MatchTier::PhoneticContains,
                start_pos: 4,
                target_len: 7,
            })
        );

        // 拗音（しゃ / キャ / じょ / ティ / ファ / ヴァ）
        let yoon = IndexedText::new("しゃかいキャッスルじょしティファニーヴァイス");
        for q in ["shakai", "kyassuru", "joshi", "tifanii", "tifani", "vaisu"] {
            assert!(yoon.match_query(q).is_some(), "expected '{q}' to match");
        }

        // 促音（っ / ッ：普通辅音叠写与 ch 前写 t）与外来语 ウィ（同时支持 ui 与 wi）
        let sabbat = IndexedText::new("サノバウィッチ");
        assert_eq!(
            sabbat.match_query("sanobauitchi").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        assert_eq!(
            sabbat.match_query("sanobawitchi").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        let sokuon = IndexedText::new("まっちゃポケット");
        assert!(sokuon.match_query("matchapoketto").is_some());
        assert!(sokuon.match_query("poketto").is_some());

        // 长音符 ー（同时支持重复元音与省略长音）
        let sp = IndexedText::new("サマーポケッツ");
        assert_eq!(
            sp.match_query("samaapokettsu").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        assert_eq!(
            sp.match_query("samapokettsu").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        assert_eq!(
            sp.match_query("pokettsu"),
            Some(TextMatch {
                tier: MatchTier::PhoneticContains,
                start_pos: 3,
                target_len: 7,
            })
        );

        // 假名+汉字混合及 start_pos 回溯、非首字母子串不误判为前缀
        let sakura = IndexedText::new("サクラノ詩");
        assert_eq!(
            sakura.match_query("sakuranoshi").map(|m| m.tier),
            Some(MatchTier::PhoneticPrefix)
        );
        assert_eq!(
            sakura.match_query("kura"),
            Some(TextMatch {
                tier: MatchTier::PhoneticContains,
                start_pos: 1,
                target_len: 5,
            })
        );
        assert_eq!(
            sakura.match_query("shi"),
            Some(TextMatch {
                tier: MatchTier::PhoneticContains,
                start_pos: 4,
                target_len: 5,
            })
        );
        // "akura" 从 "sakura" 第 2 个罗马音字符开始，不应被误判为 PhoneticPrefix
        assert_eq!(
            sakura.match_query("akura").map(|m| m.tier),
            Some(MatchTier::PhoneticContains)
        );
    }

    #[test]
    fn library_index_ranking_and_multi_field_multi_term() {
        let games = vec![
            sample_game_with_tags(
                "g1",
                "千恋＊万花",
                Some("千恋*万花"),
                &["Senren * Banka", "せんれんばんか"],
                Some("柚子社"),
                &["纯爱", "和风"],
            ),
            sample_game_with_tags(
                "g2",
                "夏日口袋",
                Some("Summer Pockets"),
                &["サマーポケッツ"],
                Some("Key"),
                &["催泪", "日常"],
            ),
            sample_game_with_tags(
                "g3",
                "命运石之门 0",
                Some("STEINS;GATE 0"),
                &[],
                Some("5pb."),
                &["科幻", "悬疑"],
            ),
            sample_game_with_tags(
                "g4",
                "另一部作品",
                None,
                &[],
                Some("其他会社"),
                &["千恋万花风格"],
            ),
        ];

        let index = LibrarySearchIndex::from_games(&games);

        // 主标题命中应排在仅标签命中的前面
        let q_qlwh = LibraryQuery::new("qlwh");
        let s1 = index.score_game("g1", &q_qlwh).unwrap();
        let s4 = index.score_game("g4", &q_qlwh).unwrap();
        assert!(s1 < s4);

        // 别名罗马音 / 英文命中
        assert!(
            index
                .score_game("g1", &LibraryQuery::new("senren"))
                .is_some()
        );
        assert!(index.score_game("g1", &LibraryQuery::new("sb")).is_some());
        assert!(index.score_game("g2", &LibraryQuery::new("sp")).is_some());
        assert!(index.score_game("g2", &LibraryQuery::new("sama")).is_some());

        // 跨字段空格分词 AND 查询：标题拼音 + 会社拼音
        let q_cross = LibraryQuery::new("qlwh yzs");
        assert!(index.score_game("g1", &q_cross).is_some());
        assert!(index.score_game("g2", &q_cross).is_none());

        // 筛选浮层标签 / 会社拼音搜索
        assert!(matches_text("纯爱", "ca"));
        assert!(matches_text("纯爱", "chunai"));
        assert!(matches_text("柚子社", "yzs"));
    }
}
