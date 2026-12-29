<script setup lang="ts">
import { reactive, ref } from "vue";
import Icon from "../Icon.vue";
import MainWindow from "../MainWindow.vue";
import Pointer from "../Pointer.vue";
import Thumb from "../Thumb.vue";
import { MATERIALS } from "../project";
import { useScene } from "../scene";

const props = defineProps<{ active: boolean }>();
const emit = defineEmits<{ start: [duration: number]; done: [] }>();
const root = ref<HTMLElement | null>(null);
const el = (name: string) => root.value?.querySelector(`[data-ref="${name}"]`);
const state = reactive({ dialog: false, importing: false, count: 1 });

const { pointer } = useScene({
  active: () => props.active,
  root,
  reset() {
    state.dialog = false;
    state.importing = false;
    state.count = 1;
  },
  async run(s) {
    await s.wait(600);
    await s.click(el("import"));
    state.dialog = true;
    await s.wait(550);
    await s.click(el("choose"));
    state.importing = true;
    await s.wait(1400);
    state.dialog = false;
    state.count = MATERIALS.length;
    await s.wait(500);
    await s.click(el("create"));
    await s.wait(320);
  },
  onStart: (duration) => emit("start", duration),
  onDone: () => emit("done"),
});
</script>

<template>
  <div ref="root" class="m-root m-follow library">
    <MainWindow page="素材">
      <template #actions>
        <span class="m-btn sm">打开素材目录</span>
        <span class="m-btn sm primary" data-ref="import">
          <Icon name="upload" :size="14" />导入视频
        </span>
      </template>
      <div class="toolbar">
        <span class="m-input"><Icon name="search" :size="14" />搜索标题、文件名或备注</span>
        <span>排序</span>
        <span class="m-btn sm">文件名</span>
        <span>时长</span>
        <span>大小</span>
        <span>创建时间</span>
      </div>
      <div class="m-card table">
        <div class="row heading">
          <span class="m-check" />
          <span>素材</span>
          <span>备注</span>
          <span>时长</span>
          <span>大小</span>
          <span>创建时间</span>
          <span>操作</span>
        </div>
        <TransitionGroup name="m-fade">
          <div v-for="(item, index) in MATERIALS.slice(0, state.count)" :key="item.label" class="row">
            <span class="m-check" />
            <span class="material">
              <span class="thumb"><Thumb :scene="item.scene" /></span>
              <b>{{ item.label }}</b>
            </span>
            <span>{{ item.note }}</span>
            <span class="num">00:{{ item.length }}</span>
            <span class="num">{{ [68, 62, 54][index] }} MB</span>
            <span class="num">05-16 19:0{{ index }}</span>
            <span class="actions">
              <Icon name="play" />
              <span class="m-btn sm ghost icon" :data-ref="index === 0 ? 'create' : undefined"><Icon name="clapperboard" /></span>
              <Icon name="upload" />
              <Icon name="pen" />
              <Icon name="trash-2" />
            </span>
          </div>
        </TransitionGroup>
      </div>
    </MainWindow>
    <Transition name="m-fade">
      <div v-if="state.dialog" class="m-backdrop">
        <div class="m-modal dialog">
          <div class="m-modal-header"><b>导入外部视频</b><Icon name="x" /></div>
          <div class="m-modal-body selection">
            <template v-if="state.importing">
              <Icon name="loader-circle" class="m-spin" :size="30" />
              <b>批量导入进行中...</b>
              <span>正在导入第 2 个文件 · 03 海岸.mp4</span>
            </template>
            <template v-else>
              <Icon name="film" :size="30" />
              <b>选择多个视频后将直接批量导入。</b>
              <span class="m-btn primary" data-ref="choose">选择文件</span>
            </template>
          </div>
        </div>
      </div>
    </Transition>
    <Pointer :pointer="pointer" />
  </div>
</template>

<style scoped>
.library { width: 100%; height: 100%; }
.toolbar, .material, .actions { display: flex; align-items: center; gap: 10px; }
.toolbar { gap: 18px; margin: 20px 24px; color: var(--muted); }
.toolbar .m-input { width: 260px; margin-right: auto; }
.table { margin: 0 24px; overflow: hidden; }
.row {
  display: grid;
  grid-template-columns: 20px 2fr 1fr 60px 70px 115px 144px;
  align-items: center;
  gap: 12px;
  border-top: 1px solid var(--line);
  padding: 12px 16px;
}
.heading { color: var(--muted); background: var(--control); border: 0; }
.thumb { width: 90px; height: 52px; border-radius: 5px; overflow: hidden; }
.actions { color: var(--fg-2); }
.dialog { width: 420px; }
.selection { display: grid; place-items: center; gap: 20px; height: 240px; align-content: center; }
</style>
