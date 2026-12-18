//! 在线音乐收藏：持久化曲目信息与解析出的请求链接（音频地址）。
//!
//! 数据保存在应用配置目录的 `online-favorites.json`，按平台 + 曲目 ID 去重。

use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::music_source_adaptor::OnlineTrack;

const MAX_FAVORITES: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OnlineFavorite {
    pub track: OnlineTrack,
    /// 收藏时解析出的音频请求链接；后续可直接据此判断来源或重新请求。
    pub request_url: String,
    pub quality: String,
    pub created_at_ms: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn same_track(left: &OnlineTrack, right: &OnlineTrack) -> bool {
    left.platform == right.platform && left.id.trim() == right.id.trim()
}

pub fn load(path: &Path) -> Vec<OnlineFavorite> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_slice::<Vec<OnlineFavorite>>(&bytes) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|favorite| {
            !favorite.track.platform.trim().is_empty()
                && !favorite.track.id.trim().is_empty()
                && seen.insert((favorite.track.platform.clone(), favorite.track.id.clone()))
        })
        .take(MAX_FAVORITES)
        .collect()
}

pub fn save(path: &Path, list: &[OnlineFavorite]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("创建收藏目录失败：{error}"))?;
    }
    let bytes =
        serde_json::to_vec_pretty(list).map_err(|error| format!("序列化收藏失败：{error}"))?;
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, bytes).map_err(|error| format!("写入收藏失败：{error}"))?;
    fs::rename(&tmp, path).map_err(|error| format!("保存收藏失败：{error}"))
}

pub fn contains(list: &[OnlineFavorite], track: &OnlineTrack) -> bool {
    list.iter()
        .any(|favorite| same_track(&favorite.track, track))
}

static TOGGLE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 串行化在线收藏的读改写：解析请求链接期间持有锁，避免并发收藏互相覆盖；
/// 解析完成后重新读取最新列表再合并，确保其它写入不会被旧快照回滚。
pub async fn toggle_favorite<F, Fut>(
    path: &Path,
    track: &OnlineTrack,
    resolve: F,
) -> Result<Vec<OnlineFavorite>, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(String, String), String>>,
{
    let _guard = TOGGLE_LOCK.lock().await;
    let mut list = load(path);
    if contains(&list, track) {
        toggle(&mut list, track, String::new(), String::new());
        save(path, &list)?;
        return Ok(list);
    }
    let (request_url, quality) = resolve().await?;
    let mut latest = load(path);
    if let Some(existing) = latest
        .iter_mut()
        .find(|favorite| same_track(&favorite.track, track))
    {
        existing.request_url = request_url;
        existing.quality = quality;
    } else {
        toggle(&mut latest, track, request_url, quality);
    }
    save(path, &latest)?;
    Ok(latest)
}

/// 切换收藏状态，返回切换后列表中是否包含该曲目。
pub fn toggle(
    list: &mut Vec<OnlineFavorite>,
    track: &OnlineTrack,
    request_url: String,
    quality: String,
) -> bool {
    if let Some(index) = list
        .iter()
        .position(|favorite| same_track(&favorite.track, track))
    {
        list.remove(index);
        return false;
    }
    list.insert(
        0,
        OnlineFavorite {
            track: track.clone(),
            request_url,
            quality,
            created_at_ms: now_ms(),
        },
    );
    list.truncate(MAX_FAVORITES);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_adds_records_link_and_removes() {
        let mut list = Vec::new();
        let track = OnlineTrack {
            platform: "netease".into(),
            platform_name: "网易云音乐".into(),
            id: "123".into(),
            name: "测试歌曲".into(),
            ..OnlineTrack::default()
        };
        assert!(toggle(
            &mut list,
            &track,
            "https://cdn.example/123.mp3".into(),
            "320k".into()
        ));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].request_url, "https://cdn.example/123.mp3");
        assert!(contains(&list, &track));
        assert!(!toggle(&mut list, &track, String::new(), String::new()));
        assert!(list.is_empty());
    }

    #[test]
    fn persists_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("online-favorites.json");
        let track = OnlineTrack {
            platform: "qq".into(),
            id: "mid-1".into(),
            name: "晴天".into(),
            ..OnlineTrack::default()
        };
        let list = vec![
            OnlineFavorite {
                track: track.clone(),
                request_url: "https://example.com/a.m4a".into(),
                quality: "128k".into(),
                created_at_ms: 1,
            },
            OnlineFavorite {
                track,
                request_url: "https://example.com/a.m4a".into(),
                quality: "128k".into(),
                created_at_ms: 2,
            },
        ];
        save(&path, &list).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].request_url, "https://example.com/a.m4a");
    }

    #[tokio::test]
    async fn concurrent_favorites_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("online-favorites.json");
        let first = OnlineTrack {
            platform: "netease".into(),
            platform_name: "网易云音乐".into(),
            id: "1".into(),
            name: "第一首".into(),
            ..OnlineTrack::default()
        };
        let second = OnlineTrack {
            platform: "qq".into(),
            platform_name: "QQ音乐".into(),
            id: "2".into(),
            name: "第二首".into(),
            ..OnlineTrack::default()
        };
        let (left, right) = tokio::join!(
            toggle_favorite(&path, &first, || async {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                Ok(("https://cdn.example/1.mp3".to_owned(), "320k".to_owned()))
            }),
            toggle_favorite(&path, &second, || async {
                Ok(("https://cdn.example/2.m4a".to_owned(), "128k".to_owned()))
            }),
        );
        assert!(left.is_ok());
        assert!(right.is_ok());
        let loaded = load(&path);
        assert_eq!(loaded.len(), 2);
        assert!(contains(&loaded, &first));
        assert!(contains(&loaded, &second));
        let first_record = loaded
            .iter()
            .find(|favorite| favorite.track.id == "1")
            .unwrap();
        assert_eq!(first_record.request_url, "https://cdn.example/1.mp3");

        // 移除操作不会被先前快照中的旧曲目复活。
        let removed = toggle_favorite(&path, &first, || async {
            panic!("removing an existing favorite should not resolve URL")
        })
        .await
        .unwrap();
        assert_eq!(removed.len(), 1);
        assert!(contains(&removed, &second));
    }
}
