# 0010 - 最小 Tauri 原生采集壳

## 决策

- 采用工单 `0001` 的初始候选 Tauri 2 + Rust 共享核心；绑定采集状态、Pause/Resume/Clear 与基础系统托盘。
- 桌面壳是隐私 one-way-door：应用启动后即运行采集控制器，必须继续遵守敏感窗口先判定、后取像素的边界。

## 范围

- 新增 `apps/shell` 可执行应用与 `ui/index.html` 最小状态页。
- 后台线程每 125 ms 轮询 `CaptureController`，向窗口发送 `capture-status`。
- 仅当状态、帧数或字节数变化时发送事件，避免 8 Hz 重复重建状态与读屏播报。
- `get_capture_status`、`pause_capture`、`resume_capture`、`clear_capture`、`freeze_capture` 五个采集 Tauri 命令。
- `get_latest_structure` 只读命令返回最新冻结结构；页面显示对象角色、名称、状态、来源、可见性、置信度、bbox 与未知区，不返回像素。
- `list_refinable_masks`、`refine_mask_alpha`、`reset_mask_refinement` 操作最新冻结构建出的派生 mask；新冻结或 Clear 释放派生编辑。
- `get_mask_preview` 只返回派生灰度 mask 的 PNG base64，`paint_mask_alpha` 支持单像素或有界半径画刷填充；原始冻结 alpha/资产不变。
- `rename_structure_node` 通过独立修正层重命名观察节点；有效视图显示 `user_provided`，冻结证据不变，新 Freeze 或 Clear 清空修正。
- `set_structure_role`、`set_structure_state` 使用同一修正层更新有效角色/状态，冻结结构保持不变。
- `reparent_structure_node`、`reorder_structure_z`、`add_structure_note`、`set_structure_excluded` 扩展父级/Z/备注/排除编辑，全部写入独立修正层。
- `set_structure_node_geometry` 写入 `SetGeometry` 修正：输入归一化 `xMin/yMin/xMax/yMax`，以 1e-6 精度检查基线、范围与 `xMin<xMax/yMin<yMax`；观察节点和派生节点均可覆盖 bbox，基础 observed 树保持不变。
- `undo_last_correction` 按 LIFO 弹出最后一条修正记录并重放剩余层；空修正返回显式错误。
- `merge_structure_nodes` 与 `split_structure_node` 生成 `user_provided` 派生目标；页面将 `derivedNodes` 与保留几何的冻结节点分开显示。
- `redo_last_correction` 重放最近撤销记录；新修正或新 Freeze/Clear 清空 Redo 历史。
- `save_project` 仅在用户显式点击并填写本地目录后调用 `ProjectStore::save`，写入冻结帧、观察树、crop/mask、修正层与派生 mask PNG，随后调用 `ProjectStore::load` 回读校验并返回 revision、revision 路径与计数。已有项目保存新证据时保留旧证据，新证据的观察/派生资产按 evidence ID 命名空间化；同一证据只追加新的修正层，已持久化修正不能删除或改写。
- `open_project` 读取最新本地 revision，重放当前版本的观察结构与修正层，返回只读有效树、证据/版本/生成元数据与资产计数；命令不接收 `ShellState`，因此不会重新触发屏幕采集。
- `restore_project_revision` 通过 `ProjectStore::load_revision` 读取指定旧 revision，并把该完整快照保存为新的最新 revision；历史文件不改写，当前/未知 revision 显式拒绝。
- `load_project_into_editor` 显式把选中的 evidence/version 重建到内存编辑器：从项目资产恢复原始 RGBA 帧、版本结构、引用资产和已有修正层；后续 Save Project 把新增修正/派生 mask 追加到该精确版本，不改写历史层。
- `create_project_child_version` 要求已载入匹配的父版本与必填反馈，保持同一 evidence 和 observed 基础载荷，把当前修正复制为子版本独立层，记录父版本/generation/feedback，并保存新 revision；模型字段诚实标为 `local-correction-branch`。
- `replay_project_version` 按 evidence ID 与 version ID 只读重放指定版本；`compare_project_versions` 在同一 evidence 内调用版本树比较并返回同证据、同载荷、祖先关系以及新增/移除/变更的目标和未知区。合同预览/批准与便携导出同样接收当前 evidence ID。
- `set_current_project_version` 把选定 evidence 的指定历史版本设为 current，并保存为新的项目 revision；它只移动版本树当前指针，不改写版本载荷、修正层或资产。
- `set_project_version_status` 将当前 evidence 的指定版本状态设为 `draft`、`accepted` 或 `rejected` 并保存新 revision；未知状态显式拒绝，载荷/修正/资产保持不变。
- `preview_project_contract`、`approve_project_contract` 与 `export_project_bundle` 基于已保存项目生成并批准声明式合同，写入新 revision 后导出便携结构包；`export_project_bundle` 接收可选 `annotated_asset_ref`（默认首个合同目标 crop），导出不修改项目并拒绝覆盖既有输出目录。
- `save_project_contract_draft` 持久化 `draft/requires_clarification` 合同；同一 task ID 的草稿可被新 revision 替换并在批准时转为 `approved`，已批准合同拒绝覆盖。
- `verify_project_export` 对已导出目录调用 `export-bundle::verify_bundle`，返回 manifest 路径、task/evidence ID、生成时间与校验文件数；篡改或缺失文件显式失败。
- 导出器与 verify 路径覆盖 `candidates.json`：候选层保持独立 provenance/review 状态，校验失败不改写包或原项目。
- `verify_project_history` 调用 `ProjectStore::verify_all_revisions` 逐 revision 校验并返回完整 revision 列表与最新 revision；任一历史文件/资产损坏显式失败。
- `import_project_bundle` 接收 bundle 与新项目目录，校验后重建项目并返回 replay view；空路径或已存在目标目录显式拒绝。
- `generate_project_candidates` 生成并保存本地 `inferred` 候选层；`review_project_candidate` 只接受一次 `accepted/rejected` 决策并写入新 revision，基础 observed 树不变。
- `import_candidate_proposals` 接收本地候选 JSON 路径、当前 evidence/version，按 1 MiB 上限读取 `{model_version, proposals}`，强制 `generated`/`inferred` 且 Pending，并校验 `evidence_refs` 属于当前冻结帧、base 目标或未知区后保存为独立候选层；空路径、重复 ID、base 冲突、未绑定引用或非法字段显式失败，不改变 observed base。
- `copy_export_markdown` 仅在用户显式点击后，把已导出合同 Markdown 经官方 Tauri clipboard manager 写入系统剪贴板；空文本拒绝，不自动覆盖剪贴板。
- 页面持续显示状态、内存帧数和字节数，并提供 Pause、Resume、Clear 按钮。
- Freeze 按钮调用 `supernova-observation::freeze_and_build`：先抓当前平台无障碍快照，再冻结 5 秒缓冲，生成确定性 `ObservedStructure` 与 crop/mask PNG 资产，显示 evidence ID、帧数、对象数、未知区数与资产数。最新 `ObservedFreeze` 留在 ShellState；下次冻结替换，Clear Buffer 或退出释放。默认不自动写磁盘；只有显式 Save Project 才写入本地 revision，不生成任务合同。
- 系统托盘图标按状态变色并显示 tooltip：`ready` 绿、`watching` 灰、`paused` 黄、阻止/错误红。
- 托盘菜单提供 Pause Capture、Resume Capture、Clear Buffer、Show Supernova、Quit Supernova；状态变化时同步按钮可用性、图标和 tooltip。
- 关闭主窗口只隐藏窗口，不停止采集或移除托盘；托盘 Show 恢复窗口，托盘 Quit 才正常退出并释放内存。
- 设置区提供 `Start Supernova at login` 复选框，默认关闭；只有用户切换才调用本机登录启动注册，写入后回读确认。
- 本地开发打包脚本：`scripts/package_macos_adhoc.sh` 生成并验证 ad-hoc `Supernova.app`/ZIP/DMG；`scripts/package_windows_cross_zip.sh` 生成 Windows 交叉目标 ZIP；产物写入被忽略的 `target/package/`，不代表正式签名或公证。
- 原生启动烟测：`SUPERNOVA_SHELL_DISABLE_CAPTURE=1` 跳过采集轮询线程，`scripts/smoke_native_shell_no_capture.sh` 启动 release 原生窗口 2 秒，确认进程存活、Launch Services ASN 注册且无 fatal/panic；该测试不读取屏幕像素。`System Events` 查询因缺少 Automation 权限被阻塞，后续改用 native AX/UI 自动化完成窗口按钮烟测。
- 最新 ad-hoc `.app` 已在禁用采集环境下通过原生 AX/UI 自动化真实点击：初始 `WATCHING/0 frame/0 byte`，Pause 后 `PAUSED` 且 Pause 禁用/Resume 启用，Resume 回到 `WATCHING`，Clear 保持空，Freeze 显示 `capture buffer is empty`，无效 Open 显示 `project has no revisions`，未冻结 Save 显示 `no frozen evidence`。随后打开有效夹具项目 rev1，Load Into Editor，Save 成 rev2，重新 Open rev2，Verify Project 显示 1/2，生成 9 个 inferred candidates 成 rev3，Accept 一项成 rev4，Verify Project 显示 1/2/3/4；全程 0 frame/0 byte，测试后已退出。托盘菜单自动化仍待完成。
- 打包应用自启动生命周期已实机验证：禁用采集启动时初始复选框 `0`、说明为 Off、`~/Library/LaunchAgents` 无 Supernova 条目；原生点击后为 `1`/`Enabled for this login account.`，生成 `Supernova.plist`（`Label=Supernova`、`RunAtLoad=true`、指向该打包二进制）。终止并重新启动后复现旧 UI 缺陷：复选框持久为 `1` 但说明仍为默认 Off；修复说明从读取结果派生后重新打包，原生重启显示 `1` 与 Enabled 一致。再次点击关闭后回到 `0`/Off，并确认 `Supernova.plist` 已删除。真实注销/登录自动拉起仍未执行，因此 T12 保留进行中。
- 托盘菜单事件从内联字符串匹配抽成 `TrayMenuCommand` 分派器；单测覆盖 Pause/Resume/Clear/Show/Quit/未知 ID。真实菜单栏点击仍因 CUA 绑定系统进程超时而未完成，纯分派不能替代 OS 级点击证据。

