import {
  Clapperboard,
  Film,
  Info,
  List,
  Settings,
  Upload,
  Users,
} from "lucide-svelte";

/** Main window pages in sidebar order; the label doubles as the page id. */
export const pages = [
  { label: "素材", icon: Film, keywords: ["materials", "videos", "footage"] },
  { label: "切片", icon: Clapperboard, keywords: ["clips", "projects", "edit"] },
  { label: "投稿", icon: Upload, keywords: ["uploads", "post", "submit", "bilibili"] },
  { label: "任务", icon: List, keywords: ["tasks", "jobs"] },
  { label: "账号", icon: Users, keywords: ["accounts", "login", "cookie"] },
  { label: "设置", icon: Settings, keywords: ["settings", "preferences", "config"] },
  { label: "关于", icon: Info, keywords: ["about", "version", "update"] },
];
