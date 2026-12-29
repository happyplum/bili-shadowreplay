<script setup lang="ts">
import { useId } from "vue";

import type { Clip } from "./project";

defineProps<{ scene: Clip["scene"] }>();

const id = useId();
</script>

<template>
  <svg
    class="thumb"
    viewBox="0 0 320 180"
    preserveAspectRatio="xMidYMid slice"
    aria-hidden="true"
  >
    <template v-if="scene === 'dusk'">
      <defs>
        <linearGradient :id="`${id}s`" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stop-color="#2b2a63" />
          <stop offset="0.55" stop-color="#c1588a" />
          <stop offset="1" stop-color="#f6a86a" />
        </linearGradient>
      </defs>
      <rect width="320" height="180" :fill="`url(#${id}s)`" />
      <circle cx="214" cy="104" r="30" fill="#ffd9a0" opacity="0.9" />
      <path d="M0 118 60 82l38 22 52-44 56 50 40-26 74 40v56H0z" fill="#5a2f6b" />
      <path d="M0 140 72 108l50 24 70-36 62 34 66-20v70H0z" fill="#3a1f4f" />
      <path d="M0 160 90 140l80 14 70-12 80 16v22H0z" fill="#1f1233" />
    </template>

    <template v-else-if="scene === 'sea'">
      <defs>
        <linearGradient :id="`${id}s`" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stop-color="#8fd3ff" />
          <stop offset="0.6" stop-color="#d8f1ff" />
          <stop offset="0.6" stop-color="#2b8bd6" />
          <stop offset="1" stop-color="#11508f" />
        </linearGradient>
      </defs>
      <rect width="320" height="180" :fill="`url(#${id}s)`" />
      <circle cx="80" cy="50" r="18" fill="#fff8d6" />
      <path d="M180 108h120l-22 10H196z" fill="#f7f7f2" />
      <path d="M236 108V66l30 42z" fill="#ffffff" />
      <g stroke="#ffffff" stroke-opacity="0.35" stroke-width="2" fill="none">
        <path d="M20 132q20-6 40 0t40 0" /><path d="M150 150q20-6 40 0t40 0" />
        <path d="M60 166q20-6 40 0t40 0" />
      </g>
    </template>

    <template v-else>
      <defs>
        <linearGradient :id="`${id}s`" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stop-color="#c8f0d4" />
          <stop offset="1" stop-color="#7fc79a" />
        </linearGradient>
      </defs>
      <rect width="320" height="180" :fill="`url(#${id}s)`" />
      <path d="M0 120q80-40 160-10t160-20v90H0z" fill="#4c9a6a" />
      <g fill="#2f6d4a">
        <path d="M40 130 58 80l18 50z" /><path d="M70 136 92 70l22 66z" />
        <path d="M228 120 248 66l20 54z" /><path d="M262 128 280 82l18 46z" />
      </g>
      <path d="M0 150q90-20 170 4t150-6v32H0z" fill="#2b5c40" />
    </template>
  </svg>
</template>

<style scoped>
.thumb {
  display: block;
  width: 100%;
  height: 100%;
}

</style>
