//! 跨平台环境变量与 Shell 集成模块。
//!
//! 负责读取/写入进程级与 Windows User 级 `QODER_PERSONAL_ACCESS_TOKEN`（国际版）及
//! `QODERCN_PERSONAL_ACCESS_TOKEN`（国内版），生成各 Shell 生效片段，
//! 以及幂等地将双变量同步包装函数安装到 PowerShell Profile。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;

use crate::models::{EnvTokenSet, Region, RegionScope};

/// Qoder 国际版 CLI 读取个人访问令牌所使用的环境变量名。
pub const ENV_TOKEN_KEY: &str = "QODER_PERSONAL_ACCESS_TOKEN";

/// Qoder 国内版 CLI（`qoderclicn`）读取个人访问令牌所使用的环境变量名。
pub const ENV_CN_TOKEN_KEY: &str = "QODERCN_PERSONAL_ACCESS_TOKEN";

/// 所有需要维护的双区域 PAT 环境变量名列表。
pub const ALL_ENV_TOKEN_KEYS: [&str; 2] = [ENV_TOKEN_KEY, ENV_CN_TOKEN_KEY];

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

// 读取当前进程中指定环境变量名的非空令牌
fn read_process_var(env_key: &str) -> Option<String> {
    std::env::var(env_key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 同时读取当前进程环境变量中的国际版与国内版 PAT 令牌。
pub fn read_process_tokens() -> EnvTokenSet {
    EnvTokenSet {
        global: read_process_var(ENV_TOKEN_KEY),
        china: read_process_var(ENV_CN_TOKEN_KEY),
    }
}

#[cfg(windows)]
fn read_registry_var(env_key_handle: &winreg::RegKey, var_name: &str) -> Result<Option<String>> {
    use std::io::ErrorKind;
    match env_key_handle.get_value::<String, _>(var_name) {
        Ok(val) => {
            let trimmed = val.trim().to_string();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Failed reading {var_name} from registry")),
    }
}

/// 从 Windows 注册表 `HKCU\Environment` 读取持久化保存的双区域 User 级令牌。
#[cfg(windows)]
pub fn read_user_persistent_tokens() -> Result<EnvTokenSet> {
    use std::io::ErrorKind;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let env_key = match hkcu.open_subkey("Environment") {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(EnvTokenSet::default()),
        Err(e) => return Err(e).context("Failed to open HKCU\\Environment"),
    };

    Ok(EnvTokenSet {
        global: read_registry_var(&env_key, ENV_TOKEN_KEY)?,
        china: read_registry_var(&env_key, ENV_CN_TOKEN_KEY)?,
    })
}

/// 非 Windows 平台无 User 级注册表持久化，统一返回空集合。
#[cfg(not(windows))]
pub fn read_user_persistent_tokens() -> Result<EnvTokenSet> {
    Ok(EnvTokenSet::default())
}

/// 按账号区域将令牌持久化写入对应 Windows User 级环境变量并广播变更通知。
pub fn set_user_persistent_token_for(region: Region, token: &str) -> Result<()> {
    write_user_persistent_token_for(region, token)?;
    broadcast_env_change();
    Ok(())
}

#[cfg(windows)]
pub fn write_user_persistent_token_for(region: Region, token: &str) -> Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let var_name = region.env_token_key();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (env_key, _) = hkcu
        .create_subkey("Environment")
        .context("Failed to open/create HKCU\\Environment")?;

    env_key
        .set_value(var_name, &token)
        .with_context(|| format!("Failed to write {var_name} to HKCU\\Environment"))
}

/// 非 Windows 平台不支持写入 Windows 注册表，提示改用 `qsw env` 在当前 Shell 生效。
#[cfg(not(windows))]
pub fn write_user_persistent_token_for(_region: Region, _token: &str) -> Result<()> {
    anyhow::bail!(
        "Windows Registry persistence is only available on Windows; use `qsw env` instead"
    )
}

/// 从 Windows User 级环境变量删除指定范围（`All` 时同时删除双区域）PAT 并广播通知。
pub fn clear_user_persistent_token_for(scope: RegionScope) -> Result<()> {
    if delete_user_persistent_token_for(scope)? {
        broadcast_env_change();
    }
    Ok(())
}

#[cfg(windows)]
pub fn delete_user_persistent_token_for(scope: RegionScope) -> Result<bool> {
    use std::io::ErrorKind;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
    use winreg::RegKey;

    let keys: Vec<&str> = scope
        .regions()
        .iter()
        .map(|r| r.env_token_key())
        .collect();

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let env_key = match hkcu.open_subkey_with_flags("Environment", KEY_QUERY_VALUE | KEY_SET_VALUE)
    {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("Failed to open HKCU\\Environment for deletion"),
    };

    for var_name in keys {
        match env_key.delete_value(var_name) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("Failed deleting {var_name} from registry"))
            }
        }
    }

    Ok(true)
}

