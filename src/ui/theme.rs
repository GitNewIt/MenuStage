//! 配色：由系统主题色推导出整套深浅色

use crate::model::config::ThemeMode;
use crate::win32;
use gpui::{Rgba, rgb};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// 强调色
    pub accent: Rgba,
    /// 强调色上的文字
    pub on_accent: Rgba,
    /// 窗口底色
    pub bg: Rgba,
    /// 卡片、菜单底色
    pub card: Rgba,
    /// 中间模拟桌面的底色
    pub stage: Rgba,
    pub fg: Rgba,
    pub fg_muted: Rgba,
    pub line: Rgba,
    /// 按钮底色
    pub button: Rgba,
    pub button_hover: Rgba,
    /// 开关关闭时的底色
    pub off: Rgba,
    /// 开关关闭时的圆点
    pub knob: Rgba,
    pub danger: Rgba,
}

/// 按比例混合两种颜色，`t` 为 `b` 所占比例
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.0,
    }
}

/// WCAG 相对亮度
fn luminance(c: Rgba) -> f32 {
    let f = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
}

fn contrast(a: Rgba, b: Rgba) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

impl Theme {
    pub fn current(mode: ThemeMode) -> Self {
        let light = match mode {
            ThemeMode::System => win32::system_is_light(),
            ThemeMode::Light => true,
            ThemeMode::Dark => false,
        };
        Self::build(!light, rgb(win32::system_accent()))
    }

    fn build(dark: bool, system_accent: Rgba) -> Self {
        let (white, black) = (rgb(0xFFFFFF), rgb(0x000000));
        let card = if dark { rgb(0x2B2B30) } else { white };
        // 用户可能选了很浅或很深的主题色：逐步调暗/调亮，直到能在卡片上看清（对比度 4.5）
        let mut accent = system_accent;
        for _ in 0..20 {
            if contrast(accent, card) >= 4.5 {
                break;
            }
            accent = mix(accent, if dark { white } else { black }, 0.08);
        }
        // 与 Windows 一致优先用白字，看不清时才用黑字
        let on_accent = if contrast(accent, white) >= 4.5 { white } else { black };
        if dark {
            Self {
                dark,
                accent,
                on_accent,
                bg: mix(rgb(0x1C1C20), accent, 0.03),
                card,
                stage: mix(rgb(0x2A2A2E), accent, 0.22),
                fg: rgb(0xEDEDF0),
                fg_muted: rgb(0xA6A6AE),
                line: rgb(0x3D3D43),
                button: rgb(0x38383E),
                button_hover: rgb(0x46464D),
                off: rgb(0x5E5E66),
                knob: rgb(0xD6D6DC),
                danger: rgb(0xFF8F8F),
            }
        } else {
            Self {
                dark,
                accent,
                on_accent,
                bg: mix(rgb(0xF7F7F9), accent, 0.02),
                card,
                stage: mix(rgb(0xF0F0F3), accent, 0.20),
                fg: rgb(0x232328),
                fg_muted: rgb(0x65656E),
                line: rgb(0xE2E2E7),
                button: rgb(0xEBEBEF),
                button_hover: rgb(0xDEDEE4),
                off: rgb(0x9C9CA5),
                knob: white,
                danger: rgb(0xB3261E),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_accent_stays_readable() {
        for accent in [0xFFFFFF, 0x000000, 0xFFF100, 0x0078D4, 0xE81123, 0x7A4FB5] {
            for dark in [false, true] {
                let t = Theme::build(dark, rgb(accent));
                assert!(contrast(t.accent, t.card) >= 4.5, "{accent:06X} dark={dark}");
                assert!(contrast(t.on_accent, t.accent) >= 4.5, "{accent:06X} dark={dark}");
                assert!(contrast(t.fg_muted, t.bg) >= 4.5);
            }
        }
    }
}
