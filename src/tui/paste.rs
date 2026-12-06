//! 粘贴文本清洗与系统剪贴板读取模块。
//!
//! 终端 bracketed paste 与 `Ctrl+V` 剪贴板读入的原始文本可能携带换行、制表符与外层引号
//! （例如 Windows 资源管理器「复制文件地址」会带上成对双引号），因此在写入输入框前统一清洗。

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
/// Windows 控制台直接读取 Unicode 文本。剪贴板被占用时本次粘贴安全降级。
#[cfg(windows)]
pub fn read_clipboard_text() -> Option<String> {
    use windows_sys::Win32::Foundation::HGLOBAL;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    struct Win32;

    // GlobalLock keeps the handle's memory valid until GlobalUnlock, and GlobalSize bounds it.
    unsafe impl ClipboardApi for Win32 {
        type Handle = HGLOBAL;

        fn open(&self) -> bool {
            unsafe { OpenClipboard(std::ptr::null_mut()) != 0 }
        }

        fn close(&self) {
            unsafe { CloseClipboard() };
        }

        fn unicode_data(&self) -> Option<HGLOBAL> {
            let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
            (!handle.is_null()).then_some(handle)
        }

        fn size(&self, handle: HGLOBAL) -> usize {
            unsafe { GlobalSize(handle) }
        }

        fn lock(&self, handle: HGLOBAL) -> *const u16 {
            unsafe { GlobalLock(handle) }.cast()
        }

        fn unlock(&self, handle: HGLOBAL) {
            unsafe { GlobalUnlock(handle) };
        }
    }

    read_windows_clipboard(&Win32)
}

/// Local seam for exercising the Windows clipboard lifecycle without accessing real clipboard data.
///
/// # Safety
/// A non-null lock result must point to a readable, aligned buffer containing the complete
/// UTF-16 units covered by `size(handle)`. It must remain valid until the matching unlock.
#[cfg(any(windows, test))]
unsafe trait ClipboardApi {
    type Handle: Copy;

    fn open(&self) -> bool;
    fn close(&self);
    fn unicode_data(&self) -> Option<Self::Handle>;
    fn size(&self, handle: Self::Handle) -> usize;
    fn lock(&self, handle: Self::Handle) -> *const u16;
    fn unlock(&self, handle: Self::Handle);
}

#[cfg(any(windows, test))]
fn read_windows_clipboard(api: &impl ClipboardApi) -> Option<String> {
    struct Clipboard<'a, Api: ClipboardApi>(&'a Api);
    impl<Api: ClipboardApi> Drop for Clipboard<'_, Api> {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    struct LockedText<'a, Api: ClipboardApi>(&'a Api, Api::Handle);
    impl<Api: ClipboardApi> Drop for LockedText<'_, Api> {
        fn drop(&mut self) {
            self.0.unlock(self.1);
        }
    }

    if !api.open() {
        return None;
    }
    let _clipboard = Clipboard(api);
    let handle = api.unicode_data()?;
    // 文本字段只需有限输入，且切片不能跨过全局内存块的边界。
    let units = (api.size(handle) / size_of::<u16>()).min(1024 * 1024);
    if units == 0 {
        return None;
    }
    let text = api.lock(handle);
    if text.is_null() {
        return None;
    }
    let _locked = LockedText(api, handle);
    // The API contract guarantees the bounded buffer is readable until the lock guard drops.
    decode_clipboard_utf16(unsafe { std::slice::from_raw_parts(text, units) })
}

#[cfg(any(windows, test))]
fn decode_clipboard_utf16(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&unit| unit == 0)?;
    let text = String::from_utf16_lossy(&units[..end]);
    (!text.trim().is_empty()).then_some(text)
}

