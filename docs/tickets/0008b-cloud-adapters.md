# 0008B - 阿里云真实适配器与受控联调

## 决策

- 首个云厂商：Alibaba Cloud（阿里云）。
- 首个区域：`cn-shanghai`。
- 推理与训练使用 `supernova-*` 专用桶、独立 OSS 对象前缀和独立 KMS CMK；禁止共用同一密钥或使用个人非专用桶。
- 数据面使用 OSS、KMS；模型仓库使用 PAI AIWorkspace；训练使用 PAI DLC；带流量策略的发布控制使用 PAI EAS。
- 云端审计使用 ActionTrail；长期程序凭据使用最小权限 RAM 用户，禁止 root AccessKey。
- 不修改杭州区域既有个人博客 Bucket：`yancey-blog-images`、`yancey-blog-musics`。
- 同账号其他项目必须保持隔离；尤其禁止复用或修改 Gantt Dashboard 的 `seekskills.online`、ECS `101.201.208.170`、`gantt-relay` 系统用户、`/opt/gantt-dashboard`、`/var/lib/gantt-relay`、SQLite 数据库、systemd/Caddy 配置、DirectMail 凭据与任何关联云资源。
- Supernova 资源统一使用 `supernova-*` 名称，对象键使用 `supernova/`；云资源尽可能附加 `Project=Supernova`、`RunId=<run-id>` 标签。不同项目不共享 OSS、KMS、RAM、PAI Workspace、DLC、EAS、ActionTrail、队列、缓存、数据库或凭据。
- 生产资源创建和任何真实云写入仍需专门的精确对象、验证路径和清理确认，不在代码开发阶段执行。

## 范围

实现一个独立适配器 crate，将 0008A 的控制面 trait 映射到真实阿里云协议：

- 环境变量凭据加载，运行时通过 STS `GetCallerIdentity` 核对真实 RAM 用户/扮演角色 ARN；Debug/错误文本不泄露 AccessKey Secret 或 STS Token。
- ACS3-HMAC-SHA256 的 RPC 与 ROA 请求签名，固定协议测试向量。
- OSS V4 请求签名；KMS 服务端加密；不可覆盖写入；删除后再读取验证。
- KMS `AsymmetricVerify` 验签，仅接受 64 位 SHA-256 摘要与 Base64 签名。
- PAI AIWorkspace 模型及模型版本登记。
- PAI DLC 模板作业启动、状态映射、失败映射与取消；完成报告必须由配置的可信 `SignatureVerifier` 验签。
- PAI EAS 强类型 rollout 模板、灰度百分比、100% 提升 rollout、回滚和可恢复状态快照；`UpdateServiceVersion` 只用于回退。
- PAI EAS `DescribeServiceRollout` 强类型状态观察，显式区分 Pending、Running、Paused、Completed、Failed，并返回 revision 与副本进度；未知状态 fail closed。
- PAI EAS 显式协调入口 `reconcile_rollout`：观察 Failed 时自动执行 canary 或 active 回滚；其他相位只返回观察，不改变本地状态。
- OSS Lifecycle 保留策略：推理 1 天、训练 60 天、备份 30 天，并可从服务端读取校验。
- ActionTrail `LookupEvents` 服务端审计查询。
- 阿里云错误映射为 0008A 可观察失败，不伪装云端成功。

