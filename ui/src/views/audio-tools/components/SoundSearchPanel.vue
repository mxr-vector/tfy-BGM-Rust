<script setup lang="ts">
import { computed, onMounted, onScopeDispose, ref, watch } from 'vue';
import { guardLibraryPlayback } from '@/composables/useScheduler';
import {
  audioIndexBusy,
  audioIndexProgress,
  audioIndexStatus,
  buildAudioIndex,
  cancelAudioEmbeddings,
  progressPercent,
  refreshAudioIndexStatus,
  refreshSoundEmbeddingStatus,
  searchLibraryBySound,
  soundEmbeddingStatus,
  soundSearchLoading,
} from '@/composables/useAudioIndex';
import { useSoundRecording } from '@/composables/useSoundRecording';
import { formatBytes, formatTime } from '@/lib/format';
import { toast } from '@/lib/toast';
import type { SoundSearchResult } from '@/lib/types';
import { suspendPlayback } from '@/stores/audio-engine';
import { playSong } from '@/stores/player';
import { state } from '@/stores/state';
import Icon from '@/components/Icon.vue';

const result = ref<SoundSearchResult | null>(null);
const limit = ref(10);
const peakLevel = ref(0);
const { requesting, recording, elapsedMs, inputLevel, metering, maxDurationMs, minDurationMs, canStop, start, stop } =
  useSoundRecording((clip) => {
    // 电平只作提示：电平计失效或输入偏小时，录音本身仍可能可用，拦下会拒绝有效录音。
    if (metering.value && peakLevel.value < 0.006) {
      toast('没有检测到明显输入，正在按当前录音检索；若识别失败请检查麦克风', 'info');
    }
    void search(clip);
  }, 30_000, 5_000, { disableProcessing: true });
watch(recording, (active) => {
  if (active) peakLevel.value = 0;
});
watch(inputLevel, (level) => {
  if (recording.value) peakLevel.value = Math.max(peakLevel.value, level);
});
const canSearch = computed(() =>
  audioIndexStatus.value?.enabled && audioIndexStatus.value.readyTracks > 0 &&
  !audioIndexBusy.value && !soundSearchLoading.value,
);
const captureActive = computed(() => requesting.value || recording.value);
const embeddingReady = computed(() => soundEmbeddingStatus.value?.ready === true);
const embeddedTracks = computed(() => audioIndexStatus.value?.embeddedTracks ?? 0);
const embeddingTracks = computed(() => audioIndexStatus.value?.embeddingTracks ?? 0);
const embeddingsMissing = computed(() =>
  embeddingReady.value &&
  audioIndexStatus.value?.enabled === true &&
  embeddedTracks.value < embeddingTracks.value,
);
const embeddingRunning = computed(() => audioIndexProgress.value?.stage === 'embedding');
const noInput = computed(() => metering.value && recording.value && elapsedMs.value > 1200 && inputLevel.value < 0.006);
const tooLoud = computed(() => recording.value && inputLevel.value > 0.88);
const similarCount = computed(() =>
  result.value?.matches.filter((match) => match.matchKind === 'similar').length ?? 0,
);
let releasePlayback: (() => void) | undefined;

onMounted(() => {
  void refreshAudioIndexStatus();
  void refreshSoundEmbeddingStatus();
});

watch(captureActive, (active) => {
  if (active) releasePlayback ??= suspendPlayback();
  else {
    releasePlayback?.();
    releasePlayback = undefined;
  }
}, { flush: 'sync' });

onScopeDispose(() => {
  releasePlayback?.();
  releasePlayback = undefined;
});

watch([() => state.library.root, () => audioIndexStatus.value?.enabled], () => {
  result.value = null;
});

function normalizeLimit(): void {
  const value = typeof limit.value === 'number' ? limit.value : 10;
  limit.value = Math.min(50, Math.max(1, Math.round(value)));
}

async function search(clip?: Blob): Promise<void> {
  normalizeLimit();
  const root = state.library.root;
  const next = await searchLibraryBySound(limit.value, clip);
  if (next && state.library.root === root) result.value = next;
}

function play(track: SoundSearchResult['matches'][number]): void {
  if (!track.key || guardLibraryPlayback()) return;
  const song = state.library.songs.find((item) => item.key === track.key);
  if (song) playSong(song, state.library.songs, true);
}
</script>

