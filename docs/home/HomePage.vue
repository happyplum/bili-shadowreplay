<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, type Component } from "vue";
import Icon from "./Icon.vue";
import SceneMaterials from "./scenes/SceneMaterials.vue";
import SceneEditor from "./scenes/SceneEditor.vue";
import SceneUpload from "./scenes/SceneUpload.vue";
import "./mock.css";

const RELEASES = "https://github.com/powerlive-io/bili-shadowreplay/releases";
const REPO = "https://github.com/powerlive-io/bili-shadowreplay";

/** The workflow, in order: each step plays its own scripted window. */
const steps: { title: string; text: string; scene: Component }[] = [
  {
    title: "导入素材",
    text: "一次选入多段本地录像。可以先预览，再选择一段或多段素材进入剪辑器。",
    scene: SceneMaterials,
  },
  {
    title: "切片编辑与补帧",
    text: "在主轨上拼接素材，回放剪切点。需要更流畅的画面时，打开补帧并导出 MP4。",
    scene: SceneEditor,
  },
  {
    title: "投稿到 B 站",
    text: "在切片窗口选择账号，核对封面和投稿信息。视频生成和上传进度随时可查。",
    scene: SceneUpload,
  },
];

const current = ref(0);
const runs = ref(0);
const progress = ref({ step: -1, duration: 0 });
const inView = ref(false);
/** Browsers throttle timers in hidden tabs, so the demo waits for the tab to come back. */
const pageVisible = ref(true);
const playing = computed(() => inView.value && pageVisible.value);
/** After the visitor picks a step, stop moving on by ourselves. */
const autoplay = ref(true);

let advanceTimer: ReturnType<typeof setTimeout> | undefined;

function select(index: number) {
  clearTimeout(advanceTimer);
  autoplay.value = false;
  if (index === current.value) runs.value++;
  current.value = index;
}

function onStart(index: number, duration: number) {
  progress.value = { step: -1, duration: 0 };
  // Restart the bar's transition on the next frame.
  requestAnimationFrame(() =>
    requestAnimationFrame(() => (progress.value = { step: index, duration })),
  );
}

function onDone(index: number) {
  if (!autoplay.value || index !== current.value) return;
  advanceTimer = setTimeout(() => {
    if (autoplay.value && playing.value) current.value = (current.value + 1) % steps.length;
  }, 1400);
}

function onKeydown(event: KeyboardEvent) {
  const delta = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
  if (!delta) return;
  event.preventDefault();
  const next = (current.value + delta + steps.length) % steps.length;
  select(next);
  (event.currentTarget as HTMLElement)
    .querySelectorAll<HTMLElement>("[role=tab]")
    [next]?.focus();
}

// The demo windows are drawn at a fixed size and scaled to fit.
const DESIGN_WIDTH = 1120;
const DESIGN_HEIGHT = 680;
const stage = ref<HTMLElement | null>(null);
// Until the first measurement the canvas stays hidden; the stage's own size comes from CSS.
const scale = ref(0);
const canvasStyle = computed(() => ({
  width: `${DESIGN_WIDTH}px`,
  height: `${DESIGN_HEIGHT}px`,
  transform: `scale(${scale.value})`,
}));

let resizeObserver: ResizeObserver | undefined;
let intersectionObserver: IntersectionObserver | undefined;

function onVisibilityChange() {
  pageVisible.value = document.visibilityState === "visible";
  if (pageVisible.value) runs.value++;
}

onMounted(() => {
  document.addEventListener("visibilitychange", onVisibilityChange);
  pageVisible.value = document.visibilityState === "visible";
  if (!stage.value) return;
  resizeObserver = new ResizeObserver(([entry]) => {
    scale.value = entry.contentRect.width / DESIGN_WIDTH;
  });
  resizeObserver.observe(stage.value);
  intersectionObserver = new IntersectionObserver(
    ([entry]) => {
      const wasInView = inView.value;
      inView.value = entry.isIntersecting;
      // Coming back to a finished step: carry on with the tour.
      if (inView.value && !wasInView && autoplay.value) runs.value++;
    },
    { threshold: 0.35 },
  );
  intersectionObserver.observe(stage.value);
});

