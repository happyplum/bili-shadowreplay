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
  task_type: string;
  status: string;
  message: string;
  metadata: string;
  created_at: string;
}
