//! `qodercli` / `qoderclicn` 外部进程调度与状态探针模块。
//!
//! 负责按账号服务区域解析对应的国际版（`qodercli`）或国内版（`qoderclicn`）可执行文件路径、
//! 在隔离作用域内注入或清除对应区域的 PAT 环境变量（`QODER_PERSONAL_ACCESS_TOKEN` /
//! `QODERCN_PERSONAL_ACCESS_TOKEN`）启动子进程，以及调用 `status -o json` 校验登录态。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::env_switch::ALL_ENV_TOKEN_KEYS;
use crate::i18n::Language;
use crate::models::{clean_path_display, AppSettings, Region};

// 国内版 Qoder CLI 默认可执行命令名
const DEFAULT_CN_CLI_BIN: &str = "qoderclicn";

fn configured_cn_cli_bin(settings: &AppSettings) -> Option<&str> {
    settings
        .cn_cli_bin
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// CLI 配置值或默认命令名，不访问磁盘。
pub fn configured_cli_bin(settings: &AppSettings, region: Region) -> &str {
    if region == Region::China {
        configured_cn_cli_bin(settings).unwrap_or(DEFAULT_CN_CLI_BIN)
    } else {
        &settings.cli_bin
    }
}

// 检查标准安装目录 `~/.qoder/bin/qodercli` 或 `~/.qoder-cn/bin/qoderclicn` 下的兜底可执行文件
fn default_home_cli_path(dot_dir: &str, bin_name: &str) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
    let candidate = home.join(dot_dir).join("bin").join(bin_name).join(exe_name);
    candidate.is_file().then_some(candidate)
}

/// 根据目标服务区域与工具设置解析应调用的 CLI 命令名或路径。
///
/// - 国内版（`Region::China`）：优先使用配置 `cn_cli_bin`，其次使用 `qoderclicn`（支持 PATH 与 `~/.qoder-cn` 兜底路径）；
/// - 国际版 / 自动（`Global` / `Auto`）：使用 `cli_bin`（默认 `qodercli`，支持 PATH 与 `~/.qoder` 兜底路径）。
pub fn resolve_cli_bin(settings: &AppSettings, region: Region) -> String {
    let configured = configured_cli_bin(settings, region);
    if region == Region::China {
        if configured_cn_cli_bin(settings).is_some() || locate_cli_binary(configured).is_some() {
            return configured.to_string();
        }
        if let Some(fallback) = default_home_cli_path(".qoder-cn", DEFAULT_CN_CLI_BIN) {
            return clean_path_display(&fallback);
        }
        return DEFAULT_CN_CLI_BIN.to_string();
    }

    if settings.cli_bin.trim() != "qodercli" || locate_cli_binary(&settings.cli_bin).is_some() {
        return settings.cli_bin.clone();
    }
    if let Some(fallback) = default_home_cli_path(".qoder", "qodercli") {
        return clean_path_display(&fallback);
    }
    settings.cli_bin.clone()
}

#[cfg(windows)]
fn is_windows_runnable_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "exe" | "com" | "cmd" | "bat"
            )
        })
}

fn pick_binary_candidate(candidates: &[PathBuf]) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(runnable) = candidates.iter().find(|p| is_windows_runnable_ext(p)) {
            return Some(runnable.clone());
        }
    }
    candidates.first().cloned()
}

// 构造外部命令。
//
// Windows 下 npm 等安装的 `.cmd` / `.bat` 包装脚本无法被 `CreateProcessW` 直接执行，必须借助
// `cmd.exe`。此处**不再**手工拼接 `cmd /C <bin> <args...>`：该写法会把参数交给 `cmd` 二次解析，
// 导致 `&` `|` `>` `<` `^` `%` 等元字符被解释为命令分隔符、重定向或变量展开（命令注入 / 写文件）。
//
// 当配置或默认命令为裸名称（如 `qodercli` / `mockbare`）且真实入口是 `.cmd`/`.bat` 时，先通过
// `locate_cli_binary` 解析出带扩展名的真实路径，再直接 `Command::new(resolved)`：Rust 标准库自
// CVE-2024-24576 修复起已内置批处理参数安全转义，并对含换行等无法安全表示的参数返回 `InvalidInput`。
fn build_command(cli_bin: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    let resolved = {
        let direct = Path::new(cli_bin);
        if direct.is_file() && is_windows_runnable_ext(direct) {
            direct.to_path_buf()
        } else {
            locate_cli_binary(cli_bin).unwrap_or_else(|| PathBuf::from(cli_bin))
        }
    };
    #[cfg(not(windows))]
    let resolved = PathBuf::from(cli_bin);

    let mut cmd = Command::new(resolved);
    cmd.args(args);
    cmd
}