开发实现本身不创建云资源。真实云联调只在单独确认门后，以精确资源、验证路径和清理清单执行。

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
- EAS rollout 状态观察测试覆盖官方五态、Completed 健康判定、请求方法与路径，以及未知 Phase/负副本数 fail closed。
- `reconcile_rollout` 测试覆盖 Failed 自动回滚与补偿失败上抛；Pending/Running/Paused/Completed 不触发写请求。
- 凭据 Secret/Token 在 Debug 输出和错误消息中保持脱敏。
- `AliyunCredentials::from_env` 是唯一公开凭据入口，只接受 `SUPERNOVA_ALIYUN_PRINCIPAL_KIND=ram_user|sts`，拒绝缺失 token/错误组合，并调用 STS `GetCallerIdentity` 拒绝 root 或无 `user/`、`assumed-role/` 的 ARN；`from_ram_user`/`from_sts` 仅作为内部单测构造，静态构造仅限测试。
- OSS bucket 名与 `supernova/` 对象前缀在发出任何带签名请求前校验；写入失败后的补偿删除失败会合并到返回错误。
- PAI 模型名、制品 Bucket 与制品路径、DLC 门禁 Bucket/前缀、EAS 服务名必须属于 `supernova-*` 或 `supernova/`；ActionTrail 只允许按 `supernova-*` 或 `supernova/` 资源名查询，禁止账号级和仅按云服务名查询。
- DLC `Succeeded` 不能绕过门禁；缺少验签器、签名无效、未绑定 job 或未通过冻结 `GateReport` 时失败，门禁报告桶必须是 `supernova-*` 专用桶。
- EAS 模板构造时要求同时包含 `${MODEL_VERSION}` 与 `${PERCENT}`，且在任何云写入前完成校验。
- EAS 恢复快照逐项核对 model/version、previous 配对与 canary 映射。
- EAS 正向提升使用 rollout 100%，canary 回滚删除 rollout，版本回退 API 只用于回到较小稳定版本。
- EAS 提升目标版本必须大于当前版本，回滚目标必须更小，恢复快照拒绝非递减的 previous/active 组合；提升后 label 更新失败时补偿会删除 rollout 并尝试恢复旧版本，两个补偿失败都会合并报告。
- EAS rollout 观察把官方五态映射为类型；`Completed` 才是健康完成，`Failed` 可由控制面触发回滚，缺失或未知 Phase 返回错误。
- ActionTrail 查询与 OSS Lifecycle apply/verify 均有本地 HTTP 契约测试。
- `cargo fmt --all -- --check`、严格 Clippy 与 macOS/Windows 交叉编译通过。

## 风险

**极高，one-way-door。** 涉及真实屏幕隐私、云端数据、跨境、模型安全和删除承诺；本轮代码完成不等于生产安全认证。未获专项批准不得执行真实云资源写入或生产链测试。

## 受控联调记录（2026-12-22）

### 隔离与清理

- 测试 RunId：`supernova-dev-20261222-0105`；区域：`cn-shanghai`；负载仅为合成 JSON。
- 预检发现并全程避开：Gantt Dashboard 北京 ECS `101.201.208.170`、RAM 用户 `gantt-directmail` 与策略 `GanttDirectMailSendOnly`；OSS `yancey-blog-images`、`yancey-blog-musics`。
- 创建并清理：`supernova-dev-20261222-0105-inference|training|audit` 三个 OSS Bucket、专用 RAM 用户/策略/AccessKey、PAI Workspace `supernova_dev_20261222`、模型 `supernova-ui-dev-20261222` 与版本 `1.0.0_bbbbbbbbbbbb`。
- 临时 AccessKey 已删除且在 Cloud Shell 中销毁；RAM 用户、策略、PAI 版本/模型/Workspace、OSS Bucket 删除均返回成功。
- 清理后回读：OSS 只剩两个原博客 Bucket；RAM 只剩 `gantt-directmail` 和 `GanttDirectMailSendOnly`；上海 PAI Workspace 为空；EAS 服务为 0；北京 ECS 仍只有 Gantt 实例；无 ActionTrail Trail。
- KMS 服务已启用，唯一推理测试密钥已进入 7 天计划删除，状态为 `PendingDeletion`，删除时间 `2026-12-29T01:26:11Z`；未声称已物理删除。

### 真实 API 结果

