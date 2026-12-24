# 0018 - 原生文件与目录选择器

## 问题与非目标

原生工作台当前要求用户手输项目目录、Bundle 目录、候选 JSON 文件和导出目录，桌面端易输错且不符合本地客户端习惯。本票只增加路径选择，不自动打开、保存、导入或导出文件，不持久化最近路径，不读取文件内容，不接云端或拖放。

## 用户可见行为

- Local Project 增加 Browse：文件夹选择器回填项目目录；Open、Save 仍由用户显式点击并保持原校验。
- Import Bundle 增加 Browse：文件夹选择器回填已有 Bundle 目录；不自动导入。
- Import Model JSON 增加 Browse：文件选择器只接受 `.json`，回填候选清单路径；不自动导入。
- Portable Export 增加 Browse：文件夹选择器回填导出目录；不自动导出。
- 原生选择器取消时返回 `null`，保留输入框原值并在对应状态区提示；后端选择错误显式显示。取消或选择只改输入路径，不触发项目写入、采集、网络或模型调用。

## 架构与安全边界

- 接入 `tauri-plugin-dialog` v2；Rust 壳提供目录/JSON 文件选择命令，UI 只通过 Tauri IPC 接收已选绝对路径字符串。
- 文件选择器过滤 JSON；目录选择器只返回目录；调用者仍可手输路径，后端 save/open/import/export 的路径与内容校验不变。
- 对话框不读取文件内容、不写磁盘、不保存历史；选择结果不被当成已执行操作。

## 验收

- `node scripts/test_shell_ui.mjs` 覆盖四类 Browse、目录/文件参数、取消保留原值、错误显示、选择后不自动调用后端，以及手输路径路径继续可用。
- `cargo fmt --all -- --check`、全工作区测试、UI/发布回归、macOS 与 Windows 严格 Clippy 通过。
- 打包应用可在禁用采集环境下打开原生选择器并无采集；原生点击验收若不执行，必须记录原因而不是伪装完成。

## 风险

**低，two-way door。** 只读路径选择，容易回滚；仍需保持取消不改值、路径输入不被自动提交。

## 实现记录

- 接入 `tauri-plugin-dialog 2.9.0`，Rust 壳新增 `pick_native_path`：`directory` 使用原生文件夹选择器，`json_file` 使用带 JSON 过滤的文件选择器；标题限 80 字符，返回 UTF-8 绝对路径或 `null` 取消。
- 项目目录、Bundle 目录、候选 JSON、导出输出增加 Browse；取消保留原输入，选择只回填字段并显示状态，不调用 Save/Open/Import/Export，不读取内容或持久化历史。
- UI 交互回归 157 条断言通过；2 条新增 Rust 单测覆盖标题/类型/UTF-8 路径；全工作区 199 项测试、格式及 macOS/Windows 严格 Clippy 通过。
- ad-hoc 打包应用在 `SUPERNOVA_SHELL_DISABLE_CAPTURE=1` 下通过 CUA 原生点击：AX 显示项目与 Bundle 两个 Browse；点击项目 Browse 打开 macOS `Open` sheet，标题为 `Select Supernova project directory`；点击 Cancel 返回主窗口，输入保持为空并显示 `Path selection canceled; no path set.`，全程 `0 frame(s), 0 byte(s)`。本次只实测取消路径，实际选中文件/目录的回填由 IPC/DOM 回归覆盖。
