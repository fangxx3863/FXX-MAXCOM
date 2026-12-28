//! Windows 平台窗口增强。
//!
//! 两件事：
//! 1. 补齐标准窗口样式，修复「爆炸视图下最小化 → 休眠唤醒 → 任务栏点不回来」；
//! 2. 让自绘标题栏的窗口按钮参与系统命中测试，从而触发 Windows 11 原生
//!    的 Snap Layout（贴靠布局）悬浮面板。
//!
//! 第 2 点的关键前提是 WebView2 的「非客户区支持」：
//! WebView2 默认把整个客户区都当成普通网页，`WM_NCHITTEST` 由它自己返回
//! `HTCLIENT`，宿主窗口根本没有机会参与命中测试。只有开启
//! `IsNonClientRegionSupportEnabled` 之后，网页中标记为 `app-region: drag`
//! 的区域才会被当作非客户区交还给宿主窗口处理，我们在 `WM_NCHITTEST` 里
//! 返回 `HTMAXBUTTON`，Windows 才会弹出 Snap Layout。

use std::cell::{Cell, OnceCell};
use std::sync::atomic::{AtomicU32, Ordering};
use tauri::{AppHandle, Emitter, Listener, Manager, Runtime};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Settings4, ICoreWebView2Settings9,
};
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::GetCapture;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClientRect, GetCursorPos, GetWindowLongW, IsIconic, IsWindowVisible, KillTimer,
    SetTimer, SetWindowLongW, SetWindowPos, WindowFromPoint, GA_ROOT, GWL_STYLE, HTCLOSE,
    HTMAXBUTTON, HTMINBUTTON, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, SWP_FRAMECHANGED,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_NCACTIVATE, WM_NCDESTROY, WM_NCHITTEST,
    WM_NCLBUTTONDOWN, WM_NCMOUSEMOVE, WM_POWERBROADCAST, WM_SIZE, WM_TIMER, WS_CAPTION,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

const SUBCLASS_ID: usize = 0x4D415843; // 'MAXC'

// 与 app/src/styles.css 中 #win-controls button 的尺寸保持一致（逻辑像素）。
const CAPTION_BUTTON_WIDTH: f32 = 44.0;
const CAPTION_BUTTON_HEIGHT: f32 = 38.0;
const CAPTION_TIMER: usize = SUBCLASS_ID;
// 主窗口 WebView 的实际像素比包含系统 DPI 和应用缩放。页面尚未就绪时回退到系统 DPI。
static PIXEL_RATIO: AtomicU32 = AtomicU32::new(0);

// 只有主窗口安装此子类。回调与窗口过程都在窗口线程上，避免在 dwRefData 保存裸指针。
thread_local! {
    static CAPTION_HOVER: OnceCell<Box<dyn Fn(u32)>> = const { OnceCell::new() };
}

