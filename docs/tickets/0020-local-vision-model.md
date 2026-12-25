# 0020 - 本机 Vision OCR 候选模型

## 问题与非目标

候选层已有本地启发式与手写 JSON 入口，但没有真实模型推理。本机无 Ollama/llama.cpp/权重；采用 macOS 自带 Apple Vision `VNRecognizeTextRequest` 真实模型，只读本地冻结帧 RGBA，不联网、不请求账户、不上传像素。本票不生成/补全不可见内容，不把 OCR 标成 observed，不做云端模型、Windows 模型或自动训练。

## 用户可见行为

- Inferred Candidate Layers 增加 Generate Model Candidates。点击后读取当前 evidence/version 主帧，自动生成文本候选并显示在独立候选列表；每项来源固定 `inferred`、审核固定 `pending`，可走现有 Accept/Reject。
- 候选 label 为 OCR 文本，bbox 为 Vision 归一化坐标转左上原点，confidence 取 top candidate，evidence_ref 固定绑定主帧 ID。
- 助手缺失、超时、非零退出、非法 JSON、空结果、过多结果或候选 ID 冲突均显式失败且不写 revision。

## 架构与安全边界

- `apps/vision-ocr-helper/main.swift`：用 CoreGraphics 从 RGBA 构造图像，Vision 文本识别输出 ≤1 MiB JSON；无网络 API。
- Rust 壳 `generate_model_candidates` 调用相邻 `supernova-vision-ocr` 可执行文件（可经 `SUPERNOVA_VISION_OCR_HELPER` 覆盖用于测试），60 秒超时，解析并限制最多 128 条候选。
- macOS 打包脚本编译并签名助手；其他平台显式返回不支持，不冒充模型已可用。输入帧来自已验证 `ProjectStore` 资产；输出永不覆盖 observed/user 层。

## 验收

- 真实 Vision 助手对合成含文字图像输出有效文本/bbox/confidence；Rust 测试解析映射、空/非法/超量/非零退出拒绝与无写入。
- UI 回归覆盖按钮参数、成功刷新、失败提示；全工作区、UI、发布、格式与 macOS/Windows 严格 Clippy 通过。

## 风险

**中高，one-way-door。** 新增本机模型执行边界；只允许本地文件与相邻签名助手，不增加网络访问，OCR 输出始终是 Pending inferred。

## 实现记录

- 新增 `apps/vision-ocr-helper/main.swift` 与 `scripts/build_vision_ocr_helper.sh`：从 stdin 接收 RGBA，CGImage 使用 Vision 兼容的 premultiplied-last 布局，`VNRecognizeTextRequest(.accurate)` 本机识别并输出 text/confidence/归一化 bbox；最多 128 项、JSON ≤1 MiB，无网络调用。
- Rust 壳新增 `generate_model_candidates` 与相邻助手发现（`SUPERNOVA_VISION_OCR_HELPER` 仅作测试覆盖），60 秒超时、stdout/stderr 并发读取、非零退出/非法输出/空结果/超量/非法几何显式拒绝；生成独立 `model-vision-ocr-rN` Pending inferred 层并保存 revision。
- 真实 helper 对 640×240 合成文字图输出 `Save Project`、confidence `1` 与有效 bbox；Rust 集成回归用假助手验证映射和所有失败路径不写盘。UI 180 断言、Rust 202、发布 36、格式及 macOS/Windows 严格 Clippy 通过。
- macOS 打包脚本已编译并安装 `supernova-vision-ocr` 到 app `Contents/MacOS` 并随 deep codesign；其他平台没有助手时显式报不可用。
- 复验发现旧 `VNRecognizeTextRequest` CLI 路径偶发 `GenericObjCError` / `CVPixelBuffer` 失败；延长重试也未解决，不能作为稳定实现。
- 已改为 VisionKit `ImageAnalyzer(.text)` + IOSurface-backed BGRA `CVPixelBuffer`：RGBA 入参在内存转换，不走非 IOSurface CGImage。分析结果按行输出 transcript，最多 128 条/每条 512 字符；无逐行 bbox 与校准置信度，因此 bbox 固定整帧、confidence 固定中性 `0.5`，provenance 仍为 Pending inferred。同一 helper 连续 5 次真实识别 `Save Project` 均通过。
- 主机 IOSurface 分配报 `AllocationFailed (-6662)` 时，helper 先重试不带显式 IOSurface 属性的 `CVPixelBufferCreate` 回退；该路径在受限状态下可成功识别一次，但立即再次调用仍受主机内存/像素缓冲配额限制并显式失败，不写候选。
- 同进程探针连续 10 次真实识别均成功，确认反复新建进程会触发系统资源退化。helper 新增 `--worker` 二进制帧协议（width/height 大端 + RGBA，返回长度前缀 JSON），`ImageAnalyzer` 与进程在 ShellState 生命周期内复用；Rust 对 worker 失败自动重启一次，错误响应不重启且显式返回。一次性 CLI 保留用于烟测。Rust 假 worker 回归验证两帧复用同一 PID。
