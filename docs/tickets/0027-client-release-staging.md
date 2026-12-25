# 0027 - 客户端已验证发布暂存与回滚

## 问题

桌面客户端已能离线验签发布清单，但只能显示验证结果；用户无法在客户端把已验证产物纳入本地发布状态，也不能查看/回滚 previous。Node `release_update.mjs` 已有同 schema 的状态机，客户端应复用兼容格式而不依赖 Node 运行时。

## 范围

- Rust 命令 `stage_verified_release`：先完整复用客户端 Ed25519/平台/版本/产物校验，再复制到 `<state>/releases/<sha256>/<fileName>`，原子写 `state.json`。
- `rollback_staged_release`、`get_staged_release_status` 读取并重新校验磁盘产物；previous 损坏时回滚失败且状态不变。
- 状态 schema 与 Node 工具 `supernova.release-state/v1` 兼容；不下载、不安装、不执行产物。
- UI Offline Update Verification 增加 state directory Browse、Stage、Rollback、Status。

## 验收

- Rust 回归覆盖验签后暂存、升版 previous/active、重复/降级拒绝、回滚、previous 篡改拒绝、状态产物校验。
- UI 回归覆盖路径、成功/失败状态；全量门禁通过。

## 实现记录

- Rust 新增 `LocalReleaseState`/`LocalReleaseRecord`/`LocalReleaseHistoryEntry`，字段与 Node `supernova.release-state/v1` 对齐；`stage_verified_release_snapshot` 先完整验签，检查 active 产物与严格升版，再复制到 `releases/<sha256>/<fileName>` 并复核 SHA-256，临时文件后 rename 写 `state.json`。
- `rollback_staged_release_snapshot` 重验 previous 文件与 metadata；success 交换 active/previous 并追加 rollback history，corrupt previous 不改状态；`get_staged_release_status_snapshot` 重验 active 后返回。
- UI Offline Update Verification 增加 state directory Browse、Stage Verified Release、Rollback Release、Release State；文案纳入 zh-CN/en 模板。
- Rust 回归覆盖 Node 兼容 schema、首次暂存、同版本拒绝、升版 previous/active、active status、corrupt previous 回滚拒绝且不变、恢复后回滚与历史；UI 回归扩至 222 断言；全量门禁通过。
