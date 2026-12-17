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

use crate::model::config::{Config, ThemeMode};
use crate::model::menu::{self, Flag, Icon, Kind, MenuItem, Position};
use crate::model::scene::{Group, Scene};
use crate::model::{backup, guid, uwp};
use crate::ui::text_input::{TextInput, TextInputEvent};
use crate::ui::theme::Theme;
use crate::win32::{self, icon::IconCache};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Entity, Focusable, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Window,
    WindowControlArea, div, img, prelude::*, px, rgba,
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

/// 对某个菜单项的修改。统一成数据，便于“先确认再执行”和放到后台线程
#[derive(Debug, Clone)]
enum Action {
    Enable(bool),
    Rename(String),
    Command(String),
    Icon(Option<String>),
    Position(Position),
    Flag(Flag, bool),
    Delete,
    Export,
}

/// 等待用户确认的操作
struct Confirm {
    title: SharedString,
    body: SharedString,
    button: SharedString,
    danger: bool,
    then: Pending,
}

enum Pending {
    Item(MenuItem, Action),
    RestartExplorer,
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
    scene: Scene,
    last_scene: [Scene; 2],
    items: Vec<MenuItem>,
    selected: Option<String>,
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
    icons: IconCache,
    menu_scroll: ScrollHandle,
}

