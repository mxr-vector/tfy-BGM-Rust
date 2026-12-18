//! LX 音源脚本文本拉取：默认代理优先，失败后在代理池随机轮换重试 2 次。
//!
//! 成功拉取的脚本会落盘缓存 6 小时，减少重复请求；缓存不命中时严格按
//! 「默认代理 → 随机代理 ×2」执行，三次都失败才返回错误。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::music_source_adaptor::SourcePlugin;
use crate::music_source_adaptor::http;

const RAW_BASE: &str = "https://raw.githubusercontent.com/pdone/lx-music-source/main/";
const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_SCRIPT_BYTES: usize = 4 * 1024 * 1024;
const MAX_RETRIES: usize = 2;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub default_proxy: String,
    pub proxies: Vec<String>,
}

impl ProxyConfig {
    pub fn new(default_proxy: String, proxies: Vec<String>) -> Self {
        let default_proxy = normalize_base(&default_proxy).unwrap_or_default();
        let proxies: Vec<String> = proxies
            .iter()
            .filter_map(|proxy| normalize_base(proxy))
            .collect();
        Self {
            default_proxy,
            proxies,
        }
    }

    fn default_base(&self) -> Option<String> {
        normalize_base(&self.default_proxy)
    }

    fn pool(&self) -> Vec<String> {
        self.proxies
            .iter()
            .filter_map(|proxy| normalize_base(proxy))
            .collect()
    }
}

/// 归一化代理前缀：去掉首尾空白、校验 HTTP(S) 并补齐结尾 `/`。
pub fn normalize_base(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.chars().count() > 256 {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) || value.contains(['?', '#']) {
        return None;
    }
    let mut normalized = value.to_owned();
    if !normalized.ends_with('/') {
        normalized.push('/');
    }
    Some(normalized)
}

pub fn raw_script_url(plugin: &SourcePlugin) -> String {
    format!("{RAW_BASE}{}", plugin.script_path.trim_start_matches('/'))
}

pub fn proxy_url(base: &str, target: &str) -> String {
    let base = normalize_base(base).unwrap_or_else(|| base.trim().to_owned());
    format!("{base}{}", target.trim())
}

fn script_cache_path(cache_dir: &Path, plugin: &SourcePlugin, raw_url: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(raw_url.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    cache_dir
        .join("music-source")
        .join(format!("{}-{}.js", plugin.id, &digest[..12]))
}

fn read_fresh_cache(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let age = SystemTime::now().duration_since(modified).ok()?;
    if age > CACHE_TTL || metadata.len() == 0 || metadata.len() as usize > MAX_SCRIPT_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    validate_script_text(&text).ok()?;
    Some(text)
}

fn write_cache(path: &Path, text: &str) {
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    if fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp, path);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

/// 拉取结果：`from_cache` 为 true 时无需再次落盘缓存。
pub struct LoadedScript {
    pub text: String,
    pub from_cache: bool,
}

/// 加载平台对应的 LX 脚本源码：非强制时优先读取 6 小时内的缓存，否则经代理拉取。
///
/// 拉取成功只返回文本，不在此处写缓存；调用方需在 QuickJS 初始化成功后再调用
/// [`cache_script`]，避免把无法执行的脚本写入缓存。`force = true` 会绕过并清理旧缓存。
pub async fn load_script(
    plugin: &SourcePlugin,
    cache_dir: &Path,
    config: &ProxyConfig,
    force: bool,
) -> Result<LoadedScript, String> {
    let raw_url = raw_script_url(plugin);
    let cache_path = script_cache_path(cache_dir, plugin, &raw_url);
    if force {
        let _ = fs::remove_file(&cache_path);
    } else if let Some(cached) = read_fresh_cache(&cache_path) {
        return Ok(LoadedScript {
            text: cached,
            from_cache: true,
        });
    }
    let text = fetch_with_rotation(&raw_url, config).await?;
    Ok(LoadedScript {
        text,
        from_cache: false,
    })
}

/// 脚本成功初始化后写入 6 小时缓存。
pub fn cache_script(plugin: &SourcePlugin, cache_dir: &Path, text: &str) {
    let raw_url = raw_script_url(plugin);
    let cache_path = script_cache_path(cache_dir, plugin, &raw_url);
    write_cache(&cache_path, text);
}

async fn fetch_with_rotation(target: &str, config: &ProxyConfig) -> Result<String, String> {
    let default_base = config
        .default_base()
        .ok_or_else(|| "未配置可用的在线音源默认代理".to_owned())?;
    let mut tried = vec![default_base.clone()];
    let mut errors = Vec::new();

    match fetch_via(&default_base, target).await {
        Ok(text) => return Ok(text),
        Err(error) => errors.push(format!("默认代理失败：{error}")),
    }

    let pool = config.pool();
    for _ in 0..MAX_RETRIES {
        let (base, remaining) = random_candidate(&pool, &tried);
        if let Some(base) = base {
            tried.push(base.clone());
            match fetch_via(&base, target).await {
                Ok(text) => return Ok(text),
                Err(error) => errors.push(format!("{base}：{error}")),
            }
            if remaining == 0 {
                break;
            }
        } else {
            break;
        }
    }

    Err(format!(
        "音源脚本拉取失败（已重试 {MAX_RETRIES} 次）：{}",
        errors.join("；")
    ))
}

/// 从代理池中随机挑一个未尝试过的代理；没有剩余候选时返回 `None`。
fn random_candidate(pool: &[String], tried: &[String]) -> (Option<String>, usize) {
    let candidates: Vec<&String> = pool
        .iter()
        .filter(|proxy| !tried.iter().any(|used| used == *proxy))
        .collect();
    if candidates.is_empty() {
        return (None, 0);
    }
    let seed = u128::from_le_bytes(*uuid::Uuid::new_v4().as_bytes());
    let index = (seed % candidates.len() as u128) as usize;
    (Some(candidates[index].clone()), candidates.len() - 1)
}

async fn fetch_via(base: &str, target: &str) -> Result<String, String> {
    let url = proxy_url(base, target);
    let response = http::client()
        .get(&url)
        .timeout(ATTEMPT_TIMEOUT)
        .header("Accept", "application/javascript, text/javascript, */*")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "请求超时".to_owned()
            } else {
                "网络请求失败".to_owned()
            }
        })?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > MAX_SCRIPT_BYTES)
    {
        return Err("脚本体积异常".to_owned());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "读取响应失败".to_owned())?;
    if bytes.len() > MAX_SCRIPT_BYTES {
        return Err("脚本体积异常".to_owned());
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    validate_script_text(&text)?;
    Ok(text)
}

