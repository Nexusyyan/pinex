<p align="center">
  <img src="assets/social-preview.png" alt="Pinex -- 超低内存跨平台截图、标注、贴图、OCR 与录屏工具" width="840" />
</p>

<h1 align="center">Pinex</h1>

<p align="center">
  <strong>专为 macOS 与 Windows 打造的超低内存截图、矢量标注、悬浮贴图、离线原生 OCR、滚动长截图与录屏工具。</strong>
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="#为什么选择-pinex">核心优势</a> ·
  <a href="#ai-集成">AI 集成</a> ·
  <a href="DESIGN.md">设计规范</a> ·
  <a href="#架构亮点">架构亮点</a> ·
  <a href="#本地开发与构建">本地开发</a>
</p>

<p align="center">
  <a href="https://github.com/Nexusyyan/pinex/actions/workflows/ci.yml"><img src="https://github.com/Nexusyyan/pinex/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Nexusyyan/pinex/releases/latest"><img src="https://img.shields.io/github/v/release/Nexusyyan/pinex?style=flat-square&color=0067c0" alt="Latest Release" /></a>
  <img src="https://img.shields.io/badge/平台-macOS%20%7C%20Windows-1e293b?style=flat-square" alt="Platform" />
  <img src="https://img.shields.io/badge/空载内存-13%20MB-10b981?style=flat-square" alt="Idle Footprint" />
  <img src="https://img.shields.io/badge/常驻%20WebView-0-0067c0?style=flat-square" alt="Zero Resident WebViews" />
  <img src="https://img.shields.io/badge/开源协议-MIT%20OR%20Apache--2.0-64748b?style=flat-square" alt="License" />
</p>

---

## 为什么选择 Pinex

常见全能截图贴图工具在长时间挂机、贴图或触发 OCR 后内存经常飙升至 **500 MB – 1.5 GB+**。**Pinex** 从第一天起便用 Rust + 原生系统窗口 + 隔离短生命周期子进程根治内存膨胀：

- **空载仅 ~13 MB 物理内存**（macOS `footprint(1)` 实测，**0 个常驻 WebView**、**0 个后台常驻子进程**）。
- **macOS Release `.app` 仅 ~7.5 MB**（相比内置 Qt + 离线 AI 模型的传统截图工具小 30 倍以上）。
- **零 WebView 原生截图遮罩与悬浮贴图**：macOS 直连 AppKit `NSPanel`/`CALayer`/`NSVisualEffectView`，Windows 直连 Win32 `HWND`/DWM；共用纯 Rust `tiny-skia` + 懒加载 `cosmic-text` 矢量标注引擎。
- **设置页、OCR 与录屏关闭即 0.0 MB 残留**：
  - 设置窗口运行于独立短生命周期 `--worker settings` 子进程（stdin/stdout JSON-RPC 通信），关闭窗口即退出进程，操作系统 100% 回收 WebView 内存。
  - 离线 OCR 与二维码识别运行于 `--worker ocr`（调用系统原生 Apple Vision / Windows Media OCR + `rqrr`，零内置 AI 模型），空闲 15 秒自动退出。
  - 录屏运行于 `--worker record`（3 帧有界环形缓冲、硬件 H.264 MP4 + 宽松协议流式 GIF），停止即退出。
- **与 Palex 等剪贴板工具无缝协作**：写入标准系统图片格式（无隐藏/临时屏蔽标记），本地磁盘历史默认关闭以实现零额外开销。

## 核心功能

- **区域截图与智能吸附**：macOS 14+ `ScreenCaptureKit`（`SCScreenshotManager`）与 Windows Per-Monitor DPI 截屏，视觉边缘 + AX / UIA 混合吸附与 120Hz 平滑过渡（支持 `Tab`/`Space`/滚轮切层级、Dock/任务栏安全避让）、像素放大镜与 HEX/RGB/HSL 取色。
- **非破坏性矢量标注**：矩形、椭圆、箭头、直线、画笔、荧光笔、步骤序号、原生输入法文字、马赛克与高斯模糊，100 步撤销栈小于 `50 KB`。
- **悬浮贴图（Pin）**：置顶无边框原生窗口，支持滚轮缩放、透明度调节、旋转翻转、鼠标穿透、闲置无损压缩及贴图上二次标注。
- **系统原生离线 OCR 与二维码识别**：中英高精度文字识别与二维码解析，不携带数百 MB 离线模型。
- **交互式滚动长截图**：macOS 与 Windows 双端原生实时取景框、悬浮控制条与右侧动态长图预览条，降采样亮度 NCC 重叠匹配并自动屏蔽吸顶/吸底固定栏，超长页面自动磁盘条带溢出控制内存峰值。
- **硬件加速 MP4 与流式 GIF 录屏**：有界帧缓冲防雪崩，零 AGPL 依赖污染。
- **双端签名自动更新**：内置基于 GitHub Releases 与 Ed25519 签名校验的 macOS / Windows 应用内一键自动更新（`设置 -> 常规 -> 软件更新`），并自动兼容便携模式。

## 下载与安装

