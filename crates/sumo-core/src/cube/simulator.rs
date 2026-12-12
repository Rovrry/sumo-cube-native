//! NxN Rubik's Cube state simulator supporting 2x2, 3x3, and 4x4 puzzles.
//!
//! Uses right-handed 3D integer coordinates and exact 90-degree integer rotations so
//! WCA Western (BOY) chirality and sticker adjacency remain mathematically exact:
//! - `U` (`+Y`): Yellow (`#FACC15`)
//! - `D` (`-Y`): White (`#F8FAFC`)
//! - `F` (`+Z`): Green (`#22C55E`)
//! - `B` (`-Z`): Blue (`#3B82F6`)
//! - `R` (`+X`): Orange (`#F97316`)
//! - `L` (`-X`): Red (`#EF4444`)

use serde::{Deserialize, Serialize};

use crate::cube::moves::{is_ascii_digits, resolve_canonical_move, validate_formula, FormulaError};
use crate::cube::transforms::{expand_moves_for_mode, invert_formula};
use crate::domain::CubeMode;

/// Canonical sticker color / solved face identifier in WCA Western (BOY) orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FaceColor {
    U,
    D,
    F,
    B,
    R,
    L,
}

impl FaceColor {
    /// All six faces in canonical `U, D, F, B, R, L` order.
    pub const ALL: [FaceColor; 6] = [
        FaceColor::U,
        FaceColor::D,
        FaceColor::F,
        FaceColor::B,
        FaceColor::R,
        FaceColor::L,
    ];

    /// Dense array index `0..6` matching [`FaceColor::ALL`].
    pub const fn index(self) -> usize {
        match self {
            FaceColor::U => 0,
            FaceColor::D => 1,
            FaceColor::F => 2,
            FaceColor::B => 3,
            FaceColor::R => 4,
            FaceColor::L => 5,
        }
    }

    /// Single-letter face notation (`'U'`, `'D'`, `'F'`, `'B'`, `'R'`, `'L'`).
    pub const fn as_char(self) -> char {
        match self {
            FaceColor::U => 'U',
            FaceColor::D => 'D',
            FaceColor::F => 'F',
            FaceColor::B => 'B',
            FaceColor::R => 'R',
            FaceColor::L => 'L',
        }
    }

    /// Canonical WCA Western (White-bottom, Yellow-top, Green-front) hex color.
    pub const fn canonical_hex(self) -> &'static str {
        match self {
            FaceColor::U => "#FACC15",
            FaceColor::D => "#F8FAFC",
            FaceColor::F => "#22C55E",
            FaceColor::B => "#3B82F6",
            FaceColor::R => "#F97316",
            FaceColor::L => "#EF4444",
        }
    }
}

/// Fixed 6-direction index for cubie sticker slots: `[Px, Nx, Py, Ny, Pz, Nz]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum FaceDir {
    Px = 0,
    Nx = 1,
    Py = 2,
    Ny = 3,
    Pz = 4,
    Nz = 5,
}

impl FaceDir {
    /// All six cubie sticker directions in fixed `[Px, Nx, Py, Ny, Pz, Nz]` order.
    pub const ALL: [FaceDir; 6] = [
        FaceDir::Px,
        FaceDir::Nx,
        FaceDir::Py,
        FaceDir::Ny,
        FaceDir::Pz,
        FaceDir::Nz,
    ];

    /// Index into `Cubie::stickers` (`0..6`).
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Unit normal `(nx, ny, nz)` in right-handed cube space.
    pub const fn normal(self) -> (i8, i8, i8) {
        match self {
            FaceDir::Px => (1, 0, 0),
            FaceDir::Nx => (-1, 0, 0),
            FaceDir::Py => (0, 1, 0),
            FaceDir::Ny => (0, -1, 0),
            FaceDir::Pz => (0, 0, 1),
            FaceDir::Nz => (0, 0, -1),
        }
    }

    /// Resolves a unit axis normal vector into its `FaceDir`.
    pub const fn from_normal(x: i8, y: i8, z: i8) -> Option<Self> {
        match (x, y, z) {
            (1, 0, 0) => Some(FaceDir::Px),
            (-1, 0, 0) => Some(FaceDir::Nx),
            (0, 1, 0) => Some(FaceDir::Py),
            (0, -1, 0) => Some(FaceDir::Ny),
            (0, 0, 1) => Some(FaceDir::Pz),
            (0, 0, -1) => Some(FaceDir::Nz),
            _ => None,
        }
    }

