<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue';
import { useIntersectionObserver } from '@vueuse/core';
import {
  DropdownMenuRoot,
  DropdownMenuTrigger,
  DropdownMenuPortal,
  DropdownMenuContent,
  DropdownMenuItem,
} from 'reka-ui';
import CirclePlusIcon from '~icons/lucide/circle-plus';
import XIcon from '~icons/lucide/x';
import { ApiError } from '../../api/http';
import { invokeCore } from '../../api/transport';
import type { Choice } from '../../api/downloads';
import { useCoreClient } from '../../composables/useCoreClient';
import { isAndroid } from '../../platform/native';

import LibraryToolbar from './LibraryToolbar.vue';
import { librarySong, matchesLibrarySearch } from '../../utils/library-songs';
import DesktopSongList, { type DesktopSong } from './DesktopSongList.vue';

const props = defineProps<{ tab: 'local' | 'files' }>();
type Library = {
  songs: DesktopSong[];
  downloads: DesktopSong[];
  directories: { id: string; path: string; available: boolean }[];
  rejected?: number;
};

const { downloads, coverRevision, player } = useCoreClient();
const library = ref<Library>({ songs: [], downloads: [], directories: [] });
const scanDialog = ref<HTMLDialogElement>();
const scanOpen = ref(false);
const query = ref('');
const songs = computed(() =>
  props.tab === 'local' ? library.value.songs : library.value.downloads,
);
const visibleSongs = computed(() => songs.value.filter((song) => matchesLibrarySearch(song, query.value)));
const playable = computed(() => visibleSongs.value.filter((song) => song.available));
const queueNotice = ref('');
const importNotice = ref('');
async function playAll() {
  const { skipped } = await player.queue.playAll(playable.value.map((song) => librarySong(song.id, song)));
  queueNotice.value = skipped ? `队列已满，${skipped} 首未加入` : '';
}
const pageSize = 48;
const renderedCount = ref(pageSize);
const listEnd = ref<HTMLElement>();
const scrollRoot = computed(() => listEnd.value?.closest<HTMLElement>("#app-content"));
const renderedSongs = computed(() => visibleSongs.value.slice(0, renderedCount.value));
const hasMoreSongs = computed(() => visibleSongs.value.length > renderedCount.value);
function showMoreSongs() {
  if (hasMoreSongs.value)
    renderedCount.value = Math.min(renderedCount.value + pageSize, visibleSongs.value.length);
}
watch([() => props.tab, () => query.value.trim()], () => { renderedCount.value = pageSize; });
useIntersectionObserver(listEnd, ([entry]) => {
  if (entry?.isIntersecting) showMoreSongs();
}, { root: scrollRoot, rootMargin: '0px 0px 240px 0px' });
const empty = computed(() => loaded.value && !songs.value.length);
const busy = ref(false);
const loaded = ref(false);
const error = ref('');
let refreshPending = false;

async function openScan() {
  error.value = '';
  await nextTick();
  scanDialog.value?.showModal();
  scanOpen.value = true;
}

let removalRevision = 0;
function afterRemoval(id: string) {
  removalRevision++;
  library.value = {
    ...library.value,
    songs: library.value.songs.filter((song) => song.id !== id),
    downloads: library.value.downloads.filter((song) => song.id !== id),
  };
  void refresh();
}

async function refresh(action?: 'files' | 'choose' | 'refresh' | 'remove', id?: string) {
  if (busy.value) {
    if (!action) refreshPending = true;
    return;
  }
  busy.value = true;
  error.value = '';
  const revision = removalRevision;
  try {
    const request = action === 'files' ? { op: 'libraryImport' } as const
      : action === 'choose' ? { op: 'libraryChooseDirectory' } as const
      : action === 'refresh' && id ? { op: 'libraryRefreshDirectory', payload: { id } } as const
      : action === 'remove' && id ? { op: 'libraryRemoveDirectory', payload: { id } } as const
      : { op: 'libraryList' } as const;
    if (request.op === 'libraryList') {
      const snapshot = await invokeCore<Library>(request, { timeoutMs: 20_000 });
      if (revision !== removalRevision) return;
      library.value = snapshot;
    } else {
      const result = await invokeCore<Choice<Library>>(request, { mutation: true });
      if (revision !== removalRevision || result.status === 'cancelled') return;
      library.value = result.value;
      if (action === 'files') {
        importNotice.value = result.value.rejected
          ? `${result.value.rejected} 个文件缺少持久授权或无法读取为可拖动的音频。`
          : '';
      }
    }
    loaded.value = true;
  } catch (reason) {
    if (revision !== removalRevision) return;
    error.value = reason instanceof Error ? reason.message : '无法读取本地歌曲';
    // 刷新失败后重新读取保存的快照，更新目录可用性。
    if (action === 'refresh' || (reason instanceof ApiError && reason.code === 'outcome_unknown')) {
      const snapshot = await invokeCore<Library>({ op: 'libraryList' }, { timeoutMs: 20_000 }).catch(() => library.value);
      if (revision === removalRevision) library.value = snapshot;
    }
  } finally {
    busy.value = false;
    if (refreshPending) {
      refreshPending = false;
      void refresh();
    }
  }
}

