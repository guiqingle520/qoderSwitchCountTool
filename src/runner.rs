use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::env_switch::ENV_TOKEN_KEY;
use crate::models::{AppSettings, Region};

/// Resolve the CLI binary name/path based on region and settings.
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

/// Spawn `qodercli` interactively with inherited stdio and scoped token override.
pub fn run_qodercli(cli_bin: &str, token: Option<&str>, extra_args: &[String]) -> Result<i32> {
    let mut cmd = build_command(cli_bin, extra_args);
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    match token {
        Some(tok) => {
            cmd.env(ENV_TOKEN_KEY, tok);
        }
        None => {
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

/// Query `qodercli status -o json`, optionally overriding `QODER_PERSONAL_ACCESS_TOKEN`.
/// `token_override`: `None` keeps inherited env, `Some(Some(tok))` sets token, `Some(None)` unsets token.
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

/// Locate the executable path of `cli_bin` on PATH if resolvable.
pub fn locate_cli_binary(cli_bin: &str) -> Option<PathBuf> {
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
