# 素魔 (SuMo)

面向 Linux 桌面用户的纯离线、全开源魔方公式库与训练工作台桌面应用（MIT 协议，v2.0 Rust + GTK4 / libadwaita 重写版）。

本项目在设计理念与图形素材上致敬并参考了开源 Android 应用 **[Kidd-ing/CubeBase](https://github.com/Kidd-ing/CubeBase)**（MIT License），原 Electron 版本独立保留于 **[Rovrry/sumo-cube](https://github.com/Rovrry/sumo-cube)**。新版采用纯 Rust 多 crate Cargo Workspace 与原生 GTK4 / libadwaita + OpenGL 架构重构，专注低内存占用、零运行时外部依赖与严格离线安全边界。

## 当前进度（Phase 1 & Phase 2 已完成）

- **`crates/sumo-core`（Phase 1 已完成）**：零 GUI / 零 OS 副作用的纯领域引擎
  - **2×2 / 3×3 / 4×4 魔方状态模拟与四元数数学**：支持 WCA 24 种换底配色、阶段灰块聚焦遮罩（Stage Mask）、以及四元数 SLERP 旋转数学。
  - **公式解析、校验与代数变换**：支持规范化记号、`invert_formula`、`mirror_formula_lr`、`rotate_formula_y` 与阶数合法性校验。
  - **344 态全阶预置公式库**：编译期嵌入 `assets/presets/{2x2,3x3,4x4}.json`（二阶 24 态 + 三阶 302 态 + 四阶 18 态，共 344 态）与 `world_records.json` 世界纪录复盘数据。
  - **严格 SVG 净化与图例生成**：基于 `roxmltree`（禁用 DTD）的白名单 DOM 净化器（`sanitize_svg` / `sanitize_image_payload`）以及 2D 图例模板与点击命中区域生成器。
  - **WCA 计时器状态机与复盘分析器**：1000ms 长按起表状态机、Ao5/DNF 统计、随机打乱生成与局部解法 TPS/阶段分析、中英双语字典。
- **`crates/sumo-storage`（Phase 1 已完成）**：本地 SQLite 持久化与备份编解码层
  - **SQLite WAL + FTS5**：开启 `PRAGMA journal_mode = WAL`、`foreign_keys = ON`、`synchronous = NORMAL`、`cache_size = -2000`，由 `PRAGMA user_version` 驱动幂等迁移。
  - **9 张核心领域表 + 全文索引**：涵盖 `modules`、`sets`、`states`、`state_set_rel`、`formulas`、`letter_images`、`backups`、`settings`、`timer_solves` 及 `states_fts`（`unicode61` 分词，兼容魔方记号与中文检索）。
  - **非破坏性预置初始化**：幂等注入 344 态预置库，跳过已存在的 `preset_key`，保留用户掌握度（`mastered`）、备注与自定义公式。
  - **备份导入导出兼容**：支持标准 `ExportPayloadV1` JSON（`schemaVersion: 1`, `app: "cubebase-linux"`）及旧版扁平 CubeBase JSON 导入，导入前自动创建快照并执行 SVG/Payload 净化。
- **`crates/sumo-gl`（Phase 2 已完成）**：硬件加速 OpenGL 3.3 Core / GLES 3.0 3D 魔方引擎
  - **磁悬浮 MagLev 几何与双着色器管线**：支持 Florian 圆角块体、贴片、磁悬浮 X-Ray 透视内构与 3D 旋转方向箭头。
  - **严格按需帧循环状态机**：`MaglevSceneState` 驱动步进/播放/速度倍速、轨迹球四元数拖拽、SLERP 视角重置与阶段遮罩，静止时零帧刷新；支持无显示服务器时的离屏渲染校验。
- **`crates/sumo-app`（Phase 2 已完成）**：GTK4 / libadwaita 原生 Linux 桌面工作台（`sumo-cube`）
  - **三栏公式库工作台**：左侧模块/状态集折叠树与掌握度进度条、中间虚拟化 `GtkGridView`（支持 24 种 WCA 换底色板、3 档卡片尺寸与关键词/掌握度过滤）、右侧详情栏（8 MiB SVG LRU 缓存、228 枚动作 SVG 图示条、逆序/镜像/Y 旋转变换预览、公式编辑器）。
  - **3D 魔方播放器 & Cairo 交互式图例画板**：集成持久化 `GtkGLArea` 3D 磁悬浮播放器（不支持 GL 时优雅降级）以及 Cairo 交互式填色图例画板（支持外部 SVG 净化与 PNG/JPEG/WebP 魔数校验导入）。
  - **全局 `Ctrl+K` FTS5 搜索与 WCA 计时器**：支持跨阶数/单阶全文搜索并一键跳转定位；内置 WCA 1.0s 长按蓄力 / 即时起表计时器（防 X11/Wayland 按键重复、焦点/模态保护、零空闲 CPU tick 调度、Count/Best/Ao5/Ao12/Mean 统计、+2/DNF/删除持久化与破纪录轻量 Toast）。
  - **设置、主题与备份**：XDG 标准目录持久化、Light/Dark 明暗切换与 5 套高对比强调色（极简黑白/钴蓝/青碧/靛紫/琥珀）、中英双语实时切换、本地快照与 JSON 导入导出。
- **`crates/sumo-services` 与系统打包（Phase 3 规划中）**：Linux 系统服务集成（CubeBridge BLE 智能魔方、系统服务）与 `.deb` 发行打包当前保留骨架占位，将在 Phase 3 推进实现。

## 仓库目录结构

```text
Cargo.toml              -> Cargo Workspace 清单与统一 lints / release profile
Justfile                -> 常用检查、测试与打包任务入口
rust-toolchain.toml     -> stable 工具链与 rustfmt / clippy 组件配置
assets/
  cube-moves/           -> 2x2 / 3x3 / 4x4 魔方动作 SVG 素材（共 228 枚）
  icons/                -> hicolor 应用图标（256x256 PNG 与 scalable SVG）
  presets/              -> 344 态预置公式 JSON 与世界纪录复盘数据
  styles/               -> GTK4 工作台基础样式表 (`base.css`)
crates/
  sumo-core/            -> 纯领域引擎、公式校验、344 态预置、SVG 净化、计时与分析
  sumo-storage/         -> SQLite (WAL + FTS5) 持久化、非破坏性初始化与备份编解码
  sumo-gl/              -> OpenGL / GLES 3.0 3D 魔方渲染器与磁悬浮场景状态机（Phase 2 完成）
  sumo-app/             -> GTK4 / libadwaita 桌面主程序 `sumo-cube`（Phase 2 完成）
  sumo-services/        -> Linux 系统集成服务（Phase 3 规划骨架）
tools/
  check_privacy.py      -> 零 PII / 零隐私泄漏静态扫描门禁
  bench_memory.sh       -> 进程 RSS / PSS 内存基准采样脚本
docs/
  ARCHITECTURE.md       -> 分层架构、数据模型与开发指南
```

## 快速开始与工程门禁

前置依赖：Rust `stable` 工具链（含 `rustfmt`、`clippy`）、GTK4 / libadwaita 开发库与 Python 3；如需通过 `Justfile` 运行，可安装 [`just`](https://github.com/casey/just)。

```bash
# 如 Cargo 未在默认 PATH 中，请确保引入 $HOME/.cargo/bin
export PATH="$HOME/.cargo/bin:$PATH"

# 运行完整 Phase 2 工程门禁（隐私扫描 + 格式校验 + Clippy 零警告 + 全量测试）
python3 tools/check_privacy.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 或使用 Justfile 快捷命令
just check
just test

# 构建优化的 Release 桌面主程序二进制（target/release/sumo-cube）
cargo build --release -p sumo-app
./target/release/sumo-cube
```

## 文档与声明

- 架构与二次开发指南：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 第三方与上游致谢声明：[NOTICE.md](NOTICE.md)
- 特别致谢 **[Kidd-ing/CubeBase](https://github.com/Kidd-ing/CubeBase)**（MIT License）提供优秀的产品数据模型理念与 2×2/3×3/4×4 动作 SVG 素材。
- 本项目基于 [MIT License](LICENSE) 全开源。
