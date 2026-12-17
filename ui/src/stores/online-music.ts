import { computed, ref } from 'vue';
import { guardLibraryPlayback } from '@/composables/useScheduler';
import { COMMANDS, PLAY_MODES } from '@/lib/constants';
import { normalizeError } from '@/lib/format';
import { invoke } from '@/lib/tauri';
import { toast } from '@/lib/toast';
import type {
  OnlineAudio,
  OnlineFavorite,
  OnlineSearchResponse,
  OnlineSourceInfo,
  OnlineSourceStatus,
  OnlineTrack,
  Song,
} from '@/lib/types';
import {
  beginPlaybackSelection,
  playbackSelectionEpoch,
  playSong,
  playSongWithMode,
  setOnlineFavoriteHandler,
  setOnlineTrackLoader,
  togglePlay,
} from './player';
import { state } from './state';

export type LibraryMode = 'local' | 'online';

export const libraryMode = ref<LibraryMode>('local');
export const onlineSources = ref<OnlineSourceInfo[]>([]);
export const onlinePlatform = ref<string>('all');
export const onlineFavoritesOnly = ref(false);
export const onlineQuery = ref('');
export const onlineTracks = ref<OnlineTrack[]>([]);
export const onlineStatuses = ref<OnlineSourceStatus[]>([]);
export const onlineFavorites = ref<OnlineFavorite[]>([]);
export const onlineSearching = ref(false);
export const onlineSearched = ref(false);
export const onlinePreparing = ref(false);
export const onlineLoadingKey = ref<string | null>(null);

let sourcesFetched = false;
let favoritesFetched = false;
let preparedOnce = false;
let searchToken = 0;
let playbackRequestSeq = 0;
const trackByKey = new Map<string, OnlineTrack>();

function rememberTracks(tracks: OnlineTrack[]): void {
  for (const track of tracks) trackByKey.set(trackKey(track), track);
}

export function setLibraryMode(mode: LibraryMode): void {
  libraryMode.value = mode;
}

export function trackKey(track: OnlineTrack): string {
  return `online:${track.platform}:${track.id}`;
}

export function setOnlineQuery(value: string): void {
  onlineQuery.value = value;
  if (!value.trim()) resetResults();
}

export function clearOnlineSearch(): void {
  onlineQuery.value = '';
  resetResults();
}

function resetResults(): void {
  searchToken += 1;
  onlineTracks.value = [];
  onlineStatuses.value = [];
  onlineSearched.value = false;
  onlineSearching.value = false;
}

export function setOnlinePlatform(id: string): void {
  onlinePlatform.value = id;
}

export function setOnlineFavoritesOnly(value: boolean): void {
  onlineFavoritesOnly.value = value;
}

export function toggleOnlineFavoritesOnly(): void {
  onlineFavoritesOnly.value = !onlineFavoritesOnly.value;
}

export async function refreshOnlineSources(): Promise<void> {
  try {
    onlineSources.value = await invoke<OnlineSourceInfo[]>(COMMANDS.onlineMusicSources);
    sourcesFetched = true;
  } catch (error) {
    console.warn('[online-music] 读取音源清单失败', error);
  }
}

export async function loadOnlineFavorites(force = false): Promise<void> {
  if (favoritesFetched && !force) return;
  try {
    onlineFavorites.value = await invoke<OnlineFavorite[]>(COMMANDS.listOnlineFavorites);
    rememberTracks(onlineFavorites.value.map((favorite) => favorite.track));
    favoritesFetched = true;
  } catch (error) {
    console.warn('[online-music] 读取在线收藏失败', error);
  }
}

/** 触发各平台 LX 脚本加载；已成功加载的平台复用现有运行时。 */
export async function prepareOnlineSources(force = false): Promise<void> {
  if (onlinePreparing.value) return;
  const allReady =
    preparedOnce &&
    onlineSources.value.length > 0 &&
    onlineSources.value.every((source) => source.ready);
  if (allReady && !force) return;
  onlinePreparing.value = true;
  try {
    onlineSources.value = await invoke<OnlineSourceInfo[]>(COMMANDS.prepareOnlineMusicSources, {
      force,
    });
    preparedOnce = true;
  } catch (error) {
    toast(`加载在线音源失败：${normalizeError(error)}`, 'error');
    await refreshOnlineSources();
  } finally {
    onlinePreparing.value = false;
  }
}

