# 0007 - 原生项目、回放与便携导出

> 2026-12-23 修复：真实 capture 帧哈希包含宽高，项目存储原按裸字节比较会拒绝真实帧；现统一按 capture 帧哈希校验，同时合同主资产仍使用裸字节 SHA-256。项目保存与导出夹具已改为同时覆盖两种哈希。

## 范围

实现本地项目保存/恢复、冻结证据回放、版本与修正层恢复、便携结构包和剪贴板结构化文本。不实现 PSD/SVG。

## 依赖

- `0003`
- `0005`
- `0006`

## 影响模块

- `crates/project-store`
- `crates/export-bundle`
- `apps/desktop` 项目与导出 UI

## 实现记录

- 原生 `supernova-shell` 已提供显式 Save Project 与只读 Open Project：保存把最新冻结捕获的全部原始帧、`ObservedStructure` 根版本、观察资产、用户修正层与派生 mask PNG 写入 `ProjectStore` 并回读；对已有项目保存新冻结证据时保留旧证据，并把新证据的 crop/mask/派生 mask 命名空间化为 `assets/evidence/<id>/...`。同一证据重复保存只追加新的修正记录层，拒绝删除或改写已持久化修正。打开读取最新 revision、列出全部 revision 并可把旧快照恢复为新 revision；默认重放最近创建的证据与选定版本，显示证据/生成元数据/资产计数和有效结构，不触发采集。回放区可切换全部已存证据，再切换该证据的版本并比较两版本的目标/未知区差异与祖先关系；版本比较、合同批准与便携导出均按当前选中的证据执行。用户可显式把旧版本设为当前版本，并设置 `draft/accepted/rejected` 状态，系统保留全版本树并在新 revision 持久化指针/状态。Load Into Editor 从项目资产重建原始 RGBA 帧、版本结构、资产与修正层，允许继续编辑并把新增修正/派生 mask 追加到该 exact evidence/version；Clear 或新 Freeze 释放编辑目标。合同草稿可保存到新 revision，后续同一 task ID 可继续更新或批准；已批准合同不可覆盖。便携导出生成 manifest、structure/task JSON、task.md、annotated.png、原始 `.rgba` 帧、观察资产与派生 mask；真实 capture 帧以 RGBA 字节校验，合同主资产仍为裸 SHA-256，捕获帧哈希保持独立。导出后用户显式点击 Copy Task Markdown，经官方 Tauri clipboard manager 写入系统剪贴板。回归覆盖 capture 风格帧哈希、crop/mask/原始帧/派生 mask、修正层恢复/追加/拒绝回滚、多证据资产命名空间、证据选择、按证据合同草稿/批准/导出路由、revision 查看/恢复/追加、锁冲突失败不覆盖旧 revision、双版本切换/比较/设为当前/状态持久化、载入编辑器继续修正/重开、真实 RGBA 导出、manifest 校验、重复输出拒绝、剪贴板空文本拒绝与缺失/损坏项目显式失败。
- 反馈驱动的子版本继续保持同一 evidence 与 observed 基础载荷，复制当前编辑器修正为独立修正层，记录父版本/feedback/generation，并保存为新 revision；该路径诚实标为 `local-correction-branch`，不冒充真实生成模型。
- 便携导出现可原地校验：`verify_bundle` 重读 manifest，逐文件核对大小、SHA-256 与资产类型并返回已校验元数据；壳内 Verify Export 展示 task/evidence/文件数。篡改内容、缺文件或非法资产类型显式失败。
- 导出 UI 提供 annotated PNG 来源选择：默认首个目标的 crop，也可显式选择观察节点的 crop/mask 资产；所选资产必须是有效图片并被复制为包内 `annotated.png`。
- 项目文档 v2 新增可选 `candidate_layers` 映射（旧文档缺省为空），加载时按 base version 与保留的 user-derived IDs 重新校验；候选审核产生新 revision，不修改证据、版本树或修正层。
- 便携包新增 `candidates.json`（`supernova.candidates/v1`），包含目标 evidence 的候选层及 Pending/Accepted/Rejected 状态；`verify_bundle` 重新校验 schema、evidence/base-version 绑定、base 冲突和保留 user-derived IDs。
- 新增 `import_bundle`：先完整 verify 包，再重建 `EvidenceArchive`、approved `TaskContract` 与 candidate layers，复制非保留 bundle 资产到新 `ProjectStore` revision；目标目录已存在时拒绝，不覆盖项目或包。
- 新增 `import_project_candidate_proposals_snapshot`：外部候选 JSON 通过相同 `CandidateLayer` 校验并确认每条 `evidence_refs` 绑定当前快照帧、base 目标或未知区后，只追加独立候选层与新 revision，保持 evidence、observed base、versions、corrections 和旧 revision 不变；重复 target ID 不再被映射静默覆盖，伪造引用不写盘。
- 项目历史可整体校验：`ProjectStore::verify_all_revisions` 逐 revision 加载并验证文档、资产与哈希，Verify Project 返回校验过的 revision 序列；旧 revision 损坏显式失败但最新仍可独立加载。

## 验收

- 保存并重开后，证据、版本树、当前指针、修正层、任务合同状态与生成元数据可恢复。
- 回放只读冻结证据，不重新触发屏幕采集。
- 便携包包含结构 JSON、标注图、透明裁片/mask、用户备注、任务合同和资源清单。
- 包使用相对路径和内容哈希；移动目录后资源仍可解析。
- 损坏、缺资产、schema 不兼容和部分写入时失败可诊断且不覆盖原项目。
- 导出器返回从 JSON 派生的结构化文本与任务引用；操作系统剪贴板写入由 ticket 0005 的桌面 UI 层负责。
- 不包含 PSD、SVG、视频或未授权云端数据。
- 核心库不自动删除 revision；显式项目/数据清理由桌面 UI 在用户确认后执行，并遵循删除规则与版本保留策略。

## 风险

**中。** 本地数据迁移和导出是用户资产，必须测试幂等、损坏和版本兼容。
