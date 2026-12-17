//! 酷狗音乐：搜索走公开搜索接口，取链交由 LX 脚本（qingliang）。

use serde_json::{Value, json};

use crate::music_source_adaptor::http;
use crate::music_source_adaptor::{OnlineTrack, SourcePlugin};

pub const ID: &str = "kugou";
pub const NAME: &str = "酷狗音乐";
pub const LX_SOURCE: &str = "kg";
pub const SCRIPT_PATH: &str = "qingliang/latest.js";
pub const DEFAULT_QUALITY: &str = "320k";
pub const QUALITIES: &[&str] = &["128k", "320k"];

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
        "https://songsearch.kugou.com/song_search_v2",
        &[
            ("keyword", keyword.trim()),
            ("page", "1"),
            ("pagesize", &limit),
            ("platform", "WebFilter"),
            ("userid", "-1"),
            ("clientver", "2000"),
            ("iscorrection", "1"),
            ("privilege_filter", "0"),
            ("filter", "10"),
        ],
    );
    let data = http::get_json(&url, &[("Referer", "https://www.kugou.com/")]).await?;
    let list = data
        .pointer("/data/lists")
        .and_then(Value::as_array)
        .ok_or_else(|| "酷狗音乐未返回搜索结果".to_owned())?;
    Ok(list.iter().filter_map(parse_track).collect())
}

fn parse_track(song: &Value) -> Option<OnlineTrack> {
    let hash = song
        .get("FileHash")
        .and_then(http::id_string)
        .or_else(|| song.get("Hash").and_then(http::id_string))?;
    let name = http::clean_text(song.get("SongName").and_then(Value::as_str)?);
    if name.is_empty() {
        return None;
    }
    let singer_raw = song
        .get("SingerName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (artist, artists) = http::join_or_unknown(http::split_artists(singer_raw));
    let album = song
        .get("AlbumName")
        .and_then(Value::as_str)
        .map(http::clean_text)
        .unwrap_or_default();
    let duration_ms = http::u64_loose(song.get("Duration"))
        .unwrap_or(0)
        .saturating_mul(1000);
    let has_flac = song
        .get("SQFileHash")
        .and_then(Value::as_str)
        .is_some_and(|hash| !hash.trim().is_empty() && hash.trim() != "0");
    let mut qualities: Vec<String> = QUALITIES.iter().map(|q| (*q).to_owned()).collect();
    if has_flac {
        qualities.push("flac".to_owned());
    }
    Some(OnlineTrack {
        platform: ID.to_owned(),
        platform_name: NAME.to_owned(),
        id: hash.clone(),
        name,
        artist,
        artists,
        album,
        duration_ms,
        cover: None,
        qualities,
        hash: Some(hash.clone()),
        album_id: song.get("AlbumID").and_then(http::id_string),
        ..OnlineTrack::default()
    })
}

pub fn music_info(track: &OnlineTrack) -> Value {
    let seconds = track.duration_ms / 1000;
    let hash = track.hash.clone().unwrap_or_else(|| track.id.clone());
    json!({
        "id": hash,
        "hash": hash,
        "songmid": hash,
        "name": track.name,
        "songname": track.name,
        "singer": track.artist,
        "artist": track.artist,
        "albumName": track.album,
        "album": track.album,
        "albumId": track.album_id,
        "interval": seconds.to_string(),
        "duration": seconds.to_string(),
    })
}
