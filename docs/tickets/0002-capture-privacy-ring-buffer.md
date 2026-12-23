# 0002 - 5 秒内存缓存与采集隐私边界

## 范围

实现双平台屏幕采集、最近 5 秒内存环形缓冲、变化感知采样、去重、暂停、清空、就绪状态和隐私排除。

不实现持久化、云端上传或结构模型。

## 依赖

- 无。可与 `0001` 并行；采集边界以 `SPEC.md` 为准。

## 影响模块

- `apps/desktop`
- `crates/capture`
- `crates/privacy`
- 平台采集适配器

## 验收

- 应用运行期间可回溯最近 5 秒；暂停、退出或崩溃退出后本机不可恢复。
- 静止画面约 2 fps，明显变化短时约 8 fps，重复帧去重；测试通过受控录屏验证采样和覆盖。
- 密码管理器、安全输入、受保护/DRM 内容、锁屏、系统授权弹窗和隐私窗口默认不进入缓冲。
- 用户可按应用/窗口排除；无法可靠判断敏感性时暂停采集并显示原因。
- UI 始终显示采集状态，支持立即暂停和清空。
- 不登录自启动；自启动仅有显式选项。
- 网络与磁盘监控测试证明缓冲不会自动落盘或上传。
- 达到 ticket 0001 确定的资源预算和热度保护阈值。

## 实现记录

- 已完成：5 秒内存环形缓冲、静态/活跃变化采样、精确重复观测时间刷新、稳定噪声不伪造捕获时间、按应用/窗口/标题排除、隐私判定先于像素抓取、封闭采集控制路径、暂停/清空/恢复、状态订阅与控制接口、隐私策略版本写入冻结证据、缓冲字节硬上限与失败关闭。
- macOS 已接入安全输入、锁屏会话和窗口共享状态检查。无法完成平台检查时保持 `unknown_privacy`，不会抓取像素。
- Windows 已接入原生隐私检查：读取当前输入桌面名称，查询观察窗口的 `GetWindowDisplayAffinity`，并通过 UI Automation `GetFocusedElement().CurrentIsPassword()` 读取焦点控件的密码分类。只读取布尔分类，不读取输入值、选中文本或光标。仅在桌面为 `Default`、affinity 查询成功且密码属性探测成功时放行普通窗口；affinity 非零（包括 `WDA_MONITOR` 与 `WDA_EXCLUDEFROMCAPTURE`）标为受保护内容；密码字段标为安全输入并暂停；`Winlogon` 安全桌面保守标记为锁屏/系统授权并暂停；任何缺失、空焦点或未知探测状态保持 `unknown_privacy`。桌面句柄在成功打开后的所有路径关闭，COM 初始化成功时配对反初始化。
- Windows 检查已通过宿主机分类单测、`x86_64-pc-windows-gnu` 交叉编译及双目标严格 Clippy；尚无 Windows 实机授权窗口、浏览器/Electron/Win32 密码框、安全桌面或受保护窗口运行证据。探测不可用会按规则阻止采集，真实应用兼容性和每次轮询创建 COM/UIA 对象的性能影响仍需实机测量；不得把它描述为已实测的全面 DRM 检测。
- macOS Seatbelt 运行期审计已加入 `scripts/audit_capture_memory_only_macos.sh`。脚本先在沙箱外确认探针目录可写、回环地址可绑定，再确认沙箱内文件写入和网络绑定都被拒绝，随后在 `network*` 与 `file-write*` 均拒绝的操作系统沙箱中运行 capture 单元测试和内存边界测试；合成帧采样、隐私暂停、5 秒过期、冻结与失败关闭均通过。默认证据覆盖测试二进制内的确定性采集核心；可选真实 `xcap` 模式见下，均不覆盖桌面壳、Windows、系统分页、休眠或崩溃转储。
- 真实 macOS `xcap` 探针使用只含合成文本的前台 TextEdit 窗口完成运行；窗口 `CGWindowSharingState=1`。旧规则把 `<2` 都视为受保护，导致普通 TextEdit 被误挡为 `ProtectedContent`；修正为 `0 (kCGWindowSharingNone)` 阻止读取，`1 (ReadOnly)` 与 `2 (ReadWrite)` 可读，缺失或未文档化值保持未知并失败关闭。修正后普通模式与 Seatbelt 禁写禁网模式均实际返回 `Captured(Accepted)`、静止重复帧与 `Ready`，并冻结出非空 1 帧证据。探针不输出像素，临时窗口和文件随后关闭清理。真实后端审计入口使用显式 `--with-real-xcap` 与 `SUPERNOVA_XCAP_AUDIT_FOREGROUND_IS_SYNTHETIC=1` 防误触，并强制检查 `Captured(Accepted)` 及非零冻结帧，不能只凭退出码通过。
- 新增 `apps/shell` Tauri 2 最小原生窗口与系统托盘：后台按 125 ms 轮询 `CaptureController`，仅内容变化时发送 `capture-status`；前端显示状态、帧数和字节数，Pause、Resume、Clear 命令与托盘菜单复用 Rust 控制器动作。Freeze 调用平台无障碍源与 `freeze_and_build` 生成确定性观察结构和 PNG 资产，把最新 `ObservedFreeze` 留在内存，IPC 只返回 evidence ID、帧数、对象数、未知区数和资产数；下次冻结替换，Clear Buffer 或退出释放。托盘图标按 `ready/watching/paused/阻止` 显示绿/灰/黄/红，tooltip 与菜单可用性随状态更新。轮询失败也发布当前状态，因此显示 `capture_unavailable`，不保留过期的 `ready`。macOS 实际启动成功并保持事件循环；真实 `xcap` 探针将 Supernova 自身前台窗口识别为可采集并冻结非空证据。Rust 自动化验证命令状态、空缓冲冻结错误与托盘外观；真实无障碍权限下的 Freeze 按钮点击尚未自动化。完整桌面工作台见 `0010-desktop-shell.md`。
- 当前未完成：Windows 上述原生检查的实机验证；登录自启动已提供默认关闭的显式开关，但打包应用的真实登录恢复未验证；冻结/纠错工作台与系统剪贴板接线；更广泛真实应用、动态变化、多显示器录制与 Windows 操作系统级磁盘/网络监控。
- 默认缓冲字节上限为 512 MiB，超过后清空并进入 `memory_budget_exceeded`。该值不是最终发布预算，待 ticket 0001 数据回填。

## 风险

**高，one-way-door。** 直接涉及持续屏幕采集、隐私和平台权限。
