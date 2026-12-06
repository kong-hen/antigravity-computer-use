//! Windows 原生桌面控制桥接实现（基于 UI Automation + Win32 SendInput + PrintWindow + Clipboard API）

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufWriter, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use windows::core::{BOOL, BSTR, HSTRING, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HGLOBAL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC,
    DeleteObject, GetDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationRangeValuePattern, IUIAutomationScrollItemPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTextPattern, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, IUIAutomationWindowPattern,
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, UIA_ButtonControlTypeId,
    UIA_CalendarControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_CustomControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
    UIA_GroupControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
    UIA_InvokePatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
    UIA_PaneControlTypeId, UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_RangeValuePatternId, UIA_ScrollBarControlTypeId, UIA_ScrollItemPatternId,
    UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_SpinnerControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_StatusBarControlTypeId, UIA_TabControlTypeId,
    UIA_TabItemControlTypeId, UIA_TableControlTypeId, UIA_TextControlTypeId,
    UIA_TextPatternId, UIA_TitleBarControlTypeId, UIA_TogglePatternId,
    UIA_ToolBarControlTypeId, UIA_ToolTipControlTypeId, UIA_TreeControlTypeId,
    UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId, UIA_WindowPatternId,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetForegroundWindow,
    GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    SendMessageW, SetForegroundWindow, ShowWindow, ASFW_ANY, GW_OWNER, GWL_EXSTYLE,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE,
    SW_SHOWNORMAL, WS_EX_TOOLWINDOW,
};

use crate::keys::{parse_key_chord, VK_CONTROL, VK_RETURN};
use crate::protocol::{
    format_cf_html, normalize_virtual_screen_point, Bounds, RpcRequest, RpcResponse,
};
use crate::text_match::{find_utf16_selection_range, SelectionMode};

const CF_UNICODETEXT_ID: u32 = 13;
const EM_SETSEL_MSG: u32 = 0x00B1;
const PW_RENDERFULLCONTENT_FLAG: u32 = 2;

/// 错误结构（带明确错误码，供 Node 运行时透传）
#[derive(Debug)]
struct BridgeErr {
    code: String,
    message: String,
}

impl BridgeErr {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// 缓存的 UIA 元素条目
struct CachedElement {
    element: IUIAutomationElement,
    bounds: Option<Bounds>,
    hwnd: isize,
}

/// 窗口元信息
#[derive(Debug, Clone)]
struct WindowRecord {
    hwnd: isize,
    pid: u32,
    exe_name: String,
    exe_path: String,
    display_name: String,
    title: String,
    bounds: Bounds,
}

/// 截图坐标原点缓存（支持 screenshotId 相对坐标点击/拖拽/滚动）
#[derive(Debug, Clone)]
struct ScreenshotOrigin {
    origin_x: f64,
    origin_y: f64,
}

/// 主桥接状态
struct BridgeState {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    is_elevated: bool,
    windows_version: String,
    /// key: 规范化缓存键（如 "hwnd:12345" 或小写进程名）-> element_index -> CachedElement
    ax_cache: HashMap<String, HashMap<i64, CachedElement>>,
    /// 记录应用别称（窗口标题/路径等）到规范化缓存键的映射
    key_aliases: HashMap<String, String>,
    /// 记录截图 ID -> 屏幕左上角原点偏移
    screenshot_origins: HashMap<String, ScreenshotOrigin>,
    shot_seq: u64,
}

/// 安全获取当前进程是否处于管理员提权状态
fn query_current_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 检查目标进程是否处于管理员提权状态（用于诊断 UIPI 隔离限制）
fn query_pid_elevated(pid: u32) -> Option<bool> {
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = HANDLE::default();
        if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token).is_err() {
            let _ = CloseHandle(proc_handle);
            // 无法打开高权限进程 token，极可能已被 UIPI/PPL 拒绝访问
            return Some(true);
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        let _ = CloseHandle(proc_handle);
        if ok {
            Some(elevation.TokenIsElevated != 0)
        } else {
            None
        }
    }
}

/// 查询当前 Windows 版本字符串
fn query_windows_version() -> String {
    unsafe {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        if GetVersionExW(&mut info).is_ok() {
            format!(
                "Windows {}.{}.{}",
                info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
            )
        } else {
            "Windows".to_string()
        }
    }
}

/// 根据 PID 读取进程完整路径与可执行文件名
fn query_process_image(pid: u32) -> (String, String) {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (String::new(), String::new());
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        if res.is_err() || len == 0 {
            return (String::new(), String::new());
        }
        let full = OsString::from_wide(&buf[..len as usize])
            .to_string_lossy()
            .into_owned();
        let exe_name = Path::new(&full)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        (full, exe_name)
    }
}

fn strip_exe_suffix(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.to_ascii_lowercase().ends_with(".exe") && trimmed.len() > 4 {
        trimmed[..trimmed.len() - 4].to_string()
    } else {
        trimmed.to_string()
    }
}

fn friendly_display_name(exe_name: &str, title: &str) -> String {
    if !exe_name.is_empty() {
        strip_exe_suffix(exe_name)
    } else if !title.is_empty() {
        title.to_string()
    } else {
        "Unknown".to_string()
    }
}

/// 判断窗口是否处于 DWM Cloaked（如隐藏在虚拟桌面或挂起的 UWP 窗口）
fn is_window_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        let res = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        res.is_ok() && cloaked != 0
    }
}

/// 枚举当前桌面所有可见顶层交互窗口（按 Z-order 从顶到底排列）
fn enumerate_visible_windows() -> Vec<WindowRecord> {
    struct EnumCtx {
        list: Vec<WindowRecord>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        if is_window_cloaked(hwnd) {
            return BOOL(1);
        }

        // 跳过纯工具浮窗（除非存在可见标题且无所有者）
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.0.is_null() {
                return BOOL(1);
            }
        }

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let width = (rect.right - rect.left) as f64;
        let height = (rect.bottom - rect.top) as f64;
        if width < 2.0 || height < 2.0 {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        let title = if title_len > 0 {
            let mut buf = vec![0u16; (title_len + 2) as usize];
            let read = GetWindowTextW(hwnd, &mut buf);
            OsString::from_wide(&buf[..read as usize])
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let (exe_path, exe_name) = query_process_image(pid);
        let display_name = friendly_display_name(&exe_name, &title);

        ctx.list.push(WindowRecord {
            hwnd: hwnd.0 as isize,
            pid,
            exe_name,
            exe_path,
            display_name,
            title,
            bounds: Bounds {
                x: rect.left as f64,
                y: rect.top as f64,
                width,
                height,
            },
        });
        BOOL(1)
    }

    let mut ctx = EnumCtx { list: Vec::new() };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM((&mut ctx as *mut EnumCtx).cast::<()>() as isize),
        );
    }
    ctx.list
}

/// 通过可执行名称或路径启动 Windows 应用（ShellExecuteW）
fn launch_windows_app(target: &str) -> Result<(), BridgeErr> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(BridgeErr::new("INVALID_PARAMS", "应用名称不能为空"));
    }
    let op = HSTRING::from("open");
    let file = HSTRING::from(trimmed);
    unsafe {
        let hinst = ShellExecuteW(None, &op, &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        if (hinst.0 as isize) <= 32 {
            return Err(BridgeErr::new(
                "APP_LAUNCH_FAILED",
                format!("无法启动应用 \"{trimmed}\"（ShellExecuteW 返回码 {}）", hinst.0 as isize),
            ));
        }
    }
    Ok(())
}

/// 将指定 HWND 激活并置顶到前台
fn focus_window(hwnd_val: isize) -> Result<(), BridgeErr> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(BridgeErr::new(
                "WINDOW_NOT_FOUND",
                format!("窗口句柄 {hwnd_val} 已失效或已关闭"),
            ));
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            thread::sleep(Duration::from_millis(80));
        }

        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let fg = GetForegroundWindow();
        let current_tid = windows::Win32::System::Threading::GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(hwnd, None);

        if fg_tid != 0 && fg_tid != current_tid {
            let _ = AttachThreadInput(current_tid, fg_tid, true);
        }
        if target_tid != 0 && target_tid != current_tid {
            let _ = AttachThreadInput(current_tid, target_tid, true);
        }

        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        if fg_tid != 0 && fg_tid != current_tid {
            let _ = AttachThreadInput(current_tid, fg_tid, false);
        }
        if target_tid != 0 && target_tid != current_tid {
            let _ = AttachThreadInput(current_tid, target_tid, false);
        }
    }
    thread::sleep(Duration::from_millis(60));
    Ok(())
}

