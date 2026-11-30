<script setup lang="ts">
import type { ThemeMode } from '../appearance/theme';

defineProps<{ mode: ThemeMode }>();
</script>

<template>
  <span class="theme-preview">
    <svg
      v-for="palette in mode === 'system' ? (['light', 'dark'] as const) : [mode]"
      :key="palette"
      :class="[palette, { split: mode === 'system' && palette === 'dark' }]"
      viewBox="0 0 160 100"
      aria-hidden="true"
    >
      <path d="M0 0h160v100H0z" fill="var(--preview-bg)" />
      <path d="M0 0h32v100H0z" fill="var(--preview-sidebar)" />
      <path d="M32 0v100" stroke="var(--preview-edge)" />
      <rect x="10" y="12" width="12" height="12" rx="4" fill="var(--preview-text)" opacity=".75" />
      <path d="M12 39h8m-8 13h8m-8 13h8" stroke="var(--preview-muted)" stroke-width="2.5" stroke-linecap="round" />
      <rect x="44" y="12" width="76" height="12" rx="5" fill="var(--preview-input)" />
      <circle cx="51" cy="18" r="2.2" fill="none" stroke="var(--preview-muted)" />
      <path d="m53 20 1.5 1.5" stroke="var(--preview-muted)" stroke-linecap="round" />
      <path d="M44 35h35" stroke="var(--preview-text)" stroke-width="3" stroke-linecap="round" />
      <rect x="44" y="45" width="48" height="25" rx="4" fill="var(--preview-surface)" />
      <rect x="99" y="45" width="48" height="25" rx="4" fill="var(--preview-surface)" />
      <path d="M50 53h23m-23 6h13m55-6h23m-23 6h13M44 81h57m-57 8h37" stroke="var(--preview-muted)" stroke-width="2" stroke-linecap="round" opacity=".66" />
    </svg>
  </span>
</template>

<style scoped>
.theme-preview, svg { position: absolute; inset: 0; width: 100%; height: 100%; }
/* 固定使用两套主题的界面颜色，预览随自身模式显示。 */
.light {
  --preview-bg: #f6f6f6;
  --preview-sidebar: #f0f0f0;
  --preview-input: #e3e3e3;
  --preview-surface: #ededed;
  --preview-edge: #d8d8d8;
  --preview-text: #111111;
  --preview-muted: #717171;
}
.dark {
  --preview-bg: #171717;
  --preview-sidebar: #111111;
  --preview-input: #292929;
  --preview-surface: #242424;
  --preview-edge: #383838;
  --preview-text: #ececec;
  --preview-muted: #a3a3a3;
}
.split { clip-path: inset(0 0 0 50%); }
</style>
