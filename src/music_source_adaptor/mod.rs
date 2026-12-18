//! 在线音源兼容层：把 `music_source` 中互相独立的平台插件，
//! 通过统一的搜索 / 取链 / 缓存接口暴露给应用界面。
//!
//! 每个平台插件持有自己的 LX 脚本路径；脚本经国内代理池拉取后交给
//! [`lx`] 模块在内嵌 QuickJS 中执行，按平台隔离运行时与错误。

pub mod favorites;
pub mod http;
pub mod lx;
pub mod proxy;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};
use tokio::runtime::Handle;

use self::lx::LxWorker;
use self::proxy::ProxyConfig;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 进程级在线音源运行时：网络请求与 QuickJS 任务都在这里执行。
pub fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    install_crypto_provider();
    let built = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("无法初始化在线音源运行时：{error}"))?;
    Ok(RUNTIME.get_or_init(|| built))
}

/// rustls 依赖树里可能同时存在多个加密后端，首次建连前显式选择 ring。
pub fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

const SEARCH_LIMIT: usize = 20;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_AUDIO_BYTES: usize = 100 * 1024 * 1024;

/// 前端展示 / 回传的在线曲目。平台差异字段在各自 `music_source` 模块里补齐。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OnlineTrack {
    pub platform: String,
    pub platform_name: String,
    pub id: String,
    pub name: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u64,
    pub cover: Option<String>,
    pub qualities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
}

/// 平台搜索入口：关键词与条数上限，返回该平台曲目或失败原因。
pub type SearchFn = fn(String, usize) -> BoxFuture<'static, Result<Vec<OnlineTrack>, String>>;

/// 一个平台音源插件的静态描述与搜索 / musicInfo 适配入口。
#[derive(Clone, Copy)]
pub struct SourcePlugin {
    pub id: &'static str,
    pub name: &'static str,
    /// LX 脚本中的平台标识：`wy` / `tx` / `kw` / `kg` / `mg`。
    pub lx_source: &'static str,
    /// `pdone/lx-music-source` 仓库内的脚本相对路径。
    pub script_path: &'static str,
    pub default_quality: &'static str,
    pub qualities: &'static [&'static str],
    pub search: SearchFn,
    pub music_info: fn(&OnlineTrack) -> JsonValue,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub lx_source: String,
    pub script_path: String,
    pub default_quality: String,
    pub qualities: Vec<String>,
    pub ready: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub error: Option<String>,
    pub count: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub tracks: Vec<OnlineTrack>,
    pub sources: Vec<SourceStatus>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineAudio {
    pub path: String,
    pub size: u64,
    pub mime: String,
}

#[derive(Default)]
struct SlotState {
    worker: Option<Arc<LxWorker>>,
    error: Option<String>,
}

struct PlatformSlot {
    plugin: SourcePlugin,
    load_lock: tokio::sync::Mutex<()>,
    state: Mutex<SlotState>,
}

impl PlatformSlot {
    fn worker(&self) -> Option<Arc<LxWorker>> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.worker.clone())
    }

    fn set_ready(&self, worker: Arc<LxWorker>) {
        if let Ok(mut state) = self.state.lock() {
            state.worker = Some(worker);
            state.error = None;
        }
    }

    fn set_error(&self, error: String) {
        if let Ok(mut state) = self.state.lock() {
            state.worker = None;
            state.error = Some(error);
        }
    }

    fn status(&self) -> SourceInfo {
        let (ready, error) = self
            .state
            .lock()
            .map(|state| (state.worker.is_some(), state.error.clone()))
            .unwrap_or((false, None));
        SourceInfo {
            id: self.plugin.id.to_owned(),
            name: self.plugin.name.to_owned(),
            lx_source: self.plugin.lx_source.to_owned(),
            script_path: self.plugin.script_path.to_owned(),
            default_quality: self.plugin.default_quality.to_owned(),
            qualities: self
                .plugin
                .qualities
                .iter()
                .map(|quality| (*quality).to_owned())
                .collect(),
            ready,
            error,
        }
    }
}

