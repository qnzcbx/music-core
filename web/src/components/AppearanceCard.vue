<script setup lang="ts">
defineProps<{ name: string; label: string; selected: boolean }>();
defineEmits<{ select: [] }>();
</script>

<template>
  <label class="appearance-card">
    <input class="sr-only" type="radio" :name="name" :checked="selected" @change="$emit('select')" />
    <span class="appearance-preview" aria-hidden="true">
      <slot />
      <span v-if="selected" class="appearance-check">✓</span>
    </span>
    <span class="appearance-label">{{ label }}</span>
  </label>
</template>

<style scoped>
.appearance-card {
  display: grid;
  gap: var(--appearance-card-gap, 8px);
  min-width: 0;
  cursor: pointer;
}
.appearance-preview {
  position: relative;
  display: block;
  overflow: hidden;
  aspect-ratio: var(--appearance-preview-ratio, 16 / 10);
  border: 1px solid var(--app-border-soft);
  border-radius: var(--appearance-card-radius, 8px);
  transition: border-color 140ms ease;
}
.appearance-card:hover .appearance-preview { border-color: var(--app-border-strong); }
.appearance-card:has(input:checked) .appearance-preview { border-color: var(--app-text); }
.appearance-card:has(input:focus-visible) .appearance-preview {
  outline: 2px solid var(--app-focus);
  outline-offset: 3px;
}
.appearance-check {
  position: absolute;
  inset: 7px 7px auto auto;
  display: grid;
  place-items: center;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  background: var(--app-text);
  color: var(--app-bg);
  font: 600 11px/1 sans-serif;
}
.appearance-label {
  font-size: var(--appearance-card-font-size, 13px);
  line-height: 1.5;
}
</style>