onMounted(() => {
  void refresh();
  void downloads.refresh();
});
watch([downloads.saved, coverRevision], () => void refresh());
watch(
  () => props.tab,
  () => {
    scanOpen.value = false;
    queueNotice.value = '';
    query.value = '';
  },
);
</script>

<template>
  <section :aria-label="tab === 'local' ? '本地歌曲' : '下载歌曲'">
    <p
      v-if="error && !scanOpen"
      role="alert"
    >
      {{ error }}
    </p>
    <LibraryToolbar :key="tab" v-model="query" :can-play="playable.length > 0"
      :can-search="loaded && !empty" @play="playAll">
      <template v-if="tab === 'local'">
        <button v-if="isAndroid" class="library-toolbar-action" type="button" :disabled="busy" @click="refresh('files')">
          <CirclePlusIcon aria-hidden="true" /> 导入音乐
        </button>
        <DropdownMenuRoot v-else>
          <DropdownMenuTrigger as-child>
            <button
              class="library-toolbar-action"
              type="button"
              :disabled="busy"
            >
              <CirclePlusIcon aria-hidden="true" /> 添加音乐
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              class="music-layer add-menu"
              align="start"
              :side-offset="6"
            >
              <DropdownMenuItem
                data-slot="dropdown-menu-item"
                @select="refresh('files')"
              >
                手动添加
              </DropdownMenuItem>
              <DropdownMenuItem
                data-slot="dropdown-menu-item"
                @select="openScan"
              >
                自动扫描
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
      </template>
    </LibraryToolbar>
    <p v-if="queueNotice" role="status">{{ queueNotice }}</p>
    <p v-if="importNotice" role="status">{{ importNotice }}</p>
    <div v-if="tab === 'local' && empty" class="local-empty">
      <h2>还没有本地歌曲</h2>
      <p>{{ '添加歌曲或文件夹，拾音下载的音乐也会出现在这里。' }}</p>
    </div>
    <template v-if="tab === 'local' && !isAndroid">
      <dialog
        ref="scanDialog"
        class="scan-dialog scrollbar-thin"
        aria-labelledby="scan-title"
        @close="scanOpen = false"
        @cancel="busy && $event.preventDefault()"
      >
        <header class="scan-header">
          <h2 id="scan-title">自动扫描添加</h2>
          <button
            type="button"
            class="scan-close"
            aria-label="关闭"
            :disabled="busy"
            @click="scanDialog?.close()"
          >
            <XIcon aria-hidden="true" />
          </button>
        </header>
        <div class="scan-body">
          <div class="scan-toolbar">
            <p>选择要扫描的音乐文件夹</p>
            <button
              type="button"
              :disabled="busy"
              @click="refresh('choose')"
            >
              添加文件夹
            </button>
          </div>
          <p
            v-if="error"
            role="alert"
          >
            {{ error }}
          </p>
          <div
            class="scan-folders"
            :aria-busy="busy"
          >
            <p
              v-if="!library.directories.length"
              class="scan-empty"
            >
              还没有添加文件夹
            </p>
            <div
              v-for="directory in library.directories"
              :key="directory.id"
              class="directory-row"
            >
              <div class="directory-path">
                <span>{{ directory.path }}</span>
                <small v-if="!directory.available">目录暂不可用</small>
              </div>
              <div class="local-controls">
                <button
                  type="button"
                  :disabled="busy"
                  @click="refresh('refresh', directory.id)"
                >
                  重新扫描
                </button>
                <button
                  type="button"
                  :disabled="busy"
                  @click="refresh('remove', directory.id)"
                >
                  移除
                </button>
              </div>
            </div>
          </div>
          <dl class="scan-rules">
            <dt>扫描范围</dt>
            <dd>所选文件夹及其子文件夹</dd>
            <dt>文件格式</dt>
            <dd>MP3、FLAC</dd>
          </dl>
          <footer class="scan-footer">
            <button
              type="button"
              :disabled="busy"
              @click="scanDialog?.close()"
            >
              完成
            </button>
          </footer>
        </div>
      </dialog>
    </template>
    <p
      v-else-if="empty"
      class="local-empty"
    >
      还没有下载的歌曲
    </p>
    <p
      v-if="query.trim() && !visibleSongs.length"
      class="local-empty"
      role="status"
    >
      没有找到匹配的歌曲
    </p>
    <DesktopSongList
      :songs="renderedSongs"
      @removed="afterRemoval"
      @reconcile="refresh()"
    />
    <div v-if="hasMoreSongs" ref="listEnd" class="local-list-end">
      <button type="button" @click="showMoreSongs">显示更多歌曲</button>
    </div>
  </section>
