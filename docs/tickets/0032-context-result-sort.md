# 0032 - 上下文搜索结果排序

## 问题

上下文索引已返回 `updatedAtMs` 与任务标题，但结果固定按索引顺序显示。任务增加后，用户难以先看最近更新，也无法按标题或任务 ID 定位。

## 交付

- Context Directory 增加结果排序：最近更新优先（默认）、最早更新优先、标题 A-Z、任务 ID A-Z。
- 搜索得到结果后可在本地重排，不重复读取 index、不修改 bundle 或项目 revision。
- 排序对文本使用不区分大小写的稳定比较；时间相同时保留后端返回顺序。
- 新搜索替换当前结果；搜索失败清空结果与缓存；Verify 仍使用生成该结果的 context root。
- 新增排序控件的中英文静态文案与 aria 翻译。

## 验收

- UI 回归：默认按更新时间倒序、正序、标题排序、任务 ID 排序、本地切换不增加 IPC、Verify 使用原搜索目录、搜索失败清空缓存。
- 既有 context publish/search/verify/index-verify 与全量 shell UI 回归保持通过。

## 风险门与回退

- 风险门：`two-way door`。只读视图排序，回退为撤回本工单提交。

## Retro 回写

- `updatedAtMs` 由既有只读搜索结果携带；仅在 WebView 内排序，不扩展 index、Rust 命令或持久化格式。
