use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;

pub const ENV_TOKEN_KEY: &str = "QODER_PERSONAL_ACCESS_TOKEN";

const MARKER_START: &str = "# >>> qsw initialize >>>";
const MARKER_END: &str = "# <<< qsw initialize <<<";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    #[value(name = "powershell", alias = "pwsh", alias = "ps")]
    PowerShell,
    #[value(name = "cmd")]
    Cmd,
    #[value(name = "bash", alias = "zsh", alias = "sh")]
    Bash,
}

impl Default for ShellKind {
    fn default() -> Self {
        if cfg!(windows) {
            ShellKind::PowerShell
        } else {
            ShellKind::Bash
        }
    }
}

/// Read the token from the current process environment if present and non-empty.
pub fn read_process_token() -> Option<String> {
    std::env::var(ENV_TOKEN_KEY)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Read the persistent User-level token from Windows Registry (`HKCU\Environment`).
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

#[cfg(not(windows))]
pub fn read_user_persistent_token() -> Result<Option<String>> {
    Ok(None)
}

/// Persist the token to Windows User environment (`HKCU\Environment`) and broadcast change.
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

#[cfg(not(windows))]
pub fn set_user_persistent_token(_token: &str) -> Result<()> {
    anyhow::bail!("Windows Registry persistence is only available on Windows; use `qsw env` instead")
}

/// Remove `QODER_PERSONAL_ACCESS_TOKEN` from Windows User environment (`HKCU\Environment`).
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

#[cfg(not(windows))]
pub fn clear_user_persistent_token() -> Result<()> {
    Ok(())
}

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

/// Generate a shell command snippet to set or unset `QODER_PERSONAL_ACCESS_TOKEN` in the current shell.
pub fn format_env_snippet(token: Option<&str>, shell: ShellKind) -> String {
    match (shell, token) {
        (ShellKind::PowerShell, Some(tok)) => {
            let escaped = tok.replace('\'', "''");
            format!("$env:{ENV_TOKEN_KEY} = '{escaped}'")
        }
        (ShellKind::PowerShell, None) => {
            format!("Remove-Item Env:{ENV_TOKEN_KEY} -ErrorAction SilentlyContinue")
        }
        // Windows CMD treats quotes literally inside `set VAR="..."`, so never quote CMD values.
        (ShellKind::Cmd, Some(tok)) => format!("set {ENV_TOKEN_KEY}={tok}"),
        (ShellKind::Cmd, None) => format!("set {ENV_TOKEN_KEY}="),
        (ShellKind::Bash, Some(tok)) => {
            let escaped = tok.replace('\'', "'\"'\"'");
            format!("export {ENV_TOKEN_KEY}='{escaped}'")
        }
        (ShellKind::Bash, None) => format!("unset {ENV_TOKEN_KEY}"),
    }
}

/// Generate a shell wrapper script for `qsw init <shell>`.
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

/// Generate PowerShell wrapper function that syncs User env into current `$env:QODER_PERSONAL_ACCESS_TOKEN`.
pub fn powershell_init_script(exe_path: &Path) -> String {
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

/// Insert or replace the marked `qsw` block idempotently inside a profile file's content.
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

/// Install the PowerShell `qsw` wrapper block into the user's PowerShell profile(s).
pub fn install_powershell_profile(
    exe_path: &Path,
    profile_override: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let block = powershell_init_script(exe_path);

    let targets = if let Some(custom) = profile_override {
        vec![custom.to_path_buf()]
    } else {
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
