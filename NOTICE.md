# Third-Party Notices and Upstream Attribution

素魔 (SuMo) is an independent, MIT-licensed Linux desktop application inspired by and acknowledging the following open-source project and community standards.

---

## 1. Kidd-ing / CubeBase (魔小库)

- **Repository:** https://github.com/Kidd-ing/CubeBase
- **Referenced Commit:** `00ea304`
- **License:** MIT License
- **Copyright:** Copyright (c) 2026 Kidd-ing

### How CubeBase Inspired and Contributed to This Project
1. **Product & Data Model Philosophy:** The four-level offline algorithm library hierarchy (`CubeMode -> Module -> StateSet -> Shared State -> Formulas`), remove-vs-delete semantics, mastery badge rules, formula notation validation rules, and visual move-to-image mapping concept are directly inspired by CubeBase.
2. **Bundled SVG Move Illustrations:** The audited vector move icons under `assets/cube-moves/` (`2x2`, `3x3`, `4x4`, 228 SVG files) are derived from `Kidd-ing/CubeBase` under the MIT License; blank legend templates are generated programmatically in `crates/sumo-core/src/legend/svg_generator.rs`.

### Upstream MIT License Text

```text
MIT License

Copyright (c) 2026 Kidd-ing

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 2. Speedcubing Community Algorithm Notation

The preloaded 3x3 official Layer-by-Layer (21 cases) and CFOP algorithm pack (41 F2L, 57 OLL, and 21 PLL standard cases) uses standard WCA/Singmaster move notation and widely published community speedcubing algorithms compiled for offline study.

---

## 3. Open-Source Dependencies

This software is built with open-source Rust crates and Linux system libraries including `serde`, `serde_json`, `thiserror`, `rusqlite` (SQLite), `roxmltree`, `chrono`, `rand`, `base64`, `gtk4-rs` / GTK4, and `libadwaita`, each governed by their respective open-source licenses recorded in `Cargo.lock`.