pub fn setup_win32_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };

    window.listen("window://caption-ratio", |event| {
        if let Ok(ratio) = serde_json::from_str::<f32>(event.payload()) {
            if ratio.is_finite() && (0.25..=10.0).contains(&ratio) {
                PIXEL_RATIO.store(ratio.to_bits(), Ordering::Relaxed);
            }
        }
    });

    let webview = window.clone();
    if let Err(err) = webview.with_webview(|platform_webview| unsafe {
        let controller = platform_webview.controller();
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };
        let Ok(settings) = core.Settings() else {
            return;
        };
        // 只在 WebView2 Runtime 支持该接口时开启，旧运行时静默降级。
        if let Ok(settings9) = settings.cast::<ICoreWebView2Settings9>() {
            let _ = settings9.SetIsNonClientRegionSupportEnabled(true);
        }

        // 关闭浏览器内置加速键（Ctrl+F 查找条、Ctrl+P 打印、Ctrl+R 刷新等）。
        // 这些功能由网页自绘接管：Ctrl+F 交给应用自己的查找栏（定位到内容区右上角、
        // 带命中分布刻度）。若不关，WebView2 会在窗口顶部另弹一条内建查找框，
        // 既与自绘栏重复，又无法用 CSS 移动（它渲染在网页 DOM 之外）。
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = settings4.SetAreBrowserAcceleratorKeysEnabled(false);
        }
    }) {
        log::warn!("开启 WebView2 非客户区支持失败：{err}");
    }

    let Ok(hwnd) = window.hwnd() else {
        return;
    };

    unsafe {
        // 补齐标准窗口样式。任务栏的「还原」、系统菜单、休眠唤醒恢复都依赖它们。
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let required =
            WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0;
        if style & required != required {
            let _ = SetWindowLongW(hwnd, GWL_STYLE, (style | required) as i32);
        }

        // Win11 圆角 + 顶部 1px DWM 边框，保留无边框窗口的阴影与圆角。
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );

        // 进入 WebView2 非客户区后 DOM 收不到鼠标事件。只在切换按钮或离开时通知界面。
        let last = Cell::new(None);
        CAPTION_HOVER.with(|slot| {
            let _ = slot.set(Box::new(move |hit| {
                let button = match hit {
                    HTMINBUTTON => Some("win-min"),
                    HTMAXBUTTON => Some("win-max"),
                    HTCLOSE => Some("win-close"),
                    _ => None,
                };
                // 页面订阅后才上报像素比。启动时指针已经停在按钮上也要补发首次提示。
                let state = button.map(|id| (id, PIXEL_RATIO.load(Ordering::Relaxed)));
                if last.replace(state) == state {
                    return;
                }
                let _ = window.emit_to("main", "window://caption-hover", button);
            }));
        });
        if SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0).as_bool() {
            // WebView2 也可能自己收到鼠标消息，父窗口未必收到 WM_NCMOUSEMOVE。
            // 子窗口持有鼠标时，向父窗口请求 TME_NONCLIENT 会立即收到“离开”。
            // 直接按实际位置校准，不依赖这一对消息；仅命中变化时发事件。
            SetTimer(Some(hwnd), CAPTION_TIMER, 80, None);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

/// 判断客户区坐标 (x, y) 落在右上角哪个窗口控制按钮上。
/// 顺序自右向左：关闭、最大化/还原、最小化。
unsafe fn caption_button_at(hwnd: HWND, x: i32, y: i32) -> Option<CaptionButton> {
    let mut rect = RECT::default();
    if GetClientRect(hwnd, &mut rect).is_err() {
        return None;
    }

    let mut scale = f32::from_bits(PIXEL_RATIO.load(Ordering::Relaxed));
    if scale == 0.0 {
        let dpi = GetDpiForWindow(hwnd);
        scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    }
    hit_button(rect.right - rect.left, x, y, scale)
}

fn hit_button(client_width: i32, x: i32, y: i32, scale: f32) -> Option<CaptionButton> {
    if x < 0 || x >= client_width || y < 0 || y >= (CAPTION_BUTTON_HEIGHT * scale).round() as i32 {
        return None;
    }
    // 边界按离右侧的累计宽度取整，以免分数 DPI 时逐个取整产生偏差。
    let from_right = client_width - x;
    let width = CAPTION_BUTTON_WIDTH * scale;
    if from_right <= width.round() as i32 {
        Some(CaptionButton::Close)
    } else if from_right <= (2.0 * width).round() as i32 {
        Some(CaptionButton::Maximize)
    } else if from_right <= (3.0 * width).round() as i32 {
        Some(CaptionButton::Minimize)
    } else {
        None
    }
}

impl CaptionButton {
    fn hit_code(self) -> u32 {
        match self {
            Self::Minimize => HTMINBUTTON,
            Self::Maximize => HTMAXBUTTON,
            Self::Close => HTCLOSE,
        }
    }
}

/// 先判断几何位置，再排除被其他窗口遮挡的区域。WindowFromPoint 会触发命中测试，
/// 只在定时器回调中调用，不能从 WM_NCHITTEST 里递归调用。
unsafe fn hovered_button(hwnd: HWND) -> Option<CaptionButton> {
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || !GetCapture().is_invalid() {
        return None;
    }
    let mut screen = POINT::default();
    GetCursorPos(&mut screen).ok()?;
    let mut point = screen;
    if !ScreenToClient(hwnd, &mut point).as_bool() {
        return None;
    }
    let button = caption_button_at(hwnd, point.x, point.y)?;
    (GetAncestor(WindowFromPoint(screen), GA_ROOT) == hwnd).then_some(button)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    _dwrefdata: usize,
) -> LRESULT {
    // 仅旁听，仍交给系统处理按钮点击及 Windows 11 贴靠布局。
    let hit = match msg {
        WM_TIMER if wparam.0 == CAPTION_TIMER => {
            Some(hovered_button(hwnd).map_or(0, CaptionButton::hit_code))
        }
        WM_NCDESTROY => {
            let _ = KillTimer(Some(hwnd), CAPTION_TIMER);
            None
        }
        WM_NCMOUSEMOVE => Some(wparam.0 as u32),
        WM_NCLBUTTONDOWN | WM_SIZE => Some(0),
        WM_NCACTIVATE if wparam.0 == 0 => Some(0),
        _ => None,
    };
    if let Some(hit) = hit {
        CAPTION_HOVER.with(|slot| {
            if let Some(update) = slot.get() {
                update(hit);
            }
        });
    }
    match msg {
        // 自绘标题栏：把窗口按钮区域报成标准非客户区命中代码。
        // 返回 HTMAXBUTTON 后，Windows 11 会在鼠标悬停时弹出 Snap Layout，
        // 而最小化 / 最大化 / 关闭的点击行为交给 DefWindowProc 按系统语义处理。
        WM_NCHITTEST => {
            let mut point = POINT {
                x: (lparam.0 as i16) as i32,
                y: ((lparam.0 >> 16) as i16) as i32,
            };
            if ScreenToClient(hwnd, &mut point).as_bool() {
                if let Some(button) = caption_button_at(hwnd, point.x, point.y) {
                    return LRESULT(button.hit_code() as isize);
                }
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }

        // 休眠 / 挂起唤醒后重新应用框架变更，保证窗口仍能被任务栏正常唤起。
        WM_POWERBROADCAST
            if matches!(
                wparam.0 as u32,
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
            ) =>
        {
            if !IsIconic(hwnd).as_bool() {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }

        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::{hit_button, CaptionButton::*};

    #[test]
    fn buttons_follow_display_and_webview_scale() {
        for scale in [0.8_f32, 1.0, 1.25, 1.5, 1.875, 2.0] {
            let edge = |i: i32| (44.0 * scale * i as f32).round() as i32;
            let at = |dx| hit_button(1600, 1600 - dx, 10, scale);
            assert_eq!(at(0), None);
            assert_eq!(at(1), Some(Close));
            assert_eq!(at(edge(1)), Some(Close));
            assert_eq!(at(edge(1) + 1), Some(Maximize));
            assert_eq!(at(edge(2)), Some(Maximize));
            assert_eq!(at(edge(2) + 1), Some(Minimize));
            assert_eq!(at(edge(3)), Some(Minimize));
            assert_eq!(at(edge(3) + 1), None);
            assert_eq!(hit_button(1600, 1590, -1, scale), None);
            assert_eq!(
                hit_button(1600, 1590, (38.0 * scale).round() as i32, scale),
                None
            );
        }
    }
}
