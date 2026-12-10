//! GitHub Releases 版本检测与在线自更新模块。
//!
//! 负责从 GitHub Releases API 拉取最新发布信息、SemVer 版本比较、12 小时本地检测缓存、
//! Windows/macOS 平台包匹配、SHA256 完整性校验、纯 Rust 压缩包解包及安全原地二进制替换。

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;
use zip::ZipArchive;

use crate::i18n::Language;
use crate::proxy::ProxySettings;
use crate::store::config_dir;

/// 默认跟踪的 GitHub 仓库（`owner/repo`）。
pub const DEFAULT_REPO: &str = "guiqingle520/qoderSwitchCountTool";

/// 默认 GitHub REST API 基础地址。
pub const DEFAULT_API_BASE: &str = "https://api.github.com";

/// 当前二进制编译期版本号（来自 `Cargo.toml`）。
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 自动后台更新检测缓存有效期（12 小时）。
pub const UPDATE_CACHE_TTL_SECS: i64 = 12 * 3600;

/// 语义化版本号（SemVer），支持解析可选的 `v` 前缀、`+build` 元数据与 `-pre` 预发布标识。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    /// 从原始版本字符串解析 `SemVer`；格式不合法时返回 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);

        // 根据 SemVer 规范，构建元数据（`+...`）不参与版本优先级比较，解析前先剥离
        let without_build = without_v.split('+').next()?.trim();
        if without_build.is_empty() {
            return None;
        }

        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => {
                let p_trim = p.trim();
                if p_trim.is_empty() {
                    return None;
                }
                (c, Some(p_trim.to_string()))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }

        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // 正式版优先级高于同主次补丁号的预发布版
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// 按 SemVer 2.0.0 规则逐段比较预发布标识：纯数字按数值大小，且数字标识符优先级低于非数字标识符
fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let segs_a: Vec<&str> = a.split('.').collect();
    let segs_b: Vec<&str> = b.split('.').collect();

    for (sa, sb) in segs_a.iter().zip(segs_b.iter()) {
        let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
            (Ok(na), Ok(nb)) => na.cmp(&nb),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => sa.cmp(sb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }

    segs_a.len().cmp(&segs_b.len())
}

/// 判断 `latest` 是否严格高于 `current`（任一版本无法解析时保守返回 `false`）。
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// GitHub Release 附件元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    /// GitHub API 返回的摘要字段（形如 `"sha256:..."`）。
    #[serde(default)]
    pub digest: Option<String>,
}

/// 规范化后的 GitHub Release 信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub html_url: String,
    pub body: String,
    pub published_at: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

/// 本地持久化的最近一次更新检测缓存（存放在 `update-check.json`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateCheckCache {
    pub checked_at: DateTime<Utc>,
    pub latest_tag: String,
    pub latest_version: String,
    pub html_url: String,
}

/// 单次显式更新检测结果。
#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub release: ReleaseInfo,
    pub has_update: bool,
}

/// 发布压缩包格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

/// 当前平台对应的发布资产映射描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformTarget {
    pub asset_name: &'static str,
    pub binary_name: &'static str,
    pub archive_kind: ArchiveKind,
}

/// 根据操作系统与 CPU 架构解析对应的 GitHub Release 资产及压缩包格式。
pub fn resolve_platform_target(os: &str, arch: &str) -> Result<PlatformTarget> {
    match (os, arch) {
        ("windows", "x86_64") => Ok(PlatformTarget {
            asset_name: "qsw-windows-x64.zip",
            binary_name: "qsw.exe",
            archive_kind: ArchiveKind::Zip,
        }),
        ("macos", "x86_64") => Ok(PlatformTarget {
            asset_name: "qsw-macos-x64.tar.gz",
            binary_name: "qsw",
            archive_kind: ArchiveKind::TarGz,
        }),
        ("macos", "aarch64") => Ok(PlatformTarget {
            asset_name: "qsw-macos-arm64.tar.gz",
            binary_name: "qsw",
            archive_kind: ArchiveKind::TarGz,
        }),
        _ => bail!(
            "Unsupported platform for self-update ({os}/{arch}). Please update via `cargo install` or download from GitHub Releases manually."
        ),
    }
}

