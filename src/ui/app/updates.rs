//! 检查更新：启动时每天自动查一次，设置页可手动检查；发现新版后下载、替换并重启
use super::*;
use crate::win32::update::{self, Release};

/// 更新的进度
pub(super) enum UpdateState {
    Idle,
    Checking,
    Latest,
    Found(Release),
    Downloading(String),
}

impl AppView {
    /// 启动时调用：开启了自动检查且今天还没查过才联网
    pub(super) fn auto_check_update(&mut self, cx: &mut Context<Self>) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if !self.config.auto_update || self.config.update_checked == today {
            return;
        }
        self.update_config(|c| c.update_checked = today, cx);
        self.check_update(false, cx);
    }

    /// 查询最新版本。`manual` 为用户点的按钮：结果都要告诉用户，且不理会“忽略此版”
    pub(super) fn check_update(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(self.update, UpdateState::Checking | UpdateState::Downloading(_)) {
            return;
        }
        self.update = UpdateState::Checking;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { update::latest() }).await;
            let _ = this.update(cx, |view, cx| {
                view.update = match result {
                    Ok(r) if update::newer(update::current(), &r.version) => {
                        view.update_bar = manual || r.version != view.config.skip_version;
                        UpdateState::Found(r)
                    }
                    Ok(_) => {
                        if manual {
                            view.notify_user(t!("已是最新版"), false, cx);
                        }
                        UpdateState::Latest
                    }
                    // 自动检查失败（没网、被限流）不打扰用户
                    Err(e) => {
                        if manual {
                            view.notify_user(t!("检查更新失败：{}", e), true, cx);
                        }
                        UpdateState::Idle
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 点“更新”：先确认；发布里没有程序文件时只能去发布页手动下载
    fn request_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Found(r) = &self.update else { return };
        if r.asset.is_none() {
            cx.open_url(&r.page);
            self.notify_user(t!("这个版本没有提供可直接替换的程序，已打开发布页"), true, cx);
            return;
        }
        self.confirm = Some(Confirm {
            title: t!("更新到 {}？", r.version).into(),
            body: t!("会下载新版程序并替换当前程序，完成后自动重新打开。下载期间可以继续使用。").into(),
            button: t!("更新").into(),
            danger: false,
            then: Pending::Update,
        });
        cx.notify();
    }

    /// 确认后执行：下载、校验、替换，成功就退出，由新程序接着运行
    pub(super) fn run_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Found(r) = &self.update else { return };
        let Some(asset) = r.asset.clone() else { return };
        let release = r.clone();
        let readonly = self.readonly;
        self.update = UpdateState::Downloading(release.version.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { update::download(&asset).and_then(|bytes| update::install(&bytes, readonly)) })
                .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => cx.quit(),
                Err(e) => {
                    view.update = UpdateState::Found(release);
                    view.notify_user(t!("更新失败：{}", e), true, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 窗口底部的新版本提示
    pub(super) fn render_update_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let bar = div()
            .mx(px(12.))
            .mb(px(12.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .flex()
            .items_center()
            .gap(px(8.));
        match &self.update {
            UpdateState::Downloading(v) => Some(
                bar.child(div().flex_1().text_size(px(13.)).child(t!("正在下载 {}，完成后会自动重新打开…", v))),
            ),
            UpdateState::Found(r) if self.update_bar => {
                let (page, version) = (r.page.clone(), r.version.clone());
                Some(
                    bar.child(div().flex_1().text_size(px(13.)).child(t!("发现新版本 {}（当前 {}）", r.version, update::current())))
                    .child(
                        self.primary_button("update-now", t!("更新"))
                            .on_click(cx.listener(|v, _, _, cx| v.request_update(cx))),
                    )
                    .child(self.button("update-notes", t!("更新说明")).on_click(move |_, _, cx| cx.open_url(&page)))
                    .child(self.button("update-skip", t!("忽略此版")).on_click(cx.listener(move |v, _, _, cx| {
                        let version = version.clone();
                        v.update_bar = false;
                        v.update_config(|c| c.skip_version = version, cx);
                    }))),
                )
            }
            _ => None,
        }
    }

    /// 设置页里的“自动检查更新”和版本两行
    pub(super) fn render_update_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let t = self.theme;
        let row = |title: String, desc: String| {
            div()
                .px(px(16.))
                .py(px(12.))
                .flex()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(14.)).child(title))
                        .child(div().text_size(px(12.5)).text_color(t.fg_muted).child(desc)),
                )
        };
        let auto = row(t!("自动检查更新").into(), t!("启动时查看 GitHub 上有没有新版本，每天最多一次").into())
            .border_b_1()
            .border_color(t.line)
            .child(self.switch("set-update".into(), self.config.auto_update).on_click(cx.listener(|v, _, _, cx| {
                v.update_config(|c| c.auto_update = !c.auto_update, cx)
            })));
        let status = match &self.update {
            UpdateState::Checking => t!("正在检查更新…").to_string(),
            UpdateState::Latest => t!("已是最新版").into(),
            UpdateState::Found(r) => t!("发现新版本 {}", r.version),
            UpdateState::Downloading(v) => t!("正在下载 {}…", v),
            UpdateState::Idle => {
                t!("开源协议 GPL-3.0。菜单规则与名称字典来自 BluePointLilac 的 ContextMenuManager").into()
            }
        };
        let mut version = row(format!("MenuStage {}", update::current()), status).child(
            div()
                .flex()
                .gap(px(6.))
                .when(matches!(self.update, UpdateState::Found(_)), |el| {
                    el.child(
                        self.primary_button("set-update-now", t!("更新"))
                            .on_click(cx.listener(|v, _, _, cx| v.request_update(cx))),
                    )
                })
                .child(self.button("check-update", t!("检查更新")).on_click(cx.listener(|v, _, _, cx| v.check_update(true, cx))))
                .child(
                    self.button("open-repo", t!("项目主页"))
                        .on_click(|_, _, cx| cx.open_url(env!("CARGO_PKG_REPOSITORY"))),
                ),
        );
        if matches!(self.update, UpdateState::Checking | UpdateState::Downloading(_)) {
            version = version.opacity(0.8);
        }
        vec![auto, version]
    }
}

impl AppView {
    /// 切换界面语言，立即生效。已读到的菜单里也有程序生成的文字（如分组标题），一并重新读取
    fn switch_language(&mut self, code: String, cx: &mut Context<Self>) {
        crate::i18n::set(&code);
        self.update_config(|c| c.language = code, cx);
        self.visited.clear();
        self.refresh_rules();
        self.reload(cx);
    }

    /// 设置页的语言行。标题固定写两种语言，选错了语言也能找回来
    pub(super) fn render_language_row(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut buttons = div().flex().flex_wrap().gap(px(6.));
        let options =
            std::iter::once((String::new(), t!("跟随系统").to_string())).chain(self.languages.iter().cloned());
        for (code, name) in options {
            let active = self.config.language == code;
            let id = format!("lang-{code}");
            let button = if active { self.filled_button(id, name, false) } else { self.button(id, name) };
            buttons = buttons.child(button.on_click(cx.listener(move |v, _, _, cx| {
                if !active {
                    v.switch_language(code.clone(), cx)
                }
            })));
        }
        div()
            .px(px(16.))
            .py(px(12.))
            .border_b_1()
            .border_color(t.line)
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(14.)).child("语言 / Language"))
                    .child(div().text_size(px(12.5)).text_color(t.fg_muted).child(t!(
                        "系统自带的菜单文字跟随 Windows。把翻译文件放进 lang 文件夹可以新增语言"
                    ))),
            )
            .child(buttons)
            .child(self.button("open-lang", t!("lang 文件夹")).on_click(cx.listener(|v, _, _, cx| {
                let dir = crate::model::config::dir().join("lang");
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| win32::open_folder(&dir)) {
                    v.notify_user(describe(&e), true, cx);
                }
            })))
    }
}
