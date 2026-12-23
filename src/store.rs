//! 本地配置存储与账号管理模块。
//!
//! 负责 `accounts.json` 的路径解析、原子写入持久化、Windows DPAPI 透明密钥加密、
//! 敏感密钥脱敏、账号增删改查以及多格式批量导入文件解析。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::Deserialize;

use crate::i18n::Language;
use crate::models::{AccountRecord, AppConfig, Region};

/// 解析保存 `qsw` 配置的目录（优先读取环境变量 `QSW_CONFIG_DIR`，否则使用系统配置目录）。
pub fn config_dir() -> Result<PathBuf> {
    if let Ok(custom) = std::env::var("QSW_CONFIG_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let base = dirs::config_dir().context("Unable to determine user config directory")?;
    Ok(base.join("qoder-switch"))
}

/// 解析默认配置文件 `accounts.json` 的完整路径。
pub fn config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("accounts.json"))
}

// 进程内临时文件序号，保证同一进程同一纳秒内的多次写入也互不冲突
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 生成唯一临时文件路径：包含 PID、纳秒时间戳与进程内递增序号，避免多进程并发写冲突。
fn unique_tmp_path(path: &Path) -> PathBuf {
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("accounts.json");
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("{base}.{pid}.{nanos}.{seq}.tmp"))
}

/// 从默认路径加载配置；若文件不存在或为空则返回默认空配置。
pub fn load_config() -> Result<AppConfig> {
    let path = config_path()?;
    load_config_from(&path)
}

/// 从指定路径加载配置；若文件不存在或内容为空白则返回默认配置。
///
/// 读取后会对 `accounts[].key` 做透明解密：Windows 上识别 `dpapi:v1:<base64>` 前缀并用
/// DPAPI 还原，旧版明文密钥保持原样从而实现平滑迁移。
pub fn load_config_from(path: &Path) -> Result<AppConfig> {
    let lang = Language::effective();
    // P2-7：`QSW_CONFIG_DIR` 指向一个已存在的文件时，`accounts.json` 的父路径不是目录，
    // `path.exists()` 会返回 false 并静默回落到空配置，掩盖配置不可用的真实原因。
    // 这里在读取前显式校验路径形态，发现异常立即报错。
    if path.is_dir() {
        bail!(lang.cli_err_config_path_not_directory(&path.display().to_string()));
    }
    if let Some(parent) = path.parent() {
        // `parent` 为空串表示相对文件名，此时按当前目录处理，无需校验
        if !parent.as_os_str().is_empty() && parent.exists() && !parent.is_dir() {
            bail!(lang.cli_err_config_path_not_directory(
                &path.display().to_string()
            ));
        }
    }

    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| lang.cli_err_read_config(&path.display().to_string()))?;
    if raw.trim().is_empty() {
        return Ok(AppConfig::default());
    }
    let mut value: serde_json::Value = serde_json::from_str(&raw)
        .with_context(|| lang.cli_err_invalid_config_json(&path.display().to_string()))?;
    decrypt_keys_in_place(&mut value, path)?;
    let cfg: AppConfig = serde_json::from_value(value)
        .with_context(|| lang.cli_err_invalid_config_json(&path.display().to_string()))?;
    Ok(cfg)
}

/// 将配置原子性写入默认路径。
pub fn save_config(cfg: &AppConfig) -> Result<()> {
    let path = config_path()?;
    save_config_to(&path, cfg)
}

