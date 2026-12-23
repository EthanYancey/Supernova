# 0016 - 派生层 mask/alpha 精修

## 决策

- 用户选择的 v1.0.0 范围：允许修剪裁片边缘、清除混入背景与修正透明 alpha。
- 原始冻结帧与原始 mask 资产不可修改；精修只产生独立派生 mask，来源固定为 `user_provided`。
- 画笔重绘、inpaint、颜色调整、克隆修复与生成补全仍排除。

## 范围与接口

- 新增 `crates/mask-refinement` 纯 Rust 模块。
- 从 8 位灰度 alpha 或灰度 PNG 创建派生 mask。
- `set_alpha(x, y, value)` 修单像素；`fill_rect(rect, value)` 清理边缘/混入背景。
- `to_grayscale_png()` 输出派生灰度 PNG；`base_alpha()` 始终保留原始值。
- 序列化恢复只接受 `user_provided`、非空来源、非零尺寸和长度匹配的 alpha。

## 验收

- 修改派生 alpha 后原始 `base_alpha` 不变。
- 越界坐标、越界矩形、零面积矩形显式失败且不修改 alpha。
- PNG 编解码往返保持像素与尺寸。
- 伪造 `observed` 来源或长度不匹配的 JSON 反序列化失败。
- 全工作区测试、格式与严格 Clippy 通过。

## 实现记录

- 核心模块与 3 项测试已完成；T16 在桌面画布中接入原 mask 选择、编辑手势、派生资产保存和导出仍为后续工作，因此工单保持 `in_progress`。

## 风险

**中高。** 派生 mask 会改变导出透明度；必须保持原位图不可变并明确来源，不能把它伪装成观察结果。