    /// Maps a spatial direction to its canonical solved face (`+Y -> U`, `-Y -> D`, `+Z -> F`, etc.).
    pub const fn canonical_face(self) -> FaceColor {
        match self {
            FaceDir::Px => FaceColor::R,
            FaceDir::Nx => FaceColor::L,
            FaceDir::Py => FaceColor::U,
            FaceDir::Ny => FaceColor::D,
            FaceDir::Pz => FaceColor::F,
            FaceDir::Nz => FaceColor::B,
        }
    }

    /// Spatial direction corresponding to a face in canonical orientation.
    pub const fn from_face(face: FaceColor) -> Self {
        match face {
            FaceColor::R => FaceDir::Px,
            FaceColor::L => FaceDir::Nx,
            FaceColor::U => FaceDir::Py,
            FaceColor::D => FaceDir::Ny,
            FaceColor::F => FaceDir::Pz,
            FaceColor::B => FaceDir::Nz,
        }
    }
}

/// A single cubie inside a 2x2, 3x3, or 4x4 puzzle with current and solved home coordinates.
///
/// # Integer Coordinate Convention
/// - **Odd cube (`Cube3x3`, N = 3)**: integer grid coordinates are `-1, 0, 1` (outer plane at `±1`).
/// - **Even cubes (`Cube2x2`, N = 2; `Cube4x4`, N = 4)**: half-step scaled integer coordinates
///   `2 * i - (N - 1)`, i.e. `-1, 1` for 2x2 (outer plane at `±1`) and `-3, -1, 1, 3` for 4x4
///   (outer plane at `±3`). Scaling even-cube centers by 2 keeps all 90-degree rotations
///   strictly integer and lossless with zero floating-point drift.
/// - `stickers` follows the fixed 6-direction order `[Px, Nx, Py, Ny, Pz, Nz]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cubie {
    pub x: i8,
    pub y: i8,
    pub z: i8,
    pub home_x: i8,
    pub home_y: i8,
    pub home_z: i8,
    pub stickers: [Option<FaceColor>; 6],
}

impl Cubie {
    /// Returns the sticker color currently facing `dir`, if any.
    pub const fn sticker(&self, dir: FaceDir) -> Option<FaceColor> {
        self.stickers[dir.index()]
    }
}

/// Complete N×N cube state backed by coordinate-addressed [`Cubie`] pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CubeState {
    mode: CubeMode,
    cubies: Vec<Cubie>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy)]
enum LayerFilter {
    All,
    GeX(i8),
    LeX(i8),
    EqX(i8),
    GeY(i8),
    LeY(i8),
    EqY(i8),
    GeZ(i8),
    LeZ(i8),
    EqZ(i8),
    InnerX(i8),
    InnerY(i8),
    InnerZ(i8),
}