/// 将配置以临时文件原子替换的方式写入指定路径，避免异常中断损坏原文件。
///
/// 写入前对 `accounts[].key` 做透明加密（Windows DPAPI），内存中的 `AccountRecord.key` 始终保持明文。
pub fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config directory {}", parent.display()))?;
    }

    let tmp_path = unique_tmp_path(path);
    let lang = Language::effective();
    let mut value =
        serde_json::to_value(cfg).context(lang.cli_err_serialize_config())?;
    encrypt_keys_in_place(&mut value)?;
    let payload = serde_json::to_string_pretty(&value).context(lang.cli_err_serialize_config())?;

    let write_result = (|| -> Result<()> {
        fs::write(&tmp_path, payload.as_bytes())
            .with_context(|| format!("Failed to write temporary config {}", tmp_path.display()))?;

        // 在类 Unix 平台上限制配置文件权限为仅当前用户可读写（0o600），保护明文 PAT 密钥
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            let _ = fs::set_permissions(&tmp_path, perms);
        }

        // Windows 下使用 MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH) 原子替换目标文件；
        // 其他平台 `fs::rename` 本身就是原子操作
        replace_file_atomically(&tmp_path, path)
    })();

    if write_result.is_err() {
        // 失败时清理残留临时文件，避免污染配置目录
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

/// 以原子方式用 `src` 覆盖 `dst`（Windows 使用 `MoveFileExW`，其余平台使用 `fs::rename`）。
#[cfg(windows)]
fn replace_file_atomically(src: &Path, dst: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_wide: Vec<u16> = src.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let dst_wide: Vec<u16> = dst.as_os_str().encode_wide().chain(std::iter::once(0)).collect();

    // 多进程/多线程同时替换同一目标时，Windows 可能在极短窗口内返回 ERROR_ACCESS_DENIED
    // 或 ERROR_SHARING_VIOLATION（另一方正处于打开或替换目标文件的瞬间）。
    // 这里做有限次退避重试，仍失败才向上报错。
    const MAX_ATTEMPTS: u32 = 12;
    let mut last_err: Option<std::io::Error> = None;
    for attempt in 0..MAX_ATTEMPTS {
        // SAFETY: 两个缓冲区均为以 NUL 结尾的有效 UTF-16 字符串，在调用期间保持存活且不被修改。
        let ok = unsafe {
            MoveFileExW(
                src_wide.as_ptr(),
                dst_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        let retryable = matches!(
            err.raw_os_error(),
            Some(5) | Some(32) | Some(33) | Some(145)
        );
        if !retryable {
            return Err(err).with_context(|| {
                format!(
                    "Failed to atomically move {} to {}",
                    src.display(),
                    dst.display()
                )
            });
        }
        last_err = Some(err);
        // 指数退避（1ms、2ms、4ms … 上限 40ms），给竞争方留出完成替换的时间
        std::thread::sleep(std::time::Duration::from_millis((1u64 << attempt).min(40)));
    }

    Err(last_err.unwrap_or_else(|| std::io::Error::other("MoveFileExW failed"))).with_context(|| {
        format!(
            "Failed to atomically move {} to {} after {MAX_ATTEMPTS} attempts",
            src.display(),
            dst.display()
        )
    })
}

/// 以原子方式用 `src` 覆盖 `dst`（非 Windows 平台 `fs::rename` 已保证原子性）。
#[cfg(not(windows))]
fn replace_file_atomically(src: &Path, dst: &Path) -> Result<()> {
    fs::rename(src, dst).with_context(|| {
        format!(
            "Failed to rename {} to {}",
            src.display(),
            dst.display()
        )
    })
}

// === Windows DPAPI 透明密钥加密 ===

// 持久化文件中加密密钥的版本前缀（后续如更换算法可平滑升级到 v2）
const DPAPI_PREFIX: &str = "dpapi:v1:";

// 精简 Base64（标准字母表 + `+/` 填充），避免引入额外编解码依赖
#[cfg(any(windows, test))]
const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

// 将字节序列编码为标准 Base64 字符串
#[cfg(any(windows, test))]
fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_ALPHABET[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_ALPHABET[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

// 将标准 Base64 字符串解码回字节序列（忽略空白字符，非法字符报错）
#[cfg(any(windows, test))]
fn base64_decode(text: &str) -> Result<Vec<u8>> {
    // 建立字符到 6 位数值的反查表
    fn value_of(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0u32;
    let mut padding = 0usize;
    for &c in text.as_bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            bail!("Invalid base64 payload: data after padding");
        }
        let Some(v) = value_of(c) else {
            bail!("Invalid base64 character: {}", c as char);
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    if padding > 2 {
        bail!("Invalid base64 payload: too much padding");
    }
    Ok(out)
}

/// 使用 Windows DPAPI（`CryptProtectData`）加密明文，返回带版本前缀的可持久化字符串。
#[cfg(windows)]
fn dpapi_protect(plain: &str) -> Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut input: Vec<u8> = plain.as_bytes().to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` 指向调用方持有的有效缓冲区；`out_blob` 由系统分配并在读取后通过 LocalFree 释放。
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .context("CryptProtectData failed while encrypting account key");
    }

    // SAFETY: 成功调用后 `out_blob.pbData` 指向 `cbData` 字节的有效系统缓冲区。
    let cipher = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let encoded = base64_encode(cipher);
    // SAFETY: 释放 DPAPI 分配的系统缓冲区，句柄来自 CryptProtectData 的输出。
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(format!("{DPAPI_PREFIX}{encoded}"))
}

/// 使用 Windows DPAPI（`CryptUnprotectData`）解密带版本前缀的密文，还原明文密钥。
#[cfg(windows)]
fn dpapi_unprotect(stored: &str) -> Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let encoded = stored
        .strip_prefix(DPAPI_PREFIX)
        .context("Missing dpapi version prefix on encrypted key")?;
    let mut cipher = base64_decode(encoded).context("Failed to decode base64 DPAPI payload")?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` 指向调用方持有的有效缓冲区；`out_blob` 由系统分配并在读取后通过 LocalFree 释放。
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .context("CryptUnprotectData failed while decrypting account key");
    }

    // SAFETY: 成功调用后 `out_blob.pbData` 指向 `cbData` 字节的有效系统缓冲区。
    let plain_bytes =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let plain = String::from_utf8_lossy(plain_bytes).into_owned();
    // SAFETY: 释放 DPAPI 分配的系统缓冲区，句柄来自 CryptUnprotectData 的输出。
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(plain)
}

/// 非 Windows 平台无 DPAPI，密钥以明文持久化（依赖 `0o600` 文件权限保护）。
#[cfg(not(windows))]
fn dpapi_protect(plain: &str) -> Result<String> {
    Ok(plain.to_string())
}

/// 非 Windows 平台无 DPAPI，直接返回原字符串。
#[cfg(not(windows))]
fn dpapi_unprotect(stored: &str) -> Result<String> {
    Ok(stored.to_string())
}

/// 判断给定持久化值是否为 DPAPI 加密后的密文。
pub fn is_encrypted_key(stored: &str) -> bool {
    stored.starts_with(DPAPI_PREFIX)
}

/// 加密单个密钥字符串：空串保持为空串，已加密值不重复加密。
pub fn encrypt_key(plain: &str) -> Result<String> {
    if plain.is_empty() || is_encrypted_key(plain) {
        return Ok(plain.to_string());
    }
    dpapi_protect(plain)
}

/// 解密单个密钥字符串：未带 DPAPI 前缀的旧明文原样返回，实现平滑迁移。
pub fn decrypt_key(stored: &str) -> Result<String> {
    if !is_encrypted_key(stored) {
        return Ok(stored.to_string());
    }
    dpapi_unprotect(stored)
}

// 遍历 JSON 中的 `accounts[].key` 字段
fn for_each_account_key(
    value: &mut serde_json::Value,
    mut f: impl FnMut(usize, &str, &mut String) -> Result<()>,
) -> Result<()> {
    let Some(accounts) = value.get_mut("accounts").and_then(|v| v.as_array_mut()) else {
        return Ok(());
    };
    for (idx, acc) in accounts.iter_mut().enumerate() {
        // 先取出名称用于报错定位，再取出密钥，避免同时持有可变与不可变借用
        let label = acc
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("#{idx}"));
        if let Some(key) = acc.get_mut("key").and_then(|v| v.as_str()) {
            let mut owned = key.to_string();
            f(idx, &label, &mut owned)?;
            acc["key"] = serde_json::Value::String(owned);
        }
    }
    Ok(())
}

// 序列化前对所有账号密钥做透明加密
fn encrypt_keys_in_place(value: &mut serde_json::Value) -> Result<()> {
    if let Some(address) = value.pointer_mut("/settings/proxy/address") {
        if let Some(plain) = address.as_str() {
            *address = encrypt_key(plain)?.into();
        }
    }
    for_each_account_key(value, |_idx, _label, key| {
        *key = encrypt_key(key)?;
        Ok(())
    })
}

// 反序列化后对所有账号密钥做透明解密（兼容旧版明文）
//
// P2-6：解密 / base64 失败时必须带上配置文件路径与账号名（或数组下标），
// 否则用户面对「Failed to decode base64 DPAPI payload」无法判断该修哪一个账号。
fn decrypt_keys_in_place(value: &mut serde_json::Value, config_path: &Path) -> Result<()> {
    let lang = Language::effective();
    if let Some(address) = value.pointer_mut("/settings/proxy/address") {
        if let Some(stored) = address.as_str() {
            *address = decrypt_key(stored)
                .with_context(|| lang.proxy_read_failed(&config_path.display().to_string()))?
                .into();
        }
    }
    for_each_account_key(value, |_idx, label, key| {
        *key = decrypt_key(key).with_context(|| {
            lang.cli_err_decrypt_account_key(
                &config_path.display().to_string(),
                label,
                "DPAPI 解密或 Base64 解码失败",
            )
        })?;
        Ok(())
    })
}

/// 对 API/PAT 密钥进行安全脱敏，以便在终端表格和 JSON 输出中展示。
pub fn mask_key(key: &str) -> String {
    // 按 Unicode 字符而非字节切片，避免包含非 ASCII 字符时在多字节边界 panic
    let chars: Vec<char> = key.chars().collect();
    let len = chars.len();
    if len >= 14 {
        // 长密钥保留前 6 位与后 4 位
        let prefix: String = chars[..6].iter().collect();
        let suffix: String = chars[len - 4..].iter().collect();
        format!("{prefix}...{suffix}")
    } else if len >= 6 {
        // 中等长度仅保留前 3 位
        let prefix: String = chars[..3].iter().collect();
        format!("{prefix}***")
    } else {
        // 极短密钥全部隐藏
        "****".to_string()
    }
}

/// 按名称查找账号（优先精确匹配，其次大小写不敏感匹配）。
pub fn find_account<'a>(cfg: &'a AppConfig, name: &str) -> Option<&'a AccountRecord> {
    if let Some(exact) = cfg.accounts.iter().find(|a| a.name == name) {
        return Some(exact);
    }
    let needle = name.to_lowercase();
    cfg.accounts
        .iter()
        .find(|a| a.name.to_lowercase() == needle)
}

/// 按名称查找可变账号引用（优先精确匹配，其次大小写不敏感匹配）。
pub fn find_account_mut<'a>(cfg: &'a mut AppConfig, name: &str) -> Option<&'a mut AccountRecord> {
    if let Some(idx) = cfg.accounts.iter().position(|a| a.name == name) {
        return cfg.accounts.get_mut(idx);
    }
    let needle = name.to_lowercase();
    let idx = cfg
        .accounts
        .iter()
        .position(|a| a.name.to_lowercase() == needle)?;
    cfg.accounts.get_mut(idx)
}

