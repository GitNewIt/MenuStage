//! 子菜单导航、详情和添加表单。导航只更换 Page，保留原场景以决定命令参数。
use super::*;
use crate::model::rules;
use crate::win32::links;
struct CopyPicker {
    parent: Page,
    search: Entity<TextInput>,
    _observer: Subscription,
    items: Option<Vec<MenuItem>>,
    checked: std::collections::BTreeSet<usize>,
    disable: bool,
}
pub(super) struct Form {
    picker: Option<CopyPicker>,
    pub(super) fields: [Entity<TextInput>; 4],
    multi: bool,
    template: bool,
    groups: Vec<String>,
    group: usize,
}
impl AppView {
    fn navigate(&mut self, page: Page, selected: Option<String>, cx: &mut Context<Self>) {
        self.page = page;
        self.stage = Stage::default();
        self.editor = None;
        self.form = None;
        self.presets = None;
        self.selected = selected;
        self.menu_scroll = ScrollHandle::new();
        self.reload(cx)
    }
    pub(super) fn open_sub(&mut self, page: Page, cx: &mut Context<Self>) {
        self.group = Group::Sub;
        self.last_sub = page.clone();
        self.trail.clear();
        self.navigate(page, None, cx)
    }
    pub(super) fn heading(&self, cx: &mut Context<Self>) -> Div {
        let mut row = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .px(px(20.))
            .py(px(12.))
            .text_size(px(12.5));
        if self.page.tree() {
            row = row.child(self.button("back", t!("← 返回")).on_click(cx.listener(|v, _, _, cx| {
                if let Some((page, _, id)) = v.trail.pop() {
                    v.navigate(page, Some(id), cx)
                }
            })));
            let mut path = vec![self.subject.scene.title()];
            path.extend(self.trail.iter().map(|(_, name, _)| name.as_str()));
            row.child(self.row_text(path.join("  ›  ")))
        } else if self.page == Page::Root {
            let title = t!("{}时看到的菜单{}", self.subject.hint(), if self.loading && !self.stage.rows.is_empty() { t!("（正在更新…）") } else { "" });
            if self.subject.picked().is_none() {
                return row.child(title);
            }
            let scene = self.subject.scene;
            row.flex_col().child(title).child(self.button("use-sample", t!("换回示例")).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.switch_subject(Subject { scene, sample: Sample::Extension(".txt") }, cx)
                },
            )))
        } else if self.page == Page::Drag {
            row.child(t!("按住右键拖动文件，松手时看到的菜单"))
        } else if self.page == Page::Blocked {
            row.child(t!("已锁定的扩展，资源管理器在任何地方都不会加载"))
        } else {
            row.child(t!("“{}”里的菜单", i18n::tr(Page::TABS.into_iter().find(|(p, _, _)| *p == self.page).unwrap().1)))
        }
    }
    pub(super) fn jump(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let id = self.selected.as_ref()?;
        if self.page == Page::Root {
            // 优先按实际显示行定位。系统项和扩展项都可能提供这几个入口。
            let names = self.stage.lines_of(id);
            let name = id
                .strip_prefix(SYSTEM_PREFIX)
                .or_else(|| names.first().copied())
                .or_else(|| self.selected_item().map(|it| it.name.as_str()))?;
            let clean =
                name.split(['(', '（', '\t']).next()?.trim().trim_end_matches(['…', '.']).to_lowercase();
            let target = match clean.as_str() {
                "新建" | "new" => Some(Page::New),
                "发送到" | "send to" => Some(Page::Send),
                "打开方式" | "open with" => Some(Page::Open),
                _ => None,
            };
            if let Some(page) = target {
                return Some(
                    self.primary_button("manage", t!("管理里面的菜单"))
                        .on_click(cx.listener(move |v, _, _, cx| v.open_sub(page.clone(), cx))),
                );
            }
        }
        let it = self.selected_item()?.clone();
        if !it.multi {
            return None;
        }
        Some(self.primary_button("inside", t!("管理里面的菜单")).on_click(cx.listener(move |v, _, _, cx| {
            let page = Page::child(&it.path);
            if page == v.page || v.trail.iter().any(|(p, _, _)| *p == page) {
                v.notify_user(t!("该命令循环引用了上级菜单"), true, cx);
                return;
            }
            v.trail.push((v.page.clone(), it.name.clone(), it.id.clone()));
            v.navigate(page, None, cx)
        })))
    }
    /// Win+X 某个分组里的菜单项
    pub(super) fn group_items(&self, group: &MenuItem) -> impl Iterator<Item = &MenuItem> {
        let dir = group.path.clone();
        self.stage
            .items
            .iter()
            .filter(move |it| !sub::is_group(&it.id) && crate::model::reg::parent(&it.path) == dir)
    }
    /// 列表下方的系统选项，与菜单项分开，避免误以为是菜单里的内容
    pub(super) fn sub_options(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.stage.options.is_empty() {
            return None;
        }
        let mut card = self.card();
        for &(toggle, on) in &self.stage.options {
            card = card.child(
                div()
                    .px(px(8.))
                    .py(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div().flex_1().min_w(px(0.)).child(div().text_size(px(13.)).child(toggle.title())).child(
                            div().text_size(px(12.)).text_color(self.theme.fg_muted).child(toggle.hint()),
                        ),
                    )
                    .child(self.switch(toggle.title().into(), on).on_click(cx.listener(move |v, _, _, cx| {
                        v.request(sub::placeholder(), Action::Toggle(toggle, !on), cx)
                    }))),
            )
        }
        let title = div()
            .w_full()
            .max_w(px(400.))
            .pt(px(18.))
            .pb(px(8.))
            .text_size(px(12.5))
            .child(t!("系统选项"));
        Some(div().w_full().flex().flex_col().items_center().child(title).child(card))
    }
    fn group_detail(&self, it: &MenuItem, cx: &mut Context<Self>) -> Div {
        let (reset, delete) = (it.clone(), it.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(13.))
            .child(div().text_size(px(17.)).child(it.name.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(t!("显示整组"))
                    .child(self.item_switch("group-toggle".into(), it, None, cx)),
            )
            .child(t!("共 {} 项", self.group_items(it).count()))
            .child(self.detail(t!("文件夹"), it.path.clone()))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.button("reset-group", t!("恢复默认")).on_click(
                        cx.listener(move |v, _, _, cx| v.request(reset.clone(), Action::ResetGroup, cx)),
                    ))
                    .child(
                        self.button("delete-group", t!("删除分组")).text_color(self.theme.danger).on_click(
                            cx.listener(move |v, _, _, cx| v.request(delete.clone(), Action::Delete, cx)),
                        ),
                    ),
            )
    }
    /// Win+X 单项特有的设置：所属分组和管理员运行
    fn winx_options(&self, it: &MenuItem, cx: &mut Context<Self>) -> Div {
        let current = crate::model::reg::parent(&it.path);
        let mut groups = div().flex().flex_wrap().gap(px(6.));
        for group in self.stage.items.iter().filter(|g| sub::is_group(&g.id)) {
            let active = group.path == current;
            let (target, dir) = (it.clone(), group.path.clone());
            let id = format!("move-to-{}", group.name);
            groups = groups.child(
                self.filled_or_plain(id, group.name.clone(), active).when(!active, |el| {
                    el.on_click(cx.listener(move |v, _, _, cx| {
                        v.request(target.clone(), Action::Regroup(dir.clone()), cx)
                    }))
                }),
            )
        }
        let admin = self.stage.run_as.iter().find(|(id, _)| *id == it.id).map(|(_, on)| *on);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .child(
                        div().pb(px(6.)).text_size(px(12.)).text_color(self.theme.fg_muted).child(t!("分组")),
                    )
                    .child(groups),
            )
            .children(admin.map(|on| {
                let target = it.clone();
                div().flex().items_center().justify_between().child(t!("以管理员身份运行")).child(
                    self.switch("run-as-admin".into(), on).on_click(
                        cx.listener(move |v, _, _, cx| v.request(target.clone(), Action::Admin(!on), cx)),
                    ),
                )
            }))
    }
    /// 一组互斥选项中的按钮，当前项用实心样式
    fn filled_or_plain(&self, id: String, label: String, active: bool) -> Stateful<Div> {
        if active { self.filled_button(id, label, false) } else { self.button(id, label) }
    }
    pub(super) fn sub_list(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut card = self.card();
        if self.stage.items.is_empty() {
            return card.child(div().p(px(14.)).child(self.stage.error.clone().unwrap_or_else(|| {
                if self.loading { t!("正在读取…").into() } else { t!("暂无菜单项").into() }
            })));
        }
        for (i, row) in self.stage.rows.iter().enumerate() {
            let id = match row {
                Row::Line { item: Some(id), .. } => id,
                Row::Line { text, item: None, .. } => {
                    card = card.child(self.system_line(i, text, cx));
                    continue;
                }
                // 分组标题：细线后跟一行小字
                Row::Header(text) => {
                    card = card.child(div().h(px(1.)).my(px(4.)).bg(self.theme.line)).child(
                        div()
                            .px(px(8.))
                            .pb(px(2.))
                            .text_size(px(12.))
                            .text_color(self.theme.fg_muted)
                            .child(text.clone()),
                    );
                    continue;
                }
                Row::Separator => {
                    card = card.child(div().h(px(1.)).my(px(4.)).bg(self.theme.line));
                    continue;
                }
            };
            let Some(it) = self.stage.item(id) else { continue };
            let special = sub::divider(it) || it.path.is_empty();
            let id = id.clone();
            if sub::is_group(&id) {
                let name = if it.enabled { it.name.clone() } else { t!("{}（整组已隐藏）", it.name) };
                card = card.child(
                    self.row(format!("sub-{i}"), self.selected.as_ref() == Some(&id))
                        .text_size(px(12.))
                        .text_color(self.theme.fg_muted)
                        .child(self.row_text(name))
                        .on_click(cx.listener(move |v, _, _, cx| v.select(id.clone(), cx))),
                );
                continue;
            }
            let line = self
                .row(format!("sub-{i}"), self.selected.as_ref() == Some(&id))
                .when(!special, |el| el.child(self.menu_icon(it, 18., window)))
                .child(
                    self.row_text(it.name.clone()).when(!it.enabled, |el| el.text_color(self.theme.fg_muted)),
                )
                .when(it.multi, |el| el.child(self.glyph("\u{E76C}", 11.)))
                .when(self.page == Page::Blocked, |el| {
                    let tag = match it.kind {
                        Kind::Packaged { .. } => t!("新式菜单"),
                        Kind::Shell => t!("格式错误"),
                        _ => t!("已锁定"),
                    };
                    el.child(div().text_size(px(12.)).text_color(self.theme.fg_muted).child(tag))
                })
                .when(!special && self.page != Page::Blocked, |el| {
                    el.child(self.item_switch(format!("sub-toggle-{i}"), it, None, cx))
                })
                .on_click(cx.listener(move |v, _, _, cx| v.select(id.clone(), cx)));
            card = card.child(line)
        }
        card
    }
    pub(super) fn sub_detail(&self, it: &MenuItem, window: &Window, cx: &mut Context<Self>) -> Div {
        if sub::is_group(&it.id) {
            return self.group_detail(it, cx);
        }
        if matches!(self.page, Page::Drag | Page::Blocked) {
            return self.rule_detail(it, window, cx);
        }
        let special = sub::divider(it) || it.path.is_empty();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(13.))
            .child(div().text_size(px(17.)).child(it.name.clone()))
            .children(self.render_editor(cx));
        if !special {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.menu_icon(it, 28., window))
                    .child(if it.enabled { t!("已启用") } else { t!("已禁用") }),
            );
        }
        if self.page == Page::New && sub::fixed(it) {
            body = body
                .child(self.detail(if it.id.starts_with('.') { t!("扩展名") } else { t!("类型") }, it.id.clone()))
                .child(t!("此项位置固定"));
        } else if self.page == Page::New {
            let locked = self.stage.options.contains(&(Toggle::LockNew, true));
            body = body
                .child(self.detail(t!("扩展名"), it.id.clone()))
                .when(!locked, |el| el.child(t!("顺序可能被系统重置，可以在列表下方锁定。")))
        }
        if matches!(self.page, Page::Shared(_)) {
            body = body.child(t!("修改命令会影响所有引用它的菜单。删除只会移除当前引用。"))
        }
        if self.page.tree() || self.page == Page::WinX || self.page == Page::New && !sub::fixed(it) {
            let mut row = div().flex().gap(px(6.));
            for (label, delta) in [(t!("上移"), -1), (t!("下移"), 1)] {
                let target = it.clone();
                row = row.child(self.button(label, label).on_click(
                    cx.listener(move |v, _, _, cx| v.request(target.clone(), Action::Move(delta), cx)),
                ))
            }
            body = body.child(row)
        }
        if self.page == Page::WinX {
            body = body.child(self.winx_options(it, cx))
        }
        if !it.path.is_empty() {
            body = body
                .child(self.detail(if self.page.files() { t!("文件") } else { t!("注册表位置") }, it.path.clone()))
        }
        if let Some(cmd) = it.command.clone() {
            body = body.child(self.detail(t!("命令"), cmd))
        }
        if self.page.tree() && !special {
            return body.child(self.render_actions(it, cx));
        }
        let mut row = div().flex().flex_wrap().gap(px(6.));
        if !special {
            row = row.child(
                self.button("rename", t!("改名称"))
                    .on_click(cx.listener(|v, _, w, cx| v.start_edit(Field::Name, w, cx))),
            );
            if self.page == Page::Open || self.page.files() && it.command.is_some() {
                row = row.child(
                    self.button("change-command", t!("改命令"))
                        .on_click(cx.listener(|v, _, w, cx| v.start_edit(Field::Command, w, cx))),
                )
            }
            if self.page == Page::New || it.path.to_lowercase().ends_with(".lnk") {
                let target = it.clone();
                row = row.child(
                    self.button("icon", t!("改图标"))
                        .on_click(cx.listener(move |v, _, w, cx| v.pick_icon(target.clone(), w, cx))),
                )
            }
        }
        let target = it.clone();
        body.child(
            row.child(
                self.button("delete", t!("删除"))
                    .text_color(self.theme.danger)
                    .on_click(cx.listener(move |v, _, _, cx| v.request(target.clone(), Action::Delete, cx))),
            ),
        )
    }
    pub(super) fn add_buttons(&self, cx: &mut Context<Self>) -> Div {
        let title = match self.page {
            Page::New => t!("+ 添加格式"),
            Page::Open => t!("+ 添加程序"),
            Page::Drag => t!("+ 添加扩展"),
            Page::Blocked => t!("+ 添加 GUID"),
            _ => t!("+ 添加菜单"),
        };
        div()
            .flex()
            .gap(px(8.))
            .mt(px(12.))
            .child(self.button("new", title).on_click(cx.listener(|v, _, w, cx| {
                let rule = matches!(v.page, Page::Drag | Page::Blocked);
                let fields = [
                    if v.page == Page::New {
                        ".docx"
                    } else if rule {
                        "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}"
                    } else {
                        t!("名称")
                    },
                    if v.page == Page::New { t!("选择模板文件") } else { t!("程序路径") },
                    t!("参数（可选）"),
                    t!("图标路径（可选）"),
                ]
                .map(|hint| {
                    cx.new(|cx| {
                        TextInput::with_placeholder(hint, v.theme, Arc::new(AtomicBool::new(true)), cx)
                    })
                });
                let groups = if v.page == Page::WinX {
                    links::groups()
                        .unwrap_or_default()
                        .iter()
                        .map(|p| p.file_name().unwrap().to_string_lossy().into())
                        .collect()
                } else if v.page == Page::Drag {
                    rules::DRAG_SOURCES.iter().map(|(_, title)| i18n::tr(title).to_string()).collect()
                } else {
                    vec![]
                };
                // 剪贴板里正好是 GUID 时直接填上，通常是刚在别处“复制 GUID”过
                if rule
                    && let Some(g) =
                        cx.read_from_clipboard().and_then(|c| c.text()).and_then(|t| guid::parse(&t))
                {
                    fields[0].update(cx, |input, cx| input.set_text(guid::braced(&g), false, cx));
                }
                fields[0].read(cx).focus_handle(cx).focus(w, cx);
                v.editor = None;
                v.presets = None;
                v.form = Some(Form { picker: None, fields, multi: false, template: false, groups, group: 0 });
                cx.notify()
            })))
            .when(self.page == Page::Root && self.subject.scene.has_presets(), |el| {
                el.child(self.button("presets", t!("+ 常用菜单")).on_click(cx.listener(|v, _, _, cx| {
                    v.form = None;
                    v.editor = None;
                    v.presets = Some(vec![]);
                    v.load_presets(cx);
                    cx.notify()
                })))
            })
            .when(self.page == Page::WinX, |el| {
                el.child(self.button("new-group", t!("+ 新建分组")).on_click(
                    cx.listener(|v, _, _, cx| v.request(sub::placeholder(), Action::NewGroup, cx)),
                ))
            })
            .when(self.page.tree(), |el| {
                el.child(self.button("separator", t!("+ 分隔线")).on_click(
                    cx.listener(|v, _, _, cx| v.request(sub::placeholder(), Action::Separator, cx)),
                ))
            })
    }
    /// 常用菜单面板：按注册表位置分组，打开开关就加入菜单
    pub(super) fn render_presets(&self, list: &[PresetEntry], cx: &mut Context<Self>) -> Div {
        let muted = self.theme.fg_muted;
        let mut body = div()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(div().text_size(px(17.)).child(t!("常用菜单")))
            .child(
                div()
                    .pt(px(4.))
                    .text_size(px(12.))
                    .text_color(muted)
                    .child(t!("打开开关就加入左边的菜单，关闭则移除。")),
            );
        let mut group = "";
        for (i, p) in list.iter().enumerate() {
            if p.group != group {
                group = p.group;
                body = body.child(
                    div()
                        .pt(px(14.))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .text_color(muted)
                        .child(t!("适合：{}", i18n::tr(group))),
                );
            }
            let (entry, repair) = (p.clone(), p.clone());
            let hint = if p.stale { t!("MenuStage 换了位置，这个菜单已失效") } else { i18n::tr(p.preset.hint) };
            body = body.child(
                div()
                    .py(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().min_w(px(0.)).child(p.name.clone()))
                                    .when(p.preset.multi(), |el| el.child(self.glyph("\u{E76C}", 10.))),
                            )
                            .when(!hint.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(if p.stale { self.theme.danger } else { muted })
                                        .child(hint),
                                )
                            }),
                    )
                    .when(p.stale, |el| {
                        el.child(self.button(format!("preset-fix-{i}"), t!("修复")).on_click(cx.listener(
                            move |v, _, _, cx| {
                                let action = Action::Preset(repair.base.clone(), repair.preset, true);
                                v.request(sub::placeholder(), action, cx)
                            },
                        )))
                    })
                    .child(self.switch(format!("preset-{i}").into(), p.on).on_click(cx.listener(
                        move |v, _, _, cx| {
                            let action = Action::Preset(entry.base.clone(), entry.preset, !entry.on);
                            v.request(sub::placeholder(), action, cx)
                        },
                    ))),
            )
        }
        body
    }
    fn browse(&self, input: Entity<TextInput>, icon: bool, w: &Window, cx: &mut Context<Self>) {
        let owner = win32::window_handle(w);
        let picked = (!icon).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            })
        });
        cx.spawn(async move |_, cx| {
            let value = if let Some(paths) = picked {
                paths
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
                    .and_then(|v| v.first().map(|p| p.display().to_string()))
            } else {
                cx.background_executor()
                    .spawn(async move { win32::pick_icon(r"%SystemRoot%\System32\imageres.dll", owner) })
                    .await
            };
            if let Some(s) = value {
                input.update(cx, |input, cx| input.set_text(s, false, cx));
            }
        })
        .detach()
    }
    fn start_copy(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((parent, _, _)) = self.trail.last().cloned() else { return };
        let Some(form) = &mut self.form else { return };
        if form.picker.is_some() {
            return;
        }
        let search = cx.new(|cx| {
            TextInput::with_placeholder(t!("搜索名称或命令"), self.theme, Arc::new(AtomicBool::new(true)), cx)
        });
        let observer = cx.observe(&search, |_, _, cx| cx.notify());
        w.focus(&search.focus_handle(cx), cx);
        form.picker = Some(CopyPicker {
            parent: parent.clone(),
            search: search.clone(),
            _observer: observer,
            items: None,
            checked: Default::default(),
            disable: false,
        });
        let subject = self.subject.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { parent.candidates(&subject) }).await;
            let _ = this.update(cx, |v, cx| {
                // 搜索框实体标识本次选择，放弃已经切走的表单所发出的查询。
                let Some(picker) =
                    v.form.as_mut().and_then(|f| f.picker.as_mut()).filter(|p| p.search == search)
                else {
                    return;
                };
                match result {
                    Ok(items) => picker.items = Some(items),
                    Err(e) => {
                        picker.items = Some(vec![]);
                        v.notify_user(describe(&e), true, cx)
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }

    fn render_copy(&self, p: &CopyPicker, window: &Window, cx: &mut Context<Self>) -> Div {
        let query = p.search.read(cx).text().trim().to_lowercase();
        let mut list =
            div().id("copy-items").max_h(px(230.)).overflow_y_scroll().rounded(px(6.)).bg(self.theme.card);
        let mut shown = 0;
        for (i, it) in p.items.iter().flatten().enumerate() {
            if !query.is_empty()
                && !it.name.to_lowercase().contains(&query)
                && !it.command.as_deref().unwrap_or_default().to_lowercase().contains(&query)
            {
                continue;
            }
            shown += 1;
            let checked = p.checked.contains(&i);
            let name = if it.enabled { it.name.clone() } else { t!("{}（已禁用）", it.name) };
            list = list.child(
                self.row(format!("copy-{i}"), checked)
                    .child(self.glyph(if checked { "\u{E73A}" } else { "\u{E739}" }, 16.))
                    .child(self.menu_icon(it, 18., window))
                    .child(self.row_text(name))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(p) = v.form.as_mut().and_then(|f| f.picker.as_mut()) {
                            if !p.checked.remove(&i) {
                                p.checked.insert(i);
                            }
                            cx.notify()
                        }
                    })),
            );
        }
        if shown == 0 {
            list = list.child(div().p(px(10.)).child(if p.items.is_none() {
                t!("正在读取母菜单…")
            } else if query.is_empty() {
                t!("母菜单中没有可复制的普通命令")
            } else {
                t!("没有匹配的菜单")
            }))
        }
        let count = p.checked.len();
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(
                div()
                    .flex()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .bg(self.theme.card)
                    .border_1()
                    .border_color(self.theme.line)
                    .child(p.search.clone()),
            )
            .child(list)
            .child(t!("已选择 {} 项", count))
            .child(
                self.button(
                    "disable-after-copy",
                    if p.disable { t!("☑ 复制后禁用原菜单") } else { t!("☐ 复制后禁用原菜单") },
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    if let Some(p) = v.form.as_mut().and_then(|f| f.picker.as_mut()) {
                        p.disable = !p.disable;
                        cx.notify()
                    }
                })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(self.button("cancel-copy", t!("取消")).on_click(cx.listener(|v, _, _, cx| {
                        v.form = None;
                        cx.notify()
                    })))
                    .child(
                        self.primary_button("apply-copy", t!("复制添加"))
                            .when(count == 0 || self.busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|v, _, _, cx| {
                                let Some(p) = v.form.as_ref().and_then(|f| f.picker.as_ref()) else { return };
                                let Some(all) = &p.items else { return };
                                if p.checked.is_empty() || v.busy {
                                    return;
                                }
                                let items: Vec<_> = p.checked.iter().map(|i| all[*i].clone()).collect();
                                let disable = p.disable && items.iter().any(|it| it.enabled);
                                v.request(
                                    sub::placeholder(),
                                    Action::Copy { parent: p.parent.clone(), items, disable },
                                    cx,
                                )
                            })),
                    ),
            )
    }
    pub(super) fn render_form(&self, f: &Form, window: &Window, cx: &mut Context<Self>) -> Div {
        let new = self.page == Page::New;
        if matches!(self.page, Page::Drag | Page::Blocked) {
            return self.render_rule_form(f, cx);
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .text_size(px(13.))
            .child(div().text_size(px(17.)).child(if new { t!("添加格式") } else { t!("添加菜单") }));
        if self.page.tree() {
            body = body.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        self.button("manual", t!("手动添加"))
                            .when(f.picker.is_none(), |el| el.text_color(self.theme.accent))
                            .on_click(cx.listener(|v, _, w, cx| {
                                if let Some(f) = &mut v.form {
                                    f.picker = None;
                                    w.focus(&f.fields[0].focus_handle(cx), cx);
                                    cx.notify()
                                }
                            })),
                    )
                    .child(
                        self.button("copy", t!("从母菜单复制"))
                            .when(f.picker.is_some(), |el| el.text_color(self.theme.accent))
                            .on_click(cx.listener(|v, _, w, cx| v.start_copy(w, cx))),
                    ),
            );
            if let Some(p) = &f.picker {
                return body.child(self.render_copy(p, window, cx));
            }
        }
        if new || self.page.tree() || self.page == Page::Root {
            let (labels, selected) = if new {
                ([t!("空白文件"), t!("使用模板文件")], f.template)
            } else {
                ([t!("单级命令"), t!("多级菜单")], f.multi)
            };
            let mut options = div().flex().gap(px(6.));
            for (option, label) in [false, true].into_iter().zip(labels) {
                let mark = if option == selected { "●" } else { "○" };
                options = options.child(
                    self.button(label, format!("{mark} {label}"))
                        .when(option == selected, |el| el.text_color(self.theme.accent))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(form) = &mut v.form {
                                if new { form.template = option } else { form.multi = option }
                            }
                            cx.notify()
                        })),
                );
            }
            body = body.child(options);
        }
        if self.page.tree() || self.page == Page::Root {
            if self.page == Page::Root {
                body = body.child(self.detail(t!("添加位置"), sub::destination(&self.subject)))
            }
            if !f.multi {
                body = body.child(match self.subject.scene {
                    Scene::Folder | Scene::Drive | Scene::Library => t!("自动附加目录参数 \"%V\""),
                    Scene::File | Scene::LnkFile | Scene::ExeFile | Scene::UnknownType => {
                        t!("自动附加文件参数 \"%1\"")
                    }
                    _ => t!("按填写的参数执行"),
                })
            }
        }
        if self.page == Page::WinX {
            let mut groups = div().flex().flex_wrap().gap(px(4.));
            for (i, g) in f.groups.iter().enumerate() {
                groups = groups.child(
                    self.button(format!("group-{i}"), g.clone())
                        .when(f.group == i, |el| el.text_color(self.theme.accent))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(f) = &mut v.form {
                                f.group = i
                            }
                            cx.notify()
                        })),
                )
            }
            body = body.child(t!("分组")).child(groups)
        }
        for (i, input) in f.fields.iter().enumerate() {
            if new && (i > 1 || i == 1 && !f.template)
                || f.multi && (i == 1 || i == 2)
                || self.page == Page::Open && i == 3
            {
                continue;
            }
            let field = input.clone();
            let label = if new {
                [t!("扩展名（如 .docx）"), t!("本地模板（同格式，最多 1 MiB）")][i]
            } else {
                [t!("名称"), t!("程序"), t!("参数"), t!("图标")][i]
            };
            body =
                body.child(label).child(
                    div()
                        .flex()
                        .gap(px(5.))
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(34.))
                                .flex_1()
                                .min_w(px(0.))
                                .px(px(8.))
                                .bg(self.theme.card)
                                .rounded(px(5.))
                                .border_1()
                                .border_color(self.theme.line)
                                .child(input.clone()),
                        )
                        .when(i == 1 || i == 3, |el| {
                            el.child(self.button(format!("pick-{i}"), t!("选择")).on_click(
                                cx.listener(move |v, _, w, cx| v.browse(field.clone(), i == 3, w, cx)),
                            ))
                        }),
                )
        }
        body.child(
            div()
                .flex()
                .gap(px(8.))
                .child(self.button("cancel-add", t!("取消")).on_click(cx.listener(|v, _, _, cx| {
                    v.form = None;
                    cx.notify()
                })))
                .child(self.primary_button("submit-add", t!("添加")).on_click(cx.listener(
                    move |v, _, _, cx| {
                        let Some(f) = &v.form else { return };
                        let [name, mut program, args, icon] =
                            f.fields.each_ref().map(|e| e.read(cx).text().trim().to_string());
                        if new && !f.template {
                            program.clear()
                        }
                        if new && f.template && program.is_empty() {
                            v.notify_user(t!("请选择模板文件"), true, cx);
                            return;
                        }
                        let d = Draft {
                            name,
                            program,
                            args,
                            icon,
                            multi: f.multi,
                            group: f.groups.get(f.group).cloned().unwrap_or_default(),
                        };
                        v.request(sub::placeholder(), Action::Add(d), cx)
                    },
                ))),
        )
    }

    /// 子菜单页中的系统项：只显示，选中后详情栏说明不能开关
    fn system_line(&self, i: usize, text: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = system_id(text);
        self.row(format!("sub-system-{i}"), self.selected.as_ref() == Some(&id))
            .child(div().flex_shrink_0().size(px(18.)))
            .child(self.row_text(text.to_string()).text_color(self.theme.fg_muted))
            .child(div().text_size(px(12.)).text_color(self.theme.fg_muted).child(t!("系统项")))
            .on_click(cx.listener(move |v, _, _, cx| v.select(id.clone(), cx)))
    }
    /// 右键拖拽扩展和 GUID 锁条目的详情
    fn rule_detail(&self, it: &MenuItem, window: &Window, cx: &mut Context<Self>) -> Div {
        let muted = self.theme.fg_muted;
        let blocked = self.page == Page::Blocked;
        let status = match (&it.kind, blocked) {
            (Kind::Packaged { .. }, true) => t!("Win11 新式菜单，已禁用"),
            (Kind::Shell, true) => t!("屏蔽列表里的值不是有效的 GUID"),
            (_, true) => t!("已锁定，所有地方都不会加载"),
            (_, false) if !it.enabled => t!("已禁用，右键拖拽时不会显示"),
            (Kind::ShellEx { guid: g }, false) if menu::is_blocked(g) => t!("已启用，但被 GUID 锁屏蔽"),
            _ => t!("已启用"),
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(13.))
            .child(
                div().flex().gap(px(12.)).child(self.menu_icon(it, 36., window)).child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(it.name.clone()))
                        .child(div().text_size(px(12.5)).text_color(muted).child(status)),
                ),
            );
        if !blocked {
            let source = rules::drag_source(it).unwrap_or(t!("未知"));
            return body
                .child(self.detail(t!("登记位置"), source.into()))
                .child(div().text_size(px(12.)).text_color(muted).child(
                    t!("菜单里显示的文字由扩展自己决定，这里的名称来自 GUID 字典，可能与实际不同。"),
                ))
                .when_some(it.file.clone(), |el, f| el.child(self.detail(t!("文件"), f)))
                .child(self.detail(t!("注册表位置"), it.path.clone()))
                .child(self.render_actions(it, cx));
        }
        let places = rules::blocked_places(&it.id);
        body = body
            .child(self.detail("GUID", it.id.clone()))
            .child(self.detail(t!("登记位置"), if places.is_empty() { t!("无").into() } else { places.join(t!("、")) }))
            .when_some(it.file.clone(), |el, f| el.child(self.detail(t!("文件"), f)));
        if matches!(it.kind, Kind::Packaged { .. }) {
            body = body.child(div().text_size(px(12.)).text_color(muted).child(
                t!("在常用场景里关闭新式菜单的开关时，程序会把它写到这里。解除锁定就等于重新打开它。"),
            ));
        }
        let mut row = div().flex().flex_wrap().gap(px(6.));
        if let Some(file) = it.file.clone() {
            row = row.child(self.button("rule-file", t!("文件位置")).on_click(move |_, _, _| win32::open_location(&file)));
        }
        if !it.path.is_empty() {
            let path = it.path.clone();
            row = row.child(self.button("rule-regedit", t!("注册表位置")).on_click(cx.listener(move |v, _, _, cx| {
                if let Err(e) = win32::open_regedit(&path) {
                    v.notify_user(describe(&e), true, cx);
                }
            })));
        }
        let value = it.id.clone();
        row = row.child(self.button("rule-copy", t!("复制 GUID")).on_click(cx.listener(move |v, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
            v.notify_user(t!("已复制 {}", value), false, cx);
        })));
        let (target, value) = (it.clone(), it.id.clone());
        row = row.child(self.primary_button("rule-unblock", t!("解除锁定")).on_click(
            cx.listener(move |v, _, _, cx| v.request(target.clone(), Action::Unblock(value.clone()), cx)),
        ));
        body.child(row)
    }
    /// 右键拖拽“添加扩展”、GUID 锁“添加 GUID”共用的表单：只填 GUID，拖拽另选登记位置
    fn render_rule_form(&self, f: &Form, cx: &mut Context<Self>) -> Div {
        let drag = self.page == Page::Drag;
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .text_size(px(13.))
            .child(div().text_size(px(17.)).child(if drag { t!("添加右键拖拽扩展") } else { t!("锁定 GUID") }))
            .child(div().text_size(px(12.)).text_color(self.theme.fg_muted).child(if drag {
                t!("填写扩展的 GUID，可以在真实菜单里选中扩展后点“复制 GUID”得到。")
            } else {
                t!("锁定后，资源管理器在任何地方都不再加载这个扩展，重启资源管理器后生效。")
            }));
        if drag {
            let mut groups = div().flex().flex_wrap().gap(px(4.));
            for (i, g) in f.groups.iter().enumerate() {
                groups = groups.child(
                    self.button(format!("source-{i}"), g.clone())
                        .when(f.group == i, |el| el.text_color(self.theme.accent))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(f) = &mut v.form {
                                f.group = i
                            }
                            cx.notify()
                        })),
                )
            }
            body = body.child(t!("登记位置")).child(groups);
        }
        body.child("GUID")
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(34.))
                    .px(px(8.))
                    .bg(self.theme.card)
                    .rounded(px(5.))
                    .border_1()
                    .border_color(self.theme.line)
                    .child(f.fields[0].clone()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(self.button("cancel-add", t!("取消")).on_click(cx.listener(|v, _, _, cx| {
                        v.form = None;
                        cx.notify()
                    })))
                    .child(self.primary_button("submit-add", if drag { t!("添加") } else { t!("锁定") }).on_click(
                        cx.listener(|v, _, _, cx| {
                            let Some(f) = &v.form else { return };
                            let d = Draft {
                                name: f.fields[0].read(cx).text().trim().to_string(),
                                group: f.groups.get(f.group).cloned().unwrap_or_default(),
                                ..Default::default()
                            };
                            v.request(sub::placeholder(), Action::Add(d), cx)
                        }),
                    )),
            )
    }
}
