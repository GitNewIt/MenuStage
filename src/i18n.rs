//! 多语言
//!
//! 代码里直接写中文原文，原文本身就是翻译的键：中文界面不需要翻译文件，其他语言用 gettext 的 `.po`
//! 格式写“原文 → 译文”对照。内置的翻译编译进程序（`lang/*.po`）；用户把同格式文件放到
//! `%APPDATA%\MenuStage\lang` 就能新增语言，或覆盖内置译文的个别条目，不用重新编译。
//!
//! 用法：`t!("删除")` 得到当前语言的文字；`t!("删除“{}”？", name)` 先翻译再按顺序填入参数。
//! 译文里可以用 `{0}`、`{1}` 调整参数顺序。没有译文的条目显示中文原文。
//!
//! 切换语言立即生效：界面每次重绘都重新取文字；模型层生成的文字在下次读取时更新。

use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;

/// 内置语言：代码、翻译文件内容。简体中文是原文，没有文件
const BUILTIN: [(&str, &str); 2] = [("zh-CN", ""), ("en-US", include_str!("../lang/en-US.po"))];
/// 翻译文件里用来写语言显示名的特殊条目
const NAME_KEY: &str = "@language";

struct Lang {
    code: String,
    /// 原文 → 译文。译文泄漏成 'static，切换语言的次数很少，占用可以忽略
    map: HashMap<String, &'static str>,
}

static CURRENT: RwLock<Option<Lang>> = RwLock::new(None);

/// 取当前语言的文字；没有译文时返回原文
pub fn tr(source: &'static str) -> &'static str {
    match CURRENT.read().as_ref().and_then(|l| l.map.get(source).copied()) {
        Some(text) => text,
        None => source,
    }
}

/// 把参数依次填进 `{}`；`{0}`、`{1}` 按序号取参数。`{{`、`}}` 表示花括号本身
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next = 0;
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with('{')
            && let Some(end) = tail.find('}')
        {
            let inner = &tail[1..end];
            let index = if inner.is_empty() {
                next += 1;
                Some(next - 1)
            } else {
                inner.parse().ok()
            };
            match index.and_then(|i| args.get(i)) {
                Some(arg) => out.push_str(&arg.to_string()),
                None => out.push_str(&tail[..=end]),
            }
            rest = &tail[end + 1..];
            continue;
        }
        out.push_str(&tail[..1]);
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// 翻译并填参数。只有原文时返回 &'static str，有参数时返回 String
#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
    ($s:literal, $($arg:expr),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($s), &[$(&$arg as &dyn std::fmt::Display),+])
    };
}

// ==================== 语言列表与切换 ====================

fn user_dir() -> PathBuf {
    crate::model::config::dir().join("lang")
}

/// 用户放在 lang 文件夹里的翻译文件：代码（文件名）与内容
fn user_files() -> Vec<(String, String)> {
    let Ok(dir) = std::fs::read_dir(user_dir()) else { return vec![] };
    dir.flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("po")))
        .filter_map(|e| {
            let code = e.path().file_stem()?.to_string_lossy().into_owned();
            Some((code, std::fs::read_to_string(e.path()).ok()?))
        })
        .collect()
}

/// 可选的语言：代码与显示名。内置在前，用户新增的在后
pub fn available() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = BUILTIN
        .iter()
        .map(|(code, source)| {
            let name = if source.is_empty() { "简体中文".into() } else { parse(source).remove(NAME_KEY).unwrap_or(code.to_string()) };
            (code.to_string(), name)
        })
        .collect();
    for (code, source) in user_files() {
        if list.iter().any(|(c, _)| c.eq_ignore_ascii_case(&code)) {
            continue;
        }
        let name = parse(&source).remove(NAME_KEY).unwrap_or_else(|| code.clone());
        list.push((code, name));
    }
    list
}

