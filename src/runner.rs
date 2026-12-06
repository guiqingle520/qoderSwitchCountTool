//! `qodercli` 外部进程调度与状态探针模块。
//!
//! 负责按服务区域解析 `qodercli` 可执行文件路径、在隔离作用域内注入或清除
//! `QODER_PERSONAL_ACCESS_TOKEN` 启动子进程，以及调用 `qodercli status -o json` 校验登录态。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::env_switch::ENV_TOKEN_KEY;
use crate::models::{clean_path_display, AppSettings, Region};

/// 根据目标服务区域与工具设置解析应调用的 `qodercli` 命令名或路径（国内版优先使用 `cn_cli_bin`）。
pub fn resolve_cli_bin(settings: &AppSettings, region: Region) -> String {
    if region == Region::China {
        if let Some(cn_bin) = settings
            .cn_cli_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return cn_bin.to_string();
        }
    }
    settings.cli_bin.clone()
}

// 构造外部命令；Windows 下 npm 等安装的 `.cmd`/`.bat` 包装脚本必须通过 `cmd /C` 调用才能正常执行
fn build_command(cli_bin: &str, args: &[String]) -> Command {
    let lower = cli_bin.to_lowercase();
    if cfg!(windows) && (lower.ends_with(".cmd") || lower.ends_with(".bat")) {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(cli_bin).args(args);
        cmd
    } else {
        let mut cmd = Command::new(cli_bin);
        cmd.args(args);
        cmd
    }
}

/// 继承当前终端标准输入输出并交互式启动 `qodercli`，仅对本次子进程作用域覆盖或清除 PAT 令牌，并可选指定工作目录。
pub fn run_qodercli(
    cli_bin: &str,
    token: Option<&str>,
    working_dir: Option<&Path>,
    extra_args: &[String],
) -> Result<i32> {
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

    match token {
        Some(tok) => {
            // 仅对子进程注入指定账号 PAT，不影响外部全局环境
            cmd.env(ENV_TOKEN_KEY, tok);
        }
        None => {
            // 显式移除 PAT，使本次运行回退到 `~/.qoder` 本地浏览器登录态
            cmd.env_remove(ENV_TOKEN_KEY);
        }
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to launch '{cli_bin}'. Is it installed and on PATH?"))?;
    let status = child
        .wait()
        .with_context(|| format!("Failed waiting for '{cli_bin}' process"))?;
    Ok(status.code().unwrap_or(1))
}

/// 调用 `qodercli status -o json` 查询 CLI 当前认证状态。
///
/// `token_override` 为三态控制：
/// - `None`：继承当前进程环境；
/// - `Some(Some(tok))`：仅本次探测注入指定 PAT；
/// - `Some(None)`：仅本次探测移除 PAT 以测试本地浏览器认证。
pub fn query_qodercli_status(
    cli_bin: &str,
    token_override: Option<Option<&str>>,
) -> Result<Value> {
    let args = vec![
        "status".to_string(),
        "-o".to_string(),
        "json".to_string(),
    ];
    let mut cmd = build_command(cli_bin, &args);
    match token_override {
        None => {}
        Some(Some(tok)) => {
            cmd.env(ENV_TOKEN_KEY, tok);
        }
        Some(None) => {
            cmd.env_remove(ENV_TOKEN_KEY);
        }
    }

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

/// 查找 `cli_bin` 在本地文件系统或 `PATH` 中的实际可执行路径（用于 `qsw doctor` 诊断）。
pub fn locate_cli_binary(cli_bin: &str) -> Option<PathBuf> {
    // 若用户配置了直接文件路径且存在，则优先直接返回
    let direct = PathBuf::from(cli_bin);
    if direct.is_file() {
        return Some(direct);
    }

    let lookup_tool = if cfg!(windows) { "where.exe" } else { "which" };
    let out = Command::new(lookup_tool).arg(cli_bin).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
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
pub fn list_subdirectories(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs_list: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();

    dirs_list.sort_by(|a, b| {
        let a_name = a
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let b_name = b
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let a_dot = a_name.starts_with('.');
        let b_dot = b_name.starts_with('.');
        a_dot
            .cmp(&b_dot)
            .then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase()))
    });
    dirs_list
}

/// 返回 Windows 下所有可用的磁盘根目录（非 Windows 平台返回根目录 `/`）。
pub fn list_windows_drives() -> Vec<PathBuf> {
    if cfg!(windows) {
        (b'A'..=b'Z')
            .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
            .filter(|p| p.exists())
            .collect()
    } else {
        vec![PathBuf::from("/")]
    }
}

/// 调起系统原生文件夹选择对话框并返回选中路径（用户取消时返回 `Ok(None)`）。
#[cfg(windows)]
pub fn pick_directory_native(initial_dir: Option<&Path>, prompt: &str) -> Result<Option<PathBuf>> {
    // 通过环境变量传参，避免路径或提示文本中的特殊字符引发 PowerShell 脚本注入或引号解析错误；
    // 构造离屏置顶宿主窗体使弹窗始终浮在终端窗口前方
    let script = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = $env:QSW_PICK_PROMPT
$dlg.ShowNewFolderButton = $true
if (-not [string]::IsNullOrWhiteSpace($env:QSW_PICK_INITIAL_DIR) -and (Test-Path -LiteralPath $env:QSW_PICK_INITIAL_DIR)) {
    $dlg.SelectedPath = $env:QSW_PICK_INITIAL_DIR
}
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.StartPosition = 'Manual'
$owner.Location = New-Object System.Drawing.Point(-32000, -32000)
$owner.Size = New-Object System.Drawing.Size(1, 1)
$owner.ShowInTaskbar = $false
$res = $dlg.ShowDialog($owner)
$owner.Dispose()
if ($res -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.Write($dlg.SelectedPath)
}
"#;

    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script]);
    cmd.env("QSW_PICK_PROMPT", prompt);
    if let Some(init) = initial_dir.filter(|p| p.is_dir()) {
        cmd.env("QSW_PICK_INITIAL_DIR", clean_path_display(init));
    } else {
        cmd.env_remove("QSW_PICK_INITIAL_DIR");
    }

    let output = cmd
        .output()
        .context("Failed to launch Windows folder picker via powershell.exe")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("Windows folder picker failed: {stderr}");
    }

    let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if selected.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(selected)))
    }
}