<template>
  <section class="sound-search-panel">
    <div class="search-hero">
      <span class="search-hero-icon"><Icon name="search" /></span>
      <div>
        <h2>用声音查找曲库中的相似音频</h2>
        <p>可导入外部录音，或用麦克风录制 5–30 秒音乐片段（建议 10 秒以上）。相同录音按指纹匹配；翻唱、不同音色先由内置声纹召回，再用旋律对齐排序。音频在本机识别。</p>
      </div>
      <div class="search-actions">
        <label>最多返回
          <input v-model.number="limit" type="number" min="1" max="50" step="1" :disabled="recording || requesting || soundSearchLoading" @change="normalizeLimit" /> 首
        </label>
        <button type="button" :disabled="!canSearch || recording || requesting" @click="search()">
          <Icon name="folder" /> 选择录音或音频
        </button>
        <button type="button" :disabled="requesting || (recording && !canStop) || (!recording && !canSearch)" @click="recording ? stop() : start()">
          {{ recording ? '结束录音并识别' : requesting ? '等待麦克风权限…' : '麦克风录音' }}
        </button>
      </div>
    </div>
    <p v-if="soundEmbeddingStatus && !soundEmbeddingStatus.installed" class="model-notice is-warn" role="status">
      <Icon name="wave" />
      <span>当前安装缺少内置声纹模型，跨版本识别不可用；同一录音仍可按指纹检索。{{ soundEmbeddingStatus.error }}</span>
    </p>
    <div v-else-if="embeddingsMissing" class="model-notice">
      <span>跨版本声纹已生成 {{ embeddedTracks }} / {{ embeddingTracks }} 首。首次生成需要逐首推理，耗时较长。</span>
      <button type="button" :disabled="audioIndexBusy" @click="buildAudioIndex()">
        <Icon name="wave" /> {{ audioIndexBusy ? '正在生成…' : '生成声纹' }}
      </button>
    </div>
    <div v-if="embeddingRunning && audioIndexProgress" class="embedding-progress" role="status">
      <div class="embedding-progress-bar">
        <span :style="{ width: `${progressPercent}%` }"></span>
      </div>
      <div class="embedding-progress-meta">
        <span>{{ audioIndexProgress.title }} · {{ audioIndexProgress.current }} / {{ audioIndexProgress.total }}</span>
        <button type="button" @click="cancelAudioEmbeddings()">取消</button>
      </div>
    </div>
    <div v-if="recording" class="recording-status" role="status" aria-live="polite">
      <span class="recording-dot" aria-hidden="true"></span>
      <div>
        <strong>正在录音，请播放清晰的音乐片段</strong>
        <span>
          已录 {{ formatTime(elapsedMs / 1000) }} / {{ formatTime(maxDurationMs / 1000) }}
          · 至少 {{ Math.ceil(minDurationMs / 1000) }} 秒，可手动结束；满 30 秒后自动检索
        </span>
        <div
          class="recording-meter"
          role="meter"
          aria-label="麦克风输入电平"
          :aria-valuenow="Math.round(inputLevel * 100)"
          aria-valuemin="0"
          aria-valuemax="100"
        >
          <span :style="{ transform: `scaleX(${inputLevel})` }"></span>
        </div>
        <span v-if="noInput" class="recording-warning">未检测到明显输入，请检查麦克风</span>
        <span v-else-if="tooLoud" class="recording-warning">输入过强，可能产生失真</span>
        <span v-else class="recording-hint">已关闭系统降噪与回声消除以保留伴奏；建议录制 10–30 秒清晰片段</span>
      </div>
    </div>
    <p v-if="soundSearchLoading" class="query-path" role="status">正在识别音频…</p>
    <div v-if="result" class="query-path"><span>查询来源 · {{ result.matches.length }} 首</span><strong :title="result.queryPath">{{ result.queryPath }}</strong></div>
    <p v-for="warning in result?.warnings ?? []" :key="warning" class="query-warning" role="status">{{ warning }}</p>
    <p v-if="result && similarCount > 0" class="match-legend">
      「相似版本」按旋律与声纹综合排序；两类结果的百分比口径不同（指纹重合度 / 旋律相似度），不能直接比较。
    </p>
    <div v-if="result && result.matches.length === 0" class="empty-state">
      <Icon name="search" /><strong>没有找到足够相似的音频</strong><span>同一录音可尝试更完整的片段；翻唱/不同音色建议录制 10–30 秒，并先生成声纹。</span>
    </div>
    <div v-else-if="result" class="match-list">
      <article v-for="match in result.matches" :key="match.id" class="match-row">
        <span class="match-score" :title="match.matchKind === 'recording' ? '同一录音的指纹重合度' : '旋律对齐相似度（与指纹百分比不可直接比较）'">{{ Math.round(match.score * 100) }}<small>%</small></span>
        <span class="match-copy">
          <span class="match-kind" :class="`is-${match.matchKind}`">{{ match.matchKind === 'recording' ? '同一录音' : '相似版本' }}</span>
          <strong :title="match.fileName">{{ match.fileName }}</strong>
          <span :title="match.path">{{ match.path }}</span>
        </span>
        <span class="match-detail">
          <span>{{ match.bpm ? `${match.bpm.toFixed(1)} BPM` : 'BPM —' }} · {{ match.musicalKey ?? '调性 —' }}</span>
          <span>{{ match.matchKind === 'similar' ? '参考片段' : '片段' }}约 {{ formatTime(Math.max(0, match.offsetSeconds)) }} · {{ formatBytes(match.sizeBytes) }}</span>
        </span>
        <button type="button" :disabled="!match.key" :title="match.key ? '播放匹配曲目' : '该副本不在曲库播放列表中'" @click="play(match)">
          <Icon name="play" /> 播放
        </button>
      </article>
    </div>
    <div v-else class="empty-state search-placeholder">
      <Icon name="wave" /><strong>选择文件或录音开始检索</strong><span>建议录制背景噪声较少的音乐片段。</span>
    </div>
  </section>
