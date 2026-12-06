//! 跨平台环境变量与 Shell 集成模块。
//!
//! 负责读取/写入进程级与 Windows User 级 `QODER_PERSONAL_ACCESS_TOKEN`（`HKCU\Environment`），
//! 生成各 Shell 生效片段，以及幂等地将同步包装函数安装到 PowerShell Profile。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;

/// Qoder CLI 读取个人访问令牌所使用的环境变量名。
pub const ENV_TOKEN_KEY: &str = "QODER_PERSONAL_ACCESS_TOKEN";

// PowerShell/Bash Profile 中用于定位并幂等更新 `qsw` 包装块的起止标记
const MARKER_START: &str = "# >>> qsw initialize >>>";
const MARKER_END: &str = "# <<< qsw initialize <<<";

/// 支持生成环境变量片段和初始化脚本的目标 Shell 类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    // Windows PowerShell / PowerShell Core
    #[value(name = "powershell", alias = "pwsh", alias = "ps")]
    PowerShell,
    // Windows 命令提示符
    #[value(name = "cmd")]
    Cmd,
    // POSIX 类 Shell（bash / zsh / sh）
    #[value(name = "bash", alias = "zsh", alias = "sh")]
    Bash,
}

impl Default for ShellKind {
    // Windows 默认生成 PowerShell 语法，其他平台默认 Bash 语法
    fn default() -> Self {
        if cfg!(windows) {
            ShellKind::PowerShell
        } else {
            ShellKind::Bash
        }
    }
}

/// 读取当前进程环境变量中的 PAT 令牌（为空或仅空白字符时视作未设置）。
pub fn read_process_token() -> Option<String> {
    std::env::var(ENV_TOKEN_KEY)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 从 Windows 注册表 `HKCU\Environment` 读取持久化保存的 User 级令牌。
#[cfg(windows)]
pub fn read_user_persistent_token() -> Result<Option<String>> {
    use std::io::ErrorKind;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let env_key = match hkcu.open_subkey("Environment") {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Failed to open HKCU\\Environment"),
    };

    match env_key.get_value::<String, _>(ENV_TOKEN_KEY) {
        Ok(val) => {
            let trimmed = val.trim().to_string();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Failed reading {ENV_TOKEN_KEY} from registry")),
    }
}

/// 非 Windows 平台无 User 级注册表持久化，统一返回 `Ok(None)`。
#[cfg(not(windows))]
pub fn read_user_persistent_token() -> Result<Option<String>> {
    Ok(None)
}

/// 将令牌持久化写入 Windows User 级环境变量（`HKCU\Environment`）并广播系统环境变更通知。
#[cfg(windows)]
pub fn set_user_persistent_token(token: &str) -> Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (env_key, _) = hkcu
        .create_subkey("Environment")
        .context("Failed to open/create HKCU\\Environment")?;

    env_key
        .set_value(ENV_TOKEN_KEY, &token)
        .with_context(|| format!("Failed to write {ENV_TOKEN_KEY} to HKCU\\Environment"))?;

    broadcast_env_change();
    Ok(())
}

/// 非 Windows 平台不支持写入 Windows 注册表，提示改用 `qsw env` 在当前 Shell 生效。
#[cfg(not(windows))]
pub fn set_user_persistent_token(_token: &str) -> Result<()> {
    anyhow::bail!("Windows Registry persistence is only available on Windows; use `qsw env` instead")
}

/// 从 Windows User 级环境变量（`HKCU\Environment`）删除 `QODER_PERSONAL_ACCESS_TOKEN` 并广播通知。
#[cfg(windows)]
pub fn clear_user_persistent_token() -> Result<()> {
    use std::io::ErrorKind;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let env_key = match hkcu.open_subkey_with_flags("Environment", KEY_QUERY_VALUE | KEY_SET_VALUE)
    {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("Failed to open HKCU\\Environment for deletion"),
    };

    match env_key.delete_value(ENV_TOKEN_KEY) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("Failed deleting {ENV_TOKEN_KEY} from registry"))
        }
    }

    broadcast_env_change();
    Ok(())
}

/// 非 Windows 平台无 User 级注册表项需要清理，直接返回成功。
#[cfg(not(windows))]
pub fn clear_user_persistent_token() -> Result<()> {
    Ok(())
}

