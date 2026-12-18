//! 酷我音乐：搜索走公开 r.s 接口，取链交由 LX 脚本（feichangdao）。

use serde_json::{Value, json};

use crate::music_source_adaptor::http;
use crate::music_source_adaptor::{OnlineTrack, SourcePlugin};

pub const ID: &str = "kuwo";
pub const NAME: &str = "酷我音乐";
pub const LX_SOURCE: &str = "kw";
pub const SCRIPT_PATH: &str = "feichangdao/latest.js";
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
        "https://search.kuwo.cn/r.s",
        &[
            ("client", "kt"),
            ("all", keyword.trim()),
            ("pn", "0"),
            ("rn", &limit),
            ("uid", "0"),
            ("ver", "kwplayer_ar_9.2.2.1"),
            ("vipver", "1"),
            ("show_copyright_off", "1"),
            ("newver", "1"),
            ("ft", "music"),
            ("cluster", "0"),
            ("strategy", "2012"),
            ("encoding", "utf8"),
            ("rformat", "json"),
            ("mobi", "1"),
            ("issubtitle", "1"),
        ],
    );
    let data = http::get_json(&url, &[("Referer", "https://www.kuwo.cn/")]).await?;
    let list = data
        .get("abslist")
        .and_then(Value::as_array)
        .ok_or_else(|| "酷我音乐未返回搜索结果".to_owned())?;
    Ok(list.iter().filter_map(parse_track).collect())
}

fn parse_track(song: &Value) -> Option<OnlineTrack> {
    let raw_id = song
        .get("MUSICRID")
        .and_then(http::id_string)
        .or_else(|| song.get("DC_TARGETID").and_then(http::id_string))
        .or_else(|| song.get("id").and_then(http::id_string))?;
    let id = raw_id
        .strip_prefix("MUSIC_")
        .unwrap_or(&raw_id)
        .trim()
        .to_owned();
    if id.is_empty() {
        return None;
    }
    let name = song
        .get("SONGNAME")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| song.get("NAME").and_then(Value::as_str))
        .map(http::clean_text)?;
    if name.is_empty() {
        return None;
    }
    let artist_raw = song
        .get("ARTIST")
        .and_then(Value::as_str)
        .or_else(|| song.get("FARTIST").and_then(Value::as_str))
        .unwrap_or("");
    let (artist, artists) = http::join_or_unknown(http::split_artists(artist_raw));
    let album = song
        .get("ALBUM")
        .and_then(Value::as_str)
        .map(http::clean_text)
        .unwrap_or_default();
    let cover = song
        .get("web_albumpic_short")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| {
            format!(
                "https://img4.kuwo.cn/star/albumcover/{}",
                path.trim_start_matches('/')
            )
        });
    let duration_ms = http::u64_loose(song.get("DURATION"))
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
        rid: Some(id.clone()),
        album_id: song.get("ALBUMID").and_then(http::id_string),
        ..OnlineTrack::default()
    })
}

pub fn music_info(track: &OnlineTrack) -> Value {
    let seconds = track.duration_ms / 1000;
    let rid = track.rid.clone().unwrap_or_else(|| track.id.clone());
    json!({
        "id": rid,
        "rid": rid,
        "songmid": rid,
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
