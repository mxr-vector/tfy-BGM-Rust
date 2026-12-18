//! 在线音源页面：聚合搜索、平台与收藏筛选、在线试听队列和代理配置。

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use bgm_core::prefs::{DEFAULT_MUSIC_SOURCE_PROXIES, DEFAULT_MUSIC_SOURCE_PROXY};
use bgm_core::{PlayMode, Song};
use gpui::Rgba;
use url::Url;

use crate::library::cache_dir;
use crate::music_source_adaptor::favorites::{self, OnlineFavorite};
use crate::music_source_adaptor::proxy::ProxyConfig;
use crate::music_source_adaptor::{
    self, OnlineAudio, OnlineTrack, SearchResponse, SourceInfo, SourceStatus,
};

use super::audio_tools::{tool_header, tool_panel};
use super::*;

pub(super) const LOCAL_SEARCH_PLACEHOLDER: &str = "搜索曲名或分类";
pub(super) const ONLINE_SEARCH_PLACEHOLDER: &str = "搜索在线音乐：歌名 / 歌手 / 专辑，回车搜索";

const ONLINE_KEY_PREFIX: &str = "online:";
const PLATFORM_ALL: &str = "all";
const MAX_PROXY_POOL: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LibraryMode {
    Local,
    Online,
}

enum OnlineEvent {
    Prepared {
        generation: u64,
        result: Result<Vec<SourceInfo>, String>,
    },
    Searched {
        token: u64,
        result: Result<SearchResponse, String>,
    },
    FavoritesLoaded {
        result: Result<Vec<OnlineFavorite>, String>,
    },
    FavoriteToggled {
        removing: bool,
        result: Result<Vec<OnlineFavorite>, String>,
    },
    ListPlayReady {
        request_id: u64,
        epoch: u64,
        key: String,
        queue: Vec<OnlineTrack>,
        index: usize,
        mode: Option<PlayMode>,
        result: Result<OnlineAudio, String>,
    },
    QueuedPlayReady {
        key: String,
        epoch: u64,
        intent: TrackStart,
        result: Result<OnlineAudio, String>,
    },
}

/// 任务结束时投递事件；panic 展开时由 Drop 投递失败事件，避免播放状态永久卡住。
struct EventOnDrop {
    tx: Sender<OnlineEvent>,
    event: Option<OnlineEvent>,
}

impl Drop for EventOnDrop {
    fn drop(&mut self) {
        if let Some(event) = self.event.take() {
            let _ = self.tx.send(event);
        }
    }
}

impl EventOnDrop {
    fn new(tx: Sender<OnlineEvent>, event: OnlineEvent) -> Self {
        Self {
            tx,
            event: Some(event),
        }
    }
}

pub(super) struct OnlineMusic {
    pub(super) mode: LibraryMode,
    pub(super) query: String,
    pub(super) platform: String,
    pub(super) favorites_only: bool,
    pub(super) sources: Vec<SourceInfo>,
    pub(super) tracks: Vec<OnlineTrack>,
    pub(super) statuses: Vec<SourceStatus>,
    pub(super) favorites: Vec<OnlineFavorite>,
    pub(super) searching: bool,
    pub(super) searched: bool,
    pub(super) preparing: bool,
    pub(super) loading_key: Option<String>,
    search_token: u64,
    prepare_generation: u64,
    sources_fetched: bool,
    favorites_fetched: bool,
    prepared_once: bool,
    reload_after_prepare: bool,
    events_tx: Sender<OnlineEvent>,
    events_rx: Receiver<OnlineEvent>,
    virtual_songs: HashMap<String, Song>,
    track_by_key: HashMap<String, OnlineTrack>,
    selection_epoch: u64,
    playback_request_seq: u64,
    pub(super) pending_key: Option<String>,
    pub(super) pending_autoplay: bool,
}

impl OnlineMusic {
    pub(super) fn new() -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        Self {
            mode: LibraryMode::Local,
            query: String::new(),
            platform: PLATFORM_ALL.into(),
            favorites_only: false,
            sources: Vec::new(),
            tracks: Vec::new(),
            statuses: Vec::new(),
            favorites: Vec::new(),
            searching: false,
            searched: false,
            preparing: false,
            loading_key: None,
            search_token: 0,
            prepare_generation: 0,
            sources_fetched: false,
            favorites_fetched: false,
            prepared_once: false,
            reload_after_prepare: false,
            events_tx,
            events_rx,
            virtual_songs: HashMap::new(),
            track_by_key: HashMap::new(),
            selection_epoch: 0,
            playback_request_seq: 0,
            pending_key: None,
            pending_autoplay: false,
        }
    }

    fn remember_track(&mut self, track: &OnlineTrack) {
        let key = track_key(track);
        self.track_by_key.insert(key.clone(), track.clone());
        let existing_path = self
            .virtual_songs
            .get(&key)
            .map(|song| song.path.clone())
            .unwrap_or_default();
        let mut song = virtual_song(track);
        if !existing_path.is_empty() {
            song.file_name = file_name_from_path(&existing_path);
            song.path = existing_path;
        }
        self.virtual_songs.insert(key, song);
    }

    fn remember_tracks(&mut self, tracks: &[OnlineTrack]) {
        for track in tracks {
            self.remember_track(track);
        }
    }

    /// 保留队列、在线收藏、当前曲目与在途下载引用的虚拟曲目。
    pub(super) fn retain_keys(&mut self, queue: &[String], current: Option<&str>) {
        let mut keep: HashSet<String> = queue.iter().cloned().collect();
        for favorite in &self.favorites {
            keep.insert(track_key(&favorite.track));
        }
        if let Some(key) = &self.loading_key {
            keep.insert(key.clone());
        }
        if let Some(key) = &self.pending_key {
            keep.insert(key.clone());
        }
        if let Some(key) = current {
            keep.insert(key.to_owned());
        }
        self.virtual_songs.retain(|key, _| keep.contains(key));
        self.track_by_key.retain(|key, _| keep.contains(key));
    }

    fn set_song_path(&mut self, key: &str, path: &str) -> bool {
        let Some(song) = self.virtual_songs.get_mut(key) else {
            return false;
        };
        song.path = path.to_owned();
        song.file_name = file_name_from_path(path);
        true
    }

    pub(super) fn clear_song_path(&mut self, key: &str) {
        if let Some(song) = self.virtual_songs.get_mut(key) {
            song.path.clear();
            song.file_name.clear();
        }
    }

    pub(super) fn song(&self, key: &str) -> Option<&Song> {
        self.virtual_songs.get(key)
    }

    fn track_for(&self, key: &str) -> Option<&OnlineTrack> {
        self.track_by_key.get(key)
    }

    pub(super) fn reset_results(&mut self) {
        self.search_token = self.search_token.wrapping_add(1);
        self.tracks.clear();
        self.statuses.clear();
        self.searched = false;
        self.searching = false;
    }

    fn select(&mut self, key: &str) -> u64 {
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        if self.pending_key.as_deref() != Some(key) {
            self.pending_key = None;
            self.pending_autoplay = false;
        }
        self.selection_epoch
    }

    fn cancel_selection(&mut self) -> u64 {
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.pending_key = None;
        self.pending_autoplay = false;
        self.selection_epoch
    }

    fn is_current_selection(&self, epoch: u64) -> bool {
        epoch == self.selection_epoch
    }

    fn pending_matches(&self, key: &str) -> bool {
        self.pending_key.as_deref() == Some(key)
    }

    pub(super) fn pending_is_current(&self, current_key: Option<&str>) -> bool {
        self.pending_key.is_some() && self.pending_key.as_deref() == current_key
    }

    pub(super) fn toggle_pending_autoplay(&mut self) -> bool {
        self.pending_autoplay = !self.pending_autoplay;
        self.pending_autoplay
    }

    fn visible_tracks(&self) -> Vec<OnlineTrack> {
        let source: Vec<OnlineTrack> = if self.favorites_only {
            self.favorites
                .iter()
                .map(|favorite| favorite.track.clone())
                .collect()
        } else {
            self.tracks.clone()
        };
        if self.platform == PLATFORM_ALL {
            source
        } else {
            source
                .into_iter()
                .filter(|track| track.platform == self.platform)
                .collect()
        }
    }

    fn platform_count(&self, platform: &str) -> usize {
        if self.favorites_only {
            self.favorites
                .iter()
                .filter(|favorite| favorite.track.platform == platform)
                .count()
        } else {
            self.tracks
                .iter()
                .filter(|track| track.platform == platform)
                .count()
        }
    }

    fn collection_count(&self) -> usize {
        if self.favorites_only {
            self.favorites.len()
        } else {
            self.tracks.len()
        }
    }

    fn favorite_for(&self, track: &OnlineTrack) -> Option<&OnlineFavorite> {
        self.favorites.iter().find(|favorite| {
            favorite.track.platform == track.platform && favorite.track.id == track.id
        })
    }

    fn is_favorite(&self, track: &OnlineTrack) -> bool {
        self.favorite_for(track).is_some()
    }
}

