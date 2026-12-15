//! Shared application state (`AppState`), selection context, and pub/sub notifications.

use std::cell::{Ref, RefCell, RefMut};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::gdk;
use sumo_core::cube::color_scheme::{build_color_palette, CubeColorPalette};
use sumo_core::{AppLocale, CubeMode, TimerStartMode};
use sumo_storage::Storage;

use crate::config::{AiSettingsConfig, AppConfig};
use crate::svg_cache::{SvgTextureCache, MAX_CACHE_BYTES};
use crate::theme::{self, AccentTheme, ThemeMode};

/// Events emitted when shared application state changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateEvent {
    ConfigChanged,
    ThemeChanged,
    ModeChanged,
    SelectionChanged,
    LibraryMutated,
    TimerMutated,
}

type Subscriber = (u64, Rc<dyn Fn(StateEvent)>);

/// Mutable inner container guarded by [`AppState`].
pub struct AppStateInner {
    pub storage: Storage,
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub current_mode: CubeMode,
    pub selected_module_id: Option<i64>,
    pub selected_set_id: Option<i64>,
    pub selected_state_id: Option<i64>,
    pub svg_cache: SvgTextureCache,
    subscribers: Vec<Subscriber>,
    next_subscriber_id: u64,
}

impl AppStateInner {
    /// Resolves fallback module/set/state selection for `current_mode` if none is selected.
    pub fn sync_selection_defaults(&mut self) {
        let Ok(modules) = self.storage.list_modules(self.current_mode) else {
            self.selected_module_id = None;
            self.selected_set_id = None;
            self.selected_state_id = None;
            return;
        };

        let module_valid = self
            .selected_module_id
            .is_some_and(|id| modules.iter().any(|m| m.id == Some(id)));
        if !module_valid {
            self.selected_module_id = modules.first().and_then(|m| m.id);
            self.selected_set_id = None;
            self.selected_state_id = None;
        }

        let Some(module_id) = self.selected_module_id else {
            self.selected_set_id = None;
            self.selected_state_id = None;
            return;
        };

        let Ok(sets) = self.storage.list_sets(module_id) else {
            self.selected_set_id = None;
            self.selected_state_id = None;
            return;
        };
        let set_valid = self
            .selected_set_id
            .is_some_and(|id| sets.iter().any(|s| s.id == Some(id)));
        if !set_valid {
            self.selected_set_id = sets.first().and_then(|s| s.id);
            self.selected_state_id = None;
        }

        let Some(set_id) = self.selected_set_id else {
            self.selected_state_id = None;
            return;
        };

        if let Ok(states) = self.storage.list_states_in_set(set_id) {
            let state_valid = self
                .selected_state_id
                .is_some_and(|id| states.iter().any(|s| s.id == Some(id)));
            if !state_valid {
                self.selected_state_id = states.first().and_then(|s| s.id);
            }
        } else {
            self.selected_state_id = None;
        }
    }
}

/// Thread-local GTK main-loop shared application state handle (`Rc<RefCell<AppStateInner>>`).
#[derive(Clone)]
pub struct AppState {
    inner: Rc<RefCell<AppStateInner>>,
}

impl AppState {
    /// Constructs a new [`AppState`] and initializes default selection for `config.cube_mode`.
    pub fn new(storage: Storage, config: AppConfig, config_path: PathBuf) -> Self {
        let current_mode = config.cube_mode;
        let mut inner = AppStateInner {
            storage,
            config,
            config_path,
            current_mode,
            selected_module_id: None,
            selected_set_id: None,
            selected_state_id: None,
            svg_cache: SvgTextureCache::new(MAX_CACHE_BYTES),
            subscribers: Vec::new(),
            next_subscriber_id: 1,
        };
        inner.sync_selection_defaults();
        Self {
            inner: Rc::new(RefCell::new(inner)),
        }
    }