- OSS：`online`、`index`、`cache`、`backup` 四个对象写入成功；读回均为 `x-oss-server-side-encryption=KMS` 且 KeyId 匹配；第二次写入被禁止覆盖；4 条生命周期规则读回一致；删除后 `object_exists` 全为 false。
- 真实 OSS 拒绝带 `<?xml ...?>` 声明的 Lifecycle 请求体并返回 `MalformedXml`；去掉 XML 声明后服务端接受。适配器已修复并增加回归断言。
- PAI：Workspace、Model、ModelVersion 创建成功。真实 API 拒绝 `FrameworkType=Pytorch`，合法值为 `PyTorch`；适配器已修复并增加回归断言。该手工探针早于复审后的路径门禁；最终代码要求制品 URI 路径也位于 `supernova/` 下。
- ActionTrail：按 `supernova-dev-20261222-0105-inference` 查询只返回该 Bucket 的 6 条事件，未混入其他项目资源。

### 当轮尚未完成的生产验证（后续状态见下节）

- 账号 KMS 配额拒绝了第二把 CMK（`Rejected.LimitExceeded`），因此双 CMK 分区、训练桶写入和 KMS `AsymmetricVerify` 正路径没有真实联调；代码层仍拒绝共用同一 KeyId。
- PAI 版本更新被账号缺少 `AliyunServiceRoleForPAIWorkspace` 阻断；这不是请求体字段错误，后续需由账号管理员或控制台补齐服务链接角色后再验。
- 上海 EAS Resources/Services 均为空，DLC 也无默认 Workspace；未创建付费计算或空壳服务，因此真实 DLC 训练与 EAS `CreateServiceRollout` 提升/回滚仍需在具备计算资源后完成。
- EAS 适配器现已通过 CLI 官方元数据核对 `DescribeServiceRollout` 的 `Rollout.Status` 五态、revision 与副本字段，并提供强类型观察；真实 EAS 服务响应与达到 Failed 后的控制面自动回滚仍需计算资源补齐，当前不能把提交成功等同于实例已健康。
- 上述项目完成前，0008B 只能标记为“适配器完成，部分生产链已验证”，不能标记为完整生产联调完成或 v1.0.0 就绪。

## 后续受控验证与决策（2026-12-23 CST）

本轮只使用合成元数据。`BenchmarkPassed=true`、`metrics=1` 等值仅是 API 契约探针字段，不是模型评测结果、训练产物或发布批准。

### PAI ModelVersion Update：已验证并清理

- 先用只读 `ListWorkspaces` 确认 `cn-shanghai` 返回 0 个 Workspace；随后创建隔离 Workspace `supernova_dev_1716`（ID `1635303`），没有复用冲突的旧名称。
- 创建 `supernova-ui-dev-20261222-1716` 模型和版本 `1.0.0_aaaaaaaaaaaa`，初始 `ApprovalStatus=Pending`。请求体沿用适配器的合法 `PyTorch` 值、合成模型元数据，以及 `supernova-*` 名称、`supernova/` 制品路径门禁。
- 新 Workspace 名本身没有解除更新错误。`UpdateModelVersion` 仍返回 `EntityNotExist.Role`，缺失角色是 `AliyunServiceRoleForPAIWorkspace`。
- 阿里云官方服务关联角色文档说明该角色应由 PAI 服务创建；对丢失授权，应通过服务授权入口恢复，不应手工伪造同名普通角色。通过 RAM `CreateServiceLinkedRole`、服务身份 `aiworkspace.pai.aliyuncs.com` 创建官方服务关联角色成功。PAI 控制台开通基础服务时另创建了 `AliyunServiceRoleForPaiAutoML` 与 `AliyunServiceRoleForPaiEas`；未创建 root AccessKey。
- 角色就绪后重试 `UpdateModelVersion` 返回成功，RequestId `01A29ECA-212D-5F4B-97EE-0E69B48A99A0`。随后 `ListModelVersions` 读回同一版本为 `ApprovalStatus=Approved`、`ExtraInfo.SupernovaStatus=signed`，更新后的描述与指标存在。由此确认真实阻断是服务关联角色，不是新 Workspace 名、版本名或请求体。
- 清理：删除版本、模型、Workspace 均成功；清理后 `ListWorkspaces` 回读 `total=0`，EAS 服务数回读 0，OSS 仍只有原先两个博客 Bucket。DLC `ListJobs` 因无默认 Workspace 返回 `OperationForbidden`，本轮未创建 DLC 模板、作业或计算资源。
- 保留：官方 PAI/RAM 服务关联角色属于账号级平台授权，供 PAI 功能持续使用。它们不是 Supernova 的长期程序凭据；长期应用凭据边界不变。

