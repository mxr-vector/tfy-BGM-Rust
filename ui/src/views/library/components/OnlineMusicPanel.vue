<script setup lang="ts">
import { computed, onMounted } from 'vue';
import { formatTime, withAlpha } from '@/lib/format';
import type { OnlineTrack } from '@/lib/types';
import {
  ensureOnlineSources,
  onlineCollectionCount,
  onlineLoadingKey,
  onlinePlatform,
  onlinePlatformCounts,
  onlinePreparing,
  onlineSearched,
  onlineSearching,
  onlineSources,
  onlineStatuses,
  onlineTracks,
  onlineVisibleTracks,
  playOnlineAll,
  playOnlineTrack,
  prepareOnlineSources,
  setOnlinePlatform,
  shuffleOnline,
  trackKey,
} from '@/stores/online-music';
import {
  isOnlineFavorite,
  loadOnlineFavorites,
  onlineFavoriteFor,
  onlineFavorites,
  onlineFavoritesOnly,
  toggleOnlineFavorite,
  toggleOnlineFavoritesOnly,
} from '@/stores/online-music';
import { state } from '@/stores/state';
import Icon from '@/components/Icon.vue';
import LibrarySearchBox from './LibrarySearchBox.vue';
import LibrarySourceTabs from './LibrarySourceTabs.vue';

const PLATFORM_COLORS: Record<string, string> = {
  netease: '#f43f5e',
  qq: '#22c55e',
  kuwo: '#f59e0b',
  kugou: '#3b82f6',
};

function platformColor(id: string): string {
  return PLATFORM_COLORS[id] ?? '#19d98b';
}

function platformName(id: string): string {
  return onlineSources.value.find((source) => source.id === id)?.name ?? id;
}

function focusSearch(): void {
  const input = document.getElementById('search-input') as HTMLInputElement | null;
  input?.focus();
  input?.select();
}

function hideBrokenCover(event: Event): void {
  const image = event.target as HTMLImageElement | null;
  if (image) image.style.display = 'none';
}

function durationLabel(durationMs: number): string {
  return durationMs > 0 ? formatTime(durationMs / 1000) : '--:--';
}

function isCurrent(track: OnlineTrack): boolean {
  return state.currentSong?.key === trackKey(track);
}

function isPlayingTrack(track: OnlineTrack): boolean {
  return isCurrent(track) && state.playing;
}

function favoriteTitle(track: OnlineTrack): string {
  const favorite = onlineFavoriteFor(track);
  if (favorite) {
    return favorite.requestUrl
      ? `已收藏 · 请求链接：${favorite.requestUrl}`
      : '已收藏 · 请求链接待解析';
  }
  return '收藏并记录请求链接';
}

function onRowKeydown(event: KeyboardEvent, track: OnlineTrack): void {
  if (event.key !== 'Enter' && event.key !== ' ') return;
  const target = event.target instanceof Element ? event.target : null;
  if (target?.closest('button, input, a')) return;
  event.preventDefault();
  void playOnlineTrack(track);
}

const sourceIssues = computed(() => {
  const issues: { id: string; name: string; error: string }[] = [];
  const seen = new Set<string>();
  for (const status of onlineStatuses.value) {
    if (!status.ok && status.error) {
      issues.push({ id: status.id, name: status.name, error: status.error });
      seen.add(status.id);
    }
  }
  for (const source of onlineSources.value) {
    if (source.error && !seen.has(source.id)) {
      issues.push({ id: source.id, name: source.name, error: source.error });
      seen.add(source.id);
    }
  }
  return issues;
});

const healthySourceCount = computed(
  () => onlineSources.value.filter((source) => source.ready).length,
);

const resultSummary = computed(() => {
  if (onlineFavoritesOnly.value) {
    const total = onlineVisibleTracks.value.length;
    if (onlinePlatform.value !== 'all') return `我的收藏 · ${platformName(onlinePlatform.value)} · ${total} 首`;
    return `我的收藏 · ${total} 首`;
  }
  if (onlineSearching.value) return '正在搜索各平台…';
  if (!onlineSearched.value) return '输入关键词开始搜索';
  const total = onlineVisibleTracks.value.length;
  if (onlinePlatform.value !== 'all') return `${platformName(onlinePlatform.value)} · ${total} 首`;
  return `共 ${total} 首结果`;
});

