//! 把真实菜单的每一行对应到可管理的菜单项
//!
//! 系统给出的真实菜单只有文本和内部名称，没有注明来自哪个注册表项，这里按以下依据匹配：
//! 1. 内部名称：命令菜单的内部名称就是注册表项名；
//! 2. 扩展菜单：逐个单独加载扩展，看它会产生哪些行；
//! 3. 显示文本：多级菜单没有内部名称，只能比较文本。
//!
//! 都对不上的就是系统自带项（剪切、复制、属性等），只显示，不能开关。

use crate::model::menu::{self, Flag, Kind, MenuItem};
use crate::model::reg;
use crate::model::scene::Subject;
use crate::model::sub::Toggle;
use crate::model::text::strip_mnemonic;
use crate::win32::icon;
use crate::win32::probe::{self, Entry, RealMenu};
use gpui::RenderImage;
use std::sync::Arc;

/// 真实菜单中的一行
#[derive(Clone)]
pub enum Row {
    Separator,
    /// 带文字的分组标题（右键拖拽页按登记位置分组），不是菜单里真实存在的行
    Header(String),
    Line {
        text: String,
        submenu: bool,
        icon: Option<Arc<RenderImage>>,
        /// 对应的菜单项标识；None 为系统自带项
        item: Option<String>,
    },
}

/// 当前不会出现在右键菜单里的项
#[derive(Clone)]
pub struct Hidden {
    pub item: String,
    pub reason: &'static str,
}

#[derive(Clone, Default)]
pub struct Stage {
    pub items: Vec<MenuItem>,
    pub rows: Vec<Row>,
    pub hidden: Vec<Hidden>,
    /// 读取真实菜单失败的原因；此时 `rows` 为空，全部菜单项都在 `hidden` 中
    pub error: Option<String>,
    /// 子菜单页面下方的系统选项及其当前状态
    pub options: Vec<(Toggle, bool)>,
    /// Win+X 中可设为管理员运行的项及其当前状态
    pub run_as: Vec<(String, bool)>,
}

