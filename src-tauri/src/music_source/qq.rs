//! QQ 音乐：搜索走公开搜索接口，取链交由 LX 脚本（qingliang）。

use serde_json::{Value, json};

use crate::music_source_adaptor::http;
use crate::music_source_adaptor::{OnlineTrack, SourcePlugin};

pub const ID: &str = "qq";
pub const NAME: &str = "QQ音乐";
pub const LX_SOURCE: &str = "tx";
pub const SCRIPT_PATH: &str = "qingliang/latest.js";
pub const DEFAULT_QUALITY: &str = "128k";
pub const QUALITIES: &[&str] = &["128k"];

pub fn plugin() -> SourcePlugin {
    SourcePlugin {
        id: ID,
        name: NAME,
        lx_source: LX_SOURCE,
        script_path: SCRIPT_PATH,
        default_quality: DEFAULT_QUALITY,
        qualities: QUALITIES,
        search: |keyword, limit| Box::pin(search(keyword, limit)),
        music_info: |track| music_info(track),
    }
}

pub async fn search(keyword: String, limit: usize) -> Result<Vec<OnlineTrack>, String> {
    let limit = limit.clamp(1, 30).to_string();
    let url = http::with_query(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp",
        &[
            ("w", keyword.trim()),
            ("format", "json"),
            ("n", &limit),
            ("p", "1"),
        ],
    );
    let data = http::get_json(&url, &[("Referer", "https://y.qq.com/")]).await?;
    let list = data
        .pointer("/data/song/list")
        .and_then(Value::as_array)
        .ok_or_else(|| "QQ音乐未返回搜索结果".to_owned())?;
    Ok(list.iter().filter_map(parse_track).collect())
}

fn parse_track(song: &Value) -> Option<OnlineTrack> {
    let id = song
        .get("songmid")
        .and_then(http::id_string)
        .or_else(|| song.get("mid").and_then(http::id_string))?;
    let name = http::clean_text(song.get("songname").and_then(Value::as_str)?);
    if name.is_empty() {
        return None;
    }
    let artists: Vec<String> = song
        .get("singer")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|artist| {
                    let name = http::clean_text(artist.get("name").and_then(Value::as_str)?);
                    (!name.is_empty()).then_some(name)
                })
                .collect()
        })
        .unwrap_or_default();
    let (artist, artists) = http::join_or_unknown(artists);
    let album = song
        .get("albumname")
        .and_then(Value::as_str)
        .map(http::clean_text)
        .unwrap_or_default();
    let cover = song
        .get("albummid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|mid| !mid.is_empty())
        .map(|mid| format!("https://y.gtimg.cn/music/photo_new/T002R300x300M000{mid}.jpg"));
    let duration_ms = http::u64_loose(song.get("interval"))
        .or_else(|| http::u64_loose(song.get("duration")))
        .unwrap_or(0)
        .saturating_mul(1000);
    Some(OnlineTrack {
        platform: ID.to_owned(),
        platform_name: NAME.to_owned(),
        id: id.clone(),
        name,
        artist,
        artists,
        album,
        duration_ms,
        cover,
        qualities: QUALITIES.iter().map(|q| (*q).to_owned()).collect(),
        mid: Some(id.clone()),
        media_mid: song
            .get("media_mid")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..OnlineTrack::default()
    })
}

pub fn music_info(track: &OnlineTrack) -> Value {
    let seconds = track.duration_ms / 1000;
    json!({
        "id": track.id,
        "songmid": track.mid.clone().unwrap_or_else(|| track.id.clone()),
        "mid": track.mid.clone().unwrap_or_else(|| track.id.clone()),
        "media_mid": track.media_mid,
        "name": track.name,
        "songname": track.name,
        "singer": track.artist,
        "artist": track.artist,
        "albumName": track.album,
        "album": track.album,
        "interval": seconds.to_string(),
        "duration": seconds.to_string(),
    })
}
