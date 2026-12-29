# 0015 - 完整原生工作台与项目操作界面

## 范围

- 将冻结证据、观察树、未知区、纠错层、版本切换、项目保存、回放、任务合同和导出接入原生工作台。
- 保持 observed、user_provided、inferred、generated、unknown 来源可见；编辑操作必须走已有带校验的领域 API。

## 当前进度

- 已完成只读结构展示：`get_latest_structure` 从内存中的最新 `ObservedFreeze` 映射观察对象和未知区，页面显示角色、标签、状态、来源、可见性、置信度、bbox。IPC 不返回像素。
- 已完成观察节点重命名：`rename_structure_node` 构造既有 `CorrectionLayer` 的 Rename 记录，再通过 `inherit_corrections` 得到有效视图；原冻结结构与原 `ObservedStructure` 标签、来源保持不变，有效标签和 `user_provided` 来源显示在树中。新 Freeze 或 Clear 清空内存修正层。
- 已扩展角色与状态修正：`set_structure_role`、`set_structure_state` 复用同一修正层重放路径；空状态显式写为 `null`。回归测试连续应用 Rename + SetRole + SetState，确认有效视图更新、来源为 `user_provided`，冻结原标签/角色/状态未变。
- 已扩展父级、Z 顺序、备注与排除：`reparent_structure_node`、`reorder_structure_z`、`add_structure_note`、`set_structure_excluded` 复用同一修正层；循环父级与负 Z 由核心校验拒绝。回归连续重放 Rename + SetRole + SetState + ReorderZ + AddNote + Exclude，冻结原结构仍只读。
- 已增加 LIFO 撤销：`undo_last_correction` 弹出一条修正记录并重放剩余层。回归确认撤销 Exclude 后节点恢复可见，之前的 Note/Rename 仍保留。
- 已增加 Merge 与 Split：`merge_structure_nodes`、`split_structure_node` 写入现有修正层；视图过滤被替换的冻结节点，并把新的合成目标显示为 `derivedNodes`，明确无原始几何且来源 `user_provided`。
- 回归验证合并两个原始节点后 `nodes=0/derivedNodes=1`、拆分后保留未改原始节点并生成两个派生目标，冻结原结构仍含两个原始节点。
- 已增加 Redo：Undo 将记录压入 LIFO Redo 栈，Redo 重放并恢复后续修正；任一新修正清空 Redo，新 Freeze/Clear 清空两栈。回归验证撤销 Exclude 后 Redo 恢复排除状态且 Redo 栈清空。
- 已增加显式本地项目保存：页面提供目录输入与 Save Project 按钮；后端把冻结原始帧、观察结构、crop/mask、当前修正层与派生 mask PNG 写入 `ProjectStore`，随后 `ProjectStore::load` 回读。回归覆盖证据、版本根、修正层、原始帧及资产字节、派生 mask、capture 帧哈希与裸 asset SHA-256 的区分、连续保存追加 revision、锁冲突失败不替换旧 revision、无冻结/空目录/缺资产/错误哈希显式拒绝。
- 已支持向已有项目追加不同冻结证据：旧证据、资产和合同保留；新证据冲突的 crop/mask/派生 mask 使用 `assets/evidence/<id>/...` 命名空间，打开默认选择最近创建的证据。回放区新增证据选择器，切换后按该证据重放版本；版本比较、合同批准和导出均携带当前 evidence ID。同一证据重复保存只追加新的修正层，Undo 后试图删除已持久化修正会显式拒绝且旧 revision 保持。回归覆盖双证据保存、旧/新资产共存、命名空间化派生 mask、证据切换、按证据合同/导出路由、跨版本打开与修正层逐次追加。
- 已增加 Load Into Editor：回放区把当前证据/版本显式载入内存编辑器，恢复 raw RGBA 帧、观察结构、引用资产和已持久化修正；命名空间化 mask 也可继续精修。保存追加新修正层并生成 revision，重开后有效视图保持；Clear/新 Freeze 丢弃编辑目标。回归覆盖命名空间版本载入、继续 Rename/Note/派生 mask、保存后重开、再次载入与继续追加。
- 已增加 revision 历史选择与恢复：回放区列出全部 revision，旧 revision 可恢复为新的最新 revision；历史文件保留且校验不变。当前/未知 revision 显式拒绝。回归验证恢复旧快照不包含后来修正、历史 revision 文件仍保留原修正、revision 列表追加且失败不写盘。
- 已增加反馈驱动子版本创建：只有匹配版本已载入编辑器后按钮才可用，反馈摘要必填；子版本保持相同 evidence/observed 基础载荷，复制当前修正为独立层并记录反馈，成功后释放编辑器。回归验证父子版本、反馈、修正层复制、基础 provenance 保持 observed，以及纯 Note 修正也可随层传递。
- 已增加候选层 UI：回放区可生成 inferred 候选，逐项显示 provenance/confidence/bbox/review，并提供 Accept/Reject；审核后刷新列表并保存 revision，不修改 observed base。回归覆盖生成参数、候选列表、接受请求、状态刷新和已审核节点拒绝重复审核。
- 已增加 Import Model JSON：打开项目后可输入候选 JSON 路径并导入，成功刷新候选列表、provenance/confidence/bbox/pending 审核按钮及 revision，失败显示后端拒绝原因且保留重试。回归覆盖未开项目禁用、空路径零调用、路径/evidence/version 参数、列表与状态刷新、成功和失败后的按钮状态。
- 已增加原生层级树交互：根/子/派生节点按深度优先缩进显示，Collapse/Expand 只改变本地可见行并隐藏完整后代，Select 回填编辑器字段且高亮当前行，Merge 复选框按树顺序生成多目标；交互不调用后端。回归覆盖三级树折叠/恢复、aria-expanded、选择字段与高亮、勾选/取消、Merge 参数和刷新后的派生组。
- 已增加 Import Bundle 界面：Local Project 区提供 bundle 目录与新项目目录输入，导入后打开新 revision；回归覆盖路径参数、状态提示与 replay 刷新。
- 已增加派生 mask 画布：加载选中 mask 的 PNG 预览，按画布缩放把 pointer 坐标映射到 mask 像素，支持 alpha 与有界半径画刷；保留数值坐标 Apply/Reset。回归验证预览 PNG、单像素/半径填充、越界拒绝与前端 canvas 映射。
- 已增加交互式几何输入：节点选择器显示/预填归一化 bbox，Set Geometry 提交到独立修正层；Split 后无几何派生节点也可赋予 user_provided bbox。回归验证观察节点和派生节点视图更新、基础 bbox 不变、基线冲突与越界拒绝。
- 已增加导出后 Verify Export：按钮仅在成功导出后出现，调用后端重新核对 manifest 哈希、大小与资产类型并显示校验结果。回归覆盖按钮显示、导出目录参数、校验结果与失败路径由核心哈希回归覆盖。
- 已增加 Verify Project：打开项目后显式逐 revision 校验历史，显示 revision 数量、最新 revision 和列表。回归覆盖按钮状态、打开目录参数与结果渲染；核心测试验证历史损坏报错且最新 revision 仍可读。
- 已增加只读项目打开/回放：Open Project 读取最新 revision 并显示证据、版本生成元数据、计数、冻结节点/未知区以及应用修正层后的有效树；`open_project` 不依赖 `ShellState`，不会重新触发采集。回归验证保存后重开能恢复 `user_provided` 有效标签，空目录、缺失项目和损坏 revision 显式失败并清空旧回放。
- 已增加版本切换与比较：回放区列出全部版本 ID、深度、状态与存储的 current 标记；切换版本只读重放该版本的生成元数据、修正层与有效树，并保留显示存储 current 指针。Compare 展示两版本的证据/载荷一致性、祖先关系以及目标/未知区差异。回归用双版本项目验证 v1 修正层重放、v2 新载荷、unknown version 拒绝与 revision 不变。
- 已增加显式 Make Current：查看旧版本时按钮可用，点击后调用 `set_current_project_version` 生成新 revision 并移动 current 指针；历史树、修正与资产保持，当前版本按钮禁用重复切换。回归验证 current 持久化、revision 追加与未知版本失败不写盘。
- 已增加版本状态控制：回放区显示所选版本的 `draft/accepted/rejected`，仅当用户改动后启用 Set Status；保存后重新加载同一 evidence/version 并更新比较结果。回归验证接受状态持久化、未改动禁用、非法状态拒绝与 revision 追加。
- 已增加任务合同与便携导出界面：表单收集 task ID、目标、已观察目标、动作、禁止项和完成条件；Preview Draft 显示完整或澄清问题，Approve & Save 仅在合同完整且用户点击后批准并写入新 revision。导出选择已批准合同、新目录和 annotated PNG 来源，生成 manifest、结构/版本/修正 JSON、task JSON/Markdown、原始 RGBA 帧、观察资产和派生 mask，并展示返回的 Markdown。回归覆盖不完整草稿零写入、完整草稿预览、批准持久化、重复合同拒绝、真实 RGBA/派生 mask/显式 annotated 导出、manifest 校验与重复输出拒绝。
- 已增加合同草稿持久化：Save Draft 将不完整或完整但未批准的合同写入新 revision，接着可以同一 task ID 继续更新或批准；批准后合同不可再被草稿覆盖。回归验证 `requires_clarification` 落盘、批准原地替换同一 ID、已批准合同拒绝替换、未知草稿拒绝及 revision 序列。
- 已增加显式剪贴板写入：导出成功后显示 Copy Task Markdown 按钮；命令拒绝空白文本并经官方 Tauri clipboard manager 写入系统剪贴板，返回复制字符数。回归验证空内容拒绝且 Markdown 原样保留；真实按钮点击与系统剪贴板端到端交互仍归桌面 UI 自动化任务。
- 已通过视图映射与 camelCase 序列化单测；页面使用 `textContent` 构建节点，避免注入。
- 已增加 `scripts/test_shell_ui.mjs` 前端交互回归：在 Node `vm` 中执行真实内联脚本并注入最小 DOM/Tauri IPC 桩，157 项断言覆盖初始状态、自启动持久化/失败回滚、原生目录/JSON 路径选择/取消/错误、Freeze、派生 mask 预览/画刷、几何 bbox 编辑、层级展开/收起/选择/多选 Merge、候选生成/审核/模型 JSON 导入、Save/Open/Import Bundle、revision 恢复/项目历史校验、证据选择、版本重放/比较/设为当前/状态更新/载入编辑器/反馈子版本、合同预览/草稿持久化/批准、便携导出/显式 annotated 选择/校验、Markdown 复制和失败打开清空旧回放。
- 已增加冻结帧叠加层：主帧只从最新内存冻结证据读取并编码为 RGBA PNG；画布绘制 observed/derived 目标框、选中高亮、排除虚线框与未知区虚线框。筛选变化只重绘可见框；点击按 bbox 面积从小到大选择，同一点重复点击循环穿透重叠目标，并复用现有编辑目标选择，不写修正层或版本。回归覆盖 PNG 像素回读、无冻结/绑定错配拒绝、重叠循环、无目标提示、筛选重绘、清空与错误恢复。
- 未完成：真正模型驱动的重新生成树、托盘菜单真实点击自动化；原生目录/文件选择器已由 0018 接入。

## 风险

**高，one-way-door。** 编辑必须同时维护不可变证据、来源和修正层；跨层误写会破坏可信度。