fn platforms() -> &'static Vec<PlatformSlot> {
    static SLOTS: OnceLock<Vec<PlatformSlot>> = OnceLock::new();
    SLOTS.get_or_init(|| {
        crate::music_source::registry()
            .into_iter()
            .map(|plugin| PlatformSlot {
                plugin,
                load_lock: tokio::sync::Mutex::new(()),
                state: Mutex::new(SlotState::default()),
            })
            .collect()
    })
}

fn slot_by_id(id: &str) -> Option<&'static PlatformSlot> {
    platforms().iter().find(|slot| slot.plugin.id == id)
}

fn plugin_by_id(id: &str) -> Option<SourcePlugin> {
    slot_by_id(id).map(|slot| slot.plugin)
}

/// 当前所有平台音源的静态信息与脚本加载状态。
pub fn sources() -> Vec<SourceInfo> {
    platforms().iter().map(PlatformSlot::status).collect()
}

async fn ensure_loaded(
    plugin: SourcePlugin,
    cache_dir: &Path,
    config: &ProxyConfig,
    handle: Handle,
    force: bool,
) -> Result<Arc<LxWorker>, String> {
    let slot = slot_by_id(plugin.id).ok_or_else(|| format!("未知音源平台：{}", plugin.id))?;
    if !force && let Some(worker) = slot.worker() {
        return Ok(worker);
    }
    let _guard = slot.load_lock.lock().await;
    if !force && let Some(worker) = slot.worker() {
        return Ok(worker);
    }
    let outcome = async {
        let loaded = proxy::load_script(&plugin, cache_dir, config, force).await?;
        let worker = LxWorker::spawn(plugin, loaded.text.clone(), handle).await?;
        if !loaded.from_cache {
            proxy::cache_script(&plugin, cache_dir, &loaded.text);
        }
        Ok::<_, String>(worker)
    }
    .await;
    match outcome {
        Ok(worker) => {
            slot.set_ready(worker.clone());
            Ok(worker)
        }
        Err(error) => {
            slot.set_error(error.clone());
            Err(error)
        }
    }
}