</template>

<style scoped>
.sound-search-panel { display: flex; flex: 1; min-height: 0; flex-direction: column; gap: 12px; overflow-y: auto; }
.search-hero { display: flex; align-items: center; gap: 14px; padding: 18px; border: 1px solid rgba(25, 217, 139, 0.18); border-radius: 15px; background: linear-gradient(120deg, rgba(25, 217, 139, 0.09), rgba(255, 255, 255, 0.025)); }
.search-hero-icon { display: grid; place-items: center; width: 46px; height: 46px; flex: none; border-radius: 15px; color: #9df7cf; background: rgba(25, 217, 139, 0.12); }
.search-hero > div { flex: 1; min-width: 0; }
.search-hero .search-actions { display: flex; flex: 0 0 auto; flex-wrap: wrap; align-items: center; gap: 8px; }
.search-actions label { display: inline-flex; align-items: center; gap: 5px; color: var(--text-2); font-size: 12px; }
.search-actions input { width: 56px; min-height: 36px; padding: 0 5px; border: 1px solid rgba(25, 217, 139, 0.25); border-radius: 8px; color: var(--text); background: rgba(0, 0, 0, 0.2); }
.search-hero h2 { margin: 0 0 6px; color: var(--text); font-size: 16px; }
.search-hero p { margin: 0; color: var(--text-3); font-size: 11px; line-height: 1.7; }
.search-hero button, .match-row button { display: inline-flex; align-items: center; justify-content: center; gap: 7px; min-height: 36px; padding: 0 14px; border-radius: 9px; color: #baf7dc; background: rgba(25, 217, 139, 0.13); }
.search-hero button:disabled, .match-row button:disabled { opacity: 0.55; cursor: not-allowed; }
.recording-status { display: flex; flex: none; align-items: center; gap: 11px; padding: 11px 14px; border: 1px solid rgba(248, 113, 113, 0.28); border-radius: 11px; color: #fecaca; background: rgba(239, 68, 68, 0.1); }
.recording-status > div { display: flex; min-width: 0; flex-direction: column; gap: 3px; }
.recording-status strong { font-size: 12px; }
.recording-status span:not(.recording-dot) { color: var(--text-3); font-size: 10.5px; line-height: 1.5; }
.recording-dot { width: 10px; height: 10px; flex: none; border-radius: 50%; background: #f87171; box-shadow: 0 0 0 5px rgba(248, 113, 113, 0.12); animation: recording-pulse 1.2s ease-in-out infinite; }
@keyframes recording-pulse { 50% { opacity: 0.45; box-shadow: 0 0 0 8px rgba(248, 113, 113, 0.04); } }
.recording-meter { height: 7px; overflow: hidden; margin-top: 2px; border-radius: 4px; background: rgba(255, 255, 255, 0.12); }
.recording-meter span { display: block; width: 100%; height: 100%; transform: scaleX(0); transform-origin: left center; border-radius: inherit; background: linear-gradient(90deg, #28cf91 0%, #d7d852 75%, #ef6868 100%); transition: transform 0.08s linear; }
.recording-status span.recording-warning { color: #fca5a5; }
.recording-status span.recording-hint { color: var(--text-3); }
.model-notice { display: flex; flex: none; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 14px; border: 1px solid rgba(25, 217, 139, 0.2); border-radius: 11px; color: var(--text-2); background: rgba(25, 217, 139, 0.07); font-size: 11px; line-height: 1.6; }
.model-notice.is-warn { border-color: rgba(248, 113, 113, 0.3); color: #fecaca; background: rgba(239, 68, 68, 0.08); }
.model-notice span { min-width: 0; }
.model-notice [data-icon] { width: 16px; flex: none; }
.model-notice button { display: inline-flex; flex: none; align-items: center; gap: 6px; min-height: 32px; padding: 0 12px; border-radius: 8px; color: #baf7dc; background: rgba(25, 217, 139, 0.13); font-size: 11px; }
.model-notice button:disabled { opacity: 0.55; cursor: not-allowed; }
.embedding-progress { display: flex; flex: none; flex-direction: column; gap: 6px; padding: 0 4px; }
.embedding-progress-bar { height: 7px; overflow: hidden; border-radius: 4px; background: rgba(255, 255, 255, 0.12); }
.embedding-progress-bar span { display: block; height: 100%; border-radius: inherit; background: linear-gradient(90deg, #28cf91 0%, #d7d852 75%, #ef6868 100%); transition: width 0.1s linear; }
.embedding-progress-meta { display: flex; justify-content: space-between; gap: 10px; color: var(--text-3); font-size: 10.5px; }
.embedding-progress-meta span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.embedding-progress-meta button { flex: none; color: #9df7cf; font-size: 10.5px; }
.query-warning { margin: 0; padding: 0 4px; color: #fca5a5; font-size: 10.5px; line-height: 1.6; }
.match-legend { margin: 0; padding: 0 4px; color: var(--text-3); font-size: 10.5px; line-height: 1.6; }
.match-kind { align-self: flex-start; padding: 1px 6px; border-radius: 6px; font-size: 9.5px; line-height: 1.5; }
.match-kind.is-recording { color: #9df7cf; background: rgba(25, 217, 139, 0.12); }
.match-kind.is-similar { color: #fde68a; background: rgba(234, 179, 8, 0.12); }
.query-path { display: flex; gap: 10px; padding: 0 4px; color: var(--text-3); font-size: 10.5px; }
.query-path strong { overflow: hidden; color: var(--text-2); font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.match-list { display: flex; flex-direction: column; gap: 8px; }
.match-row { display: flex; align-items: center; gap: 13px; padding: 12px 14px; border: 1px solid rgba(255, 255, 255, 0.075); border-radius: 12px; background: rgba(255, 255, 255, 0.028); }
.match-score { width: 48px; flex: none; color: #9df7cf; font-size: 19px; font-weight: 700; text-align: center; }
.match-score small { font-size: 10px; }
.match-copy { display: flex; flex: 1; min-width: 0; flex-direction: column; gap: 4px; }
.match-copy strong { overflow: hidden; color: var(--text); font-size: 12px; text-overflow: ellipsis; white-space: nowrap; }
.match-copy span { overflow: hidden; color: var(--text-3); font-size: 10px; text-overflow: ellipsis; white-space: nowrap; }
.match-detail { display: flex; flex: none; flex-direction: column; gap: 4px; color: var(--text-3); font-size: 10px; text-align: right; }
.match-row button { min-height: 31px; padding: 0 11px; font-size: 11px; }
.empty-state { display: flex; flex: 1; min-height: 170px; align-items: center; justify-content: center; flex-direction: column; gap: 9px; color: var(--text-3); font-size: 11px; text-align: center; }
.empty-state strong { color: var(--text-2); font-size: 14px; }
.empty-state [data-icon] { width: 30px; height: 30px; color: #6ff3bc; }
@media (max-width: 720px) {
  .search-hero { flex-wrap: wrap; }
  .search-hero button { width: 100%; }
  .match-detail { display: none; }
}
</style>
