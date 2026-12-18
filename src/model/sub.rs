//! 系统子菜单和多级命令。Page 决定存储方式，文件路径绝不能交给注册表删除逻辑。
use super::{
    backup,
    menu::{self, Flag, Icon, Kind, MenuItem, Position},
    detail,
    preset::{self, Preset},
    reg, rules,
    scene::{Scene, Subject},
    stage::{Row, Stage},
    text,
};
use crate::win32::{self, links, security};
use std::{
    fs,
    io::{self, Error},
    path::Path,
};
use winreg::{RegValue, enums::REG_BINARY};

const STORE: &str =
    r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\CommandStore\shell";
const ORDER: &str =
    r"HKEY_CURRENT_USER\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Discardable\PostSetup\ShellNew";
const APPS: &str = r"HKEY_CLASSES_ROOT\Applications";
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Root,
    New,
    Send,
    Open,
    WinX,
    /// 右键拖拽菜单
    Drag,
    /// GUID 锁（屏蔽列表）
    Blocked,
    /// 私有菜单存 shell 路径，共享菜单存引用列表所属的父项。
    Private(String),
    Shared(String),
}
#[derive(Clone, Debug)]
pub enum Action {
    Enable(bool),
    Rename(String),
    Command(String),
    Icon(Option<String>),
    Position(Position),
    Flag(Flag, bool),
    Delete,
    Export,
    Add(Draft),
    Copy { parent: Page, items: Vec<MenuItem>, disable: bool },
    Separator,
    Move(isize),
    /// Win+X：设为管理员运行、移到指定分组、新建分组、分组恢复默认
    Admin(bool),
    Regroup(String),
    NewGroup,
    ResetGroup,
    Toggle(Toggle, bool),
    /// 打开或关闭一个常用菜单，字段依次为注册表位置、菜单、开关
    Preset(String, &'static Preset, bool),
    /// 把 GUID 加入 GUID 锁；按屏蔽列表里的值（或 GUID）解除锁定
    Block(String),
    Unblock(String),
    /// 修改一个详细编辑选项（选项标识、新值）
    Detail(String, detail::Value),
}
/// 子菜单的系统级开关
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    LockNew,
    SendDrives,
    FastSendTo,
}
impl Toggle {
    pub fn title(self) -> &'static str {
        match self {
            Self::LockNew => t!("锁定新建菜单"),
            Self::SendDrives => t!("显示可移动磁盘"),
            Self::FastSendTo => t!("快速构建子菜单"),
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::LockNew => t!("防止系统或其他软件改变顺序。锁定期间，新装的软件也加不进来"),
            Self::SendDrives => t!("插入 U 盘等可移动磁盘时，在这里列出它的分区"),
            Self::FastSendTo => t!("关闭后右键菜单弹出更快，但展开“发送到”会变慢"),
        }
    }
    /// 发送到的两个开关：值为 1 表示关闭，不存在表示开启。本机和当前用户两处都要写
    fn values(self) -> [(String, &'static str); 2] {
        let (key, name) = match self {
            Self::SendDrives => (r"Policies\Explorer", "NoDrivesInSendToMenu"),
            _ => ("Explorer", "DelaySendToMenuBuild"),
        };
        ["HKEY_LOCAL_MACHINE", "HKEY_CURRENT_USER"]
            .map(|root| (format!(r"{root}\SOFTWARE\Microsoft\Windows\CurrentVersion\{key}"), name))
    }
    fn get(self) -> bool {
        if self == Self::LockNew {
            return security::is_locked(ORDER);
        }
        self.values().iter().find_map(|(p, n)| reg::get_dword(p, n)) != Some(1)
    }
    fn set(self, on: bool) -> io::Result<()> {
        if self == Self::LockNew {
            if on {
                save_order(Page::New.load()?.items)?;
            }
            return security::set_lock(ORDER, on);
        }
        for (path, name) in self.values() {
            if on {
                reg::delete_value(&path, name)?
            } else {
                reg::create(&path)?;
                reg::set_dword(&path, name, 1)?
            }
        }
        Ok(())
    }
}
/// 按列表写入“新建”的顺序。已锁定时临时解锁，无论写入是否成功都重新锁上
fn save_order(items: Vec<MenuItem>) -> io::Result<()> {
    let ids: Vec<String> = items.into_iter().map(|it| it.id).collect();
    let locked = security::is_locked(ORDER);
    if locked {
        security::set_lock(ORDER, false)?;
    }
    let result = reg::create(ORDER).and_then(|_| {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey_with_flags(ORDER.split_once('\\').unwrap().1, winreg::enums::KEY_SET_VALUE)?
            .set_value("Classes", &ids)
    });
    if locked {
        security::set_lock(ORDER, true)?;
    }
    result
}
#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub name: String,
    pub program: String,
    pub args: String,
    pub icon: String,
    pub multi: bool,
    pub group: String,
}
impl Page {
    pub const TABS: [(Page, &'static str, &'static str); 6] = [
        (Self::New, "新建", "\u{E710}"),
        (Self::Send, "发送到", "\u{E724}"),
        (Self::Open, "打开方式", "\u{E8E5}"),
        (Self::WinX, "Win+X", "\u{E700}"),
        (Self::Drag, "右键拖拽", "\u{E7C2}"),
        (Self::Blocked, "GUID 锁", "\u{E72E}"),
    ];
    pub fn tree(&self) -> bool {
        matches!(self, Self::Private(_) | Self::Shared(_))
    }
    pub fn files(&self) -> bool {
        matches!(self, Self::Send | Self::WinX)
    }
    pub fn child(p: &str) -> Self {
        if reg::get_string(p, "SubCommands").is_some_and(|v| !v.trim().is_empty()) {
            return Self::Shared(p.into());
        }
        let base = reg::get_string(p, "ExtendedSubCommandsKey")
            .filter(|v| !v.is_empty())
            .map(|v| format!(r"HKEY_CLASSES_ROOT\{v}"))
            .unwrap_or_else(|| p.into());
        Self::Private(format!(r"{base}\shell"))
    }
    pub fn load(&self) -> io::Result<Stage> {
        let mut items = vec![];
        let mut run_as = vec![];
        match self {
            Self::Root => unreachable!(),
            // 这两页的行（系统项、分组标题）不是由菜单项逐一生成的，单独整理
            Self::Drag => return Ok(rules::load_drag()),
            Self::Blocked => return Ok(rules::load_blocked()),
            Self::Private(base) => {
                for n in reg::sub_keys(base) {
                    let p = format!(r"{base}\{n}");
                    items.push(if reg::get_dword(&p, "CommandFlags").unwrap_or(0) & 8 != 0 {
                        separator(&p)
                    } else {
                        menu::read_shell(&p)
                    });
                }
            }
            Self::Shared(parent) => {
                for (i, n) in references(parent).iter().enumerate() {
                    let p = format!(r"{STORE}\{n}");
                    let mut item = if n == "|" {
                        separator(&p)
                    } else if !valid_key(n) || !reg::exists(&p) {
                        entry("", &t!("失效引用 · {}", n))
                    } else {
                        menu::read_shell(&p)
                    };
                    // 同一命令或分隔线可出现多次。行号用于单独删除或移位。
                    item.id = format!("{i}:{n}");
                    items.push(item)
                }
            }
            Self::New => {
                let order: Vec<String> =
                    reg::open(ORDER).and_then(|k| k.get_value("Classes")).unwrap_or_default();
                let mut ranked = vec![];
                for ext in reg::sub_keys("HKEY_CLASSES_ROOT")
                    .into_iter()
                    .filter(|s| s.starts_with('.') || s.eq_ignore_ascii_case("Folder"))
                {
                    if let Some(item) = new_entry(&ext) {
                        let rank = match ext.to_lowercase().as_str() {
                            "folder" => 0,
                            ".library-ms" => 1,
                            _ if before(&item) => 2,
                            _ => 3,
                        };
                        ranked.push((
                            rank,
                            order.iter().position(|s| s.eq_ignore_ascii_case(&ext)).unwrap_or(usize::MAX),
                            item,
                        ));
                    }
                }
                ranked.sort_by_key(|(rank, i, _)| (*rank, *i));
                items = ranked.into_iter().map(|(_, _, item)| item).collect()
            }
            Self::Open => items = reg::sub_keys(APPS).iter().filter_map(|n| open_entry(n)).collect(),
            Self::Send | Self::WinX => {
                let winx = *self == Self::WinX;
                for dir in if winx { links::groups()? } else { vec![links::root(false)] } {
                    if winx {
                        let name = dir.file_name().unwrap().to_string_lossy();
                        let mut group = entry(&dir.to_string_lossy(), &name);
                        group.id = group_id(&dir);
                        group.enabled = !links::hidden(&dir)?;
                        items.push(group);
                    }
                    for file in links::files(&dir)? {
                        let n = file.file_name().unwrap().to_string_lossy();
                        if n.eq_ignore_ascii_case("desktop.ini")
                            || winx && (!n.to_lowercase().ends_with(".lnk") || !file.is_file())
                        {
                            continue;
                        }
                        let name = text::resolve(&links::label(&file)).unwrap_or_else(|| {
                            if n.to_lowercase().ends_with(".lnk") {
                                file.file_stem().unwrap().to_string_lossy().into()
                            } else {
                                links::display_name(&file).unwrap_or_else(|| n.to_string())
                            }
                        });
                        let mut item = entry(&file.to_string_lossy(), &name);
                        item.enabled = !links::hidden(&file)?;
                        item.icon = Some(Icon::File(item.path.clone()));
                        // 指向控制面板等系统对象的快捷方式没有目标程序，不能改命令
                        if n.to_lowercase().ends_with(".lnk")
                            && let Ok(info) = links::info(&file)
                            && !info.target.is_empty()
                        {
                            let target = info.target.to_lowercase();
                            if winx && [".exe", ".bat", ".cmd"].iter().any(|e| target.ends_with(e)) {
                                run_as.push((item.id.clone(), info.admin));
                            }
                            item.command = Some(join_command(&info.target, &info.args));
                        }
                        items.push(item);
                    }
                }
                // “发送到”按显示名排序；Win+X 保持由文件名编号决定的顺序
                if !winx {
                    items.sort_by(|a, b| links::compare(&a.name, &b.name));
                }
            }
        }
        let mut rows = vec![];
        for (i, item) in items.iter().enumerate() {
            // Win+X 的分隔线画在组名之前，组名与组内第一项之间没有
            let split = match self {
                Self::WinX => is_group(&item.id),
                _ => i > 0 && !self.same_group(&items[i - 1], item),
            };
            if i > 0 && split {
                rows.push(Row::Separator)
            }
            rows.push(Row::Line {
                text: item.name.clone(),
                submenu: item.multi,
                icon: None,
                item: Some(item.id.clone()),
            })
        }
        let options: &[Toggle] = match self {
            Self::New => &[Toggle::LockNew],
            Self::Send => &[Toggle::SendDrives, Toggle::FastSendTo],
            _ => &[],
        };
        let options = options.iter().map(|t| (*t, t.get())).collect();
        Ok(Stage { items, rows, options, run_as, ..Default::default() })
    }
    fn same_group(&self, a: &MenuItem, b: &MenuItem) -> bool {
        match self {
            Self::New => before(a) == before(b),
            Self::WinX => Path::new(&a.path).parent() == Path::new(&b.path).parent(),
            _ => true,
        }
    }
}
fn entry(p: &str, name: &str) -> MenuItem {
    MenuItem {
        id: p.into(),
        path: p.into(),
        name: name.into(),
        kind: Kind::Shell,
        file: None,
        command: None,
        icon: None,
        custom_icon: false,
        enabled: true,
        multi: false,
        position: Position::Default,
        flags: vec![],
    }
}
fn separator(p: &str) -> MenuItem {
    let mut it = entry(p, t!("──────── 分隔线 ────────"));
    it.enabled = false;
    it.id = format!("divider:{p}");
    it
}
fn group_id(dir: &Path) -> String {
    format!("group:{}", dir.display())
}
/// 该行是 Win+X 的组名，不是菜单项
pub fn is_group(id: &str) -> bool {
    id.starts_with("group:")
}
fn join_command(target: &str, args: &str) -> String {
    format!("\"{target}\" {args}").trim_end().to_string()
}
/// 把一行命令拆成程序和参数。带空格的路径必须加引号，否则无法判断到哪里为止
fn split_command(cmd: &str) -> io::Result<(String, String)> {
    let cmd = cmd.trim();
    let (program, args) = match cmd.strip_prefix('"') {
        Some(rest) => rest.split_once('"').ok_or(Error::other(t!("程序路径缺少右引号")))?,
        None if Path::new(&win32::expand_env(cmd)).is_file() => (cmd, ""),
        None => cmd.split_once(' ').unwrap_or((cmd, "")),
    };
    if !Path::new(&win32::expand_env(program)).exists() {
        return Err(Error::other(t!("找不到该程序，请填写完整路径，含空格时用双引号括起来")));
    }
    Ok((program.into(), args.trim().into()))
}
pub fn divider(it: &MenuItem) -> bool {
    it.id.starts_with("divider:") || it.id.ends_with(":|")
}
fn valid_key(n: &str) -> bool {
    !n.is_empty() && !n.contains(['\\', '/', '\0', ';', '|'])
}
fn references(p: &str) -> Vec<String> {
    reg::get_string(p, "SubCommands")
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}
fn class(ext: &str) -> Option<String> {
    let id = if ext.eq_ignore_ascii_case("Folder") {
        ext.into()
    } else {
        reg::get_string(&format!(r"HKEY_CLASSES_ROOT\{ext}"), "")?
    };
    if !valid_key(&id) {
        return None;
    }
    Some(format!(r"HKEY_CLASSES_ROOT\{id}"))
}
fn named(p: &str, v: &str) -> Option<String> {
    text::resolve(&reg::get_string(p, v)?)
}
fn type_name(p: &str) -> Option<String> {
    named(p, "FriendlyTypeName").or_else(|| named(p, ""))
}
fn new_base(ext: &str, class: &str) -> String {
    let p = format!(r"HKEY_CLASSES_ROOT\{ext}");
    let child = format!(r"{}\{}", p, reg::key_name(class));
    if reg::exists(&child) { child } else { p }
}
fn new_entry(ext: &str) -> Option<MenuItem> {
    let c = class(ext)?;
    let base = new_base(ext, &c);
    let p = ["ShellNew", "-ShellNew"].map(|n| format!(r"{base}\{n}")).into_iter().find(|p| {
        reg::open(p).is_ok_and(|k| {
            ["NullFile", "Data", "FileName", "Directory", "Command"]
                .iter()
                .any(|v| k.get_raw_value(v).is_ok())
        })
    })?;
    let name = reg::get_string(&p, "MenuText")
        .filter(|v| v.starts_with('@'))
        .and_then(|s| text::resolve(&s))
        .unwrap_or(type_name(&c)?);
    // 系统资源中的快捷键后缀只用于 Explorer 菜单，不属于文件类型名。
    let mut it = entry(&p, &text::plain_label(&name));
    it.id = ext.into();
    it.enabled = reg::key_name(&p) == "ShellNew";
    it.file = reg::get_string(&format!(r"{c}\shell\open\command"), "").and_then(|s| text::extract_file(&s));
    it.icon = reg::get_string(&p, "IconPath")
        .or_else(|| reg::get_string(&format!(r"{c}\DefaultIcon"), ""))
        .map(|s| resource(&s))
        .or_else(|| it.file.clone().map(Icon::File));
    Some(it)
}
fn resource(s: &str) -> Icon {
    let (p, i) = text::parse_icon(s);
    Icon::Resource(p, i)
}
fn before(it: &MenuItem) -> bool {
    matches!(it.id.to_lowercase().as_str(), "folder" | ".library-ms" | ".lnk")
        || reg::has_value(&format!(r"{}\Config", it.path), "BeforeSeparator")
}
pub fn fixed(it: &MenuItem) -> bool {
    matches!(it.id.to_lowercase().as_str(), "folder" | ".library-ms")
}
fn open_entry(n: &str) -> Option<MenuItem> {
    if !n.to_lowercase().ends_with(".exe") {
        return None;
    }
    let p = format!(r"{APPS}\{n}");
    let shell = format!(r"{p}\shell");
    let mut verbs = reg::sub_keys(&shell);
    verbs.sort_by_key(|n| !n.eq_ignore_ascii_case("open"));
    for v in verbs {
        let verb = format!(r"{shell}\{v}");
        if reg::has_value(&verb, "NeverDefault") {
            continue;
        }
        let Some(cmd) = reg::get_string(&format!(r"{verb}\command"), "") else { continue };
        let Some(file) = text::extract_file(&cmd).filter(|f| Path::new(f).is_file()) else { continue };
        let mut it = entry(
            &format!(r"{verb}\command"),
            &named(&p, "FriendlyAppName").or_else(|| win32::file_description(&file)).unwrap_or(n.into()),
        );
        it.id = p.clone();
        it.enabled = !reg::has_value(&p, "NoOpenWith");
        it.icon = Some(Icon::File(file.clone()));
        it.file = Some(file);
        it.command = Some(cmd);
        return Some(it);
    }
    None
}