/// 判断 UIPI（权限隔离）：若当前进程非管理员而目标窗口为管理员提权进程，返回明确报错
fn check_uipi_access(is_self_elevated: bool, pid: u32) -> Result<(), BridgeErr> {
    if is_self_elevated {
        return Ok(());
    }
    if let Some(true) = query_pid_elevated(pid) {
        return Err(BridgeErr::new(
            "UIPI_ELEVATION_REQUIRED",
            format!(
                "目标进程 (PID={pid}) 以管理员权限运行，受 Windows UIPI 安全隔离限制，当前普通权限桥接进程无法向其注入模拟键鼠或修改控件。如需操控此窗口，请以管理员身份运行宿主应用，或改用普通权限启动目标应用。"
            ),
        ));
    }
    Ok(())
}

fn control_type_name(ct: i32) -> &'static str {
    if ct == UIA_ButtonControlTypeId.0 {
        "Button"
    } else if ct == UIA_CalendarControlTypeId.0 {
        "Calendar"
    } else if ct == UIA_CheckBoxControlTypeId.0 {
        "CheckBox"
    } else if ct == UIA_ComboBoxControlTypeId.0 {
        "ComboBox"
    } else if ct == UIA_EditControlTypeId.0 {
        "Edit"
    } else if ct == UIA_HyperlinkControlTypeId.0 {
        "Hyperlink"
    } else if ct == UIA_ImageControlTypeId.0 {
        "Image"
    } else if ct == UIA_ListItemControlTypeId.0 {
        "ListItem"
    } else if ct == UIA_ListControlTypeId.0 {
        "List"
    } else if ct == UIA_MenuControlTypeId.0 {
        "Menu"
    } else if ct == UIA_MenuBarControlTypeId.0 {
        "MenuBar"
    } else if ct == UIA_MenuItemControlTypeId.0 {
        "MenuItem"
    } else if ct == UIA_ProgressBarControlTypeId.0 {
        "ProgressBar"
    } else if ct == UIA_RadioButtonControlTypeId.0 {
        "RadioButton"
    } else if ct == UIA_ScrollBarControlTypeId.0 {
        "ScrollBar"
    } else if ct == UIA_SliderControlTypeId.0 {
        "Slider"
    } else if ct == UIA_SpinnerControlTypeId.0 {
        "Spinner"
    } else if ct == UIA_StatusBarControlTypeId.0 {
        "StatusBar"
    } else if ct == UIA_TabControlTypeId.0 {
        "Tab"
    } else if ct == UIA_TabItemControlTypeId.0 {
        "TabItem"
    } else if ct == UIA_TextControlTypeId.0 {
        "Text"
    } else if ct == UIA_ToolBarControlTypeId.0 {
        "ToolBar"
    } else if ct == UIA_ToolTipControlTypeId.0 {
        "ToolTip"
    } else if ct == UIA_TreeControlTypeId.0 {
        "Tree"
    } else if ct == UIA_TreeItemControlTypeId.0 {
        "TreeItem"
    } else if ct == UIA_CustomControlTypeId.0 {
        "Custom"
    } else if ct == UIA_GroupControlTypeId.0 {
        "Group"
    } else if ct == UIA_DocumentControlTypeId.0 {
        "Document"
    } else if ct == UIA_SplitButtonControlTypeId.0 {
        "SplitButton"
    } else if ct == UIA_WindowControlTypeId.0 {
        "Window"
    } else if ct == UIA_PaneControlTypeId.0 {
        "Pane"
    } else if ct == UIA_TableControlTypeId.0 {
        "Table"
    } else if ct == UIA_DataGridControlTypeId.0 {
        "DataGrid"
    } else if ct == UIA_DataItemControlTypeId.0 {
        "DataItem"
    } else if ct == UIA_TitleBarControlTypeId.0 {
        "TitleBar"
    } else {
        "Control"
    }
}

fn is_interactive_control_type(ct: i32) -> bool {
    ct == UIA_ButtonControlTypeId.0
        || ct == UIA_CheckBoxControlTypeId.0
        || ct == UIA_ComboBoxControlTypeId.0
        || ct == UIA_EditControlTypeId.0
        || ct == UIA_HyperlinkControlTypeId.0
        || ct == UIA_ListItemControlTypeId.0
        || ct == UIA_MenuItemControlTypeId.0
        || ct == UIA_RadioButtonControlTypeId.0
        || ct == UIA_SliderControlTypeId.0
        || ct == UIA_SpinnerControlTypeId.0
        || ct == UIA_SplitButtonControlTypeId.0
        || ct == UIA_TabItemControlTypeId.0
        || ct == UIA_TreeItemControlTypeId.0
        || ct == UIA_DocumentControlTypeId.0
        || ct == UIA_DataItemControlTypeId.0
        || ct == UIA_MenuBarControlTypeId.0
        || ct == UIA_ToolBarControlTypeId.0
}

fn sanitize_inline_text(raw: &str, max_len: usize) -> String {
    let cleaned = raw
        .replace('\r', " ")
        .replace('\n', " ")
        .replace('"', "\\\"");
    let mut chars = cleaned.chars();
    let head: String = chars.by_ref().take(max_len).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

/// 探测 UIA 控件支持的交互动作列表（只报告真实存在的 Pattern，绝不盲猜）
unsafe fn probe_element_actions(el: &IUIAutomationElement) -> Vec<&'static str> {
    let mut actions = Vec::new();
    if el.GetCurrentPattern(UIA_InvokePatternId).is_ok() {
        actions.push("Invoke");
    }
    if el.GetCurrentPattern(UIA_TogglePatternId).is_ok() {
        actions.push("Toggle");
    }
    if el.GetCurrentPattern(UIA_ExpandCollapsePatternId).is_ok() {
        actions.push("Expand");
        actions.push("Collapse");
    }
    if el.GetCurrentPattern(UIA_SelectionItemPatternId).is_ok() {
        actions.push("Select");
    }
    if el.GetCurrentPattern(UIA_RangeValuePatternId).is_ok() {
        actions.push("Increment");
        actions.push("Decrement");
    }
    if el.GetCurrentPattern(UIA_ScrollItemPatternId).is_ok() {
        actions.push("ScrollIntoView");
    }
    if el.GetCurrentPattern(UIA_WindowPatternId).is_ok() {
        actions.push("Maximize");
        actions.push("Minimize");
        actions.push("Restore");
        actions.push("Close");
    }
    actions
}

fn rect_to_bounds(r: &RECT) -> Option<Bounds> {
    let w = (r.right - r.left) as f64;
    let h = (r.bottom - r.top) as f64;
    if w <= 0.0 && h <= 0.0 {
        None
    } else {
        Some(Bounds {
            x: r.left as f64,
            y: r.top as f64,
            width: w,
            height: h,
        })
    }
}

/// 发送一组 Win32 INPUT 事件
fn send_inputs(inputs: &[INPUT]) -> Result<(), BridgeErr> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(BridgeErr::new(
            "INPUT_FAILED",
            format!(
                "Win32 SendInput 仅成功发送 {sent}/{} 个输入事件（可能受 UIPI 或桌面锁屏限制）",
                inputs.len()
            ),
        ));
    }
    Ok(())
}

fn make_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn virtual_desktop_rect() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (vx, vy, vw, vh)
    }
}

fn send_mouse_move_abs(x: f64, y: f64) -> Result<(), BridgeErr> {
    let (vx, vy, vw, vh) = virtual_desktop_rect();
    let (nx, ny) = normalize_virtual_screen_point(x, y, vx, vy, vw, vh);
    let flags = (MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK).0;
    send_inputs(&[make_mouse_input(nx, ny, 0, flags)])
}

/// 读取剪贴板备份项（覆盖全格式原始字节）
struct ClipboardBackup {
    entries: Vec<(u32, Vec<u8>)>,
}