export async function ensureOnlineSources(): Promise<void> {
  if (!sourcesFetched) await refreshOnlineSources();
  await loadOnlineFavorites();
  void prepareOnlineSources(false);
}

export async function submitOnlineSearch(): Promise<void> {
  const keyword = onlineQuery.value.trim();
  if (!keyword) {
    toast('请输入要搜索的歌名、歌手或专辑', 'info');
    return;
  }
  onlineFavoritesOnly.value = false;
  const token = (searchToken += 1);
  onlineSearching.value = true;
  onlineSearched.value = true;
  try {
    const response = await invoke<OnlineSearchResponse>(COMMANDS.searchOnlineMusic, { keyword });
    if (token !== searchToken) return;
    onlineTracks.value = response.tracks ?? [];
    rememberTracks(onlineTracks.value);
    onlineStatuses.value = response.sources ?? [];
  } catch (error) {
    if (token !== searchToken) return;
    onlineTracks.value = [];
    onlineStatuses.value = [];
    toast(`在线搜索失败：${normalizeError(error)}`, 'error');
  } finally {
    if (token === searchToken) onlineSearching.value = false;
  }
}

export const onlineFavoriteTracks = computed<OnlineTrack[]>(() =>
  onlineFavorites.value.map((favorite) => favorite.track),
);

export function onlineFavoriteFor(track: OnlineTrack): OnlineFavorite | undefined {
  return onlineFavorites.value.find(
    (favorite) =>
      favorite.track.platform === track.platform && favorite.track.id === track.id,
  );
}

export function isOnlineFavorite(track: OnlineTrack): boolean {
  return Boolean(onlineFavoriteFor(track));
}

export const onlineVisibleTracks = computed<OnlineTrack[]>(() => {
  const source = onlineFavoritesOnly.value ? onlineFavoriteTracks.value : onlineTracks.value;
  if (onlinePlatform.value === 'all') return source;
  return source.filter((track) => track.platform === onlinePlatform.value);
});

export const onlinePlatformCounts = computed<Record<string, number>>(() => {
  const source = onlineFavoritesOnly.value ? onlineFavoriteTracks.value : onlineTracks.value;
  const counts: Record<string, number> = {};
  for (const track of source) {
    counts[track.platform] = (counts[track.platform] ?? 0) + 1;
  }
  return counts;
});

export const onlineFavoriteKeySet = computed<Set<string>>(
  () => new Set(onlineFavorites.value.map((favorite) => trackKey(favorite.track))),
);

/** 当前生效集合（搜索结果或我的收藏）的总曲目数，供「全部平台」标签一致展示。 */
export const onlineCollectionCount = computed(() =>
  onlineFavoritesOnly.value ? onlineFavorites.value.length : onlineTracks.value.length,
);

export async function toggleOnlineFavorite(track: OnlineTrack): Promise<void> {
  const removing = isOnlineFavorite(track);
  try {
    onlineFavorites.value = await invoke<OnlineFavorite[]>(COMMANDS.toggleOnlineFavorite, {
      track,
    });
    favoritesFetched = true;
    toast(removing ? '已取消收藏' : '已收藏，并记录请求链接', 'success');
  } catch (error) {
    toast(`${removing ? '取消收藏' : '收藏'}失败：${normalizeError(error)}`, 'error');
  }
}

function fileNameFromPath(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts.pop() || path;
}

function virtualOnlineSong(track: OnlineTrack): Song {
  return {
    key: trackKey(track),
    title: track.name,
    fileName: '',
    category: track.platformName,
    path: '',
    artist: track.artist,
    album: track.album,
    durationMs: track.durationMs,
    online: true,
  };
}

async function cacheOnlineTrack(track: OnlineTrack): Promise<OnlineAudio> {
  rememberTracks([track]);
  return invoke<OnlineAudio>(COMMANDS.fetchOnlineMusic, { track });
}

