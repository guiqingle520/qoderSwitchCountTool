use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeZone, Utc};
use futures::future::join_all;
use serde_json::{json, Value};

use crate::models::{AccountProfile, AccountRecord, QuotaBucket, QuotaUsage, Region};
use crate::store::mask_key;

const USER_AGENT: &str = "qodercli/1.1.106";

/// Outcome of refreshing a single account against Qoder OpenAPI.
#[derive(Debug, Clone)]
pub struct AccountFetchResult {
    pub detected_region: Option<Region>,
    pub outcome: std::result::Result<(QuotaUsage, Option<AccountProfile>), String>,
}

/// Redacted raw endpoint diagnostics for `qsw doctor --raw`.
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

/// Async client for Qoder OpenAPI authentication, profile, and quota endpoints.
#[derive(Clone)]
pub struct QoderClient {
    http: reqwest::Client,
}

impl QoderClient {
    pub fn new(timeout_secs: u64) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs.max(3)))
            .user_agent(USER_AGENT)
            .build()?;
        Ok(Self { http })
    }

    /// Fetch quota and profile for a single account, handling Auto region probing.
    pub async fn fetch_account(&self, account: &AccountRecord) -> AccountFetchResult {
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

    /// Concurrently refresh all provided accounts.
    pub async fn fetch_all_accounts(&self, accounts: &[AccountRecord]) -> Vec<AccountFetchResult> {
        let futs = accounts.iter().map(|acc| self.fetch_account(acc));
        join_all(futs).await
    }

    async fn fetch_from_endpoint(
        &self,
        base_url: &str,
        key: &str,
    ) -> std::result::Result<(QuotaUsage, Option<AccountProfile>), EndpointError> {
        let trimmed_base = base_url.trim_end_matches('/');

        // Direct job-token shortcut if user already supplied a `jt-` token.
        if key.starts_with("jt-") {
            if let Ok(direct_quota) = self.get_quota_usage(trimmed_base, key).await {
                let profile = self.get_userinfo(trimmed_base, key).await.ok();
                return Ok((direct_quota, profile));
            }
        }

        // Step 1: Exchange PAT for short-lived job token.
        let bearer_token = match self.exchange_job_token(trimmed_base, key).await {
            Ok(tok) => tok,
            Err(EndpointError::Network(msg)) => return Err(EndpointError::Network(msg)),
            Err(exchange_err) => {
                // Fallback for SAT/direct-Bearer tokens that bypass jobToken/exchange.
                match self.get_quota_usage(trimmed_base, key).await {
                    Ok(quota) => {
                        let profile = self.get_userinfo(trimmed_base, key).await.ok();
                        return Ok((quota, profile));
                    }
                    Err(_) => return Err(exchange_err),
                }
            }
        };

        // Step 2: Fetch quota (required) and userinfo (best-effort) concurrently.
        let (quota_res, userinfo_res) = tokio::join!(
            self.get_quota_usage(trimmed_base, &bearer_token),
            self.get_userinfo(trimmed_base, &bearer_token)
        );

        let quota = quota_res?;
        let profile = userinfo_res.ok();
        Ok((quota, profile))
    }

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

    /// Lightweight reachability check for `qsw doctor` (expects 400 on dummy exchange).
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

    /// Fetch redacted raw HTTP payloads for `qsw doctor --raw`.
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

/// Extract a bearer token from top-level or `data`-wrapped exchange responses.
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

/// Parse `/api/v2/quota/usage` payload defensively across top-level and `data`-wrapped variants.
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

fn parse_bucket(val: &Value, is_org: bool) -> Option<QuotaBucket> {
    let obj = val.as_object()?;
    let total_opt = pick_f64(val, &["total", "cap", "limit"]);
    let used_opt = pick_f64(val, &["used", "consumed"]);
    let rem_opt = pick_f64(val, &["remaining", "left"]);

    if total_opt.is_none() && used_opt.is_none() && rem_opt.is_none() {
        return None;
    }

    let total = total_opt.unwrap_or_else(|| {
        used_opt.unwrap_or(0.0) + rem_opt.unwrap_or(0.0)
    });
    let used = used_opt.unwrap_or_else(|| {
        rem_opt.map(|r| (total - r).max(0.0)).unwrap_or(0.0)
    });
    let remaining = rem_opt.unwrap_or_else(|| (total - used).max(0.0));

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

    let available = obj
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(if is_org { remaining > 0.0 || total > 0.0 } else { true });

    let unit = pick_str(val, &["unit"]).unwrap_or_else(|| "credits".to_string());

    Some(QuotaBucket {
        total,
        used,
        remaining,
        percentage,
        unit,
        available,
    })
}

/// Parse `/api/v1/userinfo` response defensively.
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

/// Parse epoch millis, epoch seconds, or RFC3339 timestamps.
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

fn epoch_to_utc(n: i64) -> Option<DateTime<Utc>> {
    if n > 1_000_000_000_000 {
        Utc.timestamp_millis_opt(n).single()
    } else if n > 1_000_000_000 {
        Utc.timestamp_opt(n, 0).single()
    } else {
        None
    }
}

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

/// Redact sensitive token fields in JSON diagnostics before displaying.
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