const emptyReason = computed(() => {
  if (onlineFavoritesOnly.value) {
    if (onlinePlatform.value !== 'all') {
      return `「${platformName(onlinePlatform.value)}」还没有收藏的在线音乐，可切换其它平台或返回搜索结果。`;
    }
    return '在在线搜索结果中点击心形按钮即可收藏，收藏时会同步记录解析出的音频请求链接。';
  }
  if (sourceIssues.value.length > 0 && onlineTracks.value.length === 0) {
    return `各平台返回：${sourceIssues.value
      .map((issue) => `${issue.name}：${issue.error}`)
      .join('；')}`;
  }
  if (onlinePlatform.value !== 'all') {
    return `「${platformName(onlinePlatform.value)}」没有匹配结果，可切换「全部平台」查看其它平台。`;
  }
  return '请尝试更换关键词，或检查网络连接后重试。';
});

const sourceHint = computed(() => {
  if (onlinePreparing.value) return '正在经国内代理池加载各平台 LX 音源脚本…';
  if (sourceIssues.value.length > 0) return '';
  if (onlineSources.value.length > 0 && healthySourceCount.value === onlineSources.value.length) {
    return `已加载 ${healthySourceCount.value} 个平台音源`;
  }
  return '';
});

onMounted(() => {
  void ensureOnlineSources();
  void loadOnlineFavorites();
});
</script>