/// 非 Windows 平台无 User 级注册表项需要清理，直接返回成功。
#[cfg(not(windows))]
pub fn delete_user_persistent_token_for(_scope: RegionScope) -> Result<bool> {
    Ok(false)
}

#[cfg(not(windows))]
fn broadcast_env_change() {}

pub fn notify_env_change_in_background() {
    #[cfg(windows)]
    tokio::task::spawn_blocking(broadcast_env_change);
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

#[cfg(windows)]
fn expand_windows_path(value: &std::ffi::OsStr) -> Result<std::ffi::OsString> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;

    let source: Vec<u16> = value.encode_wide().chain(std::iter::once(0)).collect();
    let mut expanded = vec![0; source.len()];
    loop {
        let count = unsafe {
            ExpandEnvironmentStringsW(source.as_ptr(), expanded.as_mut_ptr(), expanded.len() as u32)
        } as usize;
        if count == 0 {
            return Err(std::io::Error::last_os_error()).context("Could not expand Windows PATH");
        }
        if count <= expanded.len() {
            return Ok(std::ffi::OsString::from_wide(&expanded[..count - 1]));
        }
        expanded.resize(count, 0);
    }
}

#[cfg(windows)]
fn append_windows_path(
    existing: &std::ffi::OsStr,
    expanded: &std::ffi::OsStr,
    directory: &Path,
) -> Result<Option<std::ffi::OsString>> {
    use std::os::windows::ffi::OsStrExt;

    let normalize = |path: &Path| {
        crate::models::clean_path_display(path)
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let target = normalize(directory);
    if std::env::split_paths(expanded)
        .any(|entry| entry.is_absolute() && normalize(&entry) == target)
    {
        return Ok(None);
    }

    let entry = std::env::join_paths([directory]).context("Could not represent qsw in PATH")?;
    let mut updated = existing.to_os_string();
    if !existing.is_empty() && existing.encode_wide().last() != Some(u16::from(b';')) {
        updated.push(";");
    }
    updated.push(entry);
    if updated.encode_wide().count() >= 32_767 {
        anyhow::bail!("Windows user PATH is too long");
    }
    Ok(Some(updated))
}

/// Append the running qsw.exe directory to the Windows user PATH.
#[cfg(windows)]
pub fn register_qsw_user_path() -> Result<bool> {
    use std::ffi::OsString;
    use std::io::ErrorKind;
    use winreg::enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ, REG_SZ};
    use winreg::types::{FromRegValue, ToRegValue};
    use winreg::RegKey;

    let exe = std::env::current_exe().context("Could not locate qsw.exe")?;
    if !exe.file_name().is_some_and(|name| name.eq_ignore_ascii_case("qsw.exe")) {
        return Ok(false);
    }
    let directory = exe.parent().context("Could not locate the qsw directory")?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (env_key, _) = hkcu.create_subkey("Environment").context("Could not open user environment")?;
    let (existing, kind) = match env_key.get_raw_value("Path") {
        Ok(value) if matches!(value.vtype, REG_SZ | REG_EXPAND_SZ) => {
            (OsString::from_reg_value(&value)?, value.vtype)
        }
        Ok(_) => anyhow::bail!("Windows user PATH is not a string"),
        Err(error) if error.kind() == ErrorKind::NotFound => (OsString::new(), REG_SZ),
        Err(error) => return Err(error).context("Could not read Windows user PATH"),
    };
    let expanded = if kind == REG_EXPAND_SZ {
        expand_windows_path(&existing)?
    } else {
        existing.clone()
    };
    let Some(updated) = append_windows_path(&existing, &expanded, directory)? else {
        return Ok(false);
    };
    if kind == REG_EXPAND_SZ && expand_windows_path(directory.as_os_str())? != directory.as_os_str() {
        anyhow::bail!("The qsw directory would expand to a different path");
    }
    let mut raw = updated.to_reg_value();
    raw.vtype = kind;
    env_key
        .set_raw_value("Path", &raw)
        .context("Could not write Windows user PATH")?;
    broadcast_env_change();
    Ok(true)
}

