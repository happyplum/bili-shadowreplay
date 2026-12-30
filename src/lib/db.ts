export interface AccountItem {
  platform: string;
  uid: string;
  name: string;
  avatar: string;
  csrf: string;
  cookies: string;
  created_at: string;
}

export interface AccountInfo {
  accounts: AccountItem[];
}

export interface TaskRow {
  id: string;
  task_type: "export_project" | "export_project_materials" | "export_project_quick_cut" | "upload";
  status: "pending" | "processing" | "success" | "failed" | "cancelled" | "unconfirmed";
  message: string;
  metadata: string;
  created_at: string;
}
