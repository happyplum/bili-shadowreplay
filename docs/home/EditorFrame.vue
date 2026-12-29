<script setup lang="ts">
import { computed } from "vue";
import Icon from "./Icon.vue";
import Thumb from "./Thumb.vue";
import { MATERIALS, type Clip } from "./project";

const props = defineProps<{
  clips: Clip[];
  time: number;
  playing: boolean;
  /** Writing the video after 导出设置 was confirmed. */
  exporting?: boolean;
  /** Where a material being dragged over the main track would go, in seconds. */
  dropAt?: number | null;
  /** Materials in the bin that are already on the timeline. */
  used?: number[];
}>();

/** Seconds shown across the timeline. */
const VIEW = 150;
const at = (seconds: number) => `${(seconds / VIEW) * 100}%`;
const pad = (n: number) => String(Math.floor(n)).padStart(2, "0");
const timecode = (s: number) => `${pad(s / 60)}:${pad(s % 60)}.${pad((s % 1) * 100)}`;
/** Like the app's `formatTimecode`: m:ss.s */
const dropTimecode = (s: number) => `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, "0")}`;

const duration = computed(() =>
  props.clips.reduce((end, clip) => Math.max(end, clip.start + clip.length), 0),
);
const current = computed(
  () => props.clips.find((clip) => props.time >= clip.start && props.time < clip.start + clip.length) ?? props.clips[0],
);
</script>

<template>
  <div class="editor">
    <header class="titlebar">
      <span class="title-input">山海之间 · 周末徒步</span>
      <span class="save-state">已保存</span>
      <span class="actions">
        <span class="icon-button"><Icon name="undo-2" :size="16" /></span>
        <span class="icon-button"><Icon name="redo-2" :size="16" /></span>
        <span class="icon-button"><Icon name="circle-help" :size="16" /></span>
        <span class="icon-button"><Icon name="list-checks" :size="16" /></span>
        <span class="divider" />
        <span class="tb-button" data-ref="upload"><Icon name="upload" :size="14" />投稿</span>
        <span class="tb-button primary" :class="{ busy: exporting }" data-ref="export">
          <Icon :name="exporting ? 'loader-circle' : 'download'" :size="14" />{{ exporting ? "导出中" : "导出" }}
        </span>
      </span>
    </header>

    <div class="body">
      <aside class="bin">
        <div class="bin-head">
          <h2>素材库</h2>
          <span class="search"><Icon name="search" :size="13" />搜索素材</span>
        </div>
        <div class="bin-list">
          <div
            v-for="(item, index) in MATERIALS"
            :key="item.label"
            class="item"
            :data-ref="`bin-${index}`"
            :class="{ used: used?.includes(index) }"
          >
            <span class="bin-thumb">
              <Thumb :scene="item.scene" />
              <span class="length num">00:{{ pad(item.length) }}</span>
            </span>
            <span class="meta">
              <span class="name">{{ item.label }}</span>
              <span class="note">{{ item.note }}</span>
            </span>
            <span class="add"><Icon name="plus" :size="14" /></span>
          </div>
        </div>
      </aside>

      <div class="center">
        <div class="preview">
          <div class="frame">
            <Thumb v-if="current" :scene="current.scene" />
            <div v-else class="empty">
              <Icon name="film" :size="32" />从左侧素材库添加素材开始剪辑
            </div>
          </div>
        </div>
      </div>
    </div>

    <div class="transport">
      <span class="group">
        <span class="icon-button"><Icon name="scissors" :size="16" />分割</span>
        <span class="icon-button"><Icon name="trash-2" :size="16" />删除</span>
      </span>
      <span class="group center-group">
        <span class="play-button" data-ref="play"><Icon :name="playing ? 'pause' : 'play'" :size="16" /></span>
        <span class="clock num">{{ timecode(time) }} / {{ timecode(duration) }}</span>
      </span>
      <span class="group end">
        <span class="zoom-label">缩放</span>
        <span class="range"><i /></span>
        <Icon name="volume-2" :size="16" />
        <span class="range short"><i /></span>
      </span>
    </div>

    <div class="range-actions">
      <b>入点 / 出点</b>
      <span class="tb-button">设入点</span>
      <span class="tb-button">设出点</span>
      <span class="tb-button">快速切片</span>
      <span class="tb-button">导出为素材</span>
    </div>
    <div class="timeline">
      <div class="labels">
        <div class="label ruler-label">时间</div>
        <div class="label main">
          <Icon name="film" :size="14" class="c-violet" />
          <span class="stack">视频<small>主轨</small></span>
        </div>
      </div>
      <div class="tracks" data-ref="tracks">
        <div class="ruler num">
          <span v-for="k in 6" :key="k" :style="{ left: at((k - 1) * 30) }">{{ pad(((k - 1) * 30) / 60) }}:{{ pad(((k - 1) * 30) % 60) }}</span>
        </div>
        <div class="track main" data-ref="main-track">
          <TransitionGroup name="m-pop">
            <span
              v-for="clip in clips"
              :key="clip.label"
              class="clip"
              :style="{ left: at(clip.start), width: at(clip.length) }"
            >
              <span class="clip-head"><span class="clip-name">{{ clip.label }}</span><span class="num">00:{{ pad(clip.length) }}</span></span>
              <span class="wave" />
            </span>
          </TransitionGroup>
          <span class="drop-slot" :style="{ left: at(duration) }" data-ref="drop" />
          <span v-if="dropAt != null" class="insert-marker" :style="{ left: at(Math.min(dropAt, duration)) }">
            <span class="drop-label">
              添加到主轨 · {{ dropTimecode(Math.min(dropAt, duration)) }}
            </span>
          </span>
        </div>
        <span class="playhead" :class="{ moving: playing }" :style="{ left: at(time) }" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.editor {
  display: flex;
  width: 100%;
  height: 100%;
  flex-direction: column;
  background: #1c1c1e;
  color: #fff;
}

