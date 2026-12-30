import type { AccountInfo, AccountItem } from "./db";
import { invoke } from "./invoker";

export type AccountOption = Pick<AccountItem, "uid" | "name">;

const lastUploadAccountKey = "upload:last-account-uid";

export function readLastUploadUid() {
  try {
    return localStorage.getItem(lastUploadAccountKey);
  } catch {
    return null;
  }
}

export function rememberUploadUid(uid: string) {
  try {
    if (uid) localStorage.setItem(lastUploadAccountKey, uid);
    else localStorage.removeItem(lastUploadAccountKey);
  } catch (error) {
    console.warn("无法记住投稿账号：", error);
  }
}

/** Keep full account rows out of the upload account selector. */
export async function loadBilibiliAccountOptions(): Promise<AccountOption[]> {
  const { accounts } = await invoke<AccountInfo>("get_accounts");
  return accounts
    .filter((account) => account.platform === "bilibili")
    .map(({ uid, name }) => ({ uid: String(uid), name }));
}
