//! 主界面（“所见即所得”布局）
//!
//! ```text
//! ┌ 标题栏 ─────────────────────────────┐
//! │ 大类：常用场景  文件类型  程序设置      │
//! │ 场景：[文件] 文件夹 目录 桌面 …        │
//! ├──────────────────────┬──────────────┤
//! │   模拟的右键菜单        │  选中项详情    │
//! └──────────────────────┴──────────────┘
//! ```

use crate::i18n;
use crate::model::config::{Config, ThemeMode};
use crate::model::menu::{self, Flag, Icon, Kind, MenuItem, Position};
use crate::model::scene::{COMMON_EXTENSIONS, Group, Sample, Scene, Subject};
use crate::model::stage::{self, Row, Stage};
use crate::model::{
    backup::{self, Record},
    detail, guid,
    preset::{self, Entry as PresetEntry},
    uwp,
};
use crate::ui::text_input::{TextInput, TextInputEvent};
use crate::ui::theme::Theme;
use crate::win32::{self, icon::IconCache};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, PathPromptOptions, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, WindowControlArea, div, img, prelude::*, px,
    rgba,
};
use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// 正在编辑的字段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Command,
}

struct Editor {
    field: Field,
    input: Entity<TextInput>,
    _subscription: Subscription,
}

use crate::model::sub::{self, Action, Draft, Page, Toggle};
mod options;
mod submenu;
mod updates;
use options::RuleEdit;
use updates::UpdateState;
use submenu::Form;

/// 等待用户确认的操作
struct Confirm {
    title: SharedString,
    body: SharedString,
    button: SharedString,
    danger: bool,
    then: Pending,
}

enum Pending {
    Item(Box<MenuItem>, Action),
    /// 还原（true）或删除（false）一条备份
    Backup(Record, bool),
    RestartExplorer,
    /// 下载并安装新版本
    Update,
}

/// 底部提示
struct Notice {
    text: SharedString,
    error: bool,
    /// 提示编号，用于让过期的自动关闭计时失效
    id: usize,
}

pub struct AppView {
    config: Config,
    theme: Theme,
    readonly: bool,
    group: Group,
    /// 每个大类最后停留的场景，切回来时恢复
    last_scene: [Scene; 2],
    page: Page,
    last_sub: Page,
    trail: Vec<(Page, String, String)>,
    form: Option<Form>,
    /// 右侧的常用菜单面板；None 表示没有打开
    presets: Option<Vec<PresetEntry>>,
    /// 当前右键的对象
    subject: Subject,
    stage: Stage,
    /// 看过的菜单。读取真实菜单要一两秒，切回来时先显示上次的结果再后台更新
    visited: Vec<(Subject, Stage)>,
    selected: Option<String>,
    /// 真实菜单中点中的是哪一行。一个扩展可能产生好几行，选中按扩展记，高亮只给这一行；
    /// None 或已失效时高亮该扩展的第一行
    selected_line: Option<usize>,
    loading: bool,
    /// 加载序号：快速切换场景时丢弃过时的结果
    generation: usize,
    /// 有修改正在后台执行，期间忽略新的修改
    busy: bool,
    editor: Option<Editor>,
    confirm: Option<Confirm>,
    notice: Option<Notice>,
    notice_seq: usize,
    explorer_dirty: bool,
    /// 设置页列出的备份，进入设置页和还原、删除后重新读取
    backups: Vec<Record>,
    icons: IconCache,
    menu_scroll: ScrollHandle,
    /// 当前显示的详细编辑选项的值，切换选中项、进入设置页和修改后重新读取
    rule_values: Vec<(String, detail::Value)>,
    /// 正在编辑的数字或文字选项
    rule_edit: Option<RuleEdit>,
    update: UpdateState,
    /// 设置页可选的语言（代码、显示名），进入设置页时读取
    languages: Vec<(String, String)>,
    /// 是否在底部提示新版本（忽略此版后不再提示）
    update_bar: bool,
}