fn validate_script_text(text: &str) -> Result<(), String> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return Err("返回内容为空".to_owned());
    }
    if trimmed.len() < 64 {
        return Err("返回内容过短，不是有效脚本".to_owned());
    }
    let head: String = trimmed.chars().take(256).collect();
    let lower = head.to_ascii_lowercase();
    if lower.starts_with('<') || lower.contains("<!doctype") || lower.contains("<html") {
        return Err("代理返回了网页而不是脚本".to_owned());
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Err("代理返回了非脚本数据".to_owned());
    }
    if !trimmed.contains("lx") && !trimmed.contains("EVENT_NAMES") {
        return Err("返回内容不是 LX 音源脚本".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_url_normalizes_base() {
        assert_eq!(
            proxy_url(
                "https://gh.llkk.cc",
                "https://raw.githubusercontent.com/a/b"
            ),
            "https://gh.llkk.cc/https://raw.githubusercontent.com/a/b"
        );
        assert!(normalize_base("https://ghproxy.cn/").is_some());
        assert!(normalize_base("file:///etc/passwd").is_none());
        assert!(normalize_base("https://example.com/?x=1").is_none());
    }

    #[tokio::test]
    async fn falls_back_to_random_proxy_when_default_fails() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let script = format!(
            "/*!\n * @name mock\n * @version v1\n */\n{}",
            "var lx = globalThis.lx; ".repeat(8)
        );
        let body = script.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 2048];
                let _ = socket.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let plugin = crate::music_source::netease::plugin();
        let config = ProxyConfig::new(
            "http://127.0.0.1:1/".to_owned(),
            vec![format!("http://{addr}/")],
        );
        let dir = tempfile::tempdir().unwrap();
        let loaded = load_script(&plugin, dir.path(), &config, false)
            .await
            .unwrap();
        assert!(loaded.text.contains("var lx"));
        server.abort();
    }

    #[test]
    fn rejects_html_proxy_pages() {
        assert!(validate_script_text("<!DOCTYPE html><html>blocked</html>").is_err());
        assert!(
            validate_script_text(&format!(
                "/*! @name lx source */\n{}",
                "var lx = 1;".repeat(20)
            ))
            .is_ok()
        );
    }

    #[test]
    fn accepts_chinese_script_headers_without_slicing_panic() {
        // 构造中文注释让第 256 字节落在多字节字符中间，验证校验逻辑按字符边界截断。
        let meta = "中文音源说明".repeat(80);
        let script = format!(
            "/*!\n * @name 中文音源\n * @description {meta}\n */\n{}",
            "var lx = globalThis.lx; ".repeat(8)
        );
        assert!(validate_script_text(&script).is_ok());
    }

    #[tokio::test]
    async fn failed_or_forced_fetch_does_not_reuse_cached_script() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = format!(
            "/*!\n * @name mock\n * @version v1\n */\n{}",
            "var lx = globalThis.lx; ".repeat(8)
        );
        let served = body.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 2048];
                let _ = socket.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    served.len(),
                    served
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let plugin = crate::music_source::netease::plugin();
        let config = ProxyConfig::new(
            "http://127.0.0.1:1/".to_owned(),
            vec![format!("http://{addr}/")],
        );
        let dir = tempfile::tempdir().unwrap();
        let first = load_script(&plugin, dir.path(), &config, false)
            .await
            .unwrap();
        assert!(!first.from_cache);
        // 拉取本身不写缓存；只有初始化成功后 cache_script 才落盘。
        let raw_url = raw_script_url(&plugin);
        let cache_path = script_cache_path(dir.path(), &plugin, &raw_url);
        assert!(!cache_path.exists());
        cache_script(&plugin, dir.path(), &first.text);
        assert!(cache_path.exists());

        let cached = load_script(&plugin, dir.path(), &config, false)
            .await
            .unwrap();
        assert!(cached.from_cache);
        let forced = load_script(&plugin, dir.path(), &config, true)
            .await
            .unwrap();
        assert!(!forced.from_cache);
        server.abort();
    }
}