/// 生成用于在当前 Shell 会话中设置或清除指定 PAT 环境变量的命令片段。
pub fn format_env_snippet_for_key(env_key: &str, token: Option<&str>, shell: ShellKind) -> String {
    match (shell, token) {
        (ShellKind::PowerShell, Some(tok)) => {
            // PowerShell 单引号字符串内通过双写单引号进行转义
            let escaped = tok.replace('\'', "''");
            format!("$env:{env_key} = '{escaped}'")
        }
        (ShellKind::PowerShell, None) => {
            format!("Remove-Item Env:{env_key} -ErrorAction SilentlyContinue")
        }
        // Windows CMD 会把 `set VAR="..."` 中的双引号作为变量值本身的一部分，因此严禁加引号
        (ShellKind::Cmd, Some(tok)) => format!("set {env_key}={tok}"),
        (ShellKind::Cmd, None) => format!("set {env_key}="),
        (ShellKind::Bash, Some(tok)) => {
            // Bash 单引号字符串内通过 `'"'"'` 安全拼出单引号字符
            let escaped = tok.replace('\'', "'\"'\"'");
            format!("export {env_key}='{escaped}'")
        }
        (ShellKind::Bash, None) => format!("unset {env_key}"),
    }
}

/// 按区域范围生成设置或清除 PAT 环境变量的 Shell 命令片段。
///
/// 清除（`token` 为 `None`）时覆盖范围内全部区域变量；设置时仅作用于范围收敛出的单个区域
/// （`All` 回退为国际版变量，因此调用方在已知账号区域时应传入 [`RegionScope::from_region`]）。
pub fn format_env_snippet_for(scope: RegionScope, token: Option<&str>, shell: ShellKind) -> String {
    if token.is_none() && scope == RegionScope::All {
        return ALL_ENV_TOKEN_KEYS
            .iter()
            .map(|k| format_env_snippet_for_key(k, None, shell))
            .collect::<Vec<_>>()
            .join("\n");
    }
    format_env_snippet_for_key(scope.to_region().env_token_key(), token, shell)
}