/// 读取 macOS 或其他 Unix 平台的系统剪贴板。
#[cfg(not(windows))]
pub fn read_clipboard_text() -> Option<String> {
    use std::process::Command;
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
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
    use std::cell::RefCell;

    use super::*;

    struct ClipboardStub<'a> {
        units: &'a [u16],
        fail_at: Option<&'static str>,
        calls: RefCell<Vec<&'static str>>,
    }

    impl<'a> ClipboardStub<'a> {
        const HANDLE: usize = 42;

        fn new(units: &'a [u16], fail_at: Option<&'static str>) -> Self {
            Self {
                units,
                fail_at,
                calls: RefCell::default(),
            }
        }

        fn call(&self, name: &'static str) -> bool {
            self.calls.borrow_mut().push(name);
            self.fail_at != Some(name)
        }
    }

    // The stub borrows a real UTF-16 buffer and reports exactly its size.
    unsafe impl ClipboardApi for ClipboardStub<'_> {
        type Handle = usize;

        fn open(&self) -> bool {
            self.call("OpenClipboard")
        }

        fn close(&self) {
            self.call("CloseClipboard");
        }

        fn unicode_data(&self) -> Option<usize> {
            self.call("GetClipboardData").then_some(Self::HANDLE)
        }

        fn size(&self, handle: usize) -> usize {
            assert_eq!(handle, Self::HANDLE);
            self.call("GlobalSize");
            std::mem::size_of_val(self.units)
        }

        fn lock(&self, handle: usize) -> *const u16 {
            assert_eq!(handle, Self::HANDLE);
            if self.call("GlobalLock") {
                self.units.as_ptr()
            } else {
                std::ptr::null()
            }
        }

        fn unlock(&self, handle: usize) {
            assert_eq!(handle, Self::HANDLE);
            self.call("GlobalUnlock");
        }
    }

    #[test]
    fn windows_clipboard_does_not_close_after_open_failure() {
        let clipboard = ClipboardStub::new(&[], Some("OpenClipboard"));
        assert_eq!(read_windows_clipboard(&clipboard), None);
        assert_eq!(clipboard.calls.into_inner(), ["OpenClipboard"]);
    }

    #[test]
    fn windows_clipboard_closes_when_data_is_missing_or_empty() {
        let missing = ClipboardStub::new(&[], Some("GetClipboardData"));
        assert_eq!(read_windows_clipboard(&missing), None);
        assert_eq!(
            missing.calls.into_inner(),
            ["OpenClipboard", "GetClipboardData", "CloseClipboard"]
        );

        let empty = ClipboardStub::new(&[], None);
        assert_eq!(read_windows_clipboard(&empty), None);
        assert_eq!(
            empty.calls.into_inner(),
            [
                "OpenClipboard",
                "GetClipboardData",
                "GlobalSize",
                "CloseClipboard",
            ]
        );
    }

    #[test]
    fn windows_clipboard_closes_without_unlocking_after_lock_failure() {
        let clipboard = ClipboardStub::new(&[65, 0], Some("GlobalLock"));
        assert_eq!(read_windows_clipboard(&clipboard), None);
        assert_eq!(
            clipboard.calls.into_inner(),
            [
                "OpenClipboard",
                "GetClipboardData",
                "GlobalSize",
                "GlobalLock",
                "CloseClipboard",
            ]
        );
    }

    #[test]
    fn windows_clipboard_unlocks_before_close_after_successful_lock() {
        for (units, expected) in [([65, 0], Some("A")), ([65, 66], None)] {
            let clipboard = ClipboardStub::new(&units, None);
            assert_eq!(read_windows_clipboard(&clipboard).as_deref(), expected);
            assert_eq!(
                clipboard.calls.into_inner(),
                [
                    "OpenClipboard",
                    "GetClipboardData",
                    "GlobalSize",
                    "GlobalLock",
                    "GlobalUnlock",
                    "CloseClipboard",
                ]
            );
        }
    }

    #[test]
    fn windows_clipboard_decoding_stays_within_nul_terminated_utf16() {
        let units: Vec<_> = "目录🚀\0ignored".encode_utf16().collect();
        assert_eq!(decode_clipboard_utf16(&units).as_deref(), Some("目录🚀"));
        assert_eq!(decode_clipboard_utf16(&units[..4]), None);
        assert_eq!(decode_clipboard_utf16(&[0]), None);
        assert_eq!(decode_clipboard_utf16(&[32, 9, 0]), None);
        assert_eq!(decode_clipboard_utf16(&[0xd800, 0]).as_deref(), Some("�"));
    }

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