/// 调起 macOS 系统原生文件夹选择对话框并返回 POSIX 路径（用户取消时返回 `Ok(None)`）。
#[cfg(target_os = "macos")]
pub fn pick_directory_native(initial_dir: Option<&Path>, prompt: &str) -> Result<Option<PathBuf>> {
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
        "return POSIX path of (choose folder with prompt promptText default location initAlias)",
        "-e",
        "else",
        "-e",
        "return POSIX path of (choose folder with prompt promptText)",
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
        .context("Failed to launch macOS folder picker via osascript")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        // macOS AppleScript 用户取消错误码为 -128
        if stderr.contains("(-128)") || stderr.contains("User canceled") {
            return Ok(None);
        }
        bail!("macOS folder picker failed: {stderr}");
    }

    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return Ok(None);
    }
    let trimmed = if raw.len() > 1 {
        raw.trim_end_matches('/')
    } else {
        raw.as_str()
    };
    Ok(Some(PathBuf::from(trimmed)))
}

/// 非 Windows / macOS 平台暂不支持原生文件夹选择器，提示改用路径输入或内置目录浏览器。
#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn pick_directory_native(_initial_dir: Option<&Path>, _prompt: &str) -> Result<Option<PathBuf>> {
    bail!("Native folder picker is only supported on Windows and macOS; please enter the path or use the built-in browser.")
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

        let names: Vec<String> = list_subdirectories(dir.path())
            .into_iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(names, vec!["Alpha", "zeta", ".git"]);
    }
}