<template>
  <section class="online-page" aria-label="聚合平台音乐">
    <div class="online-hero">
      <div class="online-hero-main">
        <div class="online-hero-badges">
          <span class="online-kicker"><Icon name="headphones" /> ONLINE MUSIC</span>
          <span class="online-hero-stat">聚合平台音乐</span>
        </div>
        <h1 class="online-title">聚合平台音乐</h1>
        <p class="online-desc">
          在顶部搜索框输入歌名 / 歌手 / 专辑并回车，同时检索网易云音乐、QQ 音乐、酷我音乐与酷狗音乐；音源脚本通过国内代理池加载并隔离运行。
        </p>
      </div>
      <div class="hero-actions online-hero-actions">
        <button
          type="button"
          class="primary-play-btn"
          :disabled="onlineVisibleTracks.length === 0"
          @click="playOnlineAll"
        >
          <Icon name="play-fill" /><span>顺序播放 ({{ onlineVisibleTracks.length }})</span>
        </button>
        <button
          type="button"
          class="secondary-btn"
          :disabled="onlineVisibleTracks.length === 0"
          @click="shuffleOnline"
        >
          <Icon name="shuffle" /><span>随机播放</span>
        </button>
      </div>
    </div>

    <div class="online-filter-row">
      <div class="online-chips" role="tablist" aria-label="在线平台筛选">
        <button
          type="button"
          class="filter-chip"
          :class="{ 'is-active': onlinePlatform === 'all' }"
          role="tab"
          :aria-selected="onlinePlatform === 'all'"
          @click="setOnlinePlatform('all')"
        >
          <span class="chip-dot is-all"></span>
          <span class="chip-label">全部平台</span>
          <span class="chip-count">{{ onlineSearching ? '…' : onlineCollectionCount }}</span>
        </button>
        <button
          v-for="source in onlineSources"
          :key="source.id"
          type="button"
          class="filter-chip"
          :class="{ 'is-active': onlinePlatform === source.id }"
          role="tab"
          :aria-selected="onlinePlatform === source.id"
          :title="source.error ? `${source.name} · ${source.error}` : source.name"
          @click="setOnlinePlatform(source.id)"
        >
          <span
            class="online-platform-dot"
            :class="{ 'is-error': Boolean(source.error) }"
            :style="{ backgroundColor: platformColor(source.id) }"
          ></span>
          <span class="chip-label">{{ source.name }}</span>
          <span class="chip-count">
            {{ onlineSearching ? '…' : (onlinePlatformCounts[source.id] ?? 0) }}
          </span>
        </button>
        <button
          type="button"
          class="filter-chip online-favorites-chip"
          :class="{ 'is-active': onlineFavoritesOnly }"
          role="tab"
          :aria-selected="onlineFavoritesOnly"
          title="查看已收藏的在线音乐（已记录请求链接）"
          @click="toggleOnlineFavoritesOnly"
        >
          <Icon name="heart" class="online-fav-chip-icon" />
          <span class="chip-label">我的收藏</span>
          <span class="chip-count">{{ onlineFavorites.length }}</span>
        </button>
        <span v-if="sourceHint" class="online-source-hint">{{ sourceHint }}</span>
      </div>
      <div v-if="sourceIssues.length" class="online-source-issues">
        <span
          v-for="issue in sourceIssues"
          :key="issue.id"
          class="online-issue"
          :title="issue.error"
        >
          {{ issue.name }}：{{ issue.error }}
        </span>
        <button
          type="button"
          class="online-retry-btn"
          :disabled="onlinePreparing"
          @click="prepareOnlineSources(true)"
        >
          <Icon name="refresh" :class="{ 'is-spinning': onlinePreparing }" />
          {{ onlinePreparing ? '重试中…' : '重新加载音源' }}
        </button>
      </div>
    </div>

    <div class="results-header online-results-head">
      <div class="results-info">
        <LibrarySourceTabs />
        <span class="results-count">{{ resultSummary }}</span>
        <div v-if="onlineSearched && !onlineSearching && !onlineFavoritesOnly" class="search-hint">
          {{ onlineStatuses.filter((status) => status.ok).length }} 个平台返回结果
        </div>
        <div v-else-if="onlineFavoritesOnly" class="search-hint">
          收藏的请求链接已记录到 online-favorites.json
        </div>
      </div>
      <LibrarySearchBox />
    </div>

    <section
      v-if="onlineSearching && !onlineFavoritesOnly && onlineTracks.length === 0"
      class="empty-results online-empty"
    >
      <Icon name="search" class="online-empty-icon is-spinning" />
      <h3 class="empty-title">正在搜索各平台…</h3>
      <p class="empty-text">同时向已加载的平台音源发起检索，稍候即可看到聚合结果。</p>
    </section>

    <section v-else-if="onlineVisibleTracks.length > 0" class="online-table">
      <div class="online-table-header">
        <span class="online-th-index">#</span>
        <span class="online-th-title">标题</span>
        <span class="online-th-artist">歌手</span>
        <span class="online-th-album">专辑</span>
        <span class="online-th-duration">时长</span>
        <span class="online-th-platform">平台</span>
        <span class="online-th-action">操作</span>
      </div>
      <div class="online-table-body">
        <div
          v-for="(track, index) in onlineVisibleTracks"
          :key="trackKey(track)"
          class="online-row"
          :class="{
            'is-current': isCurrent(track),
            'is-loading': onlineLoadingKey === trackKey(track),
          }"
          role="button"
          tabindex="0"
          @click="playOnlineTrack(track)"
          @keydown="onRowKeydown($event, track)"
        >
          <span class="online-index">{{ String(index + 1).padStart(2, '0') }}</span>
          <div class="online-title-cell">
            <div class="online-cover" :style="{ '--cover-accent': platformColor(track.platform) }">
              <Icon name="music" />
              <img
                v-if="track.cover"
                :src="track.cover"
                :alt="`${track.name} 封面`"
                loading="lazy"
                referrerpolicy="no-referrer"
                @error="hideBrokenCover"
              />
            </div>
            <div class="online-title-text">
              <span class="online-name" :title="track.name">{{ track.name }}</span>
              <span class="online-artist-inline" :title="track.artist">{{ track.artist }}</span>
            </div>
          </div>
          <span class="online-artist" :title="track.artist">{{ track.artist }}</span>
          <span class="online-album" :title="track.album">{{ track.album || '—' }}</span>
          <span class="online-duration">{{ durationLabel(track.durationMs) }}</span>
          <span
            class="online-platform-tag"
            :style="{
              '--tag-color': platformColor(track.platform),
              '--tag-bg': withAlpha(platformColor(track.platform), 0.14),
              '--tag-line': withAlpha(platformColor(track.platform), 0.28),
            }"
          >
            {{ track.platformName }}
          </span>
          <div class="online-actions">
            <button
              type="button"
              class="online-fav-btn"
              :class="{ 'is-active': isOnlineFavorite(track) }"
              :title="favoriteTitle(track)"
              :aria-label="isOnlineFavorite(track) ? '取消收藏' : '收藏并记录请求链接'"
              :aria-pressed="isOnlineFavorite(track)"
              @click.stop="toggleOnlineFavorite(track)"
            >
              <Icon name="heart" />
            </button>
            <button
              type="button"
              class="online-play-btn"
              :class="{ 'is-playing': isPlayingTrack(track) }"
              :disabled="onlineLoadingKey === trackKey(track)"
              :title="isPlayingTrack(track) ? '暂停试听' : '试听'"
              @click.stop="playOnlineTrack(track)"
            >
              <Icon
                :name="
                  onlineLoadingKey === trackKey(track)
                    ? 'refresh'
                    : isPlayingTrack(track)
                      ? 'pause-fill'
                      : 'play-fill'
                "
                :class="{ 'is-spinning': onlineLoadingKey === trackKey(track) }"
              />
              <span>
                {{
                  onlineLoadingKey === trackKey(track)
                    ? '获取中'
                    : isPlayingTrack(track)
                      ? '暂停'
                      : '试听'
                }}
              </span>
            </button>
          </div>
        </div>
      </div>
    </section>

    <section v-else-if="onlineFavoritesOnly" class="empty-results online-empty">
      <Icon name="heart" class="online-empty-icon" />
      <h3 class="empty-title">还没有收藏的在线音乐</h3>
      <p class="empty-text">{{ emptyReason }}</p>
      <button type="button" class="reset-filter-btn" @click="toggleOnlineFavoritesOnly">
        返回搜索结果
      </button>
    </section>

    <section v-else-if="onlineSearched" class="empty-results online-empty">
      <Icon name="search" class="online-empty-icon" />
      <h3 class="empty-title">没有找到匹配的在线音乐</h3>
      <p class="empty-text">{{ emptyReason }}</p>
    </section>

    <section v-else class="empty-results online-empty">
      <Icon name="headphones" class="online-empty-icon" />
      <h3 class="empty-title">搜索多个平台的在线音乐</h3>
      <p class="empty-text">
        输入歌名、歌手或专辑关键词，同时检索多个音乐平台；点击「试听」后由 LX 音源脚本解析播放地址并缓存到本地播放。
      </p>
      <button type="button" class="reset-filter-btn" @click="focusSearch">去顶部搜索</button>
    </section>
  </section>
