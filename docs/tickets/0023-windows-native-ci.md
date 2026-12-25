# 0023 - Windows 原生 CI 与打包

## 问题

现有 Windows 门禁只在 Ubuntu 上做 `x86_64-pc-windows-gnu` 交叉 Clippy/编译；它不能运行 Windows 单元测试、MSVC 原生构建或原生 PowerShell 打包，也不能发现测试运行时平台差异。

## 范围

- GitHub Actions 新增 `windows-latest` job：格式、UI/发布 Node 回归、全工作区原生测试、严格 Clippy、Release shell 构建、原生 ZIP 打包与 SHA-256。
- 新增 `scripts/package_windows_native_zip.ps1`，在 Windows 存在原生编译器时输出 `windows-native` ZIP；支持显式 `SUPERNOVA_RELEASE_PRIVATE_KEY`/`SUPERNOVA_RELEASE_CHANNEL` 签 manifest。
- 保留原 Ubuntu cross gate，作为交叉兼容检查。

## 非目标与边界

- `windows-latest` 是非交互 CI VM，不能替代真实 Windows 11 桌面会话、真实密码框、系统托盘点击或交互式屏幕采集验收。
- 不修改 Windows 采集隐私实现，不创建付费云资源。

## 验收

- GitHub Actions `windows-native-gate` 在真实 Windows runner 上完成格式、UI、发布工具、Rust 测试、严格 Clippy、Release 构建与 ZIP 打包。
- ZIP 与 SHA256SUMS 可作为 workflow artifact 读取；任何步骤失败即 job 失败。
- 记录不能由 CI VM 覆盖的真实桌面项，T10 不因 CI 绿灯自动标记完成。
