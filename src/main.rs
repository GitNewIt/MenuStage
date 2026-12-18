//! MenuStage：Windows 右键菜单管理器
//!
//! 命令行参数：
//! - `--readonly`：只读查看，不申请管理员权限，所有修改都会被拒绝
//! - `--menu <动作> [参数]`：执行“常用菜单”里的命令，由资源管理器启动
//! - `--updated <进程号>`：更新后由旧程序启动，等旧进程退出再清理旧文件

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod model;
mod ui;
mod win32;

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use ui::app::AppView;

fn main() {
    win32::enable_dpi_awareness();
    // 读取真实菜单的子进程也会返回错误说明，所以语言要最先设好
    i18n::set(&model::config::Config::load().language);
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 内部用途：作为子进程读取真实菜单，必须先于提权与单实例检查
    if let [flag, request] = args.as_slice() {
        if flag == "--probe-pipe" {
            return win32::probe::serve(request);
        }
        if flag == "--probe" {
            return win32::probe::run(request);
        }
    }
    if let [flag, rest @ ..] = args.as_slice()
        && flag == "--menu"
    {
        return win32::action::run(rest);
    }
    let readonly = args.iter().any(|a| a == "--readonly");
    // 更新后的首次启动要等旧进程退出，否则单实例检查会把自己挡掉；平时也顺手清理遗留的旧文件
    let old_pid = args.iter().position(|a| a == "--updated").and_then(|i| args.get(i + 1)?.parse().ok());
    win32::update::finish(old_pid);

    // 菜单大多登记在系统级注册表，修改需要管理员权限
    if !readonly && !win32::security::is_elevated() {
        win32::relaunch_elevated();
        return;
    }
    if !win32::acquire_single_instance() {
        return;
    }

    gpui_platform::application().run(move |cx: &mut App| {
        ui::text_input::bind_keys(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1080.0), px(720.0)),
                cx,
            ))),
            window_min_size: Some(size(px(860.0), px(560.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(win32::WINDOW_TITLE.into()),
                // 隐藏系统标题栏，由界面自己绘制
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| AppView::new(readonly, window, cx))
        })
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
