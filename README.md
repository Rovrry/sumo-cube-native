<p align="center">
  <img src="assets/icons/hicolor/scalable/apps/io.github.rovrry.sumo-cube.svg" width="112" alt="SuMo Cube Icon" />
</p>

<h1 align="center">素魔 · SuMo</h1>

<p align="center">
  <strong>面向 Linux 桌面的纯离线、原生 Rust 速拧魔方公式库与训练工作台</strong><br />
  Rust Workspace · GTK4 / libadwaita 三层液态玻璃界面 · OpenGL 3D 磁悬浮引擎 · 智能魔方 BLE &amp; WCA 计时器
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2021_Workspace-dea584?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/UI-GTK4_%2B_libadwaita-4a86cf?style=flat-square&logo=gnome&logoColor=white" alt="GTK4 + libadwaita" />
  <img src="https://img.shields.io/badge/3D-OpenGL_3.3_%2F_GLES_3.0-5586a4?style=flat-square&logo=opengl&logoColor=white" alt="OpenGL / GLES 3.0" />
  <img src="https://img.shields.io/badge/Database-SQLite_WAL_%2B_FTS5-0f80cc?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL + FTS5" />
  <img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat-square" alt="MIT License" />
</p>

---

**素魔 (SuMo, `io.github.rovrry.sumo-cube`)** 是专为 Linux 桌面打造的纯离线魔方公式管理与速拧训练应用。v2.0 版本从零采用 **纯 Rust 5-Crate Workspace + 原生 GTK4 / libadwaita + OpenGL / GLES 3.0** 彻底重写，兼顾**极低内存占用、0% 闲置 CPU 调度、严格离线隐私边界**与**原生级三层液态玻璃桌面美学**。