// 为交互式启动（`qsw run`）施加跨区域 PAT 隔离：
// 先移除父进程继承来的双区域变量，再仅在确有令牌时注入目标区域变量。
//
// `token` 为 `None`（`--browser`）时两个变量都不存在，从而回退到本地浏览器登录态。
fn apply_run_token_env(cmd: &mut Command, region: Region, token: Option<&str>) {
    for key in ALL_ENV_TOKEN_KEYS {
        cmd.env_remove(key);
    }
    if let Some(tok) = token {
        cmd.env(region.env_token_key(), tok);
    }
}

// 为状态探测（`status -o json`）施加跨区域 PAT 隔离，三态语义见 [`query_qodercli_status`]。
fn apply_probe_token_env(
    cmd: &mut Command,
    region: Region,
    token_override: Option<Option<&str>>,
) {
    match token_override {
        // 继承当前进程环境：仍显式移除非目标区域变量，避免另一区域 PAT 干扰本次探测
        None => {
            for key in ALL_ENV_TOKEN_KEYS {
                if key != region.env_token_key() {
                    cmd.env_remove(key);
                }
            }
        }
        // 先清空双区域变量，再仅注入目标区域的指定 PAT
        Some(Some(tok)) => {
            for key in ALL_ENV_TOKEN_KEYS {
                cmd.env_remove(key);
            }
            cmd.env(region.env_token_key(), tok);
        }
        // 先清空双区域变量，使本次探测回退到本地浏览器认证
        Some(None) => {
            for key in ALL_ENV_TOKEN_KEYS {
                cmd.env_remove(key);
            }
        }
    }
}

/// 继承当前终端标准输入输出并交互式启动 `qodercli`/`qoderclicn`，按区域隔离注入或清除 PAT 令牌，并可选指定工作目录。
///
/// 仅当外部进程真正 `spawn()` 成功后才触发 `on_spawned` 回调（用于把工作目录记入 `recent_dirs`，
/// 避免命令不存在或参数无效导致启动失败时污染历史列表）。
pub fn run_qodercli<F>(
    cli_bin: &str,
    region: Region,
    token: Option<&str>,
    working_dir: Option<&Path>,
    extra_args: &[String],
    on_spawned: F,
) -> Result<i32>
where
    F: FnOnce(),
{
    let mut cmd = build_command(cli_bin, extra_args);
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    if let Some(dir) = working_dir {
        if !dir.exists() || !dir.is_dir() {
            bail!(
                "Working directory does not exist or is not a directory: {}",
                dir.display()
            );
        }
        cmd.current_dir(dir);
    }

    apply_run_token_env(&mut cmd, region, token);

    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::InvalidInput {
            anyhow::anyhow!(
                Language::effective().runner_err_invalid_batch_args(cli_bin, &err.to_string())
            )
        } else {
            anyhow::Error::new(err).context(format!(
                "Failed to launch '{cli_bin}'. Is it installed and on PATH?"
            ))
        }
    })?;
    on_spawned();
    let status = child
        .wait()
        .with_context(|| format!("Failed waiting for '{cli_bin}' process"))?;
    Ok(status.code().unwrap_or(1))
}