.titlebar {
  display: flex;
  height: 40px;
  flex-shrink: 0;
  align-items: center;
  gap: 8px;
  border-bottom: 1px solid #222a35;
  background: #0e1219;
  padding: 0 12px 0 84px;
}

.title-input {
  border-radius: 7px;
  padding: 3px 8px;
  font-size: 13px;
  font-weight: 500;
  color: #e5e7eb;
}

.save-state {
  font-size: 11px;
  color: #6b7280;
}

.actions {
  display: flex;
  align-items: center;
  gap: 4px;
  margin-left: auto;
}

.icon-button {
  display: inline-flex;
  height: 28px;
  min-width: 28px;
  align-items: center;
  justify-content: center;
  gap: 4px;
  border-radius: 7px;
  padding: 0 6px;
  font-size: 11px;
  color: #c4cfdd;
}

.divider {
  width: 1px;
  height: 16px;
  margin: 0 4px;
  background: #2b3340;
}

.tb-button {
  display: inline-flex;
  height: 28px;
  align-items: center;
  gap: 6px;
  border: 1px solid #344052;
  border-radius: 7px;
  background: #202733;
  padding: 0 11px;
  font-size: 12px;
  font-weight: 500;
  color: #dce5f3;
  transition: all 200ms ease;
}

.tb-button.primary {
  border-color: transparent;
  background: #0a84ff;
  color: #fff;
}

.tb-button.busy {
  opacity: 0.5;
}

.tb-button.busy :deep(svg) {
  animation: spin 1s linear infinite;
}

.body {
  display: flex;
  min-height: 0;
  flex: 1;
}

.bin {
  display: flex;
  width: 232px;
  flex-shrink: 0;
  flex-direction: column;
  border-right: 1px solid #222a35;
  background: #171c25;
}

.bin-head {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 12px 8px;
}

.bin-head h2 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: #e9eef8;
}

.search {
  display: flex;
  height: 28px;
  align-items: center;
  gap: 6px;
  border: 1px solid #293442;
  border-radius: 7px;
  background: #0d1118;
  padding: 0 8px;
  font-size: 11px;
  color: #6f7b8d;
}

.bin-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 0 6px;
}

.item {
  display: flex;
  align-items: center;
  gap: 8px;
  border-radius: 8px;
  padding: 5px 6px;
  transition: background-color 200ms ease;
}

.item.used .name::after {
  margin-left: 4px;
  color: #8b5cf6;
  content: "●";
  font-size: 7px;
  vertical-align: 2px;
}

.bin-thumb {
  position: relative;
  width: 64px;
  height: 36px;
  flex-shrink: 0;
  overflow: hidden;
  border-radius: 5px;
}

.length {
  position: absolute;
  right: 2px;
  bottom: 2px;
  border-radius: 3px;
  background: rgb(0 0 0 / 60%);
  padding: 0 3px;
  font-size: 9px;
  color: #fff;
}

.meta {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
}

.name {
  overflow: hidden;
  font-size: 11px;
  color: #dce5f3;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.note {
  font-size: 10px;
  color: #6f7b8d;
}

.add {
  display: flex;
  width: 22px;
  height: 22px;
  align-items: center;
  justify-content: center;
  border-radius: 6px;
  color: #8c98aa;
}

.center {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
}

.preview {
  display: flex;
  min-height: 0;
  flex: 1;
  align-items: center;
  justify-content: center;
  background: #000;
  padding: 12px;
}

.frame {
  position: relative;
  height: 100%;
  aspect-ratio: 16 / 9;
  max-width: 100%;
  overflow: hidden;
  background: #000;
}

