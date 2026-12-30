---
title: "桌面应用内更新"
---

客户端只在点击「关于 → 检查更新」或执行命令面板的「检查更新」时请求 [最新正式版更新清单](https://github.com/happyplum/bili-shadowreplay/releases/latest/download/latest.json)。启动和进入关于页都不会请求版本或更新日志。首次正式发布前还没有清单，检查会提示暂时无法检查更新。

Windows x64 安装版使用 `windows-x86_64-cpu` 更新键。点击更新并重启后，Tauri 下载完整安装包、验证签名，再静默退出、更新并启动。若剪辑器仍打开或有任务排队、执行，处理完后点「继续更新并重启」，同一次运行中无需重新下载。Windows 系统安全提示仍可能出现。首次从便携版或其他发布源切换时，手动安装一次并改用开始菜单里的安装版。

应用内更新完成后，安装器在安装目录写入当前版本的标记。新版主窗口首次打开时会移除标记，在顶部显示「已成功更新至 v…」3 秒。首次安装和后续普通启动均不显示。

## 手动发布 Windows x64

1. 在 [Windows x64 工作流](https://github.com/happyplum/bili-shadowreplay/actions/workflows/windows.yml) 选择 **Run workflow**，分支选 `main`。
2. 保持勾选「发布正式版」即可构建并发布。取消勾选只生成带签名的 Actions 构建产物，不建标签，也不会推送给客户端。
3. 正式版取 `package.json` 和已有稳定标签中较大的版本，将最后一位加一。例如基础版本为 `2.30.1`，没有更高的稳定标签时，首次正式发布为 `v2.30.2`。仅构建时沿用基础版本或已有最高稳定版本。
4. 工作流只在构建机同步前端、Rust 和锁文件的版本，不回写 `main`。标签指向所选源码提交。发布任务将安装包、`.sig` 签名和 `latest.json` 一起上传到 GitHub Release。日常发布无需本地构建、改版本号或推标签。

仓库仅保留这一项手动工作流。构建、签名和发布都在 Windows 上执行。推送分支、标签或发起 PR 不会自动运行 CI/CD。

## 首次配置发布签名

签名机的私钥放在 Git 忽略的 `.updater/bili-shadowreplay.key`，限制为当前用户可读。客户端信任的公钥位于 `src-tauri/tauri.conf.json`。更新签名用于验证安装包，不提供 Windows Authenticode 代码签名。

1. 将私钥文件的完整内容存入 GitHub 仓库的 Actions Secret `TAURI_SIGNING_PRIVATE_KEY`。不要将私钥提交到仓库、写入日志或发布到 Release。
2. 当前私钥未设密码，`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 可留空。若替换成有密码的密钥，将密码保存为同名 Secret。
3. 备份私钥。以后所有版本都必须用同一把私钥签名，否则已安装的客户端无法验证更新。

只有在尚未发布使用该公钥的客户端时，维护者才能重新初始化密钥。运行 `yarn tauri signer generate -w .updater/bili-shadowreplay.key`，将生成的 `.pub` 文件的完整内容写入 `plugins.updater.pubkey`，并同步更新 Secret。

官方更新器配置：[Tauri Updater](https://v2.tauri.app/plugin/updater/)。
