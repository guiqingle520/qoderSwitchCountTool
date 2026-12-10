use std::fmt;
use std::net::IpAddr;

use anyhow::{bail, Result};
use reqwest::{Client, ClientBuilder, Proxy, Url};
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    Environment,
    Manual,
    Direct,
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub address: String,
    pub bypass: String,
}

impl fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxySettings")
            .field("mode", &self.mode)
            .field("bypass", &self.bypass)
            .finish_non_exhaustive()
    }
}

impl ProxySettings {
    pub fn http_builder(&self, lang: Language) -> Result<ClientBuilder> {
        let builder = Client::builder();
        match self.mode {
            ProxyMode::Environment => Ok(builder),
            ProxyMode::Direct => Ok(builder.no_proxy()),
            ProxyMode::Manual => {
                let Some(address) = parse_address(&self.address) else {
                    bail!(lang.proxy_invalid_address());
                };
                let rules: Vec<_> = self
                    .bypass
                    .split([',', '\r', '\n'])
                    .map(normalize_host)
                    .filter(|rule| !rule.is_empty())
                    .collect();

                Ok(builder.proxy(Proxy::custom(move |target| {
                    let host = normalize_host(target.host_str()?);
                    (!rules.iter().any(|rule| bypasses_proxy(rule, &host))).then(|| address.clone())
                })))
            }
        }
    }
}

fn parse_address(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return None;
    }
    let (_, authority) = raw.split_once("://")?;
    let authority = authority.split(['/', '?', '#']).next()?;
    // URL parsing strips explicit default ports such as :80.
    let (_, port) = authority.rsplit('@').next()?.rsplit_once(':')?;
    if !port.bytes().all(|byte| byte.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        && url.host().is_some()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('.')
        .trim_end_matches('.')
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

fn bypasses_proxy(rule: &str, host: &str) -> bool {
    if let Ok(ip) = rule.parse::<IpAddr>() {
        return host.parse::<IpAddr>().ok() == Some(ip);
    }
    let Some((prefix, rest)) = rule.split_once('*') else {
        return host == rule
            || host
                .strip_suffix(rule)
                .is_some_and(|head| head.ends_with('.'));
    };
    let (middle, suffix) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut remaining) = host
        .strip_prefix(prefix)
        .and_then(|host| host.strip_suffix(suffix))
    else {
        return false;
    };
    for part in middle.split('*').filter(|part| !part.is_empty()) {
        let Some((_, tail)) = remaining.split_once(part) else {
            return false;
        };
        remaining = tail;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    async fn serve_one(listener: TcpListener) -> String {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        headers
    }

    #[tokio::test]
    async fn manual_proxy_authenticates_and_bypasses_a_matching_host() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ProxySettings {
            mode: ProxyMode::Manual,
            address: format!("http://user:p%40ss@{}", proxy.local_addr().unwrap()),
            bypass: "example.org\n127.0.0.1".into(),
        }
        .http_builder(Language::En)
        .unwrap()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
        let origin_url = format!("http://{}/direct", origin.local_addr().unwrap());
        let proxy_task = tokio::spawn(serve_one(proxy));
        let origin_task = tokio::spawn(serve_one(origin));
        let request_url = "http://proxy-test.invalid/path";
        assert!(client
            .get(request_url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        assert!(client
            .get(origin_url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        let proxied = proxy_task.await.unwrap();
        assert!(proxied.starts_with("GET http://proxy-test.invalid/path "));
        assert!(proxied.contains("proxy-authorization: Basic dXNlcjpwQHNz\r\n"));
        let direct = origin_task.await.unwrap();
        assert!(direct.starts_with("GET /direct "));
        assert!(!direct.contains("proxy-authorization"));
    }

    #[tokio::test]
    async fn manual_socks5_proxy_connects_to_the_requested_endpoint() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ProxySettings {
            mode: ProxyMode::Manual,
            address: format!("socks5://{}", proxy.local_addr().unwrap()),
            bypass: String::new(),
        }
        .http_builder(Language::En)
        .unwrap()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            stream.write_all(&[5, 0]).await.unwrap();
            let mut connect = [0; 10];
            stream.read_exact(&mut connect).await.unwrap();
            assert_eq!(connect, [5, 1, 0, 1, 127, 0, 0, 1, 0, 80]);
            stream
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                .await
                .unwrap();
            let mut request = String::new();
            let mut stream = BufReader::new(stream);
            stream.read_line(&mut request).await.unwrap();
            assert!(request.starts_with("GET /through-socks "));
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            stream
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });
        let response = client
            .get("http://127.0.0.1/through-socks")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
        peer.await.unwrap();
    }

    #[test]
    fn validates_addresses_and_matches_bypass_rules() {
        for valid in [
            "http://localhost:80",
            "https://proxy.example:443",
            "socks5://[::1]:1080",
        ] {
            assert!(parse_address(valid).is_some(), "{valid}");
        }
        for invalid in [
            "http://localhost",
            "http://[::1]",
            "ftp://proxy:21",
            "http://proxy:0",
            "http://proxy:80/path",
        ] {
            assert!(parse_address(invalid).is_none(), "{invalid}");
        }
        assert!(bypasses_proxy("example.com", "api.example.com"));
        assert!(!bypasses_proxy("example.com", "badexample.com"));
        assert!(bypasses_proxy("api*.example.*", "api-1.example.net"));
        assert!(!bypasses_proxy("*.example.com", "example.com"));
        assert!(bypasses_proxy("::1", "0:0:0:0:0:0:0:1"));
        assert!(!bypasses_proxy("127.0.0.1", "sub.127.0.0.1"));
        assert!(bypasses_proxy("*", "example.com"));
    }
}
