//! 详细编辑：WinRAR、7-Zip 等软件自带的菜单选项，以及资源管理器的几项相关设置
//!
//! 规则来自 ContextMenuManager 的 DetailedEditDic.xml。每个 Group 是一个软件，用 Guid 判断是否安装；
//! 每个 Item 是一个选项，由一条或多条 Rule 决定它读写哪里：
//! - 开关：按顺序看每条规则，当前值等于 On 即为开、等于 Off 即为关；都不匹配就看下一条，全都不匹配算开。
//!   On / Off 属性缺省表示“值不存在”。切换时每条规则都写入对应的值（缺省则删除该值）。
//! - 数字（IsNumberItem）：DWORD，不存在时为 Default。
//! - 文字（IsStringItem）：REG_SZ。
//! - IsIniGroup 的分组改 ini 文件而不是注册表。
//!
//! 资源管理器、任务栏、开始菜单 3 组不对应具体菜单，放在“程序设置”页，并去掉了影响面很大的策略项。

use super::{guid, reg, text};
use crate::win32;
use std::io::{self, Error};
use winreg::RegValue;
use winreg::enums::{REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_SZ, RegType};

/// 系统分组的 GUID 及在“程序设置”里显示的标题
const SYSTEM_GROUPS: [(&str, &str); 3] = [
    ("20d04fe0-3aea-1069-a2d8-08002b30309d", "文件资源管理器"),
    ("90aa3a4e-1cba-4233-b8bb-535773d48449", "任务栏"),
    ("470c0ebd-5d73-4d58-9ced-e91e22e23282", "开始菜单"),
];

/// 不收录的高风险策略：整个关掉右键菜单、锁死任务栏或开始菜单、隐藏固定列表等。
/// 按规则里的值名判断，命中任意一条整项去掉
const RISKY_VALUES: [&str; 8] = [
    "NoViewContextMenu",
    "NoTrayContextMenu",
    "TaskbarLockAll",
    "NoToolbarsOnTaskbar",
    "TaskbarNoPinnedList",
    "DisableContextMenusInStart",
    "NoChangeStartMenu",
    "NoUninstallFromStart",
];

/// 规则里的一个期望值；None 表示“值不存在”
type Expect = Option<String>;

#[derive(Debug, Clone)]
struct RegRule {
    path: String,
    name: String,
    kind: RegType,
    on: Expect,
    off: Expect,
}

#[derive(Debug, Clone)]
enum Store {
    Reg(Vec<RegRule>),
    Ini { file: String, section: String, key: String, on: Expect, off: Expect },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    Switch,
    Number { min: i64, max: i64, default: i64 },
    Text,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Number(i64),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Opt {
    /// 稳定标识：分组序号:选项序号
    pub id: String,
    pub text: String,
    pub tip: Option<String>,
    /// 改动后要重启资源管理器才生效
    pub restart: bool,
    pub control: Control,
    store: Store,
}

#[derive(Debug, Clone)]
pub struct Group {
    pub title: String,
    pub system: bool,
    guids: Vec<String>,
    pub options: Vec<Opt>,
}

/// 全部分组，已按系统版本和高风险名单过滤（解析一次后缓存）
/// 文字随界面语言变化，所以按语言缓存；切换语言时重新解析一次（旧结果很小，直接留在内存里）
fn groups() -> &'static [Group] {
    static CACHE: parking_lot::Mutex<Option<(String, &'static [Group])>> = parking_lot::Mutex::new(None);
    let lang = crate::i18n::current();
    let mut cache = CACHE.lock();
    if let Some((l, g)) = cache.as_ref()
        && *l == lang
    {
        return g;
    }
    let groups: &'static [Group] =
        Box::leak(parse(include_str!("../../assets/dic/DetailedEditDic.xml"), &os_version()).into_boxed_slice());
    *cache = Some((lang, groups));
    groups
}

/// 与某个扩展 GUID 对应的软件分组
pub fn for_guid(id: &str) -> Option<&'static Group> {
    groups().iter().find(|g| !g.system && g.guids.iter().any(|x| x == id))
}

/// 放在“程序设置”里的系统分组
pub fn system() -> impl Iterator<Item = &'static Group> {
    groups().iter().filter(|g| g.system)
}

pub fn find(id: &str) -> Option<&'static Opt> {
    groups().iter().flat_map(|g| &g.options).find(|o| o.id == id)
}

// ==================== 解析 ====================

/// 当前系统版本，如 [10, 0, 22631]
fn os_version() -> Vec<u64> {
    let key = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    vec![
        reg::get_dword(key, "CurrentMajorVersionNumber").unwrap_or(10) as u64,
        reg::get_dword(key, "CurrentMinorVersionNumber").unwrap_or(0) as u64,
        reg::get_string(key, "CurrentBuildNumber").and_then(|b| b.parse().ok()).unwrap_or(0),
    ]
}