pub fn destination(subject: &Subject) -> String {
    let base = match subject.scene {
        Scene::File => match &subject.sample {
            super::scene::Sample::Extension(e) => format!(r"HKEY_CLASSES_ROOT\SystemFileAssociations\{e}"),
            super::scene::Sample::Path(_, p) => Path::new(p)
                .extension()
                .map(|e| format!(r"HKEY_CLASSES_ROOT\SystemFileAssociations\.{}", e.to_string_lossy()))
                .unwrap_or_else(|| r"HKEY_CLASSES_ROOT\Unknown".into()),
        },
        Scene::LnkFile => r"HKEY_CLASSES_ROOT\lnkfile".into(),
        Scene::ExeFile => r"HKEY_CLASSES_ROOT\exefile".into(),
        _ => subject.sources()[0].clone(),
    };
    format!(r"{base}\shell")
}
fn command(d: &Draft, scene: Scene) -> String {
    let mut cmd = format!("\"{}\"", d.program);
    if !d.args.is_empty() {
        cmd.push(' ');
        cmd.push_str(&d.args)
    }
    if !d.args.contains("%1") && !d.args.to_lowercase().contains("%v") {
        match scene {
            Scene::Folder | Scene::Drive | Scene::Library => cmd.push_str(" \"%V\""),
            Scene::File | Scene::LnkFile | Scene::ExeFile | Scene::UnknownType => cmd.push_str(" \"%1\""),
            _ => {}
        }
    }
    cmd
}
fn add_format(d: &Draft) -> io::Result<String> {
    let ext = format!(".{}", d.name.trim_start_matches('.').to_lowercase());
    if ext.len() < 2 || !valid_key(&ext) || ext.contains(['*', '?', ':', ' ']) {
        return Err(Error::other(t!("请输入有效扩展名")));
    }
    let c = class(&ext)
        .filter(|c| type_name(c).is_some())
        .ok_or(Error::other(t!("请先为扩展名关联程序并设置类型名")))?;
    let base = new_base(&ext, &c);
    if reg::exists(&format!(r"{base}\-ShellNew")) {
        return Err(Error::other(t!("该格式已禁用，请直接打开开关")));
    }
    write_format(&base, &ext, &d.program)?;
    Ok(ext)
}
/// 模板以二进制快照写入，删除源文件不会破坏新建功能。
fn write_format(base: &str, ext: &str, template: &str) -> io::Result<()> {
    let bytes = if template.is_empty() {
        None
    } else {
        let p = Path::new(template);
        if !p.is_file() || !p.extension().is_some_and(|s| s.eq_ignore_ascii_case(&ext[1..])) {
            return Err(Error::other(t!("请选择相同扩展名的本地模板")));
        }
        if p.metadata()?.len() > 1024 * 1024 {
            return Err(Error::other(t!("本程序支持的模板大小上限为 1 MiB")));
        }
        Some(fs::read(p)?)
    };
    reg::insert(&format!(r"{base}\ShellNew"), |k| match bytes {
        None => k.set_value("NullFile", &""),
        Some(bytes) => k.set_raw_value("Data", &RegValue { bytes, vtype: REG_BINARY }),
    })
}
fn add_link(d: &Draft, winx: bool) -> io::Result<String> {
    if d.name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) || d.name.ends_with(['.', ' ']) {
        return Err(Error::other(t!("名称含文件名不允许的字符")));
    }
    let file = if winx {
        let group = links::groups()?
            .into_iter()
            .find(|p| p.file_name().unwrap() == d.group.as_str())
            .ok_or(Error::other(t!("请选择有效的 Win+X 分组")))?;
        links::numbered(&group, &format!("{}.lnk", d.name))?
    } else {
        links::root(false).join(format!("{}.lnk", d.name))
    };
    links::create(&file, &d.program, &d.args, &d.icon, winx)?;
    if winx && let Err(e) = links::rename(&file, &d.name) {
        let _ = fs::remove_file(&file);
        return Err(e);
    }
    Ok(file.to_string_lossy().into())
}
impl Page {
    fn add(&self, subject: &Subject, d: &Draft, sep: bool) -> io::Result<String> {
        // 这两页只填 GUID，由 rules 自己校验
        match self {
            Self::Drag => return rules::add_drag(&d.name, &d.group),
            Self::Blocked => return rules::block(&d.name),
            _ => {}
        }
        if !sep && d.name.trim().is_empty() {
            return Err(Error::other(t!("请填写名称或扩展名")));
        }
        if *self == Self::New {
            let id = add_format(d)?;
            // 锁定后系统只显示已记录的格式，新格式要补进去才会出现
            if Toggle::LockNew.get() {
                save_order(self.load()?.items)?;
            }
            return Ok(id);
        }
        if !sep && !d.multi && !Path::new(&d.program).is_file() {
            return Err(Error::other(t!("请选择存在的程序文件")));
        }
        if self.files() {
            return add_link(d, *self == Self::WinX);
        }
        let open = *self == Self::Open;
        let base = match self {
            Self::Root => destination(subject),
            Self::Private(p) => p.clone(),
            Self::Shared(_) => STORE.into(),
            Self::Open => APPS.into(),
            _ => unreachable!(),
        };
        let mut names = if let Self::Shared(p) = self { references(p) } else { vec![] };
        if sep && let Self::Shared(p) = self {
            let id = format!("{}:|", names.len());
            names.push("|".into());
            reg::set_string(p, "SubCommands", &names.join(";"))?;
            return Ok(id);
        }
        let key = if open {
            let n = Path::new(&d.program).file_name().unwrap().to_string_lossy();
            if !n.to_lowercase().ends_with(".exe") {
                return Err(Error::other(t!("打开方式需要选择 exe 程序")));
            }
            n.into_owned()
        } else {
            next_key(&base)?
        };
        let path = format!(r"{base}\{key}");
        // 已登记的程序可能只缺 open 命令。保留其其他动作和文件关联。
        if open && reg::exists(&path) {
            let target = format!(r"{path}\shell\open\command");
            if open_entry(&key).is_some() {
                return Err(Error::other(t!("此程序已有打开命令，请直接编辑")));
            }
            reg::insert(&target, |k| k.set_value("", &command(d, Scene::File)))?;
            if let Err(e) = reg::set_string(&path, "FriendlyAppName", &d.name) {
                let _ = reg::delete_tree(&target);
                return Err(e);
            }
            return Ok(path);
        }
        if !open && d.name.encode_utf16().count() >= 80 {
            return Err(Error::other(t!("菜单名称需要少于 80 个字符")));
        }
        reg::insert(&path, |k| {
            if sep {
                return k.set_value("CommandFlags", &8u32);
            }
            k.set_value(if open { "FriendlyAppName" } else { "MUIVerb" }, &d.name)?;
            if !d.icon.is_empty() {
                k.set_value("Icon", &d.icon)?
            }
            if d.multi {
                k.set_value("SubCommands", &"")?;
                k.create_subkey("shell")?;
            } else {
                k.create_subkey(if open { r"shell\open\command" } else { "command" })?
                    .0
                    .set_value("", &command(d, if open { Scene::File } else { subject.scene }))?;
            }
            Ok(())
        })?;
        self.publish(path, key, names, sep)
    }
    // 共享菜单必须先创建独立命令再添加引用。挂接失败只回收本次创建的副本。
    fn publish(&self, path: String, key: String, mut names: Vec<String>, sep: bool) -> io::Result<String> {
        if let Self::Shared(p) = self {
            let id = format!("{}:{key}", names.len());
            names.push(key);
            if let Err(e) = reg::set_string(p, "SubCommands", &names.join(";")) {
                let _ = reg::delete_tree(&path);
                return Err(e);
            }
            return Ok(id);
        }
        Ok(if sep { format!("divider:{path}") } else { path })
    }
    /// 只枚举直接母菜单的普通命令。扩展、分隔线和多级菜单不能当作独立命令复制。
    pub fn candidates(&self, subject: &Subject) -> io::Result<Vec<MenuItem>> {
        let mut items = match self {
            Self::Root => menu::load(subject),
            Self::Private(_) | Self::Shared(_) => self.load()?.items,
            _ => return Err(Error::other(t!("当前菜单没有可复制的母菜单"))),
        };
        let mut seen = std::collections::HashSet::new();
        items.retain(|it| {
            it.is_shell()
                && !it.multi
                && !divider(it)
                && it.command.as_ref().is_some_and(|cmd| !cmd.trim().is_empty())
                && !reg::has_value(&format!(r"{}\command", it.path), "DelegateExecute")
                && !reg::has_value(&it.path, "ExplorerCommandHandler")
                && !reg::exists(&format!(r"{}\shell", it.path))
                && seen.insert(it.path.to_lowercase())
        });
        Ok(items)
    }