</template>

<style scoped>
.online-page {
  container-type: inline-size;
  display: flex;
  flex-direction: column;
  gap: 12px;
  flex: 1;
  min-height: 0;
}

.online-hero {
  position: relative;
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 20px;
  padding: 16px 20px;
  border-radius: var(--radius-card);
  overflow: hidden;
  border: 1px solid rgba(255, 255, 255, 0.08);
  background:
    radial-gradient(80% 160% at 94% 0%, rgba(56, 189, 248, 0.13), transparent 58%),
    radial-gradient(60% 160% at 60% 100%, rgba(25, 217, 139, 0.08), transparent 60%),
    linear-gradient(94deg, rgba(12, 26, 21, 0.98) 0%, rgba(12, 27, 22, 0.92) 44%, rgba(11, 25, 20, 0.66) 72%, rgba(10, 24, 19, 0.52) 100%);
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.05),
    0 22px 44px -40px rgba(0, 0, 0, 0.95);
}

.online-hero::after {
  content: '';
  position: absolute;
  right: -60px;
  top: -90px;
  width: 340px;
  height: 230px;
  border-radius: 50%;
  background: radial-gradient(closest-side, rgba(56, 189, 248, 0.14), transparent 72%);
  pointer-events: none;
  filter: blur(6px);
}

.online-hero-actions {
  position: relative;
  z-index: 1;
  flex-shrink: 0;
}

.online-hero-main {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}

.online-hero-badges {
  display: flex;
  align-items: center;
  gap: 9px;
}

.online-kicker {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: var(--radius-tag);
  border: 1px solid rgba(56, 189, 248, 0.24);
  background: rgba(56, 189, 248, 0.12);
  color: #7dd3fc;
  font-size: 10px;
  font-weight: 650;
  letter-spacing: 0.12em;
  line-height: 1.7;
  text-transform: uppercase;
  white-space: nowrap;
}

.online-kicker [data-icon] {
  width: 11px;
  height: 11px;
}

.online-hero-stat {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 11.5px;
  color: var(--text-3);
  white-space: nowrap;
}

.online-hero-stat::before {
  content: '';
  width: 3px;
  height: 3px;
  border-radius: 50%;
  background: #4d6358;
}

.online-title {
  margin: 0;
  font-size: clamp(23px, 1.9vw, 27px);
  font-weight: 700;
  letter-spacing: -0.015em;
  line-height: 1.22;
  color: var(--text);
}

.online-desc {
  margin: 0;
  font-size: 12.5px;
  line-height: 1.5;
  color: var(--text-2);
  max-width: 680px;
}

.online-filter-row {
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
}

.online-chips {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  flex-wrap: wrap;
}

.online-platform-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex-shrink: 0;
}

.online-platform-dot.is-error {
  opacity: 0.45;
  box-shadow: 0 0 0 1px rgba(248, 113, 113, 0.7);
}