> **项目渊源**：产品数据模型与 2×2 / 3×3 / 4×4 动作 SVG 素材致敬开源 Android 应用 **[Kidd-ing/CubeBase](https://github.com/Kidd-ing/CubeBase)**（MIT License）；早期 Electron + Vue 3 版本独立维护于 **[Rovrry/sumo-cube](https://github.com/Rovrry/sumo-cube)**。

---

## 核心亮点

### 1. 原生 GTK4 三层液态玻璃与物理弹簧交互
- **零外部 UI 框架依赖**：遵循 Apple HIG 两层材质规范与 4/8px 桌面排版节奏，纯原生 GTK4 CSS + libadwaita 构建「氛围光画布 → 高可读抬升卡片 → 悬浮高光玻璃功能层」三层视觉体系。
- **渐进式 GTK 4.22 实时模糊**：运行时自动探测 GTK 版本，在 **GTK 4.22+** 上动态挂载原生 `backdrop-filter` 实时背景模糊（顶栏三组悬浮玻璃胶囊、悬浮圆角侧边栏、3D 魔方底部悬浮 Clear Glass HUD、`Ctrl+K` 搜索窗）；在 **GTK 4.14–4.20** 或设置页开启 **「减少透明度（高对比降级）」** 时零告警平滑降级。
- **物理弹簧导航胶囊（`GlassNavPill`）**：基于 `libadwaita` 原生 `adw::SpringAnimation`（`damping_ratio = 0.84, stiffness = 460.0`）驱动顶栏玻璃透镜滑移，支持自适应宽度、快速连点速度继承、静止自动归零（0% 闲置 CPU）及自动遵循系统「减弱动态效果」。
- **浅色冰晶 / 深色黑曜 × 5 套强调色**：内置 `极简黑白 Mono`、`钴蓝 Cobalt`、`青碧 Teal`、`靛紫 Indigo`、`琥珀 Amber` 共 10 组主配色方案，全部文本与控件严格校准至 **WCAG AA (`>= 4.5:1`)** 对比度，并支持中英双语即时热切换。

### 2. 全阶 344 态离线公式库工作台
- **编译期内置全阶预置库**：2×2（24 态）+ 3×3（302 态，含 CFOP / ZB / COLL / WV / LBL 等）+ 4×4（18 态），共 **344 个魔方状态**，支持非破坏性幂等初始化与自定义模块/状态集管理。
- **WCA 24 种换底配色 & 阶段聚焦遮罩**：一键切换任意底面/前面朝向，2D 图例与 3D 魔方联动重绘，并支持自动阶段灰块聚焦遮罩（Stage Mask）。
- **专业公式引擎与交互图例画板**：支持 228 枚动作 SVG 步进图示条、一键预览**逆公式（Inverse）/ 左右镜像（L↔R）/ 整体转体（Rotate Y）**、Cairo 交互式填色图例画板，以及经 `roxmltree` 白名单净化的安全 SVG/位图导入。
- **`Ctrl+K` 全库毫秒级检索**：基于 SQLite FTS5 全文索引，支持中文名称、状态编码与带撇号魔方记号（如 `R' U2`）跨阶数瞬时跳转。

### 3. 硬件加速 3D 磁悬浮魔方引擎（`sumo-gl`）
- **OpenGL 3.3 Core / GLES 3.0 双管线**：程序化生成 Florian 圆角块体、贴片、磁悬浮 X-Ray 透视内构（磁环 / 核心球 / 支架）与 3D 旋转方向箭头。
- **悬浮玻璃播放 HUD & 轨迹球操控**：支持单步/连续播放、0.5x–2.0x 倍速、时间轴拖拽、四元数自由拖拽与 SLERP 平滑复位；静止时自动注销帧回调保持 **0% CPU**，无 GL 环境自动安全降级提示。

### 4. WCA 计时器 & 智能魔方工作室（SmartCube Studio）
- **WCA 1.0s 长按蓄力计时器**：支持 2×2 / 3×3 / 4×4 随机打乱、1.0s 长按（红→绿→松手起表）与即按即启双模式、空格防重复与弹窗/输入框焦点保护、Count / Best / Ao5 / Ao12 / Mean 实时统计、`+2` / `DNF` / 破 PB 提醒与纯 Rust 合成按需音效。
- **多品牌 BLE 智能魔方直连**：基于 BlueZ D-Bus 与 FIPS-197 AES-128-ECB / CRC16-MODBUS 协议解析，支持 **GAN Gen2**（含陀螺仪）、**魔域 MHC**、**魔域 WCU_MY3 / 威龙 AI**（含陀螺仪）与 **奇艺 QY-QYSC**，并内置虚拟魔方键盘模式与世界纪录（WR）复盘回放。
- **局域网手机陀螺仪桥接**：按需启停纯 Rust `axum + tokio-rustls` HTTPS/WSS 服务，手机扫码即可实时同步魔方三维姿态（支持 `adb reverse` 与 RTT/抖动诊断）。
- **离线复盘视频导出 & 可选 AI 复盘教练**：支持 16:9 横屏 / 9:16 竖屏 Cairo+Pango HUD 合成并经外部 `ffmpeg` 管道离线导出 MP4/WebM；本地内置 CFOP 分段与 TPS 分析器，并可选接入 OpenAI 兼容 / Anthropic / 本地 Ollama 流式复盘教练（API Key 通过 Freedesktop Secret Service 安全加密存储）。

---

## 工作区架构与目录结构

```text
Cargo.toml                    -> 5-Crate Rust Workspace 清单、统一 Clippy 规则与 Release 优化配置
Justfile                      -> 隐私门禁、格式、Clippy、测试、元数据校验与 .deb 打包入口
assets/
  cube-moves/{2x2,3x3,4x4}/   -> 228 枚全阶魔方动作 SVG 图示素材
  icons/hicolor/              -> 128 / 256 / 512 PNG 与矢量 SVG 应用图标
  presets/                    -> 344 态预置公式 JSON 与世界纪录复盘数据
  styles/
    base.css                  -> GTK 4.14+ 兼容的三层材质与 4/8px 桌面排版基础样式表
    glass_v422.css            -> GTK 4.22+ 运行时渐进加载的原生 backdrop-filter 玻璃模糊层
crates/
  sumo-core/                  -> 纯领域引擎（魔方模拟、代数变换、344 态预置、SVG 净化、计时与分析）
  sumo-storage/               -> SQLite WAL + FTS5 持久化、非破坏性初始化与 ExportPayloadV1 备份编解码
  sumo-gl/                    -> OpenGL 3.3 / GLES 3.0 磁悬浮 3D 渲染器与按需场景状态机
  sumo-services/              -> BLE 智能魔方、LAN 手机陀螺仪、Secret Service、AI 网关、视频导出与音效
  sumo-app/                   -> GTK4 / libadwaita 桌面主程序 `sumo-cube`（含 GlassNavPill 弹簧导航）
packaging/                    -> Freedesktop `.desktop`、AppStream `.metainfo.xml` 与 Debian 维护脚本
tools/
  check_privacy.py            -> 零 PII / 零隐私泄漏静态扫描门禁
  bench_memory.sh             -> 进程 RSS / PSS 内存基准采样脚本
docs/
  ARCHITECTURE.md             -> 分层架构、数据库模型、安全边界与开发指南
```

---

## 快速开始与构建打包

### 环境要求

- **必需构建依赖**：Rust `stable` 工具链（含 `rustfmt`、`clippy`）、`libgtk-4-dev`、`libadwaita-1-dev`、`librsvg2-dev`、`libsqlite3-dev`、`libdbus-1-dev`、Python 3。
- **可选增强工具**：[`just`](https://github.com/casey/just)、[`cargo-deb`](https://crates.io/crates/cargo-deb)（打 `.deb` 包）、`bluez`（蓝牙智能魔方）、`ffmpeg`（离线视频导出）。

### 编译运行与全量验证门禁

```bash
export PATH="$HOME/.cargo/bin:$PATH"

# 1. 运行完整工程质量与隐私门禁
python3 tools/check_privacy.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
desktop-file-validate packaging/io.github.rovrry.sumo-cube.desktop
appstreamcli validate --no-net packaging/io.github.rovrry.sumo-cube.metainfo.xml

# 2. 编译优化后的 Release 主程序并运行
cargo build --release -p sumo-app
./target/release/sumo-cube
```

### Debian / Ubuntu `.deb` 打包、安装与彻底卸载

```bash
# 一键全门禁构建 .deb（输出至 target/debian/sumo-cube_*.deb）
just deb

# 检查并安装本地 .deb 包
dpkg-deb --info target/debian/sumo-cube_*.deb
sudo apt install ./target/debian/sumo-cube_*.deb

# 彻底卸载软件包（可选清理本地 XDG 数据/配置/缓存）
sudo apt remove --purge sumo-cube
rm -rf ~/.local/share/sumo-cube ~/.config/sumo-cube ~/.cache/sumo-cube
```

---

## 安全边界、文档与开源协议

- **纯离线与零遥测**：所有数据存储于标准 XDG 目录（`$XDG_DATA_HOME/sumo-cube/sumo.db` 与 `$XDG_CONFIG_HOME/sumo-cube/config.toml`），除用户主动开启的局域网陀螺仪或自定义 AI 复盘请求外，不发起任何外部网络连接。
- **架构与开发指南**：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **上游与第三方致谢**：[NOTICE.md](NOTICE.md)
- **开源协议**：本项目基于 [MIT License](LICENSE) 开源发布。
