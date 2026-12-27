# 0028 - ADR 与项目文档 CI 门禁

## 问题

近期新增的本地模型 worker、签名发布暂存和上下文目录改变了安全、接口与
持久化边界，但 ADR 目录仍只有 0001；`scripts/check-agent-docs.mjs` 也未接入
CI，21 行 AGENTS 上限与文档路由没有自动拒绝能力。

## 交付

- 新增 ADR-0002（本地 Vision worker）、ADR-0003（离线签名暂存/回滚）、
  ADR-0004（不可变上下文目录）。
- `docs/module-map.yaml` 补 context-bridge 与 shell 本地发布状态存储定位。
- macOS native 与 Windows native CI 均运行 `node scripts/check-agent-docs.mjs`。

## 验收

- `node scripts/check-agent-docs.mjs` 返回 `Agent documentation gate passed`，
  `AGENTS.md` 不超过 21 行且所有文档路由存在。
- 本地 node 门禁与既有测试保持通过；工作流 YAML 可解析。
