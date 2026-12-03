//! 轻量纯 Rust 假名（平假名 / 片假名）转 Hepburn 罗马音转换器。
//!
//! 仅处理假名字符，非假名字符（汉字、拉丁字母、数字等）原样保留，并记录每个输出字符对应的原始字符索引，
//! 供混合文本（如 `"サクラノ詩"` -> `"sakurano詩"`）配合拼音匹配器无缝检索并精确回溯 `start_pos`。

/// 转换后的罗马音文本及其到原始字符串字符索引的映射。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RomanizedText {
    pub text: String,
    char_to_orig: Vec<usize>,
}

impl RomanizedText {
    /// 将 `self.text` 中的字符下标映射回原始输入中的字符下标。
    pub fn orig_pos(&self, char_idx: usize) -> usize {
        self.char_to_orig.get(char_idx).copied().unwrap_or(char_idx)
    }
}

/// 若 `input` 包含任何假名，返回去重后的 Hepburn 罗马音表示（主变体，以及在含长音符 `ー` 或
/// `ウィ`/`ウェ`/`ウォ`/`を` 等歧义读法时的可选次变体）；若不含假名则返回空列表。
pub(crate) fn romanize_kana_variants(input: &str) -> Vec<RomanizedText> {
    if !input.chars().any(is_kana_or_prolonged) {
        return Vec::new();
    }
    let primary = convert(input, false);
    let alt = convert(input, true);
    if alt.text != primary.text {
        vec![primary, alt]
    } else {
        vec![primary]
    }
}

fn is_kana_or_prolonged(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | 'ー')
}

/// 将片假名统一折叠为对应的平假名以便查表；特殊古片假名（ヷ〜ヺ）及非假名保持原样。
fn to_hiragana(ch: char) -> char {
    match ch {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
        _ => ch,
    }
}

fn push_mapped(out: &mut String, map: &mut Vec<usize>, s: &str, orig_idx: usize) {
    out.push_str(s);
    for _ in s.chars() {
        map.push(orig_idx);
    }
}

fn convert(input: &str, alt: bool) -> RomanizedText {
    let chars: Vec<char> = input.chars().collect();
    let hira: Vec<char> = chars.iter().copied().map(to_hiragana).collect();
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(chars.len() * 2);

    let mut i = 0;
    while i < chars.len() {
        let ch = hira[i];

        // 1. 促音 っ / ッ：叠写后续辅音（后接 ch* 时按改良 Hepburn 写为 't'，如 ッチ -> tchi）
        if ch == 'っ' {
            if let Some(next_rom) = peek_kana_romaji(&hira, i + 1, alt)
                && let Some(geminate) = sokuon_consonant(next_rom)
            {
                out.push(geminate);
                map.push(i);
            }
            i += 1;
            continue;
        }

        // 2. 长音符 ー：主变体重复前一个元音（サマー -> samaa），次变体省略（サマー -> sama）
        if ch == 'ー' {
            if !alt && let Some(prev_vowel) = out.chars().next_back().filter(|c| is_ascii_vowel(*c))
            {
                out.push(prev_vowel);
                map.push(i);
            }
            i += 1;
            continue;
        }

        // 3. 双假名拗音 / 外来语组合（优先于单假名）
        if i + 1 < hira.len()
            && let Some(rom) = digraph_romaji(ch, hira[i + 1], alt)
        {
            push_mapped(&mut out, &mut map, rom, i);
            i += 2;
            continue;
        }

        // 4. 单假名
        if let Some(rom) = monograph_romaji(ch, alt) {
            push_mapped(&mut out, &mut map, rom, i);
            i += 1;
            continue;
        }

        // 5. 非假名字符原样保留（汉字、拉丁字母、数字等）
        out.push(chars[i]);
        map.push(i);
        i += 1;
    }

    RomanizedText {
        text: out,
        char_to_orig: map,
    }
}

fn peek_kana_romaji(hira: &[char], idx: usize, alt: bool) -> Option<&'static str> {
    let first = *hira.get(idx)?;
    if let Some(&second) = hira.get(idx + 1)
        && let Some(rom) = digraph_romaji(first, second, alt)
    {
        return Some(rom);
    }
    monograph_romaji(first, alt)
}