    fn copy_one(&self, it: &MenuItem) -> io::Result<String> {
        let (base, names) = match self {
            Self::Private(p) => (p.as_str(), vec![]),
            Self::Shared(p) => (STORE, references(p)),
            _ => return Err(Error::other(t!("只能复制到多级菜单"))),
        };
        if base.eq_ignore_ascii_case(&it.path)
            || base.to_lowercase().starts_with(&format!("{}\\", it.path.to_lowercase()))
        {
            return Err(Error::other(t!("不能复制到自身目录内")));
        }
        let key = next_key(base)?;
        let path = format!(r"{base}\{key}");
        let source = reg::open(&it.path)?;
        reg::insert(&path, |dest| {
            // 整棵复制保留原始引号、参数、图标索引、环境变量类型和附加属性。
            source.copy_tree("", dest)?;
            // open 等保留动词有时只靠键名显示名称，换成新编号后须显式保留。
            if named(&it.path, "MUIVerb").is_none() && named(&it.path, "").is_none() {
                dest.set_value("MUIVerb", &it.name)?;
            }
            if !it.enabled {
                let mut copy = it.clone();
                copy.path = path.clone();
                menu::set_enabled(&copy, true)?;
            }
            Ok(())
        })?;
        self.publish(path, key, names, false)
    }