/// 按分量比较版本号，短的一方补 0
fn compare_version(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n).map(|i| at(a, i).cmp(&at(b, i))).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
}

/// `<OSVersion Compare='>='>10.0.17134</OSVersion>` 是否全部满足
fn os_matches(item: roxmltree::Node, os: &[u64]) -> bool {
    use std::cmp::Ordering::*;
    item.children().filter(|n| n.has_tag_name("OSVersion")).all(|n| {
        let want: Vec<u64> = n.text().unwrap_or("").trim().split('.').filter_map(|s| s.parse().ok()).collect();
        let ord = compare_version(os, &want);
        match n.attribute("Compare").unwrap_or("=") {
            ">" => ord == Greater,
            ">=" => ord != Less,
            "<" => ord == Less,
            "<=" => ord != Greater,
            "!=" => ord != Equal,
            _ => ord == Equal,
        }
    })
}

/// 没有 Culture 子元素的 Text / Tip 是中文默认文本，带 `<Culture>en-US</Culture>` 的是对应语言的文本。
/// 优先取当前界面语言的，没有就用中文；`@dll,-编号` 形式要从资源里取
fn localized(node: roxmltree::Node, tag: &str) -> Option<String> {
    let lang = crate::i18n::current();
    let culture = |n: &roxmltree::Node| {
        n.children().find(|c| c.has_tag_name("Culture")).and_then(|c| c.text()).map(str::trim).map(str::to_string)
    };
    let all: Vec<_> = node.children().filter(|n| n.has_tag_name(tag)).collect();
    let v = all
        .iter()
        .find(|n| culture(n).is_some_and(|c| c.eq_ignore_ascii_case(&lang)))
        .or_else(|| all.iter().find(|n| culture(n).is_none()))?
        .attribute("Value")?;
    Some(if v.starts_with('@') { text::resolve(v).unwrap_or_else(|| v.into()) } else { v.into() })
}

fn child_text<'a>(node: roxmltree::Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    node.children().find(|n| n.has_tag_name(tag))?.text().map(str::trim)
}

fn has(node: roxmltree::Node, tag: &str) -> bool {
    node.children().any(|n| n.has_tag_name(tag))
}

fn parse(source: &str, os: &[u64]) -> Vec<Group> {
    let Ok(doc) = roxmltree::Document::parse(source) else { return vec![] };
    let mut groups = vec![];
    for (gi, g) in doc.root_element().children().filter(|n| n.has_tag_name("Group")).enumerate() {
        let guids: Vec<String> = g
            .children()
            .filter(|n| n.has_tag_name("Guid"))
            .filter_map(|n| guid::parse(n.text()?))
            .collect();
        let system = SYSTEM_GROUPS.iter().find(|(id, _)| guids.iter().any(|x| x == id));
        let ini = has(g, "IsIniGroup");
        let base = child_text(g, if ini { "FilePath" } else { "RegPath" }).unwrap_or("").to_string();
        let mut options = vec![];
        for (ii, it) in g.children().filter(|n| n.has_tag_name("Item")).enumerate() {
            if !os_matches(it, os) {
                continue;
            }
            if let Some(opt) = parse_item(it, &base, ini, format!("{gi}:{ii}")) {
                options.push(opt)
            }
        }
        if options.is_empty() {
            continue;
        }
        let title = match system {
            Some((_, title)) => crate::i18n::tr(title).to_string(),
            None => localized(g, "Text")
                .or_else(|| guids.first().and_then(|id| guid::name(id)))
                .unwrap_or_else(|| t!("软件设置").into()),
        };
        groups.push(Group { title, system: system.is_some(), guids, options });
    }
    groups
}