</template>

<style scoped>
.local-list-end { padding: 12px 0; text-align: center; }
.local-empty {
  min-height: 44vh;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  text-align: center;
  color: var(--app-text-muted);
}
.local-empty h2 {
  font-size: 18px;
  font-weight: 500;
  color: var(--app-text);
  margin: 0;
}
.local-empty p {
  font-size: 13px;
  margin: 0;
}
.local-controls {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.music-layer.add-menu {
  padding: 4px;
  border-radius: 8px;
  min-width: 112px;
}
.add-menu [data-slot='dropdown-menu-item'] {
  font-size: 13px;
  line-height: 1.4;
  padding: 6px 10px;
  border-radius: 5px;
}
.scan-dialog {
  width: min(620px, calc(100vw - 32px));
  max-height: calc(100dvh - 32px);
  box-sizing: border-box;
  padding: 0;
  border: 1px solid var(--app-border-soft);
  border-radius: 12px;
  background: var(--app-surface-raised);
  color: var(--app-text);
}
.scan-dialog::backdrop {
  background: #0006;
}
.scan-header,
.scan-toolbar,
.scan-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.scan-header {
  padding: 13px 18px;
  border-bottom: 1px solid var(--app-border-soft);
}
.scan-header h2 {
  margin: 0;
  font-size: 16px;
  font-weight: 500;
}
.scan-close {
  display: grid;
  place-items: center;
  padding: 5px;
  border-color: transparent;
  background: transparent;
}
.scan-close svg {
  width: 16px;
  height: 16px;
}
.scan-body {
  padding: 16px 18px;
  font-size: 13px;
}
.scan-toolbar p {
  margin: 0;
}
.scan-folders {
  min-height: 140px;
  max-height: min(260px, 32dvh);
  overflow: auto;
  margin-top: 10px;
  padding: 0 12px;
  border-radius: 6px;
  background: var(--app-surface-subtle);
}
.scan-empty {
  padding: 36px 0;
  text-align: center;
  color: var(--app-text-muted);
}
.directory-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
  padding: 8px 0;
  border-bottom: 1px solid var(--app-border-soft);
  overflow-wrap: anywhere;
  font-size: 13px;
}
.directory-path {
  flex: 1 1 220px;
  min-width: 0;
}
.directory-row small {
  display: block;
  color: var(--app-text-muted);
}
.scan-rules {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 5px 12px;
  margin: 14px 0;
}
.scan-rules dt {
  color: var(--app-text-muted);
}
.scan-rules dd {
  margin: 0;
}
.scan-footer {
  justify-content: flex-end;
}
.scan-footer button {
  background: var(--app-selected);
  min-width: 72px;
}
button {
  border: 1px solid var(--app-border-soft);
  border-radius: 7px;
  padding: 7px 11px;
  background: var(--app-surface);
  color: inherit;
  cursor: pointer;
  font-size: 13px;
  white-space: nowrap;
}
button:hover,
button[aria-expanded='true'] {
  background: var(--app-hover);
}
</style>