impl Stage {
    pub fn item(&self, id: &str) -> Option<&MenuItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// 由某个菜单项产生的所有行；一个扩展可能一次添加多行
    pub fn lines_of(&self, id: &str) -> Vec<&str> {
        self.rows
            .iter()
            .filter_map(|r| match r {
                Row::Line { text, item: Some(item), .. } if item == id => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// 读取并整理（较慢，应在后台线程调用）
pub fn load(subject: &Subject) -> Stage {
    let items = menu::load(subject);
    let handlers = items
        .iter()
        .filter(|i| i.enabled)
        .filter_map(|i| i.guid().map(str::to_string))
        .collect();
    let real = subject.target().and_then(|t| probe::read(&t, handlers));
    match real {
        Ok(real) => {
            let (rows, hidden) = arrange(&items, &real);
            Stage { items, rows, hidden, ..Default::default() }
        }
        Err(e) => {
            let hidden = items
                .iter()
                .map(|i| Hidden { item: i.id.clone(), reason: if i.enabled { "" } else { "已禁用" } })
                .collect();
            Stage { items, hidden, error: Some(e.to_string()), ..Default::default() }
        }
    }
}

fn normalize(text: &str) -> String {
    strip_mnemonic(text)
        // 制表符后面是快捷键提示
        .split('\t')
        .next()
        .unwrap_or_default()
        // 系统文本里偶尔夹有不可见的零宽字符
        .replace(['\u{200B}', '\u{200E}', '\u{200F}'], "")
        .trim()
        .to_string()
}

fn arrange(items: &[MenuItem], real: &RealMenu) -> (Vec<Row>, Vec<Hidden>) {
    let mut rows: Vec<Row> = Vec::new();
    let mut shown: Vec<&str> = Vec::new();
    for entry in &real.entries {
        if entry.separator {
            // 去掉开头的和连续的分隔线
            if matches!(rows.last(), Some(Row::Line { .. })) {
                rows.push(Row::Separator);
            }
            continue;
        }
        let item = find_item(items, real, entry);
        shown.extend(item.map(|i| i.id.as_str()));
        rows.push(Row::Line {
            text: normalize(&entry.text),
            submenu: entry.submenu,
            icon: entry.icon.as_ref().and_then(icon::from_bitmap),
            item: item.map(|i| i.id.clone()),
        });
    }
    if matches!(rows.last(), Some(Row::Separator)) {
        rows.pop();
    }
    let hidden = items
        .iter()
        .filter(|i| !shown.contains(&i.id.as_str()))
        .map(|i| Hidden { item: i.id.clone(), reason: hidden_reason(i, items, &shown) })
        .collect();
    (rows, hidden)
}

fn find_item<'a>(items: &'a [MenuItem], real: &RealMenu, entry: &Entry) -> Option<&'a MenuItem> {
    let text = normalize(&entry.text);
    let key = |i: &MenuItem| reg::key_name(&i.path).to_lowercase();

    // 1. 内部名称。多处登记了同名项时系统只取优先级最高的，items 已按该优先级排列
    if !entry.verb.is_empty() {
        let verb = entry.verb.to_lowercase();
        let mut named = items.iter().filter(|i| i.is_shell() && key(i) == verb);
        if let Some(first) = named.next() {
            // 第一项可能已禁用而由后面的同名项顶上，文本一致的更可信
            return std::iter::once(first)
                .chain(named)
                .find(|i| i.enabled && normalize(&i.name) == text)
                .or(Some(first));
        }
    }
    // 2. 扩展单独加载时产生过同样的行。有的扩展在不同环境下文字不同（复制路径 / 复制文件地址），
    //    所以内部名称相同也算
    let same = |e: &Entry| {
        !e.separator
            && (normalize(&e.text) == text
                || (!e.verb.is_empty() && e.verb.eq_ignore_ascii_case(&entry.verb)))
    };
    // 有的扩展会转发别人的菜单（快捷方式扩展会带上目标程序的全部菜单），
    // 认错会导致关掉一项却影响一整片，所以先看有没有同名的命令菜单，再取产生行数最少的扩展
    if entry.verb.is_empty() {
        let shell = items.iter().find(|i| i.is_shell() && i.enabled && normalize(&i.name) == text);
        if shell.is_some() {
            return shell;
        }
    }
    let handler = real
        .handlers
        .iter()
        .filter(|(_, entries)| entries.iter().any(same))
        .min_by_key(|(_, entries)| entries.iter().filter(|e| !e.separator).count());
    if let Some(item) = handler.and_then(|(g, _)| items.iter().find(|i| i.guid() == Some(g))) {
        return Some(item);
    }
    // 3. 由系统策略控制的内置项
    let policy = items.iter().find(|i| match &i.kind {
        Kind::Policy { lines, .. } => lines.iter().any(|l| text.starts_with(l)),
        _ => false,
    });
    if policy.is_some() {
        return policy;
    }
    // 4. 显示文本，用于多级菜单和不肯单独加载的扩展。剪切、复制等有固定内部名称的系统项不参与
    (entry.verb.is_empty() && !text.is_empty())
        .then(|| items.iter().find(|i| i.enabled && normalize(&i.name) == text))
        .flatten()
}

fn hidden_reason(item: &MenuItem, items: &[MenuItem], shown: &[&str]) -> &'static str {
    let key = reg::key_name(&item.path);
    let overridden = item.is_shell()
        && items.iter().any(|i| {
            i.is_shell()
                && shown.contains(&i.id.as_str())
                && reg::key_name(&i.path).eq_ignore_ascii_case(key)
        });
    if !item.enabled {
        "已禁用"
    } else if matches!(item.kind, Kind::ShellEx { .. }) && item.guid().is_some_and(menu::is_blocked) {
        "已全局锁定"
    } else if item.flags.contains(&Flag::Extended) {
        "需按住 Shift"
    } else if overridden {
        "已有同名项"
    } else if item.flags.contains(&Flag::OnlyInExplorer) {
        "仅文件夹窗口"
    } else if matches!(item.kind, Kind::Packaged { .. }) {
        // 读取到的是经典菜单，Win11 新式菜单里可能仍会显示
        "经典菜单中没有"
    } else {
        "条件不符"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::menu::Position;

    fn item(id: &str, name: &str, kind: Kind, enabled: bool) -> MenuItem {
        MenuItem {
            id: id.into(),
            kind,
            name: name.into(),
            path: format!(r"HKEY_CLASSES_ROOT\*\shell\{id}"),
            file: None,
            command: None,
            icon: None,
            custom_icon: false,
            enabled,
            multi: false,
            position: Position::Default,
            flags: Vec::new(),
        }
    }

    fn line(text: &str, verb: &str) -> Entry {
        Entry { text: text.into(), verb: verb.into(), ..Default::default() }
    }

    fn sep() -> Entry {
        Entry { separator: true, ..Default::default() }
    }

    fn describe(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Separator => "-".into(),
                Row::Header(t) => format!("[{t}]"),
                Row::Line { text, item, .. } => format!("{text}={}", item.as_deref().unwrap_or("系统")),
            })
            .collect()
    }