请前往 [GitHub Releases](https://github.com/Nexusyyan/pinex/releases) 下载对应平台安装包：

- **macOS (Apple Silicon)**：打开 `Pinex_<version>_aarch64.dmg` 并将 `Pinex.app` 拖入「应用程序」。开源构建采用 ad-hoc 签名，首次启动若提示无法验证开发者，执行 `xattr -cr /Applications/Pinex.app` 即可。
- **Windows (x64 安装版)**：运行 `Pinex_<version>_x64-setup.exe`（支持应用内一键自动更新）。
- **Windows (x64 便携版)**：解压 `pinex-v<version>-x86_64-windows-portable.zip`（内置 `portable.json`，数据独立存于 `./pinex-data/`）。

每个 GitHub Release 均附带覆盖全部产物的 `SHA256SUMS.txt`，建议安装前核验校验和：

```bash
# macOS / Linux
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
```

```powershell
# Windows PowerShell
Get-FileHash .\Pinex_*_x64-setup.exe -Algorithm SHA256
```

## AI 集成

Pinex 在同一可执行文件中内置了 **AI-First 结构化 CLI（`--json`）与官方 stdio MCP Server（`pinex mcp`）**，让 AI 编程助手可直接完成健康诊断、运行状态查询、JSONL 日志检索、离线图片 OCR 及带 `dry_run` / `confirm` 保护的安全配置变更，无需截屏或模拟点击界面。

### 结构化命令行（`--json`）

```bash
# 自动化测试或 Agent 调试请使用 --profile（或 PINEX_PROFILE）隔离真实用户数据
pinex --profile /tmp/pinex-sandbox --json doctor
pinex --profile /tmp/pinex-sandbox --json status
pinex --profile /tmp/pinex-sandbox --json logs --lines 50
pinex --profile /tmp/pinex-sandbox --json debug-bundle --out /tmp/pinex-debug.zip

# 配置预览/更新、历史查询与清理、离线 OCR 识别
pinex --json config get
pinex --json config set --theme dark --jpeg-quality 90 --dry-run
pinex --json history list
pinex --json history clear --confirm
pinex --json ocr status
pinex --json ocr recognize --image ./screenshot.png
pinex --json pins status
pinex --json update status
```

所有 `--json` 命令在 stdout 仅输出单个 JSON 信封（成功返回 `{"ok":true,"data":...}` 退出码 `0`；业务错误返回 `{"ok":false,"error":{"code","message","hint"}}` 退出码 `1`；参数错误退出码 `2`）。脱敏后的按日滚动 JSONL 日志写入 `<profile>/logs/app.jsonl.YYYY-MM-DD`（保留 14 天，支持 `PINEX_LOG` 环境变量过滤）。

### MCP 服务（`pinex mcp`）

执行以下命令可直接输出指向当前可执行文件的 `mcpServers` JSON 配置：

```bash
pinex mcp --print-config
```

**Antigravity（`~/.gemini/config/mcp_config.json`）/ Claude Code（`.mcp.json`）**：

```json
{
  "mcpServers": {
    "pinex": {
      "command": "/Applications/Pinex.app/Contents/MacOS/pinex",
      "args": ["mcp"]
    }
  }
}
```

**Claude Code CLI**：

```bash
claude mcp add pinex -- /Applications/Pinex.app/Contents/MacOS/pinex mcp
```

**Codex（`~/.codex/config.toml`）**：

```toml
[mcp_servers.pinex]
command = "/Applications/Pinex.app/Contents/MacOS/pinex"
args = ["mcp"]
```

内置 MCP 工具：`doctor`、`status`、`tail_logs`、`create_debug_bundle`、`get_config`、`update_config`（支持 `dry_run`）、`list_history`、`clear_history`（需 `confirm: true`，支持 `dry_run`）、`ocr_status`、`recognize_image`、`list_pins` 与 `update_status`。

## 架构亮点

- `crates/pinex-core/`：几何运算、带 `Drop` 字节统计的 `RgbaBuffer`、配置与便携模式（`portable.json` → `pinex-data/`）、Palex 友好剪贴板、真实系统物理内存采样。
- `crates/pinex-canvas/`：矢量标注文档、`tiny-skia` 渲染、懒加载 `cosmic-text` 排版引擎、像素放大镜。
- `crates/pinex-capture/`：双平台截屏与窗口吸附抽象、4K 合成 Mock 与 50 轮 4K 内存回归压测。
- `crates/pinex-native-ui/`：纯 Rust 跨平台状态机 + macOS/Windows 原生零 WebView 窗口壳。
- `crates/pinex-ocr/`、`crates/pinex-scroll/`、`crates/pinex-record/`：隔离 OCR/QR、长截图拼接与硬件/GIF 录屏模块。
- `src-tauri/` & `src/`：零常驻 WebView 托盘宿主、独立 `--worker settings` 子进程、中英双语且适配 OS 原生风格的设置与内存诊断界面。

## 本地开发与构建

```bash
# 安装前端依赖
pnpm install --frozen-lockfile

# 从主几何脚本重新生成全套品牌图标与 Social Preview
node scripts/generate-pinex-assets.mjs

# 执行全量静态与单元/集成测试门禁
pnpm typecheck && pnpm test && pnpm build
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 构建正式 Release 包
pnpm tauri build
```

## 开源协议

本项目采用 [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE) 双协议开源。第三方组件及 Windows 按需下载 OCR 模型的开源声明详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