// 向顶层窗口广播 `WM_SETTINGCHANGE("Environment")`，使 Explorer 与新开进程即时感知环境变量更新。
// 使用 `SMTO_ABORTIFHUNG` 与 2000ms 超时防止遇到未响应的桌面窗口时卡死。
#[cfg(windows)]
fn broadcast_env_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    let wide: Vec<u16> = "Environment\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            2000,
            std::ptr::null_mut(),
        );
    }
}

/// 生成用于在当前 Shell 会话中设置或清除 `QODER_PERSONAL_ACCESS_TOKEN` 的命令片段。
pub fn format_env_snippet(token: Option<&str>, shell: ShellKind) -> String {
    match (shell, token) {
        (ShellKind::PowerShell, Some(tok)) => {
            // PowerShell 单引号字符串内通过双写单引号进行转义
            let escaped = tok.replace('\'', "''");
            format!("$env:{ENV_TOKEN_KEY} = '{escaped}'")
        }
        (ShellKind::PowerShell, None) => {
            format!("Remove-Item Env:{ENV_TOKEN_KEY} -ErrorAction SilentlyContinue")
        }
        // Windows CMD 会把 `set VAR="..."` 中的双引号作为变量值本身的一部分，因此严禁加引号
        (ShellKind::Cmd, Some(tok)) => format!("set {ENV_TOKEN_KEY}={tok}"),
        (ShellKind::Cmd, None) => format!("set {ENV_TOKEN_KEY}="),
        (ShellKind::Bash, Some(tok)) => {
            // Bash 单引号字符串内通过 `'"'"'` 安全拼出单引号字符
            let escaped = tok.replace('\'', "'\"'\"'");
            format!("export {ENV_TOKEN_KEY}='{escaped}'")
        }
        (ShellKind::Bash, None) => format!("unset {ENV_TOKEN_KEY}"),
    }
}

/// 为 `qsw init <shell>` 生成对应 Shell 的集成脚本或引导提示。
pub fn init_script(shell: ShellKind, exe_path: &Path) -> String {
    let exe_str = exe_path.to_string_lossy();
    match shell {
        ShellKind::PowerShell => powershell_init_script(exe_path),
        ShellKind::Bash => {
            let escaped = exe_str.replace('\'', "'\"'\"'");
            format!(
                r#"{MARKER_START}
qsw() {{
    '{escaped}' "$@"
    local code=$?
    return $code
}}
{MARKER_END}"#
            )
        }
        ShellKind::Cmd => {
            format!(
                "@echo off\r\nREM Run `for /f \"delims=\" %i in ('\"{exe_str}\" env ^<name^> --shell cmd') do %i` to apply into current CMD session."
            )
        }
    }
}

/// 生成 PowerShell 包装函数：执行 `qsw` 后回读 User 级环境变量并同步到当前会话，同时保留原始退出码。
pub fn powershell_init_script(exe_path: &Path) -> String {
    // 由于子进程无法直接修改父终端进程的环境变量，通过包装函数在每次命令结束后同步 `$env:`
    let escaped = exe_path.to_string_lossy().replace('\'', "''");
    format!(
        r#"{MARKER_START}
function qsw {{
    & '{escaped}' @args
    $__qsw_code = $LASTEXITCODE
    $__qsw_user_tok = [Environment]::GetEnvironmentVariable('{ENV_TOKEN_KEY}', 'User')
    if ([string]::IsNullOrEmpty($__qsw_user_tok)) {{
        Remove-Item Env:{ENV_TOKEN_KEY} -ErrorAction SilentlyContinue
    }} else {{
        $env:{ENV_TOKEN_KEY} = $__qsw_user_tok
    }}
    $global:LASTEXITCODE = $__qsw_code
}}
{MARKER_END}"#
    )
}