impl AppView {
    pub fn new(readonly: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::load();
        let mut view = Self {
            theme: Theme::current(config.theme),
            config,
            readonly,
            group: Group::Common,
            last_scene: [Scene::File, Scene::LnkFile],
            page: Page::Root,
            last_sub: Page::New,
            trail: vec![],
            form: None,
            presets: None,
            subject: Subject { scene: Scene::File, sample: Sample::Extension(".txt") },
            stage: Stage::default(),
            visited: Vec::new(),
            selected: None,
            selected_line: None,
            loading: false,
            generation: 0,
            busy: false,
            editor: None,
            confirm: None,
            notice: None,
            notice_seq: 0,
            explorer_dirty: false,
            backups: vec![],
            icons: IconCache::new(),
            menu_scroll: ScrollHandle::new(),
            rule_values: vec![],
            rule_edit: None,
            update: UpdateState::Idle,
            languages: vec![],
            update_bar: false,
        };
        view.reload(cx);
        view.auto_check_update(cx);
        win32::action::accept_drops(win32::window_handle(window));
        cx.observe_window_activation(window, |view, window, cx| {
            // 切回窗口时同步一次系统颜色（用户可能刚在系统设置里改过）
            if window.is_window_active() {
                view.refresh_theme(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |view, _, cx| view.refresh_theme(cx)).detach();
        // 图标在后台线程加载，定时检查是否有新结果需要重绘
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(60)).await;
                let alive = this.update(cx, |view, cx| {
                    if view.icons.poll() {
                        cx.notify();
                    }
                    if let Some(path) = win32::action::take_dropped() {
                        view.open_path(path, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    }

    fn refresh_theme(&mut self, cx: &mut Context<Self>) {
        let theme = Theme::current(self.config.theme);
        if theme != self.theme {
            self.theme = theme;
            if let Some(form) = &self.form {
                for input in &form.fields {
                    input.update(cx, |i, _| i.update_theme(theme));
                }
            }
            if let Some(editor) = &self.editor {
                editor.input.update(cx, |input, _| input.update_theme(theme));
            }
            cx.notify();
        }
    }

    // ==================== 数据 ====================

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let (generation, subject) = (self.generation, self.subject.clone());
        self.loading = true;
        if self.presets.is_some() {
            self.load_presets(cx);
        }
        let page = self.page.clone();
        cx.spawn(async move |this, cx| {
            let query = subject.clone();
            let stage = cx
                .background_executor()
                .spawn(async move {
                    if page == Page::Root {
                        stage::load(&query)
                    } else {
                        page.load()
                            .unwrap_or_else(|e| Stage { error: Some(e.to_string()), ..Default::default() })
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                if view.page == Page::Root {
                    view.visited.retain(|(s, _)| *s != subject);
                    view.visited.push((subject, stage.clone()));
                }
                view.stage = stage;
                view.loading = false;
                view.ensure_selection();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 打开常用菜单面板，或刷新其中的开关状态
    fn load_presets(&mut self, cx: &mut Context<Self>) {
        let subject = self.subject.clone();
        cx.spawn(async move |this, cx| {
            let query = subject.clone();
            let list = cx.background_executor().spawn(async move { preset::list(&query) }).await;
            let _ = this.update(cx, |view, cx| {
                // 读取期间可能已关闭面板或换了场景
                if view.presets.is_some() && view.subject == subject {
                    view.presets = Some(list);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 选中项已经不在列表里时，改选第一个可管理的菜单项
    fn ensure_selection(&mut self) {
        let valid = self.selected.as_ref().is_some_and(|id| {
            self.stage.item(id).is_some()
                || self
                    .stage
                    .rows
                    .iter()
                    .any(|r| matches!(r, Row::Line { text, item: None, .. } if system_id(text) == *id))
        });
        if !valid {
            self.selected = self
                .stage
                .rows
                .iter()
                .find_map(|r| match r {
                    // Win+X 的组名也可以选中，但默认选第一个真正的菜单项
                    Row::Line { item, .. } => item.clone().filter(|id| !sub::is_group(id)),
                    Row::Separator | Row::Header(_) => None,
                })
                .or_else(|| self.stage.hidden.first().map(|h| h.item.clone()));
            self.editor = None;
        }
        self.refresh_rules();
    }

    fn selected_item(&self) -> Option<&MenuItem> {
        self.stage.item(self.selected.as_ref()?)
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        let panel = self.form.take().is_some() | self.presets.take().is_some();
        if panel || self.selected.as_ref() != Some(&id) {
            self.selected = Some(id);
            self.selected_line = None;
            self.editor = None;
            self.rule_edit = None;
            self.refresh_rules();
            cx.notify();
        }
    }

    fn switch_subject(&mut self, subject: Subject, cx: &mut Context<Self>) {
        if self.subject == subject && self.page == Page::Root && self.form.is_none() {
            return;
        }
        self.page = Page::Root;
        self.trail.clear();
        self.form = None;
        self.presets = None;
        match self.group {
            Group::Common => self.last_scene[0] = subject.scene,
            Group::FileType => self.last_scene[1] = subject.scene,
            _ => return,
        }
        self.stage = self
            .visited
            .iter()
            .find(|(s, _)| *s == subject)
            .map(|(_, stage)| stage.clone())
            .unwrap_or_default();
        self.subject = subject;
        self.selected = None;
        self.selected_line = None;
        self.editor = None;
        self.ensure_selection();
        self.menu_scroll = ScrollHandle::new();
        self.reload(cx);
    }

    fn switch_scene(&mut self, scene: Scene, cx: &mut Context<Self>) {
        // 保留选过的格式或拖入的对象，切回来时仍然有效
        self.switch_subject(self.subject.with_scene(scene), cx);
    }

    /// 查看某个具体的文件、文件夹或磁盘，自动切到对应的场景
    fn open_path(&mut self, path: String, cx: &mut Context<Self>) {
        if self.confirm.is_some() {
            return;
        }
        let subject = Subject::of_path(path);
        self.group =
            if Group::FileType.scenes().contains(&subject.scene) { Group::FileType } else { Group::Common };
        self.editor = None;
        self.switch_subject(subject, cx);
        cx.notify();
    }

    /// 让用户选择一个文件，以它为例显示菜单
    fn pick_sample(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else {
                return;
            };
            let _ = this.update(cx, |view, cx| view.open_path(path, cx));
        })
        .detach();
    }
    fn switch_group(&mut self, group: Group, cx: &mut Context<Self>) {
        self.group = group;
        self.editor = None;
        self.form = None;
        match group {
            Group::Common => self.switch_scene(self.last_scene[0], cx),
            Group::FileType => self.switch_scene(self.last_scene[1], cx),
            Group::Sub => self.open_sub(self.last_sub.clone(), cx),
            Group::Settings => {
                self.languages = i18n::available();
                self.refresh_rules();
                self.reload_backups(cx)
            }
        }
        cx.notify();
    }

    fn reload_backups(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx.background_executor().spawn(async { backup::list() }).await;
            let _ = this.update(cx, |view, cx| {
                view.backups = list;
                cx.notify();
            });
        })
        .detach();
    }

    /// 还原或删除备份前先确认
    fn request_backup(&mut self, record: Record, restore: bool, cx: &mut Context<Self>) {
        if self.readonly {
            self.notify_user(t!("当前是只读模式，不能修改"), true, cx);
            return;
        }
        let (title, body, button) = if restore {
            let body = if record.file.is_dir() {
                t!("会把文件和显示名放回原来的位置。")
            } else {
                t!("会写回注册表。如果原来的菜单还在，它的设置会变回备份时的样子。")
            };
            (t!("还原“{}”？", record.name), body, t!("还原"))
        } else {
            (t!("删除“{}”的备份？", record.name), t!("删除后不能再用它还原菜单。"), t!("删除"))
        };
        self.confirm = Some(Confirm {
            title: title.into(),
            body: body.into(),
            button: button.into(),
            danger: !restore,
            then: Pending::Backup(record, restore),
        });
        cx.notify();
    }

    fn execute_backup(&mut self, record: Record, restore: bool, cx: &mut Context<Self>) {
        if self.busy || self.readonly {
            return;
        }
        self.busy = true;
        // 文件类和“新建”的菜单由资源管理器缓存，还原后要重启它才会显示
        let restart = restore && (record.file.is_dir() || record.kind == "新建");
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { if restore { backup::restore(&record) } else { backup::remove(&record) } })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(()) => {
                        view.explorer_dirty |= restart;
                        view.notify_user(
                            match (restore, restart) {
                                (true, true) => t!("已还原，重启资源管理器后生效"),
                                (true, false) => t!("已还原"),
                                _ => t!("已删除备份"),
                            },
                            false,
                            cx,
                        );
                    }
                    Err(e) => view.notify_user(e.to_string(), true, cx),
                }
                view.visited.clear();
                view.reload_backups(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        uwp::clear_cache();
        self.icons.clear();
        self.visited.clear();
        self.reload(cx);
    }

    fn notify_user(&mut self, text: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.notice_seq += 1;
        let id = self.notice_seq;
        self.notice = Some(Notice { text: text.into(), error, id });
        // 错误停留久一些，给用户时间看清
        let delay = Duration::from_secs(if error { 8 } else { 4 });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |view, cx| {
                if view.notice.as_ref().is_some_and(|n| n.id == id) {
                    view.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ==================== 修改 ====================

    /// 请求一次修改：危险操作先弹确认，其余直接执行
    fn request(&mut self, item: MenuItem, action: Action, cx: &mut Context<Self>) {
        if self.readonly && !matches!(action, Action::Export) {
            self.notify_user(t!("当前是只读模式，不能修改"), true, cx);
            return;
        }
        let touches_open = (self.page == Page::Root || self.page.tree())
            && item.is_open()
            && self.config.protect_open
            && !matches!(action, Action::Enable(true) | Action::Export);
        // 一个扩展可能带来好几行菜单，关掉其中一行会连带其余几行
        let lines = self.stage.lines_of(&item.id);
        let affected = if lines.len() > 1 {
            t!("以下菜单由同一个程序提供，会一起受影响：{}。", lines.join(t!("、")))
        } else {
            String::new()
        };
        let confirm = if let Action::Copy { ref items, disable: true, ref parent } = action {
            let mut body = t!("成功复制后会禁用母菜单中的原项：{}。", items
                    .iter()
                    .filter(|it| it.enabled)
                    .map(|it| it.name.as_str())
                    .collect::<Vec<_>>()
                    .join(t!("、")));
            if matches!(parent, Page::Shared(_)) {
                body.push_str(t!("禁用共享命令会影响其他引用它的菜单。"))
            }
            if self.config.protect_open && items.iter().any(|it| it.enabled && it.is_open()) {
                body.push_str(t!("包含受保护的“打开”命令，禁用后可能无法正常打开文件或文件夹。"))
            }
            Some(Confirm {
                title: t!("复制后禁用原菜单？").into(),
                body: body.into(),
                button: t!("复制并禁用").into(),
                danger: true,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if matches!(action, Action::ResetGroup) || sub::is_group(&item.id) && matches!(action, Action::Delete)
        {
            let reset = matches!(action, Action::ResetGroup);
            let count = self.group_items(&item).count();
            let body = match (reset, self.config.auto_backup) {
                (true, true) => t!("组里现有的 {} 项会换成系统默认的菜单。改动前会自动备份整组。", count),
                (true, false) => t!("组里现有的 {} 项会换成系统默认的菜单。自动备份已关闭，无法还原。", count),
                (false, true) => t!("会连同组里的 {} 项一起删除。删除前会自动备份整组。", count),
                (false, false) => t!("会连同组里的 {} 项一起删除。自动备份已关闭，无法还原。", count),
            };
            Some(Confirm {
                title: if reset { t!("将“{}”恢复默认？", item.name) } else { t!("删除“{}”？", item.name) }
                    .into(),
                body: body.into(),
                button: if reset { t!("恢复默认") } else { t!("删除") }.into(),
                danger: true,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if matches!(action, Action::Delete) {
            Some(Confirm {
                title: t!("删除“{}”？", item.name).into(),
                body: if matches!(self.page, Page::Shared(_)) {
                    t!("仅移除当前引用，其他菜单的共享命令会保留。").into()
                } else if self.page == Page::Open {
                    t!("将移除当前打开命令，保留程序的其他注册信息。只想隐藏请关闭开关。").into()
                } else if self.config.auto_backup {
                    t!("删除前会自动备份，之后可以在“程序设置”的备份列表里还原。").into()
                } else {
                    t!("自动备份已关闭，删除后无法还原。只是不想看到它的话，可以改为关闭开关。").into()
                },
                button: t!("删除").into(),
                danger: true,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if let Action::Block(_) = action {
            Some(Confirm {
                title: t!("全局锁定“{}”？", item.name).into(),
                body: t!("锁定后，资源管理器在任何地方都不再加载这个扩展，包括右键菜单、右键拖拽和图标叠加等，\
                       重启资源管理器后生效。可以在“子菜单 → GUID 锁”里解除。")
                    .into(),
                button: t!("锁定").into(),
                danger: true,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if self.page == Page::New && matches!(action, Action::Rename(_)) {
            Some(Confirm {
                title: t!("修改文件类型名称？").into(),
                body: t!("资源管理器中使用相同文件关联的类型名称也会一起改变。").into(),
                button: t!("修改").into(),
                danger: false,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if touches_open {
            Some(Confirm {
                title: t!("修改“打开”菜单？").into(),
                body: t!("这是系统用来打开文件或文件夹的菜单，改动后可能无法正常打开它们。{}", affected)
                    .into(),
                button: t!("仍然修改").into(),
                danger: true,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else if !affected.is_empty() && matches!(action, Action::Enable(false)) {
            Some(Confirm {
                title: t!("同时关闭多个菜单？").into(),
                body: affected.into(),
                button: t!("全部关闭").into(),
                danger: false,
                then: Pending::Item(Box::new(item.clone()), action.clone()),
            })
        } else {
            None
        };
        if confirm.is_some() {
            self.confirm = confirm;
            cx.notify();
        } else {
            self.execute(item, action, cx);
        }
    }

    fn execute(&mut self, item: MenuItem, action: Action, cx: &mut Context<Self>) {
        // 只读检查在执行层再做一次，防止以后新增入口时漏掉
        if self.busy || (self.readonly && !matches!(action, Action::Export)) {
            return;
        }
        self.busy = true;
        // 开关先在界面上拨过去，手感更跟手；稍后重新加载会还原成真实状态
        if let Action::Enable(on) = action
            && let Some(i) = self.stage.items.iter_mut().find(|i| i.id == item.id)
        {
            i.enabled = on;
        }
        if let Action::Detail(id, value) = &action
            && let Some(v) = self.rule_values.iter_mut().find(|(i, _)| i == id)
        {
            v.1 = value.clone();
        }
        if let Action::Preset(base, target, on) = &action
            && let Some(p) =
                self.presets.iter_mut().flatten().find(|p| p.base == *base && std::ptr::eq(p.preset, *target))
        {
            p.on = *on;
        }
        let auto_backup = self.config.auto_backup;
        let page = self.page.clone();
        let subject = self.subject.clone();
        let generation = self.generation;
        let message = match action {
            Action::Delete => Some(t!("已删除").to_owned()),
            Action::Add(_) | Action::Separator | Action::NewGroup => Some(t!("已添加").to_owned()),
            Action::ResetGroup => Some(t!("已恢复默认").to_owned()),
            Action::Block(_) => Some(t!("已锁定，重启资源管理器后生效").to_owned()),
            Action::Unblock(_) => Some(t!("已解除锁定，重启资源管理器后生效").to_owned()),
            _ => None,
        };
        // 锁定只影响之后的写入，不改变当前菜单
        let cached = matches!(page, Page::WinX | Page::New | Page::Send | Page::Open | Page::Blocked)
            && !matches!(action, Action::Toggle(Toggle::LockNew, _))
            || matches!(action, Action::Block(_) | Action::Unblock(_))
            || matches!(&action, Action::Detail(id, _) if detail::find(id).is_some_and(|o| o.restart));
        let restart = cached || item.needs_explorer_restart() && matches!(action, Action::Enable(_));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Action::Copy { parent, items, disable } = &action {
                        page.copy_batch(&subject, parent, items, *disable)
                    } else if matches!(action, Action::Export) {
                        backup::export_auto(&item.path, &item.name)
                            .map(|file| (None, Some(t!("已导出到 {}", file.display()))))
                    } else {
                        page.apply(&subject, &item, &action, auto_backup).map(|next| (next, message))
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok((next, message)) => {
                        if generation == view.generation {
                            view.form = None;
                            if next.is_some() {
                                view.selected = next;
                            }
                            view.editor = None;
                        }
                        view.explorer_dirty |= restart;
                        view.rule_edit = None;
                        view.icons.clear();
                        if let Some(message) = message {
                            view.notify_user(message, false, cx);
                        }
                    }
                    Err(e) => view.notify_user(describe(&e), true, cx),
                }
                view.refresh_rules();
                // 同一个菜单项可能出现在多个场景里，旧结果都不能再用
                view.visited.clear();
                view.reload(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn accept_confirm(&mut self, cx: &mut Context<Self>) {
        match self.confirm.take().map(|c| c.then) {
            Some(Pending::Item(item, action)) => self.execute(*item, action, cx),
            Some(Pending::Backup(record, restore)) => self.execute_backup(record, restore, cx),
            Some(Pending::Update) => self.run_update(cx),
            Some(Pending::RestartExplorer) => {
                cx.spawn(async move |this, cx| {
                    let result = cx.background_executor().spawn(async { win32::restart_explorer() }).await;
                    let _ = this.update(cx, |view, cx| match result {
                        Ok(()) => {
                            view.explorer_dirty = false;
                            cx.notify();
                        }
                        Err(e) => view.notify_user(t!("重启失败：{}", e), true, cx),
                    });
                })
                .detach();
            }
            None => {}
        }
        cx.notify();
    }

    fn start_edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let (text, hint) = match field {
            Field::Name => (item.name.clone(), t!("菜单名称")),
            Field::Command => (item.command.clone().unwrap_or_default(), t!(r#"例如 "C:\程序\a.exe" "%1""#)),
        };
        let theme = self.theme;
        let input = cx.new(|cx| {
            let active = Arc::new(AtomicBool::new(true));
            let mut input = TextInput::with_placeholder(hint, theme, active, cx);
            input.set_text(text, true, cx);
            input
        });
        let subscription = cx.subscribe(&input, |view, _, event, cx| match event {
            TextInputEvent::Submit => view.submit_edit(cx),
            TextInputEvent::Cancel => {
                view.editor = None;
                cx.notify();
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.editor = Some(Editor { field, input, _subscription: subscription });
        cx.notify();
    }

    fn submit_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(item)) = (&self.editor, self.selected_item()) else {
            return;
        };
        let text = editor.input.read(cx).text().to_string();
        let action = match editor.field {
            // 没有改动就不写注册表，避免把系统的多语言名称固定成当前语言
            Field::Name if text.trim() == item.name => None,
            Field::Name => Some(Action::Rename(text)),
            Field::Command if Some(text.trim()) == item.command.as_deref() => None,
            Field::Command => Some(Action::Command(text)),
        };
        let item = item.clone();
        match action {
            Some(action) => self.request(item, action, cx),
            None => {
                self.editor = None;
                cx.notify();
            }
        }
    }

    fn pick_icon(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        let initial = match &item.icon {
            Some(Icon::Resource(file, _)) => file.clone(),
            _ => r"%SystemRoot%\System32\imageres.dll".into(),
        };
        let generation = self.generation;
        let owner = win32::window_handle(window);
        // 系统对话框会阻塞线程，必须放到界面线程之外
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(win32::pick_icon(&initial, owner));
        });
        cx.spawn(async move |this, cx| {
            let picked = cx.background_executor().spawn(async move { rx.recv().ok().flatten() }).await;
            if let Some(location) = picked {
                let _ = this.update(cx, |view, cx| {
                    if view.generation == generation {
                        view.request(item, Action::Icon(Some(location)), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn update_config(&mut self, change: impl FnOnce(&mut Config), cx: &mut Context<Self>) {
        change(&mut self.config);
        if let Err(e) = self.config.save() {
            self.notify_user(t!("设置保存失败：{}", e), true, cx);
        }
        self.refresh_theme(cx);
        cx.notify();
    }

    // ==================== 通用控件 ====================

    fn glyph(&self, code: &'static str, size: f32) -> Div {
        div().font_family(win32::icon_font()).text_size(px(size)).line_height(px(size * 1.2)).child(code)
    }

    /// 按钮的公共外形，不含颜色（gpui 的悬停样式只能设置一次，因此由各类按钮自行设置）
    fn button_base(&self, id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
        div()
            .id(id.into())
            .px(px(12.0))
            .py(px(6.0))
            .rounded(px(5.0))
            .text_size(px(13.0))
            .cursor_pointer()
            .child(label.into())
    }

    /// 普通按钮
    fn button(&self, id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
        let t = self.theme;
        self.button_base(id, label).bg(t.button).hover(move |s| s.bg(t.button_hover))
    }

    /// 实心按钮：主要操作用强调色，危险操作用红色
    fn filled_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        danger: bool,
    ) -> Stateful<Div> {
        let t = self.theme;
        let (bg, fg) = if danger { (t.danger, t.card) } else { (t.accent, t.on_accent) };
        self.button_base(id, label).bg(bg).text_color(fg).hover(|s| s.opacity(0.88))
    }

    fn primary_button(&self, id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
        self.filled_button(id, label, false)
    }

    fn switch(&self, id: SharedString, on: bool) -> Stateful<Div> {
        let t = self.theme;
        div()
            .id(id)
            .flex_shrink_0()
            .w(px(36.0))
            .h(px(20.0))
            .px(px(3.0))
            .rounded(px(10.0))
            .bg(if on { t.accent } else { t.off })
            .flex()
            .items_center()
            .when(on, |el| el.justify_end())
            .cursor_pointer()
            .child(div().size(px(14.0)).rounded_full().bg(if on { t.on_accent } else { t.knob }))
    }

    /// 菜单图标；没有或尚未加载时显示通用占位
    fn menu_icon(&self, item: &MenuItem, size: f32, window: &Window) -> AnyElement {
        let pixels = (size * window.scale_factor()).round() as i32;
        let image = item.icon.as_ref().and_then(|i| self.icons.get(i, pixels));
        let holder = div().flex_shrink_0().size(px(size)).flex().items_center().justify_center();
        match image {
            Some(image) => holder.child(img(image).size(px(size))).into_any_element(),
            None => holder
                .text_color(self.theme.fg_muted)
                .child(self.glyph("\u{ECAA}", size * 0.75))
                .into_any_element(),
        }
    }

    // ==================== 顶部 ====================

    fn render_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let control = |id: &'static str, code: &'static str, area: WindowControlArea, danger: bool| {
            div()
                .id(id)
                .w(px(46.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    if danger {
                        s.bg(rgba(0xC42B1CFF)).text_color(rgba(0xFFFFFFFF))
                    } else {
                        s.bg(t.button_hover)
                    }
                })
                .child(self.glyph(code, 10.0))
        };
        let maximized = window.is_maximized();
        div()
            .h(px(36.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .pl(px(16.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .window_control_area(WindowControlArea::Drag)
                    .text_size(px(12.5))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("MenuStage"))
                    .child(div().text_color(t.fg_muted).child(if self.readonly {
                        t!("右键菜单管理器（只读）")
                    } else {
                        t!("右键菜单管理器")
                    })),
            )
            .child(
                control("win-min", "\u{E921}", WindowControlArea::Min, false)
                    .on_click(cx.listener(|_, _, window, _| window.minimize_window())),
            )
            .child(
                control(
                    "win-max",
                    if maximized { "\u{E923}" } else { "\u{E922}" },
                    WindowControlArea::Max,
                    false,
                )
                .on_click(cx.listener(|_, _, window, _| window.zoom_window())),
            )
            .child(
                control("win-close", "\u{E8BB}", WindowControlArea::Close, true)
                    .on_click(cx.listener(|_, _, window, _| window.remove_window())),
            )
    }

    /// 第一级：大类
    fn render_groups(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut row = div().flex_shrink_0().flex().items_center().gap(px(4.0)).px(px(16.0)).pt(px(2.0));
        for group in Group::ALL {
            let active = group == self.group;
            row = row.child(
                div()
                    .id(group.title())
                    .px(px(12.0))
                    .pt(px(6.0))
                    .cursor_pointer()
                    .text_size(px(14.0))
                    .text_color(if active { t.fg } else { t.fg_muted })
                    .when(active, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .hover(|s| s.text_color(t.fg))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.0))
                    .child(group.title())
                    // 选中下划线；未选中也占位，避免切换时文字上下跳动
                    .child(div().h(px(3.0)).w(px(28.0)).rounded(px(2.0)).when(active, |el| el.bg(t.accent)))
                    .on_click(cx.listener(move |view, _, _, cx| view.switch_group(group, cx))),
            );
        }
        row.child(div().flex_1()).when(self.group != Group::Settings, |el| {
            el.child(self.button("refresh", t!("刷新")).on_click(cx.listener(|view, _, _, cx| view.refresh(cx))))
        })
    }

    /// 第二级：具体场景
    fn render_scenes(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let mut row = div()
            .id("scenes")
            .flex_shrink_0()
            .flex()
            .gap(px(4.0))
            .px(px(16.0))
            .py(px(10.0))
            .overflow_x_scroll();
        let tab = |title: &'static str, glyph: &'static str, active: bool| {
            div()
                .id(title)
                .flex_shrink_0()
                .min_w(px(80.))
                .px(px(10.))
                .whitespace_nowrap()
                .py(px(8.))
                .rounded(px(8.))
                .border_2()
                .border_color(if active { t.accent } else { rgba(0) })
                .when(active, |el| el.bg(t.card))
                .when(!active, |el| el.hover(|s| s.bg(t.button)))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(5.))
                .child(self.glyph(glyph, 22.).text_color(t.accent))
                .child(div().text_size(px(12.)).child(title))
        };
        if self.group == Group::Sub {
            for (page, title, glyph) in Page::TABS {
                row = row.child(
                    tab(i18n::tr(title), glyph, self.page == page)
                        .on_click(cx.listener(move |v, _, _, cx| v.open_sub(page.clone(), cx))),
                );
            }
        }
        for &scene in self.group.scenes() {
            row = row.child(
                tab(scene.title(), scene.glyph(), scene == self.subject.scene)
                    .on_click(cx.listener(move |v, _, _, cx| v.switch_scene(scene, cx))),
            );
        }
        row
    }

    // ==================== 中间：真实菜单 ====================

    fn card(&self) -> Div {
        let t = self.theme;
        div()
            .w_full()
            .max_w(px(400.0))
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
    }

    fn render_stage(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let hidden: Vec<_> = self
            .stage
            .hidden
            .iter()
            .filter_map(|h| Some((self.stage.item(&h.item)?, h.reason)))
            .filter(|(item, _)| item.enabled || !self.config.hide_disabled)
            .collect();

        let mut content = div().w_full().px(px(20.0)).pb(px(24.0)).flex().flex_col().items_center();
        if self.page != Page::Root {
            content = content.child(self.sub_list(window, cx));
        } else if self.stage.rows.is_empty() {
            let text: SharedString = match &self.stage.error {
                Some(e) => t!("{}。下面按登记位置列出相关菜单项", e).into(),
                None => t!("正在读取真实菜单…").into(),
            };
            content = content.child(self.card().child(
                div().p(px(18.0)).text_size(px(13.0)).text_color(t.fg_muted).text_center().child(text),
            ));
        } else {
            let mut card = self.card();
            for (index, row) in self.stage.rows.iter().enumerate() {
                card = card.child(match row {
                    Row::Separator | Row::Header(_) => {
                        div().h(px(1.0)).mx(px(6.0)).my(px(4.0)).bg(t.line).into_any_element()
                    }
                    Row::Line { .. } => self.render_line(index, row, window, cx).into_any_element(),
                });
            }
            content = content.child(card);
        }
        content = content.child(self.add_buttons(cx)).children(self.sub_options(cx));
        if !hidden.is_empty() {
            let mut card = self.card();
            for (item, reason) in hidden {
                card = card.child(self.render_hidden(item, reason, window, cx));
            }
            content = content
                .child(
                    div()
                        .w_full()
                        .max_w(px(400.0))
                        .pt(px(18.0))
                        .pb(px(8.0))
                        .text_size(px(12.5))
                        .child(t!("当前不显示的菜单")),
                )
                .child(card);
        }

        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .bg(t.stage)
            .flex()
            .flex_col()
            .when(self.page == Page::Root && self.subject.scene == Scene::File, |el| {
                el.child(self.render_formats(cx))
            })
            .child(self.heading(cx))
            .child(
                div()
                    .id("menu-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.menu_scroll)
                    .child(content),
            )
            .when(self.explorer_dirty, |el| el.child(self.render_restart_bar(cx)))
    }

    /// “文件”场景的格式切换
    fn render_formats(&self, cx: &mut Context<Self>) -> Div {
        let mut row = div().px(px(20.0)).pt(px(12.0)).flex().flex_wrap().justify_center().gap(px(6.0));
        for ext in COMMON_EXTENSIONS {
            let sample = Sample::Extension(ext);
            let button = if self.subject.sample == sample {
                self.primary_button(ext, ext)
            } else {
                self.button(ext, ext)
            };
            row = row.child(button.on_click(cx.listener(move |view, _, _, cx| {
                view.switch_subject(Subject { scene: Scene::File, sample: sample.clone() }, cx);
            })));
        }
        let custom = self.subject.picked().is_some();
        let pick = if custom {
            self.primary_button("pick-sample", t!("选择文件…"))
        } else {
            self.button("pick-sample", t!("选择文件…"))
        };
        row.child(pick.on_click(cx.listener(|view, _, _, cx| view.pick_sample(cx))))
    }

    /// 菜单行的公共外形
    fn row(&self, id: String, selected: bool) -> Stateful<Div> {
        let t = self.theme;
        div()
            .id(SharedString::from(id))
            .w_full()
            .h(px(32.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(if selected { t.accent } else { rgba(0) })
            .when(selected, |el| el.bg(t.button))
            .when(!selected, |el| el.hover(|s| s.bg(t.button)))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(10.0))
    }

    fn row_text(&self, text: impl Into<SharedString>) -> Div {
        div().flex_1().min_w(px(0.0)).truncate().text_size(px(13.5)).child(text.into())
    }

    /// 真实菜单中的一行：图标与文字和右键时看到的一致
    fn render_line(&self, index: usize, row: &Row, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let Row::Line { text, submenu, icon, item } = row else {
            unreachable!("分隔线由调用方处理");
        };
        let item = item.as_ref().and_then(|id| self.stage.item(id));
        let id = item.map_or_else(|| system_id(text), |i| i.id.clone());
        let selected = self.highlighted_line() == Some(index);
        // 系统提供的位图优先。部分扩展使用自绘菜单，缺图时尝试注册的图标。
        let image = icon.clone().or_else(|| {
            let item = item?;
            if !matches!(item.kind, crate::model::menu::Kind::Packaged { .. })
                && !(*submenu && item.custom_icon)
            {
                return None;
            }
            let size = (18.0 * window.scale_factor()).round() as i32;
            self.icons.get(item.icon.as_ref()?, size)
        });
        let line = self
            .row(format!("line-{index}"), selected)
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(image.map(|image| img(image).size(px(18.0)))),
            )
            .child(
                self.row_text(text.clone())
                    .when(item.is_none(), |el| el.text_color(t.fg_muted))
                    .when(item.is_some_and(|i| !i.enabled), |el| el.opacity(0.5)),
            )
            .when(*submenu, |el| el.child(self.glyph("\u{E76C}", 11.0).text_color(t.fg_muted)));
        let line = match item {
            Some(item) => line.child(self.item_switch(format!("line-switch-{index}"), item, Some(index), cx)),
            None => line.child(div().text_size(px(12.0)).text_color(t.fg_muted).child(t!("系统项"))),
        };
        line.on_click(cx.listener(move |view, _, _, cx| {
            view.select(id.clone(), cx);
            view.selected_line = Some(index);
            cx.notify();
        }))
    }

    /// 真实菜单中要高亮的那一行：点中的行仍属于选中项时用它，否则取选中项的第一行
    fn highlighted_line(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        let matches = |row: &Row| match row {
            Row::Line { item: Some(item), .. } => item == id,
            Row::Line { text, item: None, .. } => system_id(text) == *id,
            _ => false,
        };
        self.selected_line
            .filter(|&i| self.stage.rows.get(i).is_some_and(matches))
            .or_else(|| self.stage.rows.iter().position(matches))
    }

    /// 当前不显示的菜单项，注明原因
    fn render_hidden(
        &self,
        item: &MenuItem,
        reason: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id = item.id.clone();
        // 刚拨动开关、新结果还没回来时，不显示已经过时的原因
        let outdated = item.enabled == (reason == "已禁用");
        let reason = if outdated { "" } else { reason };
        self.row(format!("hidden-{id}"), self.selected.as_ref() == Some(&id))
            .child(self.menu_icon(item, 20.0, window))
            .child(self.row_text(item.name.clone()).text_color(t.fg_muted))
            .child(div().text_size(px(12.0)).text_color(t.fg_muted).child(i18n::tr(reason)))
            .child(self.item_switch(format!("hidden-switch-{id}"), item, None, cx))
            .on_click(cx.listener(move |view, _, _, cx| view.select(id.clone(), cx)))
    }

    /// 菜单项的开关。`line` 为它在真实菜单中所在的行，拨动时同时选中这一行
    fn item_switch(&self, id: String, item: &MenuItem, line: Option<usize>, cx: &mut Context<Self>) -> Stateful<Div> {
        let target = item.clone();
        self.switch(id.into(), item.enabled).on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            view.select(target.id.clone(), cx);
            if line.is_some() {
                view.selected_line = line;
            }
            view.request(target.clone(), Action::Enable(!target.enabled), cx);
        }))
    }
    fn render_restart_bar(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        div()
            .m(px(12.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .bg(t.card)
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(div().flex_1().text_size(px(13.0)).child(t!("有改动要重启资源管理器后才生效")))
            .child(self.primary_button("restart-explorer", t!("重启资源管理器")).on_click(cx.listener(
                |view, _, _, cx| {
                    view.confirm = Some(Confirm {
                        title: t!("现在重启资源管理器？").into(),
                        body: t!("桌面和任务栏会短暂消失，已打开的文件夹窗口会关闭，正在进行的文件复制会中断。")
                            .into(),
                        button: t!("重启").into(),
                        danger: false,
                        then: Pending::RestartExplorer,
                    });
                    cx.notify();
                },
            )))
    }

    // ==================== 右侧：详情 ====================

    fn render_pane(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let pane = div()
            .id("pane")
            .w(px(320.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0));
        if let Some(form) = &self.form {
            return pane.child(self.render_form(form, window, cx));
        }
        if let Some(presets) = &self.presets {
            return pane.child(self.render_presets(presets, cx));
        }
        let pane = pane.children(self.jump(cx));
        let Some(item) = self.selected_item() else {
            let Some(name) = self.selected.as_ref().and_then(|id| id.strip_prefix(SYSTEM_PREFIX)) else {
                return pane;
            };
            return pane
                .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).child(name.to_string()))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(t.fg_muted)
                        .child(t!("Windows 自带的菜单，没有对应的设置项，不能单独开关。")),
                );
        };
        let hidden = self.stage.hidden.iter().find(|h| h.item == item.id).map(|h| h.reason);
        if self.page != Page::Root {
            return pane.child(self.sub_detail(item, window, cx));
        }
        let status = match (item.enabled, hidden) {
            (false, _) if item.flags.contains(&Flag::ShowDisabled) => t!("已禁用，右键时显示为灰色"),
            (false, _) => t!("已禁用，右键时不会显示"),
            (true, Some("已全局锁定")) => t!("已启用，但被 GUID 锁屏蔽，右键时不会显示"),
            (true, None) => t!("已启用，右键时会显示"),
            (true, Some("需按住 Shift")) => t!("已启用，按住 Shift 再右键才会显示"),
            (true, Some("已有同名项")) => t!("已启用，但系统优先显示了另一个同名菜单"),
            (true, Some("仅文件夹窗口")) => t!("已启用，只在文件夹窗口中显示"),
            (true, Some("经典菜单中没有")) => t!("已启用，经典菜单中没有，可能只在 Win11 新式菜单中显示"),
            (true, Some("条件不符")) => t!("已启用，但系统判断当前对象不需要它"),
            (true, Some(_)) => t!("已启用"),
        };
        pane.child(
            div().flex().gap(px(12.0)).child(self.menu_icon(item, 36.0, window)).child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(px(23.0))
                            .child(item.name.clone()),
                    )
                    .child(div().text_size(px(12.5)).text_color(t.fg_muted).child(status)),
            ),
        )
        .children(self.related_lines(item).map(|text| {
            div().text_size(px(12.5)).text_color(t.fg_muted).child(text)
        }))
        .children(self.render_editor(cx))
        .child(self.detail(t!("类型"), item.kind_title().into()))
        .when_some(item.file.clone(), |el, file| el.child(self.detail(t!("文件"), file)))
        .when_some(item.command.clone().filter(|c| !c.is_empty()), |el, c| el.child(self.detail(t!("命令"), c)))
        .child(self.detail(t!("注册表位置"), item.path.clone()))
        .child(self.render_actions(item, cx))
        .when(item.is_shell(), |el| el.child(self.render_shell_options(item, cx)))
        // 扩展对应的软件在字典里有选项时，列在最下面
        .children(item.guid().and_then(detail::for_guid).map(|g| self.render_rule_group(g, false, cx)))
    }

    /// 同一菜单项在真实菜单里产生的其他行，提醒开关、删除会一起影响它们
    fn related_lines(&self, item: &MenuItem) -> Option<String> {
        let lines = self.stage.lines_of(&item.id);
        if lines.len() < 2 {
            return None;
        }
        let current = match self.highlighted_line().and_then(|i| self.stage.rows.get(i)) {
            Some(Row::Line { text, .. }) => text.as_str(),
            _ => "",
        };
        let others: Vec<&str> = lines.into_iter().filter(|l| *l != current).collect();
        Some(t!("同一个扩展还产生了：{}。开关和删除会一起影响它们。", others.join(t!("、"))))
    }

    fn detail(&self, label: &'static str, value: String) -> Div {
        // 在反斜杠后插入零宽空格，让长路径能在目录处换行
        let value = value.replace('\\', "\\\u{200B}");
        div()
            .child(div().text_size(px(12.0)).text_color(self.theme.fg_muted).child(label))
            .child(div().text_size(px(12.5)).line_height(px(18.0)).child(value))
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let editor = self.editor.as_ref()?;
        Some(
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(t.card)
                .border_1()
                .border_color(t.line)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().text_size(px(12.5)).child(match editor.field {
                    Field::Name => t!("修改名称"),
                    Field::Command => t!("修改命令"),
                }))
                .child(
                    div()
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.accent)
                        .flex()
                        .items_center()
                        .child(editor.input.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(
                            self.primary_button("edit-save", t!("保存"))
                                .on_click(cx.listener(|view, _, _, cx| view.submit_edit(cx))),
                        )
                        .child(self.button("edit-cancel", t!("取消")).on_click(cx.listener(|view, _, _, cx| {
                            view.editor = None;
                            cx.notify();
                        }))),
                ),
        )
    }

    fn render_actions(&self, item: &MenuItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut row = div().flex().flex_wrap().gap(px(6.0));
        if item.is_shell() {
            row = row.child(
                self.button("act-name", t!("改名称"))
                    .on_click(cx.listener(|view, _, window, cx| view.start_edit(Field::Name, window, cx))),
            );
            if !item.multi {
                row = row.child(self.button("act-command", t!("改命令")).on_click(
                    cx.listener(|view, _, window, cx| view.start_edit(Field::Command, window, cx)),
                ));
            }
            let target = item.clone();
            row = row.child(self.button("act-icon", t!("改图标")).on_click(
                cx.listener(move |view, _, window, cx| view.pick_icon(target.clone(), window, cx)),
            ));
            if item.custom_icon {
                let target = item.clone();
                row = row.child(self.button("act-no-icon", t!("清除图标")).on_click(
                    cx.listener(move |view, _, _, cx| view.request(target.clone(), Action::Icon(None), cx)),
                ));
            }
        }
        if let Some(file) = item.file.clone() {
            let for_properties = file.clone();
            row = row
                .child(
                    self.button("act-file", t!("文件位置")).on_click(move |_, _, _| win32::open_location(&file)),
                )
                .child(
                    self.button("act-properties", t!("文件属性"))
                        .on_click(move |_, _, _| win32::show_properties(&for_properties)),
                );
        }
        let path = item.path.clone();
        row = row.child(self.button("act-regedit", t!("注册表位置")).on_click(cx.listener(
            move |view, _, _, cx| {
                if let Err(e) = win32::open_regedit(&path) {
                    view.notify_user(describe(&e), true, cx);
                }
            },
        )));
        if let Some(id) = item.guid().map(guid::braced) {
            row = row.child(self.button("act-guid", t!("复制 GUID")).on_click(cx.listener(
                move |view, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                    view.notify_user(t!("已复制 {}", id), false, cx);
                },
            )));
        }
        // 扩展菜单可以直接加入或移出 GUID 锁
        if let Kind::ShellEx { guid: id } = &item.kind {
            let target = item.clone();
            row = row.child(if menu::is_blocked(id) {
                let value = guid::braced(id);
                self.button("act-unblock", t!("解除全局锁定")).on_click(cx.listener(move |view, _, _, cx| {
                    view.request(target.clone(), Action::Unblock(value.clone()), cx)
                }))
            } else {
                let value = id.clone();
                self.button("act-block", t!("全局锁定")).on_click(cx.listener(move |view, _, _, cx| {
                    view.request(target.clone(), Action::Block(value.clone()), cx)
                }))
            });
        }
        if item.can_delete() {
            let target = item.clone();
            row = row.child(self.button("act-export", t!("导出备份")).on_click(
                cx.listener(move |view, _, _, cx| view.request(target.clone(), Action::Export, cx)),
            ));
            // 受保护的“打开”菜单不提供删除入口
            if !(item.is_open() && self.config.protect_open) {
                let target = item.clone();
                row = row.child(self.button("act-delete", t!("删除")).text_color(t.danger).on_click(
                    cx.listener(move |view, _, _, cx| view.request(target.clone(), Action::Delete, cx)),
                ));
            }
        }
        row
    }

    /// 命令菜单特有的位置与附加属性
    fn render_shell_options(&self, item: &MenuItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut positions = div().flex().gap(px(6.0));
        for (label, position) in
            [(t!("默认"), Position::Default), (t!("置顶"), Position::Top), (t!("置底"), Position::Bottom)]
        {
            let target = item.clone();
            let active = item.position == position;
            let button = if active { self.primary_button(label, label) } else { self.button(label, label) };
            positions = positions.child(button.on_click(cx.listener(move |view, _, _, cx| {
                if !active {
                    view.request(target.clone(), Action::Position(position), cx);
                }
            })));
        }
        let heading = |text: &'static str| div().text_size(px(12.0)).text_color(t.fg_muted).child(text);
        let mut options = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(heading(t!("菜单位置")))
            .child(positions)
            .child(heading(t!("其他属性")).pt(px(6.0)));
        for flag in Flag::ALL {
            let on = item.flags.contains(&flag);
            let target = item.clone();
            options = options.child(
                div()
                    .id(flag.title())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .py(px(2.0))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(17.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if on { t.accent } else { t.fg_muted })
                            .when(on, |el| {
                                el.bg(t.accent).text_color(t.on_accent).child(self.glyph("\u{E73E}", 11.0))
                            })
                            .flex()
                            .items_center()
                            .justify_center(),
                    )
                    .child(div().text_size(px(13.0)).child(flag.title()))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(target.clone(), Action::Flag(flag, !on), cx);
                    })),
            );
        }
        options
    }

    // ==================== 设置页（宽列表） ====================

    fn render_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let row = |title: &'static str, desc: &'static str, control: AnyElement| {
            div()
                .px(px(16.0))
                .py(px(12.0))
                .border_b_1()
                .border_color(t.line)
                .flex()
                .items_center()
                .gap(px(16.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(div().text_size(px(14.0)).child(title))
                        .child(div().text_size(px(12.5)).text_color(t.fg_muted).child(desc)),
                )
                .child(control)
        };
        let mut modes = div().flex().gap(px(6.0));
        for (label, mode) in
            [(t!("跟随系统"), ThemeMode::System), (t!("浅色"), ThemeMode::Light), (t!("深色"), ThemeMode::Dark)]
        {
            let button = if self.config.theme == mode {
                self.primary_button(label, label)
            } else {
                self.button(label, label)
            };
            modes = modes.child(button.on_click(cx.listener(move |view, _, _, cx| {
                view.update_config(|c| c.theme = mode, cx);
            })));
        }
        let c = &self.config;
        let list = div()
            .w_full()
            .max_w(px(820.0))
            .rounded(px(8.0))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .child(self.render_language_row(cx))
            .child(row(t!("明暗模式"), t!("主题色始终跟随 Windows 个性化设置"), modes.into_any_element()))
            .child(row(
                t!("删除前自动备份"),
                t!("删除的菜单会出现在下方的备份列表，可以随时还原"),
                self.switch("set-backup".into(), c.auto_backup)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.auto_backup = !c.auto_backup, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                t!("保护“打开”菜单"),
                t!("禁用或修改前先提醒，并且不允许删除"),
                self.switch("set-protect".into(), c.protect_open)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.protect_open = !c.protect_open, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                t!("隐藏已禁用的菜单项"),
                t!("“当前不显示的菜单”中不再列出已禁用的"),
                self.switch("set-hide".into(), c.hide_disabled)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.hide_disabled = !c.hide_disabled, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                t!("备份文件夹"),
                t!("按日期存放备份，其中的 .reg 文件也可以双击还原"),
                self.button("open-backup", t!("打开"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Err(e) = win32::open_folder(&backup::dir()) {
                            view.notify_user(describe(&e), true, cx);
                        }
                    }))
                    .into_any_element(),
            ))
            .children(self.render_update_rows(cx));
        div()
            .id("settings")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(list)
                    .children(detail::system().map(|g| self.render_rule_group(g, true, cx)))
                    .child(self.render_backups(cx)),
            )
    }

    fn render_backups(&self, cx: &mut Context<Self>) -> Div {
        /// 界面只列最近的，更早的在备份文件夹里
        const SHOWN: usize = 100;
        let t = self.theme;
        let mut card = div().rounded(px(8.0)).bg(t.card).border_1().border_color(t.line);
        if self.backups.is_empty() {
            card = card.child(div().p(px(16.0)).text_size(px(13.0)).text_color(t.fg_muted).child(t!("还没有备份")));
        }
        for (i, record) in self.backups.iter().take(SHOWN).enumerate() {
            let (for_restore, for_delete) = (record.clone(), record.clone());
            card = card.child(
                div()
                    .px(px(16.0))
                    .py(px(10.0))
                    .when(i > 0, |el| el.border_t_1().border_color(t.line))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(84.0))
                            .text_size(px(12.5))
                            .text_color(t.fg_muted)
                            .child(record.time.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(div().text_size(px(14.0)).child(t!("{}　{}", record.name, i18n::tr(record.kind))))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.fg_muted)
                                    .child(record.origin.replace('\\', "\\\u{200B}")),
                            ),
                    )
                    .child(
                        self.button(format!("restore-{i}"), t!("还原")).flex_shrink_0().on_click(
                            cx.listener(move |v, _, _, cx| v.request_backup(for_restore.clone(), true, cx)),
                        ),
                    )
                    .child(
                        self.button(format!("remove-{i}"), t!("删除"))
                            .flex_shrink_0()
                            .text_color(t.danger)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.request_backup(for_delete.clone(), false, cx)
                            })),
                    ),
            );
        }
        div()
            .w_full()
            .max_w(px(820.0))
            .child(div().pt(px(22.0)).pb(px(8.0)).text_size(px(14.0)).child(t!("备份")))
            .child(card)
            .when(self.backups.len() > SHOWN, |el| {
                el.child(
                    div()
                        .pt(px(8.0))
                        .text_size(px(12.5))
                        .text_color(t.fg_muted)
                        .child(t!("只显示最近 {} 条，更早的请在备份文件夹里查看", SHOWN)),
                )
            })
    }

    // ==================== 浮层 ====================

    fn render_confirm(&self, confirm: &Confirm, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x00000066))
            // 挡住下层的点击与悬停
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(400.0))
                    .p(px(20.0))
                    .rounded(px(10.0))
                    .bg(t.card)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(confirm.title.clone()),
                    )
                    .child(div().text_size(px(13.5)).line_height(px(21.0)).child(confirm.body.clone()))
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(self.button("confirm-cancel", t!("取消")).on_click(cx.listener(
                                |view, _, _, cx| {
                                    view.confirm = None;
                                    cx.notify();
                                },
                            )))
                            .child(
                                self.filled_button("confirm-ok", confirm.button.clone(), confirm.danger)
                                    .on_click(cx.listener(|view, _, _, cx| view.accept_confirm(cx))),
                            ),
                    ),
            )
    }

    fn render_notice(&self, notice: &Notice, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        div().absolute().bottom(px(20.0)).left_0().right_0().flex().justify_center().child(
            div()
                .max_w(px(640.0))
                .px(px(16.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(t.card)
                .border_1()
                .border_color(if notice.error { t.danger } else { t.line })
                .shadow_lg()
                .text_size(px(13.0))
                .when(notice.error, |el| el.text_color(t.danger))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.notice = None;
                        cx.notify();
                    }),
                )
                .child(notice.text.clone()),
        )
    }
}

/// 系统自带行没有菜单项标识，用文字区分选中状态
const SYSTEM_PREFIX: &str = "system:";

fn system_id(text: &str) -> String {
    format!("{SYSTEM_PREFIX}{text}")
}

fn describe(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => t!("没有权限修改这个菜单，它可能受安全软件保护").to_string(),
        io::ErrorKind::NotFound => t!("这个菜单已经不存在了，列表已刷新").to_string(),
        _ => error.to_string(),
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let content: AnyElement = if self.group == Group::Settings {
            // 设置页的资源管理器选项也可能需要重启资源管理器
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(self.render_settings(cx))
                .when(self.explorer_dirty, |el| el.child(self.render_restart_bar(cx)))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(self.render_scenes(cx))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .child(self.render_stage(window, cx))
                        .child(self.render_pane(window, cx)),
                )
                .into_any_element()
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family("Microsoft YaHei UI")
            .bg(t.bg)
            .text_color(t.fg)
            .child(self.render_titlebar(window, cx))
            .child(self.render_groups(cx))
            .child(content)
            .children(self.render_update_bar(cx))
            .when_some(self.notice.as_ref(), |el, n| el.child(self.render_notice(n, cx)))
            .when_some(self.confirm.as_ref(), |el, c| el.child(self.render_confirm(c, cx)))
    }
}
