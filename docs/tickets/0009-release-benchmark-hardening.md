# 0009 - 300 项发布基准与双平台硬化

## 范围

建立发布前硬验收集、双平台打包、隐私/安全回归、性能预算、升级/回滚演练和发布证据。

## 依赖

- `0001` 至 `0008`

## 影响模块

- `bench/release-v1/`
- `apps/desktop` 打包与更新
- `docs/release/`
- CI 与发布脚本

## 验收

- 300 项真实任务：macOS 150、Windows 150；每平台约 75 网页、75 原生任务。
- 覆盖普通、密集嵌套、遮挡/歧义、短时序精修、错误生成拒绝。
- 满足 SPEC 第 7 节全部数值门槛，并输出按平台、任务类型和失败原因拆分的报告。
- 稳态完整基础树 P95 `<2s`；冷启动就绪 P95 `≤15s`；展开/收起 P95 `≤100ms`；重新建树 P95 `≤20s`。
- 无网络时核心闭环通过；云端不可用不会伪装成功或阻断本地任务。
- 敏感窗口排除、删除、撤权、保留期、备份清除和审计通过。
- 模型/规则签名、灰度、异常回滚和旧版本回放演练通过。
- macOS 与 Windows 安装包、最低系统/硬件说明和已知限制与 SPEC 一致。
- 未达到门槛时不得标记 v1.0.0 正式版本。

## 实现记录

- 新增 `scripts/release_update.mjs` 与 `scripts/test_release_update.mjs`，用 Node 内置 Ed25519 对 `supernova.release-manifest/v1` 固定字段载荷签名，绑定产品、通道、目标平台、语义版本、发布时间、产物名/大小/SHA-256 与 key ID；校验拒绝未知字段、错误公钥、同尺寸产物篡改与签名改动。
- `scripts/package_macos_adhoc.sh` 与 `scripts/package_windows_cross_zip.sh` 已接入可选签名：设置 `SUPERNOVA_RELEASE_PRIVATE_KEY` 时分别签 ZIP/DMG 与 Windows cross ZIP，通道由 `SUPERNOVA_RELEASE_CHANNEL` 指定；未设置时保持未签名输出。临时密钥集成演练已验签 3 个真实打包产物并完成清理。
- 新增 Windows 原生 CI job 与 `scripts/package_windows_native_zip.ps1`：在 `windows-latest` 上原生运行回归、严格 Clippy、Release 构建并上传 ZIP/SHA256 产物；保留 Ubuntu cross gate，非交互 CI 不冒充真实桌面验收。
- 新增 `scripts/release_benchmark_gate.mjs` 与 16 条测试：对 `supernova.release-benchmark-results/v1` 强制 300 任务、平台/界面配额、真实来源、成功率/耗时/合同/P95 阈值并输出 JSON；真实 300 任务尚未采集，门禁通过前不得声明 T20 完成。
- 新增 `scripts/release_benchmark_recorder.mjs` 与 10 条测试：逐条原子录入任务结果，复用门禁数值校验、唯一 ID、显式 evidence、防覆盖，并输出配额进度；采集器不会自动生成真实数据或绕过最终门禁。
- 暂存状态 `supernova.release-state/v1` 使用内容寻址 `releases/<sha256>/<fileName>`、严格升版、通道/平台一致、副本后复核与原子 rename；rollback 只切换到磁盘复核通过的 previous，previous 损坏时失败且状态不变，active 损坏时仍可恢复。CLI 覆盖 keygen/sign/verify/stage/rollback/status；36 条自动断言与 CI 门禁已接入。该能力是离线发布工具，不代表已接入 Tauri 在线更新、正式发布密钥、Developer ID、公证或 Authenticode。

## 风险

**高，one-way-door。** 发布涉及公开兼容、隐私承诺、模型更新和用户信任。