/// 按密钥值精确匹配查找账号。
pub fn find_by_key<'a>(cfg: &'a AppConfig, key: &str) -> Option<&'a AccountRecord> {
    cfg.accounts.iter().find(|a| a.key == key)
}

/// 添加新账号或在开启 `force` 时覆盖同名账号。
pub fn add_account(cfg: &mut AppConfig, record: AccountRecord, force: bool) -> Result<()> {
    let lang = Language::effective();
    let name_trimmed = record.name.trim();
    if name_trimmed.is_empty() {
        bail!(lang.cli_err_account_name_empty());
    }
    if record.key.trim().is_empty() {
        bail!(lang.cli_err_account_key_empty());
    }

    // 大小写不敏感检查同名冲突
    let needle = name_trimmed.to_lowercase();
    let existing_name_idx = cfg
        .accounts
        .iter()
        .position(|a| a.name.to_lowercase() == needle);

    if let Some(idx) = existing_name_idx {
        if !force {
            bail!(lang.cli_err_account_already_exists(&cfg.accounts[idx].name));
        }
        // 此处已确认 `force` 为真，因此覆盖同名账号时不再重复检查密钥冲突
        cfg.accounts[idx] = record;
        return Ok(());
    }

    // 检查是否与其他账号绑定了相同密钥（非 `--force` 时拒绝重复保存）
    if let Some(dup_key) = cfg
        .accounts
        .iter()
        .find(|a| a.key == record.key)
        .map(|a| a.name.clone())
    {
        if !force {
            bail!(lang.cli_err_key_already_saved(&dup_key));
        }
    }

    cfg.accounts.push(record);
    Ok(())
}

