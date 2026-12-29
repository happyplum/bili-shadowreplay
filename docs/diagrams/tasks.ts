import { sequence, type Diagram } from './drawing';

export const tasks: Diagram[] = [
  {
    id: 'mcp-task-handoff', rows: [132, 544],
    title: '通过 MCP 排队导出并读取结果',
    description: '用任务编号查询进度。成功后读取本机路径，在退出桌面端前另存成片。失败或取消时查看任务详情。',
    draw: w => sequence(w, [
      ['外部客户端', 'MCP client'], ['BSR 桌面端', '任务记录与进度'],
      ['导出队列', 'export_project'], ['本机临时目录', 'MP4', 'focus'],
    ], [
      [0, 1, '提交工程 ID'], [1, 2, '加入后台队列'], [1, 0, '返回 task_id', 'return'],
      [0, 1, '查询 get_task'], [1, 0, '仍在执行，稍后再查', 'return'],
      [2, 3, '完成后发布成片'], [2, 1, '写入结果和路径', 'return'],
      [0, 1, '再次查询同一任务'], [1, 0, '成功后读取路径', 'return'],
      [0, 3, '退出前另存文件'],
    ]),
  },
];
