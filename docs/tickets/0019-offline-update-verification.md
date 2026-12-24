# 0019 - 客户端离线更新校验

## 问题与非目标

离线发布工具已能生成 `supernova.release-manifest/v1` 与 Ed25519 签名，但桌面客户端还不能自行判断一份本地更新清单是否可信、是否适用于当前构建、产物是否完整。本票增加客户端本地验签与状态显示，不下载、不自动安装、不改系统权限、不接线上更新服务。

## 用户可见行为

- Settings 增加 Offline Update Verification：选择/输入 manifest JSON、Ed25519 公钥文件和更新产物。
- Verify Release 只读三份本地文件，验证清单 schema、未知字段、产品、通道、目标平台、语义版本、发布时间、文件 basename、大小、SHA-256、key ID 与 Ed25519 签名。
- 当前构建目标必须与清单 `target` 一致；macOS 当前产品构建为 `macos-arm64`，Windows x86_64 为 `windows-x86_64`。
- 验证成功显示版本、通道、目标与校验摘要；清单版本高于当前应用版本时显示 update is newer，相同或更旧显示 no newer version。任何不匹配或篡改显示显式 rejected 原因。
- 路径支持手输与原生 Browse；选择/验证只读取，不自动下载、暂存、安装或执行产物。

## 接口与安全边界

- Rust 命令 `verify_release_update(manifest_path, public_key_path, artifact_path)` 返回 `ReleaseVerificationView`；manifest 最大 1 MiB、公钥最大 16 KiB，产物流式计算大小与 SHA-256，不整文件读入内存。
- 使用 `ed25519-dalek` 验证 Node 发布工具生成的 SPKI PEM 公钥和 Ed25519 签名；key ID 为 SPKI DER 的 SHA-256 小写十六进制加 `sha256:` 前缀。
- 签名对象只包含固定字段的顺序 JSON；`notes` 可选，其他未知字段拒绝。清单与产物路径不落盘、不写日志、不发网络。
- 不包含私钥输入、正式公钥固定信任根、撤销/过期策略、下载/安装/回滚 UI；这些依赖正式发布通道与密钥托管。

## 验收

- Rust 单测覆盖有效升级、有效非升级/同版本、同尺寸产物篡改、签名后改版本、错误公钥、平台不匹配、未知字段、签名格式与产物大小。
- UI 回归覆盖三个路径的 Browse/取消/错误、空路径零调用、有效可升级、已是最新、验签拒绝与状态渲染。
- 全工作区测试、UI/发布回归、格式与 macOS/Windows 严格 Clippy 通过；打包应用禁用采集下可打开原生文件选择器且不增加缓冲。

## 风险

**高，one-way-door。** 更新校验影响用户对软件来源与版本的信任；客户端只报告本地验证结果，不授予安装或联网权限。

## 实现记录

- Rust 壳新增 `verify_release_update` 与 `ReleaseVerificationView`：1 MiB 清单上限、16 KiB 公钥上限、流式 64 KiB 读取产物；严格校验 schema/产品/通道/目标/语义版本/时间/basename/size/SHA-256/key ID/Ed25519 签名，并比较清单版本与 `CARGO_PKG_VERSION`。
- UI 新增 Offline Update Verification 面板、三组手输/原生 Browse 与 Verify Release；支持 manifest JSON、public key PEM、artifact 三种文件类型，不自动下载或安装。
- UI 回归 172 条断言通过；2 条 Rust 单测覆盖有效升级、同/旧版本、签名后改字段、错误公钥、同尺寸产物篡改、平台不匹配、未知字段与空路径；全工作区 201 项、发布工具 36 项、格式及 macOS/Windows 严格 Clippy 通过。
- 原生跨语言验证：Node `release_update.mjs` 用临时 Ed25519 密钥签 `0.1.0-alpha.3 / beta / macos-arm64` 清单，Rust 客户端读取同一清单、SPKI PEM 与 31 字节产物，显示 `Verified ... update ... is newer than current 0.1.0-alpha.2`；将产物同尺寸改 1 字节后显示 `Release verification rejected: artifact sha256 mismatch`，全程 0 frame/0 byte。临时 app、密钥、清单和产物已删除。
