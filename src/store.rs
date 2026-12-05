use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::models::{AccountRecord, AppConfig, Region};

/// Resolve the directory holding qsw configuration (`QSW_CONFIG_DIR` or user config dir).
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

/// Resolve the full path to `accounts.json`.
pub fn config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("accounts.json"))
}

/// Load configuration from the default path, returning an empty config if it does not exist.
pub fn load_config() -> Result<AppConfig> {
    let path = config_path()?;
    load_config_from(&path)
}

/// Load configuration from a specific path.
pub fn load_config_from(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read config file {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(AppConfig::default());
    }
    let cfg: AppConfig = serde_json::from_str(&raw)
        .with_context(|| format!("Invalid JSON in config file {}", path.display()))?;
    Ok(cfg)
}

/// Save configuration atomically to the default path.
pub fn save_config(cfg: &AppConfig) -> Result<()> {
    let path = config_path()?;
    save_config_to(&path, cfg)
}

/// Save configuration atomically to a specific path.
pub fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config directory {}", parent.display()))?;
    }

    let tmp_name = format!(
        "{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("accounts.json")
    );
    let tmp_path = path.with_file_name(tmp_name);
    let payload = serde_json::to_string_pretty(cfg).context("Failed to serialize config")?;

    fs::write(&tmp_path, payload.as_bytes())
        .with_context(|| format!("Failed to write temporary config {}", tmp_path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        let _ = fs::set_permissions(&tmp_path, perms);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        if path.exists() {
            fs::remove_file(path)
                .with_context(|| format!("Failed to replace existing config {}", path.display()))?;
            fs::rename(&tmp_path, path).with_context(|| {
                format!(
                    "Failed to finalize config move from {} to {}",
                    tmp_path.display(),
                    path.display()
                )
            })?;
        } else {
            return Err(err).with_context(|| {
                format!(
                    "Failed to rename {} to {}",
                    tmp_path.display(),
                    path.display()
                )
            });
        }
    }

    Ok(())
}

/// Mask an API/PAT key safely for terminal and JSON display.
pub fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let len = chars.len();
    if len >= 14 {
        let prefix: String = chars[..6].iter().collect();
        let suffix: String = chars[len - 4..].iter().collect();
        format!("{prefix}...{suffix}")
    } else if len >= 6 {
        let prefix: String = chars[..3].iter().collect();
        format!("{prefix}***")
    } else {
        "****".to_string()
    }
}

/// Find an account by name, preferring exact match then case-insensitive match.
pub fn find_account<'a>(cfg: &'a AppConfig, name: &str) -> Option<&'a AccountRecord> {
    if let Some(exact) = cfg.accounts.iter().find(|a| a.name == name) {
        return Some(exact);
    }
    let needle = name.to_lowercase();
    cfg.accounts
        .iter()
        .find(|a| a.name.to_lowercase() == needle)
}

/// Find a mutable account by name, preferring exact match then case-insensitive match.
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

/// Find an account by exact key match.
pub fn find_by_key<'a>(cfg: &'a AppConfig, key: &str) -> Option<&'a AccountRecord> {
    cfg.accounts.iter().find(|a| a.key == key)
}

/// Add or overwrite an account record.
pub fn add_account(cfg: &mut AppConfig, record: AccountRecord, force: bool) -> Result<()> {
    let name_trimmed = record.name.trim();
    if name_trimmed.is_empty() {
        bail!("Account name cannot be empty");
    }
    if record.key.trim().is_empty() {
        bail!("Account key cannot be empty");
    }

    let needle = name_trimmed.to_lowercase();
    let existing_name_idx = cfg
        .accounts
        .iter()
        .position(|a| a.name.to_lowercase() == needle);

    if let Some(idx) = existing_name_idx {
        if !force {
            bail!(
                "Account '{}' already exists (use --force to overwrite)",
                cfg.accounts[idx].name
            );
        }
        if let Some(dup_key) = cfg
            .accounts
            .iter()
            .enumerate()
            .find(|(i, a)| *i != idx && a.key == record.key)
            .map(|(_, a)| a.name.clone())
        {
            if !force {
                bail!("This key is already bound to account '{dup_key}'");
            }
        }
        cfg.accounts[idx] = record;
        return Ok(());
    }

    if let Some(dup_key) = cfg
        .accounts
        .iter()
        .find(|a| a.key == record.key)
        .map(|a| a.name.clone())
    {
        if !force {
            bail!(
                "This key is already saved under account '{dup_key}' (use --force to allow duplicate)"
            );
        }
    }

    cfg.accounts.push(record);
    Ok(())
}