    pub fn copy_batch(
        &self,
        subject: &Subject,
        parent: &Page,
        items: &[MenuItem],
        disable: bool,
    ) -> io::Result<(Option<String>, Option<String>)> {
        if self == parent || !self.tree() {
            return Err(Error::other(t!("请选择有效的上一级菜单")));
        }
        // 子菜单在选择期间被删除或改名时，不要在旧路径上重新创建它。
        let owner = match self {
            Self::Private(base) => reg::parent(base),
            Self::Shared(p) => p,
            _ => unreachable!(),
        };
        if !reg::exists(owner) || matches!(self, Self::Shared(_)) && Self::child(owner) != *self {
            return Err(Error::other(t!("目标菜单已变化，请返回上一级重新进入")));
        }
        if items.is_empty() {
            return Err(Error::other(t!("请先选择菜单")));
        }
        // 排序会交换注册表项名，提交时重新核对，避免对过期路径中的其他程序执行禁用。
        let current = parent.candidates(subject)?;
        let mut selected = None;
        let mut count = 0;
        let mut issues = vec![];
        for item in items {
            let result = current
                .iter()
                .find(|c| {
                    c.path == item.path
                        && c.command == item.command
                        && c.name == item.name
                        && c.enabled == item.enabled
                })
                .ok_or(Error::other(t!("母菜单已变化，请重新选择")))
                .and_then(|it| self.copy_one(it));
            match result {
                Ok(id) => {
                    count += 1;
                    selected = Some(id);
                    if disable
                        && item.enabled
                        && let Err(e) = menu::set_enabled(item, false)
                    {
                        issues.push(t!("{} 已复制，但禁用失败：{}", item.name, e));
                    }
                }
                Err(e) => issues.push(t!("{}：{}", item.name, e)),
            }
        }
        if count == 0 {
            return Err(Error::other(issues.join(t!("；"))));
        }
        let mut msg = t!("已复制 {}/{} 项", count, items.len());
        if !issues.is_empty() {
            msg.push_str(&t!("。{}", issues.join(t!("；"))))
        }
        Ok((selected, Some(msg)))
    }