fn parse_item(it: roxmltree::Node, base: &str, ini: bool, id: String) -> Option<Opt> {
    let rules: Vec<_> = it.children().filter(|n| n.has_tag_name("Rule")).collect();
    let first = *rules.first()?;
    if rules.iter().any(|r| RISKY_VALUES.iter().any(|v| r.attribute("ValueName") == Some(v))) {
        return None;
    }
    let expect = |r: roxmltree::Node, a: &str| r.attribute(a).map(str::to_string);
    let control = if has(it, "IsNumberItem") {
        let num = |a: &str, d: i64| first.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(d);
        Control::Number { min: num("Min", i64::from(i32::MIN)), max: num("Max", i64::from(i32::MAX)), default: num("Default", 0) }
    } else if has(it, "IsStringItem") {
        Control::Text
    } else {
        Control::Switch
    };
    let store = if ini {
        let file = first.attribute("FilePath").filter(|f| !f.is_empty()).unwrap_or(base);
        Store::Ini {
            file: win32::expand_env(file),
            section: first.attribute("Section")?.into(),
            key: first.attribute("KeyName")?.into(),
            on: expect(first, "On"),
            off: expect(first, "Off"),
        }
    } else {
        Store::Reg(
            rules
                .iter()
                .map(|r| {
                    // 省略为分组主路径；以 \ 开头为主路径下的子项
                    let path = match r.attribute("RegPath").unwrap_or("") {
                        "" => base.to_string(),
                        p if p.starts_with('\\') => format!("{base}{p}"),
                        p => p.to_string(),
                    };
                    let kind = match r.attribute("ValueKind").unwrap_or("REG_DWORD") {
                        "REG_SZ" => REG_SZ,
                        "REG_EXPAND_SZ" => REG_EXPAND_SZ,
                        "REG_BINARY" => REG_BINARY,
                        _ => if control == Control::Text { REG_SZ } else { REG_DWORD },
                    };
                    RegRule { path, name: r.attribute("ValueName").unwrap_or("").into(), kind, on: expect(*r, "On"), off: expect(*r, "Off") }
                })
                .collect(),
        )
    };
    Some(Opt {
        id,
        text: localized(it, "Text")?,
        tip: localized(it, "Tip"),
        restart: has(it, "RestartExplorer"),
        control,
        store,
    })
}

// ==================== 读写 ====================

/// 把规则里的文字值转成注册表数据
fn encode(kind: RegType, v: &str) -> io::Result<RegValue> {
    let bytes = match kind {
        REG_DWORD => {
            let n: i64 = v.trim().parse().map_err(|_| Error::other(t!("无效的数字：{}", v)))?;
            (n as u32).to_le_bytes().to_vec()
        }
        REG_BINARY => v
            .split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).map_err(|_| Error::other(t!("无效的二进制值：{}", v))))
            .collect::<io::Result<Vec<u8>>>()?,
        // REG_SZ / REG_EXPAND_SZ：UTF-16 加结尾的 0
        _ => v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
    };
    Ok(RegValue { bytes, vtype: kind })
}

/// 读取规则对应的值；不存在或类型不符时返回 None
fn read_raw(r: &RegRule) -> Option<RegValue> {
    reg::open(&r.path).ok()?.get_raw_value(&r.name).ok().filter(|v| v.vtype == r.kind)
}

/// 当前值是否等于期望值。文字不区分大小写（与原项目一致）
fn same(r: &RegRule, current: &Option<RegValue>, expect: &Expect) -> bool {
    match (current, expect) {
        (None, None) => true,
        (Some(cur), Some(want)) => match encode(r.kind.clone(), want) {
            Ok(w) if matches!(r.kind, REG_SZ | REG_EXPAND_SZ) => {
                decode_text(&cur.bytes).eq_ignore_ascii_case(&decode_text(&w.bytes))
            }
            Ok(w) => cur.bytes == w.bytes,
            Err(_) => false,
        },
        _ => false,
    }
}

fn decode_text(bytes: &[u8]) -> String {
    let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn write_raw(r: &RegRule, v: &Expect) -> io::Result<()> {
    match v {
        None => reg::delete_value(&r.path, &r.name),
        Some(v) => {
            reg::create(&r.path)?;
            let value = encode(r.kind.clone(), v)?;
            reg::set_raw(&r.path, &r.name, &value)
        }
    }
}

pub fn read(o: &Opt) -> Value {
    match (&o.store, o.control) {
        (Store::Ini { file, section, key, on, .. }, Control::Switch) => {
            Value::Bool(win32::ini_get(file, section, key) == *on)
        }
        (Store::Ini { file, section, key, .. }, Control::Number { default, .. }) => {
            Value::Number(win32::ini_get(file, section, key).and_then(|v| v.trim().parse().ok()).unwrap_or(default))
        }
        (Store::Ini { file, section, key, .. }, Control::Text) => {
            Value::Text(win32::ini_get(file, section, key).unwrap_or_default())
        }
        (Store::Reg(rules), Control::Switch) => {
            for (i, r) in rules.iter().enumerate() {
                let current = read_raw(r);
                // 值不存在时交给后面的规则判断，最后一条才按“不存在”比较
                if current.is_none() && i + 1 < rules.len() {
                    continue;
                }
                if same(r, &current, &r.on) {
                    return Value::Bool(true);
                }
                if same(r, &current, &r.off) {
                    return Value::Bool(false);
                }
            }
            Value::Bool(true)
        }
        (Store::Reg(rules), Control::Number { default, .. }) => Value::Number(
            rules
                .first()
                .and_then(read_raw)
                .filter(|v| v.bytes.len() >= 4)
                .map(|v| i64::from(u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]])))
                .unwrap_or(default),
        ),
        (Store::Reg(rules), Control::Text) => {
            Value::Text(rules.first().and_then(read_raw).map(|v| decode_text(&v.bytes)).unwrap_or_default())
        }
    }
}

