# 0017 - 本地发布清单签名与回滚演练

## 问题与非目标

发布包已有本地 ZIP/DMG 与哈希清单，但没有可验证来源的签名更新描述，也没有可重复的暂存/回滚演练。没有 Developer ID、Windows Authenticode 或线上更新服务时，不能伪造正式签名或自动更新完成。本票先提供可离线审计的发布完整性工具，不接入网络下载、不修改已安装应用、不生成或提交真实发布私钥。

## 用户可见行为

- `release_update.mjs keygen` 生成 Ed25519 公私钥，私钥权限 `0600`，拒绝覆盖既有密钥。
- `sign` 对发布包计算大小与 SHA-256，生成绑定产品、通道、平台、语义版本、发布时间和产物的签名清单。
- `verify` 校验清单字段、Ed25519 签名、key ID、产物大小和 SHA-256；篡改任一签名字段或同尺寸产物均失败。
- `stage` 只在签名与产物校验通过后复制到内容寻址目录，要求版本严格递增且通道/平台一致，再原子替换本地状态。
- `rollback` 只切回磁盘上重新校验通过的前一发布；前一产物缺失或损坏时拒绝并保留当前状态。当前 active 产物损坏时仍允许恢复到完好的 previous。
- `status` 重新校验并返回 active 产物路径，不把状态文件存在当成产物完整。

## 架构与安全边界

- 工具：`scripts/release_update.mjs`，只用 Node 内置 `crypto` 与 `fs`。
- 清单 schema：`supernova.release-manifest/v1`；状态 schema：`supernova.release-state/v1`。
- 签名对象是固定字段顺序的 UTF-8 JSON 载荷，不包含 `signature`；未知字段、非法语义版本、非法路径或非 Ed25519 key 全部拒绝。
- 暂存产物路径固定为 `releases/<sha256>/<fileName>`；状态写入同目录临时文件后 rename。历史记录只追加 `stage`/`rollback`。
- 本工具是发布链的离线校验与演练组件。线上 HTTPS 下载、Tauri updater、密钥托管/轮换、撤销列表、Developer ID、公证与 Authenticode 仍未实现。
- 两个打包脚本在明确设置 `SUPERNOVA_RELEASE_PRIVATE_KEY` 时调用签名工具：macOS 为 ZIP/DMG 生成 `macos-arm64` 清单，Windows cross 为 ZIP 生成 `windows-x86_64` 清单；`SUPERNOVA_RELEASE_CHANNEL` 默认 `internal`。未设置时保持原打包行为并明确输出跳过签名。

## 验收

- `node scripts/test_release_update.mjs` 覆盖语义版本顺序、有效签名、字段篡改、同尺寸产物篡改、错误公钥、未知字段、通道不匹配、同版本重放、升版暂存、active 损坏时回滚、previous 损坏拒绝、失败不改状态、CLI 生成/签名/校验/暂存/回滚/状态和密钥不覆盖。
- `node scripts/release_update.mjs` 的六类命令只操作调用者指定的本地路径；测试与演练使用临时密钥，不写入仓库或线上。
- 全工作区既有 Rust、UI、格式与 macOS/Windows 严格 Clippy 门禁保持通过。
- 打包脚本 `bash -n` 通过；临时 Ed25519 密钥实测生成并验证 macOS ZIP、DMG 与 Windows cross ZIP 三份产物清单，演练密钥与清单随后删除。

## 风险

**中高，one-way-door。** 更新签名影响发布信任；当前只用于本地演练与离线校验，未获得正式发布授权，也不得把临时演练密钥当成生产密钥。