    /// Borrows the inner state immutably.
    pub fn borrow(&self) -> Ref<'_, AppStateInner> {
        self.inner.borrow()
    }

    /// Borrows the inner state mutably.
    pub fn borrow_mut(&self) -> RefMut<'_, AppStateInner> {
        self.inner.borrow_mut()
    }

    /// Registers a state event callback and returns its subscription ID for cleanup.
    pub fn subscribe(&self, callback: impl Fn(StateEvent) + 'static) -> u64 {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_subscriber_id;
        inner.next_subscriber_id = inner.next_subscriber_id.saturating_add(1);
        inner.subscribers.push((id, Rc::new(callback)));
        id
    }

    /// Removes a previously registered subscriber by ID.
    pub fn unsubscribe(&self, id: u64) {
        let mut inner = self.inner.borrow_mut();
        inner.subscribers.retain(|(sub_id, _)| *sub_id != id);
    }

    /// Broadcasts `event` to all subscribers without holding a `RefCell` borrow across callbacks.
    pub fn notify(&self, event: StateEvent) {
        let listeners: Vec<Rc<dyn Fn(StateEvent)>> = {
            let inner = self.inner.borrow();
            inner
                .subscribers
                .iter()
                .map(|(_, cb)| Rc::clone(cb))
                .collect()
        };
        for cb in listeners {
            cb(event);
        }
    }

    /// Returns a cloned copy of the active [`AppConfig`].
    pub fn config(&self) -> AppConfig {
        self.inner.borrow().config.clone()
    }

    /// Returns the active WCA 24-orientation color palette.
    pub fn palette(&self) -> CubeColorPalette {
        let inner = self.inner.borrow();
        build_color_palette(inner.config.bottom_color, Some(inner.config.front_color))
    }

    /// Persists the active [`AppConfig`] to disk, logging any I/O failure without panicking.
    pub fn save_config(&self) {
        let (cfg, path) = {
            let inner = self.inner.borrow();
            (inner.config.clone(), inner.config_path.clone())
        };
        if let Err(err) = cfg.save(&path) {
            eprintln!(
                "[sumo-app] failed to save config to {}: {err}",
                path.display()
            );
        }
    }

    /// Updates theme mode, applies GTK CSS, saves config, and notifies listeners.
    pub fn set_theme_mode(&self, theme_mode: ThemeMode) {
        let (accent, reduce_transparency) = {
            let mut inner = self.inner.borrow_mut();
            inner.config.theme_mode = theme_mode;
            (inner.config.accent_theme, inner.config.reduce_transparency)
        };
        theme::apply_theme_with_options(theme_mode, accent, reduce_transparency);
        self.save_config();
        self.notify(StateEvent::ThemeChanged);
        self.notify(StateEvent::ConfigChanged);
    }

    /// Toggles between light and dark theme modes and returns the new mode.
    pub fn toggle_theme_mode(&self) -> ThemeMode {
        let next = self.inner.borrow().config.theme_mode.toggled();
        self.set_theme_mode(next);
        next
    }

    /// Updates accent theme, hot-reloads GTK CSS, saves config, and notifies listeners.
    pub fn set_accent_theme(&self, accent: AccentTheme) {
        let (theme_mode, reduce_transparency) = {
            let mut inner = self.inner.borrow_mut();
            inner.config.accent_theme = accent;
            (inner.config.theme_mode, inner.config.reduce_transparency)
        };
        theme::apply_theme_with_options(theme_mode, accent, reduce_transparency);
        self.save_config();
        self.notify(StateEvent::ThemeChanged);
        self.notify(StateEvent::ConfigChanged);
    }

    /// Toggles reduced-transparency high-contrast fallback, hot-reloads CSS, and persists config.
    pub fn set_reduce_transparency(&self, enabled: bool) {
        let (theme_mode, accent) = {
            let mut inner = self.inner.borrow_mut();
            if inner.config.reduce_transparency == enabled {
                return;
            }
            inner.config.reduce_transparency = enabled;
            (inner.config.theme_mode, inner.config.accent_theme)
        };
        theme::apply_theme_with_options(theme_mode, accent, enabled);
        self.save_config();
        self.notify(StateEvent::ThemeChanged);
        self.notify(StateEvent::ConfigChanged);
    }

    /// Switches active UI locale, saves config, and notifies listeners.
    pub fn set_locale(&self, locale: AppLocale) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.config.locale = locale;
        }
        self.save_config();
        self.notify(StateEvent::ConfigChanged);
    }

    /// Updates timer start trigger mode (`Hold` vs `Instant`), saves config, and notifies listeners.
    pub fn set_timer_start_mode(&self, start_mode: TimerStartMode) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.config.timer_start_mode == start_mode {
                return;
            }
            inner.config.timer_start_mode = start_mode;
        }
        self.save_config();
        self.notify(StateEvent::ConfigChanged);
    }

    /// Toggles on-demand PCM audio cue synthesis, saves config, and notifies listeners.
    pub fn set_sound_enabled(&self, enabled: bool) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.config.sound_enabled == enabled {
                return;
            }
            inner.config.sound_enabled = enabled;
        }
        self.save_config();
        self.notify(StateEvent::ConfigChanged);
    }

    /// Toggles the lightweight CubeNeko floating overlay, saves config, and notifies listeners.
    pub fn set_mascot_enabled(&self, enabled: bool) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.config.mascot_enabled == enabled {
                return;
            }
            inner.config.mascot_enabled = enabled;
        }
        self.save_config();
        self.notify(StateEvent::ConfigChanged);
    }

    /// Updates non-secret AI coach configuration, saves config, and notifies listeners.
    pub fn set_ai_config(&self, ai: AiSettingsConfig) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.config.ai == ai {
                return;
            }
            inner.config.ai = ai;
        }
        self.save_config();
        self.notify(StateEvent::ConfigChanged);
    }

    /// Switches active puzzle mode, resolves default module/set/state, saves config, and notifies.
    pub fn set_cube_mode(&self, mode: CubeMode) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.current_mode = mode;
            inner.config.cube_mode = mode;
            inner.selected_module_id = None;
            inner.selected_set_id = None;
            inner.selected_state_id = None;
            inner.sync_selection_defaults();
        }
        self.save_config();
        self.notify(StateEvent::ModeChanged);
        self.notify(StateEvent::SelectionChanged);
    }

    /// Selects a module and updates downstream set/state defaults.
    pub fn select_module(&self, module_id: Option<i64>) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.selected_module_id = module_id;
            inner.selected_set_id = None;
            inner.selected_state_id = None;
            inner.sync_selection_defaults();
        }
        self.notify(StateEvent::SelectionChanged);
    }

    /// Selects a set within the active module and updates default state selection.
    pub fn select_set(&self, set_id: Option<i64>) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.selected_set_id = set_id;
            inner.selected_state_id = None;
            inner.sync_selection_defaults();
        }
        self.notify(StateEvent::SelectionChanged);
    }

    /// Selects an individual case state.
    pub fn select_state(&self, state_id: Option<i64>) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.selected_state_id = state_id;
        }
        self.notify(StateEvent::SelectionChanged);
    }

    /// Renders (or retrieves from 8 MiB LRU cache) a [`gdk::Texture`] for `svg`.
    pub fn render_svg_texture(&self, svg: &str, width: i32, height: i32) -> Option<gdk::Texture> {
        self.inner
            .borrow_mut()
            .svg_cache
            .get_or_render(svg, width, height)
    }
}
