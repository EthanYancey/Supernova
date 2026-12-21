# 0004 - 完整可信观察结构引擎

## 范围

从冻结证据生成完整观察结构：对象、语义角色、mask、父子、遮挡/Z 顺序、可见状态、来源、置信度与未知块。保证稳态 P95 小于 2 秒，不含 C 生成内容。

## 依赖

- `0003`

性能摸底 `0001` 可并行，不作为启动阻塞项。

## 影响模块

- `crates/structure`
- `crates/inference`
- 平台推理适配器
- benchmark 数据集工具

## 验收

- 输出 schema 区分 `observed`、`user_provided`、`inferred`、`generated`、`unknown`。
- 完全或部分遮挡区域不得伪造成观察内容，未知区域有边界和状态。
- 两平台稳态完整基础树 P95 `<2s`，并保持冷启动就绪 P95 `≤15s`。
- 标准网页和常见原生 UI 的目标对象、层级、遮挡和可见状态达到 SPEC 第 7 节门槛。
- 任何失败必须返回显式错误或未知，不得以成功状态返回空树。
- 基准结果可按证据、模型版本、平台和硬件重现。
- 单帧是必要输入；短时序只增强观察、遮挡、状态与身份结论。

## 实现记录

- 已确定主路径为无障碍树优先、确定性像素/布局兜底；v1 的 2 秒基础树不调用生成模型。
- 已完成：`ObservedStructure` schema、归一化几何校验、父子/Z 顺序/遮挡一致性检查、来源白名单、显式未知区域、未覆盖区域确定性补齐、旧 `StructureTree` 投影、无障碍快照与冻结证据/主帧绑定校验。
- macOS 已实现 `MacOsAccessibilitySource`：按当前捕获目标窗口 ID 定位进程和窗口，校验窗口几何与目标帧宽高比例，读取 AX 角色/标签/状态/父子/布局，并按实际 Retina/像素比例转换为帧相对像素；权限拒绝、AX 不可用、无法确定比例和窗口变化均显式失败。
- Windows 已实现 `WindowsAccessibilitySource`：通过 UI Automation 原始视图遍历控件，读取 Common Control Type、名称、Automation ID、启用/焦点/离屏状态，并按目标帧比例校验/转换窗口相对布局；已通过 `x86_64-pc-windows-gnu` 交叉编译检查。
- `build_with_assets` 可基于哈希绑定的主帧 RGBA 生成真实 PNG crop 与 mask；节点使用确定性 `contrast-v1` 前景对比 mask，未知区域使用 `region-v1`，无对比时回退全量 mask；输入像素尺寸或帧哈希不一致时拒绝生成。
- `supernova-observation::freeze_and_build` 在任何冻结前先抓取未绑定无障碍快照，再冻结像素并绑定 evidence/主帧，拒绝时间在帧之前或冻结之后的快照，最终构建结构/资产并再次校验全部绑定一致。
- 新增 `structure_bench` 可复现暖引擎基准；Apple M4 上 128 节点/1440x900 合成输入 P95 为 543.559 ms，512 节点上限检查 P95 为 673.783 ms，记录见 `docs/bench/0004-structure-engine-lower-bound.md`。该结果仅是暖引擎下限，不替代真实任务、冷启动或 Windows 验证。
- `build_temporal` 可在主帧结构之外记录其他冻结帧的身份 IoU、状态变化、可见性变化及非主帧出现项；不会用后续帧覆盖主帧状态、几何或遮挡结论。
- 新增 `structure_eval` 数据集评测器，输出 precision/recall、角色/状态/父子/可见性、bbox IoU、来源冒充和空树失败；合成样例工具验证记录见 `docs/bench/0004-evaluation-harness-sample.md`。
- `build_with_assets` 增加确定性像素/布局兜底：对 AX 未覆盖且不属于显式未知区的高对比区域生成 `visual_region` 节点；不使用语义猜测，来源为 `observed`，最多 32 个区域，其余空间继续保留 `unknown`。
- 生产适配器不再把遍历序号当真实 Z 顺序；没有平台 Z 证据时写 `Z_INDEX_UNKNOWN=-1`，重叠节点标为可见性未知；只在平台提供明确 Z 的合成/后续输入上推断遮挡。遍历深度/节点数超限、无效节点、非明确“无下一元素”的 UIA 错误均显式失败，不再静默截断。
- 遮挡面积改为多个遮挡矩形的并集计算；`ObservedStructure` 反序列化强制运行信任校验，并要求主帧对象与未知区并集覆盖完整帧。旧 `StructureTree` 投影明确标记为有损，完整几何/mask/confidence/可见性仍以 `ObservedStructure` 为权威。
- crop/mask 资产路径哈希包含 evidence ID、frame ID、对象 ID，跨证据不会碰撞；观测管线最终校验所有 crop/mask/unknown 引用均存在。平台坐标只接受已知 Retina/DPI 倍率，拒绝任意统一缩放；Windows COM 初始化配对释放。评测报告含平台分组。
- BaseTreeVersion v2 已切换为直接持久化 `ObservedStructure`；归档、项目保存、版本比较和结构包导出均使用完整观察结构。旧 `StructureTree` 仅按需派生给纠错/合同兼容视图，不再作为第二事实源；`structure.json` schema 升至 `supernova.structure/v2`，导出同时打包版本引用的 crop/mask/unknown 资产。
- v2 审查加固：observed node 与 unknown 两组 ID 强制互斥；项目保存和导出共用版本引用的 crop/mask/unknown 资产枚举；归档校验 payload 主帧与已分析帧均属于冻结快照；版本比较单独报告 unknown 变化；任务合同草稿直接从 `ObservedStructure` 读取目标几何、资产引用和置信度。
- 产品决策 B：当前没有真实用户，开发期内部 v1 数据不迁移、不保留兼容读取；直接硬切 v2。v1.0.0 正式发布后的只读回放承诺从首个发布 Schema 起算。
- 2 秒结果中的生成内容会被拒绝；空无障碍结果不会伪装成成功空树，而是产出明确 `unknown` 区域。
- 当前未完成：复杂透明/遮挡/语义shape mask（当前为确定性对比 mask）；300 项真实任务数据与双平台 P95 测量；macOS 真实授权窗口端到端验证；Windows 实机运行验证。

## 风险

**高，one-way-door。** 模型质量、CPU/GPU 推理、跨平台一致性和错误来源标签直接影响用户信任。
