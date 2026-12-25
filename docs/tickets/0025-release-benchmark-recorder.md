# 0025 - 300 任务基准结果采集器

## 问题

T20 已有发布门禁，但没有安全、可重复的任务结果录入方式；手工拼 JSON 容易漏字段、重复 ID 或误改已有结果。

## 交付

- `scripts/release_benchmark_recorder.mjs` 提供 `init`、`record`、`status`。
- `record` 使用与门禁相同的任务数值校验；自动 ID 为 `<platform>-<surface>-NNN`，显式 ID 必须唯一；写入采用同目录临时文件后原子 rename，失败不改原文件。
- `evidence` 必须显式传入 `real` / `fixture` / `synthetic`；采集器不会自动把任务标成 real，也不会在未满 300 条时宣称可发布。
- `status` 显示总数、剩余数、平台/界面计数和配额是否可运行最终门禁。

## 验收

- 10 条 Node 断言覆盖初始化、拒绝覆盖、自动 ID、字段持久化、进度统计、非法结果拒绝不改盘、重复 ID 拒绝。
- 采集器与最终门禁分别保留：`readyForGate=true` 只表示数量/配额满足，最终仍须运行 `release_benchmark_gate.mjs` 并要求 300 条真实数据通过全部质量阈值。
