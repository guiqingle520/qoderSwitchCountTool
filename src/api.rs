//! Qoder OpenAPI 异步客户端与响应解析模块。
//!
//! 负责 PAT 换取短时 Job Token、并发查询额度与用户信息、`Auto` 区域自动探测、
//! 兼容多版本服务端载荷的容错解析，以及 `qsw doctor --raw` 诊断输出脱敏。

use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeZone, Utc};
use futures::future::join_all;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::models::{AccountProfile, AccountRecord, QuotaBucket, QuotaUsage, Region};
use crate::store::mask_key;

// 与官方 Qoder CLI 对齐的客户端 User-Agent
const USER_AGENT: &str = "qodercli/1.1.106";

/// 批量刷新账号时允许的最大并发请求数。
///
/// 每个账号的 `Auto` 探测可能同时向国际版与国内版两个端点发请求，
/// 因此这里取 6~8 的保守上限，避免一次性打开过多连接触发服务端限流。
pub const MAX_CONCURRENT_ACCOUNT_FETCHES: usize = 6;

/// 单个账号向 Qoder OpenAPI 刷新的执行结果（含识别出的服务区域）。
#[derive(Debug, Clone)]
pub struct AccountFetchResult {
    pub detected_region: Option<Region>,
    pub outcome: std::result::Result<(QuotaUsage, Option<AccountProfile>), String>,
}

impl AccountFetchResult {
    pub fn apply_to_record(self, record: &mut AccountRecord) -> Result<()> {
        if let Some(region) = self.detected_region {
            record.detected_region = Some(region);
        }
        let (quota, profile) = self.outcome.map_err(anyhow::Error::msg)?;
        record.cached_quota = Some(quota);
        if let Some(profile) = profile {
            record.cached_profile = Some(profile);
        }
        record.last_checked_at = Some(Utc::now());
        Ok(())
    }
}

/// 供 `qsw doctor --raw` 使用的脱敏原始接口诊断结构。
#[derive(Debug, Clone)]
pub struct RawEndpointDiagnostics {
    pub base_url: String,
    pub exchange_status: Option<u16>,
    pub exchange_body: Option<Value>,
    pub exchange_error: Option<String>,
    pub quota_status: Option<u16>,
    pub quota_body: Option<Value>,
    pub quota_error: Option<String>,
    pub userinfo_status: Option<u16>,
    pub userinfo_body: Option<Value>,
    pub userinfo_error: Option<String>,
}

// 内部错误分类：区分传输层网络错误与业务/HTTP 状态错误，用于决定是否尝试直连 Bearer 回退
#[derive(Debug)]
enum EndpointError {
    Network(String),
    Api(String),
}

impl EndpointError {
    fn into_string(self) -> String {
        match self {
            EndpointError::Network(s) | EndpointError::Api(s) => s,
        }
    }
}

/// Qoder OpenAPI 异步 HTTP 客户端，负责令牌兑换、用户信息和积分额度查询。
#[derive(Clone)]
pub struct QoderClient {
    http: reqwest::Client,
}

impl QoderClient {
    /// 创建异步 HTTP 客户端，强制最小超时 3 秒以避免网络波动误判。
    pub fn new(settings: &crate::models::AppSettings, lang: crate::i18n::Language) -> Result<Self> {
        let http = settings
            .proxy
            .http_builder(lang)?
            .timeout(Duration::from_secs(settings.timeout_secs.max(3)))
            .user_agent(USER_AGENT)
            .build()?;
        Ok(Self { http })
    }

