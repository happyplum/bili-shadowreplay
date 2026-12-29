import { Bell, Bot, FileText, HardDrive, Plug } from "lucide-svelte";

interface SettingsSection {
  title: string;
  icon: typeof FileText;
  options: { id: string; title: string; keywords: string[] }[];
}

/** Settings in page order. Option ids match `data-setting` anchors. */
export const settingsSections = {
  general: {
    title: "基础设置",
    icon: FileText,
    options: [
      { id: "theme", title: "外观主题", keywords: ["theme", "appearance", "dark", "light"] },
      { id: "launch-at-login", title: "开机自动启动", keywords: ["autostart", "startup", "launch"] },
    ],
  },
  mcp: {
    title: "MCP Server",
    icon: Plug,
    options: [
      { id: "mcp-enabled", title: "启用 MCP Server", keywords: ["mcp", "agent"] },
      { id: "mcp-port", title: "MCP 端口", keywords: ["mcp", "port"] },
      { id: "mcp-url", title: "连接地址（Streamable HTTP）", keywords: ["mcp", "url", "config"] },
    ],
  },
  storage: {
    title: "存储设置",
    icon: HardDrive,
    options: [
      { id: "output-path", title: "素材保存路径", keywords: ["output", "material", "path"] },
      { id: "log-folder", title: "日志文件夹", keywords: ["log", "logs"] },
    ],
  },
  notifications: {
    title: "通知设置",
    icon: Bell,
    options: [
      { id: "notify-clip", title: "素材生成通知", keywords: ["notification", "material"] },
      { id: "notify-post", title: "投稿完成通知", keywords: ["notification", "upload", "post"] },
    ],
  },
  llm: {
    title: "AI 封面模型",
    icon: Bot,
    options: [
      { id: "llm-provider", title: "模型提供商", keywords: ["llm", "provider", "glm", "智谱", "kimi", "deepseek", "openrouter", "openai", "ollama", "自定义"] },
      { id: "llm-endpoint", title: "API Endpoint", keywords: ["llm", "endpoint"] },
      { id: "llm-api-key", title: "API Key", keywords: ["llm", "key", "token"] },
      { id: "llm-model", title: "模型名称", keywords: ["llm", "model"] },
    ],
  },
} satisfies Record<string, SettingsSection>;

export type SettingsSectionId = keyof typeof settingsSections;
export type SettingsTarget = string | { section: SettingsSectionId };

const sectionIds = Object.keys(settingsSections) as SettingsSectionId[];

export function visibleSettingsSections(hasConfig: boolean): SettingsSectionId[] {
  return hasConfig ? sectionIds : ["general"];
}
