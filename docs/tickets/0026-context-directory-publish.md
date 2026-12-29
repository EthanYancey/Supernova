# 0026 - 本地上下文目录发布

## 问题

SPEC 要求批准合同写入下游可检索上下文目录；`supernova-context-bridge` 已实现 `.supernova/tasks` bundle + 原子 index，但桌面客户端只提供便携 ZIP/目录导出和手动复制 Markdown，没有暴露该发布路径。

## 交付

- 壳新增 `publish_project_context`：从已保存项目读取指定 evidence/approved task，构造 `annotated.png`、`evidence.png` 与合同引用的原始 crop/mask/primary asset，调用 `ContextBridge::publish` 到用户指定 context root。
- UI 增加 Context Directory、原生 Browse、Publish Context；成功后显示 task/bundle/task.json/task.md/manifest/index 与 clipboard reference。发布不自动修改剪贴板、不写项目 revision、不覆盖已存在 task bundle；索引锁/重复 task/一致性错误由核心显式返回。
- 仅已批准且属于当前 evidence 的合同可发布；未批准/跨 evidence/缺引用资产均失败。
- `search_context_directory` 读取并校验 `.supernova/tasks/index.json`，按 task ID/标题大小写不敏感搜索，返回 bundle 是否存在；最多 200 项、index ≤4 MiB，缺失/非法 index 或清除旧搜索结果显式处理。Context Directory 面板已移到全局区域，不打开项目也可搜索，失败/关闭项目回放保留搜索状态；Publish 仅在当前项目有 approved contract 时启用。
- `verify_context_task` 读取 bundle manifest，校验 task ID、必需文件及每个清单资产的流式大小/SHA-256；搜索结果提供 Verify 按钮，篡改/缺文件/错 manifest 在 `context-status` 显式拒绝。
- `verify_context_index` 读取并校验 `index.json`，一次检查全部 indexed bundle，返回 verified/total 与逐任务 failures；单个损坏任务不阻断其余检查，index 自身不可读或非法时整体失败。Context Directory 面板新增 Verify Index。

## 验收

- Rust 回归验证发布目录、task.json/task.md/manifest、index、证据引用资产、剪贴板引用，以及重复发布拒绝和失败不写 index。
- UI 回归覆盖空路径零调用、Browse、发布参数/成功/失败、独立搜索参数/结果/bundle 状态/错误清空、逐项校验成功/失败、整库校验成功/部分失败/index 错误/按钮恢复、重置项目后保留搜索状态；当前 226 条断言，全量门禁保持通过。
