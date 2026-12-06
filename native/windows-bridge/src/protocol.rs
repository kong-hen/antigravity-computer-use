#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// NDJSON RPC 请求结构
#[derive(Debug, Deserialize)]
pub struct RpcRequest {
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// NDJSON RPC 错误载荷
#[derive(Debug, Serialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

/// NDJSON RPC 响应结构
#[derive(Debug, Serialize)]
pub struct RpcResponse {
    pub id: Value,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn success(id: Value, result: Value) -> Self {
        Self {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(id: Value, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(RpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

/// 窗口/控件边界矩形
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 生成标准 Windows CF_HTML 剪贴板字节载荷（Version:0.9，偏移量严格按 UTF-8 字节计数）
pub fn format_cf_html(html_fragment: &str) -> Vec<u8> {
    let prefix = "<!DOCTYPE html>\r\n<html>\r\n<body>\r\n<!--StartFragment-->";
    let suffix = "<!--EndFragment-->\r\n</body>\r\n</html>\r\n";

    let header_template = concat!(
        "Version:0.9\r\n",
        "StartHTML:{start_html:010}\r\n",
        "EndHTML:{end_html:010}\r\n",
        "StartFragment:{start_frag:010}\r\n",
        "EndFragment:{end_frag:010}\r\n"
    );

    // 先用占位数字计算精确的固定字节头部长度
    let placeholder_header = header_template
        .replace("{start_html:010}", "0000000000")
        .replace("{end_html:010}", "0000000000")
        .replace("{start_frag:010}", "0000000000")
        .replace("{end_frag:010}", "0000000000");

    let start_html = placeholder_header.len();
    let start_frag = start_html + prefix.len();
    let end_frag = start_frag + html_fragment.len();
    let end_html = end_frag + suffix.len();

    let header = format!(
        "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n",
        start_html, end_html, start_frag, end_frag
    );

    let mut out = Vec::with_capacity(end_html);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(html_fragment.as_bytes());
    out.extend_from_slice(suffix.as_bytes());
    out
}

/// 将虚拟桌面绝对坐标映射为 Win32 SendInput 所需 `0..=65535` 归一化坐标（支持多显示器负坐标）
pub fn normalize_virtual_screen_point(
    x: f64,
    y: f64,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
) -> (i32, i32) {
    let w = vw.max(1) as f64;
    let h = vh.max(1) as f64;

    // 微软官方文档公式：((pos - origin) * 65535) / max(size - 1, 1)，并夹紧在 [0, 65535]
    let denom_x = (w - 1.0).max(1.0);
    let denom_y = (h - 1.0).max(1.0);

    let nx = (((x - vx as f64) * 65535.0) / denom_x).round();
    let ny = (((y - vy as f64) * 65535.0) / denom_y).round();

    (
        (nx as i32).clamp(0, 65535),
        (ny as i32).clamp(0, 65535),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_cf_html_offsets() {
        let frag = "<b>你好 Windows</b>";
        let bytes = format_cf_html(frag);
        let text = String::from_utf8(bytes.clone()).expect("CF_HTML 必须为合法 UTF-8");

        assert!(text.starts_with("Version:0.9\r\n"));

        let parse_offset = |key: &str| -> usize {
            text.lines()
                .find_map(|line| line.strip_prefix(key))
                .expect("缺少偏移字段")
                .parse::<usize>()
                .expect("偏移量必须为数字")
        };

        let start_html = parse_offset("StartHTML:");
        let end_html = parse_offset("EndHTML:");
        let start_frag = parse_offset("StartFragment:");
        let end_frag = parse_offset("EndFragment:");

        assert_eq!(end_html, bytes.len());
        assert_eq!(&bytes[start_frag..end_frag], frag.as_bytes());
        assert!(std::str::from_utf8(&bytes[start_html..end_html])
            .unwrap()
            .starts_with("<!DOCTYPE html>"));
    }

    #[test]
    fn test_normalize_virtual_screen_point_multi_monitor() {
        // 假设副屏位于主屏左侧 [-1920, 0]，总宽 3840，高 1080
        let (nx0, ny0) = normalize_virtual_screen_point(-1920.0, 0.0, -1920, 0, 3840, 1080);
        assert_eq!((nx0, ny0), (0, 0));

        let (nx1, ny1) = normalize_virtual_screen_point(1919.0, 1079.0, -1920, 0, 3840, 1080);
        assert_eq!((nx1, ny1), (65535, 65535));

        // 越界坐标应安全夹紧
        let (nxc, nyc) = normalize_virtual_screen_point(-3000.0, 9999.0, -1920, 0, 3840, 1080);
        assert_eq!((nxc, nyc), (0, 65535));
    }
}