pub fn write(o: &Opt, value: &Value) -> io::Result<()> {
    match (value, o.control) {
        (Value::Bool(on), Control::Switch) => match &o.store {
            Store::Reg(rules) => {
                for r in rules {
                    write_raw(r, if *on { &r.on } else { &r.off })?
                }
                Ok(())
            }
            Store::Ini { file, section, key, on: v_on, off: v_off } => {
                win32::ini_set(file, section, key, if *on { v_on.as_deref() } else { v_off.as_deref() })
            }
        },
        (Value::Number(n), Control::Number { min, max, .. }) => {
            if !(min..=max).contains(n) {
                return Err(Error::other(t!("请输入 {} 到 {} 之间的数字", min, max)));
            }
            set_text(o, &n.to_string())
        }
        (Value::Text(t), Control::Text) => set_text(o, t),
        _ => Err(Error::other(t!("选项类型不符"))),
    }
}

/// 数字和文字项只用第一条规则
fn set_text(o: &Opt, v: &str) -> io::Result<()> {
    match &o.store {
        Store::Reg(rules) => write_raw(rules.first().ok_or(Error::other(t!("规则为空")))?, &Some(v.into())),
        Store::Ini { file, section, key, .. } => win32::ini_set(file, section, key, Some(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_parses_and_filters() {
        let all = parse(include_str!("../../assets/dic/DetailedEditDic.xml"), &[10, 0, 22631]);
        assert!(all.len() >= 10);
        assert_eq!(all.iter().filter(|g| g.system).count(), 3);
        let names: Vec<&str> = all.iter().flat_map(|g| &g.options).map(|o| o.text.as_str()).collect();
        assert!(names.iter().any(|n| n.contains("快捷方式")));
        // 高风险项与旧系统专属项都不收录
        assert!(!all.iter().flat_map(|g| &g.options).any(|o| match &o.store {
            Store::Reg(rules) => rules.iter().any(|r| RISKY_VALUES.contains(&r.name.as_str())),
            _ => false,
        }));
        assert!(!names.contains(&"使用经典紧凑右键菜单"));
        let rar = all.iter().find(|g| g.guids.iter().any(|x| x == "b41db860-64e4-11d2-9906-e49fadc173ca")).unwrap();
        assert_eq!(rar.title, "WinRAR");
    }

    #[test]
    fn rules_read_and_write_round_trip() -> io::Result<()> {
        let root = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\detail{}", std::process::id());
        let xml = format!(
            r#"<Data><Group><Text Value='测试'/><RegPath>{root}</RegPath>
            <Item><Text Value='开关'/><Rule RegPath='\A' ValueName='X' On='1' Off='0'/></Item>
            <Item><Text Value='后缀'/><Rule ValueName='T' On='%s' ValueKind='REG_SZ'/><Rule ValueName='B' On='00 01' ValueKind='REG_BINARY'/></Item>
            <Item><Text Value='数量'/><IsNumberItem/><Rule ValueName='N' Min='1' Max='9' Default='5'/></Item>
            <Item><Text Value='名称'/><IsStringItem/><Rule ValueName='S'/></Item>
            <Item><Text Value='旧系统'/><OSVersion Compare='&lt;'>6.0</OSVersion><Rule ValueName='O'/></Item>
            </Group></Data>"#
        );
        let groups = parse(&xml, &[10, 0, 22631]);
        let o = &groups[0].options;
        assert_eq!(o.len(), 4);
        // 不存在时算开
        assert_eq!(read(&o[0]), Value::Bool(true));
        write(&o[0], &Value::Bool(false))?;
        assert_eq!(reg::get_dword(&format!(r"{root}\A"), "X"), Some(0));
        assert_eq!(read(&o[0]), Value::Bool(false));
        // 两条规则都写，第一条不存在时看第二条
        assert_eq!(read(&o[1]), Value::Bool(false));
        write(&o[1], &Value::Bool(true))?;
        assert_eq!(reg::get_string(&root, "T").as_deref(), Some("%s"));
        assert_eq!(read(&o[1]), Value::Bool(true));
        write(&o[1], &Value::Bool(false))?;
        assert!(!reg::has_value(&root, "T") && !reg::has_value(&root, "B"));
        assert_eq!(read(&o[2]), Value::Number(5));
        assert!(write(&o[2], &Value::Number(10)).is_err());
        write(&o[2], &Value::Number(7))?;
        assert_eq!(read(&o[2]), Value::Number(7));
        write(&o[3], &Value::Text("你好".into()))?;
        assert_eq!(read(&o[3]), Value::Text("你好".into()));
        reg::delete_tree(&root)
    }
}