onBeforeUnmount(() => {
  document.removeEventListener("visibilitychange", onVisibilityChange);
  clearTimeout(advanceTimer);
  resizeObserver?.disconnect();
  intersectionObserver?.disconnect();
});

const extras = [
  { icon: "scissors", title: "快速截取", text: "在同一片段内标出范围，满足条件时可直接复制原始视频，不必重新编码。" },
  { icon: "monitor", title: "补帧至 60 fps", text: "按素材和设备选择 CPU、AMD FRC 或 RIFE Vulkan，保留原声和时长。" },
  { icon: "image", title: "双比例封面", text: "截取画面或导入图片，用文字和贴纸设计 4:3 与 16:9 封面。也可以让模型选帧。" },
  { icon: "users", title: "多账号投稿", text: "切换 B 站账号，新建稿件、追加分 P 或选择合集和分组。" },
  { icon: "list-checks", title: "后台任务", text: "导出时可以继续剪下一段。打开任务中心看进度，在任务页查历史和失败原因。" },
  { icon: "command", title: "MCP 服务", text: "让本机客户端编排片段、导出工程和准备草稿，最后由你确认发布。" },
];
</script>

<template>
  <div class="sr-home">
    <section class="hero">
      <div class="wrap hero-grid">
        <div class="title-box">
          <h1 class="headline">
            <img class="logo" :src="'/images/icon.svg'" alt="" />
            <span class="name">
              <span class="name-top">BiliBili</span>
              <span class="name-main">ShadowReplay</span>
            </span>
          </h1>
        </div>
        <div class="hero-side">
          <p class="lead">
            从 OBS 录像中截取片段，拼接成片，导出到本地或直接投稿到 B 站。
          </p>
          <div class="actions">
            <a class="btn primary" :href="RELEASES" target="_blank" rel="noreferrer">
              <Icon name="download" :size="16" />下载桌面版
            </a>
            <a class="btn" :href="'/getting-started/installation/desktop'">阅读文档</a>
          </div>
          <p class="fine">适用于 Windows、macOS 和 Linux 桌面。</p>
        </div>
      </div>
    </section>

    <section class="tour" aria-label="功能演示">
      <div class="wrap">
        <div class="steps" role="tablist" aria-label="工作流程" @keydown="onKeydown">
          <button
            v-for="(step, index) in steps"
            :key="step.title"
            type="button"
            role="tab"
            class="step"
            :class="{ active: index === current }"
            :aria-selected="index === current"
            :tabindex="index === current ? 0 : -1"
            @click="select(index)"
          >
            <span class="bar">
              <span
                class="fill"
                :style="
                  progress.step === index
                    ? { transform: 'scaleX(1)', transitionDuration: `${progress.duration}ms` }
                    : index === current
                      ? {}
                      : { transform: 'scaleX(0)', transitionDuration: '0ms' }
                "
              />
            </span>
            <span class="step-head">
              <span class="step-index">{{ index + 1 }}</span>
              <span class="step-title">{{ step.title }}</span>
            </span>
            <span class="step-text">{{ step.text }}</span>
          </button>
        </div>

        <div ref="stage" class="stage" :class="{ measured: scale > 0 }">
          <div class="canvas" :style="canvasStyle">
            <div class="window" :class="{ dark: current !== 0 }">
              <span class="lights" aria-hidden="true"><i /><i /><i /></span>
              <template v-for="(step, index) in steps" :key="step.title">
                <div
                  v-show="index === current"
                  class="scene-slot"
                  role="tabpanel"
                  :aria-label="step.title"
                >
                  <component
                    :is="step.scene"
                    :key="index === current ? runs : -1"
                    :active="index === current && playing"
                    @start="(duration: number) => onStart(index, duration)"
                    @done="onDone(index)"
                  />
                </div>
              </template>
            </div>
          </div>
        </div>
        <p class="stage-caption">{{ steps[current].text }}</p>
      </div>
    </section>

    <section class="extras">
      <div class="wrap extras-grid">
        <div class="extras-intro">
          <h2>从选段到发布</h2>
          <p>保留原始素材，随时回到工程里调整片段和输出设置。</p>
          <a :href="'/usage/features/workflow'">查看完整功能说明</a>
        </div>
        <ul class="extras-list">
          <li v-for="item in extras" :key="item.title">
            <Icon :name="item.icon" :size="20" :stroke="1.75" />
            <h3>{{ item.title }}</h3>
            <p>{{ item.text }}</p>
          </li>
        </ul>
      </div>
    </section>

    <section class="install">
      <div class="wrap install-grid">
        <div class="install-card">
          <h2>桌面版</h2>
          <p>选择适合自己系统的版本，安装前请核对发布说明。</p>
          <ul class="os-list">
            <li><b>Windows</b><span>按设备选择硬件编码和补帧引擎</span></li>
            <li><b>macOS</b><span>可使用 VideoToolbox 编码</span></li>
            <li><b>Linux</b><span>支持 Ubuntu 24.04 及兼容环境</span></li>
          </ul>
          <div class="actions">
            <a class="btn primary" :href="RELEASES" target="_blank" rel="noreferrer">
              <Icon name="download" :size="16" />前往下载
            </a>
            <a class="btn" :href="'/getting-started/installation/desktop'">安装说明</a>
          </div>
        </div>
        <div class="install-card">
          <h2>第一次剪视频</h2>
          <p>从一个本地文件开始，不需要连接外部服务。</p>
          <ul class="os-list">
            <li><b>01</b><span>打开「素材」，点击「导入视频」。</span></li>
            <li><b>02</b><span>点击「打开剪辑器」，设好入点和出点后点击「快速切片」。</span></li>
            <li><b>03</b><span>打开切片，点击「导出」选择保存位置。</span></li>
          </ul>
          <div class="actions">
            <a class="btn" href="/usage/features/clip">剪辑和导出说明</a>
            <a class="btn" href="/usage/features/publish">投稿和封面说明</a>
          </div>
        </div>
      </div>
    </section>

    <footer class="foot">
      <div class="wrap foot-row">
        <span class="brand">
          <img :src="'/images/icon.svg'" alt="" width="20" height="20" />
          BiliBili ShadowReplay
        </span>
        <span class="foot-links">
          <a :href="REPO" target="_blank" rel="noreferrer">GitHub</a>
          <a :href="`${REPO}/issues`" target="_blank" rel="noreferrer">问题反馈</a>
          <span>MIT License</span>
        </span>
      </div>
    </footer>
  </div>
