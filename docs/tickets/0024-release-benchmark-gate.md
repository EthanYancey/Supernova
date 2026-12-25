# 0024 - 300 任务发布基准门禁

## 问题

T20 需要 300 个真实任务（macOS/Windows 各 150，约 75 网页/75 原生）及准确率、合同字段、来源冒充、耗时和 P95 阈值，但仓库只有结构样本与合成下限，没有可执行的最终门禁。当前也缺真实 300 任务数据，不能用合成样本冒充发布证据。

## 交付

- `scripts/release_benchmark_gate.mjs` 读取 `supernova.release-benchmark-results/v1`，校验唯一任务 ID、数值边界和任务字段。
- 强制 300 任务、每平台 150、每平台 web/native 各 60..90；发布默认要求 300 条均为 `evidence=real`，fixture 仅可由测试 API 显式允许，synthetic 永不允许。
- 计算并检查：直接成功 >=80%、标准任务协助成功 >=90%、全部协助成功 >=85%、平均 <=30s、合同关键字段 >=95%、来源冒充为 0、结构 P95 <2000ms、重建 <=20000ms、展开/收起 <=100ms、冷启动就绪 <=15000ms。
- 输出 JSON 报告；门禁不通过 exit 1，输入/schema 错误 exit 2。

## 验收

- `node scripts/test_release_benchmark_gate.mjs` 覆盖通过路径、fixture 默认拒绝、synthetic 永拒、数量/平台配额、成功率、合同、来源冒充、P95、平均耗时、重复 ID 与 CLI 输出。
- 本例 16 条自动断言通过；门禁接入 macOS 与 Windows native CI。

## 边界

- 仅完成可执行门禁，不代表 300 真实任务已采集或通过。真实任务结果仍需在 macOS/Windows 获取后运行本脚本；未通过前不得声明 v1.0.0 发布门槛完成。