/// 解析当前运行环境的发布目标映射。
pub fn current_platform_target() -> Result<PlatformTarget> {
    resolve_platform_target(std::env::consts::OS, std::env::consts::ARCH)
}

// GitHub Releases API 响应反序列化结构体
#[derive(Debug, Deserialize)]
struct GitHubReleasePayload {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

impl From<GitHubReleasePayload> for ReleaseInfo {
    fn from(p: GitHubReleasePayload) -> Self {
        let version = p
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        Self {
            tag_name: p.tag_name,
            version,
            html_url: p.html_url,
            body: p.body.unwrap_or_default(),
            published_at: p.published_at,
            assets: p.assets,
        }
    }
}

// 读取 `QSW_NO_UPDATE_CHECK` 判断是否禁用自动后台版本检测（显式 `qsw update` 不受影响）
fn is_auto_check_disabled() -> bool {
    std::env::var("QSW_NO_UPDATE_CHECK")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

// 读取仓库覆盖配置（默认 `guiqingle520/qoderSwitchCountTool`）
fn github_repo() -> String {
    std::env::var("QSW_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

// 读取 GitHub API 基础地址覆盖配置（默认 `https://api.github.com`）
fn github_api_base() -> String {
    std::env::var("QSW_GITHUB_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
}

// 可选读取 `GITHUB_TOKEN` 或 `GH_TOKEN`，仅用于 GitHub API 请求以避免匿名限流
fn optional_github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .ok()
        .or_else(|| std::env::var("GH_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 返回本地更新检测缓存文件 `update-check.json` 的路径（与 `accounts.json` 隔离存放）。
pub fn update_cache_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("update-check.json"))
}

/// 从本地读取最近一次更新检测缓存；文件不存在或内容为空时返回 `Ok(None)`。
pub fn load_update_cache() -> Result<Option<UpdateCheckCache>> {
    let path = update_cache_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("Failed to read update cache {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let parsed: UpdateCheckCache = serde_json::from_str(&raw)
        .with_context(|| format!("Invalid JSON in update cache {}", path.display()))?;
    Ok(Some(parsed))
}

/// 将更新检测结果原子写入 `update-check.json`。
pub fn save_update_cache(cache: &UpdateCheckCache) -> Result<()> {
    let path = update_cache_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config directory {}", parent.display()))?;
    }
    let tmp_path = path.with_file_name("update-check.json.tmp");
    let payload = serde_json::to_string_pretty(cache).context("Failed to serialize update cache")?;
    fs::write(&tmp_path, payload.as_bytes())
        .with_context(|| format!("Failed to write temporary update cache {}", tmp_path.display()))?;

    if let Err(err) = fs::rename(&tmp_path, &path) {
        if path.exists() {
            fs::remove_file(&path)?;
            fs::rename(&tmp_path, &path)?;
        } else {
            return Err(err.into());
        }
    }
    Ok(())
}

/// 读取本地缓存中尚未安装的新版本信息；若缓存版本不高于当前运行版本则返回 `None`。
pub fn cached_available_update() -> Option<UpdateCheckCache> {
    let cache = load_update_cache().ok().flatten()?;
    is_newer_version(CURRENT_VERSION, &cache.latest_version).then_some(cache)
}

// 构造请求 GitHub REST API 的客户端与单次查询（带清晰 404 / 限流错误提示）
fn update_http_client(proxy: &ProxySettings) -> Result<reqwest::Client> {
    proxy
        .http_builder(Language::effective())?
        .user_agent(concat!("qoder-switch/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("Failed to initialize update HTTP client")
}

async fn request_release_url(
    client: &reqwest::Client,
    url: &str,
    timeout: Duration,
) -> Result<(u16, String)> {
    let mut req = client
        .get(url)
        .timeout(timeout)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");

    if let Some(tok) = optional_github_token() {
        req = req.bearer_auth(tok);
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("Failed to reach GitHub API ({url})"))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .context("Failed to read GitHub API response body")?;
    Ok((status, text))
}

/// 从 GitHub Releases API 获取最新正式版或指定 tag 的 Release 信息。
async fn fetch_release(
    target_version: Option<&str>,
    timeout_secs: u64,
    proxy: &ProxySettings,
) -> Result<ReleaseInfo> {
    let client = update_http_client(proxy)?;
    let api_base = github_api_base();
    let repo = github_repo();
    let timeout = Duration::from_secs(timeout_secs.max(3));

    let (status, body) = match target_version {
        None => {
            let url = format!("{api_base}/repos/{repo}/releases/latest");
            request_release_url(&client, &url, timeout).await?
        }
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                bail!("Target version tag cannot be empty");
            }
            let normalized = if let Some(rest) = trimmed.strip_prefix('v').or_else(|| trimmed.strip_prefix('V')) {
                format!("v{rest}")
            } else {
                format!("v{trimmed}")
            };
            let url = format!("{api_base}/repos/{repo}/releases/tags/{normalized}");
            let (st, txt) = request_release_url(&client, &url, timeout).await?;
            // 若带 `v` 的 tag 未找到且用户输入原本不带 `v`，则回退查询原始 tag 名称
            if st == 404 && normalized != trimmed {
                let fallback_url = format!("{api_base}/repos/{repo}/releases/tags/{trimmed}");
                request_release_url(&client, &fallback_url, timeout).await?
            } else {
                (st, txt)
            }
        }
    };

    if status == 404 {
        match target_version {
            Some(v) => bail!("Release tag '{v}' was not found in {repo}"),
            None => bail!("No published releases found in {repo}"),
        }
    }
    if status == 403 || status == 429 {
        bail!(
            "GitHub API rate limit exceeded (HTTP {status}). You can set `GITHUB_TOKEN` or retry later."
        );
    }
    if !(200..300).contains(&status) {
        let snippet: String = body.trim().chars().take(160).collect();
        bail!("GitHub API returned HTTP {status}: {snippet}");
    }

    let payload: GitHubReleasePayload =
        serde_json::from_str(&body).context("Failed to parse GitHub Release JSON payload")?;
    Ok(payload.into())
}

/// 实时检测是否存在新版本（查询最新版时顺带刷新本地 `update-check.json` 缓存）。
pub async fn check_update(
    target_version: Option<&str>,
    timeout_secs: u64,
    proxy: &ProxySettings,
) -> Result<UpdateCheckResult> {
    let release = fetch_release(target_version, timeout_secs, proxy).await?;
    let has_update = is_newer_version(CURRENT_VERSION, &release.version);

    if target_version.is_none() {
        let cache = UpdateCheckCache {
            checked_at: Utc::now(),
            latest_tag: release.tag_name.clone(),
            latest_version: release.version.clone(),
            html_url: release.html_url.clone(),
        };
        let _ = tokio::task::spawn_blocking(move || save_update_cache(&cache)).await;
    }

    Ok(UpdateCheckResult {
        current_version: CURRENT_VERSION.to_string(),
        release,
        has_update,
    })
}

/// 供 `qsw ls` 与 TUI 启动使用的后台静默更新检测。
///
/// 在 `force_refresh == false` 时遵守 `QSW_NO_UPDATE_CHECK` 环境变量与 12 小时缓存节流；
/// 任何网络或接口异常均静默降级（若本地旧缓存已有新版本则返回旧缓存），绝不阻断主流程。
pub async fn check_for_update_background(
    timeout_secs: u64,
    force_refresh: bool,
    proxy: &ProxySettings,
) -> Option<UpdateCheckCache> {
    if !force_refresh && is_auto_check_disabled() {
        return None;
    }

    let existing_cache = tokio::task::spawn_blocking(load_update_cache)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    if !force_refresh {
        if let Some(ref cache) = existing_cache {
            let age_secs = Utc::now().signed_duration_since(cache.checked_at).num_seconds();
            // 12 小时节流窗口内直接复用本地缓存，不发起外部请求
            if (-60..UPDATE_CACHE_TTL_SECS).contains(&age_secs) {
                return is_newer_version(CURRENT_VERSION, &cache.latest_version)
                    .then(|| cache.clone());
            }
        }
    }

    let bounded_timeout = timeout_secs.clamp(2, 6);
    match check_update(None, bounded_timeout, proxy).await {
        Ok(res) => res.has_update.then(|| UpdateCheckCache {
            checked_at: Utc::now(),
            latest_tag: res.release.tag_name,
            latest_version: res.release.version,
            html_url: res.release.html_url,
        }),
        Err(_) => existing_cache
            .filter(|c| is_newer_version(CURRENT_VERSION, &c.latest_version)),
    }
}

/// 计算字节切片的小写 64 位 SHA256 十六进制摘要。
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// 从 `SHA256SUMS.txt` 文本内容中解析指定文件名的 SHA256 十六进制摘要。
pub fn parse_sha256sums(content: &str, asset_name: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let hash_raw = parts.next()?.trim();
        let file_raw = parts.next()?.trim();
        if hash_raw.len() != 64 || !hash_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        // 兼容 `sha256sum` 二进制标志 `*` 及 `./` / `.\` 前缀
        let cleaned_name = file_raw
            .trim_start_matches('*')
            .trim_start_matches("./")
            .trim_start_matches(".\\");
        if cleaned_name == asset_name
            || Path::new(cleaned_name).file_name() == Some(OsStr::new(asset_name))
        {
            return Some(hash_raw.to_ascii_lowercase());
        }
    }
    None
}

/// 综合 `SHA256SUMS.txt` 与 GitHub API `asset.digest` 解析期望 SHA256；若两者同时存在但不一致则报错。
pub fn extract_expected_sha256(
    asset: &ReleaseAsset,
    sums_content: Option<&str>,
) -> Result<Option<String>> {
    let from_sums = sums_content.and_then(|c| parse_sha256sums(c, &asset.name));

    let from_digest = asset.digest.as_deref().and_then(|raw| {
        let trimmed = raw.trim();
        let hex = trimmed
            .strip_prefix("sha256:")
            .or_else(|| trimmed.strip_prefix("SHA256:"))?;
        (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hex.to_ascii_lowercase())
    });

    if let (Some(a), Some(b)) = (&from_sums, &from_digest) {
        if a != b {
            bail!(
                "SHA256 mismatch between SHA256SUMS.txt ({a}) and GitHub asset digest ({b}) for {}",
                asset.name
            );
        }
    }

    Ok(from_sums.or(from_digest))
}

// 校验压缩包内部路径是否安全且匹配目标二进制文件名，防止路径穿越
fn matches_safe_binary_path(entry_path: &Path, binary_name: &str) -> bool {
    if entry_path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return false;
    }
    entry_path.file_name() == Some(OsStr::new(binary_name))
}

/// 从内存中的 `.zip` 或 `.tar.gz` 压缩包字节提取目标可执行文件字节流。
pub fn extract_binary_from_archive(
    archive_bytes: &[u8],
    kind: ArchiveKind,
    binary_name: &str,
) -> Result<Vec<u8>> {
    match kind {
        ArchiveKind::Zip => {
            let mut zip = ZipArchive::new(Cursor::new(archive_bytes))
                .context("Failed to open downloaded zip archive")?;
            for idx in 0..zip.len() {
                let mut file = zip
                    .by_index(idx)
                    .with_context(|| format!("Failed reading zip entry #{idx}"))?;
                if file.is_dir() {
                    continue;
                }
                if let Some(enclosed) = file.enclosed_name() {
                    if matches_safe_binary_path(&enclosed, binary_name) {
                        let mut buf = Vec::with_capacity(file.size() as usize);
                        file.read_to_end(&mut buf)
                            .with_context(|| format!("Failed extracting '{binary_name}' from zip"))?;
                        return Ok(buf);
                    }
                }
            }
            bail!("Binary '{binary_name}' not found inside zip archive");
        }
        ArchiveKind::TarGz => {
            let gz = GzDecoder::new(Cursor::new(archive_bytes));
            let mut archive = Archive::new(gz);
            let entries = archive
                .entries()
                .context("Failed to iterate tar.gz archive entries")?;
            for entry_res in entries {
                let mut entry = entry_res.context("Failed reading tar.gz entry")?;
                // 仅提取普通文件条目，忽略目录与符号链接等特殊条目
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let path = entry
                    .path()
                    .context("Failed reading entry path in tar.gz")?
                    .into_owned();
                if matches_safe_binary_path(&path, binary_name) {
                    let mut buf = Vec::new();
                    entry
                        .read_to_end(&mut buf)
                        .with_context(|| format!("Failed extracting '{binary_name}' from tar.gz"))?;
                    return Ok(buf);
                }
            }
            bail!("Binary '{binary_name}' not found inside tar.gz archive");
        }
    }
}

/// 将新二进制安全写入目标路径同目录临时文件、按需校验启动能力并原子替换原可执行文件。
pub fn install_binary_to_path(
    target_exe: &Path,
    new_binary_bytes: &[u8],
    verify_run: bool,
) -> Result<()> {
    let parent = target_exe
        .parent()
        .context("Cannot determine parent directory of target executable")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("Failed to create target directory {}", parent.display()))?;

    let orig_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("qsw");
    let new_path = target_exe.with_file_name(format!("{orig_name}.new"));

    fs::write(&new_path, new_binary_bytes)
        .with_context(|| format!("Failed writing staged binary {}", new_path.display()))?;

    // 类 Unix 系统必须先赋予可执行权限（0o755）再进行试跑验证或替换
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(&new_path, perms)
            .with_context(|| format!("Failed setting executable mode on {}", new_path.display()))?;
    }

    if verify_run {
        let out = Command::new(&new_path)
            .arg("--version")
            .output()
            .with_context(|| {
                let _ = fs::remove_file(&new_path);
                format!("Failed executing staged binary {} --version", new_path.display())
            })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let _ = fs::remove_file(&new_path);
            bail!(
                "Staged binary verification failed with status {}: {}",
                out.status,
                stderr
            );
        }
    }