    /// 获取单个账号的积分额度与身份信息，支持自定义端点与 `Auto` 区域探测。
    pub async fn fetch_account(&self, account: &AccountRecord) -> AccountFetchResult {
        // 若账号显式配置了自定义 base_url，则直接请求该端点且不覆盖区域探测结果
        if let Some(custom) = &account.base_url {
            let url = custom.trim_end_matches('/').to_string();
            let res = self
                .fetch_from_endpoint(&url, &account.key)
                .await
                .map_err(EndpointError::into_string);
            return AccountFetchResult {
                detected_region: None,
                outcome: res,
            };
        }

        match account.region {
            Region::Global => {
                let url = Region::Global.base_url().to_string();
                let res = self
                    .fetch_from_endpoint(&url, &account.key)
                    .await
                    .map_err(EndpointError::into_string);
                AccountFetchResult {
                    detected_region: res.as_ref().ok().map(|_| Region::Global),
                    outcome: res,
                }
            }
            Region::China => {
                let url = Region::China.base_url().to_string();
                let res = self
                    .fetch_from_endpoint(&url, &account.key)
                    .await
                    .map_err(EndpointError::into_string);
                AccountFetchResult {
                    detected_region: res.as_ref().ok().map(|_| Region::China),
                    outcome: res,
                }
            }
            Region::Auto => {
                // 若此前已成功探测过所属区域，先直连该首选区域，失败后再回退探测另一区域以减少无效请求
                if let Some(preferred) = account
                    .detected_region
                    .filter(|r| matches!(r, Region::Global | Region::China))
                {
                    let other = if preferred == Region::Global {
                        Region::China
                    } else {
                        Region::Global
                    };
                    let pref_url = preferred.base_url().to_string();
                    match self.fetch_from_endpoint(&pref_url, &account.key).await {
                        Ok(ok) => {
                            return AccountFetchResult {
                                detected_region: Some(preferred),
                                outcome: Ok(ok),
                            };
                        }
                        Err(first_err) => {
                            let other_url = other.base_url().to_string();
                            match self.fetch_from_endpoint(&other_url, &account.key).await {
                                Ok(ok) => {
                                    return AccountFetchResult {
                                        detected_region: Some(other),
                                        outcome: Ok(ok),
                                    };
                                }
                                Err(second_err) => {
                                    return AccountFetchResult {
                                        detected_region: None,
                                        outcome: Err(format!(
                                            "{}: {} | {}: {}",
                                            preferred.short_tag(),
                                            first_err.into_string(),
                                            other.short_tag(),
                                            second_err.into_string()
                                        )),
                                    };
                                }
                            }
                        }
                    }
                }

                // 首次探测未知区域时，并发请求国际版与国内版端点以加快识别速度
                let glb_url = Region::Global.base_url();
                let cn_url = Region::China.base_url();
                let (glb_res, cn_res) = tokio::join!(
                    self.fetch_from_endpoint(glb_url, &account.key),
                    self.fetch_from_endpoint(cn_url, &account.key)
                );

                match (glb_res, cn_res) {
                    (Ok(ok), _) => AccountFetchResult {
                        detected_region: Some(Region::Global),
                        outcome: Ok(ok),
                    },
                    (Err(_), Ok(ok)) => AccountFetchResult {
                        detected_region: Some(Region::China),
                        outcome: Ok(ok),
                    },
                    (Err(g_err), Err(c_err)) => AccountFetchResult {
                        detected_region: None,
                        outcome: Err(format!(
                            "GLB: {} | CN: {}",
                            g_err.into_string(),
                            c_err.into_string()
                        )),
                    },
                }
            }
        }
    }

    /// 并发拉取切片内所有账号的状态，并保持返回顺序与输入切片一一对应。
    ///
    /// 使用 [`Semaphore`] 将同时在途的账号请求数限制在 [`MAX_CONCURRENT_ACCOUNT_FETCHES`]，
    /// 避免账号较多时一次性打满连接导致服务端限流或本机端口耗尽。
    pub async fn fetch_all_accounts(&self, accounts: &[AccountRecord]) -> Vec<AccountFetchResult> {
        let limiter = Semaphore::new(MAX_CONCURRENT_ACCOUNT_FETCHES);
        self.fetch_all_accounts_limited(accounts, &limiter).await
    }

    pub async fn fetch_all_accounts_limited(
        &self,
        accounts: &[AccountRecord],
        limiter: &Semaphore,
    ) -> Vec<AccountFetchResult> {
        let futs = accounts
            .iter()
            .map(|acc| self.fetch_account_limited(acc, limiter));
        join_all(futs).await
    }