.empty {
  display: flex;
  height: 100%;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  font-size: 12px;
  color: #6b7280;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

.transport {
  display: grid;
  height: 40px;
  flex-shrink: 0;
  grid-template-columns: 1fr auto 1fr;
  align-items: center;
  border-top: 1px solid #222a35;
  background: #1c1c1e;
  padding: 0 10px;
}

.group {
  display: flex;
  align-items: center;
  gap: 4px;
  color: #c4cfdd;
}

.center-group {
  gap: 12px;
}

.end {
  justify-content: flex-end;
  gap: 8px;
}

.play-button {
  display: flex;
  width: 30px;
  height: 30px;
  align-items: center;
  justify-content: center;
  border-radius: 50%;
  background: #fff;
  color: #111;
}

.clock {
  font-size: 12px;
  color: #d1d5db;
}

.zoom-label {
  font-size: 11px;
  color: #9ca3af;
}

.range {
  position: relative;
  width: 112px;
  height: 4px;
  border-radius: 2px;
  background: #3a3a3c;
}

.range.short {
  width: 80px;
}

.range i {
  position: absolute;
  inset: 0 55% 0 0;
  border-radius: 2px;
  background: #0a84ff;
}

.range-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  border-top: 1px solid #222a35;
  background: #171c25;
  font-size: 12px;
}

.timeline {
  display: flex;
  height: 104px;
  flex-shrink: 0;
  border-top: 1px solid #222a35;
  background: #1c1c1e;
}

.labels {
  width: 84px;
  flex-shrink: 0;
  background: #242426;
  font-size: 11px;
  color: #9ca3af;
}

.label {
  display: flex;
  height: 34px;
  align-items: center;
  gap: 8px;
  border-bottom: 1px solid rgb(31 41 55 / 70%);
  padding: 0 12px;
  white-space: nowrap;
}

.label.ruler-label {
  height: 22px;
  font-size: 10px;
}

.label.main {
  height: 70px;
  background: rgb(139 92 246 / 8%);
}

.stack {
  display: flex;
  flex-direction: column;
  line-height: 1.2;
}

.stack small {
  font-size: 10px;
  color: #a78bfa;
}

.c-violet {
  color: #8b5cf6;
}

.tracks {
  position: relative;
  flex: 1;
  overflow: hidden;
}

.ruler {
  position: relative;
  height: 22px;
  border-bottom: 1px solid rgb(31 41 55 / 70%);
  font-size: 9px;
  color: #6b7280;
}

.ruler span {
  position: absolute;
  top: 5px;
  padding-left: 4px;
  border-left: 1px solid #3a3a3c;
}

.track {
  position: relative;
  height: 34px;
  border-bottom: 1px solid rgb(31 41 55 / 70%);
}

.track.main {
  height: 70px;
  background: rgb(139 92 246 / 5%);
}

.clip {
  position: absolute;
  top: 4px;
  bottom: 4px;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border: 1px solid rgb(139 92 246 / 50%);
  border-radius: 6px;
  background: rgb(139 92 246 / 15%);
}

.clip-head {
  display: flex;
  height: 22px;
  flex-shrink: 0;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  background: rgb(139 92 246 / 20%);
  padding: 0 6px;
  font-size: 11px;
  color: #ede9fe;
  white-space: nowrap;
}

.clip-name {
  overflow: hidden;
  text-overflow: ellipsis;
}

.wave {
  flex: 1;
  margin: 4px;
  background: repeating-linear-gradient(
    90deg,
    rgb(196 181 253 / 55%) 0 1px,
    transparent 1px 3px
  );
  mask-image: linear-gradient(
    180deg,
    transparent 10%,
    #000 40%,
    #000 60%,
    transparent 90%
  );
  opacity: 0.8;
}

.drop-slot {
  position: absolute;
  top: 4px;
  bottom: 4px;
  width: 30%;
}

.insert-marker {
  position: absolute;
  top: 0;
  bottom: 0;
  z-index: 30;
  width: 2px;
  margin-left: -1px;
  background: #fbbf24;
}

.drop-label {
  position: absolute;
  top: -20px;
  border-radius: 3px;
  background: #0a84ff;
  padding: 2px 5px;
  font-size: 10px;
  color: #fff;
  white-space: nowrap;
}

.playhead {
  position: absolute;
  top: 0;
  bottom: 0;
  z-index: 20;
  width: 1px;
  background: #ff453a;
  transition: left 250ms linear;
}

.playhead::before {
  position: absolute;
  top: 0;
  left: -5px;
  width: 11px;
  height: 11px;
  border-radius: 0 0 3px 3px;
  background: #ff453a;
  content: "";
}

.playhead.moving {
  transition: left 250ms linear;
}
</style>
