# 0030 - 上下文目录整库校验

## 问题

搜索与单项 Verify 已可用，但下游消费多个任务时仍需逐项点击。index 损坏/部分 bundle 篡改需要一次操作汇总全部失败。

## 交付

- `verify_context_index(context_root)` 校验 index schema 与每个 indexed task bundle 的 manifest、必需文件、大小/SHA-256。
- 返回 `indexed`、`verified`、`failures[{taskId,error}]`；index 本身不可读/非法时命令失败，单个 bundle 损坏汇总为 failure 而不中止其余检查。
- Context Directory 面板新增 Verify Index；成功显示 verified/total，失败显示失败数与首个错误。

## 验收

- Rust 回归：整库校验成功、篡改 `task.md` 后 verified 0/failures 1、恢复后再次成功。
- UI 回归：参数、成功、部分失败、错误与按钮恢复；全量门禁保持。

## 风险门与回退

- 风险门：`two-way door`。仅新增只读整库校验与 UI 汇总，不改 bundle、index、项目 revision 或剪贴板。
- 回退：撤回本工单提交；已有单项校验与发布格式不变。

## 验证

- Rust：`cargo test -p supernova-shell project_contract_preview_approval_and_export_round_trip -q` 覆盖整库成功、篡改失败、恢复后成功。
- 全量：格式、全工作区测试、macOS/Windows 严格 Clippy、shell UI 226 断言、发布/基准/采集器 Node 回归、Agent 文档门禁。

## Retro 回写

- 复用 `verify_context_task_snapshot`，不复制校验逻辑；损坏项聚合为 failure，让一个坏 bundle 不遮蔽其余结果。
