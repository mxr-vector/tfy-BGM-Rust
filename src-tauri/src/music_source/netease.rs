//! 网易云音乐：搜索走公开搜索接口，取链交由 LX 脚本（qingliang）。

use serde_json::{Value, json};

use crate::music_source_adaptor::http;
use crate::music_source_adaptor::{OnlineTrack, SourcePlugin};

pub const ID: &str = "netease";
pub const NAME: &str = "网易云音乐";
pub const LX_SOURCE: &str = "wy";
pub const SCRIPT_PATH: &str = "qingliang/latest.js";
pub const DEFAULT_QUALITY: &str = "320k";
pub const QUALITIES: &[&str] = &["128k", "320k", "flac"];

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
        "https://music.163.com/api/search/get/web",
        &[
            ("s", keyword.trim()),
            ("type", "1"),
            ("limit", &limit),
            ("offset", "0"),
        ],
    );
    let data = http::get_json(&url, &[("Referer", "https://music.163.com/")]).await?;
    let songs = match data.pointer("/result/songs").and_then(Value::as_array) {
        Some(songs) => songs,
        None => {
            if data.get("code").and_then(Value::as_u64) == Some(200) {
                return Ok(Vec::new());
            }
            return Err("网易云未返回搜索结果".to_owned());
        }
    };
    Ok(songs.iter().filter_map(parse_track).collect())
}

fn parse_track(song: &Value) -> Option<OnlineTrack> {
    let id = song.get("id").and_then(http::id_string)?;
    let name = http::clean_text(song.get("name").and_then(Value::as_str)?);
    if name.is_empty() {
        return None;
    }
    let artists: Vec<String> = song
        .get("artists")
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
        .pointer("/album/name")
        .and_then(Value::as_str)
        .map(http::clean_text)
        .unwrap_or_default();
    let cover = song
        .pointer("/album/picUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    let duration_ms = http::u64_loose(song.get("duration")).unwrap_or(0);
    Some(OnlineTrack {
        platform: ID.to_owned(),
        platform_name: NAME.to_owned(),
        id,
        name,
        artist,
        artists,
        album,
        duration_ms,
        cover,
        qualities: QUALITIES.iter().map(|q| (*q).to_owned()).collect(),
        ..OnlineTrack::default()
    })
}

pub fn music_info(track: &OnlineTrack) -> Value {
    let seconds = track.duration_ms / 1000;
    json!({
        "id": track.id,
        "songmid": track.id,
        "mid": track.id,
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