## 非目标

- 完整结构工作台、重新生成/反馈流程与操作系统级导出交互自动化。
- 自动保存、多快照列表或跨重启恢复。
- 打包后登录自启动的完整登录/注销验证与悬浮层。
- 安装包、代码签名、公证与自动更新。

## 数据流与失败模式

```text
CaptureController 轮询线程
  → Tauri 状态组（状态变化时更新托盘颜色、tooltip、菜单）
  → capture-status 事件（内容变化时发送）
  → HTML 状态、帧数、字节数
窗口按钮/托盘菜单 → Tauri command 或原生菜单事件 → CaptureController → 状态事件与托盘
Freeze 按钮 → freeze_capture → 平台无障碍快照 + CaptureController.freeze + ObservedStructureEngine → 最新 ObservedFreeze 留在内存 + 摘要元数据
Save Project 按钮 → save_project → ProjectStore.save（帧、观察结构、crop/mask、修正层、派生 mask）→ ProjectStore.load 回读校验 → revision 与路径
Open Project 按钮 → open_project → ProjectStore.load → 当前版本 + 独立修正层重放 → 只读有效结构（不接触 CaptureController）
版本选择 → replay_project_version → ProjectStore.load → 指定版本 + 该版本修正层重放
Compare 按钮 → compare_project_versions → ProjectStore.load → VersionTree.compare → 祖先关系与目标/未知区差异
Contract 表单 → preview/approve_project_contract → TaskContract 校验 → 批准合同 + ProjectStore.save 新 revision
Export 按钮 → export_project_bundle → ProjectStore.load → export-bundle 暂存写入 + manifest 校验 → 输出目录与 Markdown（显示 + 显式复制）
Copy Task Markdown 按钮 → copy_export_markdown → 非空校验 → Tauri clipboard manager.write_text → 系统剪贴板
```