pub(super) fn track_key(track: &OnlineTrack) -> String {
    format!("{ONLINE_KEY_PREFIX}{}:{}", track.platform, track.id.trim())
}

pub(super) fn is_online_key(key: &str) -> bool {
    key.starts_with(ONLINE_KEY_PREFIX)
}

fn file_name_from_path(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn virtual_song(track: &OnlineTrack) -> Song {
    Song {
        key: track_key(track),
        title: track.name.clone(),
        file_name: String::new(),
        category: track.platform_name.clone(),
        path: String::new(),
        artist: (!track.artist.trim().is_empty()).then(|| track.artist.clone()),
        album: (!track.album.trim().is_empty()).then(|| track.album.clone()),
        genre: None,
        duration_ms: u32::try_from(track.duration_ms).ok().filter(|ms| *ms > 0),
    }
}

fn platform_color(platform: &str) -> Rgba {
    match platform {
        "netease" => rgb(0xf43f5e),
        "qq" => rgb(0x22c55e),
        "kuwo" => rgb(0xf59e0b),
        "kugou" => rgb(0x3b82f6),
        _ => theme_color(ACCENT),
    }
}

fn platform_name(sources: &[SourceInfo], platform: &str) -> String {
    sources
        .iter()
        .find(|source| source.id == platform)
        .map_or_else(|| platform.to_owned(), |source| source.name.clone())
}

fn duration_label(duration_ms: u64) -> String {
    if duration_ms == 0 {
        "--:--".into()
    } else {
        format_time(Duration::from_millis(duration_ms))
    }
}

fn elapsed_label(elapsed_ms: u64) -> String {
    format!("{:.1}s", elapsed_ms as f64 / 1000.0)
}

/// 校验单个代理地址：非空、HTTP(S)、长度不超过 256、无空白/控制字符及查询参数/片段。
pub(super) fn validate_proxy(raw: &str, label: &str) -> Result<(), String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{label}不能为空"));
    }
    let lower = value.to_ascii_lowercase();
    let valid_shape = (lower.starts_with("http://") || lower.starts_with("https://"))
        && value.chars().count() <= 256
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace());
    if !valid_shape
        || Url::parse(value)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_none()
    {
        return Err(format!("{label}不是有效的 HTTP 或 HTTPS 地址"));
    }
    if value.contains(['?', '#']) {
        return Err(format!("{label}不能包含查询参数或片段"));
    }
    Ok(())
}

fn online_empty_state(
    icon_name: &'static str,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> gpui::Div {
    div()
        .flex_1()
        .min_h(px(0.))
        .p_6()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(icon(icon_name, 36., theme_color(FAINT)))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(520.))
                .text_size(px(12.))
                .text_color(theme_color(MUTED))
                .child(detail.into()),
        )
}

impl Workspace {
    pub(super) fn online_proxy_config(&self) -> ProxyConfig {
        ProxyConfig::new(
            self.library.prefs.music_source_default_proxy.clone(),
            self.library.prefs.music_source_proxies.clone(),
        )
    }

    pub(super) fn online_favorites_path(&self) -> PathBuf {
        crate::library::config_dir().join("online-favorites.json")
    }

    pub(super) fn song_by_key(&self, key: &str) -> Option<Song> {
        self.online_music
            .song(key)
            .cloned()
            .or_else(|| self.library.song(key).cloned())
    }

    pub(super) fn retain_online_keys(&mut self) {
        let current = self.current_key();
        self.online_music
            .retain_keys(&self.queue, current.as_deref());
    }