/// Windows 显示语言对应的代码：中文系统用简体中文，其他一律英文
pub fn system() -> &'static str {
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    // 主语言编号在低 10 位，中文为 0x04
    if id & 0x3ff == 0x04 { "zh-CN" } else { "en-US" }
}

/// 切换语言。`code` 为空表示跟随系统；找不到对应文件时退回中文
pub fn set(code: &str) {
    let code = if code.is_empty() { system().to_string() } else { code.to_string() };
    let mut map: HashMap<String, String> = HashMap::new();
    if let Some((_, source)) = BUILTIN.iter().find(|(c, _)| c.eq_ignore_ascii_case(&code)) {
        map.extend(parse(source));
    }
    // 用户的同名文件覆盖内置译文
    for (c, source) in user_files() {
        if c.eq_ignore_ascii_case(&code) {
            map.extend(parse(&source));
        }
    }
    let map = map.into_iter().map(|(k, v)| (k, &*Box::leak(v.into_boxed_str()))).collect();
    *CURRENT.write() = Some(Lang { code, map });
}

/// 当前语言代码
pub fn current() -> String {
    CURRENT.read().as_ref().map_or_else(|| "zh-CN".into(), |l| l.code.clone())
}

/// 当前是否中文界面，字典里的中文文本据此取舍
pub fn chinese() -> bool {
    current().to_lowercase().starts_with("zh")
}

// ==================== .po 解析 ====================

/// 解析 `msgid "原文"` / `msgstr "译文"` 对。支持多行续写和 `\"`、`\\`、`\n`、`\t` 转义；译文为空的条目忽略
fn parse(source: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let (mut id, mut text) = (None::<String>, None::<String>);
    // 当前续写的是原文还是译文
    let mut in_text = false;
    let mut flush = |id: &mut Option<String>, text: &mut Option<String>| {
        if let (Some(i), Some(t)) = (id.take(), text.take())
            && !i.is_empty()
            && !t.is_empty()
        {
            map.insert(i, t);
        }
    };
    for line in source.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut text);
            id = Some(unquote(rest));
            in_text = false;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            text = Some(unquote(rest));
            in_text = true;
        } else if line.starts_with('"') {
            let target = if in_text { &mut text } else { &mut id };
            if let Some(s) = target {
                s.push_str(&unquote(line));
            }
        }
    }
    flush(&mut id, &mut text);
    map
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_arguments() {
        assert_eq!(fill("删除“{}”？", &[&"甲"]), "删除“甲”？");
        assert_eq!(fill("{1} of {0}", &[&1, &2]), "2 of 1");
        assert_eq!(fill("{{原样}} {}", &[&3]), "{原样} 3");
        assert_eq!(fill("缺少 {}", &[]), "缺少 {}");
    }

    #[test]
    fn parses_po() {
        let po = "# 注释\nmsgid \"@language\"\nmsgstr \"English\"\n\nmsgid \"删除“{}”？\"\nmsgstr \"Delete \\\"{}\\\"?\"\n\nmsgid \"多\"\n\"行\"\nmsgstr \"\"\n\"multi\"\n\nmsgid \"未译\"\nmsgstr \"\"\n";
        let map = parse(po);
        assert_eq!(map["@language"], "English");
        assert_eq!(map["删除“{}”？"], "Delete \"{}\"?");
        assert_eq!(map["多行"], "multi");
        assert!(!map.contains_key("未译"));
    }

    #[test]
    fn builtin_english_is_valid() {
        let map = parse(BUILTIN[1].1);
        assert_eq!(map.get(NAME_KEY).map(String::as_str), Some("English"));
        // 参数个数必须和原文一致，否则会漏掉或多出内容
        for (k, v) in &map {
            let count = |s: &str| fill(s, &[&"\u{1}", &"\u{1}", &"\u{1}", &"\u{1}", &"\u{1}"]).matches('\u{1}').count();
            assert_eq!(count(k), count(v), "参数个数不一致：{k}");
        }
    }
}