    pub async fn fetch_account_limited(
        &self,
        account: &AccountRecord,
        limiter: &Semaphore,
    ) -> AccountFetchResult {
        let _permit = limiter
            .acquire()
            .await
            .expect("account fetch semaphore is never closed");
        self.fetch_account(account).await
    }

    // 向单个指定端点依次完成认证换票（或直连 Bearer 回退）并并发获取额度与用户信息
    async fn fetch_from_endpoint(
        &self,
        base_url: &str,
        key: &str,
    ) -> std::result::Result<(QuotaUsage, Option<AccountProfile>), EndpointError> {
        let trimmed_base = base_url.trim_end_matches('/');

        // 若传入的已是 `jt-` 开头的短时 Job Token，则尝试跳过 exchange 直接请求业务接口
        if key.starts_with("jt-") {
            if let Ok(direct_quota) = self.get_quota_usage(trimmed_base, key).await {
                let profile = self.get_userinfo(trimmed_base, key).await.ok();
                return Ok((direct_quota, profile));
            }
        }

        // 第一步：使用个人访问令牌（PAT）向 `/api/v1/jobToken/exchange` 换取短时 Bearer Token
        let bearer_token = match self.exchange_job_token(trimmed_base, key).await {
            Ok(tok) => tok,
            // 传输层网络错误直接失败，避免重复等待超时
            Err(EndpointError::Network(msg)) => return Err(EndpointError::Network(msg)),
            Err(exchange_err) => {
                // 针对 SAT 等无需经过 exchange 接口、可直接作为 Bearer 使用的令牌提供兜底回退
                match self.get_quota_usage(trimmed_base, key).await {
                    Ok(quota) => {
                        let profile = self.get_userinfo(trimmed_base, key).await.ok();
                        return Ok((quota, profile));
                    }
                    Err(_) => return Err(exchange_err),
                }
            }
        };

        // 第二步：并发获取额度（必需成功）与用户资料（允许失败，不影响主额度展示）
        let (quota_res, userinfo_res) = tokio::join!(
            self.get_quota_usage(trimmed_base, &bearer_token),
            self.get_userinfo(trimmed_base, &bearer_token)
        );

        let quota = quota_res?;
        let profile = userinfo_res.ok();
        Ok((quota, profile))
    }

    // 调用 `POST /api/v1/jobToken/exchange` 将 PAT 兑换为短时 Bearer Token
    async fn exchange_job_token(
        &self,
        base_url: &str,
        key: &str,
    ) -> std::result::Result<String, EndpointError> {
        let url = format!("{base_url}/api/v1/jobToken/exchange");
        let resp = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .json(&json!({ "personal_token": key }))
            .send()
            .await
            .map_err(|e| EndpointError::Network(format!("exchange request failed: {e}")))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| EndpointError::Network(format!("failed reading exchange body: {e}")))?;

        if !status.is_success() {
            return Err(EndpointError::Api(format_api_error(
                "exchange",
                status.as_u16(),
                &body_text,
            )));
        }

        let val: Value = serde_json::from_str(&body_text)
            .map_err(|e| EndpointError::Api(format!("invalid JSON from exchange: {e}")))?;