function applyCachedAudio(song: Song, audio: OnlineAudio): Song {
  song.path = audio.path;
  song.fileName = fileNameFromPath(audio.path);
  return song;
}

/** 播放器队列里的后续在线曲目按需解析：只下载当前切到的那一首。 */
async function resolveOnlineSong(song: Song): Promise<Song> {
  const track = trackByKey.get(song.key);
  if (!track) throw new Error('在线曲目信息已失效，请重新搜索');
  onlineLoadingKey.value = song.key;
  try {
    const audio = await cacheOnlineTrack(track);
    return applyCachedAudio(song, audio);
  } finally {
    if (onlineLoadingKey.value === song.key) onlineLoadingKey.value = null;
  }
}

setOnlineTrackLoader(resolveOnlineSong);
setOnlineFavoriteHandler(async (song) => {
  const track = trackByKey.get(song.key);
  if (!track) {
    toast('在线曲目信息已失效，请重新搜索后再收藏', 'error');
    return;
  }
  await toggleOnlineFavorite(track);
});

async function playOnlineFromList(
  list: OnlineTrack[],
  startIndex: number,
  options: { mode?: 'sequence' | 'shuffle'; toggleCurrent?: boolean } = {},
): Promise<void> {
  if (guardLibraryPlayback()) return;
  if (list.length === 0) return;
  const index = Math.max(0, Math.min(startIndex, list.length - 1));
  const track = list[index]!;
  const key = trackKey(track);
  if (options.toggleCurrent && state.currentSong?.key === key && state.currentSong.online) {
    togglePlay();
    return;
  }
  if (onlineLoadingKey.value === key) return;
  const requestId = (playbackRequestSeq += 1);
  const epoch = beginPlaybackSelection();
  rememberTracks(list);
  onlineLoadingKey.value = key;
  try {
    const audio = await cacheOnlineTrack(track);
    // 下载期间若用户切到其它曲目（本地 / 在线 / 节目单）或发起了新的在线请求，丢弃过期结果。
    if (requestId !== playbackRequestSeq || epoch !== playbackSelectionEpoch()) return;
    const currentSong = applyCachedAudio(virtualOnlineSong(track), audio);
    const queue = list.map((item, itemIndex) =>
      itemIndex === index ? currentSong : virtualOnlineSong(item),
    );
    if (options.mode === 'shuffle') {
      playSongWithMode(currentSong, queue, PLAY_MODES.shuffle);
    } else if (options.mode === 'sequence') {
      playSongWithMode(currentSong, queue, PLAY_MODES.sequence);
    } else {
      playSong(currentSong, queue, true);
    }
  } catch (error) {
    if (requestId !== playbackRequestSeq || epoch !== playbackSelectionEpoch()) return;
    toast(`在线试听失败：${normalizeError(error)}`, 'error');
  } finally {
    if (onlineLoadingKey.value === key) onlineLoadingKey.value = null;
  }
}

/** 点击行内「试听」：在当前可见的在线列表内播放，同一首再次点击切换暂停。 */
export async function playOnlineTrack(track: OnlineTrack): Promise<void> {
  const list = onlineVisibleTracks.value;
  const index = list.findIndex(
    (item) => item.platform === track.platform && item.id === track.id,
  );
  if (index >= 0) {
    await playOnlineFromList(list, index, { toggleCurrent: true });
  } else {
    await playOnlineFromList([track], 0, { toggleCurrent: true });
  }
}

/** 顺序播放当前可见的在线列表。 */
export function playOnlineAll(): void {
  const list = onlineVisibleTracks.value;
  if (list.length === 0) return;
  void playOnlineFromList(list, 0, { mode: 'sequence' });
}

/** 随机播放当前可见的在线列表。 */
export function shuffleOnline(): void {
  const list = onlineVisibleTracks.value;
  if (list.length === 0) return;
  const start = Math.floor(Math.random() * list.length);
  void playOnlineFromList(list, start, { mode: 'shuffle' });
}