</template>

<style scoped>
.sr-home {
  --h-bg: #f3f5f8;
  --h-raised: #ffffff;
  --h-ink: #171c26;
  --h-ink-2: #475263;
  --h-muted: #6b7687;
  --h-line: #e1e5ec;
  --h-accent: #0a84ff;
  --h-accent-ink: #0066d6;
  --h-shadow: 0 50px 100px -30px rgb(23 28 38 / 35%), 0 30px 60px -40px rgb(23 28 38 / 30%);
  background: var(--h-bg);
  color: var(--h-ink);
  font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Hiragino Sans GB",
    "Microsoft YaHei", "Noto Sans CJK SC", "Segoe UI", sans-serif;
}

.dark .sr-home {
  --h-bg: #0e1219;
  --h-raised: #171c25;
  --h-ink: #e9eef8;
  --h-ink-2: #b6c0cf;
  --h-muted: #8c98aa;
  --h-line: #2b3340;
  --h-accent-ink: #65c2ff;
  --h-shadow: 0 50px 100px -30px rgb(0 0 0 / 70%), 0 0 0 1px rgb(255 255 255 / 6%);
}

.wrap {
  max-width: 1200px;
  margin: 0 auto;
  padding: 0 24px;
}

a {
  color: inherit;
  text-decoration: none;
}

h1,
h2,
h3,
p {
  margin: 0;
}

/* Hero */
.hero {
  position: relative;
  overflow: hidden;
  padding: 72px 0 56px;
}