    #[cfg(windows)]
    {
        // Windows 不允许直接覆盖或删除正在运行的 `.exe`，但允许将其重命名为 `.old` 后再将 `.new` 移入原位
        let old_path = target_exe.with_file_name(format!("{orig_name}.old"));
        if old_path.exists() {
            let _ = fs::remove_file(&old_path);
        }
        let had_existing = target_exe.exists();
        if had_existing {
            fs::rename(target_exe, &old_path).with_context(|| {
                let _ = fs::remove_file(&new_path);
                format!(
                    "Failed moving current executable {} to {} (check write permissions)",
                    target_exe.display(),
                    old_path.display()
                )
            })?;
        }
        if let Err(err) = fs::rename(&new_path, target_exe) {
            // 若新文件移入失败，立即把 `.old` 回滚恢复到原路径
            if had_existing {
                let _ = fs::rename(&old_path, target_exe);
            }
            let _ = fs::remove_file(&new_path);
            return Err(err).with_context(|| {
                format!(
                    "Failed installing staged binary from {} to {}",
                    new_path.display(),
                    target_exe.display()
                )
            });
        }
        // 尝试清理 `.old`；若当前进程仍在运行它会自动留待下次启动时由 `cleanup_old_binary()` 清理
        let _ = fs::remove_file(&old_path);
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(&new_path, target_exe) {
            let _ = fs::remove_file(&new_path);
            return Err(err).with_context(|| {
                format!(
                    "Failed installing staged binary from {} to {}",
                    new_path.display(),
                    target_exe.display()
                )
            });
        }
    }