    #[test]
    fn keeps_system_order_and_maps_every_kind() {
        let g = "11111111-2222-3333-4444-555555555555";
        let items = vec![
            item("runas", "取得所有权", Kind::Shell, true),
            item("seven", "7-Zip", Kind::Shell, true),
            item("send", "SendTo", Kind::ShellEx { guid: g.into() }, true),
            item("off", "关掉的", Kind::Shell, false),
        ];
        let real = RealMenu {
            entries: vec![
                sep(),
                line("7-Zip", ""),
                line("取得所有权(&A)", "runas"),
                sep(),
                sep(),
                line("发送到(&N)", ""),
                line("剪切(&T)", "cut"),
                sep(),
            ],
            handlers: vec![(g.into(), vec![sep(), line("发送到(&N)", "")])],
        };
        let (rows, hidden) = arrange(&items, &real);
        assert_eq!(
            describe(&rows),
            ["7-Zip=seven", "取得所有权(A)=runas", "-", "发送到(N)=send", "剪切(T)=系统"]
        );
        assert_eq!(hidden.len(), 1);
        assert_eq!((hidden[0].item.as_str(), hidden[0].reason), ("off", "已禁用"));
    }

    #[test]
    fn duplicate_verbs_prefer_the_visible_one() {
        let mut second = item("b", "乙", Kind::Shell, true);
        second.path = r"HKEY_CLASSES_ROOT\AllFilesystemObjects\shell\same".into();
        let mut first = item("a", "甲", Kind::Shell, true);
        first.path = r"HKEY_CLASSES_ROOT\*\shell\same".into();
        let real = RealMenu { entries: vec![line("乙", "same")], handlers: vec![] };
        let (rows, hidden) = arrange(&[first, second], &real);
        assert_eq!(describe(&rows), ["乙=b"]);
        assert_eq!(hidden[0].reason, "已有同名项");
    }

    #[test]
    fn forwarding_handler_does_not_claim_other_menus() {
        let (link, rar) = ("11111111-2222-3333-4444-555555555555", "66666666-2222-3333-4444-555555555555");
        let items = vec![
            item("link", "快捷方式", Kind::ShellEx { guid: link.into() }, true),
            item("rar", "WinRAR 扩展", Kind::ShellEx { guid: rar.into() }, true),
            item("seven", "7-Zip", Kind::Shell, true),
        ];
        let all = vec![line("打开", "open"), line("WinRAR", ""), line("7-Zip", "")];
        let real = RealMenu {
            entries: all.clone(),
            handlers: vec![(link.into(), all), (rar.into(), vec![line("WinRAR", "")])],
        };
        assert_eq!(describe(&arrange(&items, &real).0), ["打开=link", "WinRAR=rar", "7-Zip=seven"]);
    }

    #[test]
    fn handlers_match_by_verb_when_text_differs() {
        let g = "11111111-2222-3333-4444-555555555555";
        let items = vec![item("copy", "复制路径", Kind::ShellEx { guid: g.into() }, true)];
        let real = RealMenu {
            entries: vec![line("复制文件地址(&A)", "copyaspath")],
            handlers: vec![(g.into(), vec![line("复制路径", "CopyAsPath")])],
        };
        assert_eq!(describe(&arrange(&items, &real).0), ["复制文件地址(A)=copy"]);
    }

    #[test]
    fn system_commands_are_not_matched_by_text() {
        // 第三方也叫“复制”时，不能把系统的复制当成它
        let items = vec![item("my_copy", "复制(C)", Kind::Shell, true)];
        let real = RealMenu { entries: vec![line("复制(&C)", "copy")], handlers: vec![] };
        assert_eq!(describe(&arrange(&items, &real).0), ["复制(C)=系统"]);
    }
}