    pub(super) fn ensure_online_sources(&mut self, cx: &mut Context<Self>) {
        if !self.online_music.sources_fetched {
            self.online_music.sources = music_source_adaptor::sources();
            self.online_music.sources_fetched = true;
        }
        if !self.online_music.favorites_fetched {
            let path = self.online_favorites_path();
            let tx = self.online_music.events_tx.clone();
            if let Ok(runtime) = music_source_adaptor::runtime() {
                runtime.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || favorites::load(&path))
                        .await
                        .map_err(|error| format!("读取在线收藏失败：{error}"));
                    let _ = tx.send(OnlineEvent::FavoritesLoaded { result });
                });
            }
        }
        self.prepare_online_sources(false, cx);
    }

    pub(super) fn prepare_online_sources(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.online_music.preparing {
            return;
        }
        let all_ready = self.online_music.prepared_once
            && !self.online_music.sources.is_empty()
            && self.online_music.sources.iter().all(|source| source.ready);
        if all_ready && !force {
            return;
        }
        let generation = self.online_music.prepare_generation.wrapping_add(1);
        self.online_music.prepare_generation = generation;
        self.online_music.preparing = true;
        let cache_dir = cache_dir();
        let config = self.online_proxy_config();
        let tx = self.online_music.events_tx.clone();
        cx.notify();
        match music_source_adaptor::runtime() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let sources = music_source_adaptor::prepare(cache_dir, config, force).await;
                    let _ = tx.send(OnlineEvent::Prepared {
                        generation,
                        result: Ok(sources),
                    });
                });
            }
            Err(error) => {
                self.online_music.preparing = false;
                self.show_toast(format!("加载在线音源失败：{error}"), true, cx);
            }
        }
    }

    pub(super) fn reload_online_sources(&mut self, cx: &mut Context<Self>) {
        self.prepare_online_sources(true, cx);
    }

    pub(super) fn submit_online_search(&mut self, cx: &mut Context<Self>) {
        let keyword = self.online_music.query.trim().to_owned();
        if keyword.is_empty() {
            self.show_toast("请输入要搜索的歌名、歌手或专辑", false, cx);
            return;
        }
        self.online_music.favorites_only = false;
        let token = self.online_music.search_token.wrapping_add(1);
        self.online_music.search_token = token;
        self.online_music.searching = true;
        self.online_music.searched = true;
        let tx = self.online_music.events_tx.clone();
        cx.notify();
        match music_source_adaptor::runtime() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let response = music_source_adaptor::search(&keyword, None).await;
                    let _ = tx.send(OnlineEvent::Searched {
                        token,
                        result: Ok(response),
                    });
                });
            }
            Err(error) => {
                self.online_music.searching = false;
                self.show_toast(format!("在线搜索失败：{error}"), true, cx);
            }
        }
    }

    pub(super) fn set_library_mode(&mut self, mode: LibraryMode, cx: &mut Context<Self>) {
        if self.online_music.mode == mode {
            return;
        }
        self.online_music.mode = mode;
        let text = match mode {
            LibraryMode::Local => self.query.clone(),
            LibraryMode::Online => self.online_music.query.clone(),
        };
        let placeholder = match mode {
            LibraryMode::Local => LOCAL_SEARCH_PLACEHOLDER,
            LibraryMode::Online => ONLINE_SEARCH_PLACEHOLDER,
        };
        self.search.update(cx, |field, cx| {
            field.set_placeholder(placeholder, cx);
            field.set_text(text, cx);
        });
        if mode == LibraryMode::Online && self.view == AppView::Library {
            self.ensure_online_sources(cx);
        }
        cx.notify();
    }

    pub(super) fn library_source_tabs(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let current = self.online_music.mode;
        let show_focus = self.keyboard_focus_visible;
        div()
            .flex()
            .items_center()
            .gap_1()
            .children([LibraryMode::Local, LibraryMode::Online].map(|mode| {
                let active = mode == current;
                let (id, label, icon_name) = match mode {
                    LibraryMode::Local => ("library-source-local", "本地音源", "music"),
                    LibraryMode::Online => ("library-source-online", "在线音源", "headphones"),
                };
                controls::keyboard_control(id, show_focus)
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if active {
                        fade(theme_color(ACCENT), 0.12)
                    } else {
                        fade(theme_color(CONTROL_TINT), 0.0)
                    })
                    .text_color(if active {
                        theme_color(ACCENT)
                    } else {
                        theme_color(MUTED)
                    })
                    .hover(|style| {
                        style
                            .bg(fade(theme_color(CONTROL_TINT), 0.09))
                            .text_color(theme_color(TEXT))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_library_mode(mode, cx);
                        this.after_button_click(window, cx);
                    }))
                    .child(icon(
                        icon_name,
                        14.,
                        if active {
                            theme_color(ACCENT)
                        } else {
                            theme_color(FAINT)
                        },
                    ))
                    .child(label)
            }))
            .into_any_element()
    }

    pub(super) fn play_online_track(&mut self, track: OnlineTrack, cx: &mut Context<Self>) {
        let visible = self.online_music.visible_tracks();
        let index = visible
            .iter()
            .position(|item| item.platform == track.platform && item.id == track.id);
        if let Some(index) = index {
            self.play_online_from_list(visible, index, None, true, cx);
        } else {
            self.play_online_from_list(vec![track], 0, None, true, cx);
        }
    }

    pub(super) fn play_online_all(&mut self, cx: &mut Context<Self>) {
        let list = self.online_music.visible_tracks();
        if list.is_empty() {
            return;
        }
        self.play_online_from_list(list, 0, Some(PlayMode::Sequence), false, cx);
    }

    pub(super) fn shuffle_online(&mut self, cx: &mut Context<Self>) {
        let list = self.online_music.visible_tracks();
        if list.is_empty() {
            return;
        }
        let start = fastrand::usize(0..list.len());
        self.play_online_from_list(list, start, Some(PlayMode::Shuffle), false, cx);
    }

    fn play_online_from_list(
        &mut self,
        list: Vec<OnlineTrack>,
        start_index: usize,
        mode: Option<PlayMode>,
        toggle_current: bool,
        cx: &mut Context<Self>,
    ) {
        if self.guard_library_playback() || list.is_empty() {
            return;
        }
        let index = start_index.min(list.len() - 1);
        let track = list[index].clone();
        let key = track_key(&track);
        if self.online_music.loading_key.as_deref() == Some(key.as_str())
            || self.online_music.pending_matches(&key)
        {
            return;
        }
        if toggle_current
            && self.current_key().as_deref() == Some(key.as_str())
            && is_online_key(&key)
        {
            self.toggle_playback();
            return;
        }
        self.online_music.playback_request_seq =
            self.online_music.playback_request_seq.wrapping_add(1);
        let request_id = self.online_music.playback_request_seq;
        let epoch = self.online_music.cancel_selection();
        self.online_music.remember_tracks(&list);
        self.online_music.loading_key = Some(key.clone());
        let cache_dir = cache_dir();
        let config = self.online_proxy_config();
        let tx = self.online_music.events_tx.clone();
        cx.notify();
        match music_source_adaptor::runtime() {
            Ok(runtime) => {
                let task_track = track.clone();
                runtime.spawn(async move {
                    let mut completion = EventOnDrop::new(
                        tx,
                        OnlineEvent::ListPlayReady {
                            request_id,
                            epoch,
                            key,
                            queue: list,
                            index,
                            mode,
                            result: Err("在线音频获取任务异常退出".to_owned()),
                        },
                    );
                    let result =
                        music_source_adaptor::fetch_audio(&task_track, None, &cache_dir, &config)
                            .await;
                    if let Some(OnlineEvent::ListPlayReady { result: slot, .. }) =
                        &mut completion.event
                    {
                        *slot = result;
                    }
                });
            }
            Err(error) => {
                self.online_music.loading_key = None;
                self.retain_online_keys();
                self.show_toast(format!("在线试听失败：{error}"), true, cx);
            }
        }
    }

    pub(super) fn toggle_online_favorite_by_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(track) = self.online_music.track_for(key).cloned() else {
            self.show_toast("在线曲目信息已失效，请重新搜索后再收藏", true, cx);
            return;
        };
        self.toggle_online_favorite(track, cx);
    }

    pub(super) fn toggle_online_favorite(&mut self, track: OnlineTrack, cx: &mut Context<Self>) {
        let removing = self.online_music.is_favorite(&track);
        let path = self.online_favorites_path();
        let cache_dir = cache_dir();
        let config = self.online_proxy_config();
        let tx = self.online_music.events_tx.clone();
        match music_source_adaptor::runtime() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let result = music_source_adaptor::toggle_favorite(
                        &path, &track, None, &cache_dir, &config,
                    )
                    .await;
                    let _ = tx.send(OnlineEvent::FavoriteToggled { removing, result });
                });
            }
            Err(error) => {
                self.show_toast(
                    format!(
                        "{}失败：{error}",
                        if removing { "取消收藏" } else { "收藏" }
                    ),
                    true,
                    cx,
                );
            }
        }
    }

    pub(super) fn online_is_favorite_key(&self, key: &str) -> bool {
        self.online_music
            .favorites
            .iter()
            .any(|favorite| track_key(&favorite.track) == key)
    }

    pub(super) fn online_begin_selection(&mut self, key: &str) -> u64 {
        self.online_music.select(key)
    }

    pub(super) fn start_queued_online_resolution(
        &mut self,
        key: &str,
        epoch: u64,
        intent: TrackStart,
    ) -> Result<(), String> {
        let track = self
            .online_music
            .track_for(key)
            .cloned()
            .ok_or_else(|| "在线曲目信息已失效，请重新搜索".to_owned())?;
        let cache_dir = cache_dir();
        let config = self.online_proxy_config();
        let tx = self.online_music.events_tx.clone();
        let runtime = music_source_adaptor::runtime()?;
        let key = key.to_owned();
        runtime.spawn(async move {
            let mut completion = EventOnDrop::new(
                tx,
                OnlineEvent::QueuedPlayReady {
                    key,
                    epoch,
                    intent,
                    result: Err("在线音频获取任务异常退出".to_owned()),
                },
            );
            let result = music_source_adaptor::fetch_audio(&track, None, &cache_dir, &config).await;
            if let Some(OnlineEvent::QueuedPlayReady { result: slot, .. }) = &mut completion.event {
                *slot = result;
            }
        });
        Ok(())
    }

    pub(super) fn online_cancel_selection(&mut self) {
        self.online_music.cancel_selection();
    }

    pub(super) fn online_handle_decode_error(&mut self, error: &str) {
        let key = self.current_key();
        if let Some(key) = key.as_deref().filter(|key| is_online_key(key)) {
            let path = self
                .online_music
                .song(key)
                .map(|song| song.path.clone())
                .unwrap_or_default();
            if !path.is_empty() {
                self.online_music.clear_song_path(key);
                if !crate::audio::is_resource_limit_decode_error(error) {
                    let _ = music_source_adaptor::invalidate_audio_cache(&cache_dir(), &path);
                }
                self.fail_current(&format!("无法读取音频（{error}）"));
                return;
            }
        }
        self.fail_current(error);
    }

    pub(super) fn poll_online_music(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        while let Ok(event) = self.online_music.events_rx.try_recv() {
            changed = true;
            match event {
                OnlineEvent::Prepared { generation, result } => {
                    if generation != self.online_music.prepare_generation {
                        continue;
                    }
                    self.online_music.preparing = false;
                    match result {
                        Ok(sources) => {
                            self.online_music.sources = sources;
                            self.online_music.sources_fetched = true;
                            self.online_music.prepared_once = true;
                        }
                        Err(error) => {
                            self.show_toast(format!("加载在线音源失败：{error}"), true, cx);
                            self.online_music.sources = music_source_adaptor::sources();
                        }
                    }
                    if self.online_music.reload_after_prepare {
                        self.online_music.reload_after_prepare = false;
                        self.prepare_online_sources(true, cx);
                    }
                }
                OnlineEvent::Searched { token, result } => {
                    if token != self.online_music.search_token {
                        continue;
                    }
                    self.online_music.searching = false;
                    match result {
                        Ok(response) => {
                            self.online_music.tracks = response.tracks;
                            self.online_music.statuses = response.sources;
                            self.retain_online_keys();
                        }
                        Err(error) => {
                            self.online_music.tracks.clear();
                            self.online_music.statuses.clear();
                            self.show_toast(format!("在线搜索失败：{error}"), true, cx);
                        }
                    }
                }
                OnlineEvent::FavoritesLoaded { result } => {
                    if let Ok(list) = result {
                        for favorite in &list {
                            self.online_music.remember_track(&favorite.track);
                        }
                        self.online_music.favorites = list;
                        self.online_music.favorites_fetched = true;
                        self.retain_online_keys();
                    }
                }
                OnlineEvent::FavoriteToggled { removing, result } => match result {
                    Ok(list) => {
                        for favorite in &list {
                            self.online_music.remember_track(&favorite.track);
                        }
                        self.online_music.favorites = list;
                        self.online_music.favorites_fetched = true;
                        self.retain_online_keys();
                        self.show_toast(
                            if removing {
                                "已取消收藏"
                            } else {
                                "已收藏，并记录请求链接"
                            },
                            false,
                            cx,
                        );
                    }
                    Err(error) => {
                        self.show_toast(
                            format!(
                                "{}失败：{error}",
                                if removing { "取消收藏" } else { "收藏" }
                            ),
                            true,
                            cx,
                        );
                    }
                },
                OnlineEvent::ListPlayReady {
                    request_id,
                    epoch,
                    key,
                    queue,
                    index,
                    mode,
                    result,
                } => {
                    if self.online_music.loading_key.as_deref() == Some(key.as_str()) {
                        self.online_music.loading_key = None;
                    }
                    if request_id != self.online_music.playback_request_seq
                        || !self.online_music.is_current_selection(epoch)
                    {
                        continue;
                    }
                    match result {
                        Ok(audio) => {
                            if let Some(track) = queue.get(index) {
                                self.online_music.remember_track(track);
                            }
                            if !self.online_music.set_song_path(&key, &audio.path) {
                                self.show_toast("在线曲目信息已失效，请重新搜索", true, cx);
                                continue;
                            }
                            if let Some(mode) = mode
                                && let Err(error) = self.library.set_mode(mode)
                            {
                                self.notice = error;
                            }
                            let keys: Vec<String> = queue
                                .iter()
                                .map(|track| {
                                    let key = track_key(track);
                                    self.online_music.remember_track(track);
                                    key
                                })
                                .collect();
                            self.queue = keys;
                            self.queue_index = index.min(self.queue.len().saturating_sub(1));
                            self.retain_online_keys();
                            self.failed_tracks.clear();
                            self.load_key_with(&key, true, TrackStart::Selected);
                        }
                        Err(error) => {
                            self.retain_online_keys();
                            self.show_toast(format!("在线试听失败：{error}"), true, cx);
                        }
                    }
                }
                OnlineEvent::QueuedPlayReady {
                    key,
                    epoch,
                    intent,
                    result,
                } => {
                    if !self.online_music.is_current_selection(epoch)
                        || self.current_key().as_deref() != Some(key.as_str())
                        || !self.online_music.pending_matches(&key)
                    {
                        continue;
                    }
                    let autoplay = self.online_music.pending_autoplay;
                    self.online_music.pending_key = None;
                    match result {
                        Ok(audio) => {
                            if !self.online_music.set_song_path(&key, &audio.path) {
                                self.fail_current("在线曲目信息已失效，请重新搜索");
                                continue;
                            }
                            self.playing = autoplay;
                            let configured_fade = self.library.prefs.crossfade_seconds;
                            let crossfade = intent.fade_in(configured_fade, 0.0);
                            self.audio.set_speed(self.library.prefs.playback_rate);
                            self.audio.set_volume(self.output_volume());
                            match self.audio.request_track(PathBuf::from(&audio.path), 0.0) {
                                Ok(()) => {
                                    self.duration = Duration::ZERO;
                                    self.position = intent.position().unwrap_or_default();
                                    self.loading = Some(TrackLoad {
                                        started: Instant::now(),
                                        crossfade,
                                        intent,
                                    });
                                }
                                Err(error) => self.stop_with_playback_error(&error),
                            }
                        }
                        Err(error) => {
                            self.audio.stop();
                            self.fail_current(&format!("无法获取在线音频（{error}）"));
                        }
                    }
                }
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn online_filter_chip(
        &mut self,
        id: impl Into<gpui::ElementId>,
        label: String,
        count: String,
        dot: Option<Rgba>,
        error: bool,
        active: bool,
        favorites: bool,
        tooltip: String,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::AnyElement {
        let ink = if active {
            theme_color(ACCENT_INK)
        } else {
            theme_color(MUTED)
        };
        controls::keyboard_control(id, self.keyboard_focus_visible)
            .tooltip(move |_, cx| cx.new(|_| Tip(tooltip.clone().into())).into())
            .h(px(30.))
            .px_2p5()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded_full()
            .cursor_pointer()
            .bg(if active {
                fade(theme_color(ACCENT), 1.)
            } else {
                fade(theme_color(CONTROL_TINT), 0.05)
            })
            .border_1()
            .border_color(if active {
                fade(theme_color(ACCENT), 1.)
            } else {
                fade(theme_color(LINE), 0.9)
            })
            .text_color(ink)
            .hover(move |style| {
                if active {
                    style.bg(theme_color(ACCENT_HOVER))
                } else {
                    style
                        .bg(fade(theme_color(CONTROL_TINT), 0.1))
                        .text_color(theme_color(TEXT))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                on_click(this, cx);
                this.after_button_click(window, cx);
            }))
            .when(favorites, |chip| {
                chip.child(icon(
                    "heart",
                    13.,
                    if active {
                        theme_color(ACCENT_INK)
                    } else {
                        theme_color(FAVORITE)
                    },
                ))
            })
            .when_some(dot, |chip, color| {
                chip.child(
                    div()
                        .flex_none()
                        .size(px(7.))
                        .rounded_full()
                        .bg(color)
                        .when(error, |dot| dot.opacity(0.45)),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(ink)
                    .opacity(0.75)
                    .child(count),
            )
            .into_any_element()
    }

    pub(super) fn online_music_page(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let panel = self.panel_alpha();
        let show_focus = self.keyboard_focus_visible;
        let visible = self.online_music.visible_tracks();
        let visible_count = visible.len();
        let visible_empty = visible.is_empty();
        let tracking = self.online_music.searching;
        let favorites_only = self.online_music.favorites_only;
        let searching = self.online_music.searching;
        let searched = self.online_music.searched;
        let sources = self.online_music.sources.clone();
        let statuses = self.online_music.statuses.clone();
        let favorites_count = self.online_music.favorites.len();
        let collection_count = self.online_music.collection_count();
        let platform = self.online_music.platform.clone();

        let mut issues: Vec<(String, String, String)> = Vec::new();
        let mut seen = HashSet::new();
        for status in &statuses {
            if !status.ok
                && let Some(error) = &status.error
            {
                issues.push((status.id.clone(), status.name.clone(), error.clone()));
                seen.insert(status.id.clone());
            }
        }
        for source in &sources {
            if let Some(error) = &source.error
                && seen.insert(source.id.clone())
            {
                issues.push((source.id.clone(), source.name.clone(), error.clone()));
            }
        }
        let healthy_sources = sources.iter().filter(|source| source.ready).count();
        let source_hint = if self.online_music.preparing {
            "正在经国内代理池加载各平台 LX 音源脚本…".to_owned()
        } else if issues.is_empty() && !sources.is_empty() && healthy_sources == sources.len() {
            format!("已加载 {healthy_sources} 个平台音源")
        } else {
            String::new()
        };

        let header = div()
            .px_6()
            .pt_2()
            .pb_4()
            .flex()
            .items_start()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(fade(theme_color(ACCENT), 0.25))
                                    .bg(fade(theme_color(ACCENT), 0.12))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme_color(ACCENT))
                                    .child(icon("headphones", 11., theme_color(ACCENT)))
                                    .child("在线音源"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme_color(FAINT))
                                    .child("聚合平台音乐"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(PAGE_TITLE))
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child("聚合平台音乐"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme_color(MUTED))
                            .child("在顶部搜索框输入歌名 / 歌手 / 专辑并回车，同时检索网易云音乐、QQ 音乐、酷我音乐与酷狗音乐；音源脚本通过国内代理池加载并隔离运行。"),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(controls::ui_button(
                        "online-play-all",
                        format!("顺序播放 ({visible_count})"),
                        Some("play-fill"),
                        controls::ButtonTone::Primary,
                        visible_count > 0,
                        false,
                        show_focus,
                        cx,
                        |this, _, cx| this.play_online_all(cx),
                    ))
                    .child(controls::ui_button(
                        "online-shuffle",
                        "随机播放",
                        Some("shuffle"),
                        controls::ButtonTone::Secondary,
                        visible_count > 0,
                        false,
                        show_focus,
                        cx,
                        |this, _, cx| this.shuffle_online(cx),
                    )),
            );

        let mut chips = vec![self.online_filter_chip(
            "online-platform-all",
            "全部平台".into(),
            if tracking {
                "…".into()
            } else {
                collection_count.to_string()
            },
            None,
            false,
            platform == PLATFORM_ALL,
            false,
            "全部平台".into(),
            cx,
            |this, cx| {
                this.online_music.platform = PLATFORM_ALL.into();
                cx.notify();
            },
        )];
        for source in &sources {
            let id = source.id.clone();
            let name = source.name.clone();
            let error = source.error.clone();
            let has_error = error.is_some();
            let count = if tracking {
                "…".into()
            } else {
                self.online_music.platform_count(&source.id).to_string()
            };
            let tooltip = match &error {
                Some(error) => format!("{} · {}", source.name, error),
                None => source.name.clone(),
            };
            chips.push(self.online_filter_chip(
                SharedString::from(format!("online-platform-{}", source.id)),
                name,
                count,
                Some(platform_color(&source.id)),
                has_error,
                platform == id,
                false,
                tooltip,
                cx,
                move |this, cx| {
                    this.online_music.platform = id.clone();
                    cx.notify();
                },
            ));
        }
        chips.push(self.online_filter_chip(
            "online-favorites-chip",
            "我的收藏".into(),
            favorites_count.to_string(),
            None,
            false,
            favorites_only,
            true,
            "查看已收藏的在线音乐（已记录请求链接）".into(),
            cx,
            |this, cx| {
                this.online_music.favorites_only = !this.online_music.favorites_only;
                cx.notify();
            },
        ));

        let mut filter_area = div().px_6().pb_3().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .children(chips)
                .when(!source_hint.is_empty(), |row| {
                    row.child(
                        div()
                            .ml_1()
                            .text_size(px(11.))
                            .text_color(theme_color(FAINT))
                            .child(source_hint),
                    )
                }),
        );
        if !issues.is_empty() {
            let preparing = self.online_music.preparing;
            filter_area = filter_area.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(fade(theme_color(DANGER), 0.22))
                    .bg(fade(theme_color(DANGER), 0.08))
                    .child(icon("alert", 13., theme_color(DANGER)))
                    .children(issues.iter().map(|(_, name, error)| {
                        div()
                            .max_w(px(340.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme_color(DANGER))
                            .child(format!("{name}：{error}"))
                    }))
                    .child(controls::ui_button(
                        "online-retry-sources",
                        if preparing {
                            "重试中…"
                        } else {
                            "重新加载音源"
                        },
                        Some("refresh"),
                        controls::ButtonTone::Secondary,
                        !preparing,
                        true,
                        show_focus,
                        cx,
                        |this, _, cx| this.reload_online_sources(cx),
                    )),
            );
        }
        if !statuses.is_empty() && !favorites_only {
            filter_area =
                filter_area.child(div().flex().items_center().gap_3().flex_wrap().children(
                    statuses.iter().map(|status| {
                        if status.ok {
                            div()
                                .text_size(px(11.))
                                .text_color(theme_color(FAINT))
                                .child(format!(
                                    "{} {} 首 · {}",
                                    status.name,
                                    status.count,
                                    elapsed_label(status.elapsed_ms)
                                ))
                                .into_any_element()
                        } else {
                            div()
                                .text_size(px(11.))
                                .text_color(theme_color(WARNING))
                                .child(format!(
                                    "{} 失败：{}",
                                    status.name,
                                    status.error.clone().unwrap_or_default()
                                ))
                                .into_any_element()
                        }
                    }),
                ));
        }

        let current_platform_name = platform_name(&sources, &platform);
        let (result_summary, result_hint) = if favorites_only {
            let summary = if platform != PLATFORM_ALL {
                format!("我的收藏 · {current_platform_name} · {visible_count} 首")
            } else {
                format!("我的收藏 · {visible_count} 首")
            };
            (
                summary,
                "收藏的请求链接已记录到 online-favorites.json".to_owned(),
            )
        } else if searching {
            ("正在搜索各平台…".to_owned(), String::new())
        } else if !searched {
            ("输入关键词开始搜索".to_owned(), String::new())
        } else {
            let summary = if platform != PLATFORM_ALL {
                format!("{current_platform_name} · {visible_count} 首")
            } else {
                format!("共 {visible_count} 首结果")
            };
            let ok_count = statuses.iter().filter(|status| status.ok).count();
            (summary, format!("{ok_count} 个平台返回结果"))
        };

        let results_header = div()
            .px_6()
            .pb_3()
            .flex()
            .items_center()
            .gap_3()
            .child(self.library_source_tabs(cx))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(result_summary),
            )
            .when(!result_hint.is_empty(), |row| {
                row.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme_color(FAINT))
                        .child(result_hint),
                )
            });

        let table = if visible_empty {
            None
        } else {
            Some(self.online_table(visible, cx))
        };

        let body = if searching && !favorites_only && self.online_music.tracks.is_empty() {
            online_empty_state(
                "search",
                "正在搜索各平台…",
                "同时向已加载的平台音源发起检索，稍候即可看到聚合结果。",
            )
            .into_any_element()
        } else if visible_empty {
            if favorites_only {
                let reason = if platform != PLATFORM_ALL {
                    format!(
                        "「{}」还没有收藏的在线音乐，可切换其它平台或返回搜索结果。",
                        platform_name(&sources, &platform)
                    )
                } else {
                    "在在线搜索结果中点击心形按钮即可收藏，收藏时会同步记录解析出的音频请求链接。"
                        .to_owned()
                };
                online_empty_state("heart", "还没有收藏的在线音乐", reason)
                    .child(controls::ui_button(
                        "online-back-to-results",
                        "返回搜索结果",
                        None,
                        controls::ButtonTone::Secondary,
                        true,
                        true,
                        show_focus,
                        cx,
                        |this, _, cx| {
                            this.online_music.favorites_only = false;
                            cx.notify();
                        },
                    ))
                    .into_any_element()
            } else if searched {
                let reason = if !issues.is_empty() && self.online_music.tracks.is_empty() {
                    format!(
                        "各平台返回：{}",
                        issues
                            .iter()
                            .map(|(_, name, error)| format!("{name}：{error}"))
                            .collect::<Vec<_>>()
                            .join("；")
                    )
                } else if platform != PLATFORM_ALL {
                    format!(
                        "「{}」没有匹配结果，可切换「全部平台」查看其它平台。",
                        platform_name(&sources, &platform)
                    )
                } else {
                    "请尝试更换关键词，或检查网络连接后重试。".to_owned()
                };
                online_empty_state("search", "没有找到匹配的在线音乐", reason).into_any_element()
            } else {
                let search = self.search.clone();
                online_empty_state(
                    "headphones",
                    "搜索多个平台的在线音乐",
                    "输入歌名、歌手或专辑关键词，同时检索多个音乐平台；点击「试听」后由 LX 音源脚本解析播放地址并缓存到本地播放。",
                )
                .child(controls::ui_button(
                    "online-focus-search",
                    "去顶部搜索",
                    Some("search"),
                    controls::ButtonTone::Secondary,
                    true,
                    true,
                    show_focus,
                    cx,
                    move |this, window, cx| {
                        window.focus(&search.focus_handle(cx), cx);
                        this.search
                            .update(cx, |field, cx| field.select_entire_text(cx));
                    },
                ))
                .into_any_element()
            }
        } else {
            table.unwrap_or_else(|| div().into_any_element())
        };

        div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .bg(fade(theme_color(BG), panel))
            .child(header)
            .child(filter_area)
            .child(results_header)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .mx_6()
                    .mb(px(14.))
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .into_any_element()
    }

    fn online_table(
        &mut self,
        tracks: Vec<OnlineTrack>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let count = tracks.len();
        let list = uniform_list(
            "online-tracks",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let mut rows = Vec::new();
                for index in range {
                    let Some(track) = tracks.get(index).cloned() else {
                        continue;
                    };
                    rows.push(this.online_track_row(index, track, cx));
                }
                rows
            }),
        )
        .track_scroll(&self.online_scroll)
        .flex_1()
        .min_h(px(0.))
        .w_full();

        let panel = self.panel_alpha();
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .rounded_lg()
            .overflow_hidden()
            .bg(fade(theme_color(PANEL), panel))
            .border_1()
            .border_color(fade(theme_color(LINE), 0.75))
            .child(
                div()
                    .h(px(34.))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .border_b_1()
                    .border_color(fade(theme_color(LINE), 0.6))
                    .text_size(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme_color(FAINT))
                    .child(div().w(px(28.)).text_right().child("#"))
                    .child(div().flex_1().child("标题"))
                    .child(div().w(px(104.)).child("歌手"))
                    .child(div().w(px(112.)).child("专辑"))
                    .child(div().w(px(52.)).text_right().child("时长"))
                    .child(div().w(px(86.)).text_center().child("平台"))
                    .child(div().w(px(136.)).text_right().child("操作")),
            )
            .child(list)
            .into_any_element()
    }

    fn online_track_row(
        &mut self,
        index: usize,
        track: OnlineTrack,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = track_key(&track);
        let current = self.current_key().as_deref() == Some(key.as_str());
        let loading = self.online_music.loading_key.as_deref() == Some(key.as_str())
            || self.online_music.pending_matches(&key);
        let playing_track = current && self.playing;
        let favorite = self.online_music.is_favorite(&track);
        let favorite_tip = match self.online_music.favorite_for(&track) {
            Some(favorite) if !favorite.request_url.is_empty() => {
                format!("已收藏 · 请求链接：{}", favorite.request_url)
            }
            Some(_) => "已收藏 · 请求链接待解析".into(),
            None => "收藏并记录请求链接".into(),
        };
        let color = platform_color(&track.platform);
        let row_track = track.clone();
        let fav_track = track.clone();
        let play_track = track.clone();
        let (play_icon, play_label) = if loading {
            ("refresh", "获取中")
        } else if playing_track {
            ("pause-fill", "暂停")
        } else {
            ("play-fill", "试听")
        };
        let (play_bg, play_border, play_fg) = if playing_track {
            (
                fade(theme_color(ACCENT), 1.),
                fade(theme_color(ACCENT), 0.0),
                theme_color(ACCENT_INK),
            )
        } else {
            (
                fade(theme_color(ACCENT), 0.08),
                fade(theme_color(ACCENT), 0.24),
                theme_color(ACCENT),
            )
        };
        let album = if track.album.trim().is_empty() {
            "—".to_owned()
        } else {
            track.album.clone()
        };

        div()
            .id(SharedString::from(format!("online-row-{index}")))
            .h(px(54.))
            .w_full()
            .px_4()
            .flex()
            .items_center()
            .gap_2p5()
            .border_b_1()
            .border_color(fade(theme_color(LINE), 0.35))
            .bg(if current {
                fade(theme_color(ACCENT), 0.08)
            } else {
                fade(theme_color(BG), 0.0)
            })
            .cursor_pointer()
            .hover(|style| style.bg(fade(theme_color(ACCENT), 0.045)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.play_online_track(row_track.clone(), cx);
            }))
            .child(
                div()
                    .w(px(28.))
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(if current {
                        theme_color(ACCENT)
                    } else {
                        theme_color(FAINT)
                    })
                    .text_right()
                    .child(format!("{:02}", index + 1)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .rounded_md()
                            .border_1()
                            .border_color(fade(color, 0.28))
                            .bg(fade(color, 0.14))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("music", 16., color)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if current {
                                        theme_color(ACCENT)
                                    } else {
                                        theme_color(TEXT)
                                    })
                                    .truncate()
                                    .child(track.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme_color(MUTED))
                                    .truncate()
                                    .child(track.artist.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(104.))
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme_color(MUTED))
                    .truncate()
                    .child(track.artist.clone()),
            )
            .child(
                div()
                    .w(px(112.))
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme_color(FAINT))
                    .truncate()
                    .child(album),
            )
            .child(
                div()
                    .w(px(52.))
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme_color(MUTED))
                    .text_right()
                    .child(duration_label(track.duration_ms)),
            )
            .child(
                div().w(px(86.)).flex_none().flex().justify_center().child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .border_1()
                        .border_color(fade(color, 0.28))
                        .bg(fade(color, 0.14))
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .whitespace_nowrap()
                        .child(track.platform_name.clone()),
                ),
            )
            .child(
                div()
                    .w(px(136.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1p5()
                    .child(
                        div()
                            .id(SharedString::from(format!("online-fav-{index}")))
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .border_1()
                            .border_color(if favorite {
                                fade(theme_color(FAVORITE), 0.4)
                            } else {
                                fade(theme_color(CONTROL_TINT), 0.14)
                            })
                            .bg(if favorite {
                                fade(theme_color(FAVORITE), 0.14)
                            } else {
                                fade(theme_color(CONTROL_TINT), 0.04)
                            })
                            .hover(|style| style.bg(fade(theme_color(FAVORITE), 0.12)))
                            .tooltip(move |_, cx| {
                                cx.new(|_| Tip(favorite_tip.clone().into())).into()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_online_favorite(fav_track.clone(), cx);
                            }))
                            .child(icon(
                                if favorite { "heart-fill" } else { "heart" },
                                14.,
                                if favorite {
                                    theme_color(FAVORITE)
                                } else {
                                    theme_color(FAINT)
                                },
                            )),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("online-play-{index}")))
                            .h(px(28.))
                            .min_w(px(74.))
                            .px_2()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1()
                            .rounded_md()
                            .border_1()
                            .border_color(play_border)
                            .bg(play_bg)
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(play_fg)
                            .whitespace_nowrap()
                            .when(loading, |button| button.opacity(0.7))
                            .when(!loading, |button| {
                                button.cursor_pointer().hover(|style| {
                                    if playing_track {
                                        style.bg(theme_color(ACCENT_HOVER))
                                    } else {
                                        style.bg(fade(theme_color(ACCENT), 0.18))
                                    }
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.play_online_track(play_track.clone(), cx);
                            }))
                            .child(icon(play_icon, 12., play_fg))
                            .child(play_label),
                    ),
            )
    }

    // ---------- 设置：在线音源 ----------

    pub(super) fn sync_online_proxy_form(&mut self, cx: &mut Context<Self>) {
        let default_proxy = if self
            .library
            .prefs
            .music_source_default_proxy
            .trim()
            .is_empty()
        {
            DEFAULT_MUSIC_SOURCE_PROXY.to_owned()
        } else {
            self.library.prefs.music_source_default_proxy.clone()
        };
        let proxies = if self.library.prefs.music_source_proxies.is_empty() {
            DEFAULT_MUSIC_SOURCE_PROXIES.join("\n")
        } else {
            self.library.prefs.music_source_proxies.join("\n")
        };
        self.online_proxy_field
            .update(cx, |field, cx| field.set_text(default_proxy, cx));
        self.online_proxies_field
            .update(cx, |field, cx| field.set_text(proxies, cx));
    }

    pub(super) fn reset_online_proxy_defaults(&mut self, cx: &mut Context<Self>) {
        self.online_proxy_field.update(cx, |field, cx| {
            field.set_text(DEFAULT_MUSIC_SOURCE_PROXY, cx)
        });
        self.online_proxies_field.update(cx, |field, cx| {
            field.set_text(DEFAULT_MUSIC_SOURCE_PROXIES.join("\n"), cx)
        });
        self.settings_feedback = Some("已填入默认代理配置，点击「保存代理配置」生效".into());
        cx.notify();
    }

    pub(super) fn save_online_proxy_settings(&mut self, cx: &mut Context<Self>) {
        let default_proxy = self.online_proxy_field.read(cx).text().trim().to_owned();
        if let Err(error) = validate_proxy(&default_proxy, "默认代理") {
            self.settings_feedback = Some(error);
            cx.notify();
            return;
        }
        let proxies: Vec<String> = self
            .online_proxies_field
            .read(cx)
            .text()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        if proxies.is_empty() {
            self.settings_feedback = Some("代理池至少保留一个地址".into());
            cx.notify();
            return;
        }
        if proxies.len() > MAX_PROXY_POOL {
            self.settings_feedback = Some("代理池最多 16 条，请删减后重试".into());
            cx.notify();
            return;
        }
        for (index, proxy) in proxies.iter().enumerate() {
            if let Err(error) = validate_proxy(proxy, &format!("代理池第 {} 行", index + 1)) {
                self.settings_feedback = Some(error);
                cx.notify();
                return;
            }
        }
        match self
            .library
            .set_music_source_proxies(&default_proxy, &proxies)
        {
            Ok(()) => {
                self.sync_online_proxy_form(cx);
                self.settings_feedback = Some("在线音源代理配置已保存".into());
                if self.online_music.preparing {
                    self.online_music.reload_after_prepare = true;
                } else if self.online_music.prepared_once {
                    self.prepare_online_sources(true, cx);
                }
            }
            Err(error) => self.settings_feedback = Some(error),
        }
        cx.notify();
    }

    pub(super) fn online_settings(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let show_focus = self.keyboard_focus_visible;
        let default_proxy = self.online_proxy_field.clone();
        let proxies = self.online_proxies_field.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .py_2()
            .child(
                tool_panel()
                    .child(tool_header(
                        "在线音源",
                        "在线音乐通过 LX 音源脚本取链；脚本经国内代理拉取，默认代理不可访问时在代理池随机轮换重试 2 次。",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("默认代理"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme_color(MUTED))
                                    .child("优先尝试，代理前缀会拼接在 GitHub Raw 脚本地址前；为空或非法时回退默认值。"),
                            )
                            .child(controls::input_box(default_proxy)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("代理池"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme_color(FAINT))
                                            .child("每行一个 · 最多 16 条"),
                                    ),
                            )
                            .child(proxies),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(controls::ui_button(
                                "online-proxy-save",
                                "保存代理配置",
                                None,
                                controls::ButtonTone::Primary,
                                true,
                                true,
                                show_focus,
                                cx,
                                |this, _, cx| this.save_online_proxy_settings(cx),
                            ))
                            .child(controls::ui_button(
                                "online-proxy-reset",
                                "恢复默认",
                                None,
                                controls::ButtonTone::Secondary,
                                true,
                                true,
                                show_focus,
                                cx,
                                |this, _, cx| this.reset_online_proxy_defaults(cx),
                            )),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(platform: &str, id: &str, name: &str) -> OnlineTrack {
        OnlineTrack {
            platform: platform.into(),
            platform_name: platform.into(),
            id: id.into(),
            name: name.into(),
            artist: "歌手".into(),
            album: "专辑".into(),
            duration_ms: 60_000,
            ..OnlineTrack::default()
        }
    }

    #[test]
    fn filters_by_platform_and_favorites() {
        let mut music = OnlineMusic::new();
        let first = track("netease", "1", "一");
        let second = track("qq", "2", "二");
        music.tracks = vec![first.clone(), second.clone()];
        assert_eq!(music.visible_tracks().len(), 2);
        music.platform = "qq".into();
        assert_eq!(music.visible_tracks()[0].id, "2");
        assert_eq!(music.platform_count("netease"), 1);
        music.favorites = vec![OnlineFavorite {
            track: first.clone(),
            request_url: "https://cdn.example/1.mp3".into(),
            quality: "320k".into(),
            created_at_ms: 1,
        }];
        music.favorites_only = true;
        music.platform = PLATFORM_ALL.into();
        assert_eq!(music.visible_tracks().len(), 1);
        assert_eq!(music.collection_count(), 1);
        assert!(music.is_favorite(&first));
        assert!(!music.is_favorite(&second));
    }

    #[test]
    fn virtual_song_keeps_cached_path_across_track_refresh() {
        let mut music = OnlineMusic::new();
        let track = track("netease", "42", "晴天");
        music.remember_track(&track);
        let key = track_key(&track);
        assert!(music.set_song_path(&key, "/tmp/cache/online-music/abc.mp3"));
        music.remember_track(&track);
        let song = music.song(&key).unwrap();
        assert_eq!(song.path, "/tmp/cache/online-music/abc.mp3");
        assert_eq!(song.file_name, "abc.mp3");
        assert_eq!(song.title, "晴天");
        assert_eq!(song.category, "netease");
        music.clear_song_path(&key);
        assert!(music.song(&key).unwrap().path.is_empty());
    }

    #[test]
    fn proxy_validation_rejects_invalid_addresses() {
        assert!(validate_proxy("https://gh.llkk.cc", "默认代理").is_ok());
        assert!(validate_proxy(" http://127.0.0.1:8080/ ", "代理池第 1 行").is_ok());
        assert!(validate_proxy("", "默认代理").is_err());
        assert!(validate_proxy("ftp://gh.llkk.cc/", "默认代理").is_err());
        assert!(validate_proxy("https://gh.llkk.cc/?x=1", "默认代理").is_err());
        assert!(validate_proxy("https://gh.llkk.cc/#frag", "默认代理").is_err());
        assert!(validate_proxy("https://", "默认代理").is_err());
        assert!(validate_proxy(&format!("https://{}/", "a".repeat(260)), "默认代理").is_err());
    }

    #[test]
    fn selection_epoch_and_pending_intent_follow_latest_key() {
        let mut music = OnlineMusic::new();
        let first = music.select("online:netease:1");
        music.pending_key = Some("online:netease:1".into());
        music.pending_autoplay = true;
        assert!(music.is_current_selection(first));
        assert!(music.pending_is_current(Some("online:netease:1")));
        assert!(!music.pending_is_current(Some("online:netease:2")));
        assert!(!music.toggle_pending_autoplay());
        assert!(!music.pending_autoplay);

        let same = music.select("online:netease:1");
        assert_ne!(same, first);
        assert_eq!(music.pending_key.as_deref(), Some("online:netease:1"));
        assert!(!music.is_current_selection(first));
        assert!(music.is_current_selection(same));

        let switched = music.select("online:netease:2");
        assert!(music.pending_key.is_none());
        assert!(!music.pending_autoplay);
        assert!(music.is_current_selection(switched));

        music.pending_key = Some("online:netease:2".into());
        music.pending_autoplay = true;
        let cancelled = music.cancel_selection();
        assert!(music.pending_key.is_none());
        assert!(!music.pending_autoplay);
        assert!(music.is_current_selection(cancelled));
        assert!(!music.is_current_selection(switched));
    }

    #[test]
    fn fetch_completion_guard_emits_failure_on_panic() {
        let (tx, rx) = mpsc::channel();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = EventOnDrop::new(
                tx,
                OnlineEvent::QueuedPlayReady {
                    key: "online:netease:1".into(),
                    epoch: 7,
                    intent: TrackStart::Selected,
                    result: Err("在线音频获取任务异常退出".to_owned()),
                },
            );
            panic!("simulated fetch panic");
        }));
        assert!(result.is_err());
        match rx.recv_timeout(Duration::from_secs(1)).unwrap() {
            OnlineEvent::QueuedPlayReady {
                key,
                epoch,
                result: Err(error),
                ..
            } => {
                assert_eq!(key, "online:netease:1");
                assert_eq!(epoch, 7);
                assert!(error.contains("异常退出"));
            }
            _ => panic!("expected fallback queued failure event"),
        }
    }

    #[test]
    fn retain_keys_evicts_virtual_tracks_outside_queue_and_favorites() {
        let mut music = OnlineMusic::new();
        let first = track("netease", "1", "一");
        let second = track("qq", "2", "二");
        music.remember_track(&first);
        music.remember_track(&second);
        music.favorites = vec![OnlineFavorite {
            track: second.clone(),
            request_url: "https://cdn.example/2.m4a".into(),
            quality: "128k".into(),
            created_at_ms: 1,
        }];
        let first_key = track_key(&first);
        let second_key = track_key(&second);
        music.retain_keys(std::slice::from_ref(&first_key), None);
        assert!(music.song(&first_key).is_some());
        assert!(music.song(&second_key).is_some());
        music.retain_keys(&[], None);
        assert!(music.song(&first_key).is_none());
        assert!(music.song(&second_key).is_some());
        assert!(music.track_for(&second_key).is_some());
    }

    #[test]
    fn retain_keys_preserves_in_flight_and_active_tracks() {
        let mut music = OnlineMusic::new();
        let loading = track("netease", "1", "下载中");
        let pending = track("qq", "2", "待解析");
        let current = track("kuwo", "3", "当前");
        let stale = track("kugou", "4", "过期");
        for item in [&loading, &pending, &current, &stale] {
            music.remember_track(item);
        }
        let loading_key = track_key(&loading);
        let pending_key = track_key(&pending);
        let current_key = track_key(&current);
        let stale_key = track_key(&stale);
        music.loading_key = Some(loading_key.clone());
        music.pending_key = Some(pending_key.clone());
        music.retain_keys(&[], Some(&current_key));
        assert!(music.song(&loading_key).is_some());
        assert!(music.song(&pending_key).is_some());
        assert!(music.song(&current_key).is_some());
        assert!(music.song(&stale_key).is_none());
        assert!(music.set_song_path(&loading_key, "/tmp/cache/online-music/a.mp3"));
        music.loading_key = None;
        music.pending_key = None;
        music.retain_keys(&[], None);
        assert!(music.song(&loading_key).is_none());
        music.remember_track(&loading);
        assert!(music.set_song_path(&loading_key, "/tmp/cache/online-music/a.mp3"));
    }

    #[test]
    fn resource_limit_errors_do_not_invalidate_cached_audio() {
        assert!(crate::audio::is_resource_limit_decode_error(
            "时长超过 30 分钟，整曲解码内存占用过高"
        ));
        assert!(crate::audio::is_resource_limit_decode_error(
            "整曲解码超出 256 MiB 内存上限"
        ));
        assert!(crate::audio::is_resource_limit_decode_error(
            "内存不足，无法解码音频"
        ));
        assert!(!crate::audio::is_resource_limit_decode_error(
            "无法解码音频：bad header"
        ));
        assert!(!crate::audio::is_resource_limit_decode_error(
            "音频文件为空或无法解码"
        ));
    }
}