- 控制器或状态锁中毒时命令返回错误，不报告虚假成功。
- 轮询错误不伪造成功状态；无论 `poll` 返回成功或错误，都立即发布控制器当前状态，因此后端错误显示为 `capture_unavailable`，不会保留过期的 `ready`。下一轮继续尝试。
- 仅状态码位于 `aria-live="polite"` 区域；帧数/字节数更新不触发读屏重复播报。
- 页面声明 `lang="en"`，并配置仅本地资源、内联样式/脚本与 Tauri IPC 的显式 CSP。
- 托盘图标、tooltip 与菜单可用性仅随状态码变化更新，不随帧计数刷新。
- 托盘更新失败只记录去重错误并每轮重试，不阻断窗口状态事件或采集轮询。
- `CloseRequested` 被阻止并改为隐藏窗口；只有显式退出才结束轮询和释放控制器。
- 自启动查询/修改失败时界面恢复原勾选状态并显示错误；启动应用本身不修改登录项。
- 空缓冲冻结返回显式错误并在页面显示，不替换已有快照；成功冻结共享帧 Arc 并保留最新快照，Clear 释放其引用。
- 保存前校验冻结帧存在、资产引用完整、捕获帧哈希匹配、派生 mask 来源属于当前冻结资产且修正层可无冲突重放；缺状态、空目录、缺资产、错误哈希、项目锁冲突均显式失败，旧 revision 保持不变。
- 打开项目时空目录、缺失 revision 或文件哈希损坏返回显式错误；页面清空旧回放视图，不把损坏项目显示成成功。
- 载入编辑器时任何帧/结构资产缺失、帧哈希不匹配或版本未知均失败且不替换当前内存冻结快照；成功载入只改内存，不写盘，Clear/新 Freeze 清空编辑目标。
- 创建子版本时空反馈、未载入匹配父版本或修正层无法重放均失败且不写盘；成功后清空内存编辑目标，避免后续保存误追加到旧父版本。
- 重放未知 version ID 或比较不存在的版本返回显式错误；选择版本只改变只读视图，不修改持久化的 current 指针或项目 revision。
- 合同缺失目标、动作、禁止项或完成条件时预览保持 `requires_clarification`，显式 Save Draft 才写盘；重复 task ID、覆盖已批准合同、派生目标无原始几何、未批准合同或未知合同导出均显式拒绝。
- 导出只写全新的输出目录；真实 `.rgba` 帧按非空 4 字节对齐 RGBA 校验，annotated 与 crop/mask 仍需有效图片签名；输出目录已存在时失败且不改项目或目标目录。
- 冻结、任务合同和云端能力不在本票范围。