impl AppView {
    pub fn new(readonly: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::load();
        let mut view = Self {
            theme: Theme::current(config.theme),
            config,
            readonly,
            group: Group::Common,
            scene: Scene::File,
            last_scene: [Scene::File, Scene::LnkFile],
            items: Vec::new(),
            selected: None,
            loading: false,
            generation: 0,
            busy: false,
            editor: None,
            confirm: None,
            notice: None,
            notice_seq: 0,
            explorer_dirty: false,
            icons: IconCache::new(),
            menu_scroll: ScrollHandle::new(),
        };
        view.reload(cx);
        cx.observe_window_activation(window, |view, window, cx| {
            // 切回窗口时同步一次系统颜色（用户可能刚在系统设置里改过）
            if window.is_window_active() {
                view.refresh_theme(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |view, _, cx| view.refresh_theme(cx))
            .detach();
        // 图标在后台线程加载，定时检查是否有新结果需要重绘
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(60)).await;
                let alive = this.update(cx, |view, cx| {
                    if view.icons.poll() {
                        cx.notify();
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
            if let Some(editor) = &self.editor {
                editor.input.update(cx, |input, _| input.update_theme(theme));
            }
            cx.notify();
        }
    }

    // ==================== 数据 ====================

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let (generation, scene) = (self.generation, self.scene);
        self.loading = true;
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move { menu::load(scene) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.items = items;
                view.loading = false;
                // 选中项已不在列表里时，改选第一项
                if view.selected_item().is_none() {
                    view.selected = view.visible_items().first().map(|i| i.id.clone());
                    view.editor = None;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn visible_items(&self) -> Vec<&MenuItem> {
        self.items
            .iter()
            .filter(|i| i.enabled || !self.config.hide_disabled)
            .collect()
    }

    fn selected_item(&self) -> Option<&MenuItem> {
        let id = self.selected.as_ref()?;
        self.visible_items().into_iter().find(|i| &i.id == id)
    }

    fn switch_scene(&mut self, scene: Scene, cx: &mut Context<Self>) {
        if self.scene == scene && !self.items.is_empty() {
            return;
        }
        self.scene = scene;
        if let Some(slot) = self.last_scene.get_mut(self.group as usize) {
            *slot = scene;
        }
        self.items.clear();
        self.selected = None;
        self.editor = None;
        self.menu_scroll = ScrollHandle::new();
        self.reload(cx);
    }

    fn switch_group(&mut self, group: Group, cx: &mut Context<Self>) {
        self.group = group;
        self.editor = None;
        if let Some(scene) = self.last_scene.get(group as usize).copied() {
            self.switch_scene(scene, cx);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        uwp::clear_cache();
        self.icons.clear();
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
            self.notify_user("当前是只读模式，不能修改", true, cx);
            return;
        }
        let touches_open = item.is_open()
            && self.config.protect_open
            && !matches!(action, Action::Enable(true) | Action::Export);
        let confirm = if matches!(action, Action::Delete) {
            Some(Confirm {
                title: format!("删除“{}”？", item.name).into(),
                body: if self.config.auto_backup {
                    "删除前会自动备份，之后可以在备份文件夹双击 .reg 文件还原。".into()
                } else {
                    "自动备份已关闭，删除后无法还原。只是不想看到它的话，可以改为关闭开关。".into()
                },
                button: "删除".into(),
                danger: true,
                then: Pending::Item(item.clone(), action.clone()),
            })
        } else if touches_open {
            Some(Confirm {
                title: "修改“打开”菜单？".into(),
                body: "这是系统用来打开文件或文件夹的菜单，改动后可能无法正常打开它们。".into(),
                button: "仍然修改".into(),
                danger: true,
                then: Pending::Item(item.clone(), action.clone()),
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
        if let Action::Enable(on) = action {
            if let Some(i) = self.items.iter_mut().find(|i| i.id == item.id) {
                i.enabled = on;
            }
        }
        let auto_backup = self.config.auto_backup;
        let restart = item.needs_explorer_restart() && matches!(action, Action::Enable(_));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { apply(&item, &action, auto_backup) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(message) => {
                        view.explorer_dirty |= restart;
                        view.editor = None;
                        if let Some(message) = message {
                            view.notify_user(message, false, cx);
                        }
                    }
                    Err(e) => view.notify_user(describe(&e), true, cx),
                }
                view.reload(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn accept_confirm(&mut self, cx: &mut Context<Self>) {
        match self.confirm.take().map(|c| c.then) {
            Some(Pending::Item(item, action)) => self.execute(item, action, cx),
            Some(Pending::RestartExplorer) => {
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async { win32::restart_explorer() })
                        .await;
                    let _ = this.update(cx, |view, cx| match result {
                        Ok(()) => {
                            view.explorer_dirty = false;
                            cx.notify();
                        }
                        Err(e) => view.notify_user(format!("重启失败：{e}"), true, cx),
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
            Field::Name => (item.name.clone(), "菜单名称"),
            Field::Command => (
                item.command.clone().unwrap_or_default(),
                r#"例如 "C:\程序\a.exe" "%1""#,
            ),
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
        let owner = win32::window_handle(window);
        // 系统对话框会阻塞线程，必须放到界面线程之外
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(win32::pick_icon(&initial, owner));
        });
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;
            if let Some(location) = picked {
                let _ = this.update(cx, |view, cx| {
                    view.request(item, Action::Icon(Some(location)), cx);
                });
            }
        })
        .detach();
    }

    fn update_config(&mut self, change: impl FnOnce(&mut Config), cx: &mut Context<Self>) {
        change(&mut self.config);
        if let Err(e) = self.config.save() {
            self.notify_user(format!("设置保存失败：{e}"), true, cx);
        }
        self.refresh_theme(cx);
        cx.notify();
    }

    // ==================== 通用控件 ====================

    fn glyph(&self, code: &'static str, size: f32) -> Div {
        div()
            .font_family(win32::icon_font())
            .text_size(px(size))
            .line_height(px(size * 1.2))
            .child(code)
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
            .child(
                div()
                    .size(px(14.0))
                    .rounded_full()
                    .bg(if on { t.on_accent } else { t.knob }),
            )
    }

    /// 菜单图标；没有或尚未加载时显示通用占位
    fn menu_icon(&self, item: &MenuItem, size: f32, window: &Window) -> AnyElement {
        let pixels = (size * window.scale_factor()).round() as i32;
        let image = item.icon.as_ref().and_then(|i| self.icons.get(i, pixels));
        let holder = div()
            .flex_shrink_0()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center();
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
                    .child(
                        div()
                            .text_color(t.fg_muted)
                            .child(if self.readonly { "右键菜单管理器（只读）" } else { "右键菜单管理器" }),
                    ),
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
            el.child(
                self.button("refresh", "刷新")
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
            )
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
        for &scene in self.group.scenes() {
            let active = scene == self.scene;
            row = row.child(
                div()
                    .id(scene.title())
                    .flex_shrink_0()
                    .w(px(80.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_2()
                    .border_color(if active { t.accent } else { rgba(0) })
                    .when(active, |el| el.bg(t.card))
                    .when(!active, |el| el.hover(|s| s.bg(t.button)))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.0))
                    .child(self.glyph(scene.glyph(), 22.0).text_color(t.accent))
                    .child(div().text_size(px(12.0)).child(scene.title()))
                    .on_click(cx.listener(move |view, _, _, cx| view.switch_scene(scene, cx))),
            );
        }
        row
    }

    // ==================== 中间：模拟菜单 ====================

    fn render_stage(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let items = self.visible_items();
        let enabled = self.items.iter().filter(|i| i.enabled).count();
        let mut card = div()
            .w_full()
            .max_w(px(400.0))
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg();
        if items.is_empty() {
            let text = if self.loading {
                "正在读取…"
            } else if self.items.is_empty() {
                "这里没有菜单项"
            } else {
                "菜单项都已禁用，可在“程序设置”里改为显示"
            };
            card = card.child(
                div().p(px(18.0)).text_size(px(13.0)).text_color(t.fg_muted).text_center().child(text),
            );
        }
        // 命令、扩展、新式菜单之间画分隔线，来源一目了然
        let mut previous: Option<std::mem::Discriminant<Kind>> = None;
        for item in items {
            let kind = std::mem::discriminant(&item.kind);
            if previous.is_some_and(|p| p != kind) {
                card = card.child(div().h(px(1.0)).mx(px(6.0)).my(px(4.0)).bg(t.line));
            }
            previous = Some(kind);
            card = card.child(self.render_menu_row(item, window, cx));
        }
        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .bg(t.stage)
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.0))
                    .py(px(12.0))
                    .text_size(px(12.5))
                    .text_center()
                    .child(format!(
                        "{}时的菜单，共 {} 项，启用 {} 项",
                        self.scene.hint(),
                        self.items.len(),
                        enabled
                    )),
            )
            .child(
                div()
                    .id("menu-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.menu_scroll)
                    .child(
                        div().w_full().px(px(20.0)).pb(px(24.0)).flex().flex_col().items_center().child(card),
                    ),
            )
            .when(self.explorer_dirty, |el| el.child(self.render_restart_bar(cx)))
    }

    fn render_menu_row(&self, item: &MenuItem, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let selected = self.selected.as_ref() == Some(&item.id);
        let (id, for_toggle) = (item.id.clone(), item.clone());
        div()
            .id(SharedString::from(format!("row-{}", item.id)))
            .w_full()
            .h(px(34.0))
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
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(!item.enabled, |el| el.opacity(0.5))
                    .child(self.menu_icon(item, 20.0, window))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.5))
                            .when(!item.enabled, |el| el.line_through())
                            .child(item.name.clone()),
                    )
                    .when(item.multi, |el| {
                        el.child(self.glyph("\u{E76C}", 11.0).text_color(t.fg_muted))
                    }),
            )
            .child(
                self.switch(format!("switch-{}", item.id).into(), item.enabled)
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.selected = Some(for_toggle.id.clone());
                        view.editor = None;
                        view.request(for_toggle.clone(), Action::Enable(!for_toggle.enabled), cx);
                    })),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.selected.as_ref() != Some(&id) {
                    view.selected = Some(id.clone());
                    view.editor = None;
                    cx.notify();
                }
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
            .child(div().flex_1().text_size(px(13.0)).child("有改动要重启资源管理器后才生效"))
            .child(self.primary_button("restart-explorer", "重启资源管理器").on_click(cx.listener(
                |view, _, _, cx| {
                    view.confirm = Some(Confirm {
                        title: "现在重启资源管理器？".into(),
                        body: "桌面和任务栏会短暂消失，已打开的文件夹窗口会关闭，正在进行的文件复制会中断。".into(),
                        button: "重启".into(),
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
        let Some(item) = self.selected_item() else {
            return pane.child(
                div().text_size(px(13.0)).text_color(t.fg_muted).child("选中一个菜单项查看详情"),
            );
        };
        let status = match (item.enabled, item.flags.contains(&Flag::ShowDisabled)) {
            (true, _) => "已启用，右键时会显示",
            (false, true) => "已禁用，右键时显示为灰色",
            (false, false) => "已禁用，右键时不会显示",
        };
        pane.child(
            div()
                .flex()
                .gap(px(12.0))
                .child(self.menu_icon(item, 36.0, window))
                .child(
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
        .children(self.render_editor(cx))
        .child(self.detail("类型", item.kind_title().into()))
        .when_some(item.file.clone(), |el, file| el.child(self.detail("文件", file)))
        .when_some(item.command.clone().filter(|c| !c.is_empty()), |el, c| {
            el.child(self.detail("命令", c))
        })
        .child(self.detail("注册表位置", item.path.clone()))
        .child(self.render_actions(item, cx))
        .when(item.is_shell(), |el| el.child(self.render_shell_options(item, cx)))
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
                    Field::Name => "修改名称",
                    Field::Command => "修改命令",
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
                            self.primary_button("edit-save", "保存")
                                .on_click(cx.listener(|view, _, _, cx| view.submit_edit(cx))),
                        )
                        .child(self.button("edit-cancel", "取消").on_click(cx.listener(
                            |view, _, _, cx| {
                                view.editor = None;
                                cx.notify();
                            },
                        ))),
                ),
        )
    }

    fn render_actions(&self, item: &MenuItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut row = div().flex().flex_wrap().gap(px(6.0));
        if item.is_shell() {
            row = row.child(self.button("act-name", "改名称").on_click(cx.listener(
                |view, _, window, cx| view.start_edit(Field::Name, window, cx),
            )));
            if !item.multi {
                row = row.child(self.button("act-command", "改命令").on_click(cx.listener(
                    |view, _, window, cx| view.start_edit(Field::Command, window, cx),
                )));
            }
            let target = item.clone();
            row = row.child(self.button("act-icon", "改图标").on_click(cx.listener(
                move |view, _, window, cx| view.pick_icon(target.clone(), window, cx),
            )));
            if item.custom_icon {
                let target = item.clone();
                row = row.child(self.button("act-no-icon", "清除图标").on_click(cx.listener(
                    move |view, _, _, cx| view.request(target.clone(), Action::Icon(None), cx),
                )));
            }
        }
        if let Some(file) = item.file.clone() {
            let for_properties = file.clone();
            row = row
                .child(
                    self.button("act-file", "文件位置")
                        .on_click(move |_, _, _| win32::open_location(&file)),
                )
                .child(
                    self.button("act-properties", "文件属性")
                        .on_click(move |_, _, _| win32::show_properties(&for_properties)),
                );
        }
        let path = item.path.clone();
        row = row.child(self.button("act-regedit", "注册表位置").on_click(cx.listener(
            move |view, _, _, cx| {
                if let Err(e) = win32::open_regedit(&path) {
                    view.notify_user(describe(&e), true, cx);
                }
            },
        )));
        if let Some(id) = item.guid().map(guid::braced) {
            row = row.child(self.button("act-guid", "复制 GUID").on_click(cx.listener(
                move |view, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                    view.notify_user(format!("已复制 {id}"), false, cx);
                },
            )));
        }
        if item.can_delete() {
            let target = item.clone();
            row = row.child(self.button("act-export", "导出备份").on_click(cx.listener(
                move |view, _, _, cx| view.request(target.clone(), Action::Export, cx),
            )));
            // 受保护的“打开”菜单不提供删除入口
            if !(item.is_open() && self.config.protect_open) {
                let target = item.clone();
                row = row.child(self.button("act-delete", "删除").text_color(t.danger).on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.request(target.clone(), Action::Delete, cx)
                    }),
                ));
            }
        }
        row
    }

    /// 命令菜单特有的位置与附加属性
    fn render_shell_options(&self, item: &MenuItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut positions = div().flex().gap(px(6.0));
        for (label, position) in [
            ("默认", Position::Default),
            ("置顶", Position::Top),
            ("置底", Position::Bottom),
        ] {
            let target = item.clone();
            let active = item.position == position;
            let button = if active {
                self.primary_button(label, label)
            } else {
                self.button(label, label)
            };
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
            .child(heading("菜单位置"))
            .child(positions)
            .child(heading("其他属性").pt(px(6.0)));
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
        for (label, mode) in [
            ("跟随系统", ThemeMode::System),
            ("浅色", ThemeMode::Light),
            ("深色", ThemeMode::Dark),
        ] {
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
            .child(row("明暗模式", "主题色始终跟随 Windows 个性化设置", modes.into_any_element()))
            .child(row(
                "删除前自动备份",
                "导出为 .reg 文件，双击即可还原",
                self.switch("set-backup".into(), c.auto_backup)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.auto_backup = !c.auto_backup, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "保护“打开”菜单",
                "禁用或修改前先提醒，并且不允许删除",
                self.switch("set-protect".into(), c.protect_open)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.protect_open = !c.protect_open, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "隐藏已禁用的菜单项",
                "只显示右键时真正会出现的菜单",
                self.switch("set-hide".into(), c.hide_disabled)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update_config(|c| c.hide_disabled = !c.hide_disabled, cx)
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "备份文件夹",
                "按日期存放导出的菜单",
                self.button("open-backup", "打开")
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Err(e) = win32::open_folder(&backup::dir()) {
                            view.notify_user(describe(&e), true, cx);
                        }
                    }))
                    .into_any_element(),
            ))
            .child(row(
                concat!("MenuStage ", env!("CARGO_PKG_VERSION")),
                "开源协议 GPL-3.0。菜单规则与名称字典来自 BluePointLilac 的 ContextMenuManager",
                self.button("open-repo", "项目主页")
                    .on_click(|_, _, cx| cx.open_url(env!("CARGO_PKG_REPOSITORY")))
                    .into_any_element(),
            ).border_b_0());
        div()
            .id("settings")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .child(div().w_full().p(px(20.0)).flex().flex_col().items_center().child(list))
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
                        div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child(confirm.title.clone()),
                    )
                    .child(div().text_size(px(13.5)).line_height(px(21.0)).child(confirm.body.clone()))
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(self.button("confirm-cancel", "取消").on_click(cx.listener(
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
        div()
            .absolute()
            .bottom(px(20.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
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

/// 在后台线程执行修改，成功时可返回一句提示
fn apply(item: &MenuItem, action: &Action, auto_backup: bool) -> io::Result<Option<String>> {
    match action {
        Action::Enable(on) => menu::set_enabled(item, *on)?,
        Action::Rename(name) => menu::set_name(item, name)?,
        Action::Command(command) => menu::set_command(item, command)?,
        Action::Icon(location) => menu::set_icon(item, location.as_deref())?,
        Action::Position(position) => menu::set_position(item, *position)?,
        Action::Flag(flag, on) => menu::set_flag(item, *flag, *on)?,
        Action::Delete => {
            menu::delete(item, auto_backup)?;
            return Ok(Some(format!("已删除“{}”", item.name)));
        }
        Action::Export => {
            let file = backup::export_auto(&item.path, &item.name)?;
            return Ok(Some(format!("已导出到 {}", file.display())));
        }
    }
    Ok(None)
}

/// 把系统错误换成用户看得懂的说法
fn describe(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => {
            "没有权限修改这个菜单，它可能受安全软件保护".to_string()
        }
        io::ErrorKind::NotFound => "这个菜单已经不存在了，列表已刷新".to_string(),
        _ => error.to_string(),
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let content: AnyElement = if self.group == Group::Settings {
            self.render_settings(cx).into_any_element()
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
            .when_some(self.notice.as_ref(), |el, n| el.child(self.render_notice(n, cx)))
            .when_some(self.confirm.as_ref(), |el, c| el.child(self.render_confirm(c, cx)))
    }
}
