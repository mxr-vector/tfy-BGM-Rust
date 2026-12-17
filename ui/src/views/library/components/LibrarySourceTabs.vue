<script setup lang="ts">
import { libraryMode, setLibraryMode } from '@/stores/online-music';
import Icon from '@/components/Icon.vue';
</script>

<template>
  <div class="library-source-tabs" role="tablist" aria-label="音源切换">
    <button
      type="button"
      class="library-source-tab"
      :class="{ 'is-active': libraryMode === 'local' }"
      role="tab"
      :aria-selected="libraryMode === 'local'"
      @click="setLibraryMode('local')"
    >
      <Icon name="music" />
      <span>本地音源</span>
    </button>
    <button
      type="button"
      class="library-source-tab"
      :class="{ 'is-active': libraryMode === 'online' }"
      role="tab"
      :aria-selected="libraryMode === 'online'"
      @click="setLibraryMode('online')"
    >
      <Icon name="headphones" />
      <span>在线音源</span>
    </button>
  </div>
</template>

<style scoped>
.library-source-tabs {
  display: inline-flex;
  align-items: center;
  gap: 18px;
}

.library-source-tab {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 32px;
  padding: 0 2px;
  color: var(--text-2);
  font-size: 15px;
  font-weight: 600;
  letter-spacing: -0.01em;
  white-space: nowrap;
  transition: color 0.14s ease;
}

.library-source-tab [data-icon] {
  width: 14px;
  height: 14px;
}

.library-source-tab:hover {
  color: var(--text);
}

.library-source-tab.is-active {
  color: var(--text);
}

.library-source-tab.is-active [data-icon] {
  color: var(--accent);
}

.library-source-tab.is-active::after {
  content: '';
  position: absolute;
  left: 0;
  right: 0;
  bottom: -1px;
  height: 2px;
  border-radius: 2px;
  background: var(--accent);
  box-shadow: 0 0 10px rgba(25, 217, 139, 0.65);
}
</style>
