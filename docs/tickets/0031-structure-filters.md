# 0031 - 结构树视图筛选

## 问题

冻结结构同时包含 observed 目标、独立派生修正和未知区域。节点增多后，用户无法只查看特定角色、来源或未知区域；折叠树也缺少快速定位。

## 交付

- Observed Structure 增加视图筛选栏：关键词匹配 label、target ID、role、state；provenance 下拉筛选；Unknown only 只显示未知区域。
- 关键词大小写不敏感。未勾选 Unknown only 时，目标和未知区域各自按关键词与 provenance 过滤；勾选后隐藏全部目标，仅显示匹配的未知区域。
- 筛选只影响当前 DOM 渲染，不调用后端、不改冻结证据/修正层，并保留折叠状态、选中节点和 merge 勾选集合。
- 结构状态行显示 `Showing X/Y target(s) and A/B unknown region(s).`；清空结构时重置筛选控件。
- 新增静态文案、placeholder、aria 与动态计数状态的中英文支持。

## 验收

- UI 回归：label/ID/role/state 关键词、provenance、Unknown only、未知区域关键词、多条件交集、清空恢复全部、无额外 IPC、清空结构重置控件。
- 既有层级展开/折叠、选择、merge、语言和全量 shell UI 回归保持通过。

## 风险门与回退

- 风险门：`two-way door`。纯本地只读视图状态，回退为撤回本工单提交。

## Retro 回写

- 复用既有 `orderedStructureRows` 和树行渲染；筛选在有序行上收窄，避免复制层级逻辑或改变用户选择。