        extract_bearer_token(&val).ok_or_else(|| {
            EndpointError::Api("exchange succeeded but response did not include a token".to_string())
        })
    }

    // 调用 `GET /api/v2/quota/usage` 查询账号积分与资源包用量
    async fn get_quota_usage(
        &self,
        base_url: &str,
        bearer: &str,
    ) -> std::result::Result<QuotaUsage, EndpointError> {
        let url = format!("{base_url}/api/v2/quota/usage");
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .bearer_auth(bearer)
            .send()
            .await
            .map_err(|e| EndpointError::Network(format!("quota/usage request failed: {e}")))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| EndpointError::Network(format!("failed reading quota/usage body: {e}")))?;

        if !status.is_success() {
            return Err(EndpointError::Api(format_api_error(
                "quota/usage",
                status.as_u16(),
                &body_text,
            )));
        }

        let val: Value = serde_json::from_str(&body_text)
            .map_err(|e| EndpointError::Api(format!("invalid JSON from quota/usage: {e}")))?;

        parse_quota_usage(&val).map_err(EndpointError::Api)
    }

    // 调用 `GET /api/v1/userinfo` 查询账号用户名、邮箱与套餐身份信息
    async fn get_userinfo(
        &self,
        base_url: &str,
        bearer: &str,
    ) -> std::result::Result<AccountProfile, EndpointError> {
        let url = format!("{base_url}/api/v1/userinfo");
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .bearer_auth(bearer)
            .send()
            .await
            .map_err(|e| EndpointError::Network(format!("userinfo request failed: {e}")))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| EndpointError::Network(format!("failed reading userinfo body: {e}")))?;

        if !status.is_success() {
            return Err(EndpointError::Api(format_api_error(
                "userinfo",
                status.as_u16(),
                &body_text,
            )));
        }

        let val: Value = serde_json::from_str(&body_text)
            .map_err(|e| EndpointError::Api(format!("invalid JSON from userinfo: {e}")))?;

        Ok(parse_userinfo(&val))
    }

    /// 供 `qsw doctor` 使用的轻量级端点连通性探活（使用哑令牌请求 exchange，通常返回 HTTP 400 即代表接口可达）。
    pub async fn probe_endpoint(&self, base_url: &str) -> std::result::Result<u16, String> {
        let url = format!("{}/api/v1/jobToken/exchange", base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .json(&json!({ "personal_token": "pt-health-probe" }))
            .send()
            .await
            .map_err(|e| format!("{e}"))?;
        Ok(resp.status().as_u16())
    }

    /// 供 `qsw doctor --raw` 采集指定账号在三个接口上的 HTTP 状态与脱敏原始 JSON 响应。
    pub async fn fetch_raw_diagnostics(
        &self,
        base_url: &str,
        key: &str,
    ) -> RawEndpointDiagnostics {
        let trimmed_base = base_url.trim_end_matches('/').to_string();
        let mut diag = RawEndpointDiagnostics {
            base_url: trimmed_base.clone(),
            exchange_status: None,
            exchange_body: None,
            exchange_error: None,
            quota_status: None,
            quota_body: None,
            quota_error: None,
            userinfo_status: None,
            userinfo_body: None,
            userinfo_error: None,
        };

        let exchange_url = format!("{trimmed_base}/api/v1/jobToken/exchange");
        let mut bearer = key.to_string();

        match self
            .http
            .post(&exchange_url)
            .header("Accept", "application/json")
            .json(&json!({ "personal_token": key }))
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                diag.exchange_status = Some(status.as_u16());
                match resp.text().await {
                    Ok(txt) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                            if status.is_success() {
                                if let Some(tok) = extract_bearer_token(&val) {
                                    bearer = tok;
                                }
                            }
                            diag.exchange_body = Some(redact_value(&val));
                        } else if !txt.is_empty() {
                            diag.exchange_body = Some(Value::String(txt));
                        }
                    }
                    Err(e) => diag.exchange_error = Some(e.to_string()),
                }
            }
            Err(e) => diag.exchange_error = Some(e.to_string()),
        }

        let quota_url = format!("{trimmed_base}/api/v2/quota/usage");
        let info_url = format!("{trimmed_base}/api/v1/userinfo");

        let (q_res, u_res) = tokio::join!(
            self.http
                .get(&quota_url)
                .header("Accept", "application/json")
                .bearer_auth(&bearer)
                .send(),
            self.http
                .get(&info_url)
                .header("Accept", "application/json")
                .bearer_auth(&bearer)
                .send()
        );

        match q_res {
            Ok(resp) => {
                diag.quota_status = Some(resp.status().as_u16());
                match resp.text().await {
                    Ok(txt) => {
                        diag.quota_body = serde_json::from_str::<Value>(&txt)
                            .map(|v| redact_value(&v))
                            .ok()
                            .or_else(|| (!txt.is_empty()).then_some(Value::String(txt)));
                    }
                    Err(e) => diag.quota_error = Some(e.to_string()),
                }
            }
            Err(e) => diag.quota_error = Some(e.to_string()),
        }

        match u_res {
            Ok(resp) => {
                diag.userinfo_status = Some(resp.status().as_u16());
                match resp.text().await {
                    Ok(txt) => {
                        diag.userinfo_body = serde_json::from_str::<Value>(&txt)
                            .map(|v| redact_value(&v))
                            .ok()
                            .or_else(|| (!txt.is_empty()).then_some(Value::String(txt)));
                    }
                    Err(e) => diag.userinfo_error = Some(e.to_string()),
                }
            }
            Err(e) => diag.userinfo_error = Some(e.to_string()),
        }

        diag
    }
}