/// 生成将指定区域的 User 级令牌状态同步到当前 Shell 的语句。
pub fn format_env_sync_snippets(
    tokens: &EnvTokenSet,
    scope: RegionScope,
    shell: ShellKind,
) -> String {
    scope
        .regions()
        .iter()
        .map(|region| {
            format_env_snippet_for_key(region.env_token_key(), tokens.for_region(*region), shell)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 生成 Bash / Git Bash 初始化与同步脚本：
/// - Windows Git Bash 下（Orca 等终端场景）每次开启新终端时自动通过 `__qsw_sync_env`
///   从 Windows User 注册表同步双区域 PAT，并在每次执行 `qsw` 后再次同步；
/// - 非 Windows 平台保持透传包装函数，避免清除用户手动 `export` 的会话变量。
pub fn bash_init_script(exe_path: &Path) -> String {
    let exe_str = exe_path.to_string_lossy();
    #[cfg(windows)]
    let normalized = exe_str.replace('\\', "/");
    #[cfg(not(windows))]
    let normalized = exe_str.into_owned();
    let escaped = normalized.replace('\'', "'\"'\"'");

    if cfg!(windows) {
        format!(
            "{MARKER_START}\n\
__qsw_sync_env() {{\n\
    local __qsw_out\n\
    if __qsw_out=\"$('{escaped}' env --shell bash 2>/dev/null)\"; then\n\
        eval \"${{__qsw_out//$'\\r'/}}\"\n\
    fi\n\
}}\n\
__qsw_sync_env\n\
qsw() {{\n\
    '{escaped}' \"$@\"\n\
    local __qsw_code=$?\n\
    __qsw_sync_env\n\
    return $__qsw_code\n\
}}\n\
{MARKER_END}"
        )
    } else {
        format!(
            "{MARKER_START}\n\
qsw() {{\n\
    '{escaped}' \"$@\"\n\
    local code=$?\n\
    return $code\n\
}}\n\
{MARKER_END}"
        )
    }
}

/// 为 `qsw init <shell>` 生成对应 Shell 的集成脚本或引导提示。
pub fn init_script(shell: ShellKind, exe_path: &Path) -> String {
    let exe_str = exe_path.to_string_lossy();
    match shell {
        ShellKind::PowerShell => powershell_init_script(exe_path),
        ShellKind::Bash => bash_init_script(exe_path),
        ShellKind::Cmd => {
            format!(
                "@echo off\r\nREM Run `for /f \"delims=\" %i in ('\"{exe_str}\" env ^<name^> --shell cmd') do %i` to apply into current CMD session."
            )
        }
    }
}

/// 生成 PowerShell 初始化与同步脚本：
/// - 打开新 PowerShell 终端时立即从 Windows User 注册表同步双区域 PAT（无需重启 Orca / IDE）；
/// - 每次执行 `qsw` 后再次同步两个环境变量，并保留原始退出码。
pub fn powershell_init_script(exe_path: &Path) -> String {
    // 由于子进程无法直接修改父终端进程的环境变量，通过包装函数在启动终端与每次命令结束后同步两个 `$env:`
    let escaped = exe_path.to_string_lossy().replace('\'', "''");
    format!(
        r#"{MARKER_START}
function __qsw_sync_env {{
    foreach ($__qsw_var in @('{ENV_TOKEN_KEY}', '{ENV_CN_TOKEN_KEY}')) {{
        $__qsw_user_tok = [Environment]::GetEnvironmentVariable($__qsw_var, 'User')
        if ([string]::IsNullOrEmpty($__qsw_user_tok)) {{
            Remove-Item "Env:$__qsw_var" -ErrorAction SilentlyContinue
        }} else {{
            Set-Item "Env:$__qsw_var" $__qsw_user_tok
        }}
    }}
}}
__qsw_sync_env
function qsw {{
    & '{escaped}' @args
    $__qsw_code = $LASTEXITCODE
    __qsw_sync_env
    $global:LASTEXITCODE = $__qsw_code
}}
{MARKER_END}"#
    )
}

/// 基于起止标记注释，按指定换行符（`\r\n` 或 `\n`）幂等地插入或替换 `qsw` 初始化代码块。
pub fn upsert_marked_block_with_eol(existing: &str, block: &str, eol: &str) -> String {
    if let Some(start_idx) = existing.find(MARKER_START) {
        if let Some(end_rel) = existing[start_idx..].find(MARKER_END) {
            let end_idx = start_idx + end_rel + MARKER_END.len();
            let before = existing[..start_idx].trim_end_matches(['\r', '\n']);
            let after = existing[end_idx..].trim_start_matches(['\r', '\n']);
            let mut out = String::new();
            if !before.is_empty() {
                out.push_str(before);
                out.push_str(eol);
                out.push_str(eol);
            }
            out.push_str(block);
            if !after.is_empty() {
                out.push_str(eol);
                out.push_str(eol);
                out.push_str(after);
            }
            out.push_str(eol);
            return out;
        }
    }

    let trimmed = existing.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        format!("{block}{eol}")
    } else {
        format!("{trimmed}{eol}{eol}{block}{eol}")
    }
}

// 读取、幂等更新并写回一组 Shell 配置文件
fn upsert_profile_files(
    targets: &[PathBuf],
    block: &str,
    eol: &str,
    normalize_lf: bool,
) -> Result<()> {
    for path in targets {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create shell profile directory {}",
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
        let prepared_existing = if normalize_lf {
            existing.replace("\r\n", "\n")
        } else {
            existing
        };
        let prepared_block = if normalize_lf {
            block.replace("\r\n", "\n")
        } else {
            block.to_string()
        };
        let updated = upsert_marked_block_with_eol(&prepared_existing, &prepared_block, eol);
        fs::write(path, updated.as_bytes())
            .with_context(|| format!("Failed to write profile {}", path.display()))?;
    }
    Ok(())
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
        if cfg!(windows) || ps5.exists() {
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

    upsert_profile_files(&targets, &block, "\r\n", false)?;
    Ok(targets)
}

/// 将 Bash / Git Bash `qsw` 同步包装块以纯 LF 格式写入 `~/.bash_profile`（及已存在的 `~/.bashrc`）。
pub fn install_bash_profile(
    exe_path: &Path,
    profile_override: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let block = bash_init_script(exe_path);

    let targets = if let Some(custom) = profile_override {
        vec![custom.to_path_buf()]
    } else {
        let home = dirs::home_dir()
            .context("Unable to determine user home directory for Bash profile")?;
        let bash_profile = home.join(".bash_profile");
        let bashrc = home.join(".bashrc");

        let mut list = vec![bash_profile];
        if bashrc.exists() {
            list.push(bashrc);
        }
        list
    };

    upsert_profile_files(&targets, &block, "\n", true)?;
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn user_path_registration_keeps_existing_entries_and_avoids_duplicates() {
        use std::ffi::OsStr;

        let stored = OsStr::new(r"%USERPROFILE%\bin;D:\Tools;");
        let expanded = OsStr::new(r"C:\Users\Example\bin;D:\Tools;");
        let duplicate = append_windows_path(stored, expanded, Path::new("c:/users/example/bin/"))
            .unwrap();
        assert!(duplicate.is_none());

        let dir = Path::new(r"C:\My;Apps\qsw");
        let updated = append_windows_path(stored, expanded, dir).unwrap().unwrap();
        assert_eq!(updated, r#"%USERPROFILE%\bin;D:\Tools;"C:\My;Apps\qsw""#);
        assert!(append_windows_path(&updated, &updated, dir).unwrap().is_none());
    }

    #[test]
    fn env_snippet_formatting_follows_shell_rules() {
        assert_eq!(
            format_env_snippet_for(
                RegionScope::Global,
                Some("pt-abc'123"),
                ShellKind::PowerShell
            ),
            "$env:QODER_PERSONAL_ACCESS_TOKEN = 'pt-abc''123'"
        );
        assert_eq!(
            format_env_snippet_for(RegionScope::China, Some("pt-cn-123"), ShellKind::PowerShell),
            "$env:QODERCN_PERSONAL_ACCESS_TOKEN = 'pt-cn-123'"
        );
        assert_eq!(
            format_env_snippet_for(RegionScope::All, None, ShellKind::PowerShell),
            "Remove-Item Env:QODER_PERSONAL_ACCESS_TOKEN -ErrorAction SilentlyContinue\nRemove-Item Env:QODERCN_PERSONAL_ACCESS_TOKEN -ErrorAction SilentlyContinue"
        );
        // CMD must never wrap value in double quotes
        assert_eq!(
            format_env_snippet_for(RegionScope::China, Some("pt-cn-123"), ShellKind::Cmd),
            "set QODERCN_PERSONAL_ACCESS_TOKEN=pt-cn-123"
        );
        assert_eq!(
            format_env_snippet_for(RegionScope::Global, None, ShellKind::Cmd),
            "set QODER_PERSONAL_ACCESS_TOKEN="
        );
        assert_eq!(
            format_env_snippet_for(RegionScope::Global, Some("pt-abc-123"), ShellKind::Bash),
            "export QODER_PERSONAL_ACCESS_TOKEN='pt-abc-123'"
        );
        assert_eq!(
            format_env_snippet_for(RegionScope::China, None, ShellKind::Bash),
            "unset QODERCN_PERSONAL_ACCESS_TOKEN"
        );
        // 单区域范围清除只影响该区域变量
        assert_eq!(
            format_env_snippet_for(RegionScope::China, None, ShellKind::PowerShell),
            "Remove-Item Env:QODERCN_PERSONAL_ACCESS_TOKEN -ErrorAction SilentlyContinue"
        );
    }

    #[test]
    fn syncing_user_tokens_only_emits_commands_for_requested_regions() {
        let tokens = EnvTokenSet {
            global: Some("pt-global-test".to_owned()),
            china: None,
        };
        let global = format_env_sync_snippets(&tokens, RegionScope::Global, ShellKind::Cmd);
        let china = format_env_sync_snippets(&tokens, RegionScope::China, ShellKind::Cmd);

        assert_eq!(global, "set QODER_PERSONAL_ACCESS_TOKEN=pt-global-test");
        assert_eq!(china, "set QODERCN_PERSONAL_ACCESS_TOKEN=");
        assert_eq!(
            format_env_sync_snippets(&tokens, RegionScope::All, ShellKind::Cmd),
            format!("{global}\n{china}")
        );
    }

    #[test]
    fn upsert_marked_block_is_idempotent() {
        let block = powershell_init_script(Path::new(r"C:\Users\WIN10\.cargo\bin\qsw.exe"));
        let initial = "# existing profile\r\nSet-Alias ll Get-ChildItem\r\n";
        let once = upsert_marked_block_with_eol(initial, &block, "\r\n");
        let twice = upsert_marked_block_with_eol(&once, &block, "\r\n");
        assert_eq!(once, twice);
        assert!(once.contains("Set-Alias ll Get-ChildItem"));
        assert!(once.contains("function qsw"));
        assert!(once.contains("QODER_PERSONAL_ACCESS_TOKEN"));
        assert!(once.contains("QODERCN_PERSONAL_ACCESS_TOKEN"));
    }

    #[test]
    fn powershell_init_script_syncs_on_startup_and_after_qsw() {
        let script = powershell_init_script(Path::new(r"C:\o'hare\bin\qsw.exe"));
        assert!(script.contains("function __qsw_sync_env"));
        assert!(script.contains(ENV_TOKEN_KEY));
        assert!(script.contains(ENV_CN_TOKEN_KEY));
        assert!(script.contains("& 'C:\\o''hare\\bin\\qsw.exe' @args"));
        assert!(script.contains("$global:LASTEXITCODE = $__qsw_code"));

        let qsw_fn_pos = script.find("function qsw").unwrap();
        let startup_call_pos = script.find("\n__qsw_sync_env\n").unwrap();
        assert!(
            startup_call_pos < qsw_fn_pos,
            "startup sync must run before `function qsw`: {script}"
        );
        assert!(
            script[qsw_fn_pos..].contains("__qsw_sync_env"),
            "`function qsw` must also sync after running qsw: {script}"
        );
    }

    #[test]
    fn bash_init_script_uses_lf_and_syncs_on_windows() {
        let script = bash_init_script(Path::new(r"C:\o'hare\bin\qsw.exe"));
        assert!(!script.contains('\r'), "bash init must not contain CR");
        assert!(script.contains("qsw() {"));
        if cfg!(windows) {
            assert!(script.contains("'C:/o'\"'\"'hare/bin/qsw.exe'"));
            assert!(script.contains("__qsw_sync_env() {"));
            let sync_call = script.find("\n__qsw_sync_env\n").unwrap();
            let qsw_fn = script.find("qsw() {").unwrap();
            assert!(sync_call < qsw_fn);
            assert!(script[qsw_fn..].contains("__qsw_sync_env"));
        }
    }

    #[test]
    fn upsert_marked_block_with_lf_emits_no_cr() {
        let block = bash_init_script(Path::new(r"C:\Users\WIN10\.cargo\bin\qsw.exe"));
        let initial = "# existing profile\nexport FOO=bar\n";
        let once = upsert_marked_block_with_eol(initial, &block, "\n");
        let twice = upsert_marked_block_with_eol(&once, &block, "\n");
        assert_eq!(once, twice);
        assert!(!once.contains('\r'), "bash profile must stay LF-only");
        assert!(once.contains("export FOO=bar"));
    }
}
