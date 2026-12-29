<script lang="ts">
  import { invoke, platformImageSrc } from "../lib/invoker";
  import { scale, fade } from "svelte/transition";
  import { Textarea } from "flowbite-svelte";
  import QRCode from "qrcode";
  import type { AccountInfo } from "../lib/db";
  import { Ellipsis, Plus } from "lucide-svelte";
  import { onMount } from "svelte";
  import { registerCommands } from "../lib/stores/commands";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";

  const defaultAvatar = "/imgs/bilibili_avatar.png";

  let account_info: AccountInfo = $state({
    accounts: [],
  });

  let avatar_cache: Map<string, string> = new Map();

  async function update_accounts() {
    const new_account_info = await invoke<AccountInfo>("get_accounts");
    for (const account of new_account_info.accounts) {
      if (account.avatar === "") {
        account.avatar = defaultAvatar;
        continue;
      }
      if (avatar_cache.has(account.avatar)) {
        account.avatar = avatar_cache.get(account.avatar);
        continue;
      }
      const src = await platformImageSrc(account.avatar);
      if (src.startsWith("blob:")) avatar_cache.set(account.avatar, src);
      account.avatar = src || defaultAvatar;
    }
    account_info = new_account_info;
  }

  update_accounts();

  let addModal = $state(false);
  let activeTab = $state<"qr" | "manual">("qr");
  let qrVersion = $state(0);
  let qrError = $state("");
  let cookie_str = $state("");

  let activeDropdown = $state(null);

  function toggleDropdown(uid: string) {
    if (activeDropdown === uid) {
      activeDropdown = null;
    } else {
      activeDropdown = uid;
    }
  }

  // Close dropdown when clicking outside
  function handleClickOutside(event) {
    if (
      activeDropdown !== null &&
      !event.target.closest(".dropdown-container")
    ) {
      activeDropdown = null;
    }
  }

  function handleModalClickOutside(event) {
    const modal = document.querySelector(".mac-modal");
    if (
      modal &&
      !modal.contains(event.target) &&
      !event.target.closest("button")
    ) {
      addModal = false;
    }
  }

  function openAddModal() {
    addModal = true;
  }

  onMount(() =>
    registerCommands([
      {
        id: "account:add",
        group: "action",
        title: "添加账号",
        detail: "账号",
        icon: Plus,
        keywords: ["add account", "login", "qr code", "cookie"],
        page: "账号",
        run: openAddModal,
      },
    ]),
  );

  async function addAccount(cookies: string) {
    if (!cookies.trim()) return;
    try {
      await invoke("add_account", { cookies, platform: "bilibili" });
      cookie_str = "";
      addModal = false;
      await update_accounts();
    } catch (error) {
      alert("添加账号失败：" + error);
    }
  }

  // Switching to manual login or closing the dialog must stop polling this QR code.
  function loginQr(canvas: HTMLCanvasElement) {
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;

    async function poll(key: string) {
      const status = await invoke<{ code: number; cookies: string }>("get_qr_status", {
        qrcodeKey: key,
      });
      if (disposed || !addModal || activeTab !== "qr") return;
      if (status.code === 0) {
        await addAccount(status.cookies);
      } else {
        timer = setTimeout(() => void poll(key).catch(failed), 2000);
      }
    }

    function failed() {
      if (!disposed) qrError = "扫码登录失败，请点击「扫码登录」重试。";
    }

    async function start() {
      qrError = "";
      const qr = await invoke<{ url: string; oauthKey: string }>("get_qr");
      if (disposed) return;
      await QRCode.toCanvas(canvas, qr.url);
      if (!disposed) timer = setTimeout(() => void poll(qr.oauthKey).catch(failed), 2000);
    }

    void start().catch(failed);
    return {
      destroy() {
        disposed = true;
        clearTimeout(timer);
      },
    };
  }
</script>

<svelte:window
  onclick={handleClickOutside}
  onmousedown={handleModalClickOutside}
/>