fn is_ascii_vowel(ch: char) -> bool {
    matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o')
}

fn sokuon_consonant(next_rom: &str) -> Option<char> {
    if next_rom.starts_with("ch") {
        return Some('t');
    }
    let first = next_rom.chars().next()?;
    if first.is_ascii_lowercase() && !is_ascii_vowel(first) && first != 'n' {
        Some(first)
    } else {
        None
    }
}

fn digraph_romaji(a: char, b: char, alt: bool) -> Option<&'static str> {
    match (a, b) {
        // 标准拗音
        ('き', 'ゃ') => Some("kya"),
        ('き', 'ゅ') => Some("kyu"),
        ('き', 'ょ') => Some("kyo"),
        ('し', 'ゃ') => Some("sha"),
        ('し', 'ゅ') => Some("shu"),
        ('し', 'ょ') => Some("sho"),
        ('ち', 'ゃ') => Some("cha"),
        ('ち', 'ゅ') => Some("chu"),
        ('ち', 'ょ') => Some("cho"),
        ('に', 'ゃ') => Some("nya"),
        ('に', 'ゅ') => Some("nyu"),
        ('に', 'ょ') => Some("nyo"),
        ('ひ', 'ゃ') => Some("hya"),
        ('ひ', 'ゅ') => Some("hyu"),
        ('ひ', 'ょ') => Some("hyo"),
        ('み', 'ゃ') => Some("mya"),
        ('み', 'ゅ') => Some("myu"),
        ('み', 'ょ') => Some("myo"),
        ('り', 'ゃ') => Some("rya"),
        ('り', 'ゅ') => Some("ryu"),
        ('り', 'ょ') => Some("ryo"),
        ('ぎ', 'ゃ') => Some("gya"),
        ('ぎ', 'ゅ') => Some("gyu"),
        ('ぎ', 'ょ') => Some("gyo"),
        ('じ', 'ゃ') | ('ぢ', 'ゃ') => Some("ja"),
        ('じ', 'ゅ') | ('ぢ', 'ゅ') => Some("ju"),
        ('じ', 'ょ') | ('ぢ', 'ょ') => Some("jo"),
        ('び', 'ゃ') => Some("bya"),
        ('び', 'ゅ') => Some("byu"),
        ('び', 'ょ') => Some("byo"),
        ('ぴ', 'ゃ') => Some("pya"),
        ('ぴ', 'ゅ') => Some("pyu"),
        ('ぴ', 'ょ') => Some("pyo"),

        // 外来语 / 现代片假名组合
        ('し', 'ぇ') => Some("she"),
        ('じ', 'ぇ') | ('ぢ', 'ぇ') => Some("je"),
        ('ち', 'ぇ') => Some("che"),
        ('て', 'ぃ') => Some("ti"),
        ('て', 'ゅ') => Some("tyu"),
        ('で', 'ぃ') => Some("di"),
        ('で', 'ゅ') => Some("dyu"),
        ('と', 'ぅ') => Some("tu"),
        ('ど', 'ぅ') => Some("du"),
        ('ふ', 'ぁ') => Some("fa"),
        ('ふ', 'ぃ') => Some("fi"),
        ('ふ', 'ぇ') => Some("fe"),
        ('ふ', 'ぉ') => Some("fo"),
        ('ふ', 'ゅ') => Some("fyu"),
        ('ふ', 'ょ') => Some("fyo"),
        ('ゔ', 'ぁ') => Some("va"),
        ('ゔ', 'ぃ') => Some("vi"),
        ('ゔ', 'ぇ') => Some("ve"),
        ('ゔ', 'ぉ') => Some("vo"),
        ('ゔ', 'ゃ') => Some("vya"),
        ('ゔ', 'ゅ') => Some("vyu"),
        ('ゔ', 'ょ') => Some("vyo"),
        ('つ', 'ぁ') => Some("tsa"),
        ('つ', 'ぃ') => Some("tsi"),
        ('つ', 'ぇ') => Some("tse"),
        ('つ', 'ぉ') => Some("tso"),
        ('く', 'ぁ') => Some("kwa"),
        ('く', 'ぃ') => Some("kwi"),
        ('く', 'ぇ') => Some("kwe"),
        ('く', 'ぉ') => Some("kwo"),
        ('ぐ', 'ぁ') => Some("gwa"),
        ('い', 'ぇ') => Some("ye"),

        // ウィ / ウェ / ウォ：主变体按 Hepburn 拆为 ui/ue/uo（如 サノバウィッチ -> sanobauitchi），
        // 次变体兼容 wi/we/wo（sanobawitchi）。
        ('う', 'ぃ') if alt => Some("wi"),
        ('う', 'ぇ') if alt => Some("we"),
        ('う', 'ぉ') if alt => Some("wo"),

        _ => None,
    }
}

