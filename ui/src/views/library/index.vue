<script setup lang="ts">
import { computed } from 'vue';
import { setSearch } from '@/stores/library';
import { libraryMode } from '@/stores/online-music';
import { state, visibleSongs } from '@/stores/state';
import BatchBar from './components/BatchBar.vue';
import CategoryFilter from './components/CategoryFilter.vue';
import HeroBanner from './components/HeroBanner.vue';
import LibrarySearchBox from './components/LibrarySearchBox.vue';
import LibrarySourceTabs from './components/LibrarySourceTabs.vue';
import OnlineMusicPanel from './components/OnlineMusicPanel.vue';
import SongTable from './components/SongTable.vue';

const resultsCount = computed(() => `${visibleSongs.value.length} 首配乐`);
const query = computed(() => state.search.trim());
</script>

<template>
  <template v-if="libraryMode === 'local'">
    <HeroBanner />
    <CategoryFilter />

    <div class="results-header">
      <div class="results-info">
        <LibrarySourceTabs />
        <span class="results-count" id="results-count">{{ resultsCount }}</span>
        <div v-show="query.length > 0" class="search-hint" id="search-hint">
          正在筛选：<span id="search-hint-text">“{{ query }}”</span>
          <button type="button" id="btn-clear-search-2" @click="setSearch('')">清除</button>
        </div>
      </div>
      <LibrarySearchBox />
    </div>

    <BatchBar />
    <SongTable />
  </template>

  <OnlineMusicPanel v-else />
</template>

<style scoped>
.results-header .results-info {
  align-items: center;
}
</style>
