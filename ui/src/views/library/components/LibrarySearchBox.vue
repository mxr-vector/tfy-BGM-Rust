<script setup lang="ts">
import { computed, ref } from 'vue';
import { setSearch } from '@/stores/library';
import {
  clearOnlineSearch,
  libraryMode,
  onlineQuery,
  setOnlineQuery,
  submitOnlineSearch,
} from '@/stores/online-music';
import { state } from '@/stores/state';
import Icon from '@/components/Icon.vue';

const searchInput = ref<HTMLInputElement | null>(null);
const onlineMode = computed(() => libraryMode.value === 'online');
const searchValue = computed(() => (onlineMode.value ? onlineQuery.value : state.search));
const searchPlaceholder = computed(() =>
  onlineMode.value
    ? '搜索在线音乐：歌名 / 歌手 / 专辑，回车搜索'
    : '搜索曲名或风格，如 欢快 / 古风 / 史诗',
);

function onSearchInput(event: Event): void {
  const value = (event.target as HTMLInputElement).value;
  if (onlineMode.value) {
    setOnlineQuery(value);
  } else {
    setSearch(value);
  }
}

function clearSearch(): void {
  if (onlineMode.value) {
    clearOnlineSearch();
  } else {
    setSearch('');
  }
  searchInput.value?.focus();
  requestAnimationFrame(() => searchInput.value?.select());
}

function onSearchKeydown(event: KeyboardEvent): void {
  if (event.key === 'Enter' && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault();
    if (onlineMode.value) {
      void submitOnlineSearch();
    }
    searchInput.value?.blur();
  } else if (event.key === 'Escape') {
    if (searchValue.value) {
      event.preventDefault();
      if (onlineMode.value) clearOnlineSearch();
      else setSearch('');
    } else {
      searchInput.value?.blur();
    }
  }
}
</script>

<template>
  <div
    class="search-box library-search-box"
    :class="{ 'has-value': searchValue.length > 0 }"
    data-tauri-drag-region="false"
  >
    <Icon name="search" class="search-icon" />
    <input
      id="search-input"
      ref="searchInput"
      class="search-input"
      type="text"
      autocomplete="off"
      spellcheck="false"
      :placeholder="searchPlaceholder"
      :value="searchValue"
      @input="onSearchInput"
      @keydown="onSearchKeydown"
    />
    <button
      v-show="searchValue.length > 0"
      type="button"
      class="clear-search-btn"
      id="btn-clear-search"
      title="清除搜索"
      @click="clearSearch"
    >
      <Icon name="x" />
    </button>
    <kbd
      class="search-kbd"
      id="search-confirm-hint"
      title="回车确认搜索 · 按 / 快速聚焦"
      aria-label="按 / 快速聚焦搜索"
      >/</kbd
    >
  </div>
</template>

<style scoped>
.search-box.library-search-box {
  flex: 0 1 320px;
  width: 320px;
  max-width: 40%;
  min-width: 210px;
  height: 34px;
}
</style>
