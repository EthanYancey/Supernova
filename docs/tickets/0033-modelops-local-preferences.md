# 0033 - 本地 ModelOps 状态与自动更新偏好

## 问题

`0008A` 控制面已有当前/候选模型、发布计数和账号级自动更新开关，但桌面壳没有展示，也无法让用户关闭自动更新。本轮只接本地确定性状态，不启用云端账户、推理、训练、下载或安装。

## 交付

- 壳持有真实 `DeterministicModelOps`，本地桌面身份仅作为偏好命名空间 `local-desktop`；云推理和训练授权保持关闭。
- `get_model_ops_status` 返回 active/canary 模型（可空）、发布数、自动更新偏好、云推理/训练授权状态与偏好读取错误。active/canary 为 `none` 表示当前本地控制面没有发布模型。
- `set_model_auto_update(enabled)` 先把 `supernova.model-preferences/v1`（`autoUpdate`）原子写入应用配置目录，再调用 `ModelOps::set_auto_update`；写入失败时不改变内存状态。
- 偏好文件最大 64 KiB，严格字段与 schema 校验。损坏或读取失败时默认关闭并显示警告；成功写入后清除警告。缺失文件沿用控制面默认值 true。
- 设置区显示 Local Model Control 状态、自动更新复选框与显式错误；操作失败恢复原勾选值。新增静态与动态中英文文案。

## 验收

- Rust 回归：缺失偏好默认 true；持久化 false 后重新加载 false；严格校验损坏/未知字段/超大文件；写失败不改内存；状态字段来自真实 ModelOps 实例。
- UI 回归：启动读取并渲染状态；关闭自动更新成功持久化；失败恢复勾选并显示错误；读取警告显示且关闭自动更新；中英文静态/动态文案；异步按钮恢复。
- 全量 Rust/Node/Windows Clippy 与文档门禁保持通过。

## 风险门与回退

- 风险门：`two-way door`。不连接云、不下发模型；仅本地布尔偏好与真实内存状态展示。回退为撤回本工单提交，遗留偏好文件无执行作用。