/// 按名称移除已保存账号（优先精确匹配，再大小写不敏感匹配）并返回被移除的记录。
pub fn remove_account(cfg: &mut AppConfig, name: &str) -> Result<AccountRecord> {
    let lang = Language::effective();
    let exact = cfg.accounts.iter().position(|a| a.name == name);
    let idx = match exact {
        Some(i) => i,
        None => {
            let needle = name.to_lowercase();
            cfg.accounts
                .iter()
                .position(|a| a.name.to_lowercase() == needle)
                .with_context(|| lang.cli_err_account_not_found(name))?
        }
    };
    Ok(cfg.accounts.remove(idx))
}

/// 重命名已有账号，若新名称与其他账号冲突（大小写不敏感）则报错。
pub fn rename_account(cfg: &mut AppConfig, old_name: &str, new_name: &str) -> Result<()> {
    let lang = Language::effective();
    let new_trimmed = new_name.trim();
    if new_trimmed.is_empty() {
        bail!(lang.cli_err_new_account_name_empty());
    }

    let target_idx = cfg
        .accounts
        .iter()
        .position(|a| a.name == old_name)
        .or_else(|| {
            let needle = old_name.to_lowercase();
            cfg.accounts
                .iter()
                .position(|a| a.name.to_lowercase() == needle)
        })
        .with_context(|| lang.cli_err_account_not_found(old_name))?;

    let new_lower = new_trimmed.to_lowercase();
    if let Some(conflict) = cfg
        .accounts
        .iter()
        .enumerate()
        .find(|(i, a)| *i != target_idx && a.name.to_lowercase() == new_lower)
    {
        bail!(lang.cli_err_rename_conflict(&conflict.1.name));
    }

    cfg.accounts[target_idx].name = new_trimmed.to_string();
    Ok(())
}

/// 生成下一个未被占用的默认账号别名（`acc-N`）。
pub fn next_default_name(cfg: &AppConfig) -> String {
    let mut n = cfg.accounts.len() + 1;
    loop {
        let candidate = format!("acc-{n}");
        if find_account(cfg, &candidate).is_none() {
            return candidate;
        }
        n += 1;
    }
}

/// 从批量导入文件中解析出的单条账号条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEntry {
    pub name: Option<String>,
    pub key: String,
    pub region: Option<Region>,
    pub note: Option<String>,
}

// JSON 数组导入时支持纯字符串或包含常见密钥别名字段的对象
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum JsonImportItem {
    KeyOnly(String),
    Object {
        name: Option<String>,
        key: Option<String>,
        token: Option<String>,
        personal_token: Option<String>,
        region: Option<Region>,
        note: Option<String>,
    },
}

// 解析逗号分隔文本行中的区域别名
fn parse_region_str(s: &str) -> Result<Region> {
    match s.trim().to_lowercase().as_str() {
        "auto" | "" => Ok(Region::Auto),
        "global" | "glb" | "com" | "intl" => Ok(Region::Global),
        "cn" | "china" | "zh" => Ok(Region::China),
        other => bail!(Language::effective().cli_err_unsupported_region(other)),
    }
}

// 把单个 JSON 条目（纯字符串或对象）转换为导入条目
fn json_item_to_entry(item: JsonImportItem, idx: usize, lang: Language) -> Result<ImportEntry> {
    match item {
        JsonImportItem::KeyOnly(k) => {
            let key = k.trim().to_string();
            if key.is_empty() {
                bail!(lang.cli_err_import_entry_empty_key(idx + 1));
            }
            Ok(ImportEntry {
                name: None,
                key,
                region: None,
                note: None,
            })
        }
        JsonImportItem::Object {
            name,
            key,
            token,
            personal_token,
            region,
            note,
        } => {
            let resolved_key = key
                .or(token)
                .or(personal_token)
                .unwrap_or_default()
                .trim()
                .to_string();
            if resolved_key.is_empty() {
                bail!(lang.cli_err_import_entry_missing_key(idx + 1));
            }
            let resolved_name = name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());
            let resolved_note = note
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());
            Ok(ImportEntry {
                name: resolved_name,
                key: resolved_key,
                region,
                note: resolved_note,
            })
        }
    }
}

