<script setup lang="ts">
import Icon from "./Icon.vue";

defineProps<{ interpolate?: boolean }>();

const fields = [
  ["分辨率", "使用原分辨率"],
  ["编码格式", "H.265 (HEVC)"],
  ["编码偏好", "速度优先"],
  ["视频码率", "10 Mbps"],
];
</script>

<template>
  <div class="fields">
    <span v-for="[label, value] in fields" :key="label" class="field">
      <span class="m-label">{{ label }}</span>
      <span class="m-input select">{{ value }}<Icon name="chevron-down" :size="14" /></span>
    </span>
    <span v-if="interpolate" class="field">
      <span class="m-label">补帧引擎</span>
      <span class="m-input select">CPU（默认）<Icon name="chevron-down" :size="14" /></span>
    </span>
  </div>
</template>

<style scoped>
.fields { display: grid; gap: 12px; }
.field { display: grid; grid-template-columns: 76px 1fr; align-items: center; }
</style>