<PageTitlebar title="账号">
  {#snippet subtitle()}
    <span class="whitespace-nowrap text-[12px] text-fg-muted">
      共 {account_info.accounts.length} 个
    </span>
  {/snippet}
  <button
    onclick={openAddModal}
    class="ui-btn ui-btn-primary h-7 gap-1 rounded-[7px] px-2.5"
  >
    <Plus class="h-3.5 w-3.5" />
    添加账号
  </button>
</PageTitlebar>

<div class="flex-1 overflow-auto bg-canvas p-6 custom-scrollbar-light">
  <div class="space-y-6">
    <!-- Account List -->
    <div class="space-y-3">
      <!-- Online Account -->
      {#each account_info.accounts as account (account.uid)}
        <div class="ui-card p-4 transition-colors hover:border-line-strong">
          <div class="flex items-center justify-between">
            <div class="flex min-w-0 items-center gap-3">
              <div class="relative shrink-0">
                <img
                  alt="avatar"
                  class="h-11 w-11 rounded-full border border-line object-cover"
                  src={account.avatar}
                  referrerpolicy="no-referrer"
                />
              </div>
              <div class="min-w-0">
                <div class="flex items-center gap-2">
                  <span class="ui-badge bg-pink-500/15 text-pink-500">B 站</span>
                  <h3 class="text-[13px] font-medium text-fg">
                    {account.name || account.uid}
                  </h3>
                </div>
                <p class="mt-1 text-[11px] text-fg-muted tabular-nums">
                  UID: {account.uid}
                </p>
              </div>
            </div>
            <div class="flex items-center gap-2">
              <div class="relative dropdown-container">
                <button
                  class="ui-btn ui-btn-ghost ui-btn-icon"
                  onclick={(event) => {
                    event.stopPropagation();
                    toggleDropdown(account.uid);
                  }}
                >
                  <Ellipsis class="h-4 w-4" />
                </button>
                {#if activeDropdown === account.uid}
                  <div
                    class="ui-menu absolute right-0 z-20 mt-1 w-40"
                    style="transform-origin: top right;"
                    in:scale={{ duration: 100, start: 0.95 }}
                    out:scale={{ duration: 100, start: 0.95 }}
                  >
                    <button
                      class="ui-menu-item danger"
                      onclick={async () => {
                        await invoke("remove_account", {
                          platform: account.platform,
                          uid: account.uid,
                        });
                        await update_accounts();
                        activeDropdown = null;
                      }}
                    >
                      注销账号
                    </button>
                  </div>
                {/if}
              </div>
            </div>
          </div>
        </div>
      {/each}

      <!-- Add Account Card -->
      <button
        class="w-full rounded-[10px] border border-dashed border-line-strong p-4 transition-colors hover:border-accent/60 hover:bg-accent-soft/40"
        onclick={openAddModal}
      >
        <div class="flex flex-col items-center justify-center space-y-2">
          <div
            class="flex h-10 w-10 items-center justify-center rounded-full bg-accent-soft text-accent-fg"
          >
            <Plus class="h-5 w-5" />
          </div>
          <div class="space-y-0.5 text-center">
            <p class="text-[13px] font-medium text-accent-fg">
              添加新账号
            </p>
            <p class="ui-hint">
              登录 B 站账号，用于视频投稿
            </p>
          </div>
        </div>
      </button>
    </div>
  </div>
</div>

{#if addModal}
  <div
    class="ui-modal-backdrop"
    transition:fade={{ duration: 200 }}
  >
    <div
      class="mac-modal ui-modal w-[400px]"
      transition:scale={{ duration: 150, start: 0.95 }}
    >
      <!-- Header -->
      <div class="ui-modal-header">
        <h2>
          添加 B 站账号
        </h2>
      </div>

      <div class="ui-modal-body space-y-5">
        <div class="ui-tabs flex w-full">
          <button class="ui-tab flex-1" class:active={activeTab === "qr"} onclick={() => {
            activeTab = "qr";
            qrVersion++;
          }}>
            扫码登录
          </button>
          <button class="ui-tab flex-1" class:active={activeTab === "manual"} onclick={() => (activeTab = "manual")}>
            手动输入
          </button>
        </div>

        <div class="space-y-4">
          {#if activeTab === "qr"}
            <div class="flex flex-col items-center space-y-3">
              <!-- QR codes need a white quiet zone to scan in either theme. -->
              <div class="rounded-[8px] border border-line bg-white p-3" class:hidden={!!qrError}>
                {#key qrVersion}<canvas use:loginQr></canvas>{/key}
              </div>
              <p class="text-center text-[12px] text-fg-muted">
                {qrError || "请使用哔哩哔哩 App 扫描二维码登录"}
              </p>
            </div>
          {:else}
            <div class="space-y-3">
              <p class="text-[12px] text-fg-secondary">
                <Textarea
                  bind:value={cookie_str}
                  rows={4}
                  class="ui-input w-full resize-none rounded-[8px] border-line-strong bg-control text-fg dark:border-line-strong dark:bg-control dark:text-fg dark:placeholder-fg-faint"
                  unWrappedClass="px-2.5 py-2 text-[12px] focus:border-accent focus:ring-0 dark:focus:border-accent dark:focus:ring-0 disabled:cursor-not-allowed disabled:opacity-50"
                  placeholder="请粘贴 B 站账号的 Cookie"
                />
              </p>
              <div class="flex items-center justify-end gap-3">
                <button
                  class="ui-btn ui-btn-primary"
                  onclick={() => addAccount(cookie_str)}
                >
                  添加账号
                </button>
              </div>
            </div>
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}