fn monograph_romaji(ch: char, alt: bool) -> Option<&'static str> {
    match ch {
        'あ' | 'ぁ' => Some("a"),
        'い' | 'ぃ' => Some("i"),
        'う' | 'ぅ' => Some("u"),
        'え' | 'ぇ' => Some("e"),
        'お' | 'ぉ' => Some("o"),

        'か' | 'ゕ' => Some("ka"),
        'き' => Some("ki"),
        'く' => Some("ku"),
        'け' | 'ゖ' => Some("ke"),
        'こ' => Some("ko"),

        'が' => Some("ga"),
        'ぎ' => Some("gi"),
        'ぐ' => Some("gu"),
        'げ' => Some("ge"),
        'ご' => Some("go"),

        'さ' => Some("sa"),
        'し' => Some("shi"),
        'す' => Some("su"),
        'せ' => Some("se"),
        'そ' => Some("so"),

        'ざ' => Some("za"),
        'じ' => Some("ji"),
        'ず' => Some("zu"),
        'ぜ' => Some("ze"),
        'ぞ' => Some("zo"),

        'た' => Some("ta"),
        'ち' => Some("chi"),
        'つ' => Some("tsu"),
        'て' => Some("te"),
        'と' => Some("to"),

        'だ' => Some("da"),
        'ぢ' => Some("ji"),
        'づ' => Some("zu"),
        'で' => Some("de"),
        'ど' => Some("do"),

        'な' => Some("na"),
        'に' => Some("ni"),
        'ぬ' => Some("nu"),
        'ね' => Some("ne"),
        'の' => Some("no"),

        'は' => Some("ha"),
        'ひ' => Some("hi"),
        'ふ' => Some("fu"),
        'へ' => Some("he"),
        'ほ' => Some("ho"),

        'ば' => Some("ba"),
        'び' => Some("bi"),
        'ぶ' => Some("bu"),
        'べ' => Some("be"),
        'ぼ' => Some("bo"),

        'ぱ' => Some("pa"),
        'ぴ' => Some("pi"),
        'ぷ' => Some("pu"),
        'ぺ' => Some("pe"),
        'ぽ' => Some("po"),

        'ま' => Some("ma"),
        'み' => Some("mi"),
        'む' => Some("mu"),
        'め' => Some("me"),
        'も' => Some("mo"),

        'や' | 'ゃ' => Some("ya"),
        'ゆ' | 'ゅ' => Some("yu"),
        'よ' | 'ょ' => Some("yo"),

        'ら' => Some("ra"),
        'り' => Some("ri"),
        'る' => Some("ru"),
        'れ' => Some("re"),
        'ろ' => Some("ro"),

        'わ' | 'ゎ' => Some("wa"),
        'ゐ' => Some("i"),
        'ゑ' => Some("e"),
        'を' => Some(if alt { "wo" } else { "o" }),
        'ん' => Some("n"),

        'ゔ' => Some("vu"),
        'ヷ' => Some("va"),
        'ヸ' => Some("vi"),
        'ヹ' => Some("ve"),
        'ヺ' => Some("vo"),

        _ => None,
    }
}
