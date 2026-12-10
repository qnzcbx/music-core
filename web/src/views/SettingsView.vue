<script setup lang="ts">
import { bridge, isNativeHost, supportsDownloads } from '../platform/native';
import { nativeCapabilities } from '../platform/window';
import { useHomeBackground } from '../features/home/background';
import { inject, ref, onUnmounted, watch } from 'vue';
import { APPEARANCE, type Appearance } from '../appearance/theme';
import { useCoreClient } from '../composables/useCoreClient';
import { usePlayerVisuals } from '../composables/usePlayerTransition';
import DownloadSettings from '../components/DownloadSettings.vue';
import SearchBar from '../components/SearchBar.vue';
import PlayerLayoutSelector from '../components/PlayerLayoutSelector.vue';
import AppearanceCard from '../components/AppearanceCard.vue';
import ThemePreview from '../components/ThemePreview.vue';
import inkLight from '../assets/appearance/home-ink-light.webp';
import inkDark from '../assets/appearance/home-ink-dark.webp';
import voiceLight from '../assets/appearance/home-voice-light.webp';
import voiceDark from '../assets/appearance/home-voice-dark.webp';

const themes = [
  ['light', '浅色'],
  ['dark', '深色'],
  ['system', '跟随系统'],
] as const;
const homePreviews = [
  { id: 'ink', label: '墨息', light: inkLight, dark: inkDark },
  { id: 'voice', label: '弦外之音', light: voiceLight, dark: voiceDark },
] as const;
const { background: homeBackground, selectBackground: selectHomeBackground } = useHomeBackground();
type CloseAction = 'tray' | 'exit';
const closeAction = ref<CloseAction>('tray');
let savedCloseAction = closeAction.value;
const closeActionError = ref('');
const closeActionPending = ref(false);
async function setCloseAction(action?: CloseAction) {
  if (!bridge || closeActionPending.value) return;
  closeActionPending.value = true;
  closeActionError.value = '';
  try {
    savedCloseAction = await bridge.core.invoke<CloseAction>('desktop_close_action', { action });
  } catch {
    closeActionError.value = action ? '无法保存关闭窗口设置' : '无法读取关闭窗口设置';
  } finally {
    closeAction.value = savedCloseAction;
    closeActionPending.value = false;
  }
}
watch(() => nativeCapabilities.value?.tray, (available) => {
  if (available) void setCloseAction();
}, { immediate: true });

const appearance = inject<Appearance>(APPEARANCE)!;
const mode = ref(appearance.mode);
const effectiveTheme = ref(appearance.effective);
onUnmounted(
  appearance.subscribe(() => {
    mode.value = appearance.mode;
    effectiveTheme.value = appearance.effective;
  }),
);
const {
  searchState: { sources, providers },
} = useCoreClient();
const {
  layout,
  lyricAlignments,
  selectLayout,
  selectLyricAlignment,
  phase,
  backgroundModes,
  selectBackground,
  ringPreset,
  selectRingPreset,
} = usePlayerVisuals();
</script>

<template>
  <section class="settings-view">
    <h1 class="page-title">设置</h1>
    <section v-if="nativeCapabilities?.tray">
      <h2>关闭窗口时</h2>
      <fieldset aria-label="关闭窗口时" :disabled="closeActionPending">
        <label
          v-for="choice in [['tray', '隐藏到系统托盘'], ['exit', '退出拾音']] as const"
          :key="choice[0]"
        >
          <input
            type="radio"
            name="desktop-close-action"
            v-model="closeAction"
            :value="choice[0]"
            @change="setCloseAction(choice[0])"
          />
          {{ choice[1] }}
        </label>
      </fieldset>
      <p v-if="closeActionError" role="alert">{{ closeActionError }}</p>
    </section>
    <section class="appearance-settings" aria-labelledby="appearance-heading">
      <h2 id="appearance-heading">外观</h2>
      <h3 id="theme-heading">主题</h3>
      <div class="appearance-grid theme-grid" role="radiogroup" aria-labelledby="theme-heading">
        <AppearanceCard
          v-for="[id, label] in themes"
          :key="id"
          name="settings-theme"
          :label="label"
          :selected="mode === id"
          @select="appearance.select(id)"
        >
          <ThemePreview :mode="id" />
        </AppearanceCard>
      </div>
      <h3 id="home-background-heading">首页背景</h3>
      <div class="appearance-grid home-grid" role="radiogroup" aria-labelledby="home-background-heading">
        <AppearanceCard
          v-for="preview in homePreviews"
          :key="preview.id"
          name="home-background"
          :label="preview.label"
          :selected="homeBackground === preview.id"
          @select="selectHomeBackground(preview.id)"
        >
          <img :src="preview[effectiveTheme]" alt="" width="640" height="360" decoding="async" />
        </AppearanceCard>
      </div>
      <h3>播放器样式</h3>
      <PlayerLayoutSelector
        inline
        :layout="layout"
        :alignments="lyricAlignments"
        :backgrounds="backgroundModes"
        :ring-preset="ringPreset"
        @background="selectBackground"
        @ring="selectRingPreset"
        :transitioning="phase !== 'idle'"
        @select="selectLayout"
        @align="selectLyricAlignment"
      />
    </section>

    <section v-if="supportsDownloads || nativeCapabilities?.mediaCache">
      <h2>{{ isNativeHost ? (supportsDownloads ? '下载与缓存' : '缓存') : '下载' }}</h2>
      <DownloadSettings />
    </section>
    <section>
      <h2>音乐来源</h2>
      <SearchBar
        v-model:sources="sources"
        :providers="providers"
      />
    </section>
  </section>