.hero-grid {
  position: relative;
  display: grid;
  gap: 32px;
}

/* The name scales with its column so "ShadowReplay" never overflows it. */
.title-box {
  container-type: inline-size;
}

.headline {
  display: flex;
  align-items: center;
  gap: 3cqw;
  color: var(--h-ink);
}

.logo {
  width: clamp(48px, 18cqw, 128px);
  height: auto;
  flex-shrink: 0;
  filter: drop-shadow(0 14px 22px rgb(23 28 38 / 28%));
}

.name {
  display: flex;
  min-width: 0;
  flex-direction: column;
}

.name-top {
  font-size: clamp(14px, 4cqw, 28px);
  font-weight: 600;
  line-height: 1.2;
  color: var(--h-muted);
}

.name-main {
  font-size: min(10.5cqw, 76px);
  font-weight: 800;
  line-height: 1.05;
  letter-spacing: -0.03em;
  white-space: nowrap;
}

.lead {
  max-width: 34em;
  font-size: 17px;
  line-height: 1.75;
  color: var(--h-ink-2);
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  margin-top: 28px;
}

.btn {
  display: inline-flex;
  height: 44px;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--h-line);
  border-radius: 10px;
  background: var(--h-raised);
  padding: 0 20px;
  font-size: 15px;
  font-weight: 600;
  color: var(--h-ink);
  transition: border-color 150ms ease, background-color 150ms ease;
}

.btn:hover {
  border-color: var(--h-muted);
}

.btn.primary {
  border-color: transparent;
  background: var(--h-accent);
  color: #fff;
}

.btn.primary:hover {
  background: #0077ec;
}

.btn:focus-visible,
.step:focus-visible,
a:focus-visible {
  outline: 2px solid var(--h-accent);
  outline-offset: 2px;
}

.fine {
  margin-top: 16px;
  font-size: 13px;
  color: var(--h-muted);
}

@media (min-width: 960px) {
  .hero {
    padding: 88px 0 64px;
  }

  .hero-grid {
    grid-template-columns: 1.25fr 1fr;
    align-items: center;
    gap: 64px;
  }
}

/* Tour */
.tour {
  padding-bottom: 96px;
}

.steps {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 20px;
  margin-bottom: 28px;
}

.step {
  display: flex;
  flex-direction: column;
  gap: 8px;
  border: 0;
  background: none;
  padding: 0 0 4px;
  color: var(--h-muted);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.bar {
  position: relative;
  height: 2px;
  overflow: hidden;
  border-radius: 2px;
  background: var(--h-line);
}

.fill {
  position: absolute;
  inset: 0;
  background: var(--h-ink);
  transform: scaleX(0);
  transform-origin: left;
  transition-property: transform;
  transition-timing-function: linear;
}

.step.active .fill {
  background: var(--h-accent);
}

.step-head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin-top: 8px;
}

.step-index {
  font-size: 13px;
  font-variant-numeric: tabular-nums;
}

.step-title {
  font-size: 16px;
  font-weight: 600;
}

.step-text {
  font-size: 13px;
  line-height: 1.65;
}

.step:hover,
.step.active {
  color: var(--h-ink);
}

.step.active .step-index {
  color: var(--h-accent);
}

.step:not(.active) .step-text {
  opacity: 0.8;
}

.stage {
  position: relative;
  aspect-ratio: 1120 / 680;
}

.stage:not(.measured) .canvas {
  visibility: hidden;
}

.canvas {
  position: absolute;
  top: 0;
  left: 0;
  transform-origin: top left;
}

.window {
  position: relative;
  width: 100%;
  height: 100%;
  overflow: hidden;
  border: 1px solid rgb(0 0 0 / 10%);
  border-radius: 14px;
  background: #f3f5f8;
  box-shadow: var(--h-shadow);
}

.dark .window,
.window.dark {
  border-color: rgb(255 255 255 / 9%);
  background: #0e1219;
}

.lights {
  position: absolute;
  top: 14px;
  left: 16px;
  z-index: 60;
  display: flex;
  gap: 8px;
}