/// 并发加载所有平台脚本，返回最新状态；单个平台失败不影响其余平台。
/// `force = true` 时忽略已有运行时与缓存，重新拉取并初始化全部平台脚本。
pub async fn prepare(cache_dir: PathBuf, config: ProxyConfig, force: bool) -> Vec<SourceInfo> {
    let handle = Handle::current();
    let mut tasks = Vec::new();
    for slot in platforms() {
        let plugin = slot.plugin;
        let cache_dir = cache_dir.clone();
        let config = config.clone();
        let handle = handle.clone();
        tasks.push(tokio::spawn(async move {
            let _ = ensure_loaded(plugin, &cache_dir, &config, handle, force).await;
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
    sources()
}

/// 并发搜索各平台；结果保留失败平台的状态，便于界面逐平台展示错误。
pub async fn search(keyword: &str, filter: Option<Vec<String>>) -> SearchResponse {
    let keyword = keyword.trim().to_owned();
    if keyword.is_empty() {
        return SearchResponse {
            tracks: Vec::new(),
            sources: Vec::new(),
        };
    }
    let filter: Vec<String> = filter
        .unwrap_or_default()
        .into_iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();

    let mut tasks = Vec::new();
    for (index, slot) in platforms().iter().enumerate() {
        let plugin = slot.plugin;
        if !filter.is_empty() && !filter.iter().any(|id| id == plugin.id) {
            continue;
        }
        let keyword = keyword.clone();
        let handle = tokio::spawn(async move {
            let started = Instant::now();
            let outcome =
                tokio::time::timeout(SEARCH_TIMEOUT, (plugin.search)(keyword, SEARCH_LIMIT)).await;
            let elapsed_ms = started.elapsed().as_millis() as u64;
            match outcome {
                Ok(Ok(tracks)) => (
                    SourceStatus {
                        id: plugin.id.to_owned(),
                        name: plugin.name.to_owned(),
                        ok: true,
                        error: None,
                        count: tracks.len(),
                        elapsed_ms,
                    },
                    tracks,
                ),
                Ok(Err(error)) => (
                    SourceStatus {
                        id: plugin.id.to_owned(),
                        name: plugin.name.to_owned(),
                        ok: false,
                        error: Some(error),
                        count: 0,
                        elapsed_ms,
                    },
                    Vec::new(),
                ),
                Err(_) => (
                    SourceStatus {
                        id: plugin.id.to_owned(),
                        name: plugin.name.to_owned(),
                        ok: false,
                        error: Some("搜索超时".to_owned()),
                        count: 0,
                        elapsed_ms,
                    },
                    Vec::new(),
                ),
            }
        });
        tasks.push((index, plugin, handle));
    }

    let mut results = Vec::new();
    for (index, plugin, handle) in tasks {
        match handle.await {
            Ok((status, tracks)) => results.push((index, status, tracks)),
            Err(_) => results.push((
                index,
                SourceStatus {
                    id: plugin.id.to_owned(),
                    name: plugin.name.to_owned(),
                    ok: false,
                    error: Some("搜索任务异常".to_owned()),
                    count: 0,
                    elapsed_ms: 0,
                },
                Vec::new(),
            )),
        }
    }
    results.sort_by_key(|(index, _, _)| *index);

    let mut tracks = Vec::new();
    let mut sources = Vec::new();
    for (_, status, mut items) in results {
        sources.push(status);
        tracks.append(&mut items);
    }
    SearchResponse { tracks, sources }
}

fn quality_for(plugin: SourcePlugin, track: &OnlineTrack) -> String {
    track
        .qualities
        .iter()
        .find(|q| *q == plugin.default_quality)
        .cloned()
        .or_else(|| {
            track
                .qualities
                .iter()
                .find(|q| q.as_str() == "320k")
                .cloned()
        })
        .or_else(|| track.qualities.first().cloned())
        .unwrap_or_else(|| plugin.default_quality.to_owned())
}

async fn resolve_url(
    track: &OnlineTrack,
    quality: &str,
    cache_dir: &Path,
    config: &ProxyConfig,
    handle: Handle,
) -> Result<String, String> {
    let plugin =
        plugin_by_id(&track.platform).ok_or_else(|| format!("未知音源平台：{}", track.platform))?;
    if track.id.trim().is_empty() {
        return Err("歌曲缺少平台 ID".to_owned());
    }
    let worker = ensure_loaded(plugin, cache_dir, config, handle, false).await?;
    let music_info = (plugin.music_info)(track);
    let result = worker
        .resolve(
            "musicUrl",
            plugin.lx_source,
            json!({ "musicInfo": music_info, "type": quality }),
        )
        .await?;
    let url = match result {
        JsonValue::String(url) => url,
        JsonValue::Object(map) => map
            .get("url")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned(),
        _ => String::new(),
    };
    let url = url.trim().to_owned();
    if url.is_empty() {
        return Err("音源未返回可用播放地址".to_owned());
    }
    http::validate_public_url(&url)?;
    Ok(url)
}

fn download_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        crate::music_source_adaptor::install_crypto_provider();
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(90))
            .redirect(http::public_redirect_policy())
            .user_agent(http::UA)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn cache_stem(track: &OnlineTrack, quality: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{}:{}:{}", track.platform, track.id.trim(), quality.trim()).as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    digest[..32].to_owned()
}

fn audio_extension_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"fLaC") {
        return Some("flac");
    }
    // MP3：ID3 标签或帧同步头（0xFFEx / 0xFFFx）。
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        return Some("mp3");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("m4a");
    }
    if bytes.starts_with(b"OggS") {
        return Some("ogg");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        return Some("wav");
    }
    None
}

fn cached_audio_is_valid(path: &Path, ext: &str) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 16];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    audio_extension_from_magic(&head[..read]) == Some(ext)
}

