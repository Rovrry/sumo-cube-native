-- SuMo SQLite Schema (v1)
-- 9 core domain tables + FTS5 full-text index matching legacy CubeBaseLinuxDB semantics.

CREATE TABLE IF NOT EXISTS modules (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    desc        TEXT NOT NULL DEFAULT '',
    type        TEXT NOT NULL CHECK (type IN ('builtIn', 'custom')),
    sort        INTEGER NOT NULL DEFAULT 0,
    cube_mode   TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    color       TEXT NOT NULL DEFAULT '#0EA5E9',
    folder      TEXT,
    icon_svg    TEXT,
    create_time TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_modules_mode_sort ON modules (cube_mode, sort, id);

CREATE TABLE IF NOT EXISTS sets (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id   INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    desc        TEXT NOT NULL DEFAULT '',
    type        TEXT NOT NULL CHECK (type IN ('builtIn', 'custom')),
    sort        INTEGER NOT NULL DEFAULT 0,
    cube_mode   TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    create_time TEXT NOT NULL,
    UNIQUE (module_id, name)
);

CREATE INDEX IF NOT EXISTS idx_sets_module_sort ON sets (module_id, sort, id);
CREATE INDEX IF NOT EXISTS idx_sets_mode_sort ON sets (cube_mode, sort, id);

CREATE TABLE IF NOT EXISTS states (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    code        TEXT NOT NULL,
    name        TEXT NOT NULL,
    desc        TEXT NOT NULL DEFAULT '',
    image       TEXT NOT NULL DEFAULT '',
    image_type  TEXT NOT NULL DEFAULT '' CHECK (image_type IN ('', 'svg', 'png', 'jpeg', 'webp')),
    cube_mode   TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    preset_key  TEXT,
    create_time TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_states_mode ON states (cube_mode, id);
CREATE INDEX IF NOT EXISTS idx_states_preset_key ON states (preset_key) WHERE preset_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS state_set_rel (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    state_id  INTEGER NOT NULL REFERENCES states(id) ON DELETE CASCADE,
    set_id    INTEGER NOT NULL REFERENCES sets(id) ON DELETE CASCADE,
    sort      INTEGER NOT NULL DEFAULT 0,
    cube_mode TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    UNIQUE (set_id, state_id)
);

CREATE INDEX IF NOT EXISTS idx_rel_set_sort ON state_set_rel (set_id, sort, id);
CREATE INDEX IF NOT EXISTS idx_rel_state ON state_set_rel (state_id);

CREATE TABLE IF NOT EXISTS formulas (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    state_id    INTEGER NOT NULL REFERENCES states(id) ON DELETE CASCADE,
    content     TEXT NOT NULL,
    formatted   TEXT NOT NULL,
    hand        TEXT NOT NULL DEFAULT '' CHECK (hand IN ('', 'top', 'middle', 'bottom')),
    remark      TEXT NOT NULL DEFAULT '',
    mastered    INTEGER NOT NULL DEFAULT 0 CHECK (mastered IN (0, 1)),
    is_scramble INTEGER NOT NULL DEFAULT 0 CHECK (is_scramble IN (0, 1)),
    sort        INTEGER NOT NULL DEFAULT 0,
    cube_mode   TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    create_time TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_formulas_state_sort ON formulas (state_id, sort, id);
CREATE INDEX IF NOT EXISTS idx_formulas_mastery ON formulas (state_id, is_scramble, mastered);

CREATE TABLE IF NOT EXISTS letter_images (
    key         TEXT PRIMARY KEY,
    mode        TEXT NOT NULL CHECK (mode IN ('2x2', '3x3', '4x4')),
    letter      TEXT NOT NULL,
    image       TEXT NOT NULL,
    image_type  TEXT NOT NULL CHECK (image_type IN ('svg', 'png', 'jpeg', 'webp')),
    update_time TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_letter_images_mode ON letter_images (mode, letter);

CREATE TABLE IF NOT EXISTS backups (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL,
    note       TEXT NOT NULL DEFAULT '',
    data_json  TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_backups_created ON backups (created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS timer_solves (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    cube_mode  TEXT NOT NULL CHECK (cube_mode IN ('2x2', '3x3', '4x4')),
    time_ms    INTEGER NOT NULL CHECK (time_ms >= 0),
    penalty    TEXT NOT NULL DEFAULT 'ok' CHECK (penalty IN ('ok', '+2', 'DNF')),
    scramble   TEXT NOT NULL DEFAULT '',
    solution   TEXT,
    source     TEXT CHECK (source IS NULL OR source IN ('manual', 'smart-cube')),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_timer_solves_mode_created ON timer_solves (cube_mode, created_at DESC, id DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS states_fts USING fts5(
    state_id UNINDEXED,
    cube_mode UNINDEXED,
    code,
    name,
    desc,
    formulas_text,
    tokenize = 'unicode61 remove_diacritics 0'
);
