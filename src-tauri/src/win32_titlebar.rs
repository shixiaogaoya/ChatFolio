//! Windows 原生窗口标题栏与主题配色适配模块。
//!
//! 全 `src-tauri` 仅本隔离模块声明 `allow(unsafe_code)`，且仅用于调用 Win32
//! `DwmSetWindowAttribute` 写入栈上整型颜色与暗色标题栏属性。

#![allow(unsafe_code)]

use crate::config::{ThemePreference, ThemePreset};

/// 与前端 `src/index.css` 4 套主题预设（浅/深）一一对应的标题栏调色板（RGB）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitlebarPalette {
    pub caption: (u8, u8, u8),
    pub text: (u8, u8, u8),
    pub border: (u8, u8, u8),
}

/// 根据主题预设与解析后的明暗态返回原生标题栏调色板。
#[must_use]
pub const fn resolve_titlebar_palette(preset: ThemePreset, dark: bool) -> TitlebarPalette {
    match (preset, dark) {
        // Warm (Claude)
        (ThemePreset::Warm, false) => TitlebarPalette {
            caption: (0xF4, 0xF2, 0xEC),
            text: (0x1F, 0x1E, 0x1C),
            border: (0xE5, 0xE1, 0xD8),
        },
        (ThemePreset::Warm, true) => TitlebarPalette {
            caption: (0x1F, 0x1E, 0x1B),
            text: (0xF1, 0xEF, 0xEA),
            border: (0x3A, 0x37, 0x31),
        },
        // Neutral (经典中性)
        (ThemePreset::Neutral, false) => TitlebarPalette {
            caption: (0xF4, 0xF6, 0xF8),
            text: (0x18, 0x1E, 0x29),
            border: (0xDA, 0xE0, 0xE7),
        },
        (ThemePreset::Neutral, true) => TitlebarPalette {
            caption: (0x17, 0x1C, 0x24),
            text: (0xEC, 0xEF, 0xF3),
            border: (0x30, 0x38, 0x46),
        },
        // Sage (林间松绿)
        (ThemePreset::Sage, false) => TitlebarPalette {
            caption: (0xEF, 0xF3, 0xEE),
            text: (0x1C, 0x23, 0x1E),
            border: (0xDC, 0xE4, 0xDC),
        },
        (ThemePreset::Sage, true) => TitlebarPalette {
            caption: (0x1A, 0x20, 0x1C),
            text: (0xEC, 0xF2, 0xED),
            border: (0x32, 0x3C, 0x36),
        },
        // Slate (静谧晴蓝)
        (ThemePreset::Slate, false) => TitlebarPalette {
            caption: (0xEF, 0xF3, 0xFA),
            text: (0x1A, 0x20, 0x2C),
            border: (0xDC, 0xE4, 0xF0),
        },
        (ThemePreset::Slate, true) => TitlebarPalette {
            caption: (0x17, 0x1C, 0x26),
            text: (0xED, 0xF1, 0xF8),
            border: (0x2F, 0x39, 0x4A),
        },
    }
}

/// 将 RGB 转为 Win32 `COLORREF`（`0x00BBGGRR`）。
#[must_use]
pub const fn rgb_to_colorref(rgb: (u8, u8, u8)) -> u32 {
    (rgb.0 as u32) | ((rgb.1 as u32) << 8) | ((rgb.2 as u32) << 16)
}

/// 解析启动阶段 `ThemePreference` 对应的布尔暗色状态。
#[must_use]
pub fn resolve_initial_dark(window: &tauri::WebviewWindow, theme: ThemePreference) -> bool {
    match theme {
        ThemePreference::Dark => true,
        ThemePreference::Light => false,
        ThemePreference::System => window
            .theme()
            .is_ok_and(|sys| sys == tauri::Theme::Dark),
    }
}

/// 同步窗口主题、底色与 Windows 10/11 原生 DWM 标题栏配色（调度到 GUI 主线程按序执行）。
pub fn apply_window_titlebar_theme(
    window: &tauri::WebviewWindow,
    _theme: ThemePreference,
    preset: ThemePreset,
    resolved_dark: bool,
) {
    let win = window.clone();
    let fallback_win = window.clone();
    let res = window.run_on_main_thread(move || {
        apply_window_titlebar_theme_now(&win, preset, resolved_dark);
    });
    if res.is_err() {
        apply_window_titlebar_theme_now(&fallback_win, preset, resolved_dark);
    }
}

