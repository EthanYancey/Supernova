# 0010 - 最小 Tauri 原生采集壳

## 决策

- 采用工单 `0001` 的初始候选 Tauri 2 + Rust 共享核心；本轮只绑定采集状态与 Pause、Resume、Clear。
- 桌面壳是隐私 one-way-door：应用启动后即运行采集控制器，必须继续遵守敏感窗口先判定、后取像素的边界。

## 范围

- 新增 `apps/shell` 可执行应用与 `ui/index.html` 最小状态页。
- 后台线程每 125 ms 轮询 `CaptureController`，向窗口发送 `capture-status`。
- 仅当状态、帧数或字节数变化时发送事件，避免 8 Hz 重复重建状态与读屏播报。
- `get_capture_status`、`pause_capture`、`resume_capture`、`clear_capture` 四个 Tauri 命令。
- 页面持续显示状态、内存帧数和字节数，并提供 Pause、Resume、Clear 按钮。

## 非目标

- 完整结构工作台、项目打开/保存、版本树、任务合同编辑与导出。
- 系统托盘、菜单栏常驻、隐藏窗口后继续显示采集指示、悬浮层。
- 显式自启动设置、安装包、代码签名、公证与自动更新。

## 数据流与失败模式

```text
CaptureController 轮询线程
  → capture-status 事件
  → HTML 状态、帧数、字节数
按钮 → Tauri command → CaptureController → 状态事件
```

- 控制器或状态锁中毒时命令返回错误，不报告虚假成功。
- 轮询错误不伪造成功状态；无论 `poll` 返回成功或错误，都立即发布控制器当前状态，因此后端错误显示为 `capture_unavailable`，不会保留过期的 `ready`。下一轮继续尝试。
- 仅状态码位于 `aria-live="polite"` 区域；帧数/字节数更新不触发读屏重复播报。
- 页面声明 `lang="en"`，并配置仅本地资源、内联样式/脚本与 Tauri IPC 的显式 CSP。
- 冻结、任务合同和云端能力不在本票范围。

## 验收

- `cargo check -p supernova-shell`、`cargo run -p supernova-shell` 与 macOS 全工作区测试、Clippy 通过。
- 应用实际启动并产生前台原生窗口；期间真实 `xcap` 探针能采集 Supernova 自身窗口并冻结非空证据。
- 页面包含 live region、三个已命名按钮和初始状态读取。
- 文档不得把最小状态页描述为完整桌面工作台、托盘或已打包产品。

## 实现记录

- 已新增 `apps/shell`、`tauri.conf.json`、`capabilities/main.json`、`ui/index.html` 及 32×32 PNG/ICO 图标。
- macOS 原生窗口实际启动成功。启动期间 `xcap_probe` 输出 `Captured(Accepted)` 并冻结 1 帧；随后停止进程。
- 全工作区 162 项测试通过；新增 Rust 单测验证 Pause → Resume → Clear 直接驱动真实控制器状态，前端启动时自检按钮可用性规则。`supernova-shell` 宿主机严格 Clippy 通过。
- Windows 交叉 Clippy 在 `tauri-build` 生成 Windows Resource 时被本机缺少 `x86_64-w64-mingw32-windres` 阻断，未宣称 Windows 壳已交叉编译或实机验证。
- 未通过 WebView 自动点击 Pause/Resume/Clear；Rust 命令与控制器状态转换已有自动化覆盖，DOM 按钮事件和 IPC 的端到端自动化留待后续桌面测试工具。

## 风险

**高，one-way-door。** 启动窗口即持续采集，且后续托盘/后台常驻会扩大误以为已暂停的风险。