.lights i {
  width: 12px;
  height: 12px;
  border-radius: 50%;
  background: #ff5f57;
  box-shadow: inset 0 0 0 0.5px rgb(0 0 0 / 15%);
}

.lights i:nth-child(2) {
  background: #febc2e;
}

.lights i:nth-child(3) {
  background: #28c840;
}

.scene-slot {
  position: absolute;
  inset: 0;
}

.stage-caption {
  display: none;
}

@media (max-width: 767px) {
  .steps {
    display: flex;
    gap: 6px;
    margin: 0 -24px 20px;
    overflow-x: auto;
    padding: 0 24px;
    scrollbar-width: none;
  }

  .step {
    flex-shrink: 0;
    padding: 0;
  }

  .bar,
  .step-text {
    display: none;
  }

  .step-head {
    margin: 0;
    border: 1px solid var(--h-line);
    border-radius: 999px;
    padding: 6px 12px;
  }

  .step.active .step-head {
    border-color: var(--h-ink);
  }

  .step-title {
    font-size: 14px;
  }

  .window {
    border-radius: 18px;
  }

  .stage-caption {
    display: block;
    margin-top: 20px;
    font-size: 14px;
    line-height: 1.7;
    color: var(--h-ink-2);
  }
}

/* Extras */
.extras {
  border-top: 1px solid var(--h-line);
  padding: 96px 0;
}

.extras-grid {
  display: grid;
  gap: 48px;
}

.extras h2,
.install h2 {
  font-size: 32px;
  font-weight: 700;
  letter-spacing: -0.01em;
}

.extras-intro p {
  max-width: 22em;
  margin-top: 14px;
  font-size: 15px;
  line-height: 1.75;
  color: var(--h-ink-2);
}

.extras-intro a {
  display: inline-block;
  margin-top: 12px;
  color: var(--h-accent-ink);
  font-weight: 500;
}

.extras-intro a:hover {
  text-decoration: underline;
}

.extras-list {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
  gap: 40px 36px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.extras-list li {
  color: var(--h-accent);
}

.extras-list h3 {
  margin-top: 14px;
  font-size: 16px;
  font-weight: 600;
  color: var(--h-ink);
}

.extras-list p {
  margin-top: 6px;
  font-size: 14px;
  line-height: 1.7;
  color: var(--h-ink-2);
}

@media (min-width: 960px) {
  .extras-grid {
    grid-template-columns: 1fr 2.4fr;
    gap: 64px;
  }
}

/* Install */
.install {
  padding: 0 0 96px;
}

.install-grid {
  display: grid;
  gap: 20px;
}

.install-card {
  border: 1px solid var(--h-line);
  border-radius: 16px;
  background: var(--h-raised);
  padding: 32px;
}

.install h2 {
  font-size: 24px;
}

.install-card > p {
  margin-top: 10px;
  font-size: 14px;
  line-height: 1.7;
  color: var(--h-ink-2);
}

.os-list {
  display: flex;
  flex-direction: column;
  margin: 18px 0 0;
  padding: 0;
  list-style: none;
}

.os-list li {
  display: flex;
  align-items: baseline;
  gap: 16px;
  border-top: 1px solid var(--h-line);
  padding: 10px 0;
  font-size: 14px;
}

.os-list b {
  width: 72px;
  flex-shrink: 0;
  font-weight: 600;
}

.os-list span {
  color: var(--h-ink-2);
}

.install-card .actions {
  margin-top: 24px;
}

@media (min-width: 960px) {
  .install-grid {
    grid-template-columns: 1fr 1.3fr;
  }
}

/* Footer */
.foot {
  border-top: 1px solid var(--h-line);
  padding: 28px 0 40px;
  font-size: 13px;
  color: var(--h-muted);
}

.foot-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.brand {
  display: flex;
  align-items: center;
  gap: 8px;
  font-weight: 600;
  color: var(--h-ink-2);
}

.foot-links {
  display: flex;
  gap: 20px;
}

.foot-links a:hover {
  color: var(--h-ink);
}

</style>
