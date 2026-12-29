---
title: "前端状态与事件"
---

主窗口的页面由 `src/App.svelte` 管理，导航顺序以 `src/lib/pages.ts` 为准。素材预览和切片编辑使用独立窗口。长期数据保存在后端，前端将列表、筛选条件和当前选择分别管理。

## 列表刷新

窗口使用 `src/lib/events.ts` 订阅 Tauri 事件。`videos-changed`、`projects-changed`、`uploads-changed` 和 `tasks-changed` 通知相应数据已改变。页面通过 `state-refresh.ts` 合并刷新请求，从后端重新取数据。窗口销毁时应解除监听，包括注册还没有完成的情况。

## 任务中心与任务历史

`src/lib/stores/tasks.ts` 维护正在执行的任务。刚发起的任务可能在首次快照返回前就开始推送进度，也可能在下一次刷新前已经完成。合并状态时以任务 ID 去重，避免较旧的列表请求把已完成的任务重新放入活动列表。

按任务 ID 监听 `progress-update` 和 `progress-finished`，只更新相关任务。独立的「任务」页读取已持久化的记录，任务中心只展示当前活动项。仅关闭面板不会取消任务。