/// 调用 `qodercli status -o json` / `qoderclicn status -o json` 查询 CLI 当前认证状态。
///
/// `token_override` 为三态控制：
/// - `None`：继承当前进程环境（但显式移除非目标区域 PAT，保证跨区域隔离）；
/// - `Some(Some(tok))`：先清空双区域 PAT，再仅本次探测注入对应区域的指定 PAT；
/// - `Some(None)`：先清空双区域 PAT，以测试本地浏览器认证。
pub fn query_qodercli_status(
    cli_bin: &str,
    region: Region,
    token_override: Option<Option<&str>>,
) -> Result<Value> {
    let args = vec![
        "status".to_string(),
        "-o".to_string(),
        "json".to_string(),
    ];
    let mut cmd = build_command(cli_bin, &args);
    apply_probe_token_env(&mut cmd, region, token_override);

    let output = cmd
        .output()
        .with_context(|| format!("Failed to invoke '{cli_bin} status -o json'"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!(
            "{cli_bin} status exited with {}: {}",
            output.status,
            detail
        );
    }

    serde_json::from_str::<Value>(&stdout)
        .with_context(|| format!("Failed to parse JSON output from `{cli_bin} status -o json`"))
}

/// 查找 `cli_bin` 在本地文件系统或 `PATH` 中的实际可执行路径（用于 `qsw doctor` 诊断及裸命令名 `.cmd` 解析）。
pub fn locate_cli_binary(cli_bin: &str) -> Option<PathBuf> {
    let direct = PathBuf::from(cli_bin);
    #[cfg(windows)]
    {
        // Windows 若直接路径已是 `.exe`/`.cmd`/`.bat`/`.com` 则直接命中；
        // 若用户传入无扩展名路径，优先补全可执行后缀后再回退原文件
        if direct.is_file() && is_windows_runnable_ext(&direct) {
            return Some(direct);
        }
        if cli_bin.contains('\\') || cli_bin.contains('/') {
            for ext in ["exe", "com", "cmd", "bat"] {
                let with_ext = PathBuf::from(format!("{cli_bin}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
            return direct.is_file().then_some(direct);
        }
    }
    #[cfg(not(windows))]
    if direct.is_file() {
        return Some(direct);
    }

    let lookup_tool = if cfg!(windows) { "where.exe" } else { "which" };
    let out = Command::new(lookup_tool).arg(cli_bin).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let candidates: Vec<PathBuf> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect();
    pick_binary_candidate(&candidates)
}

/// 规范化用户输入的目录字符串：去除空白与外层成对引号，并展开前导 `~` 为用户主目录。
pub fn normalize_dir_input(raw: &str) -> PathBuf {
    let mut s = raw.trim();
    // 剥离 Windows 资源管理器“复制文件地址”带来的外层成对引号
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = s[1..s.len() - 1].trim();
    }

    if s == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    } else if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix(r"~\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }

    PathBuf::from(s)
}

/// 校验并解析工作目录输入，拒绝空路径、不存在路径及非目录文件，返回干净的展示路径。
pub fn validate_working_dir(raw: &str) -> Result<PathBuf> {
    let candidate = normalize_dir_input(raw);
    if candidate.as_os_str().is_empty() {
        bail!("Working directory path cannot be empty");
    }

    let abs = if candidate.is_relative() {
        std::env::current_dir()
            .context("Failed to resolve current working directory")?
            .join(candidate)
    } else {
        candidate
    };

    if !abs.exists() {
        bail!("Directory does not exist: {}", abs.display());
    }
    if !abs.is_dir() {
        bail!("Path is not a directory: {}", abs.display());
    }

    let resolved = fs::canonicalize(&abs).unwrap_or(abs);
    Ok(PathBuf::from(clean_path_display(&resolved)))
}

// 规范化路径用于精确比较两个目录是否相同（Windows 下忽略大小写）
fn normalize_for_compare(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = clean_path_display(&resolved);
    let trimmed = cleaned.trim_end_matches(['/', '\\']);
    let normalized = if trimmed.is_empty() {
        cleaned
    } else {
        trimmed.to_string()
    };
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// 推导启动 `qodercli` 时的默认建议目录。
///
/// 若当前终端工作目录与 `qsw` 安装目录不同，优先使用当前终端工作目录；
/// 若用户直接双击或从 `qsw` 安装目录启动，则优先回退到最近有效历史目录或用户主目录。
pub fn default_launch_dir(settings: &AppSettings) -> PathBuf {
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    let same_as_exe_dir = match (&cwd, &exe_dir) {
        (Some(c), Some(e)) => normalize_for_compare(c) == normalize_for_compare(e),
        _ => false,
    };

    if !same_as_exe_dir {
        if let Some(ref c) = cwd {
            if c.is_dir() {
                return PathBuf::from(clean_path_display(c));
            }
        }
    }

    for recent in &settings.recent_dirs {
        if let Ok(valid) = validate_working_dir(recent) {
            return valid;
        }
    }

    if let Some(home) = dirs::home_dir().filter(|h| h.is_dir()) {
        return PathBuf::from(clean_path_display(&home));
    }

    cwd.map(|c| PathBuf::from(clean_path_display(&c)))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 列出指定目录下的直接子目录（普通目录优先于 `.` 开头的隐藏目录，组内按名称大小写不敏感升序）。
pub fn list_subdirectories(dir: &Path) -> Result<(Vec<PathBuf>, bool)> {
    // 也限制扫描的文件数，避免只有文件的大目录长期占用阻塞线程。
    const MAX_ENTRIES_SCANNED: usize = 16_384;
    const MAX_DIRECTORIES: usize = 2_048;
    let mut directories = Vec::new();
    let mut truncated = false;
    let entries = fs::read_dir(dir)
        .with_context(|| format!("Failed to list directories in {}", dir.display()))?;
    for (index, item) in entries.enumerate() {
        if index == MAX_ENTRIES_SCANNED || directories.len() == MAX_DIRECTORIES {
            truncated = true;
            break;
        }
        let Ok(entry) = item else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()) {
            directories.push(entry.path());
        }
    }
    directories.sort_by_cached_key(|path| {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        (name.starts_with('.'), name.to_lowercase())
    });
    Ok((directories, truncated))
}

#[cfg(any(windows, test))]
fn drives_from_mask(mask: u32) -> Vec<PathBuf> {
    (0..26)
        .filter(|&index| mask & (1 << index) != 0)
        .map(|index| PathBuf::from(format!("{}:\\", (b'A' + index) as char)))
        .collect()
}

/// 返回 Windows 系统报告的逻辑盘符，无需探测各盘根目录。
#[cfg(windows)]
pub fn list_windows_drives() -> Result<Vec<PathBuf>> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(std::io::Error::last_os_error()).context("Failed to list logical drives");
    }
    Ok(drives_from_mask(mask))
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum NativePicker {
    Folder,
    ImportFile,
}

#[cfg(any(windows, target_os = "macos"))]
pub fn pick_directory_native(initial_dir: Option<&Path>, prompt: &str) -> Result<Option<PathBuf>> {
    pick_native(initial_dir, prompt, NativePicker::Folder)
}

#[cfg(any(windows, target_os = "macos"))]
pub fn pick_import_file_native(initial_dir: Option<&Path>, prompt: &str) -> Result<Option<PathBuf>> {
    pick_native(initial_dir, prompt, NativePicker::ImportFile)
}

/// 调起 Windows 文件或目录选择窗口。取消选择时返回 `Ok(None)`。
#[cfg(windows)]
fn pick_native(
    initial_dir: Option<&Path>,
    prompt: &str,
    picker: NativePicker,
) -> Result<Option<PathBuf>> {
    // 通过环境变量传参，避免路径或提示文本中的特殊字符引发 PowerShell 脚本注入或引号解析错误；
    // 构造离屏置顶宿主窗体使弹窗始终浮在终端窗口前方
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$initialDir = $env:QSW_PICK_INITIAL_DIR
$pickFile = $env:QSW_PICK_FILE -eq '1'
if ($pickFile) {
    $dlg = New-Object System.Windows.Forms.OpenFileDialog
    $dlg.Title = $env:QSW_PICK_PROMPT
    $dlg.Filter = 'Import files (*.txt;*.csv;*.json)|*.txt;*.csv;*.json|All files (*.*)|*.*'
    $dlg.CheckFileExists = $true
    $dlg.Multiselect = $false
    if ($initialDir) { $dlg.InitialDirectory = $initialDir }
} else {
    $dlg = New-Object System.Windows.Forms.FolderBrowserDialog
    $dlg.Description = $env:QSW_PICK_PROMPT
    $dlg.ShowNewFolderButton = $true
    if ($initialDir) { $dlg.SelectedPath = $initialDir }
}
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.StartPosition = 'Manual'
$owner.Location = New-Object System.Drawing.Point(-32000, -32000)
$owner.Size = New-Object System.Drawing.Size(1, 1)
$owner.ShowInTaskbar = $false
try {
    if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
        if ($pickFile) {
            [Console]::Out.Write($dlg.FileName)
        } else {
            [Console]::Out.Write($dlg.SelectedPath)
        }
    }
} finally {
    $dlg.Dispose()
    $owner.Dispose()
}
"#;

    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script]);
    cmd.env("QSW_PICK_PROMPT", prompt);
    cmd.env(
        "QSW_PICK_FILE",
        if picker == NativePicker::ImportFile { "1" } else { "0" },
    );
    if let Some(init) = initial_dir.filter(|p| p.is_dir()) {
        cmd.env("QSW_PICK_INITIAL_DIR", clean_path_display(init));
    } else {
        cmd.env_remove("QSW_PICK_INITIAL_DIR");
    }

    let output = cmd
        .output()
        .context("Failed to launch Windows picker via powershell.exe")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("Windows picker failed: {stderr}");
    }

    let selected = String::from_utf8_lossy(&output.stdout);
    let selected = match picker {
        NativePicker::Folder => selected.trim(),
        NativePicker::ImportFile => selected.as_ref(),
    };
    Ok((!selected.is_empty()).then(|| PathBuf::from(selected)))
}