/// 带短暂重试打开剪贴板，防止其他程序瞬时占锁失败
unsafe fn open_clipboard_with_retry() -> Result<(), BridgeErr> {
    for _ in 0..10 {
        if OpenClipboard(None).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(15));
    }
    Err(BridgeErr::new(
        "CLIPBOARD_BUSY",
        "无法打开 Windows 剪贴板（被其他进程持续占用）",
    ))
}

unsafe fn backup_clipboard() -> Result<ClipboardBackup, BridgeErr> {
    open_clipboard_with_retry()?;
    let mut entries = Vec::new();
    let mut fmt = EnumClipboardFormats(0);
    while fmt != 0 {
        if let Ok(handle) = GetClipboardData(fmt) {
            let hglobal = HGLOBAL(handle.0);
            let size = GlobalSize(hglobal);
            if size > 0 {
                let ptr = GlobalLock(hglobal);
                if !ptr.is_null() {
                    let slice = std::slice::from_raw_parts(ptr as *const u8, size);
                    entries.push((fmt, slice.to_vec()));
                    let _ = GlobalUnlock(hglobal);
                }
            }
        }
        fmt = EnumClipboardFormats(fmt);
    }
    let _ = CloseClipboard();
    Ok(ClipboardBackup { entries })
}

unsafe fn alloc_and_set_clipboard(format_id: u32, data: &[u8]) -> Result<(), BridgeErr> {
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, data.len())
        .map_err(|e| BridgeErr::new("CLIPBOARD_ERROR", format!("GlobalAlloc 失败: {e}")))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return Err(BridgeErr::new("CLIPBOARD_ERROR", "GlobalLock 返回空指针"));
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
    let _ = GlobalUnlock(hglobal);

    SetClipboardData(format_id, Some(HANDLE(hglobal.0)))
        .map_err(|e| BridgeErr::new("CLIPBOARD_ERROR", format!("SetClipboardData 失败: {e}")))?;
    Ok(())
}

unsafe fn restore_clipboard(backup: &ClipboardBackup) {
    if open_clipboard_with_retry().is_err() {
        return;
    }
    let _ = EmptyClipboard();
    for (fmt, bytes) in &backup.entries {
        let _ = alloc_and_set_clipboard(*fmt, bytes);
    }
    let _ = CloseClipboard();
}

/// 将 HBITMAP 中的 BGRA 像素编码为标准 PNG 文件
fn save_dib_bgra_to_png(
    rgba_or_bgra: &[u8],
    width: u32,
    height: u32,
    filepath: &Path,
) -> Result<(), BridgeErr> {
    let mut rgba = Vec::with_capacity(rgba_or_bgra.len());
    for px in rgba_or_bgra.chunks_exact(4) {
        // Windows 32bpp DIB 为 BGRA（且常见窗体 Alpha 为 0），强制置不透明 Alpha=255
        rgba.push(px[2]); // R
        rgba.push(px[1]); // G
        rgba.push(px[0]); // B
        rgba.push(255);   // A
    }

    let file = File::create(filepath).map_err(|e| {
        BridgeErr::new("SCREENSHOT_FAILED", format!("创建截图文件失败: {e}"))
    })?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header().map_err(|e| {
        BridgeErr::new("SCREENSHOT_FAILED", format!("写入 PNG 头部失败: {e}"))
    })?;
    png_writer.write_image_data(&rgba).map_err(|e| {
        BridgeErr::new("SCREENSHOT_FAILED", format!("写入 PNG 像素失败: {e}"))
    })?;
    Ok(())
}

/// 将普通本地路径转换为 file:// URL
fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    }
}

/// 抓取指定窗口图像（PrintWindow PW_RENDERFULLCONTENT 优先，失败回退 BitBlt）
fn capture_window_png(
    hwnd_val: isize,
    screenshot_dir: &Path,
    shot_id: &str,
) -> Result<Value, BridgeErr> {
    fs::create_dir_all(screenshot_dir).map_err(|e| {
        BridgeErr::new("SCREENSHOT_FAILED", format!("创建截图目录失败: {e}"))
    })?;

    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(BridgeErr::new("WINDOW_NOT_FOUND", "目标窗口已关闭"));
        }
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect)
            .map_err(|e| BridgeErr::new("SCREENSHOT_FAILED", format!("GetWindowRect 失败: {e}")))?;

        let width = (rect.right - rect.left).max(1);
        let height = (rect.bottom - rect.top).max(1);

        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "GetDC(NULL) 失败"));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "CreateCompatibleDC 失败"));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // 负高度表示自顶向下的 DIB，无需垂直翻转
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = null_mut();
        let hbitmap: HBITMAP = CreateDIBSection(
            Some(mem_dc),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
        .map_err(|e| {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            BridgeErr::new("SCREENSHOT_FAILED", format!("CreateDIBSection 失败: {e}"))
        })?;

        let old_obj = SelectObject(mem_dc, hbitmap.into());

        // 优先使用 PrintWindow + PW_RENDERFULLCONTENT(2) 以支持被遮挡或 DWM 合成窗口
        let mut ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT_FLAG)).as_bool();
        if !ok {
            ok = BitBlt(
                mem_dc,
                0,
                0,
                width,
                height,
                Some(screen_dc),
                rect.left,
                rect.top,
                SRCCOPY,
            )
            .is_ok();
        }

        let buf_len = (width as usize) * (height as usize) * 4;
        let pixel_bytes = if ok && !bits_ptr.is_null() {
            std::slice::from_raw_parts(bits_ptr as *const u8, buf_len).to_vec()
        } else {
            Vec::new()
        };

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(hbitmap.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        if pixel_bytes.is_empty() {
            return Err(BridgeErr::new(
                "SCREENSHOT_FAILED",
                "PrintWindow 与 BitBlt 均未能捕获窗口像素",
            ));
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let filename = format!("cua-win-{hwnd_val}-{ts}-{shot_id}.png");
        let filepath = screenshot_dir.join(filename);
        save_dib_bgra_to_png(&pixel_bytes, width as u32, height as u32, &filepath)?;

        Ok(json!({
            "id": shot_id,
            "path": filepath.to_string_lossy(),
            "url": path_to_file_url(&filepath),
            "width": width,
            "height": height,
            "originX": rect.left,
            "originY": rect.top
        }))
    }
}

