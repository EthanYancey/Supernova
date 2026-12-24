# 0021 - 客户端 UI 语言设置

## 范围

- 默认简体中文；Settings 提供简体中文 / English 切换，偏好保存在本机 WebView localStorage。
- 覆盖主要静态界面标题、按钮、面板说明、操作选项和状态初始文案；后端错误码/诊断原样保留，不翻译证据内容。
- 不访问网络、不改变证据/项目数据、不自动重启。

## 验收

- 首次启动 `<html lang="zh-CN">` 且语言选择器为简体中文；切换 English 后主要控件恢复英文，再切回中文。
- localStorage 读取失败时回退 zh-CN；非法值回退 zh-CN。
- 原有交互回归、Rust、发布、格式和 macOS/Windows 严格 Clippy 通过。

## 实现记录

- `<html lang>` 默认 `zh-CN`；Settings 新增界面语言选择，支持简体中文与 English，偏好写入本机 `localStorage`，非法/不可用值回退简体中文。
- 静态界面标题、主要按钮、面板说明、操作选项与状态选项通过双语表切换；主要动态成功/拒绝/不可用状态通过 MutationObserver 与模板表实时中文化，切换 English 时恢复原文；证据内容、文件路径、后端错误原文保留技术诊断。
- UI 回归扩至 185 断言，覆盖默认简体中文、控件翻译与持久化、切换 English 恢复原文、动态成功/拒绝模板中文渲染。
- 输入框 placeholder 与 aria-label 已加入双语表并随语言切换；UI 回归扩至 187 断言。
