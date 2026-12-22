# 0008B - 阿里云真实适配器与受控联调

## 决策

- 首个云厂商：Alibaba Cloud（阿里云）。
- 首个区域：`cn-shanghai`。
- 推理与训练使用 `supernova-*` 专用桶、独立 OSS 对象前缀和独立 KMS CMK；禁止共用同一密钥或使用个人非专用桶。
- 数据面使用 OSS、KMS；模型仓库使用 PAI AIWorkspace；训练使用 PAI DLC；带流量策略的发布控制使用 PAI EAS。
- 云端审计使用 ActionTrail；长期程序凭据使用最小权限 RAM 用户，禁止 root AccessKey。
- 不修改杭州区域既有个人博客 Bucket：`yancey-blog-images`、`yancey-blog-musics`。
- 生产资源创建和任何真实云写入仍需专门的精确对象、验证路径和清理确认，不在代码开发阶段执行。

## 范围

实现一个独立适配器 crate，将 0008A 的控制面 trait 映射到真实阿里云协议：

- 环境变量凭据加载，Debug/错误文本不泄露 AccessKey Secret 或 STS Token。
- ACS3-HMAC-SHA256 的 RPC 与 ROA 请求签名，固定协议测试向量。
- OSS V4 请求签名；KMS 服务端加密；不可覆盖写入；删除后再读取验证。
- KMS `AsymmetricVerify` 验签，仅接受 64 位 SHA-256 摘要与 Base64 签名。
- PAI AIWorkspace 模型及模型版本登记。
- PAI DLC 模板作业启动、状态映射、失败映射与取消；完成报告必须由配置的可信 `SignatureVerifier` 验签。
- PAI EAS 强类型 rollout 模板、灰度百分比、100% 提升 rollout、回滚和可恢复状态快照；`UpdateServiceVersion` 只用于回退。
- OSS Lifecycle 保留策略：推理 1 天、训练 60 天、备份 30 天，并可从服务端读取校验。
- ActionTrail `LookupEvents` 服务端审计查询。
- 阿里云错误映射为 0008A 可观察失败，不伪装云端成功。

本轮不创建 OSS Bucket、KMS Key、PAI Workspace、DLC 作业、EAS 服务、ActionTrail Trail 或 RAM AccessKey。真实云联调在单独确认门后执行。

## 依赖

- `0008A`

## 影响模块

- `services/model-ops-aliyun`
- `services/model-ops`
- 根 `Cargo.toml`
- `SPEC.md`
- `README.md`
- `CHANGELOG.md`

## 三张明确清单

### Changes

- 新增 `supernova-model-ops-aliyun`：凭据、ACS3/OSS 签名、OSS 数据后端与 Lifecycle、KMS 验签、PAI 模型仓库、DLC 训练、EAS 发布、ActionTrail 审计适配器。
- `TrainingBackend` 收敛为单一 `poll` 入口；异步 DLC 作业在运行中保持 `Running`，网络/429/5xx 返回可重试状态，完成时必须读取绑定 `job_id`、benchmark 且通过可信验签的结构化 `GateReport`。
- DLC provider job 映射与 EAS rollout 状态提供可序列化快照/恢复入口，供上层项目存储持久化。
- 新增本地 HTTP 契约测试，验证方法、路径、请求头、KMS 加密、分区隔离、删除验证和错误映射。
- 在 README/CHANGELOG 记录真实阿里云适配边界；不宣称已完成生产联调。

### Preserved behavior

- 0008A 控制面状态语义、确定性适配器行为和离线默认路径不变；`TrainingBackend` 为真实异步云作业收敛为 `poll` 单一入口。
- 没有凭据或网络时，现有本地核心闭环继续离线工作。
- 原始屏幕、像素与整屏字节不进入云端适配器；只传递 0008A 已授权的最小数据包。
- root 账号不进入程序运行路径；杭州博客资源保持不变。

### Acceptance criteria

- `cargo test --workspace` 通过，并包含阿里云适配器契约测试。
- 推理与训练后端配置相同 KMS Key 时构造失败。
- 所有 OSS 写入都带 SSE-KMS 头与不可覆盖头。
- `Online`、`Index`、`Cache`、`TrainingQueue` 删除立即执行并验证 404；`Backup` 删除在到期时执行并验证 404。
- KMS 验签只把 `Value=true` 映射为通过；无效摘要、鉴权失败和网络失败默认拒绝。
- DLC 非成功状态不能被映射为全部门禁通过；取消失败会返回错误。
- EAS 灰度百分比限制在 1..99；提升/回滚写入明确目标版本。
- 凭据 Secret/Token 在 Debug 输出和错误消息中保持脱敏。
- `AliyunCredentials::from_env` 只接受 `SUPERNOVA_ALIYUN_PRINCIPAL_KIND=ram_user|sts`，拒绝 root、缺失 token 或错误组合；静态构造仅限测试，生产代码走 `from_env`、`from_ram_user` 或 `from_sts`。
- OSS bucket 名在发出任何带签名请求前校验；写入失败后的补偿删除失败会合并到返回错误。
- DLC `Succeeded` 不能绕过门禁；缺少验签器、签名无效、未绑定 job 或未通过冻结 `GateReport` 时失败，门禁报告桶必须是 `supernova-*` 专用桶。
- EAS 模板构造时要求同时包含 `${MODEL_VERSION}` 与 `${PERCENT}`，且在任何云写入前完成校验。
- EAS 恢复快照逐项核对 model/version、previous 配对与 canary 映射。
- EAS 正向提升使用 rollout 100%，canary 回滚删除 rollout，版本回退 API 只用于回到较小稳定版本。
- ActionTrail 查询与 OSS Lifecycle apply/verify 均有本地 HTTP 契约测试。
- `cargo fmt --all -- --check`、严格 Clippy 与 macOS/Windows 交叉编译通过。

## 风险

**极高，one-way-door。** 涉及真实屏幕隐私、云端数据、跨境、模型安全和删除承诺；本轮代码完成不等于生产安全认证。未获专项批准不得执行真实云资源写入或生产链测试。

## 生产联调待办

- 创建最小权限 RAM 用户与受保护凭据注入。
- 启用 KMS、ActionTrail，创建专用 OSS、PAI Workspace、DLC 模板与 EAS 服务。
- 用真实响应核对 `CreateServiceRollout` 的模板字段、EAS 提升语义与回滚路径。
- 执行精确对象、验证路径、清理方案均已批准的最小生产链测试。