// 从错误响应体提取可读的错误码与错误消息；非 JSON 时截取前 120 个字符作为摘要
fn format_api_error(stage: &str, status: u16, body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let code = pick_str(&val, &["errorCode", "code"]);
        let msg = pick_str(&val, &["errorMessage", "message", "msg"]);
        match (code, msg) {
            (Some(c), Some(m)) => return format!("{stage} HTTP {status} ({c}: {m})"),
            (None, Some(m)) => return format!("{stage} HTTP {status}: {m}"),
            (Some(c), None) => return format!("{stage} HTTP {status} ({c})"),
            (None, None) => {}
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("{stage} HTTP {status}")
    } else {
        let snippet: String = trimmed.chars().take(120).collect();
        format!("{stage} HTTP {status}: {snippet}")
    }
}

/// 从顶层或 `data` 包裹的 exchange 响应中提取 Bearer Token（兼容多种字段命名）。
pub fn extract_bearer_token(val: &Value) -> Option<String> {
    let keys = [
        "token",
        "jobToken",
        "job_token",
        "access_token",
        "accessToken",
        "securityOauthToken",
    ];
    if let Some(tok) = pick_str(val, &keys) {
        return Some(tok);
    }
    if let Some(data) = val.get("data").filter(|d| d.is_object()) {
        return pick_str(data, &keys);
    }
    None
}

// 兼容顶层平铺结构与 `{ "code": ..., "data": { ... } }` 包裹结构：若顶层包含核心业务键则直接返回顶层，否则解包 `data`
fn unwrap_data_envelope<'a>(val: &'a Value, primary_keys: &[&str]) -> &'a Value {
    if let Some(obj) = val.as_object() {
        if primary_keys.iter().any(|k| obj.contains_key(*k)) {
            return val;
        }
        if let Some(data) = obj.get("data").filter(|d| d.is_object()) {
            return data;
        }
    }
    val
}