.online-favorites-chip .online-fav-chip-icon {
  width: 13px;
  height: 13px;
  color: var(--favorite);
}

.online-favorites-chip.is-active .online-fav-chip-icon {
  color: rgba(4, 21, 14, 0.8);
}

.online-source-hint {
  margin-left: 4px;
  font-size: 11.5px;
  color: var(--text-3);
  white-space: nowrap;
}

.online-source-issues {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  padding: 7px 10px;
  border-radius: 10px;
  border: 1px solid rgba(248, 113, 113, 0.2);
  background: rgba(127, 29, 29, 0.14);
  font-size: 11.5px;
  color: #fca5a5;
}

.online-issue {
  max-width: 360px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.online-retry-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 26px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid rgba(248, 113, 113, 0.28);
  background: rgba(255, 255, 255, 0.04);
  color: #fecaca;
  font-size: 11.5px;
  font-weight: 600;
  white-space: nowrap;
}

.online-retry-btn:hover:not(:disabled) {
  background: rgba(255, 255, 255, 0.09);
}

.online-retry-btn:disabled {
  opacity: 0.6;
}

.online-retry-btn [data-icon] {
  width: 12px;
  height: 12px;
}

.online-results-head {
  padding: 0 4px;
}

.online-results-head .results-info {
  align-items: center;
}

.online-empty {
  min-height: 0;
}

.online-empty-icon {
  width: 42px;
  height: 42px;
  color: #35564a;
  margin-bottom: 4px;
}

.online-table {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  border-radius: var(--radius-card);
  border: 1px solid rgba(255, 255, 255, 0.065);
  background: linear-gradient(180deg, rgba(16, 33, 27, 0.66) 0%, rgba(9, 21, 16, 0.76) 100%);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.035),
    0 26px 52px -46px rgba(0, 0, 0, 0.95);
  overflow: hidden;
}

.online-table-header,
.online-row {
  display: grid;
  grid-template-columns: 34px minmax(0, 2.1fr) minmax(0, 1fr) minmax(0, 1.1fr) 60px 92px 138px;
  align-items: center;
  gap: 12px;
}

.online-table-header {
  flex: none;
  height: 36px;
  padding: 0 16px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.045);
  background: rgba(255, 255, 255, 0.012);
  font-size: 10px;
  font-weight: 600;
  letter-spacing: 0.14em;
  color: #56695f;
  text-transform: uppercase;
}

.online-th-duration,
.online-th-action {
  text-align: right;
}

.online-th-platform {
  text-align: center;
}

.online-table-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 6px 8px 28px;
}

.online-row {
  position: relative;
  flex: none;
  min-height: 54px;
  padding: 0 8px;
  border-radius: var(--radius-btn);
  cursor: pointer;
  transition: background-color 0.13s ease;
}

.online-row::before {
  content: '';
  position: absolute;
  left: 0;
  top: 14px;
  bottom: 14px;
  width: 3px;
  border-radius: 0 3px 3px 0;
  background: var(--accent);
  box-shadow: 0 0 12px rgba(25, 217, 139, 0.65);
  opacity: 0;
  transition: opacity 0.13s ease;
}

.online-row:hover,
.online-row:focus-visible {
  background: rgba(18, 61, 45, 0.5);
  outline: none;
}

.online-row.is-current {
  background: linear-gradient(90deg, rgba(25, 217, 139, 0.12) 0%, rgba(25, 217, 139, 0.025) 100%);
}

.online-row.is-current::before {
  opacity: 1;
}

.online-index {
  font-size: 11px;
  color: var(--text-3);
  font-variant-numeric: tabular-nums;
}

.online-title-cell {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}

.online-cover {
  position: relative;
  display: grid;
  place-items: center;
  width: 38px;
  height: 38px;
  flex-shrink: 0;
  border-radius: 10px;
  overflow: hidden;
  background: linear-gradient(145deg, rgba(255, 255, 255, 0.08), rgba(255, 255, 255, 0.02));
  border: 1px solid rgba(255, 255, 255, 0.07);
  color: var(--cover-accent, var(--accent));
}

.online-cover [data-icon] {
  width: 17px;
  height: 17px;
  opacity: 0.85;
}