/// 调起 macOS 文件或目录选择窗口并返回 POSIX 路径。
#[cfg(target_os = "macos")]
fn pick_native(
    initial_dir: Option<&Path>,
    prompt: &str,
    picker: NativePicker,
) -> Result<Option<PathBuf>> {
    let item = match picker {
        NativePicker::Folder => "folder",
        NativePicker::ImportFile => "file",
    };
    let mut cmd = Command::new("osascript");
    cmd.args([
        "-e",
        "on run argv",
        "-e",
        "set promptText to item 1 of argv",
        "-e",
        "if (count of argv) >= 2 then",
        "-e",
        "set initAlias to POSIX file (item 2 of argv)",
        "-e",
        &format!("return POSIX path of (choose {item} with prompt promptText default location initAlias)"),
        "-e",
        "else",
        "-e",
        &format!("return POSIX path of (choose {item} with prompt promptText)"),
        "-e",
        "end if",
        "-e",
        "end run",
        "--",
        prompt,
    ]);
    if let Some(init) = initial_dir.filter(|p| p.is_dir()) {
        cmd.arg(init);
    }

    let output = cmd
        .output()
        .context("Failed to launch macOS picker via osascript")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        // macOS AppleScript 用户取消错误码为 -128
        if stderr.contains("(-128)") || stderr.contains("User canceled") {
            return Ok(None);
        }
        bail!("macOS picker failed: {stderr}");
    }

    let selected = String::from_utf8_lossy(&output.stdout);
    let selected = match picker {
        NativePicker::Folder => selected.trim(),
        NativePicker::ImportFile => selected.strip_suffix('\n').unwrap_or(&selected),
    };
    let selected = match picker {
        NativePicker::Folder if selected.len() > 1 => selected.trim_end_matches('/'),
        _ => selected,
    };
    Ok((!selected.is_empty()).then(|| PathBuf::from(selected)))
}