    Ok(())
}

/// 在程序启动阶段静默清理上次 Windows 自更新残留的 `<current_exe>.old` 文件。
pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
            let old_path = exe.with_file_name(format!("{name}.old"));
            if old_path.exists() {
                let _ = fs::remove_file(old_path);
            }
        }
    }
}

/// 下载目标平台 Release 压缩包、强制校验 SHA256、解包并安全替换当前运行的可执行文件。
pub async fn download_and_install_update(
    release: &ReleaseInfo,
    timeout_secs: u64,
    lang: Language,
    proxy: &ProxySettings,
) -> Result<PathBuf> {
    let target = current_platform_target()?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == target.asset_name)
        .with_context(|| {
            format!(
                "Release {} does not contain expected asset '{}'",
                release.tag_name, target.asset_name
            )
        })?;

    // 下载资产时绝不附带 GitHub Authorization 请求头，防止重定向到对象存储 CDN 时触发 400/403
    let dl_client = update_http_client(proxy)?;
    let timeout = Duration::from_secs(timeout_secs.max(120));

    match lang {
        Language::Zh => println!(
            "正在下载 {} ({} 字节)...",
            asset.name, asset.size
        ),
        Language::En => println!(
            "Downloading {} ({} bytes)...",
            asset.name, asset.size
        ),
    }

    let archive_resp = dl_client
        .get(&asset.browser_download_url)
        .timeout(timeout)
        .send()
        .await
        .with_context(|| format!("Failed downloading {}", asset.browser_download_url))?
        .error_for_status()
        .with_context(|| format!("HTTP error while downloading {}", asset.name))?;
    let archive_bytes = archive_resp
        .bytes()
        .await
        .context("Failed reading downloaded archive stream")?;

    // 若 Release 附带了 `SHA256SUMS.txt` 则一并下载，结合 `asset.digest` 进行交叉校验
    let sums_text =
        if let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") {
            let resp = dl_client
                .get(&sums_asset.browser_download_url)
                .timeout(timeout)
                .send()
                .await
                .context("Failed downloading SHA256SUMS.txt")?
                .error_for_status()
                .context("HTTP error while downloading SHA256SUMS.txt")?;
            Some(resp.text().await.context("Failed reading SHA256SUMS.txt")?)
        } else {
            None
        };

    match lang {
        Language::Zh => println!("正在校验 SHA256 完整性..."),
        Language::En => println!("Verifying SHA256 integrity..."),
    }

    let expected_sha = extract_expected_sha256(asset, sums_text.as_deref())?
        .with_context(|| {
            format!(
                "Release {} asset '{}' lacks SHA256 checksum metadata; aborting for safety",
                release.tag_name, asset.name
            )
        })?;
    let actual_sha = compute_sha256_hex(&archive_bytes);
    if actual_sha != expected_sha {
        bail!(
            "SHA256 verification failed for {}: expected {expected_sha}, got {actual_sha}",
            asset.name
        );
    }

    match lang {
        Language::Zh => println!("正在解压并验证新版本二进制..."),
        Language::En => println!("Extracting and verifying new binary..."),
    }

    let binary_bytes =
        extract_binary_from_archive(&archive_bytes, target.archive_kind, target.binary_name)?;

    let current_exe = std::env::current_exe()
        .context("Unable to resolve current executable path for replacement")?;
    install_binary_to_path(&current_exe, &binary_bytes, true)?;

    let cache = UpdateCheckCache {
        checked_at: Utc::now(),
        latest_tag: release.tag_name.clone(),
        latest_version: release.version.clone(),
        html_url: release.html_url.clone(),
    };
    let _ = save_update_cache(&cache);

    Ok(current_exe)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(
            SemVer::parse("v0.1.0"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 0,
                pre: None,
            })
        );
        assert_eq!(
            SemVer::parse("V1.2.3-rc.1+build.45"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3,
                pre: Some("rc.1".to_string()),
            })
        );
        assert!(SemVer::parse("0.2").is_none());
        assert!(SemVer::parse("v1.0.0-").is_none());
        assert!(SemVer::parse("abc").is_none());

        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.10", "0.2.0"));
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(is_newer_version("0.2.0-alpha.2", "0.2.0-alpha.10"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
    }

    #[test]
    fn platform_target_mapping() {
        let win = resolve_platform_target("windows", "x86_64").unwrap();
        assert_eq!(win.asset_name, "qsw-windows-x64.zip");
        assert_eq!(win.binary_name, "qsw.exe");
        assert_eq!(win.archive_kind, ArchiveKind::Zip);

        let mac_intel = resolve_platform_target("macos", "x86_64").unwrap();
        assert_eq!(mac_intel.asset_name, "qsw-macos-x64.tar.gz");
        assert_eq!(mac_intel.binary_name, "qsw");
        assert_eq!(mac_intel.archive_kind, ArchiveKind::TarGz);

        let mac_arm = resolve_platform_target("macos", "aarch64").unwrap();
        assert_eq!(mac_arm.asset_name, "qsw-macos-arm64.tar.gz");
        assert_eq!(mac_arm.binary_name, "qsw");
        assert_eq!(mac_arm.archive_kind, ArchiveKind::TarGz);

        assert!(resolve_platform_target("linux", "x86_64").is_err());
    }

    #[test]
    fn sha256_hashing_and_sums_parsing() {
        assert_eq!(
            compute_sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let sums = "\
0be6cf572db28a9078c2eea3fc43d2093a62adbb92197f81ccd8651149f220bc  qsw-macos-arm64.tar.gz
12663E4F6AD494E0D74C5FC4192FDB412790E2EF77876C7389DA97BA9DC23ED4 *./qsw-macos-x64.tar.gz
132ce8556fd54dc9d6c651d39857cbc48ce9c6483f698b972c97398c07b81814  qsw-windows-x64.zip
";
        assert_eq!(
            parse_sha256sums(sums, "qsw-macos-x64.tar.gz").as_deref(),
            Some("12663e4f6ad494e0d74c5fc4192fdb412790e2ef77876c7389da97ba9dc23ed4")
        );
        assert!(parse_sha256sums(sums, "unknown.zip").is_none());

        let asset_ok = ReleaseAsset {
            name: "qsw-windows-x64.zip".to_string(),
            browser_download_url: "https://example.com/a.zip".to_string(),
            size: 100,
            digest: Some(
                "sha256:132ce8556fd54dc9d6c651d39857cbc48ce9c6483f698b972c97398c07b81814"
                    .to_string(),
            ),
        };
        assert_eq!(
            extract_expected_sha256(&asset_ok, Some(sums)).unwrap().as_deref(),
            Some("132ce8556fd54dc9d6c651d39857cbc48ce9c6483f698b972c97398c07b81814")
        );

        let asset_mismatch = ReleaseAsset {
            digest: Some(
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
            ),
            ..asset_ok
        };
        assert!(extract_expected_sha256(&asset_mismatch, Some(sums)).is_err());
    }

    #[test]
    fn extract_binary_from_zip_and_targz() {
        let fake_bin = b"MZ-FAKE-QSW-BINARY-DATA";
        let fake_readme = b"# readme";

        // 构造内存 .zip 包并测试提取与缺失报错
        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut zip_buf);
            let opts = SimpleFileOptions::default();
            zw.start_file("README.md", opts).unwrap();
            zw.write_all(fake_readme).unwrap();
            zw.start_file("qsw.exe", opts).unwrap();
            zw.write_all(fake_bin).unwrap();
            zw.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();
        let extracted_zip =
            extract_binary_from_archive(&zip_bytes, ArchiveKind::Zip, "qsw.exe").unwrap();
        assert_eq!(extracted_zip, fake_bin);
        assert!(extract_binary_from_archive(&zip_bytes, ArchiveKind::Zip, "missing.exe").is_err());

        // 构造内存 .tar.gz 包并测试提取与缺失报错
        let mut tar_gz_buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut tar_gz_buf, Compression::default());
            let mut builder = tar::Builder::new(enc);

            let mut hdr_readme = tar::Header::new_gnu();
            hdr_readme.set_size(fake_readme.len() as u64);
            hdr_readme.set_mode(0o644);
            hdr_readme.set_cksum();
            builder
                .append_data(&mut hdr_readme, "README.md", &fake_readme[..])
                .unwrap();

            let mut hdr_bin = tar::Header::new_gnu();
            hdr_bin.set_size(fake_bin.len() as u64);
            hdr_bin.set_mode(0o755);
            hdr_bin.set_cksum();
            builder
                .append_data(&mut hdr_bin, "qsw", &fake_bin[..])
                .unwrap();

            let enc = builder.into_inner().unwrap();
            enc.finish().unwrap();
        }
        let extracted_tar =
            extract_binary_from_archive(&tar_gz_buf, ArchiveKind::TarGz, "qsw").unwrap();
        assert_eq!(extracted_tar, fake_bin);
        assert!(extract_binary_from_archive(&tar_gz_buf, ArchiveKind::TarGz, "other").is_err());
    }

    #[test]
    fn install_binary_replaces_existing_file_cleanly() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("qsw.exe");
        fs::write(&target, b"old-binary-bytes").unwrap();

        install_binary_to_path(&target, b"new-binary-bytes", false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-binary-bytes");
        assert!(!dir.path().join("qsw.exe.new").exists());
        assert!(!dir.path().join("qsw.exe.old").exists());
    }

    #[test]
    fn update_cache_json_roundtrip() {
        let cache = UpdateCheckCache {
            checked_at: Utc::now(),
            latest_tag: "v0.2.0".to_string(),
            latest_version: "0.2.0".to_string(),
            html_url: "https://github.com/guiqingle520/qoderSwitchCountTool/releases/tag/v0.2.0"
                .to_string(),
        };
        let json = serde_json::to_string(&cache).unwrap();
        let decoded: UpdateCheckCache = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.latest_tag, "v0.2.0");
        assert_eq!(decoded.latest_version, "0.2.0");
        assert_eq!(decoded.html_url, cache.html_url);
    }
}
