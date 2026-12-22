# 阿里云项目隔离规则

本文件约束 Supernova 在同一阿里云账号内的资源边界。账号内已有其他项目不代表资源共享。

## 不可复用

- OSS Bucket、对象前缀、生命周期与访问策略。
- KMS CMK、别名、密钥版本与签名权限。
- RAM 用户、角色、策略、AccessKey 与 STS 身份。
- PAI AIWorkspace、模型、版本、DLC 模板或作业、EAS 服务或 rollout。
- ECS、VPC、安全组、磁盘、域名、证书、SLB、数据库、队列、缓存与服务器目录。
- ActionTrail Trail、日志库、审计查询条件与凭据。
- 其他项目的文件系统、进程用户、systemd 单元、Caddy 路由和环境变量。

## 已识别边界

- `yancey-blog-images`：个人博客 OSS Bucket，不读取、不写入、不改策略。
- `yancey-blog-musics`：个人博客 OSS Bucket，不读取、不写入、不改策略。
- Gantt Dashboard：`seekskills.online`、ECS `101.201.208.170`、RAM 用户 `gantt-directmail`、策略 `GanttDirectMailSendOnly`、`gantt-relay` 系统用户、`/opt/gantt-dashboard`、`/var/lib/gantt-relay`、SQLite、systemd、Caddy 与 DirectMail 配置。

## Supernova 命名与授权

- 云资源名以 `supernova-` 开头；对象键以 `supernova/` 开头。
- 推理、训练、审计与测试资源按用途拆分，不共用写权限。
- 资源和日志尽可能带 `Project=Supernova` 与 `RunId=<run-id>` 标签。
- 长期程序身份只能是专用最小权限 RAM 用户；短期任务可使用专用 RAM 角色签发的 STS 凭据。禁止 root AccessKey。
- 每个凭据只授予当前用途必需的动作和资源 ARN；不得使用账户级通配权限。
- 生产联调前后都执行账号资源清单核对，确认没有触碰其他项目资源。
- PAI 官方服务关联角色是平台级身份，不是可复用程序凭据。受控重试通过 RAM `CreateServiceLinkedRole` 为服务身份 `aiworkspace.pai.aliyuncs.com` 创建 `AliyunServiceRoleForPAIWorkspace`；PAI 控制台开通时另建了 `AliyunServiceRoleForPaiAutoML` 与 `AliyunServiceRoleForPaiEas`。这些角色保留给对应官方服务，不创建 root AccessKey，也不把它们当作 Supernova 应用凭据。

## 代码门禁

- `AliyunCredentials::from_env` 是唯一公开凭据入口，会调用 STS `GetCallerIdentity` 并拒绝 root/未知 ARN。
- OSS 写后端只接受 `supernova-*` Bucket 与 `supernova/` 对象前缀，并要求推理与训练使用不同对象前缀和不同 KMS Key。
- DLC 门禁报告只读取 `supernova-*` Bucket 内的 `supernova/` 前缀。
- PAI 模型名、制品 Bucket 与制品路径分别要求 `supernova-*`、`supernova-*` 与 `supernova/`。
- EAS 服务名只接受 `supernova-*`；提升目标必须更新、回滚目标必须更旧，提升补偿会删除 rollout 并恢复旧版本。
- ActionTrail 查询必须指定 `supernova-*` 或 `supernova/` 资源名，拒绝账号级与仅按服务名的查询。
- KMS KeyId、PAI WorkspaceId、DLC TemplateId 是平台不透明标识，无法从格式证明归属；部署时必须由独立创建记录、标签、RAM 资源 ARN 与清理清单共同约束。

## 清理

- 测试只删除带本次 `RunId` 的 Supernova 资源，不按模糊名称或跨项目标签批量删除。
- 删除后按资源类型重新读取并确认不存在或不可用。
- KMS 计划删除不可伪装成即时物理删除；报告保留实际计划删除窗口。