fn apply_window_titlebar_theme_now(
    window: &tauri::WebviewWindow,
    preset: ThemePreset,
    resolved_dark: bool,
) {
    let palette = resolve_titlebar_palette(preset, resolved_dark);
    let tauri_theme = if resolved_dark {
        tauri::Theme::Dark
    } else {
        tauri::Theme::Light
    };
    let _ = window.set_theme(Some(tauri_theme));
    let (r, g, b) = palette.caption;
    let _ = window.set_background_color(Some(tauri::window::Color(r, g, b, 255)));

    #[cfg(windows)]
    apply_windows_dwm_attributes(window, palette, resolved_dark);
}

#[cfg(windows)]
fn apply_windows_dwm_attributes(
    window: &tauri::WebviewWindow,
    palette: TitlebarPalette,
    resolved_dark: bool,
) {
    use core::ffi::c_void;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };

    const DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY: u32 = 19;
    const ATTR_SIZE_U32: u32 = 4;

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let raw_hwnd = hwnd.0.cast::<c_void>();
    if raw_hwnd.is_null() {
        return;
    }

    let dark_flag: i32 = i32::from(resolved_dark);
    let caption_ref = rgb_to_colorref(palette.caption);
    let text_ref = rgb_to_colorref(palette.text);
    let border_ref = rgb_to_colorref(palette.border);

    // SAFETY: `raw_hwnd` 来自当前存活的 Tauri 主窗口句柄且已非空校验；
    // 传入的 4 个属性指针均为栈上局部 4 字节标量，与 `ATTR_SIZE_U32 = 4` 严格匹配，
    // 随后通过 `SetWindowPos(..., SWP_FRAMECHANGED)` 通知非客户区重绘，全程仅在当前 GUI 线程同步执行。
    unsafe {
        let hr = DwmSetWindowAttribute(
            raw_hwnd,
            u32::try_from(DWMWA_USE_IMMERSIVE_DARK_MODE).unwrap_or(20),
            (&raw const dark_flag).cast::<c_void>(),
            ATTR_SIZE_U32,
        );
        if hr < 0 {
            let _ = DwmSetWindowAttribute(
                raw_hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY,
                (&raw const dark_flag).cast::<c_void>(),
                ATTR_SIZE_U32,
            );
        }
        let _ = DwmSetWindowAttribute(
            raw_hwnd,
            u32::try_from(DWMWA_CAPTION_COLOR).unwrap_or(35),
            (&raw const caption_ref).cast::<c_void>(),
            ATTR_SIZE_U32,
        );
        let _ = DwmSetWindowAttribute(
            raw_hwnd,
            u32::try_from(DWMWA_TEXT_COLOR).unwrap_or(36),
            (&raw const text_ref).cast::<c_void>(),
            ATTR_SIZE_U32,
        );
        let _ = DwmSetWindowAttribute(
            raw_hwnd,
            u32::try_from(DWMWA_BORDER_COLOR).unwrap_or(34),
            (&raw const border_ref).cast::<c_void>(),
            ATTR_SIZE_U32,
        );
        let _ = SetWindowPos(
            raw_hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_to_colorref_encodes_bbggrr_order() {
        assert_eq!(rgb_to_colorref((0xF4, 0xF2, 0xEC)), 0x00EC_F2F4);
        assert_eq!(rgb_to_colorref((0x1F, 0x1E, 0x1B)), 0x001B_1E1F);
        assert_eq!(rgb_to_colorref((0x12, 0x34, 0x56)), 0x0056_3412);
    }

    #[test]
    fn resolve_titlebar_palette_covers_all_presets_light_and_dark() {
        let presets = [
            ThemePreset::Warm,
            ThemePreset::Neutral,
            ThemePreset::Sage,
            ThemePreset::Slate,
        ];
        for preset in presets {
            let light = resolve_titlebar_palette(preset, false);
            let dark = resolve_titlebar_palette(preset, true);
            assert_ne!(light.caption, dark.caption);
            assert_ne!(light.text, dark.text);
            assert_ne!(light.caption, light.text);
            assert_ne!(dark.caption, dark.text);
        }
        assert_eq!(
            resolve_titlebar_palette(ThemePreset::Warm, false).caption,
            (0xF4, 0xF2, 0xEC)
        );
        assert_eq!(
            resolve_titlebar_palette(ThemePreset::Warm, true).caption,
            (0x1F, 0x1E, 0x1B)
        );
    }
}
