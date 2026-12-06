//! 粘贴文本清洗与系统剪贴板读取模块。
//!
//! 终端 bracketed paste 与 `Ctrl+V` 剪贴板读入的原始文本可能携带换行、制表符与外层引号
//! （例如 Windows 资源管理器「复制文件地址」会带上成对双引号），因此在写入输入框前统一清洗。

use std::process::Command;

/// 清洗粘贴到「启动目录」输入框的路径文本。
///
/// 处理步骤：移除所有换行与回车并把连续空白折叠为单个空格、去除首尾空白、
/// 剥离成对的外层单/双引号（兼容 Windows 资源管理器「复制文件地址」）。
pub fn sanitize_pasted_path(raw: &str) -> String {
    // 换行与回车一律丢弃，避免多行粘贴把路径截断成第一行
    let collapsed: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let mut s = collapsed.trim();
    // 剥离外层成对引号；允许引号内外还残留空白，因此最多尝试两轮
    for _ in 0..2 {
        if s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"'))
                || (s.starts_with('\'') && s.ends_with('\'')))
        {
            s = s[1..s.len() - 1].trim();
        } else {
            break;
        }
    }
    s.to_string()
}

/// 清洗粘贴到「新增账号」弹窗单行输入框（别名 / 密钥 / 备注）的文本。
///
/// 过滤换行、回车与制表符，并去除首尾空白，保证单行输入框不会被多行内容破坏排版。
pub fn sanitize_pasted_single_line(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '\n' | '\r' | '\t'))
        .collect::<String>()
        .trim()
        .to_string()
}

/// 读取系统剪贴板中的文本内容（失败时返回 `None`）。
///
/// 为避免引入额外第三方依赖，按平台调用系统自带命令：
/// Windows 使用 PowerShell `Get-Clipboard`，macOS 使用 `pbpaste`，
/// 其他平台依次尝试 `wl-paste`、`xclip` 与 `xsel`。
pub fn read_clipboard_text() -> Option<String> {
    let candidates: &[(&str, &[&str])] = if cfg!(windows) {
        &[(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", "Get-Clipboard -Raw"],
        )]
    } else if cfg!(target_os = "macos") {
        &[("pbpaste", &[])]
    } else {
        &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-o", "-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    };

    for (program, args) in candidates {
        let Ok(output) = Command::new(program).args(*args).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout).to_string();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_pasted_path_strips_newlines_and_outer_quotes() {
        // Windows 资源管理器「复制文件地址」带外层双引号
        assert_eq!(
            sanitize_pasted_path("\"C:\\work\\my app\""),
            r"C:\work\my app"
        );
        // 末尾换行（资源管理器复制目录常带尾随 CR/LF）
        assert_eq!(sanitize_pasted_path("D:\\proj\\sub\r\n"), r"D:\proj\sub");
        // 多行粘贴只保留单行内容
        assert_eq!(sanitize_pasted_path("C:\\a\nC:\\b"), "C:\\a C:\\b");
        // 制表符折叠为空格并去除首尾空白
        assert_eq!(sanitize_pasted_path("  /tmp/demo\t  "), "/tmp/demo");
        // 单引号同样剥离
        assert_eq!(sanitize_pasted_path("'/tmp/demo'"), "/tmp/demo");
        // 引号内外残留空白
        assert_eq!(sanitize_pasted_path("  \"  /tmp/demo  \"  "), "/tmp/demo");
        // 不成对引号保持原样
        assert_eq!(sanitize_pasted_path("\"C:\\odd"), "\"C:\\odd");
        assert_eq!(sanitize_pasted_path(""), "");
    }

    #[test]
    fn sanitize_pasted_single_line_filters_newlines_and_trims() {
        assert_eq!(sanitize_pasted_single_line("pt-abc\r\n"), "pt-abc");
        assert_eq!(sanitize_pasted_single_line("  pt-abc  "), "pt-abc");
        assert_eq!(
            sanitize_pasted_single_line("line1\nline2"),
            "line1line2"
        );
        assert_eq!(sanitize_pasted_single_line("a\tb"), "ab");
        // 引号对单行输入不做剥离（密钥/备注允许包含引号字符）
        assert_eq!(sanitize_pasted_single_line("\"keep\""), "\"keep\"");
        assert_eq!(sanitize_pasted_single_line("\n\r\t"), "");
    }
}
