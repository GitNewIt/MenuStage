//! 详细编辑选项的显示与修改：真实菜单详情栏里的软件选项，以及程序设置页的资源管理器选项
use super::*;
use crate::model::detail::{Control, Group as RuleGroup, Opt, Value};

/// 正在编辑的数字或文字选项
pub(super) struct RuleEdit {
    id: String,
    input: Entity<TextInput>,
    _subscription: Subscription,
}

impl AppView {
    /// 重新读取当前可见的选项值：设置页的系统选项，或选中扩展对应软件的选项。
    /// 每项只读一两个注册表值，直接在界面线程读取
    pub(super) fn refresh_rules(&mut self) {
        let opts: Vec<&Opt> = if self.group == Group::Settings {
            detail::system().flat_map(|g| &g.options).collect()
        } else if self.page == Page::Root {
            self.selected_item()
                .and_then(|it| it.guid())
                .and_then(detail::for_guid)
                .map(|g| g.options.iter().collect())
                .unwrap_or_default()
        } else {
            vec![]
        };
        self.rule_values = opts.into_iter().map(|o| (o.id.clone(), detail::read(o))).collect();
    }

    fn rule_value(&self, id: &str) -> Option<&Value> {
        self.rule_values.iter().find(|(i, _)| i == id).map(|(_, v)| v)
    }

    fn start_rule_edit(&mut self, opt: &'static Opt, window: &mut Window, cx: &mut Context<Self>) {
        let text = match self.rule_value(&opt.id) {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        };
        let theme = self.theme;
        let input = cx.new(|cx| {
            let mut input = TextInput::with_placeholder("", theme, Arc::new(AtomicBool::new(true)), cx);
            input.set_text(text, true, cx);
            input
        });
        let subscription = cx.subscribe(&input, move |view, _, event, cx| match event {
            TextInputEvent::Submit => view.submit_rule_edit(opt, cx),
            TextInputEvent::Cancel => {
                view.rule_edit = None;
                cx.notify();
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.rule_edit = Some(RuleEdit { id: opt.id.clone(), input, _subscription: subscription });
        cx.notify();
    }

    fn submit_rule_edit(&mut self, opt: &'static Opt, cx: &mut Context<Self>) {
        let Some(edit) = &self.rule_edit else { return };
        let text = edit.input.read(cx).text().trim().to_string();
        let value = match opt.control {
            Control::Number { min, max, .. } => match text.parse::<i64>() {
                Ok(n) => Value::Number(n),
                Err(_) => {
                    self.notify_user(t!("请输入 {} 到 {} 之间的整数", min, max), true, cx);
                    return;
                }
            },
            _ => Value::Text(text),
        };
        if self.rule_value(&opt.id) == Some(&value) {
            self.rule_edit = None;
            cx.notify();
            return;
        }
        self.request(sub::placeholder(), Action::Detail(opt.id.clone(), value), cx);
    }

    /// 一组选项。`wide` 为设置页的宽列表样式，否则为详情栏里的紧凑样式
    pub(super) fn render_rule_group(&self, group: &'static RuleGroup, wide: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut list = div().w_full().flex().flex_col();
        if wide {
            list = list.max_w(px(820.)).rounded(px(8.)).bg(t.card).border_1().border_color(t.line);
        }
        let count = group.options.len();
        for (i, opt) in group.options.iter().enumerate() {
            let mut desc: Vec<String> = opt.tip.iter().cloned().collect();
            if opt.restart {
                desc.push(t!("重启资源管理器后生效").into());
            }
            let row = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .when(wide, |el| el.px(px(16.)).py(px(12.)))
                .when(!wide, |el| el.py(px(6.)))
                .when(wide && i + 1 < count, |el| el.border_b_1().border_color(t.line))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(if wide { 14. } else { 13. })).child(opt.text.clone()))
                        .children((!desc.is_empty()).then(|| {
                            div().text_size(px(12.)).text_color(t.fg_muted).child(desc.join(t!("；")))
                        })),
                )
                .child(self.rule_control(opt, cx));
            list = list.child(row);
        }
        let title = if wide { group.title.clone() } else { t!("{} 的详细设置", group.title) };
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .when(wide, |el| el.max_w(px(820.)).pt(px(18.)).pb(px(8.)))
                    .when(!wide, |el| el.pt(px(8.)).pb(px(2.)).border_t_1().border_color(t.line))
                    .text_size(px(12.5))
                    .text_color(t.fg_muted)
                    .child(title),
            )
            .child(list)
    }

    /// 选项右侧的控件：开关，或显示当前值、点击后可编辑的按钮
    fn rule_control(&self, opt: &'static Opt, cx: &mut Context<Self>) -> AnyElement {
        let id = opt.id.clone();
        if let Some(edit) = self.rule_edit.as_ref().filter(|e| e.id == id) {
            return div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .w(px(if opt.control == Control::Text { 180. } else { 80. }))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .bg(self.theme.bg)
                        .border_1()
                        .border_color(self.theme.accent)
                        .flex()
                        .items_center()
                        .child(edit.input.clone()),
                )
                .child(
                    self.primary_button("rule-save", t!("保存"))
                        .on_click(cx.listener(move |v, _, _, cx| v.submit_rule_edit(opt, cx))),
                )
                .child(self.button("rule-cancel", t!("取消")).on_click(cx.listener(|v, _, _, cx| {
                    v.rule_edit = None;
                    cx.notify()
                })))
                .into_any_element();
        }
        match (opt.control, self.rule_value(&id)) {
            (Control::Switch, value) => {
                let on = value != Some(&Value::Bool(false));
                self.switch(format!("rule-{id}").into(), on)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.request(sub::placeholder(), Action::Detail(id.clone(), Value::Bool(!on)), cx)
                    }))
                    .into_any_element()
            }
            (control, value) => {
                let label = match value {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::Text(t)) if !t.is_empty() => t.clone(),
                    _ => t!("未设置").into(),
                };
                // 数字项标出系统默认值，方便改回去
                let label = match control {
                    Control::Number { default, .. } if Some(&Value::Number(default)) != value => {
                        t!("{}（默认 {}）", label, default)
                    }
                    _ => label,
                };
                self.button(format!("rule-{id}"), label)
                    .on_click(cx.listener(move |v, _, w, cx| v.start_rule_edit(opt, w, cx)))
                    .into_any_element()
            }
        }
    }
}