## 验收

- `cargo check -p supernova-shell`、`cargo run -p supernova-shell` 与 macOS 全工作区测试、Clippy 通过。
- 应用实际启动并产生前台原生窗口；期间真实 `xcap` 探针能采集 Supernova 自身窗口并冻结非空证据。
- 页面包含 live region、Pause/Resume/Clear/Freeze 四个采集按钮、Save Project 按钮、目录输入和初始状态读取；托盘提供四态颜色与操作菜单。
- 文档不得把最小状态页描述为完整桌面工作台或已打包产品。
- 自启动设置默认未勾选；只读启动不创建 LaunchAgent。
- Freeze 按钮有名称与结果区域；空缓冲错误不伪装成冻结成功。

## 实现记录

- 已新增 `apps/shell`、`tauri.conf.json`、`capabilities/main.json`、`ui/index.html` 及 32×32 PNG/ICO 图标。
- 已启用 Tauri `tray-icon`，在 setup 阶段创建托盘并注入应用状态；窗口按钮和托盘菜单复用同一控制器动作与发布路径。
- 接入 `tauri-plugin-autostart 2.7.0`，macOS 使用 `LaunchAgent`；提供 `get_autostart_enabled` 与 `set_autostart_enabled` 命令并回读实际状态。
- 新增 `freeze_capture` 命令与页面 Freeze 按钮；调用平台 `MacOsAccessibilitySource` 或 `WindowsAccessibilitySource` 与 `ObservedStructureEngine`，最新 `ObservedFreeze` 留在 ShellState，IPC 只返回 `evidenceId`、`frames`、`nodes`、`unknowns`、`assets`，不返回像素。
- macOS 原生窗口与托盘应用实际启动并保持事件循环运行，无启动错误；托盘版本运行期间 `xcap_probe` 输出 `Captured(Accepted)` 并冻结 1 帧，随后停止进程。关闭隐藏与托盘恢复/退出已编译，未通过自动化点击窗口关闭按钮或原生托盘菜单。
- 带 autostart 插件的版本只读启动并保持运行；启动前后 `~/Library/LaunchAgents` 均无 `*supernova*` 条目。未点击开关，未执行 enable/disable，因此没有改动本机登录项，也未验证打包应用的真实登录恢复路径。
- 带 Freeze 控件的版本实际启动并保持运行。未自动点击 WebView Freeze 按钮；Rust 单测验证空缓冲返回显式错误且不创建快照，真实 `CaptureController.freeze` 已由前面的 `xcap_probe` 运行覆盖。
- 全工作区 164 项测试通过；Rust 单测验证 Pause → Resume → Clear 驱动真实控制器状态、空缓冲冻结错误，以及四态托盘颜色、tooltip、图标数据。前端启动时自检按钮可用性规则。`supernova-shell` 宿主机严格 Clippy 通过。
- MinGW `x86_64-w64-mingw32-windres` 已补齐；Windows `x86_64-pc-windows-gnu` 下 `cargo clippy -p supernova-shell --all-targets -- -D warnings` 已通过。仍无 Windows 实机运行证据，不把交叉编译等同于实机验收。
- 未通过 WebView 自动点击 Pause/Resume/Clear/Freeze；Rust 命令与控制器状态转换已有自动化覆盖，DOM 按钮事件和 IPC 的端到端自动化留待后续桌面测试工具。
- `freeze_and_build` 绑定、结构、未知区与 PNG 资产生成由 `supernova-observation` 单测覆盖；壳集成已编译通过，真实 macOS 无障碍权限下的 Freeze 按钮端到端点击仍待桌面自动化。

## 风险

**高，one-way-door。** 启动窗口即持续采集；关闭仅隐藏且托盘 Quit 才退出。自启动写入会影响登录后的采集，必须保持显式 opt-in。托盘指示若失效/隐藏，会扩大误以为已暂停的风险。