/// 非 Windows / macOS 平台暂不支持原生文件夹选择器，提示改用路径输入或内置目录浏览器。
#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn pick_directory_native(_initial_dir: Option<&Path>, _prompt: &str) -> Result<Option<PathBuf>> {
    bail!("Native folder picker is only supported on Windows and macOS; please enter the path or use the built-in browser.")
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn pick_import_file_native(_initial_dir: Option<&Path>, _prompt: &str) -> Result<Option<PathBuf>> {
    bail!("Native file selection is only supported on Windows and macOS; please enter the path.")
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn normalize_dir_strips_quotes_and_expands_tilde() {
        assert_eq!(
            normalize_dir_input("  \"C:\\work\\my app\"  "),
            PathBuf::from(r"C:\work\my app")
        );
        assert_eq!(
            normalize_dir_input("'/tmp/demo'"),
            PathBuf::from("/tmp/demo")
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(normalize_dir_input("~"), home);
            assert_eq!(normalize_dir_input("~/projects"), home.join("projects"));
        }
    }

    #[test]
    fn validate_working_dir_accepts_dirs_and_rejects_files_or_missing() {
        let dir = tempdir().unwrap();
        let valid = validate_working_dir(&format!(" \"{}\"", dir.path().display())).unwrap();
        assert!(valid.is_dir());

        let file_path = dir.path().join("sample.txt");
        fs::write(&file_path, b"hi").unwrap();
        assert!(validate_working_dir(&file_path.to_string_lossy()).is_err());

        let missing = dir.path().join("nonexistent-subdir");
        assert!(validate_working_dir(&missing.to_string_lossy()).is_err());
        assert!(validate_working_dir("   ").is_err());
    }

    #[test]
    fn list_subdirectories_sorts_regular_before_hidden_and_ignores_files() {
        let dir = tempdir().unwrap();
        fs::create_dir(dir.path().join("zeta")).unwrap();
        fs::create_dir(dir.path().join("Alpha")).unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join("file.rs"), b"// file").unwrap();

        let (paths, truncated) = list_subdirectories(dir.path()).unwrap();
        assert!(!truncated);
        let names: Vec<String> = paths
            .into_iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(names, vec!["Alpha", "zeta", ".git"]);
    }

    #[test]
    fn list_subdirectories_stops_at_display_limit() {
        let dir = tempdir().unwrap();
        for index in 0..2_050 {
            fs::create_dir(dir.path().join(index.to_string())).unwrap();
        }
        let (paths, truncated) = list_subdirectories(dir.path()).unwrap();
        assert_eq!(paths.len(), 2_048);
        assert!(truncated);
        assert!(list_subdirectories(&dir.path().join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn list_subdirectories_follows_directory_symlinks_only() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        let target = dir.path().join("target");
        let file = dir.path().join("file");
        fs::create_dir(&target).unwrap();
        fs::write(&file, b"").unwrap();
        let dir_link = dir.path().join("dir-link");
        symlink(target, &dir_link).unwrap();
        symlink(file, dir.path().join("file-link")).unwrap();
        symlink("missing", dir.path().join("broken-link")).unwrap();
        let (paths, _) = list_subdirectories(dir.path()).unwrap();
        assert_eq!(paths, [dir_link, dir.path().join("target")]);
    }

    #[test]
    fn logical_drive_mask_uses_only_a_through_z() {
        assert!(drives_from_mask(0).is_empty());
        assert_eq!(
            drives_from_mask((1 << 0) | (1 << 2) | (1 << 25) | (1 << 26) | (1 << 31)),
            [
                PathBuf::from(r"A:\"),
                PathBuf::from(r"C:\"),
                PathBuf::from(r"Z:\")
            ],
        );
        assert_eq!(drives_from_mask(u32::MAX).len(), 26);
    }

    #[test]
    fn resolve_cli_bin_selects_qoderclicn_for_china_and_honors_override() {
        let mut settings = AppSettings::default();
        let cn_bin = resolve_cli_bin(&settings, Region::China);
        assert!(
            cn_bin.to_lowercase().contains("qoderclicn"),
            "expected qoderclicn for Region::China, got {cn_bin}"
        );

        let glb_bin = resolve_cli_bin(&settings, Region::Global);
        assert!(
            glb_bin.to_lowercase().contains("qodercli")
                && !glb_bin.to_lowercase().contains("qoderclicn"),
            "expected qodercli for Region::Global, got {glb_bin}"
        );

        settings.cn_cli_bin = Some(r"C:\custom\my-qodercn.exe".to_string());
        assert_eq!(
            resolve_cli_bin(&settings, Region::China),
            r"C:\custom\my-qodercn.exe"
        );
    }

    // === P2-1：Windows `.cmd` / `.bat` 参数不得被 `cmd` 二次解析 ===

    // 在临时目录生成一个把收到的参数与关键环境变量回显到 stdout 的 `.cmd` 探针脚本。
    //
    // 刻意使用与真实 npm shim（`qodercli.cmd`）完全相同的 `%*` 转发语义：真实 shim 把 `%*`
    // 原样交给 node，由 node 按命令行规则还原 argv。**不能**改用 `%~1` + `shift` 循环逐个回显，
    // 因为 `%~1` 会先剥离引号，使 `echo A1=[a&b]` 这一行被 cmd 再次解析（`&` 变命令分隔符），
    // 从而在探针内部制造出与被测代码无关的假失败。
    #[cfg(windows)]
    fn write_echo_probe_cmd(dir: &Path) -> PathBuf {
        let path = dir.join("echo-probe.cmd");
        let script = "@ECHO off\r\n\
echo ENV_GLB=[%QODER_PERSONAL_ACCESS_TOKEN%]\r\n\
echo ENV_CN=[%QODERCN_PERSONAL_ACCESS_TOKEN%]\r\n\
echo ARGS=[%*]\r\n";
        fs::write(&path, script).unwrap();
        path
    }

    // 按 Windows 命令行（MSVCRT）规则把 `%*` 还原为 argv 列表，用于断言参数原样送达。
    #[cfg(windows)]
    fn parse_cmdline_argv(raw: &str) -> Vec<String> {
        let mut argv = Vec::new();
        let mut current = String::new();
        let mut in_quotes = false;
        let mut started = false;
        let mut chars = raw.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    // 反斜杠仅在紧邻引号时才起转义作用，此处统计连续反斜杠
                    let mut slashes = 1;
                    while chars.peek() == Some(&'\\') {
                        chars.next();
                        slashes += 1;
                    }
                    if chars.peek() == Some(&'"') {
                        current.push_str(&"\\".repeat(slashes / 2));
                        if slashes % 2 == 1 {
                            current.push('"');
                            chars.next();
                        } else {
                            in_quotes = !in_quotes;
                            chars.next();
                        }
                    } else {
                        current.push_str(&"\\".repeat(slashes));
                    }
                    started = true;
                }
                '"' => {
                    in_quotes = !in_quotes;
                    started = true;
                }
                ' ' | '\t' if !in_quotes => {
                    if started {
                        argv.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                other => {
                    current.push(other);
                    started = true;
                }
            }
        }
        if started {
            argv.push(current);
        }
        argv
    }

    // 解析探针脚本输出中的 `ARGS=[...]` 行并还原为 argv
    #[cfg(windows)]
    fn parse_probe_args(stdout: &str) -> Vec<String> {
        let raw = stdout
            .lines()
            .find_map(|line| {
                let rest = line.strip_prefix("ARGS=[")?;
                let close = rest.rfind(']')?;
                Some(rest[..close].to_string())
            })
            .expect("probe output must contain an ARGS=[...] line");
        parse_cmdline_argv(&raw)
    }

    // 解析探针脚本输出中的 `ENV_GLB=[...]` / `ENV_CN=[...]` 行
    #[cfg(windows)]
    fn parse_probe_env(stdout: &str, tag: &str) -> Option<String> {
        let prefix = format!("{tag}=[");
        stdout.lines().find_map(|line| {
            let rest = line.strip_prefix(&prefix)?;
            let close = rest.rfind(']')?;
            Some(rest[..close].to_string())
        })
    }

    /// P2-1 回归：`&` `|` `>` `^` `%` 与含空格参数必须原样送达 `.cmd` 包装脚本，
    /// 且不得因 `>` 重定向在当前目录产生 `y` 文件。
    #[cfg(windows)]
    #[test]
    fn windows_cmd_wrapper_receives_metacharacters_verbatim() {
        let dir = tempdir().unwrap();
        let probe = write_echo_probe_cmd(dir.path());
        // 探针的 current_dir 指向临时目录：若 `>` 被 cmd 解释为重定向，文件会落在该目录
        let run_cwd = dir.path().join("cwd");
        fs::create_dir_all(&run_cwd).unwrap();

        let args: Vec<String> = vec![
            "--prompt".to_string(),
            "a&b".to_string(),
            "--prompt".to_string(),
            "a|b".to_string(),
            "--out".to_string(),
            "x>y".to_string(),
            "--caret".to_string(),
            "a^b".to_string(),
            "--pct".to_string(),
            "100%PATH%".to_string(),
            "--sp".to_string(),
            "sp ace".to_string(),
        ];

        let mut cmd = build_command(&probe.to_string_lossy(), &args);
        cmd.current_dir(&run_cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = cmd.output().expect("failed to spawn .cmd probe");
        let stdout = String::from_utf8_lossy(&out.stdout).replace('\r', "");

        assert_eq!(
            parse_probe_args(&stdout),
            args,
            "arguments must reach the .cmd wrapper verbatim; stdout was:\n{stdout}"
        );

        // `x>y` 中的 `>` 绝不能被 cmd 当作重定向写文件
        let leaked: Vec<String> = fs::read_dir(&run_cwd)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leaked.is_empty(),
            "metacharacters must not create files via redirection, found: {leaked:?}"
        );
    }

    // === P1-1：跨区域 PAT 隔离 ===

    // 用探针脚本验证子进程实际看到的环境变量。
    //
    // 父进程被显式注入双区域 PAT（模拟用户终端同时残留两个区域变量），
    // 以确保修复不是依赖「父进程本来就没有另一个区域变量」这一侥幸前提。
    //
    // 关键：隔离逻辑通过调用生产代码 [`apply_run_token_env`] 施加，而非在测试里复写一份，
    // 否则测试无法真正约束实现。
    #[cfg(windows)]
    fn probe_child_env(
        probe: &Path,
        region: Region,
        token: Option<&str>,
        parent_glb: &str,
        parent_cn: &str,
    ) -> (Option<String>, Option<String>) {
        let mut cmd = build_command(&probe.to_string_lossy(), &[]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 模拟父进程环境：两个区域变量都存在
        cmd.env(ALL_ENV_TOKEN_KEYS[0], parent_glb);
        cmd.env(ALL_ENV_TOKEN_KEYS[1], parent_cn);

        apply_run_token_env(&mut cmd, region, token);

        let out = cmd.output().expect("failed to spawn env probe");
        let stdout = String::from_utf8_lossy(&out.stdout).replace('\r', "");
        (
            parse_probe_env(&stdout, "ENV_GLB"),
            parse_probe_env(&stdout, "ENV_CN"),
        )
    }

    /// P1-1 回归：父进程同时存在双区域 PAT 时，目标区域子进程只应看到本区域 PAT，
    /// 另一区域变量必须不存在；`--browser`（token 为 None）下两个变量都不存在。
    #[cfg(windows)]
    #[test]
    fn run_qodercli_isolates_cross_region_pat_in_child() {
        let dir = tempdir().unwrap();
        let probe = write_echo_probe_cmd(dir.path());

        // 国际版账号：只注入 QODER_PERSONAL_ACCESS_TOKEN，国内版变量必须消失
        let (glb, cn) = probe_child_env(
            &probe,
            Region::Global,
            Some("pt-global-target"),
            "pt-global-parent",
            "pt-cn-parent",
        );
        assert_eq!(glb.as_deref(), Some("pt-global-target"));
        assert_eq!(cn.as_deref(), Some(""), "CN PAT must be absent for GLB run");

        // 国内版账号：只注入 QODERCN_PERSONAL_ACCESS_TOKEN，国际版变量必须消失
        let (glb, cn) = probe_child_env(
            &probe,
            Region::China,
            Some("pt-cn-target"),
            "pt-global-parent",
            "pt-cn-parent",
        );
        assert_eq!(cn.as_deref(), Some("pt-cn-target"));
        assert_eq!(glb.as_deref(), Some(""), "GLB PAT must be absent for CN run");

        // `--browser` 模式：两个变量都必须不存在，回退到本地浏览器登录态
        let (glb, cn) = probe_child_env(
            &probe,
            Region::Global,
            None,
            "pt-global-parent",
            "pt-cn-parent",
        );
        assert_eq!(glb.as_deref(), Some(""), "GLB PAT must be absent in --browser");
        assert_eq!(cn.as_deref(), Some(""), "CN PAT must be absent in --browser");
    }

    /// P1-1 回归：`query_qodercli_status` 三态覆盖都必须隔离另一区域 PAT。
    #[cfg(windows)]
    #[test]
    fn query_status_token_override_isolates_cross_region_pat() {
        let dir = tempdir().unwrap();
        let probe = write_echo_probe_cmd(dir.path());
        let probe_str = probe.to_string_lossy().to_string();

        // 统一走生产代码 apply_probe_token_env，父进程双区域变量都存在
        let probe_with = |region: Region, token_override: Option<Option<&str>>| {
            let mut cmd = build_command(&probe_str, &[]);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            cmd.env(ALL_ENV_TOKEN_KEYS[0], "pt-global-parent");
            cmd.env(ALL_ENV_TOKEN_KEYS[1], "pt-cn-parent");
            apply_probe_token_env(&mut cmd, region, token_override);
            let out = cmd.output().expect("failed to spawn env probe");
            String::from_utf8_lossy(&out.stdout).replace('\r', "")
        };

        // Some(Some(tok))：清空双变量后仅注入目标区域
        let stdout = probe_with(Region::China, Some(Some("pt-cn-probe")));
        assert_eq!(
            parse_probe_env(&stdout, "ENV_CN").as_deref(),
            Some("pt-cn-probe")
        );
        assert_eq!(parse_probe_env(&stdout, "ENV_GLB").as_deref(), Some(""));

        // Some(None)：两个变量都必须被清空
        let stdout = probe_with(Region::China, Some(None));
        assert_eq!(parse_probe_env(&stdout, "ENV_GLB").as_deref(), Some(""));
        assert_eq!(parse_probe_env(&stdout, "ENV_CN").as_deref(), Some(""));

        // None（继承）：目标区域变量保留，非目标区域变量必须被显式移除
        let stdout = probe_with(Region::Global, None);
        assert_eq!(
            parse_probe_env(&stdout, "ENV_GLB").as_deref(),
            Some("pt-global-parent")
        );
        assert_eq!(
            parse_probe_env(&stdout, "ENV_CN").as_deref(),
            Some(""),
            "non-target region PAT must be removed even when inheriting"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_pick_binary_candidate_prefers_cmd_over_extensionless_shim() {
        let shim_and_cmd = vec![
            PathBuf::from(r"C:\npm\qodercli"),
            PathBuf::from(r"C:\npm\qodercli.cmd"),
        ];
        assert_eq!(
            pick_binary_candidate(&shim_and_cmd),
            Some(PathBuf::from(r"C:\npm\qodercli.cmd"))
        );

        let exe_and_cmd = vec![
            PathBuf::from(r"C:\qoder\qodercli.exe"),
            PathBuf::from(r"C:\npm\qodercli.cmd"),
        ];
        assert_eq!(
            pick_binary_candidate(&exe_and_cmd),
            Some(PathBuf::from(r"C:\qoder\qodercli.exe"))
        );

        let direct_path_dir = tempdir().unwrap();
        let shim_file = direct_path_dir.path().join("mocktool");
        let cmd_file = direct_path_dir.path().join("mocktool.cmd");
        fs::write(&shim_file, "#!/bin/sh\n").unwrap();
        fs::write(&cmd_file, "@ECHO off\r\n").unwrap();
        assert_eq!(
            locate_cli_binary(&shim_file.to_string_lossy()),
            Some(cmd_file)
        );
    }

    #[cfg(windows)]
    #[test]
    fn run_qodercli_on_spawned_fires_only_on_success_and_reports_invalid_batch_args() {
        let dir = tempdir().unwrap();
        let probe = write_echo_probe_cmd(dir.path());
        let probe_str = probe.to_string_lossy().to_string();

        // 1. 不存在的命令 -> 失败且不触发 on_spawned
        let mut spawned_missing = false;
        let missing_res = run_qodercli(
            "definitely-missing-qsw-runner-binary",
            Region::Global,
            None,
            Some(dir.path()),
            &[],
            || spawned_missing = true,
        );
        assert!(missing_res.is_err());
        assert!(!spawned_missing, "on_spawned must not fire when spawn fails");

        // 2. 含换行的批处理参数 -> 明确提示批处理控制字符错误，不提示检查 PATH，且不触发 on_spawned
        let mut spawned_invalid = false;
        let bad_args = vec!["--msg".to_string(), "line1\nline2".to_string()];
        let bad_res = run_qodercli(
            &probe_str,
            Region::Global,
            None,
            Some(dir.path()),
            &bad_args,
            || spawned_invalid = true,
        );
        let bad_err = bad_res.expect_err("newline arg must fail").to_string();
        assert!(!spawned_invalid, "on_spawned must not fire on InvalidInput");
        assert!(
            !bad_err.contains("Is it installed and on PATH?"),
            "unexpected PATH hint on InvalidInput: {bad_err}"
        );
        assert!(
            bad_err.contains("批处理") || bad_err.contains("batch script"),
            "expected localized batch args error, got: {bad_err}"
        );

        // 3. 合法 `.cmd` 脚本 -> 返回 0 且触发 on_spawned
        let mut spawned_ok = false;
        let ok_res = run_qodercli(
            &probe_str,
            Region::Global,
            Some("pt-ok"),
            Some(dir.path()),
            &["--ok".to_string()],
            || spawned_ok = true,
        );
        assert_eq!(ok_res.unwrap(), 0);
        assert!(spawned_ok, "on_spawned must fire when CLI actually spawns");
    }
}
