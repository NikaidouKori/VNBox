//! VNDB 标签英中词典（提取自 VNDBTranslatorLib v5.0.1，MIT License，作者 aotmd）。

use std::collections::HashMap;
use std::sync::LazyLock;

/// 以小写英文标签名为键的词典（原始词典不存在仅大小写不同而译名不同的条目）。
static TAG_MAP: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str::<HashMap<String, String>>(include_str!("vndb_tag_map.json"))
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key.to_lowercase(), value))
        .collect()
});

/// 将单个 VNDB 英文标签翻译为中文；未命中词典时保留原标签名。
pub fn translate_tag(name: &str) -> String {
    let name = name.trim();
    TAG_MAP
        .get(&name.to_lowercase())
        .map_or(name, String::as_str)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_known_and_unknown_tags() {
        assert_eq!(translate_tag("19th Century"), "19世纪");
        assert_eq!(translate_tag("19TH century"), "19世纪");
        assert_eq!(translate_tag("Totally Unknown Tag"), "Totally Unknown Tag");
    }
}