    /// 返回更新后应选中的行，特别是排序时注册表项名或文件名会改变。
    pub fn apply(
        &self,
        subject: &Subject,
        it: &MenuItem,
        a: &Action,
        auto: bool,
    ) -> io::Result<Option<String>> {
        let p = &it.path;
        if let Action::Add(d) = a {
            return self.add(subject, d, false).map(Some);
        }
        if let Action::Preset(base, p, on) = a {
            return preset::set(base, p, *on, auto);
        }
        // GUID 锁与所在页面无关：真实菜单的详情栏也能直接锁定扩展
        if let Action::Block(g) = a {
            return rules::block(g).map(Some);
        }
        if let Action::Detail(id, v) = a {
            let opt = detail::find(id).ok_or(Error::other(t!("选项已不存在")))?;
            return detail::write(opt, v).map(|_| None);
        }
        if let Action::Unblock(g) = a {
            return rules::unblock(g).map(|_| None);
        }
        if let Action::Toggle(t, on) = a {
            return t.set(*on).map(|_| None);
        }
        if matches!(a, Action::NewGroup) {
            return links::new_group().map(|dir| Some(group_id(&dir)));
        }
        if matches!(a, Action::Separator) {
            return self.add(subject, &Draft::default(), true).map(Some);
        }
        if let Action::Rename(n) = a
            && n.trim().is_empty()
        {
            return Err(Error::other(t!("名称不能为空")));
        }
        if let Self::Shared(parent) = self
            && matches!(a, Action::Delete | Action::Move(_))
        {
            let mut names = references(parent);
            let i = names
                .iter()
                .enumerate()
                .position(|(i, n)| format!("{i}:{n}") == it.id)
                .ok_or(Error::other(t!("引用已改变，请刷新")))?;
            let next = if let Action::Move(delta) = a {
                let j = neighbor(i, *delta, names.len())?;
                names.swap(i, j);
                Some(format!("{j}:{}", names[j]))
            } else {
                if auto {
                    backup::export_auto(parent, t!("多级菜单引用"))?;
                }
                names.remove(i);
                None
            };
            reg::set_string(parent, "SubCommands", &names.join(";"))?;
            return Ok(next);
        }
        if let Action::Move(delta) = a {
            let mut all = self.load()?.items;
            let i = all.iter().position(|e| e.id == it.id).ok_or(Error::other(t!("列表已改变")))?;
            let j = neighbor(i, *delta, all.len())?;
            let other = &all[j];
            if !self.same_group(it, other) {
                return Err(Error::other(t!("不能跨分隔线移动")));
            }
            match self {
                Self::New => {
                    if fixed(it) || fixed(other) {
                        return Err(Error::other(t!("该项位置固定")));
                    }
                    all.swap(i, j);
                    save_order(all)?;
                }
                Self::WinX => {
                    return Ok(Some(
                        links::swap(Path::new(p), Path::new(&other.path))?.to_string_lossy().into(),
                    ));
                }
                Self::Private(base) => {
                    let tmp = format!("MenuStageTemp{}", std::process::id());
                    let tmp_path = format!(r"{base}\{tmp}");
                    let (x, y) = (reg::key_name(p), reg::key_name(&other.path));
                    // 重命名而非复制再删除，以保留权限。每一步失败时按逆序恢复。
                    reg::rename(p, &tmp)?;
                    if let Err(e) = reg::rename(&other.path, x) {
                        let _ = reg::rename(&tmp_path, x);
                        return Err(e);
                    }
                    if let Err(e) = reg::rename(&tmp_path, y) {
                        let _ = reg::rename(p, y);
                        let _ = reg::rename(&tmp_path, x);
                        return Err(e);
                    }
                    return Ok(Some(if divider(it) {
                        format!("divider:{}", other.path)
                    } else {
                        other.path.clone()
                    }));
                }
                _ => return Err(Error::other(t!("不支持排序"))),
            }
            return Ok(None);
        }
        if self.files() {
            let file = Path::new(p);
            match a {
                Action::Enable(on) => links::hide(file, !on)?,
                Action::Rename(n) => links::rename(file, n.trim())?,
                Action::Icon(Some(v)) => links::icon(file, v)?,
                Action::Command(cmd) => {
                    let (target, args) = split_command(cmd)?;
                    links::command(file, &target, &args, *self == Self::WinX)?
                }
                Action::Admin(on) => links::admin(file, *on)?,
                Action::Regroup(dir) => {
                    return Ok(Some(links::regroup(file, Path::new(dir))?.to_string_lossy().into()));
                }
                Action::ResetGroup | Action::Delete if is_group(&it.id) => {
                    if auto {
                        backup::save_file(file, &it.name)?;
                    }
                    if matches!(a, Action::Delete) {
                        links::remove_dir(file)?
                    } else {
                        links::reset_group(file)?
                    }
                }
                Action::Delete => {
                    if !file.is_file() {
                        return Err(Error::other(t!("仅支持移除文件，文件夹请使用隐藏开关")));
                    }
                    if auto {
                        backup::save_file(file, &it.name)?;
                    }
                    let name = links::label(file);
                    links::rename(file, "")?;
                    if let Err(e) = fs::remove_file(file) {
                        let _ = links::rename(file, &name);
                        return Err(e);
                    }
                }
                _ => return Err(Error::other(t!("该文件操作不受支持"))),
            }
            return Ok(None);
        }
        match (self, a) {
            (Self::New, Action::Enable(on)) => reg::rename(p, if *on { "ShellNew" } else { "-ShellNew" })?,
            (Self::New, Action::Rename(n)) => {
                let c = class(&it.id).ok_or(Error::other(t!("文件关联已失效")))?;
                reg::set_string(&c, "FriendlyTypeName", n.trim())?;
                reg::delete_value(p, "MenuText")?
            }
            (Self::New, Action::Icon(Some(v))) => reg::set_string(p, "IconPath", v)?,
            (Self::Open, Action::Enable(true)) => reg::delete_value(&it.id, "NoOpenWith")?,
            (Self::Open, Action::Enable(false)) => reg::set_string(&it.id, "NoOpenWith", "")?,
            (Self::Open, Action::Rename(n)) => reg::set_string(&it.id, "FriendlyAppName", n.trim())?,
            (Self::Open, Action::Command(cmd)) => {
                if cmd.trim().is_empty() {
                    return Err(Error::other(t!("命令不能为空")));
                }
                reg::set_string(p, "", cmd.trim())?
            }
            (_, Action::Delete) => menu::delete(it, auto)?,

            (_, Action::Enable(on)) => menu::set_enabled(it, *on)?,
            (_, Action::Rename(n)) => menu::set_name(it, n)?,
            (_, Action::Command(c)) => menu::set_command(it, c)?,
            (_, Action::Icon(v)) => menu::set_icon(it, v.as_deref())?,
            (_, Action::Position(pos)) => menu::set_position(it, *pos)?,
            (_, Action::Flag(f, on)) => menu::set_flag(it, *f, *on)?,
            _ => unreachable!(),
        }
        Ok(None)
    }
}
/// 固定宽度编号保证 Item10 不会排在 Item2 前面。删除中间项后仍追加到末尾。
fn next_key(base: &str) -> io::Result<String> {
    let max = reg::sub_keys(base)
        .iter()
        .filter_map(|n| n.strip_prefix("Item")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    Ok(format!("Item{:08}", max.checked_add(1).ok_or(Error::other(t!("编号已用完")))?))
}
fn neighbor(i: usize, d: isize, len: usize) -> io::Result<usize> {
    i.checked_add_signed(d).filter(|j| *j < len).ok_or(Error::other(t!("已经在边界了")))
}
pub fn placeholder() -> MenuItem {
    entry("", t!("新菜单"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::scene::Sample;
    #[test]
    fn blank_and_template() -> io::Result<()> {
        let root = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\format{}", std::process::id());
        let path = format!(r"{root}\ShellNew");
        write_format(&root, ".txt", "")?;
        assert!(reg::has_value(&path, "NullFile"));
        assert!(write_format(&root, ".txt", "").is_err());
        reg::delete_tree(&path)?;
        let tmp = std::env::temp_dir().join(format!("MenuStageTemplate-{}.txt", std::process::id()));
        let bytes = b"\x00\x01\xff";
        use std::io::Write;
        fs::File::create_new(&tmp)?.write_all(bytes)?;
        assert!(write_format(&root, ".docx", &tmp.to_string_lossy()).is_err());
        write_format(&root, ".txt", &tmp.to_string_lossy())?;
        fs::remove_file(tmp)?;
        let value = reg::open(&path)?.get_raw_value("Data")?;
        assert_eq!(value.vtype, REG_BINARY);
        assert_eq!(value.bytes, bytes);
        reg::rename(&path, "-ShellNew")?;
        assert!(!reg::exists(&path));
        reg::delete_tree(&root)
    }
    #[test]
    fn command_arguments() {
        let mut d = Draft { program: "a b.exe".into(), ..Default::default() };
        assert_eq!(command(&d, Scene::Folder), r#""a b.exe" "%V""#);
        assert_eq!(command(&d, Scene::Background), r#""a b.exe""#);
        d.args = "--file \"%1\"".into();
        assert_eq!(command(&d, Scene::File), r#""a b.exe" --file "%1""#);
    }
    #[test]
    fn shortcut_commands_split_and_join() -> io::Result<()> {
        let exe = std::env::current_exe()?.display().to_string();
        assert_eq!(split_command(&join_command(&exe, "-a \"b c\""))?, (exe.clone(), "-a \"b c\"".into()));
        assert_eq!(split_command(&join_command(&exe, ""))?, (exe, String::new()));
        assert_eq!(split_command(r"%SystemRoot%\explorer.exe /e")?.1, "/e");
        assert!(split_command(r#""C:\没有右引号"#).is_err());
        assert!(split_command("missing-program.exe").is_err());
        Ok(())
    }
    #[test]
    fn copy_from_immediate_parent() -> io::Result<()> {
        let root = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\copy{}", std::process::id());
        let parent = Page::Private(format!(r"{root}\shell"));
        let subject = Subject { scene: Scene::Folder, sample: Sample::Extension(".txt") };
        let mut d = Draft { name: "IDE".into(), multi: true, ..Default::default() };
        let folder = parent.add(&subject, &d, false)?;
        let child = Page::child(&folder);
        parent.add(&subject, &Draft::default(), true)?;
        d.multi = false;
        d.program = std::env::current_exe()?.display().to_string();
        d.args = "--打开 \"测试 1\"".into();
        d.icon = "shell32.dll,4".into();
        for name in ["A", "B", "C"] {
            d.name = name.into();
            parent.add(&subject, &d, false)?;
        }
        let initial = parent.candidates(&subject)?;
        assert_eq!(initial.len(), 3);
        reg::set_dword(&initial[0].path, "Example", 42)?;
        menu::set_enabled(&initial[1], false)?;
        let candidates = parent.candidates(&subject)?;
        child.copy_batch(&subject, &parent, &candidates[..2], false)?;
        let copies = child.candidates(&subject)?;
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[0].command, candidates[0].command);
        assert_eq!(copies[0].icon, candidates[0].icon);
        assert_eq!(reg::get_dword(&copies[0].path, "Example"), Some(42));
        assert!(copies.iter().all(|it| it.enabled));
        menu::set_name(&copies[0], "独立副本")?;
        let original = parent.candidates(&subject)?;
        assert_eq!(original[0].name, "A");
        assert!(original[0].enabled && !original[1].enabled);
        // 模拟选择后另一个程序更改命令，变化的项不能被禁用。
        menu::set_command(&original[0], "changed.exe")?;
        let (_, message) =
            child.copy_batch(&subject, &parent, &[original[0].clone(), original[2].clone()], true)?;
        assert!(message.unwrap().contains("1/2"));
        let current = parent.candidates(&subject)?;
        assert!(current[0].enabled && !current[2].enabled);
        assert_eq!(child.candidates(&subject)?.len(), 3);
        assert!(child.copy_batch(&subject, &child, &copies, true).is_err());
        reg::delete_tree(&folder)?;
        assert!(child.copy_batch(&subject, &parent, &current[..1], true).is_err());
        assert!(!reg::exists(&folder));
        assert!(parent.candidates(&subject)?[0].enabled);
        reg::delete_tree(&root)
    }
    #[test]
    fn nested_and_shared() -> io::Result<()> {
        let root = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\sub{}", std::process::id());
        let page = Page::Private(format!(r"{root}\shell"));
        let s = Subject { scene: Scene::File, sample: Sample::Extension(".txt") };
        let mut d = Draft { name: "工具".into(), multi: true, ..Default::default() };
        let parent = page.add(&s, &d, false)?;
        let children = Page::child(&parent);
        d.name = "测试".into();
        d.multi = false;
        d.program = std::env::current_exe()?.display().to_string();
        let first = children.add(&s, &d, false)?;
        children.add(&s, &Draft::default(), true)?;
        let stage = children.load()?;
        assert!(divider(&stage.items[1]));
        assert!(stage.items[0].command.as_ref().unwrap().ends_with("\"%1\""));
        children.apply(&s, &stage.items[1], &Action::Move(-1), false)?;
        let stage = children.load()?;
        assert!(divider(&stage.items[0]));
        assert_eq!(stage.items[0].path, first);
        children.apply(&s, &stage.items[0], &Action::Delete, false)?;
        assert_eq!(children.load()?.items.len(), 1);
        reg::set_string(&parent, "SubCommands", "missing;|;missing")?;
        let shared = Page::child(&parent);
        let rows = shared.load()?;
        shared.apply(&s, &rows.items[2], &Action::Move(-1), false)?;
        assert_eq!(references(&parent), ["missing", "missing", "|"]);
        shared.apply(&s, &rows.items[0], &Action::Delete, false)?;
        assert_eq!(references(&parent), ["missing", "|"]);
        reg::delete_tree(&root)
    }
    #[test]
    #[ignore = "只读检查本机系统菜单，依赖用户环境"]
    fn inspect_pages() {
        for (page, title, _) in Page::TABS {
            let stage = page.load().unwrap();
            println!("{title} {}", stage.items.len());
            if page == Page::New {
                assert!(stage.items.iter().any(|e| e.id.eq_ignore_ascii_case("Folder")))
            }
        }
    }
}