impl LayerFilter {
    const fn matches(self, c: &Cubie) -> bool {
        match self {
            LayerFilter::All => true,
            LayerFilter::GeX(v) => c.x >= v,
            LayerFilter::LeX(v) => c.x <= v,
            LayerFilter::EqX(v) => c.x == v,
            LayerFilter::GeY(v) => c.y >= v,
            LayerFilter::LeY(v) => c.y <= v,
            LayerFilter::EqY(v) => c.y == v,
            LayerFilter::GeZ(v) => c.z >= v,
            LayerFilter::LeZ(v) => c.z <= v,
            LayerFilter::EqZ(v) => c.z == v,
            LayerFilter::InnerX(outer) => c.x.abs() < outer,
            LayerFilter::InnerY(outer) => c.y.abs() < outer,
            LayerFilter::InnerZ(outer) => c.z.abs() < outer,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct MoveSpec {
    axis: Axis,
    cw_sign: i8,
    filter: LayerFilter,
}

impl CubeState {
    /// Constructs a solved cube state (`N^3` cubies) for the given [`CubeMode`].
    pub fn solved(mode: CubeMode) -> Self {
        let coords = axis_coords(mode);
        let max_c = outer_bound(mode);
        let min_c = -max_c;
        let mut cubies = Vec::with_capacity(coords.len() * coords.len() * coords.len());

        for &x in coords {
            for &y in coords {
                for &z in coords {
                    let mut stickers = [None; 6];
                    if x == max_c {
                        stickers[FaceDir::Px.index()] = Some(FaceColor::R);
                    }
                    if x == min_c {
                        stickers[FaceDir::Nx.index()] = Some(FaceColor::L);
                    }
                    if y == max_c {
                        stickers[FaceDir::Py.index()] = Some(FaceColor::U);
                    }
                    if y == min_c {
                        stickers[FaceDir::Ny.index()] = Some(FaceColor::D);
                    }
                    if z == max_c {
                        stickers[FaceDir::Pz.index()] = Some(FaceColor::F);
                    }
                    if z == min_c {
                        stickers[FaceDir::Nz.index()] = Some(FaceColor::B);
                    }
                    cubies.push(Cubie {
                        x,
                        y,
                        z,
                        home_x: x,
                        home_y: y,
                        home_z: z,
                        stickers,
                    });
                }
            }
        }

        Self { mode, cubies }
    }

    /// Builds the pre-algorithm initial case state by applying the inverse of `formula`.
    pub fn from_algorithm_case(
        formula: &str,
        mode: CubeMode,
        normalize: bool,
    ) -> Result<Self, FormulaError> {
        let inverse = invert_formula(formula, mode)?;
        let mut state = Self::solved(mode);
        state.apply_formula(&inverse)?;
        if normalize {
            state.normalize_orientation();
        }
        Ok(state)
    }

    /// Puzzle dimension mode (`2x2`, `3x3`, or `4x4`).
    pub const fn mode(&self) -> CubeMode {
        self.mode
    }

    /// All `N^3` cubies in this state.
    pub fn cubies(&self) -> &[Cubie] {
        &self.cubies
    }

    /// Looks up the cubie currently sitting at integer coordinates `(x, y, z)`.
    pub fn cubie_at(&self, x: i8, y: i8, z: i8) -> Option<&Cubie> {
        self.cubies
            .iter()
            .find(|c| c.x == x && c.y == y && c.z == z)
    }

    /// Applies a single notation token (e.g. `"R"`, `"U'"`, `"Rw2"`, `"2R"`) after mode validation.
    pub fn apply_move(&mut self, token: &str) -> Result<(), FormulaError> {
        let validated = validate_formula(token, self.mode)?;
        let [single] = validated.tokens.as_slice() else {
            return Err(FormulaError::UnsupportedToken {
                snippet: token.trim().to_string(),
                mode: self.mode,
            });
        };
        if single == "(" || single == ")" || is_ascii_digits(single) {
            return Err(FormulaError::UnsupportedToken {
                snippet: token.trim().to_string(),
                mode: self.mode,
            });
        }
        let canonical = resolve_canonical_move(single, self.mode);
        self.apply_canonical_move(&canonical)
    }

    /// Validates, expands, and applies a full algorithm formula (supporting parens and repeats).
    pub fn apply_formula(&mut self, formula: &str) -> Result<(), FormulaError> {
        let expanded = expand_moves_for_mode(formula, self.mode)?;
        for token in expanded {
            let canonical = resolve_canonical_move(&token, self.mode);
            self.apply_canonical_move(&canonical)?;
        }
        Ok(())
    }

    /// Normalizes whole-cube rotation on odd-layered cubes (3x3) so the solved-`D` center
    /// rests at `(0, -1, 0)` and the solved-`F` center rests at `(0, 0, 1)`.
    pub fn normalize_orientation(&mut self) {
        if self.mode != CubeMode::Cube3x3 {
            return;
        }
        if let Some(d_center) = self
            .cubies
            .iter()
            .find(|c| c.home_x == 0 && c.home_y == -1 && c.home_z == 0)
            .copied()
        {
            if d_center.y == 1 {
                let _ = self.apply_canonical_move("x2");
            } else if d_center.z == 1 {
                let _ = self.apply_canonical_move("x'");
            } else if d_center.z == -1 {
                let _ = self.apply_canonical_move("x");
            } else if d_center.x == 1 {
                let _ = self.apply_canonical_move("z");
            } else if d_center.x == -1 {
                let _ = self.apply_canonical_move("z'");
            }
        }

        for _ in 0..4 {
            let aligned = self
                .cubies
                .iter()
                .find(|c| c.home_x == 0 && c.home_y == 0 && c.home_z == 1)
                .is_some_and(|f| f.x == 0 && f.y == 0 && f.z == 1);
            if aligned {
                break;
            }
            let _ = self.apply_canonical_move("y");
        }
    }

    /// Orientation-invariant solved check: every exterior face has one distinct uniform sticker color.
    pub fn is_solved(&self) -> bool {
        let mut expected: [Option<FaceColor>; 6] = [None; 6];
        for cubie in &self.cubies {
            for dir_idx in 0..6 {
                if let Some(col) = cubie.stickers[dir_idx] {
                    match expected[dir_idx] {
                        None => expected[dir_idx] = Some(col),
                        Some(prev) if prev != col => return false,
                        Some(_) => {}
                    }
                }
            }
        }

        let mut seen_colors = [false; 6];
        for face_col in expected {
            match face_col {
                Some(col) => {
                    if seen_colors[col.index()] {
                        return false;
                    }
                    seen_colors[col.index()] = true;
                }
                None => return false,
            }
        }
        true
    }

    /// Returns the cubie at row-major cell `(row, col)` when viewing `face` head-on.
    pub fn face_cubie(&self, face: FaceColor, row: usize, col: usize) -> Option<&Cubie> {
        let coords = axis_coords(self.mode);
        let n = coords.len();
        if row >= n || col >= n {
            return None;
        }
        let outer = outer_bound(self.mode);
        let (x, y, z) = match face {
            FaceColor::U => (coords[col], outer, coords[row]),
            FaceColor::D => (coords[col], -outer, coords[n - 1 - row]),
            FaceColor::F => (coords[col], coords[n - 1 - row], outer),
            FaceColor::B => (coords[n - 1 - col], coords[n - 1 - row], -outer),
            FaceColor::R => (outer, coords[n - 1 - row], coords[n - 1 - col]),
            FaceColor::L => (-outer, coords[n - 1 - row], coords[col]),
        };
        self.cubie_at(x, y, z)
    }

    /// Extracts an `N^2` row-major sticker grid for `face` in standard viewing orientation.
    pub fn face_grid(&self, face: FaceColor) -> Vec<FaceColor> {
        let coords = axis_coords(self.mode);
        let n = coords.len();
        let dir = FaceDir::from_face(face);
        let mut grid = vec![face; n * n];

        for row in 0..n {
            for col in 0..n {
                if let Some(col_val) = self.face_cubie(face, row, col).and_then(|c| c.sticker(dir))
                {
                    if let Some(cell) = grid.get_mut(row * n + col) {
                        *cell = col_val;
                    }
                }
            }
        }
        grid
    }

    fn apply_canonical_move(&mut self, canonical: &str) -> Result<(), FormulaError> {
        let (base, quarter_turns) = split_canonical_token(canonical);
        let spec = move_spec(base, self.mode).ok_or_else(|| FormulaError::UnsupportedToken {
            snippet: canonical.to_string(),
            mode: self.mode,
        })?;

        for cubie in &mut self.cubies {
            if !spec.filter.matches(cubie) {
                continue;
            }
            for _ in 0..quarter_turns {
                let (nx, ny, nz) = rot_vec(cubie.x, cubie.y, cubie.z, spec.axis, spec.cw_sign);
                cubie.x = nx;
                cubie.y = ny;
                cubie.z = nz;

                let mut next_stickers = [None; 6];
                for dir in FaceDir::ALL {
                    if let Some(col) = cubie.stickers[dir.index()] {
                        let (vx, vy, vz) = dir.normal();
                        let (rx, ry, rz) = rot_vec(vx, vy, vz, spec.axis, spec.cw_sign);
                        if let Some(next_dir) = FaceDir::from_normal(rx, ry, rz) {
                            next_stickers[next_dir.index()] = Some(col);
                        }
                    }
                }
                cubie.stickers = next_stickers;
            }
        }
        Ok(())
    }
}

const COORDS_2X2: [i8; 2] = [-1, 1];
const COORDS_3X3: [i8; 3] = [-1, 0, 1];
const COORDS_4X4: [i8; 4] = [-3, -1, 1, 3];

const fn axis_coords(mode: CubeMode) -> &'static [i8] {
    match mode {
        CubeMode::Cube2x2 => &COORDS_2X2,
        CubeMode::Cube3x3 => &COORDS_3X3,
        CubeMode::Cube4x4 => &COORDS_4X4,
    }
}

/// Outer plane coordinate (`1` for 2x2/3x3, `3` for 4x4).
pub(crate) const fn outer_bound(mode: CubeMode) -> i8 {
    match mode {
        CubeMode::Cube2x2 | CubeMode::Cube3x3 => 1,
        CubeMode::Cube4x4 => 3,
    }
}

/// Right-handed 90-degree integer rotation around `axis`.
const fn rot_vec(x: i8, y: i8, z: i8, axis: Axis, sign: i8) -> (i8, i8, i8) {
    match (axis, sign) {
        (Axis::X, 1) => (x, -z, y),
        (Axis::X, _) => (x, z, -y),
        (Axis::Y, 1) => (z, y, -x),
        (Axis::Y, _) => (-z, y, x),
        (Axis::Z, 1) => (-y, x, z),
        (Axis::Z, _) => (y, -x, z),
    }
}

fn split_canonical_token(token: &str) -> (&str, u8) {
    if let Some(base) = token.strip_suffix("2'") {
        (base, 2)
    } else if let Some(base) = token.strip_suffix('2') {
        (base, 2)
    } else if let Some(base) = token.strip_suffix('\'') {
        (base, 3)
    } else {
        (token, 1)
    }
}

fn move_spec(base: &str, mode: CubeMode) -> Option<MoveSpec> {
    let outer = outer_bound(mode);
    let wide_thresh: i8 = if mode == CubeMode::Cube4x4 { 1 } else { 0 };
    let inner: i8 = 1;

    match base {
        "R" => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: -1,
            filter: LayerFilter::GeX(outer),
        }),
        "L" => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: 1,
            filter: LayerFilter::LeX(-outer),
        }),
        "U" => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: -1,
            filter: LayerFilter::GeY(outer),
        }),
        "D" => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: 1,
            filter: LayerFilter::LeY(-outer),
        }),
        "F" => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::GeZ(outer),
        }),
        "B" => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: 1,
            filter: LayerFilter::LeZ(-outer),
        }),
        "x" => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: -1,
            filter: LayerFilter::All,
        }),
        "y" => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: -1,
            filter: LayerFilter::All,
        }),
        "z" => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::All,
        }),
        "r" | "Rw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: -1,
            filter: LayerFilter::GeX(wide_thresh),
        }),
        "l" | "Lw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: 1,
            filter: LayerFilter::LeX(-wide_thresh),
        }),
        "u" | "Uw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: -1,
            filter: LayerFilter::GeY(wide_thresh),
        }),
        "d" | "Dw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: 1,
            filter: LayerFilter::LeY(-wide_thresh),
        }),
        "f" | "Fw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::GeZ(wide_thresh),
        }),
        "b" | "Bw" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: 1,
            filter: LayerFilter::LeZ(-wide_thresh),
        }),
        "M" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: 1,
            filter: LayerFilter::InnerX(outer),
        }),
        "E" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: 1,
            filter: LayerFilter::InnerY(outer),
        }),
        "S" if mode != CubeMode::Cube2x2 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::InnerZ(outer),
        }),
        "MR" | "2R" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: -1,
            filter: LayerFilter::EqX(inner),
        }),
        "ML" | "2L" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: 1,
            filter: LayerFilter::EqX(-inner),
        }),
        "MU" | "2U" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: -1,
            filter: LayerFilter::EqY(inner),
        }),
        "MD" | "2D" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: 1,
            filter: LayerFilter::EqY(-inner),
        }),
        "MF" | "2F" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::EqZ(inner),
        }),
        "MB" | "2B" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: 1,
            filter: LayerFilter::EqZ(-inner),
        }),
        "3Rw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: -1,
            filter: LayerFilter::GeX(-inner),
        }),
        "3Lw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::X,
            cw_sign: 1,
            filter: LayerFilter::LeX(inner),
        }),
        "3Uw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: -1,
            filter: LayerFilter::GeY(-inner),
        }),
        "3Dw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Y,
            cw_sign: 1,
            filter: LayerFilter::LeY(inner),
        }),
        "3Fw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: -1,
            filter: LayerFilter::GeZ(-inner),
        }),
        "3Bw" if mode == CubeMode::Cube4x4 => Some(MoveSpec {
            axis: Axis::Z,
            cw_sign: 1,
            filter: LayerFilter::LeZ(inner),
        }),
        _ => None,
    }
}
