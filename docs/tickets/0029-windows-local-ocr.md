# 0029 - Windows 本机 OCR 候选模型

## 问题

候选真实模型目前只在 macOS 提供。Windows shell 没有相邻 helper，生成模型候选会报不可用；不能用云模型绕过本地隐私边界。

## 范围

- 新增 `apps/windows-ocr-helper`（输出二进制 `supernova-vision-ocr.exe`），在 Windows 使用 `Windows.Media.Ocr.OcrEngine` 识别经 stdin/pipe 传入的 RGBA，不落临时帧、不联网、不调用模型服务。
- 保持与 macOS helper 相同的 one-shot/`--worker` 二进制帧协议和 JSON 字段；每行输出文字、归一化 word-union bbox、中性未校准 confidence `0.5`，最多 128 行/每条 512 字符。
- Rust shell Windows helper 路径定位 `.exe`；原生 Windows 打包 ZIP 同时包含 shell 与 OCR helper。

## 非目标

- 不宣称 Windows OCR 语言包已安装，不在无桌面 CI VM 上把空结果冒充识别成功。
- 不改 macOS worker，不把 inferred 输出写入 observed。

## 验收

- 交叉 `cargo check` 与 Windows native CI 编译 helper；纯 bbox/截断单元测试通过。
- Windows native 打包产物包含 `supernova-vision-ocr.exe`，ZIP/SHA/artifact 上传成功。
- 真实 Windows 11 OCR 质量与语言包验收后置。

## 实现记录

- 新增 `supernova-windows-ocr-helper` 二进制（产物名 `supernova-vision-ocr.exe`）：在 Windows 使用 `OcrEngine::TryCreateFromUserProfileLanguages`、`CryptographicBuffer::CreateFromByteArray` 与 `SoftwareBitmap::CreateCopyFromBuffer(Bgra8)`；逐行累计 word `BoundingRect` 并归一化，输出与 macOS helper 相同 JSON 字段。
- 支持 one-shot 与常驻 `--worker` 二进制帧协议；错误返回 `{error}`，最多 128 行/512 字符/1 MiB，confidence 固定中性 `0.5`。
- `vision_ocr_helper_path` 在 Windows 定位相邻 `supernova-vision-ocr.exe`；PowerShell 原生打包同时构建并压缩 shell/helper 两个 PE 文件。
- 本机非 Windows 纯 bbox/截断测试 2 条通过；Windows cross strict Clippy 通过；真实 Windows native CI 与 OCR 运行时验收后置。