fn find_cached_audio(audio_dir: &Path, stem: &str) -> Option<(PathBuf, &'static str)> {
    for ext in ["mp3", "m4a", "flac", "ogg", "wav"] {
        let path = audio_dir.join(format!("{stem}.{ext}"));
        if !path.is_file() {
            continue;
        }
        let non_empty = path.metadata().map(|m| m.len() > 0).unwrap_or(false);
        if non_empty && cached_audio_is_valid(&path, ext) {
            return Some((path, ext));
        }
        // 历史遗留或被截断的缓存：直接清理，下次重新解析下载。
        let _ = std::fs::remove_file(&path);
    }
    None
}

fn sniff_extension(bytes: &[u8]) -> Option<&'static str> {
    audio_extension_from_magic(bytes)
}

fn mime_for_extension(ext: &str) -> &'static str {
    match ext {
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// 解析曲目的音频请求链接与最终音质，供收藏时记录链接等场景复用。
pub async fn resolve_request_url(
    track: &OnlineTrack,
    quality: Option<String>,
    cache_dir: &Path,
    config: &ProxyConfig,
) -> Result<(String, String), String> {
    let plugin =
        plugin_by_id(&track.platform).ok_or_else(|| format!("未知音源平台：{}", track.platform))?;
    let quality = quality
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| quality_for(plugin, track));
    let url = resolve_url(track, &quality, cache_dir, config, Handle::current()).await?;
    Ok((url, quality))
}

/// 解析播放地址并把音频下载到应用缓存，供现有播放器直接读取。
pub async fn fetch_audio(
    track: &OnlineTrack,
    quality: Option<String>,
    cache_dir: &Path,
    config: &ProxyConfig,
) -> Result<OnlineAudio, String> {
    let plugin =
        plugin_by_id(&track.platform).ok_or_else(|| format!("未知音源平台：{}", track.platform))?;
    let quality = quality
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| quality_for(plugin, track));
    let audio_dir = cache_dir.join("online-music");
    let stem = cache_stem(track, &quality);
    if let Some((path, ext)) = find_cached_audio(&audio_dir, &stem) {
        let size = path.metadata().map(|meta| meta.len()).unwrap_or(0);
        return Ok(OnlineAudio {
            path: path.to_string_lossy().into_owned(),
            size,
            mime: mime_for_extension(ext).to_owned(),
        });
    }

    let url = resolve_url(track, &quality, cache_dir, config, Handle::current()).await?;
    let response = download_client().get(&url).send().await.map_err(|error| {
        if error.is_timeout() {
            "下载音频超时".to_owned()
        } else {
            "无法连接音频地址".to_owned()
        }
    })?;
    if !response.status().is_success() {
        return Err(format!("音频地址返回状态码 {}", response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > MAX_AUDIO_BYTES)
    {
        return Err("音频文件过大，已取消下载".to_owned());
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let mut response = response;
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > MAX_AUDIO_BYTES {
                    return Err("音频文件过大，已取消下载".to_owned());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => return Err("读取音频数据失败".to_owned()),
        }
    }
    if bytes.is_empty() {
        return Err("音频文件为空".to_owned());
    }
    let trimmed = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map(|index| &bytes[index..])
        .unwrap_or(&bytes);
    let lower_type = content_type.to_ascii_lowercase();
    if lower_type.contains("text/html")
        || lower_type.contains("application/json")
        || trimmed.starts_with(b"<")
        || trimmed.starts_with(b"{")
    {
        return Err("音源返回的不是音频文件".to_owned());
    }

    let Some(ext) = sniff_extension(&bytes) else {
        return Err("音源返回的不是可识别的音频文件".to_owned());
    };
    let path = audio_dir.join(format!("{stem}.{ext}"));
    let target = path.clone();
    let size = bytes.len() as u64;
    let payload = bytes;
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        std::fs::create_dir_all(&audio_dir)
            .map_err(|error| format!("创建缓存目录失败：{error}"))?;
        let tmp = target.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, &payload).map_err(|error| format!("写入缓存失败：{error}"))?;
        std::fs::rename(&tmp, &target).map_err(|error| format!("保存缓存失败：{error}"))?;
        Ok(())
    })
    .await
    .map_err(|_| "保存音频缓存失败".to_owned())??;
    Ok(OnlineAudio {
        path: path.to_string_lossy().into_owned(),
        size,
        mime: mime_for_extension(ext).to_owned(),
    })
}