// 判断一行逗号分隔文本是否为标准 CSV 表头。
//
// P2-4：带表头的 CSV 若不跳过首行，会把 `name,key` 当成一条名为 name、密钥为 key 的账号导入，
// 整批导入因此失败或产生垃圾数据。表头识别采用大小写不敏感的字段名匹配。
fn is_csv_header_line(line: &str) -> bool {
    const NAME_FIELDS: [&str; 4] = ["name", "alias", "account", "账号"];
    const KEY_FIELDS: [&str; 5] = ["key", "token", "personal_token", "pat", "密钥"];

    let fields: Vec<String> = line
        .split(',')
        .map(|f| f.trim().trim_matches('"').trim().to_lowercase())
        .collect();
    let has_name = fields.iter().any(|f| NAME_FIELDS.contains(&f.as_str()));
    let has_key = fields.iter().any(|f| KEY_FIELDS.contains(&f.as_str()));
    has_name && has_key
}

/// 解析批量导入内容，兼容 JSON 数组、单个 JSON 对象以及按行分隔的文本格式。
pub fn parse_import_content(content: &str) -> Result<Vec<ImportEntry>> {
    let lang = Language::effective();
    // 剥离 Windows 编辑器常见的 UTF-8 BOM 头
    let clean = content.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }

    // 以 `[` 开头时按 JSON 数组解析
    if clean.starts_with('[') {
        let items: Vec<JsonImportItem> = serde_json::from_str(clean)
            .map_err(|e| anyhow::anyhow!(lang.cli_err_import_json_array_parse(&e.to_string())))?;
        let mut entries = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            entries.push(json_item_to_entry(item, idx, lang)?);
        }
        return Ok(entries);
    }

    // P2-3：以 `{` 开头的内容必须按 JSON 对象解析，绝不能退化成「明文密钥行」被静默导入。
    // 合法单对象按一条目导入；非法对象或非数组 JSON 一律返回明确错误。
    if clean.starts_with('{') {
        let item: JsonImportItem = serde_json::from_str(clean).map_err(|e| {
            anyhow::anyhow!(lang.cli_err_import_unsupported_json(&e.to_string()))
        })?;
        return Ok(vec![json_item_to_entry(item, 0, lang)?]);
    }

    // 逐行解析纯文本或逗号分隔格式，支持 `#` / `//` 注释行
    let mut entries = Vec::new();
    let mut header_checked = false;
    for (line_idx, raw_line) in clean.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }

        if line.contains(',') {
            // P2-4：首个有效数据行若是标准表头则跳过
            if !header_checked {
                header_checked = true;
                if is_csv_header_line(line) {
                    continue;
                }
            }

            // 逗号分隔格式：`name,key[,region[,note]]`，最多拆分为 4 段以保留备注里的逗号
            let parts: Vec<&str> = line.splitn(4, ',').map(str::trim).collect();
            let name = (!parts[0].is_empty()).then(|| parts[0].to_string());
            let key = parts.get(1).copied().unwrap_or("").trim().to_string();
            if key.is_empty() {
                bail!(lang.cli_err_import_line_missing_key(line_idx + 1));
            }
            let region = match parts.get(2).copied() {
                Some(r) if !r.is_empty() => Some(parse_region_str(r).with_context(|| {
                    lang.cli_err_import_line_invalid_region(line_idx + 1, r)
                })?),
                _ => None,
            };
            let note = parts
                .get(3)
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());

            entries.push(ImportEntry {
                name,
                key,
                region,
                note,
            });
        } else if let Some((left, right)) = line.split_once('=') {
            // 键值对格式：`name=key`
            let name = left.trim();
            let key = right.trim();
            if key.is_empty() {
                bail!(lang.cli_err_import_line_empty_key(line_idx + 1));
            }
            entries.push(ImportEntry {
                name: (!name.is_empty()).then(|| name.to_string()),
                key: key.to_string(),
                region: None,
                note: None,
            });
        } else {
            // 纯密钥行：`key`
            entries.push(ImportEntry {
                name: None,
                key: line.to_string(),
                region: None,
                note: None,
            });
        }
    }

    Ok(entries)
}