</template>

<style scoped>
.settings-view {
  min-width: 0;
  max-width: 780px;
  margin: 0;
  padding-bottom: 20px;
  text-align: left;
  --app-accent: var(--app-text);
  --app-link: var(--app-text);
  --app-focus: var(--app-text);
  --app-selected: color-mix(in srgb, var(--app-text) 9%, var(--app-surface-raised));
  --app-hover: color-mix(in srgb, var(--app-text) 5%, var(--app-surface-raised));
}
h1 {
  font-size: 26px;
  font-weight: 500;
  margin: 0 0 26px;
}
section > section {
  padding: 22px 0;
  border-top: 1px solid var(--app-border-soft);
}
h2 {
  font-size: 15px;
  margin: 0 0 16px;
}
fieldset {
  display: flex;
  gap: 12px;
  flex-wrap: wrap;
  border: 0;
  padding: 0;
  margin: 0 0 20px;
}
fieldset label {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-height: 36px;
  font-size: 13px;
}
fieldset > label {
  padding: 4px 12px;
  border: 1px solid var(--app-border-soft);
  border-radius: 8px;
  background: var(--app-surface-raised);
  cursor: pointer;
}
fieldset > label:has(input:checked) {
  background: var(--app-selected);
  border-color: var(--app-border-strong);
}
input {
  accent-color: var(--app-accent);
}
.settings-view :deep(input) {
  accent-color: var(--app-text);
}
p {
  font-size: 12px;
  line-height: 1.9;
  color: var(--app-text-muted);
  max-width: 600px;
}
h3 {
  font-size: 13px;
  font-weight: 500;
  margin: 22px 0 12px;
}
.appearance-settings {
  --appearance-card-radius: var(--app-radius-small);
  --appearance-card-font-size: 13px;
  --appearance-card-gap: 8px;
}
.appearance-settings h3 { margin: 24px 0 12px; }
.appearance-settings h2 + h3 { margin-top: 0; }
.appearance-grid {
  display: grid;
  gap: 12px;
  grid-template-columns: repeat(auto-fit, minmax(min(var(--card-min), 100%), 1fr));
}
.theme-grid {
  --card-min: 98px;
  max-width: 450px;
}
.theme-grid :deep(.appearance-card) { max-width: 142px; }
.home-grid {
  --card-min: 140px;
  --appearance-preview-ratio: 16 / 9;
  max-width: 564px;
}
.home-grid :deep(.appearance-card) { max-width: 276px; }
.home-grid img { display: block; width: 100%; height: 100%; object-fit: cover; }
.appearance-settings :deep(.layout-inline) {
  padding: 0;
  border-top: 0;
}
.appearance-settings :deep(.layout-inline .layout-grid) {
  grid-template-columns: repeat(auto-fit, minmax(min(132px, 100%), 1fr));
  gap: 12px;
}
.appearance-settings :deep(.layout-inline .layout-select .layout-preview) {
  border-color: var(--app-border-soft);
  border-radius: var(--appearance-card-radius);
  transition: border-color 140ms ease;
}
.appearance-settings :deep(.layout-inline .layout-card:hover .layout-select .layout-preview) {
  border-color: var(--app-border-strong);
}
.appearance-settings :deep(.layout-inline .layout-select[aria-pressed='true'] .layout-preview) {
  border-color: var(--app-text);
}
.appearance-settings :deep(.layout-inline .layout-select .preview-check) {
  width: 18px;
  height: 18px;
  background: var(--app-text);
  color: var(--app-bg);
  font: 600 11px/1 sans-serif;
}
.appearance-settings :deep(.layout-inline .layout-name) {
  padding-top: var(--appearance-card-gap);
  font-size: var(--appearance-card-font-size);
}
</style>