/// 切换在线曲目收藏；新增时先解析并记录音频请求链接。
pub async fn toggle_favorite(
    path: &Path,
    track: &OnlineTrack,
    quality: Option<String>,
    cache_dir: &Path,
    config: &ProxyConfig,
) -> Result<Vec<favorites::OnlineFavorite>, String> {
    let cache_dir = cache_dir.to_path_buf();
    let config = config.clone();
    favorites::toggle_favorite(path, track, move || async move {
        resolve_request_url(track, quality, &cache_dir, &config)
            .await
            .map_err(|error| format!("收藏失败，无法记录请求链接：{error}"))
    })
    .await
}

/// 删除解码失败的在线音频缓存文件，确保下次重新下载。
pub fn invalidate_audio_cache(cache_dir: &Path, path: &str) -> Result<(), String> {
    let cache_root = cache_dir.join("online-music");
    let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) else {
        return Err("无效的缓存路径".to_owned());
    };
    let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()) else {
        return Err("无效的缓存路径".to_owned());
    };
    if !["mp3", "m4a", "flac", "ogg", "wav"]
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    {
        return Err("无效的缓存路径".to_owned());
    }
    let target = cache_root.join(name);
    if target.is_file() {
        std::fs::remove_file(&target).map_err(|error| format!("清理音频缓存失败：{error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_prefers_platform_default() {
        let plugin = crate::music_source::qq::plugin();
        let track = OnlineTrack {
            platform: "qq".into(),
            qualities: vec!["320k".into(), "128k".into()],
            ..OnlineTrack::default()
        };
        assert_eq!(quality_for(plugin, &track), "128k");
    }

    #[test]
    fn sniff_audio_extensions() {
        assert_eq!(sniff_extension(b"ID3\x04"), Some("mp3"));
        assert_eq!(sniff_extension(&[0xff, 0xfb, 0x90, 0x00]), Some("mp3"));
        assert_eq!(sniff_extension(b"fLaC...."), Some("flac"));
        assert_eq!(sniff_extension(b"....ftypM4A "), Some("m4a"));
        assert_eq!(sniff_extension(b"OggS...."), Some("ogg"));
        assert_eq!(sniff_extension(b"RIFF....WAVE"), Some("wav"));
        // 纯文本错误页或未知载荷不能按 MP3 持久化。
        assert_eq!(sniff_extension(b"plain text error response"), None);
        assert_eq!(sniff_extension(b"\x00\x01"), None);
    }

    #[test]
    fn cache_stem_depends_on_platform_id_and_quality() {
        let track = OnlineTrack {
            platform: "netease".into(),
            id: "123".into(),
            ..OnlineTrack::default()
        };
        assert_ne!(cache_stem(&track, "128k"), cache_stem(&track, "320k"));
    }

    #[test]
    fn cached_audio_is_validated_and_corrupt_files_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let audio_dir = dir.path().join("online-music");
        std::fs::create_dir_all(&audio_dir).unwrap();
        let corrupt = audio_dir.join("stem.mp3");
        std::fs::write(&corrupt, b"<html>error</html>").unwrap();
        assert!(find_cached_audio(&audio_dir, "stem").is_none());
        assert!(!corrupt.exists());

        let valid = audio_dir.join("stem.flac");
        std::fs::write(&valid, b"fLaC....").unwrap();
        let (found, ext) = find_cached_audio(&audio_dir, "stem").unwrap();
        assert_eq!(found, valid);
        assert_eq!(ext, "flac");
    }

    #[test]
    fn invalidation_stays_inside_audio_cache() {
        let dir = tempfile::tempdir().unwrap();
        let audio_dir = dir.path().join("online-music");
        std::fs::create_dir_all(&audio_dir).unwrap();
        let cached = audio_dir.join("track.m4a");
        std::fs::write(&cached, b"....ftypM4A ").unwrap();
        invalidate_audio_cache(dir.path(), cached.to_str().unwrap()).unwrap();
        assert!(!cached.exists());

        let outside = dir.path().join("outside.mp3");
        std::fs::write(&outside, b"ID3").unwrap();
        let traversal = format!("{}/../outside.mp3", audio_dir.display());
        invalidate_audio_cache(dir.path(), &traversal).unwrap();
        assert!(outside.exists());
        assert!(invalidate_audio_cache(dir.path(), "track.txt").is_err());
    }

    #[test]
    #[ignore = "需要联网验证真实代理、脚本与音乐平台"]
    fn live_prepare_search_and_fetch() {
        let runtime = runtime().expect("runtime");
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let proxy = std::env::var("TFY_LIVE_MUSIC_PROXY")
                .unwrap_or_else(|_| "https://ghproxy.cn/".into());
            let config = ProxyConfig::new(proxy.clone(), vec![proxy]);
            let sources = prepare(dir.path().to_path_buf(), config.clone(), true).await;
            println!("sources: {sources:?}");
            assert!(
                sources.iter().any(|source| source.ready),
                "no source ready: {sources:?}"
            );
            let retried = prepare(dir.path().to_path_buf(), config.clone(), false).await;
            println!("retried sources: {retried:?}");
            let ready: Vec<&str> = retried
                .iter()
                .filter(|source| source.ready)
                .map(|source| source.id.as_str())
                .collect();
            let response = search("晴天", None).await;
            println!("search statuses: {:?}", response.sources);
            assert!(
                response.sources.iter().any(|status| status.ok),
                "no platform returned results"
            );
            let track = response
                .tracks
                .iter()
                .find(|track| ready.contains(&track.platform.as_str()))
                .cloned()
                .expect("search should return a track from a ready platform");
            let audio = fetch_audio(&track, None, dir.path(), &config)
                .await
                .unwrap_or_else(|error| panic!("fetch {}: {error}", track.name));
            println!("audio: {audio:?}");
            assert!(std::path::Path::new(&audio.path).is_file());
            assert!(audio.size > 0);

            let favorites_path = dir.path().join("online-favorites.json");
            let added = toggle_favorite(&favorites_path, &track, None, dir.path(), &config)
                .await
                .expect("favorite should resolve request url");
            assert_eq!(added.len(), 1);
            assert!(!added[0].request_url.is_empty());
            let loaded = favorites::load(&favorites_path);
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].track.id, track.id);
            let removed = toggle_favorite(&favorites_path, &track, None, dir.path(), &config)
                .await
                .expect("removing favorite should not resolve");
            assert!(removed.is_empty());
        });
    }

    #[test]
    #[ignore = "需要联网验证真实平台取链"]
    fn live_resolve_each_platform() {
        let runtime = runtime().expect("runtime");
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let proxy = std::env::var("TFY_LIVE_MUSIC_PROXY")
                .unwrap_or_else(|_| "https://ghproxy.net/".into());
            let config = ProxyConfig::new(proxy.clone(), vec![proxy]);
            let sources = prepare(dir.path().to_path_buf(), config.clone(), true).await;
            assert!(
                sources.iter().all(|source| source.ready),
                "sources: {sources:?}"
            );
            for platform in ["netease", "qq", "kuwo", "kugou"] {
                let response = search("Jay", Some(vec![platform.into()])).await;
                println!("status {platform}: {:?}", response.sources);
                let Some(track) = response.tracks.first() else {
                    println!("{platform}: no tracks");
                    continue;
                };
                println!("{platform} track: {} / {}", track.id, track.name);
                match resolve_request_url(track, None, dir.path(), &config).await {
                    Ok((url, quality)) => println!(
                        "{platform} resolve ok: {quality} {}",
                        &url[..url.len().min(100)]
                    ),
                    Err(error) => println!("{platform} resolve ERR: {error}"),
                }
                match fetch_audio(track, None, dir.path(), &config).await {
                    Ok(audio) => {
                        println!("{platform} fetch ok: {} bytes {}", audio.size, audio.path)
                    }
                    Err(error) => println!("{platform} fetch ERR: {error}"),
                }
            }
        });
    }
}