/// 容错解析 `/api/v2/quota/usage` 响应，同时兼容顶层与 `data` 包裹格式及驼峰/蛇形命名。
pub fn parse_quota_usage(val: &Value) -> std::result::Result<QuotaUsage, String> {
    let root = unwrap_data_envelope(
        val,
        &[
            "userQuota",
            "user_quota",
            "addOnQuota",
            "orgResourcePackage",
            "userId",
            "userType",
            "totalUsagePercentage",
        ],
    );

    if !root.is_object() {
        return Err("quota/usage payload is not a JSON object".to_string());
    }

    let plan = root
        .get("userQuota")
        .or_else(|| root.get("user_quota"))
        .and_then(|v| parse_bucket(v, false));

    let addon = root
        .get("addOnQuota")
        .or_else(|| root.get("add_on_quota"))
        .and_then(|v| parse_bucket(v, false));

    let org = root
        .get("orgResourcePackage")
        .or_else(|| root.get("org_resource_package"))
        .and_then(|v| parse_bucket(v, true));

    if plan.is_none() && addon.is_none() && org.is_none() {
        return Err("quota/usage payload did not contain userQuota/addOnQuota/orgResourcePackage".to_string());
    }

    let expires_at = root
        .get("expiresAt")
        .or_else(|| root.get("expires_at"))
        .and_then(parse_timestamp);

    let is_quota_exceeded = root
        .get("isQuotaExceeded")
        .or_else(|| root.get("is_quota_exceeded"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(QuotaUsage {
        user_id: pick_str(root, &["userId", "user_id"]),
        user_type: pick_str(root, &["userType", "user_type"]),
        usage_type: pick_str(root, &["usageType", "usage_type"]),
        is_quota_exceeded,
        expires_at,
        plan,
        addon,
        org,
    })
}

// 解析单个额度桶，自动补全缺省字段并统一归一化百分比至 `0.0..=100.0`
fn parse_bucket(val: &Value, is_org: bool) -> Option<QuotaBucket> {
    let obj = val.as_object()?;
    let total_opt = pick_f64(val, &["total", "cap", "limit"]);
    let used_opt = pick_f64(val, &["used", "consumed"]);
    let rem_opt = pick_f64(val, &["remaining", "left"]);

    if total_opt.is_none() && used_opt.is_none() && rem_opt.is_none() {
        return None;
    }

    // 任一字段缺失时通过其余字段互补推导（total = used + remaining）
    let total = total_opt.unwrap_or_else(|| {
        used_opt.unwrap_or(0.0) + rem_opt.unwrap_or(0.0)
    });
    let used = used_opt.unwrap_or_else(|| {
        rem_opt.map(|r| (total - r).max(0.0)).unwrap_or(0.0)
    });
    let remaining = rem_opt.unwrap_or_else(|| (total - used).max(0.0));

    // 优先按实际 used/total 计算百分比；当总量为 0 时读取服务端字段并兼容 `0.0..=1.0` 小数格式
    let percentage = if total > 0.0 {
        ((used / total) * 100.0).clamp(0.0, 100.0)
    } else if let Some(raw_pct) = pick_f64(val, &["percentage", "percent"]) {
        if raw_pct <= 1.0 {
            (raw_pct * 100.0).clamp(0.0, 100.0)
        } else {
            raw_pct.clamp(0.0, 100.0)
        }
    } else {
        0.0
    };

    // 组织资源包在缺少 `available` 字段时仅当有总量或余量才视为可用；个人桶默认可用
    let available = obj
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(if is_org { remaining > 0.0 || total > 0.0 } else { true });

    let unit = pick_str(val, &["unit"]).unwrap_or_else(|| "credits".to_string());

    Some(QuotaBucket {
        expires_at: val
            .get("expiresAt")
            .or_else(|| val.get("expires_at"))
            .and_then(parse_timestamp),
        total,
        used,
        remaining,
        percentage,
        unit,
        available,
    })
}

/// 容错解析 `/api/v1/userinfo` 用户资料响应。
pub fn parse_userinfo(val: &Value) -> AccountProfile {
    let root = unwrap_data_envelope(
        val,
        &[
            "username",
            "name",
            "nickName",
            "nickname",
            "email",
            "userId",
            "user_id",
            "id",
            "uid",
            "userType",
            "user_type",
        ],
    );

    AccountProfile {
        username: pick_str(root, &["username", "name", "nickName", "nickname"]),
        email: pick_str(root, &["email", "mail"]),
        user_id: pick_str(root, &["userId", "user_id", "id", "uid"]),
        user_type: pick_str(root, &["userType", "user_type"]),
    }
}

/// 解析多种格式的时间戳（毫秒/秒级整数、数字字符串或 RFC3339 字符串）。
pub fn parse_timestamp(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(n) = val.as_i64() {
        return epoch_to_utc(n);
    }
    if let Some(f) = val.as_f64() {
        return epoch_to_utc(f as i64);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(n) = trimmed.parse::<i64>() {
            return epoch_to_utc(n);
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    None
}

// 根据量级区分 Unix 毫秒时间戳（> 1e12）与秒时间戳（> 1e9），过滤明显无效的小整数
fn epoch_to_utc(n: i64) -> Option<DateTime<Utc>> {
    if n > 1_000_000_000_000 {
        Utc.timestamp_millis_opt(n).single()
    } else if n > 1_000_000_000 {
        Utc.timestamp_opt(n, 0).single()
    } else {
        None
    }
}

// 按候选键优先级从 JSON 对象提取首个非空字符串或整型字符串（如数字 UID）
fn pick_str(val: &Value, keys: &[&str]) -> Option<String> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(v) = obj.get(*key) {
            if let Some(s) = v.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            } else if let Some(n) = v.as_i64() {
                return Some(n.to_string());
            }
        }
    }
    None
}

// 按候选键优先级从 JSON 对象提取首个浮点数（兼容数值字符串）
fn pick_f64(val: &Value, keys: &[&str]) -> Option<f64> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(v) = obj.get(*key) {
            if let Some(f) = v.as_f64() {
                return Some(f);
            }
            if let Some(s) = v.as_str() {
                if let Ok(f) = s.trim().parse::<f64>() {
                    return Some(f);
                }
            }
        }
    }
    None
}