/// 抓取整个虚拟桌面截图
fn capture_virtual_desktop_png(screenshot_dir: &Path, shot_id: &str) -> Result<Value, BridgeErr> {
    fs::create_dir_all(screenshot_dir).map_err(|e| {
        BridgeErr::new("SCREENSHOT_FAILED", format!("创建截图目录失败: {e}"))
    })?;
    let (vx, vy, vw, vh) = virtual_desktop_rect();

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "GetDC(NULL) 失败"));
        }
        let mem_dc: HDC = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "CreateCompatibleDC 失败"));
        }
        let hbitmap = CreateCompatibleBitmap(screen_dc, vw, vh);
        if hbitmap.is_invalid() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "CreateCompatibleBitmap 失败"));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vw,
                biHeight: -vh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = null_mut();
        let dib = CreateDIBSection(
            Some(mem_dc),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
        .map_err(|e| {
            let _ = DeleteObject(hbitmap.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            BridgeErr::new("SCREENSHOT_FAILED", format!("CreateDIBSection 失败: {e}"))
        })?;
        let _ = DeleteObject(hbitmap.into());

        let old_obj = SelectObject(mem_dc, dib.into());
        let bit_ok = BitBlt(mem_dc, 0, 0, vw, vh, Some(screen_dc), vx, vy, SRCCOPY).is_ok();
        let buf_len = (vw as usize) * (vh as usize) * 4;
        let pixels = if bit_ok && !bits_ptr.is_null() {
            std::slice::from_raw_parts(bits_ptr as *const u8, buf_len).to_vec()
        } else {
            Vec::new()
        };

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        if pixels.is_empty() {
            return Err(BridgeErr::new("SCREENSHOT_FAILED", "全屏 BitBlt 捕获失败"));
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let filepath = screenshot_dir.join(format!("desktop-{ts}-{shot_id}.png"));
        save_dib_bgra_to_png(&pixels, vw as u32, vh as u32, &filepath)?;

        Ok(json!({
            "id": shot_id,
            "path": filepath.to_string_lossy(),
            "url": path_to_file_url(&filepath),
            "width": vw,
            "height": vh,
            "originX": vx,
            "originY": vy
        }))
    }
}

impl BridgeState {
    fn new() -> Result<Self, String> {
        unsafe {
            // 尽早开启 Per-Monitor V2 DPI 感知，确保坐标与截图保持物理像素一致
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() {
                return Err(format!("CoInitializeEx 失败: {hr:?}"));
            }
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建 CUIAutomation 失败: {e}"))?;
            let walker = automation
                .ControlViewWalker()
                .map_err(|e| format!("获取 ControlViewWalker 失败: {e}"))?;

            Ok(Self {
                automation,
                walker,
                is_elevated: query_current_process_elevated(),
                windows_version: query_windows_version(),
                ax_cache: HashMap::new(),
                key_aliases: HashMap::new(),
                screenshot_origins: HashMap::new(),
                shot_seq: 1,
            })
        }
    }

    fn next_shot_id(&mut self) -> String {
        let id = format!("shot-{}", self.shot_seq);
        self.shot_seq += 1;
        id
    }

    fn default_screenshot_dir() -> PathBuf {
        std::env::temp_dir().join("computer-use-screenshots")
    }

    fn parse_hwnd_value(val: &Value) -> Option<isize> {
        if let Some(n) = val.as_i64() {
            return Some(n as isize);
        }
        if let Some(s) = val.as_str() {
            if let Ok(n) = s.trim().parse::<isize>() {
                return Some(n);
            }
        }
        None
    }

    fn resolve_target_window(
        &self,
        params: &Value,
        launch_if_needed: bool,
    ) -> Result<WindowRecord, BridgeErr> {
        if let Some(win_id) = params
            .get("window_id")
            .or_else(|| params.get("windowId"))
            .and_then(Self::parse_hwnd_value)
        {
            let windows = enumerate_visible_windows();
            if let Some(found) = windows.into_iter().find(|w| w.hwnd == win_id) {
                return Ok(found);
            }
            return Err(BridgeErr::new(
                "WINDOW_NOT_FOUND",
                format!("未找到正在运行的窗口 windowId={win_id}"),
            ));
        }

        let app_query = params
            .get("app")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "缺少必填参数 app 或 window_id"))?;

        let find_matching = |windows: &[WindowRecord]| -> Option<WindowRecord> {
            let q_lower = app_query.to_ascii_lowercase();
            let q_no_exe = strip_exe_suffix(&q_lower);
            // 1. 精确匹配 exe 名（含或不含 .exe）、路径或展示名
            if let Some(w) = windows.iter().find(|w| {
                w.exe_name.to_ascii_lowercase() == q_lower
                    || strip_exe_suffix(&w.exe_name).to_ascii_lowercase() == q_no_exe
                    || w.exe_path.to_ascii_lowercase() == q_lower
                    || w.display_name.to_ascii_lowercase() == q_lower
            }) {
                return Some(w.clone());
            }
            // 2. 匹配窗口标题包含子串
            windows
                .iter()
                .find(|w| w.title.to_ascii_lowercase().contains(&q_lower))
                .cloned()
        };

        let initial_windows = enumerate_visible_windows();
        if let Some(found) = find_matching(&initial_windows) {
            return Ok(found);
        }

        if !launch_if_needed {
            return Err(BridgeErr::new(
                "APP_NOT_FOUND",
                format!("未找到正在运行的应用窗口: {app_query}"),
            ));
        }

        launch_windows_app(&app_query)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(120));
            let wins = enumerate_visible_windows();
            if let Some(found) = find_matching(&wins) {
                return Ok(found);
            }
        }

        Err(BridgeErr::new(
            "APP_LAUNCH_FAILED",
            format!("应用 \"{app_query}\" 启动后 3 秒内未检测到可见窗口"),
        ))
    }

    fn resolve_cache_key(&self, params: &Value) -> String {
        if let Some(win_id) = params
            .get("window_id")
            .or_else(|| params.get("windowId"))
            .and_then(Self::parse_hwnd_value)
        {
            let k = format!("hwnd:{win_id}");
            if self.ax_cache.contains_key(&k) {
                return k;
            }
        }
        if let Some(app) = params.get("app").and_then(|v| v.as_str()) {
            let lower = app.trim().to_ascii_lowercase();
            if let Some(mapped) = self.key_aliases.get(&lower) {
                return mapped.clone();
            }
            let no_exe = strip_exe_suffix(&lower);
            if let Some(mapped) = self.key_aliases.get(&no_exe) {
                return mapped.clone();
            }
            return lower;
        }
        String::new()
    }

    fn get_cached_element(
        &self,
        params: &Value,
        element_index: i64,
    ) -> Result<&CachedElement, BridgeErr> {
        let key = self.resolve_cache_key(params);
        let map = self.ax_cache.get(&key).ok_or_else(|| {
            BridgeErr::new(
                "ELEMENT_NOT_FOUND",
                "未找到目标窗口或应用的 UIA 元素缓存，请先调用 get_app_state",
            )
        })?;
        map.get(&element_index).ok_or_else(|| {
            BridgeErr::new(
                "ELEMENT_NOT_FOUND",
                format!("不存在索引 [{element_index}] 的元素，请重新调用 getAXState() 刷新"),
            )
        })
    }

    fn resolve_click_coordinates(&self, params: &Value) -> Option<(f64, f64)> {
        let rx = params.get("x").and_then(|v| v.as_f64())?;
        let ry = params.get("y").and_then(|v| v.as_f64())?;
        if let Some(shot_id) = params
            .get("screenshot_id")
            .or_else(|| params.get("screenshotId"))
            .and_then(|v| v.as_str())
        {
            if let Some(origin) = self.screenshot_origins.get(shot_id) {
                return Some((origin.origin_x + rx, origin.origin_y + ry));
            }
        }
        Some((rx, ry))
    }

    fn dispatch(&mut self, method: &str, params: &Value) -> Result<Value, BridgeErr> {
        match method {
            "ping" => Ok(json!({
                "pong": true,
                "pid": std::process::id(),
                "platform": "windows",
                "windowsVersion": self.windows_version,
                "dpiAwareness": "PerMonitorV2",
                "isElevated": self.is_elevated
            })),
            "check_permissions" => Ok(json!({
                "accessibility": true,
                "screenRecording": true,
                "platform": "windows",
                "dpiAwareness": "PerMonitorV2",
                "isElevated": self.is_elevated,
                "uipiNote": if self.is_elevated {
                    "当前桥接进程已处于管理员提权模式，可操控普通及提权窗口。"
                } else {
                    "当前桥接进程以标准用户权限运行；无法向以管理员身份运行的提权窗口注入键鼠事件（UIPI 限制）。"
                }
            })),
            "list_apps" => Ok(self.handle_list_apps()),
            "list_windows" => Ok(self.handle_list_windows()),
            "get_app_state" => self.handle_get_app_state(params),
            "capture_desktop" => self.handle_capture_desktop(params),
            "click" => self.handle_click(params),
            "drag" => self.handle_drag(params),
            "scroll" => self.handle_scroll(params),
            "set_value" => self.handle_set_value(params),
            "type_text" => self.handle_type_text(params),
            "paste" => self.handle_paste(params),
            "press_key" => self.handle_press_key(params),
            "select_text" => self.handle_select_text(params),
            "perform_secondary_action" => self.handle_perform_secondary_action(params),
            "reset" => {
                self.ax_cache.clear();
                self.key_aliases.clear();
                self.screenshot_origins.clear();
                Ok(json!({ "reset": true }))
            }
            _ => Err(BridgeErr::new(
                "METHOD_NOT_FOUND",
                format!("未知方法: {method}"),
            )),
        }
    }

    fn handle_list_windows(&self) -> Value {
        let windows = enumerate_visible_windows();
        let arr: Vec<Value> = windows
            .into_iter()
            .map(|w| {
                json!({
                    "id": w.hwnd,
                    "app": if w.exe_name.is_empty() { w.display_name.clone() } else { w.exe_name.clone() },
                    "displayName": w.display_name,
                    "pid": w.pid,
                    "title": w.title,
                    "bounds": w.bounds
                })
            })
            .collect();
        Value::Array(arr)
    }

    fn handle_list_apps(&self) -> Value {
        let windows = enumerate_visible_windows();
        let mut grouped: BTreeMap<(u32, String), (String, String, String, Vec<Value>)> =
            BTreeMap::new();

        for w in windows {
            let app_id = if w.exe_name.is_empty() {
                w.display_name.clone()
            } else {
                w.exe_name.clone()
            };
            let entry = grouped.entry((w.pid, app_id.clone())).or_insert_with(|| {
                (app_id, w.display_name.clone(), w.exe_path.clone(), Vec::new())
            });
            entry.3.push(json!({
                "id": w.hwnd,
                "title": w.title,
                "bounds": w.bounds
            }));
        }

        let arr: Vec<Value> = grouped
            .into_iter()
            .map(|((pid, _), (id, display_name, path, wins))| {
                json!({
                    "id": id,
                    "displayName": display_name,
                    "path": path,
                    "pid": pid,
                    "isRunning": true,
                    "windows": wins
                })
            })
            .collect();
        Value::Array(arr)
    }

    fn handle_get_app_state(&mut self, params: &Value) -> Result<Value, BridgeErr> {
        let launch_if_needed = params
            .get("launchIfNeeded")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let include_screenshot = params
            .get("includeScreenshot")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let max_depth = params.get("maxDepth").and_then(|v| v.as_i64()).unwrap_or(18) as usize;
        let max_elements = params
            .get("maxElements")
            .and_then(|v| v.as_i64())
            .unwrap_or(600) as i64;
        let screenshot_dir = params
            .get("screenshotDir")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_screenshot_dir);

        let win = self.resolve_target_window(params, launch_if_needed)?;
        let hwnd_ptr = HWND(win.hwnd as *mut _);

        let root_el = unsafe {
            self.automation
                .ElementFromHandle(hwnd_ptr)
                .map_err(|e| BridgeErr::new("UIA_ERROR", format!("获取窗口 UIA 根节点失败: {e}")))?
        };

        let mut new_cache: HashMap<i64, CachedElement> = HashMap::new();
        let mut lines: Vec<String> = Vec::new();
        let mut next_index: i64 = 1;
        let mut visited: usize = 0;
        let max_visited = (max_elements as usize * 8).max(5000);

        unsafe {
            self.traverse_uia(
                &root_el,
                0,
                max_depth,
                max_elements,
                &mut visited,
                max_visited,
                win.hwnd,
                &mut next_index,
                &mut new_cache,
                &mut lines,
            );
        }

        let cache_key = format!("hwnd:{}", win.hwnd);
        self.ax_cache.insert(cache_key.clone(), new_cache);
        if !win.exe_name.is_empty() {
            self.key_aliases
                .insert(win.exe_name.to_ascii_lowercase(), cache_key.clone());
            self.key_aliases.insert(
                strip_exe_suffix(&win.exe_name).to_ascii_lowercase(),
                cache_key.clone(),
            );
        }
        self.key_aliases
            .insert(win.display_name.to_ascii_lowercase(), cache_key.clone());
        if let Some(q) = params.get("app").and_then(|v| v.as_str()) {
            self.key_aliases
                .insert(q.trim().to_ascii_lowercase(), cache_key.clone());
        }

        let element_count = next_index - 1;
        let text_output = if lines.is_empty() {
            format!("(窗口 \"{}\" 当前未暴露 UI Automation 控件树)", win.title)
        } else {
            lines.join("\n")
        };

        let mut shot_val = Value::Null;
        let mut shot_err: Option<String> = None;
        if include_screenshot {
            let shot_id = self.next_shot_id();
            match capture_window_png(win.hwnd, &screenshot_dir, &shot_id) {
                Ok(v) => {
                    if let (Some(ox), Some(oy)) = (
                        v.get("originX").and_then(|n| n.as_f64()),
                        v.get("originY").and_then(|n| n.as_f64()),
                    ) {
                        self.screenshot_origins.insert(
                            shot_id,
                            ScreenshotOrigin {
                                origin_x: ox,
                                origin_y: oy,
                            },
                        );
                    }
                    shot_val = v;
                }
                Err(e) => {
                    shot_err = Some(format!("{}: {}", e.code, e.message));
                }
            }
        }

        let app_id = if win.exe_name.is_empty() {
            win.display_name.clone()
        } else {
            win.exe_name.clone()
        };

        let mut resp = json!({
            "app": app_id,
            "windowId": win.hwnd,
            "displayName": win.display_name,
            "title": win.title,
            "pid": win.pid,
            "text": text_output,
            "elementCount": element_count,
            "screenshot": shot_val
        });
        if let Some(se) = shot_err {
            resp["screenshotError"] = Value::String(se);
        }
        Ok(resp)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn traverse_uia(
        &self,
        el: &IUIAutomationElement,
        depth: usize,
        max_depth: usize,
        max_elements: i64,
        visited: &mut usize,
        max_visited: usize,
        hwnd: isize,
        next_index: &mut i64,
        cache: &mut HashMap<i64, CachedElement>,
        lines: &mut Vec<String>,
    ) {
        if depth > max_depth || *next_index > max_elements || *visited >= max_visited {
            return;
        }
        *visited += 1;

        let ct = el.CurrentControlType().map(|v| v.0).unwrap_or(0);
        let role = control_type_name(ct);
        let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
        let auto_id = el
            .CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
        let focused = el
            .CurrentHasKeyboardFocus()
            .map(|b| b.as_bool())
            .unwrap_or(false);

        let value_str = el
            .GetCurrentPattern(UIA_ValuePatternId)
            .ok()
            .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
            .and_then(|vp| vp.CurrentValue().ok())
            .map(|b| b.to_string())
            .unwrap_or_default();

        let rect = el.CurrentBoundingRectangle().unwrap_or_default();
        let bounds = rect_to_bounds(&rect);
        let actions = probe_element_actions(el);

        let has_text = !name.is_empty() || !value_str.is_empty() || !auto_id.is_empty();
        let interactive = is_interactive_control_type(ct) || !actions.is_empty();
        let should_index = (interactive || has_text) && *next_index <= max_elements;

        if should_index {
            let idx = *next_index;
            *next_index += 1;
            cache.insert(
                idx,
                CachedElement {
                    element: el.clone(),
                    bounds: bounds.clone(),
                    hwnd,
                },
            );

            let indent = "  ".repeat(depth.min(10));
            let mut parts = vec![format!("{indent}[{idx}] {role}")];
            if !name.is_empty() {
                parts.push(format!("\"{}\"", sanitize_inline_text(&name, 80)));
            }
            if !value_str.is_empty() && value_str != name {
                parts.push(format!("value=\"{}\"", sanitize_inline_text(&value_str, 80)));
            }
            if !auto_id.is_empty() && name.is_empty() {
                parts.push(format!("id=\"{}\"", sanitize_inline_text(&auto_id, 40)));
            }
            if let Some(b) = bounds {
                parts.push(format!(
                    "(pos={},{} size={}x{})",
                    b.x.round() as i64,
                    b.y.round() as i64,
                    b.width.round() as i64,
                    b.height.round() as i64
                ));
            }
            if !enabled {
                parts.push("[disabled]".to_string());
            }
            if focused {
                parts.push("[focused]".to_string());
            }
            if !actions.is_empty() {
                parts.push(format!("actions=[{}]", actions.join(",")));
            }
            lines.push(parts.join(" "));
        }

        if let Ok(mut child) = self.walker.GetFirstChildElement(el) {
            loop {
                self.traverse_uia(
                    &child,
                    depth + 1,
                    max_depth,
                    max_elements,
                    visited,
                    max_visited,
                    hwnd,
                    next_index,
                    cache,
                    lines,
                );
                if *next_index > max_elements || *visited >= max_visited {
                    break;
                }
                match self.walker.GetNextSiblingElement(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }
    }

    fn handle_capture_desktop(&mut self, params: &Value) -> Result<Value, BridgeErr> {
        let screenshot_dir = params
            .get("screenshotDir")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_screenshot_dir);
        let shot_id = self.next_shot_id();
        let v = capture_virtual_desktop_png(&screenshot_dir, &shot_id)?;
        if let (Some(ox), Some(oy)) = (
            v.get("originX").and_then(|n| n.as_f64()),
            v.get("originY").and_then(|n| n.as_f64()),
        ) {
            self.screenshot_origins.insert(
                shot_id,
                ScreenshotOrigin {
                    origin_x: ox,
                    origin_y: oy,
                },
            );
        }
        Ok(v)
    }

    fn handle_click(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let button = params
            .get("mouse_button")
            .and_then(|v| v.as_str())
            .unwrap_or("left")
            .to_ascii_lowercase();
        let click_count = params
            .get("click_count")
            .and_then(|v| v.as_i64())
            .unwrap_or(1)
            .max(1);
        let duration_ms = params
            .get("duration_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let modifier_chord = match params.get("key").and_then(|v| v.as_str()) {
            Some(k) if !k.trim().is_empty() => Some(
                parse_key_chord(k).map_err(|e| BridgeErr::new("INVALID_PARAMS", e))?,
            ),
            _ => None,
        };

        let (down_flag, up_flag) = match button.as_str() {
            "left" | "l" => (MOUSEEVENTF_LEFTDOWN.0, MOUSEEVENTF_LEFTUP.0),
            "right" | "r" => (MOUSEEVENTF_RIGHTDOWN.0, MOUSEEVENTF_RIGHTUP.0),
            "middle" | "m" => (MOUSEEVENTF_MIDDLEDOWN.0, MOUSEEVENTF_MIDDLEUP.0),
            other => {
                return Err(BridgeErr::new(
                    "INVALID_PARAMS",
                    format!("不支持的 mouse_button: {other}"),
                ))
            }
        };

        if let Some(idx) = params.get("element_index").and_then(|v| v.as_i64()) {
            let cached = self.get_cached_element(params, idx)?;
            let simple_left =
                (button == "left" || button == "l") && click_count == 1 && modifier_chord.is_none() && duration_ms == 0;

            if simple_left {
                unsafe {
                    if let Ok(p) = cached.element.GetCurrentPattern(UIA_InvokePatternId) {
                        if let Ok(invoke) = p.cast::<IUIAutomationInvokePattern>() {
                            if invoke.Invoke().is_ok() {
                                return Ok(json!({ "clicked": true, "method": "uia_invoke", "element_index": idx }));
                            }
                        }
                    }
                }
            }

            let rect = unsafe { cached.element.CurrentBoundingRectangle().ok() };
            let bounds = rect.as_ref().and_then(rect_to_bounds).or_else(|| cached.bounds.clone());
            let b = bounds.ok_or_else(|| {
                BridgeErr::new(
                    "ACTION_FAILED",
                    format!("元素 [{idx}] 不支持 Invoke 且无法读取屏幕坐标"),
                )
            })?;
            let cx = b.x + b.width / 2.0;
            let cy = b.y + b.height / 2.0;
            self.send_mouse_click(cx, cy, down_flag, up_flag, click_count, duration_ms, modifier_chord.as_ref())?;
            return Ok(json!({ "clicked": true, "method": "send_input", "element_index": idx, "x": cx, "y": cy }));
        }

        if let Some((cx, cy)) = self.resolve_click_coordinates(params) {
            self.send_mouse_click(cx, cy, down_flag, up_flag, click_count, duration_ms, modifier_chord.as_ref())?;
            return Ok(json!({ "clicked": true, "method": "send_input", "x": cx, "y": cy }));
        }

        Err(BridgeErr::new(
            "INVALID_PARAMS",
            "click 需要传入 element_index 或 (x, y) 坐标",
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn send_mouse_click(
        &self,
        x: f64,
        y: f64,
        down_flag: u32,
        up_flag: u32,
        click_count: i64,
        duration_ms: u64,
        modifier_chord: Option<&crate::keys::ParsedKeyChord>,
    ) -> Result<(), BridgeErr> {
        send_mouse_move_abs(x, y)?;
        thread::sleep(Duration::from_millis(20));

        if let Some(chord) = modifier_chord {
            let mut down_keys = Vec::new();
            for m in &chord.modifiers {
                let ext = if m.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
                down_keys.push(make_key_input(m.vk, 0, ext));
            }
            let main_ext = if chord.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            down_keys.push(make_key_input(chord.vk, 0, main_ext));
            send_inputs(&down_keys)?;
        }

        for _ in 0..click_count {
            send_inputs(&[make_mouse_input(0, 0, 0, down_flag)])?;
            if duration_ms > 0 {
                thread::sleep(Duration::from_millis(duration_ms));
            }
            send_inputs(&[make_mouse_input(0, 0, 0, up_flag)])?;
            if click_count > 1 {
                thread::sleep(Duration::from_millis(35));
            }
        }

        if let Some(chord) = modifier_chord {
            let mut up_keys = Vec::new();
            let main_ext = if chord.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            up_keys.push(make_key_input(chord.vk, 0, KEYEVENTF_KEYUP.0 | main_ext));
            for m in chord.modifiers.iter().rev() {
                let ext = if m.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
                up_keys.push(make_key_input(m.vk, 0, KEYEVENTF_KEYUP.0 | ext));
            }
            let _ = send_inputs(&up_keys);
        }

        Ok(())
    }

    fn handle_drag(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let fx_raw = params.get("from_x").and_then(|v| v.as_f64()).ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "缺少 from_x"))?;
        let fy_raw = params.get("from_y").and_then(|v| v.as_f64()).ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "缺少 from_y"))?;
        let tx_raw = params.get("to_x").and_then(|v| v.as_f64()).ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "缺少 to_x"))?;
        let ty_raw = params.get("to_y").and_then(|v| v.as_f64()).ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "缺少 to_y"))?;

        let (ox, oy) = params
            .get("screenshot_id")
            .or_else(|| params.get("screenshotId"))
            .and_then(|v| v.as_str())
            .and_then(|id| self.screenshot_origins.get(id))
            .map(|o| (o.origin_x, o.origin_y))
            .unwrap_or((0.0, 0.0));

        let fx = ox + fx_raw;
        let fy = oy + fy_raw;
        let tx = ox + tx_raw;
        let ty = oy + ty_raw;
        let steps = params.get("steps").and_then(|v| v.as_i64()).unwrap_or(12).clamp(2, 60);

        send_mouse_move_abs(fx, fy)?;
        thread::sleep(Duration::from_millis(20));
        send_inputs(&[make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN.0)])?;

        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            send_mouse_move_abs(fx + (tx - fx) * t, fy + (ty - fy) * t)?;
            thread::sleep(Duration::from_millis(12));
        }
        send_inputs(&[make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP.0)])?;

        Ok(json!({ "dragged": true, "from": [fx, fy], "to": [tx, ty] }))
    }

    fn handle_scroll(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        if let Some(idx) = params.get("element_index").and_then(|v| v.as_i64()) {
            let cached = self.get_cached_element(params, idx)?;
            let rect = unsafe { cached.element.CurrentBoundingRectangle().ok() };
            let bounds = rect.as_ref().and_then(rect_to_bounds).or_else(|| cached.bounds.clone());
            if let Some(b) = bounds {
                send_mouse_move_abs(b.x + b.width / 2.0, b.y + b.height / 2.0)?;
            }
        } else if let Some((x, y)) = self.resolve_click_coordinates(params) {
            send_mouse_move_abs(x, y)?;
        }

        let dir = params
            .get("direction")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "scroll 缺少必填参数 direction"))?
            .to_ascii_lowercase();

        // Windows WHEEL_DELTA = 120 对应 1 次滚轮格，1 page 默认约 3 * 120 = 360
        let amount = if let Some(px) = params.get("pixels").and_then(|v| v.as_f64()) {
            px.round() as i32
        } else {
            let pages = params.get("pages").and_then(|v| v.as_f64()).unwrap_or(1.0);
            (pages * 360.0).round() as i32
        };

        let (flags, delta) = match dir.as_str() {
            "up" | "u" => (MOUSEEVENTF_WHEEL.0, amount),
            "down" | "d" => (MOUSEEVENTF_WHEEL.0, -amount),
            "right" | "r" => (MOUSEEVENTF_HWHEEL.0, amount),
            "left" | "l" => (MOUSEEVENTF_HWHEEL.0, -amount),
            _ => {
                return Err(BridgeErr::new(
                    "INVALID_PARAMS",
                    format!("不支持的滚动方向: {dir}（可选 up/down/left/right）"),
                ))
            }
        };

        send_inputs(&[make_mouse_input(0, 0, delta as u32, flags)])?;
        Ok(json!({ "scrolled": true, "direction": dir, "delta": delta }))
    }

    fn handle_set_value(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let idx = params
            .get("element_index")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "set_value 缺少 element_index"))?;
        let val = params
            .get("value")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "set_value 缺少 value"))?;

        let cached = self.get_cached_element(params, idx)?;
        unsafe {
            let _ = cached.element.SetFocus();
            let pattern = cached
                .element
                .GetCurrentPattern(UIA_ValuePatternId)
                .and_then(|p| p.cast::<IUIAutomationValuePattern>())
                .map_err(|_| {
                    BridgeErr::new(
                        "ACTION_FAILED",
                        format!("元素 [{idx}] 不支持 UIA ValuePattern，建议改用 click + paste/typeText"),
                    )
                })?;
            let bstr = BSTR::from(val);
            pattern.SetValue(&bstr).map_err(|e| {
                BridgeErr::new("ACTION_FAILED", format!("设置元素 [{idx}] 值失败: {e}"))
            })?;
        }
        Ok(json!({ "set_value": true, "element_index": idx }))
    }

    fn handle_type_text(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        if let Some(idx) = params.get("element_index").and_then(|v| v.as_i64()) {
            let cached = self.get_cached_element(params, idx)?;
            unsafe {
                let _ = cached.element.SetFocus();
            }
            thread::sleep(Duration::from_millis(40));
        }

        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "type_text 缺少 text 参数"))?;

        // 将 "\r\n" 统一归一为 "\n"，遇到 "\n" 或 "\r" 发送 VK_RETURN，其余通过 KEYEVENTF_UNICODE 逐 UTF-16 单元发送
        let normalized = text.replace("\r\n", "\n");
        let mut batch = Vec::new();
        for ch in normalized.chars() {
            if ch == '\n' || ch == '\r' {
                batch.push(make_key_input(VK_RETURN, 0, 0));
                batch.push(make_key_input(VK_RETURN, 0, KEYEVENTF_KEYUP.0));
            } else {
                let mut utf16 = [0u16; 2];
                for unit in ch.encode_utf16(&mut utf16) {
                    let code_unit = *unit;
                    batch.push(make_key_input(0, code_unit, KEYEVENTF_UNICODE.0));
                    batch.push(make_key_input(
                        0,
                        code_unit,
                        KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0,
                    ));
                }
            }
        }
        for chunk in batch.chunks(100) {
            send_inputs(chunk)?;
        }

        Ok(json!({ "typed": true, "length": text.chars().count() }))
    }

    fn handle_paste(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "paste 缺少 text 参数"))?;
        let format = params
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("text");

        let backup = unsafe { backup_clipboard()? };

        let write_res: Result<(), BridgeErr> = unsafe {
            open_clipboard_with_retry()?;
            let _ = EmptyClipboard();

            let mut utf16: Vec<u16> = text.encode_utf16().collect();
            utf16.push(0);
            let byte_slice = std::slice::from_raw_parts(
                utf16.as_ptr().cast::<u8>(),
                utf16.len() * std::mem::size_of::<u16>(),
            );
            let mut r = alloc_and_set_clipboard(CF_UNICODETEXT_ID, byte_slice);

            if r.is_ok() && format.eq_ignore_ascii_case("html") {
                let cf_html_name = HSTRING::from("HTML Format");
                let cf_html_id = RegisterClipboardFormatW(&cf_html_name);
                if cf_html_id != 0 {
                    let mut html_bytes = format_cf_html(text);
                    html_bytes.push(0);
                    r = alloc_and_set_clipboard(cf_html_id, &html_bytes);
                }
            }
            let _ = CloseClipboard();
            r
        };

        if let Err(e) = write_res {
            unsafe { restore_clipboard(&backup) };
            return Err(e);
        }

        // 发送 Ctrl+V
        let paste_res = send_inputs(&[
            make_key_input(VK_CONTROL, 0, 0),
            make_key_input(b'V' as u16, 0, 0),
            make_key_input(b'V' as u16, 0, KEYEVENTF_KEYUP.0),
            make_key_input(VK_CONTROL, 0, KEYEVENTF_KEYUP.0),
        ]);

        // 等待目标窗口异步消费剪贴板，然后原样恢复原有内容
        thread::sleep(Duration::from_millis(180));
        unsafe { restore_clipboard(&backup) };
        paste_res?;

        Ok(json!({ "pasted": true, "format": format, "clipboardRestored": true }))
    }

    fn handle_press_key(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let key = params
            .get("key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "press_key 缺少 key 参数"))?;
        let duration_ms = params
            .get("duration_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let chord = parse_key_chord(key).map_err(|e| BridgeErr::new("INVALID_PARAMS", e))?;

        let mut down_inputs = Vec::new();
        for m in &chord.modifiers {
            let ext = if m.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            down_inputs.push(make_key_input(m.vk, 0, ext));
        }
        let main_ext = if chord.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
        down_inputs.push(make_key_input(chord.vk, 0, main_ext));
        send_inputs(&down_inputs)?;

        if duration_ms > 0 {
            thread::sleep(Duration::from_millis(duration_ms));
        }

        let mut up_inputs = Vec::new();
        up_inputs.push(make_key_input(chord.vk, 0, KEYEVENTF_KEYUP.0 | main_ext));
        for m in chord.modifiers.iter().rev() {
            let ext = if m.extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            up_inputs.push(make_key_input(m.vk, 0, KEYEVENTF_KEYUP.0 | ext));
        }
        send_inputs(&up_inputs)?;

        Ok(json!({ "pressed": true, "key": key }))
    }

    fn handle_select_text(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let idx = params
            .get("element_index")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "select_text 缺少 element_index"))?;
        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BridgeErr::new("INVALID_PARAMS", "select_text 缺少 text"))?;
        let prefix = params.get("prefix").and_then(|v| v.as_str());
        let suffix = params.get("suffix").and_then(|v| v.as_str());
        let mode = SelectionMode::parse(params.get("selection_type").and_then(|v| v.as_str()))
            .map_err(|e| BridgeErr::new("INVALID_PARAMS", e))?;

        let cached = self.get_cached_element(params, idx)?;
        unsafe {
            let _ = cached.element.SetFocus();

            let full_text = cached
                .element
                .GetCurrentPattern(UIA_ValuePatternId)
                .ok()
                .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
                .and_then(|vp| vp.CurrentValue().ok())
                .map(|b| b.to_string())
                .or_else(|| {
                    cached
                        .element
                        .GetCurrentPattern(UIA_TextPatternId)
                        .ok()
                        .and_then(|p| p.cast::<IUIAutomationTextPattern>().ok())
                        .and_then(|tp| tp.DocumentRange().ok())
                        .and_then(|r| r.GetText(-1).ok())
                        .map(|b| b.to_string())
                })
                .ok_or_else(|| {
                    BridgeErr::new(
                        "ACTION_FAILED",
                        format!("无法读取元素 [{idx}] 的可编辑文本内容"),
                    )
                })?;

            let (start_u16, end_u16) =
                find_utf16_selection_range(&full_text, text, prefix, suffix, mode)
                    .map_err(|e| BridgeErr::new("TEXT_NOT_FOUND", e))?;

            // 若元素拥有独立原生 HWND（如经典 Win32 Edit 控件），通过 EM_SETSEL 精确设置选区
            if let Ok(native_hwnd) = cached.element.CurrentNativeWindowHandle() {
                if !native_hwnd.0.is_null() && native_hwnd.0 as isize != cached.hwnd {
                    let _ = SendMessageW(
                        HWND(native_hwnd.0),
                        EM_SETSEL_MSG,
                        Some(WPARAM(start_u16)),
                        Some(LPARAM(end_u16 as isize)),
                    );
                    return Ok(json!({
                        "selected": true,
                        "method": "em_setsel",
                        "start": start_u16,
                        "end": end_u16
                    }));
                }
            }

            // 尝试使用 UIA TextPattern 查找并选中匹配范围
            if let Ok(p) = cached.element.GetCurrentPattern(UIA_TextPatternId) {
                if let Ok(tp) = p.cast::<IUIAutomationTextPattern>() {
                    if let Ok(doc) = tp.DocumentRange() {
                        let bstr_target = BSTR::from(text);
                        if let Ok(found) = doc.FindText(&bstr_target, false, false) {
                            match mode {
                                SelectionMode::Text => {
                                    let _ = found.Select();
                                }
                                SelectionMode::CursorBefore => {
                                    if let Ok(cloned) = found.Clone() {
                                        let _ = cloned.MoveEndpointByRange(
                                            windows::Win32::UI::Accessibility::TextPatternRangeEndpoint_End,
                                            &found,
                                            windows::Win32::UI::Accessibility::TextPatternRangeEndpoint_Start,
                                        );
                                        let _ = cloned.Select();
                                    }
                                }
                                SelectionMode::CursorAfter => {
                                    if let Ok(cloned) = found.Clone() {
                                        let _ = cloned.MoveEndpointByRange(
                                            windows::Win32::UI::Accessibility::TextPatternRangeEndpoint_Start,
                                            &found,
                                            windows::Win32::UI::Accessibility::TextPatternRangeEndpoint_End,
                                        );
                                        let _ = cloned.Select();
                                    }
                                }
                            }
                            return Ok(json!({
                                "selected": true,
                                "method": "uia_text_pattern",
                                "start": start_u16,
                                "end": end_u16
                            }));
                        }
                    }
                }
            }

            Err(BridgeErr::new(
                "ACTION_FAILED",
                format!("元素 [{idx}] 不支持原生选区设置（无独立 Edit HWND 且未命中 TextPattern）"),
            ))
        }
    }

    fn handle_perform_secondary_action(&self, params: &Value) -> Result<Value, BridgeErr> {
        let win = self.resolve_target_window(params, false)?;
        check_uipi_access(self.is_elevated, win.pid)?;
        focus_window(win.hwnd)?;

        let idx = params
            .get("element_index")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| {
                BridgeErr::new("INVALID_PARAMS", "perform_secondary_action 缺少 element_index")
            })?;
        let action = params
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                BridgeErr::new("INVALID_PARAMS", "perform_secondary_action 缺少 action")
            })?;

        let cached = self.get_cached_element(params, idx)?;
        let norm = action.trim().to_ascii_lowercase().replace([' ', '_', '-'], "");

        unsafe {
            let supported = probe_element_actions(&cached.element);

            let res: Result<(), BridgeErr> = match norm.as_str() {
                "invoke" | "press" | "axpress" => cached
                    .element
                    .GetCurrentPattern(UIA_InvokePatternId)
                    .and_then(|p| p.cast::<IUIAutomationInvokePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.Invoke().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("Invoke 执行失败: {e}"))
                        })
                    }),
                "toggle" => cached
                    .element
                    .GetCurrentPattern(UIA_TogglePatternId)
                    .and_then(|p| p.cast::<IUIAutomationTogglePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.Toggle().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("Toggle 执行失败: {e}"))
                        })
                    }),
                "expand" | "showmenu" | "axshowmenu" => cached
                    .element
                    .GetCurrentPattern(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.cast::<IUIAutomationExpandCollapsePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.Expand().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("Expand 执行失败: {e}"))
                        })
                    }),
                "collapse" => cached
                    .element
                    .GetCurrentPattern(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.cast::<IUIAutomationExpandCollapsePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.Collapse().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("Collapse 执行失败: {e}"))
                        })
                    }),
                "disclose" | "axdisclose" => cached
                    .element
                    .GetCurrentPattern(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.cast::<IUIAutomationExpandCollapsePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        let st = p.CurrentExpandCollapseState().unwrap_or(ExpandCollapseState_Collapsed);
                        if st == ExpandCollapseState_Expanded {
                            p.Collapse()
                        } else {
                            p.Expand()
                        }
                        .map_err(|e| BridgeErr::new("ACTION_FAILED", format!("ExpandCollapse 失败: {e}")))
                    }),
                "select" | "axpick" => cached
                    .element
                    .GetCurrentPattern(UIA_SelectionItemPatternId)
                    .and_then(|p| p.cast::<IUIAutomationSelectionItemPattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.Select().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("Select 执行失败: {e}"))
                        })
                    }),
                "increment" | "axincrement" | "decrement" | "axdecrement" => cached
                    .element
                    .GetCurrentPattern(UIA_RangeValuePatternId)
                    .and_then(|p| p.cast::<IUIAutomationRangeValuePattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        let cur = p.CurrentValue().unwrap_or(0.0);
                        let step = p.CurrentSmallChange().unwrap_or(1.0).max(0.0001);
                        let next = if norm.contains("increment") {
                            cur + step
                        } else {
                            cur - step
                        };
                        p.SetValue(next).map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("RangeValue 设置失败: {e}"))
                        })
                    }),
                "scrollintoview" => cached
                    .element
                    .GetCurrentPattern(UIA_ScrollItemPatternId)
                    .and_then(|p| p.cast::<IUIAutomationScrollItemPattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        p.ScrollIntoView().map_err(|e| {
                            BridgeErr::new("ACTION_FAILED", format!("ScrollIntoView 失败: {e}"))
                        })
                    }),
                "close" | "maximize" | "minimize" | "restore" => cached
                    .element
                    .GetCurrentPattern(UIA_WindowPatternId)
                    .and_then(|p| p.cast::<IUIAutomationWindowPattern>())
                    .map_err(|_| BridgeErr::new("ACTION_UNSUPPORTED", ""))
                    .and_then(|p| {
                        let call = match norm.as_str() {
                            "close" => p.Close(),
                            "maximize" => p.SetWindowVisualState(
                                windows::Win32::UI::Accessibility::WindowVisualState_Maximized,
                            ),
                            "minimize" => p.SetWindowVisualState(
                                windows::Win32::UI::Accessibility::WindowVisualState_Minimized,
                            ),
                            _ => p.SetWindowVisualState(
                                windows::Win32::UI::Accessibility::WindowVisualState_Normal,
                            ),
                        };
                        call.map_err(|e| BridgeErr::new("ACTION_FAILED", format!("WindowPattern 失败: {e}")))
                    }),
                _ => Err(BridgeErr::new("ACTION_UNSUPPORTED", "")),
            };

            if let Err(e) = res {
                if e.code == "ACTION_UNSUPPORTED" {
                    return Err(BridgeErr::new(
                        "ACTION_UNSUPPORTED",
                        format!(
                            "元素 [{idx}] 不支持动作 \"{action}\"。实际支持的动作列表: [{}]",
                            supported.join(", ")
                        ),
                    ));
                }
                return Err(e);
            }
        }

        Ok(json!({ "performed": true, "element_index": idx, "action": action }))
    }
}

impl Drop for BridgeState {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn run() -> Result<(), String> {
    let mut state = BridgeState::new()?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let raw = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[windows-cua-bridge] 读取 stdin 失败: {e}");
                break;
            }
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let resp = RpcResponse::failure(Value::Null, "PARSE_ERROR", format!("JSON 解析失败: {e}"));
                let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap_or_default());
                let _ = out.flush();
                continue;
            }
        };

        let id = req.id.unwrap_or(Value::Null);
        let resp = match state.dispatch(&req.method, &req.params) {
            Ok(val) => RpcResponse::success(id, val),
            Err(err) => RpcResponse::failure(id, err.code, err.message),
        };

        let serialized = serde_json::to_string(&resp).unwrap_or_else(|e| {
            format!(
                "{{\"id\":null,\"ok\":false,\"error\":{{\"code\":\"SERIALIZE_ERROR\",\"message\":\"{}\"}}}}",
                e
            )
        });
        if writeln!(out, "{serialized}").is_err() || out.flush().is_err() {
            break;
        }
    }

    Ok(())
}
