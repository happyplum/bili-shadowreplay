import { box, label, region, type Diagram } from './drawing';

export const architecture: Diagram[] = [
  {
    id: 'system-architecture', rows: [108, 536],
    title: '同一套 Rust 后端，两种命令入口',
    description: '桌面端使用 Tauri 命令，外部客户端通过可选的本机 MCP 服务调用受支持的操作。',
    draw: w => [
      region(280, 128, 664, 388, 'Rust 后端', 'boundary'),
      region(24, 180, 232, 316, '客户端'),
      region(300, 180, 264, 316, '命令与数据'), region(664, 180, 264, 316, '后端服务'),
      w([[240, 336], [320, 336]]),
      w([[544, 320], [592, 320], [592, 248], [680, 248]]),
      w([[544, 336], [680, 336]]),
      w([[544, 352], [616, 352], [616, 424], [680, 424]]),
      w([[432, 368], [432, 424]]), label(458, 388, '读写', 'panel'),
      box(40, 304, 200, '桌面界面和外部工具', 'Svelte · MCP client'),
      box(320, 304, 224, 'Rust 命令处理器', 'Tauri IPC · MCP', 'focus'),
      box(320, 424, 224, '本地工程与任务记录', 'SQLite · sqlx', 'store'),
      box(680, 216, 240, '素材导入与预览', '本地文件服务'),
      box(680, 304, 240, '剪辑、编码与补帧', 'FFmpeg · RIFE'),
      box(680, 392, 240, '账号、封面与投稿', 'Bilibili'),
    ],
  },
];
