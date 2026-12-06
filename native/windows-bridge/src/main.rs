mod keys;
mod protocol;
mod text_match;

#[cfg(windows)]
mod win_bridge;

fn main() {
    #[cfg(windows)]
    {
        if let Err(err) = win_bridge::run() {
            eprintln!("[windows-cua-bridge] 致命错误: {err}");
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    {
        eprintln!("[windows-cua-bridge] 错误：当前仅支持在 Windows 上运行此原生桥接二进制。");
        std::process::exit(1);
    }
}