/// Remove an account by name.
pub fn remove_account(cfg: &mut AppConfig, name: &str) -> Result<AccountRecord> {
    let exact = cfg.accounts.iter().position(|a| a.name == name);
    let idx = match exact {
        Some(i) => i,
        None => {
            let needle = name.to_lowercase();
            cfg.accounts
                .iter()
                .position(|a| a.name.to_lowercase() == needle)
                .with_context(|| format!("Account '{name}' not found"))?
        }
    };
    Ok(cfg.accounts.remove(idx))
}

/// Rename an existing account, rejecting collisions with other accounts.
pub fn rename_account(cfg: &mut AppConfig, old_name: &str, new_name: &str) -> Result<()> {
    let new_trimmed = new_name.trim();
    if new_trimmed.is_empty() {
        bail!("New account name cannot be empty");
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
        .with_context(|| format!("Account '{old_name}' not found"))?;

    let new_lower = new_trimmed.to_lowercase();
    if let Some(conflict) = cfg
        .accounts
        .iter()
        .enumerate()
        .find(|(i, a)| *i != target_idx && a.name.to_lowercase() == new_lower)
    {
        bail!("Account '{}' already exists", conflict.1.name);
    }

    cfg.accounts[target_idx].name = new_trimmed.to_string();
    Ok(())
}

/// Generate the next unused `acc-N` default account name.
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

/// Parsed entry from batch import file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEntry {
    pub name: Option<String>,
    pub key: String,
    pub region: Option<Region>,
    pub note: Option<String>,
}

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

fn parse_region_str(s: &str) -> Result<Region> {
    match s.trim().to_lowercase().as_str() {
        "auto" | "" => Ok(Region::Auto),
        "global" | "glb" | "com" | "intl" => Ok(Region::Global),
        "cn" | "china" | "zh" => Ok(Region::China),
        other => bail!("Unsupported region '{other}' (expected auto, global, or cn)"),
    }
}

/// Parse batch import content supporting JSON arrays and line-based key formats.
pub fn parse_import_content(content: &str) -> Result<Vec<ImportEntry>> {
    let clean = content.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }

    if clean.starts_with('[') {
        let items: Vec<JsonImportItem> =
            serde_json::from_str(clean).context("Failed to parse JSON import array")?;
        let mut entries = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            match item {
                JsonImportItem::KeyOnly(k) => {
                    let key = k.trim().to_string();
                    if key.is_empty() {
                        bail!("JSON entry #{} has an empty key", idx + 1);
                    }
                    entries.push(ImportEntry {
                        name: None,
                        key,
                        region: None,
                        note: None,
                    });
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
                        bail!("JSON entry #{} is missing a non-empty 'key'", idx + 1);
                    }
                    let resolved_name = name
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty());
                    let resolved_note = note
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty());
                    entries.push(ImportEntry {
                        name: resolved_name,
                        key: resolved_key,
                        region,
                        note: resolved_note,
                    });
                }
            }
        }
        return Ok(entries);
    }

    let mut entries = Vec::new();
    for (line_idx, raw_line) in clean.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }

        if line.contains(',') {
            let parts: Vec<&str> = line.splitn(4, ',').map(str::trim).collect();
            let name = (!parts[0].is_empty()).then(|| parts[0].to_string());
            let key = parts.get(1).copied().unwrap_or("").trim().to_string();
            if key.is_empty() {
                bail!("Line {} is missing a key after ','", line_idx + 1);
            }
            let region = match parts.get(2).copied() {
                Some(r) if !r.is_empty() => Some(
                    parse_region_str(r)
                        .with_context(|| format!("Invalid region on line {}", line_idx + 1))?,
                ),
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
            let name = left.trim();
            let key = right.trim();
            if key.is_empty() {
                bail!("Line {} has an empty key after '='", line_idx + 1);
            }
            entries.push(ImportEntry {
                name: (!name.is_empty()).then(|| name.to_string()),
                key: key.to_string(),
                region: None,
                note: None,
            });
        } else {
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
        assert!(!path.with_file_name("accounts.json.tmp").exists());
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
}