### KMS：查到付费路径，本轮不购买

- `DescribeKey` 回读唯一测试密钥仍为 `PendingDeletion`，计划删除时间 `2026-12-29T01:26:11Z`；`Origin=Aliyun_KMS`、`ProtectionLevel=HSM`、`KeyUsage=ENCRYPT/DECRYPT`。它占着当前账号可用 CMK 配额，也不是 `SIGN/VERIFY` 用途密钥。
- `ListKmsInstances` 回读 0 个实例，`GetDefaultKmsInstance` 返回空。控制台明确提示共享版 KMS 已进入 EOFS/EOS 阶段并要求迁移至 KMS 实例；未找到旧共享版自助提高 CMK 数量的免费入口，也未提交工单或申请配额。
- 只读打开上海地域“购买专属 KMS → 软件密钥管理”报价页，未加入清单、未购买。页面默认推荐配置选择 1 个月时显示 `¥6,497.00`；关闭可选国密模块后仍显示 `¥5,997.00`。该数字是当时页面报价，未逐项压到最低配置，续费与价格变化以阿里云下单页为准。
- 决策：本轮不购买专属 KMS、不申请提额。成本与当前只做契约验证的收益不匹配。后续若要完成双 CMK、训练隔离与 `AsymmetricVerify` 正路径，需要你明确选择付费专属 KMS，或授权另询是否有临时测试配额；在此之前继续保留“未做真实验签正路径”的限制。

### DLC / EAS 付费算力：本轮不创建

- 官方公开计费资料显示：DLC 公共资源按任务占用时长计费，任务结束或停止后停费；上海 `ecs.g6.2xlarge`（8 vCPU/32 GB）文档示例为 `2.02 CNY/小时`，示例 1 分 15 秒约 `0.042 CNY`，属低成本容器训练入口。
- EAS 公共资源按实例占用分钟计费；官方文档示例费率为 CPU `0.194 CNY/核/小时`、内存 `0.024 CNY/GB/小时`，例如 2 核 4 GB 约为 `0.484 CNY/小时`。资源拉起即计费，即使没有调用；启动失败在资源占用期间也计费，异常时最多自动重试 48 小时，必须停止或删除服务才停费。系统盘和公网、OSS、SLS 等可能另计费。Serverless 低调用模式在官方文档中仅明确列 SDWebUI，不能假定适用于 Supernova 服务。
- 当前收益仍受限：DLC 适配器需要预先存在的模板、可运行镜像/命令和写入 `supernova/` 门禁报告的真实作业，完成后还必须通过可信 `AsymmetricVerify`；现有唯一密钥处于加密用途删除窗口。EAS 适配器需要已创建的服务、至少两个可用模型版本、可加载制品与 rollout 模板；本轮代码只覆盖更新/观察/回滚，不负责创建首个 EAS 服务。
- 决策：暂不创建最小 DLC 作业或 EAS 付费服务，不为一个尚不能闭环的探针占用计费资源。先补齐可验签密钥、训练模板/镜像、EAS 初始服务和模型制品；之后可在你确认具体规格、地域、小时上限与删除责任后，再开一个仅运行数分钟的公共 CPU 资源做真实 `CreateJob/GetJob/CancelJob` 与 `DescribeServiceRollout` 五态探针。

### 更新后的边界

- 0008B 已补上真实 PAI 版本更新与官方角色恢复证据，但仍是“适配器完成，部分生产链已验证”。
- 未完成：第二把 CMK、训练桶写入、KMS `AsymmetricVerify` 正路径、真实 DLC 训练作业、真实 EAS 服务创建/rollout 提升/失败回滚。不得把本轮合成 `Approved` 元数据或公开报价视为这些能力的生产证据。
