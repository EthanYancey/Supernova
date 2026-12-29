# 0006 - 声明式任务合同与上下文桥接

## 范围

实现任务合同起草、来源标记、歧义追问、用户修改、`draft/requires_clarification/approved` 状态机，以及上下文目录任务卡和剪贴板引用。

不执行合同，也不生成鼠标键盘步骤。

## 依赖

- `0003`
- `0004`
- `0005`

## 影响模块

- `crates/task-contract`
- `crates/context-bridge`
- `schemas/task-contract/v1/`
- `docs/protocol/`

## 验收

- 系统只生成草稿；关键字段缺失或存在歧义时为 `requires_clarification`。
- 只有用户确认后的合同变为 `approved`，才进入下游可检索索引。
- 最低字段齐全：目标、目标对象、请求动作、作用范围、禁止项、完成条件、证据、来源、不确定项。
- 所有字段记录 `observed/user_provided/inferred/generated/unknown`；模型补充不得冒充用户原话。
- 动作使用小型核心词表和命名空间扩展；不支持的动作品必须拒绝或澄清。
- 目标包含稳定 `target_id`、证据哈希、帧尺寸、坐标空间、归一化 bbox、mask 和裁片；坐标明确只作提示。
- 完成条件为结构化谓词；不可自动验证时标记 `manual_confirmation_required`。
- JSON 是事实源；Markdown 从 JSON 生成。协议有版本、兼容规则和 JSON Schema 校验。
- 导出写入 `<context-dir>/.supernova/tasks/<task_id>/` 并返回可复制的简短引用；真正的系统剪贴板写入由 ticket 0005 的桌面 UI 层负责。
- 文件包含 `manifest.json`、`task.json`、`task.md`、证据图和 `assets/`；包可整体移动。
- 独立消费者只读任务卡即可理解，无需 SDK、MCP 或服务端；执行前仍必须重新检查当前页面。

## 实现记录

- 原生 `supernova-shell` 已接入声明式合同表单：从已保存项目的指定证据/版本与观察几何生成目标引用和 `TaskEvidence`，表单字段固定记录为 `user_provided`，证据来源保持 `observed`。`preview_project_contract` 返回 `draft/requires_clarification` 与缺失项；`save_project_contract_draft` 把未完整草稿持久化到新 revision，`ProjectDocument::replace_draft_contract` 允许同一 task ID 的草稿继续编辑但拒绝覆盖已批准合同；`approve_project_contract` 仅在合同完整且用户点击后批准，并把同一 task ID 转为 `approved`。便携导出同时生成 `task.json` 和由其派生的 `task.md`；导出成功后用户点击 Copy Task Markdown，`copy_export_markdown` 通过官方 Tauri clipboard manager 写入系统剪贴板并返回字符数，空文本显式拒绝。
- 已把 `supernova-context-bridge` 发布路径接入壳：`publish_project_context` 从已保存项目读取指定 evidence 的 approved contract，写入 `<context>/.supernova/tasks/<task_id>/` 的 task.json/task.md/manifest/annotated.png/evidence.png 与引用 crop/mask/primary asset，并原子更新 index.json；`search_context_directory` 校验 index 并按 ID/标题返回条目与 bundle 存在状态；`verify_context_task` 再逐文件验证 manifest 大小/SHA-256 与必需文件。UI 提供目录 Browse、合同选择、Publish Context、Search Context 与逐项 Verify，不自动写剪贴板或项目 revision，重复 task bundle 显式拒绝。
- 整库校验接入 `verify_context_index`：先校验 index schema，再对每个 indexed task 复用单项 manifest/文件/大小/SHA-256 校验，汇总 verified/total 与逐任务 failures；Context Directory 提供 Verify Index 与恢复按钮，单项损坏不隐藏其余结果。

## 风险

**高，one-way-door。** 公开合同兼容性、动作语义、下游理解和误执行边界都会影响生态与用户信任。
