# 素魔 (SuMo) Architecture Guide

## 1. Cargo Workspace & Layered Overview

SuMo v2.0 is organized as a 5-crate Rust Workspace (`Cargo.toml`, `resolver = "2"`, Rust `2021` edition) targeting a pure-offline native Linux desktop experience with strict separation between domain logic, persistence, OS integration, 3D rendering, and the GTK4 UI shell:

```text
crates/sumo-app/      -> GTK4 / libadwaita binary (`sumo-cube`, `io.github.rovrry.sumo-cube`) [Phase 1 skeleton]
crates/sumo-gl/       -> Hardware-accelerated OpenGL / GLES 3.0 3D cube renderer           [Phase 1 skeleton]
crates/sumo-services/ -> Linux system integration services                                  [Phase 1 skeleton]
crates/sumo-storage/  -> SQLite (WAL + FTS5) persistence, 344-case seeding & backup codec   [Phase 1 complete]
crates/sumo-core/     -> Pure domain engine (zero GUI / zero OS side effects)               [Phase 1 complete]
assets/               -> Bundled move SVGs (`cube-moves/`), hicolor icons, and `presets/*.json`
tools/                -> `check_privacy.py` (Zero-PII gate) and `bench_memory.sh` (PSS/RSS sampler)
```

Workspace-wide lints in `Cargo.toml` enforce `clippy::unwrap_used = "deny"`, `clippy::dbg_macro = "deny"`, and `clippy::expect_used = "warn"` (with `allow-unwrap-in-tests` / `allow-expect-in-tests` enabled in `clippy.toml`).

> **Previous Edition:** The earlier Electron + Vue 3 + Dexie edition is maintained separately at `https://github.com/Rovrry/sumo-cube`.

## 2. Phase 1 Crate Breakdown

### 2.1 `crates/sumo-core` (Pure Domain Engine)

- **Cube Engine (`src/cube/`)**:
  - `moves.rs`: Tokenization, normalization, formatting, and dimension-aware move validation (`2x2`, `3x3`, `4x4`).
  - `transforms.rs`: Algebraic transforms (`invert_formula`, `mirror_formula_lr`, `rotate_formula_y`, `expand_moves_for_mode`).
  - `simulator.rs`: NxN sticker state simulation (`CubeState`, `Cubie`, `FaceColor`, `FaceDir`).
  - `color_scheme.rs` & `stage_mask.rs`: WCA 24 orientations (`build_color_palette`) and stage-focused grey-out masks (`resolve_stage_mask_for_case`).
  - `quaternion.rs`: Unit quaternion and YXZ Euler rotation math (`Quat`, `EulerYxz`) with SLERP interpolation.
- **Domain Models & Presets (`src/domain.rs`, `src/presets.rs`)**:
  - Strongly typed enums and DTOs (`CubeMode`, `GripHand`, `EntityType`, `ImageType`, `SolvePenalty`, `SolveSource`, `ExportPayloadV1`).
  - Lazily parsed compile-time embedded presets (`include_str!`) via `OnceLock`: 2×2 (24 cases) + 3×3 (302 cases) + 4×4 (18 cases) = **344 cases**, plus `world_records.json`.
- **SVG Security & Legend Rendering (`src/legend/`)**:
  - `svg_sanitizer.rs`: Read-only `roxmltree` XML parser with `allow_dtd: false` and strict element/attribute whitelist (`sanitize_svg`, `sanitize_image_payload`) blocking `<script>`, `<foreignObject>`, event handlers, and unsafe URIs.
  - `svg_generator.rs`: Blank template and state legend SVG generation plus interactive cell hitboxes.
- **Training & Localization (`src/timer.rs`, `src/analyzer.rs`, `src/i18n.rs`)**:
  - WCA 1000ms hold-to-start timer state machine (`TimerMachine`, `HOLD_THRESHOLD_MS`) and Ao5/DNF statistics.
  - Scramble generator, local CFOP phase/TPS analyzer, L1–L3 coaching prompt builder, and ZH/EN dictionary.

### 2.2 `crates/sumo-storage` (SQLite WAL + FTS5 Persistence)

- **Connection & PRAGMAs (`src/repo.rs`, `src/migrations.rs`)**:
  - Applies `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON`, `PRAGMA synchronous = NORMAL`, and `PRAGMA cache_size = -2000`.
  - Versioned schema migration driven by `PRAGMA user_version` (`CURRENT_SCHEMA_VERSION = 1`).
- **Schema (`src/schema.sql`)**:
  - 9 core tables: `modules`, `sets`, `states`, `state_set_rel`, `formulas`, `letter_images`, `backups`, `settings`, `timer_solves`.
  - Full-text index: `states_fts` (`FTS5`, `tokenize = 'unicode61 remove_diacritics 0'`) indexing `code`, `name`, `desc`, and `formulas_text`.
  - Mastery Rollup Rule: a state is mastered if and only if at least one non-scramble (`is_scramble = 0`) formula for that state has `mastered = 1`.
- **Non-Destructive Seeding (`src/seed.rs`)**:
  - `Storage::seed_mode` tracks `preset_version_<mode>` in `settings`, skips existing `preset_key` records, preserves user edits and mastery flags, and updates `states_fts` atomically.
- **Backup Codec (`src/backup_codec.rs`)**:
  - Exports and imports standard `ExportPayloadV1` JSON (`schemaVersion: 1`, `app: "cubebase-linux"`) and adapts legacy flat CubeBase JSON backups.
  - Validates payloads before creating an automatic pre-import safety snapshot in `backups` and sanitizes all imported SVGs/images inside a single transaction.

### 2.3 Phase 2+ Skeleton Crates

- `crates/sumo-services`, `crates/sumo-gl`, and `crates/sumo-app` currently provide workspace wiring and placeholder entry points for subsequent desktop UI, 3D OpenGL rendering, and Linux service integration phases.

## 3. Security & Privacy Boundaries

1. **Zero-PII Static Gate (`tools/check_privacy.py`)**:
   - Scans repository text and asset filenames, rejecting absolute user home paths, non-placeholder email addresses, personal QQ identifiers, donation/payment references outside `docs/`, and private key/secret patterns.
2. **SVG & Image Sanitization (`sumo_core::legend::svg_sanitizer`)**:
   - All bundled presets, move icons, imported backups, and user-supplied payloads are validated through `sanitize_svg` / `sanitize_image_payload` using `roxmltree` with DTD parsing disabled.
3. **Offline-First & Strict SQLite Integrity**:
   - Foreign keys (`ON DELETE CASCADE`) and `CHECK` constraints enforce referential and enum validity at the database layer without network dependencies.

## 4. Verification Gates & Tooling

Run the full Phase 1 verification suite from the repository root (ensure `$HOME/.cargo/bin` is on `PATH`):

```bash
python3 tools/check_privacy.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Equivalent `Justfile` recipes:

```bash
just privacy       # Run zero-PII repository scan
just fmt-check     # Check rustfmt formatting
just lint          # Run clippy across all targets with -D warnings
just test          # Run all workspace unit and integration tests
just check         # Run privacy + fmt-check + lint + cargo check
just build-release # Run privacy + cargo build --release --workspace
just deb           # Run full gate + cargo deb -p sumo-app
```

Memory footprint sampling (for compiled `sumo-cube` binaries) is available via `tools/bench_memory.sh` (reads `/proc/<pid>/smaps_rollup` RSS/PSS metrics).

## 5. Attribution & Licensing

- Upstream inspiration and move SVG assets from **[Kidd-ing/CubeBase](https://github.com/Kidd-ing/CubeBase)** (MIT License) are documented in [NOTICE.md](NOTICE.md).
- Released under the [MIT License](LICENSE).