/// 递归脱敏 JSON 诊断载荷中的敏感字段（键名含 `token`/`secret` 或等于 `key`）。
pub fn redact_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let lower = k.to_lowercase();
                if lower.contains("token") || lower.contains("secret") || lower == "key" {
                    if let Some(s) = v.as_str() {
                        out.insert(k.clone(), Value::String(mask_key(s)));
                    } else {
                        out.insert(k.clone(), Value::String("***REDACTED***".to_string()));
                    }
                } else {
                    out.insert(k.clone(), redact_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn concurrency_limit_is_within_expected_bounds() {
        assert!(
            (6..=8).contains(&MAX_CONCURRENT_ACCOUNT_FETCHES),
            "limit must stay in the 6..=8 range, got {MAX_CONCURRENT_ACCOUNT_FETCHES}"
        );
    }

    /// 复刻 `fetch_all_accounts` 的信号量门控逻辑，验证在途任务数从不超过上限且返回顺序保持不变。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn semaphore_gates_in_flight_tasks_and_preserves_order() {
        use std::sync::Arc;
        use futures::future::join_all;

        let total = 24usize;
        let limiter = Arc::new(Semaphore::new(MAX_CONCURRENT_ACCOUNT_FETCHES));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let futs = (0..total).map(|idx| {
            let limiter = Arc::clone(&limiter);
            let in_flight = Arc::clone(&in_flight);
            let peak = Arc::clone(&peak);
            async move {
                let _permit = limiter.acquire_owned().await.unwrap();
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                // 让出调度，让更多任务有机会同时进入临界区
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
                idx
            }
        });

        let results = join_all(futs).await;
        assert_eq!(results, (0..total).collect::<Vec<_>>());
        assert!(
            peak.load(Ordering::SeqCst) <= MAX_CONCURRENT_ACCOUNT_FETCHES,
            "peak in-flight {} exceeded limit {MAX_CONCURRENT_ACCOUNT_FETCHES}",
            peak.load(Ordering::SeqCst)
        );
        // 任务数远大于上限时确实发生了排队（峰值应大于 1）
        assert!(peak.load(Ordering::SeqCst) > 1);
    }

    #[test]
    fn independent_bucket_dates() {
        let q=parse_quota_usage(&json!({"expiresAt":1794240000,"userQuota":{"total":5},"addOnQuota":{"total":10,"expires_at":1794240100},"orgResourcePackage":{"total":15,"expiresAt":1794240200}})).unwrap();
        assert!(q.plan.unwrap().expires_at.is_none());
        assert_eq!(q.addon.unwrap().expires_at.unwrap().timestamp(), 1794240100);
        assert_eq!(q.org.unwrap().expires_at.unwrap().timestamp(), 1794240200);
    }

    #[test]
    fn parse_top_level_quota_usage_payload() {
        let payload = json!({
            "userId": "user_abc123",
            "userType": "personal_standard",
            "usageType": "credits",
            "isQuotaExceeded": false,
            "expiresAt": 1794240000000_i64,
            "userQuota": {
                "total": 3000.0,
                "used": 1350.0,
                "remaining": 1650.0,
                "percentage": 0.45,
                "unit": "credits"
            },
            "addOnQuota": {
                "total": 500.0,
                "used": 0.0,
                "remaining": 500.0,
                "percentage": 0.0,
                "unit": "credits"
            },
            "orgResourcePackage": {
                "cap": 2500.0,
                "used": 100.0,
                "remaining": 2400.0,
                "percentage": 0.04,
                "available": true,
                "unit": "credits"
            }
        });

        let parsed = parse_quota_usage(&payload).unwrap();
        assert_eq!(parsed.user_id.as_deref(), Some("user_abc123"));
        assert_eq!(parsed.user_type.as_deref(), Some("personal_standard"));
        assert!(!parsed.is_quota_exceeded);
        assert!(parsed.expires_at.is_some());

        let plan = parsed.plan.as_ref().unwrap();
        assert_eq!(plan.total, 3000.0);
        assert_eq!(plan.remaining, 1650.0);
        assert!((plan.percentage - 45.0).abs() < 0.01);

        assert!((parsed.total_remaining() - 4550.0).abs() < 0.01);
        assert!((parsed.total_capacity() - 6000.0).abs() < 0.01);
    }

    #[test]
    fn parse_data_wrapped_quota_and_percentage_edge_cases() {
        let payload = json!({
            "code": "0",
            "data": {
                "userType": "personal_pro",
                "expires_at": 1794240000_i64,
                "userQuota": {
                    "total": 0.0,
                    "used": 0.0,
                    "remaining": 0.0,
                    "percentage": 82.5
                },
                "orgResourcePackage": {
                    "cap": 1000.0,
                    "used": 1000.0,
                    "remaining": 0.0,
                    "available": false
                }
            }
        });

        let parsed = parse_quota_usage(&payload).unwrap();
        assert_eq!(parsed.user_type.as_deref(), Some("personal_pro"));
        assert!(parsed.expires_at.is_some());
        let plan = parsed.plan.as_ref().unwrap();
        assert!((plan.percentage - 82.5).abs() < 0.01);
        // Unavailable org package should not contribute to capacity/remaining
        assert_eq!(parsed.total_remaining(), 0.0);
        assert_eq!(parsed.total_capacity(), 0.0);
    }

    #[test]
    fn parse_timestamp_variants() {
        assert!(parse_timestamp(&json!(1794240000000_i64)).is_some());
        assert!(parse_timestamp(&json!(1794240000_i64)).is_some());
        assert!(parse_timestamp(&json!("2026-12-31T23:59:59Z")).is_some());
        assert!(parse_timestamp(&json!("1794240000000")).is_some());
        assert!(parse_timestamp(&json!(42)).is_none());
    }

    #[test]
    fn extract_bearer_token_from_all_shapes() {
        assert_eq!(
            extract_bearer_token(&json!({"token": "jt-abc"})).as_deref(),
            Some("jt-abc")
        );
        assert_eq!(
            extract_bearer_token(&json!({"data": {"jobToken": "jt-def"}})).as_deref(),
            Some("jt-def")
        );
        assert_eq!(
            extract_bearer_token(&json!({"securityOauthToken": "sec-123"})).as_deref(),
            Some("sec-123")
        );
    }

    #[test]
    fn parse_userinfo_and_redact_sensitive_fields() {
        let info = parse_userinfo(&json!({
            "data": {
                "nickName": "Alice",
                "email": "alice@example.com",
                "uid": 1001,
                "user_type": "personal_standard"
            }
        }));
        assert_eq!(info.username.as_deref(), Some("Alice"));
        assert_eq!(info.email.as_deref(), Some("alice@example.com"));
        assert_eq!(info.user_id.as_deref(), Some("1001"));

        let redacted = redact_value(&json!({
            "token": "jt-1234567890abcdef",
            "nested": {"personal_token": "pt-secret-key-9999"},
            "userId": "u1"
        }));
        assert_eq!(redacted["token"], "jt-123...cdef");
        assert_eq!(redacted["nested"]["personal_token"], "pt-sec...9999");
        assert_eq!(redacted["userId"], "u1");
    }
}
