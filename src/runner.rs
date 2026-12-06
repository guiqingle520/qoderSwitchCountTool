//! `qodercli` 外部进程调度与状态探针模块。
//!
//! 负责按服务区域解析 `qodercli` 可执行文件路径、在隔离作用域内注入或清除
//! `QODER_PERSONAL_ACCESS_TOKEN` 启动子进程，以及调用 `qodercli status -o json` 校验登录态。

use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::env_switch::ENV_TOKEN_KEY;
use crate::models::{AppSettings, Region};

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

/// 继承当前终端标准输入输出并交互式启动 `qodercli`，仅对本次子进程作用域覆盖或清除 PAT 令牌。
pub fn run_qodercli(cli_bin: &str, token: Option<&str>, extra_args: &[String]) -> Result<i32> {
    let mut cmd = build_command(cli_bin, extra_args);
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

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