.online-cover img {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.online-title-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.online-name {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.online-artist-inline {
  display: none;
  font-size: 11.5px;
  color: var(--text-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.online-artist,
.online-album {
  font-size: 12px;
  color: var(--text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.online-album {
  color: var(--text-3);
}

.online-duration {
  font-size: 12px;
  color: var(--text-2);
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.online-platform-tag {
  justify-self: center;
  display: inline-flex;
  align-items: center;
  height: 22px;
  padding: 0 8px;
  border-radius: 999px;
  border: 1px solid var(--tag-line, rgba(25, 217, 139, 0.28));
  background: var(--tag-bg, rgba(25, 217, 139, 0.14));
  color: var(--tag-color, var(--accent));
  font-size: 11px;
  font-weight: 600;
  white-space: nowrap;
}

.online-actions {
  justify-self: end;
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.online-fav-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  flex-shrink: 0;
  border-radius: 9px;
  border: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(255, 255, 255, 0.03);
  color: var(--text-3);
  transition: color 0.13s ease, background-color 0.13s ease, border-color 0.13s ease;
}

.online-fav-btn:hover {
  color: var(--favorite);
  border-color: rgba(244, 114, 182, 0.35);
  background: rgba(244, 114, 182, 0.1);
}

.online-fav-btn.is-active {
  color: var(--favorite);
  border-color: rgba(244, 114, 182, 0.4);
  background: rgba(244, 114, 182, 0.14);
}

.online-fav-btn [data-icon] {
  width: 14px;
  height: 14px;
}

.online-play-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  min-width: 74px;
  height: 30px;
  padding: 0 10px;
  border-radius: 9px;
  border: 1px solid rgba(25, 217, 139, 0.24);
  background: rgba(25, 217, 139, 0.08);
  color: var(--accent-bright);
  font-size: 12px;
  font-weight: 600;
  white-space: nowrap;
  transition: background-color 0.13s ease, color 0.13s ease;
}

.online-play-btn:hover:not(:disabled) {
  background: rgba(25, 217, 139, 0.18);
  color: var(--text);
}

.online-play-btn.is-playing {
  background: var(--accent);
  border-color: transparent;
  color: var(--accent-ink);
}

.online-play-btn:disabled {
  opacity: 0.7;
  cursor: default;
}

.online-play-btn [data-icon] {
  width: 12px;
  height: 12px;
}

.is-spinning {
  animation: online-spin 0.9s linear infinite;
}

@keyframes online-spin {
  to {
    transform: rotate(360deg);
  }
}

:global(.app-shell.has-wallpaper .online-hero) {
  background: linear-gradient(
    94deg,
    rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.28)) 0%,
    rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.16)) 50%,
    rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.08)) 100%
  );
  border-color: rgba(255, 255, 255, 0.06);
}

:global(.app-shell.has-wallpaper .online-hero::after) {
  display: none;
}

:global(.app-shell.has-wallpaper .online-kicker) {
  border-color: rgba(255, 255, 255, 0.14);
  background: rgba(var(--panel-rgb), 0.55);
  color: var(--accent-bright);
}

:global(.app-shell.has-wallpaper .online-table) {
  background: linear-gradient(
    180deg,
    rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.08)) 0%,
    rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.16)) 100%
  );
  backdrop-filter: var(--table-blur, none);
  -webkit-backdrop-filter: var(--table-blur, none);
  border-color: rgba(255, 255, 255, 0.06);
}

:global(.app-shell.has-wallpaper .online-table-header) {
  background: rgba(var(--panel-rgb), calc(var(--panel-opacity, 0.72) * 0.22));
  border-bottom-color: rgba(255, 255, 255, 0.06);
  color: #8da49a;
}

:global(.app-shell.has-wallpaper .online-row:hover),
:global(.app-shell.has-wallpaper .online-row:focus-visible) {
  background: rgba(255, 255, 255, 0.065);
}

:global(.app-shell.has-wallpaper .online-row.is-current) {
  background: linear-gradient(90deg, rgba(25, 217, 139, 0.18) 0%, rgba(25, 217, 139, 0.04) 100%);
}

:global(.app-shell.has-wallpaper .online-name) {
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.85);
}

@container (max-width: 880px) {
  .online-hero {
    flex-direction: column;
    align-items: stretch;
  }

  .online-table-header,
  .online-row {
    grid-template-columns: minmax(0, 1fr) 60px 84px 136px;
  }

  .online-th-artist,
  .online-th-album,
  .online-artist,
  .online-album {
    display: none;
  }

  .online-artist-inline {
    display: block;
  }

  .online-index {
    display: none;
  }

  .online-table-header .online-th-index {
    display: none;
  }
}
</style>