/// 基于起止标记注释，在配置文件内容中幂等地插入或替换 `qsw` 初始化代码块。
pub fn upsert_marked_block(existing: &str, block: &str) -> String {
    if let Some(start_idx) = existing.find(MARKER_START) {
        if let Some(end_rel) = existing[start_idx..].find(MARKER_END) {
            let end_idx = start_idx + end_rel + MARKER_END.len();
            let before = existing[..start_idx].trim_end_matches(['\r', '\n']);
            let after = existing[end_idx..].trim_start_matches(['\r', '\n']);
            let mut out = String::new();
            if !before.is_empty() {
                out.push_str(before);
                out.push_str("\r\n\r\n");
            }
            out.push_str(block);
            if !after.is_empty() {
                out.push_str("\r\n\r\n");
                out.push_str(after);
            }
            out.push_str("\r\n");
            return out;
        }
    }

    let trimmed = existing.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        format!("{block}\r\n")
    } else {
        format!("{trimmed}\r\n\r\n{block}\r\n")
    }
}

/// 将 PowerShell `qsw` 同步包装块安装到用户的 PowerShell Profile 文件中（自动探测 PS 5.1 与 PS 7+）。
pub fn install_powershell_profile(
    exe_path: &Path,
    profile_override: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let block = powershell_init_script(exe_path);

    let targets = if let Some(custom) = profile_override {
        vec![custom.to_path_buf()]
    } else {
        // 未显式指定路径时，自动检查 WindowsPowerShell (5.1) 与 PowerShell (7+) 的 Profile 位置
        let docs = dirs::document_dir()
            .context("Unable to determine user Documents directory for PowerShell profile")?;
        let ps5 = docs
            .join("WindowsPowerShell")
            .join("Microsoft.PowerShell_profile.ps1");
        let ps7 = docs
            .join("PowerShell")
            .join("Microsoft.PowerShell_profile.ps1");

        let mut list = Vec::new();
        if ps5.exists() {
            list.push(ps5.clone());
        }
        if ps7.exists() || ps7.parent().is_some_and(Path::exists) {
            list.push(ps7);
        }
        // 两者均不存在时默认创建 WindowsPowerShell 5.1 Profile
        if list.is_empty() {
            list.push(ps5);
        }
        list
    };

    for path in &targets {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create PowerShell profile directory {}",
                    parent.display()
                )
            })?;
        }
        let existing = if path.exists() {
            fs::read_to_string(path)
                .with_context(|| format!("Failed to read profile {}", path.display()))?
        } else {
            String::new()
        };
        let updated = upsert_marked_block(&existing, &block);
        fs::write(path, updated.as_bytes())
            .with_context(|| format!("Failed to write profile {}", path.display()))?;
    }

    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_snippet_formatting_follows_shell_rules() {
        assert_eq!(
            format_env_snippet(Some("pt-abc'123"), ShellKind::PowerShell),
            "$env:QODER_PERSONAL_ACCESS_TOKEN = 'pt-abc''123'"
        );
        assert_eq!(
            format_env_snippet(None, ShellKind::PowerShell),
            "Remove-Item Env:QODER_PERSONAL_ACCESS_TOKEN -ErrorAction SilentlyContinue"
        );
        // CMD must never wrap value in double quotes
        assert_eq!(
            format_env_snippet(Some("pt-abc-123"), ShellKind::Cmd),
            "set QODER_PERSONAL_ACCESS_TOKEN=pt-abc-123"
        );
        assert_eq!(
            format_env_snippet(None, ShellKind::Cmd),
            "set QODER_PERSONAL_ACCESS_TOKEN="
        );
        assert_eq!(
            format_env_snippet(Some("pt-abc-123"), ShellKind::Bash),
            "export QODER_PERSONAL_ACCESS_TOKEN='pt-abc-123'"
        );
        assert_eq!(
            format_env_snippet(None, ShellKind::Bash),
            "unset QODER_PERSONAL_ACCESS_TOKEN"
        );
    }

    #[test]
    fn upsert_marked_block_is_idempotent() {
        let block = powershell_init_script(Path::new(r"C:\Users\WIN10\.cargo\bin\qsw.exe"));
        let initial = "# existing profile\r\nSet-Alias ll Get-ChildItem\r\n";
        let once = upsert_marked_block(initial, &block);
        let twice = upsert_marked_block(&once, &block);
        assert_eq!(once, twice);
        assert!(once.contains("Set-Alias ll Get-ChildItem"));
        assert!(once.contains("function qsw"));
    }
}
