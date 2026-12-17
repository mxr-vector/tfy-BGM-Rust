<script setup lang="ts">
import { computed, nextTick, ref } from 'vue';
import { config } from '@/lib/config';
import { SORT_KEYS } from '@/lib/constants';
import type { SortBy } from '@/lib/types';
import { openImport, busyAction } from '@/stores/actions';
import { openSettings } from '@/stores/settings';
import { setSortBy } from '@/stores/prefs';
import { state } from '@/stores/state';
import {
  popoverOpen,
  toggleWallpaperPopover,
  wallpaperView,
} from '@/composables/useWallpaper';
import AppDropdown from '@/components/AppDropdown.vue';
import Icon from '@/components/Icon.vue';
import WindowControls from './WindowControls.vue';

const wallpaperTrigger = ref<HTMLButtonElement | null>(null);
const sortOpen = ref(false);
const sortMenu = ref<HTMLElement | null>(null);
const sortButton = ref<HTMLButtonElement | null>(null);

const sortIcon = computed(() =>
  state.sortBy === SORT_KEYS.name ? 'sort-az' : 'sort',
);
const sortLabel = computed(() =>
  state.sortBy === SORT_KEYS.name ? '按曲名 A–Z' : '默认推荐',
);

const importing = computed(() => busyAction.value !== null);

function toggleSortMenu(): void {
  sortOpen.value = !sortOpen.value;
  if (sortOpen.value) {
    void nextTick(() => {
      sortMenu.value
        ?.querySelector<HTMLElement>('.sort-menu-item.is-active, .sort-menu-item')
        ?.focus();
    });
  }
}

function closeSortMenu(): void {
  sortOpen.value = false;
}

function chooseSort(value: SortBy): void {
  setSortBy(value);
  closeSortMenu();
  sortButton.value?.focus();
}

function onSortMenuKeydown(event: KeyboardEvent): void {
  const items = Array.from(
    sortMenu.value?.querySelectorAll<HTMLButtonElement>('.sort-menu-item') ?? [],
  );
  const index = items.indexOf(document.activeElement as HTMLButtonElement);
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    items[(index + 1) % items.length]?.focus();
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    items[(index - 1 + items.length) % items.length]?.focus();
  } else if (event.key === 'Escape') {
    event.preventDefault();
    closeSortMenu();
    sortButton.value?.focus();
  }
}

function toggleWallpaper(): void {
  if (wallpaperTrigger.value) toggleWallpaperPopover(wallpaperTrigger.value);
}

</script>

<template>
  <header class="topbar" data-tauri-drag-region="deep">
    <div class="brand">
      <div class="brand-logo" id="brand-logo">
        <Icon name="disc" svg-class="disc-spin" />
      </div>
      <div class="brand-text">
        <span class="brand-title" id="brand-title">{{ config.brand.title }}</span>
        <span class="brand-subtitle" id="brand-subtitle">{{ config.brand.subtitle }}</span>
      </div>
    </div>

    <div class="top-actions">
      <button
        type="button"
        class="toolbar-btn"
        id="btn-import"
        title="导入本地音频（mp3 / m4a / flac / wav / ogg）到曲库"
        :disabled="importing"
        @click="openImport"
      >
        <Icon name="upload" /><span class="toolbar-label">导入音乐</span>
      </button>
      <div class="sort-wrapper">
        <button
          ref="sortButton"
          type="button"
          class="sort-box"
          :class="{ 'is-open': sortOpen }"
          id="btn-sort"
          aria-haspopup="listbox"
          :aria-expanded="sortOpen"
          :aria-controls="sortOpen ? 'sort-menu' : undefined"
          title="切换排序方式"
          @click.stop="toggleSortMenu"
        >
          <Icon :name="sortIcon" class="sort-icon" id="sort-current-icon" />
          <span class="sort-value" id="sort-value">{{ sortLabel }}</span>
          <Icon name="chevron-down" class="sort-caret" />
        </button>
        <AppDropdown
          :open="sortOpen"
          :anchor="sortButton"
          align="end"
          :width="180"
          label="排序方式"
          @close="closeSortMenu"
        >
          <div
            id="sort-menu"
            ref="sortMenu"
            class="app-menu-list"
            role="listbox"
            aria-label="排序方式"
            @keydown="onSortMenuKeydown"
          >
            <button
              type="button"
              class="app-menu-option sort-menu-item"
              :class="{ 'is-active': state.sortBy === SORT_KEYS.recommended }"
              data-sort="default"
              role="option"
              :aria-selected="state.sortBy === SORT_KEYS.recommended"
              @click="chooseSort(SORT_KEYS.recommended)"
            >
              <Icon name="sparkles" />
              <span class="app-menu-option-label">默认推荐</span>
              <Icon name="check" class="app-menu-check" />
            </button>
            <button
              type="button"
              class="app-menu-option sort-menu-item"
              :class="{ 'is-active': state.sortBy === SORT_KEYS.name }"
              data-sort="name"
              role="option"
              :aria-selected="state.sortBy === SORT_KEYS.name"
              @click="chooseSort(SORT_KEYS.name)"
            >
              <Icon name="sort-az" />
              <span class="app-menu-option-label">按曲名 A–Z</span>
              <Icon name="check" class="app-menu-check" />
            </button>
          </div>
        </AppDropdown>
      </div>
      <span class="top-divider" aria-hidden="true"></span>
      <button
        ref="wallpaperTrigger"
        type="button"
        class="icon-tool"
        :class="{ 'is-active': wallpaperView.hasWallpaper }"
        id="btn-wallpaper"
        title="界面壁纸"
        aria-label="界面壁纸"
        aria-haspopup="dialog"
        :aria-expanded="popoverOpen"
        :aria-controls="popoverOpen ? 'wallpaper-popover' : undefined"
        @click.stop="toggleWallpaper"
      >
        <Icon name="palette" />
      </button>
      <button
        type="button"
        class="icon-tool"
        id="btn-config"
        title="设置 · 基本系统配置"
        aria-label="设置"
        @click="openSettings()"
      >
        <Icon name="settings" />
      </button>
    </div>

    <span class="top-divider top-divider-window" aria-hidden="true"></span>

    <WindowControls />
  </header>
</template>