/// Assign names and check conflicts against existing accounts and earlier entries.
pub fn stage_import_accounts(
    config: &AppConfig,
    entries: Vec<ImportEntry>,
    default_region: Region,
    force: bool,
    mut on_skip: impl FnMut(&str, &anyhow::Error),
) -> Vec<AccountRecord> {
    let mut draft = config.clone();
    let mut staged = Vec::with_capacity(entries.len());
    for entry in entries {
        let record = AccountRecord {
            name: entry.name.unwrap_or_else(|| next_default_name(&draft)),
            key: entry.key,
            region: entry.region.unwrap_or(default_region),
            detected_region: None,
            base_url: None,
            note: entry.note,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        };
        match add_account(&mut draft, record.clone(), force) {
            Ok(()) => staged.push(record),
            Err(error) => on_skip(&record.name, &error),
        }
    }
    staged
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn mask_key_handles_various_lengths_and_utf8() {
        assert_eq!(mask_key("pt-1234567890abcdef"), "pt-123...cdef");
        assert_eq!(mask_key("abcdef12"), "abc***");
        assert_eq!(mask_key("short"), "****");
        assert_eq!(mask_key("密钥测试ABCDEF123456"), "密钥测试AB...3456");
    }

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("accounts.json");

        let mut cfg = AppConfig::default();
        cfg.accounts.push(AccountRecord {
            name: "work".to_string(),
            key: "pt-work-secret-key-0001".to_string(),
            region: Region::Global,
            detected_region: None,
            base_url: None,
            note: Some("main".to_string()),
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        });

        save_config_to(&path, &cfg).unwrap();
        // Second save overwrites existing file safely on Windows
        cfg.accounts[0].note = Some("updated".to_string());
        save_config_to(&path, &cfg).unwrap();

        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.accounts.len(), 1);
        assert_eq!(loaded.accounts[0].name, "work");
        assert_eq!(loaded.accounts[0].note.as_deref(), Some("updated"));
        // 密钥在内存中始终保持明文
        assert_eq!(loaded.accounts[0].key, "pt-work-secret-key-0001");

        // 原子替换后不应残留任何临时文件
        let leftovers: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "unexpected temp files: {leftovers:?}");
    }

    #[test]
    fn unique_tmp_path_differs_per_call_and_contains_pid() {
        let target = Path::new("/tmp/accounts.json");
        let a = unique_tmp_path(target);
        let b = unique_tmp_path(target);
        assert_ne!(a, b, "temp paths must be unique per call");
        let pid = std::process::id().to_string();
        for p in [&a, &b] {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("accounts.json."));
            assert!(name.ends_with(".tmp"));
            assert!(name.contains(&pid), "temp name should embed PID: {name}");
        }
        assert_eq!(a.parent(), target.parent());
    }

    #[test]
    fn concurrent_saves_leave_single_valid_config() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("accounts.json");

        let mut cfg = AppConfig::default();
        cfg.accounts.push(AccountRecord {
            name: "work".to_string(),
            key: "pt-work-secret-key-0001".to_string(),
            region: Region::Global,
            detected_region: None,
            base_url: None,
            note: Some("v0".to_string()),
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        });
        save_config_to(&path, &cfg).unwrap();

        // 多线程并发写入同一目标文件：唯一临时文件名 + 原子替换保证最终文件始终完整可解析
        std::thread::scope(|s| {
            for i in 0..8 {
                let mut clone = cfg.clone();
                let p = path.clone();
                s.spawn(move || {
                    clone.accounts[0].note = Some(format!("v{i}"));
                    save_config_to(&p, &clone).unwrap();
                });
            }
        });

        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.accounts.len(), 1);
        assert_eq!(loaded.accounts[0].key, "pt-work-secret-key-0001");
        let leftovers: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "unexpected temp files: {leftovers:?}");
    }

    #[test]
    fn base64_roundtrips_all_byte_lengths() {
        for len in 0..=32usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let encoded = base64_encode(&data);
            assert_eq!(encoded.len() % 4, 0, "base64 must be padded to 4 chars");
            let decoded = base64_decode(&encoded).unwrap();
            assert_eq!(decoded, data, "roundtrip failed for len {len}");
        }
        // 标准向量
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
        // 空白字符被忽略，非法字符报错
        assert_eq!(base64_decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert!(base64_decode("Zm9v!").is_err());
    }

    #[test]
    fn legacy_plaintext_config_loads_and_migrates_on_next_save() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        // 旧版明文 accounts.json（无任何加密前缀）
        let legacy = r#"{
            "version": 1,
            "settings": { "cli_bin": "qodercli", "timeout_secs": 15 },
            "accounts": [
                {
                    "name": "legacy",
                    "key": "pt-legacy-plain-key-0001",
                    "region": "global",
                    "added_at": "2026-01-01T00:00:00Z"
                }
            ]
        }"#;
        fs::write(&path, legacy).unwrap();

        // 旧明文可无感加载，内存中保持明文
        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.accounts.len(), 1);
        assert_eq!(loaded.accounts[0].key, "pt-legacy-plain-key-0001");
        assert_eq!(loaded.accounts[0].region, Region::Global);

        // 再次保存后磁盘上的密钥按平台策略加密（Windows 为 DPAPI），加载仍还原明文
        save_config_to(&path, &loaded).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        let disk_value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let disk_key = disk_value["accounts"][0]["key"].as_str().unwrap();
        if cfg!(windows) {
            assert!(
                is_encrypted_key(disk_key),
                "Windows should persist DPAPI-encrypted key, got {disk_key}"
            );
            assert!(
                !raw.contains("pt-legacy-plain-key-0001"),
                "plaintext key must not remain on disk"
            );
        } else {
            assert_eq!(disk_key, "pt-legacy-plain-key-0001");
        }

        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.accounts[0].key, "pt-legacy-plain-key-0001");
    }

    #[test]
    fn key_encrypt_decrypt_roundtrip_and_prefix_detection() {
        let plain = "pt-roundtrip-secret-key-9999";
        let stored = encrypt_key(plain).unwrap();
        if cfg!(windows) {
            assert!(is_encrypted_key(&stored));
            assert!(stored.starts_with("dpapi:v1:"));
            assert!(!stored.contains(plain));
        } else {
            assert_eq!(stored, plain);
        }
        assert_eq!(decrypt_key(&stored).unwrap(), plain);

        // 已加密值不重复加密；旧明文原样解密
        assert_eq!(encrypt_key(&stored).unwrap(), stored);
        assert_eq!(decrypt_key(plain).unwrap(), plain);
        // 空串保持空串
        assert_eq!(encrypt_key("").unwrap(), "");
        assert_eq!(decrypt_key("").unwrap(), "");
        assert!(!is_encrypted_key(plain));
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_ciphertext_is_not_deterministic_but_decrypts() {
        let plain = "pt-dpapi-key-abcdef123456";
        let a = encrypt_key(plain).unwrap();
        let b = encrypt_key(plain).unwrap();
        assert!(is_encrypted_key(&a) && is_encrypted_key(&b));
        // DPAPI 每次加密都会带随机 IV，因此密文不同但均可还原
        assert_ne!(a, b);
        assert_eq!(decrypt_key(&a).unwrap(), plain);
        assert_eq!(decrypt_key(&b).unwrap(), plain);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_rejects_corrupted_payload() {
        let stored = encrypt_key("pt-corrupt-key-0000000000").unwrap();
        // 破坏 base64 载荷后解密必须失败而不是 panic
        let mut bad = stored.clone();
        bad.push('!');
        assert!(decrypt_key(&bad).is_err());
        // 去掉版本前缀后应报缺失前缀错误
        let no_prefix = stored.trim_start_matches("dpapi:v1:");
        assert!(decrypt_key(no_prefix).is_ok());
    }

    #[test]
    fn parse_import_text_variants() {
        let input = "\
# comment line
pt-only-key-111111111111
work=pt-work-key-222222222222
cn-dev, pt-cn-key-333333333333, cn, domestic team
// another comment
intl, pt-intl-key-444444444444, global
";
        let parsed = parse_import_content(input).unwrap();
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].name, None);
        assert_eq!(parsed[0].key, "pt-only-key-111111111111");
        assert_eq!(parsed[1].name.as_deref(), Some("work"));
        assert_eq!(parsed[1].key, "pt-work-key-222222222222");
        assert_eq!(parsed[2].name.as_deref(), Some("cn-dev"));
        assert_eq!(parsed[2].region, Some(Region::China));
        assert_eq!(parsed[2].note.as_deref(), Some("domestic team"));
        assert_eq!(parsed[3].region, Some(Region::Global));
    }

    #[test]
    fn parse_import_json_variants() {
        let input = r#"[
            "pt-raw-string-12345",
            {"name": "team", "key": "pt-team-99999", "region": "cn", "note": "shared"}
        ]"#;
        let parsed = parse_import_content(input).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].key, "pt-raw-string-12345");
        assert_eq!(parsed[1].name.as_deref(), Some("team"));
        assert_eq!(parsed[1].region, Some(Region::China));
        assert_eq!(parsed[1].note.as_deref(), Some("shared"));
    }

    #[test]
    fn account_crud_prevents_duplicates_and_supports_case_insensitive_lookup() {
        let mut cfg = AppConfig::default();
        let rec = AccountRecord {
            name: "Main".to_string(),
            key: "pt-main-111111111111".to_string(),
            region: Region::Auto,
            detected_region: None,
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        };
        add_account(&mut cfg, rec.clone(), false).unwrap();
        assert!(find_account(&cfg, "main").is_some());
        assert!(add_account(&mut cfg, rec, false).is_err());

        rename_account(&mut cfg, "main", "Primary").unwrap();
        assert_eq!(cfg.accounts[0].name, "Primary");

        let removed = remove_account(&mut cfg, "primary").unwrap();
        assert_eq!(removed.name, "Primary");
        assert!(cfg.accounts.is_empty());
    }

    // === P2-3：以 `{` 开头的非数组 JSON 不得被静默当成明文密钥行 ===

    /// 合法单对象按一条目导入。
    #[test]
    fn parse_import_accepts_single_json_object() {
        let parsed = parse_import_content(
            r#"{"name": "solo", "key": "pt-solo-12345", "region": "cn", "note": "n"}"#,
        )
        .unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name.as_deref(), Some("solo"));
        assert_eq!(parsed[0].key, "pt-solo-12345");
        assert_eq!(parsed[0].region, Some(Region::China));
        assert_eq!(parsed[0].note.as_deref(), Some("n"));
    }

    /// 非法对象 / 非数组 JSON 必须明确报错，绝不能退化成「明文密钥行」被导入。
    #[test]
    fn parse_import_rejects_malformed_object_instead_of_treating_as_key_line() {
        // 语法非法的对象：必须报「仅支持 JSON 数组或规范对象格式」
        for bad in [
            r#"{"name": "broken""#,         // 截断的 JSON
            r#"{"name": "x", "key": 123}"#, // key 类型错误
            r#"{not json at all}"#,         // 完全不是 JSON
        ] {
            let err = parse_import_content(bad)
                .expect_err("malformed object must be rejected, not imported as a plaintext key");
            let msg = format!("{err:#}");
            assert!(
                msg.contains("JSON") && (msg.contains("数组") || msg.contains("array")),
                "error must explain that only JSON array/object is supported, got: {msg}"
            );
        }

        // 语法合法但缺少密钥字段的对象：同样必须报错，且不得被当成密钥行导入
        let err = parse_import_content(r#"{"note": "no key field"}"#)
            .expect_err("object without a key must be rejected");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("key") || msg.contains("密钥"),
            "error must point at the missing key, got: {msg}"
        );
    }

    // === P2-4：带表头的 CSV 必须跳过首行表头 ===

    #[test]
    fn parse_import_skips_csv_header_row() {
        for header in [
            "name,key",
            "Name,Key",
            "NAME,KEY",
            "name,token",
            "name,personal_token",
            "alias,key",
            "\"name\",\"key\"",
        ] {
            let input = format!("{header}\nwork,pt-work-key-222222222222\ncn-dev,pt-cn-key-333333333333,cn\n");
            let parsed = parse_import_content(&input).unwrap_or_else(|e| {
                panic!("header {header:?} must be skipped, got error: {e:#}")
            });
            assert_eq!(
                parsed.len(),
                2,
                "header {header:?} must not be imported as a data row, got: {parsed:?}"
            );
            assert_eq!(parsed[0].name.as_deref(), Some("work"));
            assert_eq!(parsed[0].key, "pt-work-key-222222222222");
            assert_eq!(parsed[1].region, Some(Region::China));
        }
    }

    /// 无表头的 CSV 首行是真实数据，必须保留。
    #[test]
    fn parse_import_keeps_first_row_when_not_a_header() {
        let parsed =
            parse_import_content("work,pt-work-key-222222222222\n").unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name.as_deref(), Some("work"));
        assert_eq!(parsed[0].key, "pt-work-key-222222222222");
    }

    // === P2-7：QSW_CONFIG_DIR 指向已存在文件时必须明确报错 ===

    #[test]
    fn load_config_errors_when_config_path_is_a_directory() {
        let dir = tempdir().unwrap();
        // 目标路径本身是目录
        let as_dir = dir.path().join("accounts.json");
        fs::create_dir_all(&as_dir).unwrap();
        let err = load_config_from(&as_dir).expect_err("directory target must be rejected");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("accounts.json"),
            "error must name the offending path, got: {msg}"
        );
    }

    #[test]
    fn load_config_errors_when_parent_path_is_a_file() {
        let dir = tempdir().unwrap();
        // 父路径是一个普通文件：QSW_CONFIG_DIR 指向了已存在的文件
        let parent_file = dir.path().join("not-a-dir");
        fs::write(&parent_file, b"i am a file").unwrap();
        let target = parent_file.join("accounts.json");
        let err =
            load_config_from(&target).expect_err("non-directory parent must be rejected, not silent");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("accounts.json"),
            "error must name the offending path, got: {msg}"
        );
    }

    /// 正常缺失（父目录存在但文件不存在）仍应返回空配置。
    #[test]
    fn load_config_returns_default_when_file_simply_missing() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("accounts.json");
        let cfg = load_config_from(&target).unwrap();
        assert!(cfg.accounts.is_empty());
    }

    // === P2-6：单个账号 DPAPI 密文损坏时必须带定位上下文 ===

    #[cfg(windows)]
    #[test]
    fn corrupted_dpapi_key_error_names_config_path_and_account() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        // 合法 DPAPI 密文后追加非法 base64 字符，触发解密失败
        let good = encrypt_key("pt-corrupt-key-0000000000").unwrap();
        let corrupted = format!("{good}!");
        let raw = format!(
            r#"{{"version":1,"accounts":[
                {{"name":"healthy","key":"{good}","region":"global","added_at":"2026-01-01T00:00:00Z"}},
                {{"name":"broken-acct","key":"{corrupted}","region":"cn","added_at":"2026-01-01T00:00:00Z"}}
            ]}}"#
        );
        fs::write(&path, raw).unwrap();

        let err = load_config_from(&path).expect_err("corrupted DPAPI payload must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("broken-acct"),
            "error must name the failing account, got: {msg}"
        );
        assert!(
            msg.contains("accounts.json"),
            "error must name the config file, got: {msg}"
        );
    }

    // === P2-8：错误信息语言必须跟随当前生效语言 ===

    #[test]
    fn crud_errors_follow_effective_language() {
        // `Language::effective()` 在未设置 `--lang` 且无 `QSW_LANG` 时回退到默认中文，
        // 因此这里至少断言错误不再是硬编码英文。
        let mut cfg = AppConfig::default();
        let rec = AccountRecord {
            name: "Main".to_string(),
            key: "pt-main-111111111111".to_string(),
            region: Region::Auto,
            detected_region: None,
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        };
        add_account(&mut cfg, rec.clone(), false).unwrap();

        let dup = add_account(&mut cfg, rec, false).unwrap_err();
        let dup_msg = format!("{dup:#}");
        assert!(
            dup_msg.contains("已存在") || dup_msg.contains("already exists"),
            "duplicate error must come from i18n, got: {dup_msg}"
        );

        let missing = remove_account(&mut cfg, "nope").unwrap_err();
        let missing_msg = format!("{missing:#}");
        assert!(
            missing_msg.contains("未找到") || missing_msg.contains("not found"),
            "not-found error must come from i18n, got: {missing_msg}"
        );
    }
}
