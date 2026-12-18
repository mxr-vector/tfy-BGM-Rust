//! 平台搜索与 LX 脚本共用的 HTTP 工具。
//!
//! 统一设置超时、User-Agent 与重定向上限；对外只暴露 JSON / 文本读取和少量解析辅助，
//! 让每个平台模块保持独立，不共享任何可变状态。

use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use serde_json::Value;

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

/// 重定向策略：限制 8 跳，并在每一跳重新校验目标必须是公网 HTTP(S) 地址。
pub fn public_redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("重定向次数过多");
        }
        match validate_public_url(attempt.url().as_str()) {
            Ok(_) => attempt.follow(),
            Err(_) => attempt.error("重定向地址无效"),
        }
    })
}

pub fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        crate::music_source_adaptor::install_crypto_provider();
        Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .redirect(public_redirect_policy())
            .user_agent(UA)
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

pub fn with_query(base: &str, params: &[(&str, &str)]) -> String {
    let mut url = Url::parse(base).expect("静态接口地址必须有效");
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
    }
    url.to_string()
}

fn headers_from(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

fn network_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "网络请求超时".to_owned()
    } else {
        "网络请求失败".to_owned()
    }
}

pub async fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
    let response = client()
        .get(url)
        .headers(headers_from(headers))
        .send()
        .await
        .map_err(|error| network_error(&error))?;
    if !response.status().is_success() {
        return Err(format!("接口返回状态码 {}", response.status().as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| network_error(&error))?;
    serde_json::from_slice(&bytes).map_err(|_| "接口返回格式无法解析".to_owned())
}

/// 去除脚本 / 接口返回文本中的 HTML 标签与常见实体。
pub fn clean_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_tag = false;
    for ch in value.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .trim()
        .to_owned()
}

pub fn split_artists(raw: &str) -> Vec<String> {
    raw.split(['&', '、', ',', '，', '/', ';', '；'])
        .map(clean_text)
        .filter(|name| !name.is_empty())
        .collect()
}

pub fn join_or_unknown(artists: Vec<String>) -> (String, Vec<String>) {
    if artists.is_empty() {
        ("未知歌手".to_owned(), artists)
    } else {
        (artists.join(" / "), artists)
    }
}

/// 宽松读取 ID：兼容数字与数字字符串，并过滤空值。
pub fn id_string(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => number.as_u64().map(|id| id.to_string()),
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        _ => None,
    }
}

pub fn u64_loose(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_f64().map(|v| v.max(0.0) as u64)),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|v| v.max(0.0) as u64),
        _ => None,
    }
}

/// 只允许公网 HTTP(S) 地址，避免远程脚本或接口把请求引向本机 / 内网。
pub fn validate_public_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 4096 {
        return Err("音频地址无效".to_owned());
    }
    let url = Url::parse(trimmed).map_err(|_| "音频地址无效".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("音频地址协议不受支持".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("音频地址无效".to_owned());
    }
    let Some(host) = url.host_str() else {
        return Err("音频地址无效".to_owned());
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return Err("音频地址无效".to_owned());
    }
    if let Ok(ip) = host.parse::<IpAddr>()
        && !is_public_ip(ip)
    {
        return Err("音频地址无效".to_owned());
    }
    Ok(url)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!((a, b), (0x2001, 0..=0x1ff | 0x0db8) | (0x2002 | 0x3fff, _))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn redirect_to_private_address_is_rejected_before_following() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 1024];
                let _ = socket.read(&mut buffer).await;
                server_hits.fetch_add(1, Ordering::Relaxed);
                let location = format!("http://127.0.0.1:{}/secret", addr.port());
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let outcome = client().get(format!("http://{addr}/redirect")).send().await;
        assert!(outcome.is_err(), "private redirect target must be rejected");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        server.abort();
    }
}
