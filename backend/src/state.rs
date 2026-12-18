// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! What the plugin remembers while it runs, and what its sliders mean (vibrance_state.py).
//!
//! The number on the slider means the same thing on every machine: 1.0 is neutral, up is more saturated. What it maps
//! to on gamescope does not (see panel.rs). HDR is the plugin's own LUT, so its ceiling is where the maths stops
//! paying for itself: past about 1.3 clipping in saturated areas becomes visible.

use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::{Map, Value, json};

use crate::lut::{D65, Encoding};
use crate::x11::{self, ATOM_LOOK_G22, ATOM_LOOK_PQ, Identity};

pub const LOG: &str = "[deckyvibrancehdr]";

pub const SDR_MIN: f64 = 1.0;
pub const SDR_MAX_WIDE: f64 = 3.0;
pub const SDR_SOFT_WIDE: f64 = 2.0;
pub const HDR_MIN: f64 = 1.0;
pub const HDR_MAX: f64 = 1.5;
pub const HDR_SOFT_LIMIT: f64 = 1.3;
pub const SAT_DEFAULT: f64 = 1.0;
pub const MAX_GAMES: usize = 200;

/// DEFAULT_SETTINGS (control::KEYS gives their order).
pub fn default_setting(key: &str) -> Value {
    match key {
        "sdr_enabled" | "hdr_enabled" => Value::Bool(false),
        _ => json!(SAT_DEFAULT),
    }
}

/// vibrance_state.Refused: a change the plugin cannot make now; its text is shown to the user.
#[derive(Debug)]
pub struct Refused(pub String);

impl From<Refused> for dk::Error {
    fn from(refused: Refused) -> Self {
        dk::Error::new("Refused", refused.0).into_refusal()
    }
}

/// vibrance_state.clamp: a finite number (not a bool) put within lo..hi.
pub fn clamp(v: &Value, lo: f64, hi: f64) -> Result<f64, Refused> {
    let Some(x) = v.as_f64().filter(|x| x.is_finite()) else {
        return Err(Refused("saturation must be a finite number".into()));
    };
    let x = if lo > x { lo } else { x };
    Ok(if hi < x { hi } else { x })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Sdr,
    Hdr,
}

/// One row of vibrance_effects.LOOKS: what tells the two looks apart.
pub struct LookSpec {
    pub atom: &'static str,
    pub encoding: Encoding,
    pub label: &'static str,
    pub prefix: &'static str,
    pub applied: &'static str,
    pub saturation: &'static str,
    pub generating: &'static str,
    /// the `<error>_error` field
    pub error: &'static str,
    pub worker: &'static str,
}

impl Look {
    pub const ALL: [Look; 2] = [Look::Sdr, Look::Hdr];
    pub fn spec(self) -> &'static LookSpec {
        match self {
            Look::Sdr => &LookSpec {
                atom: ATOM_LOOK_G22,
                encoding: Encoding::G22,
                label: "SDR",
                prefix: "sdr-look",
                applied: "sdr_look_applied",
                saturation: "sdr_look_saturation",
                generating: "sdr_generating",
                error: "sdr_look",
                worker: "sdr_look",
            },
            Look::Hdr => &LookSpec {
                atom: ATOM_LOOK_PQ,
                encoding: Encoding::Pq,
                label: "HDR",
                prefix: "hdr-look",
                applied: "hdr_applied",
                saturation: "hdr_applied_saturation",
                generating: "generating",
                error: "hdr",
                worker: "hdr",
            },
        }
    }
}

/// The bookkeeping of one look (`state.<x>_look_path`, _baseline, _slot, the generation and look_failures).
#[derive(Default)]
pub struct LookState {
    pub path: Option<String>,
    pub baseline: Option<String>,
    pub slot: u8,
    /// hdr_generation for HDR, sdr_look_generation for SDR
    pub generation: u64,
    pub failures: u32,
}

pub struct PluginState {
    pub public: Map<String, Value>,
    pub sdr_baseline: Option<f64>,
    pub last_sdr_written: Option<f64>,
    pub last_sdr_attempted: Option<f64>,
    pub sdr_generation: u64,
    pub looks: [LookState; 2],
    pub sdr_white_point: (f64, f64),
    pub reassert_strikes: u32,
    pub slow_checks: u32,
    pub panel_cache_key: Option<PanelKey>,
    pub panel_cache_complete: bool,
    pub unloading: bool,
    pub save_generation: u64,
    pub settings_dirty: bool,
    pub settings_loaded: bool,
    pub foreign_sdr_seen: Option<Vec<(String, String)>>,
    pub foreign_active_ticks: u32,
    pub disconnected: bool,
    pub session_identity: Option<Identity>,
    pub connect_ours: Vec<f64>,
    pub reassert_generation: u64,
    pub sdr_neutral_atom: f64,
    pub sdr_atom_span: f64,
    pub display_scan_logged: Option<String>,
    pub look_errors_logged: Vec<(&'static str, String)>,
    pub everyday: Option<Map<String, Value>>,
    /// app id -> {"name", and every setting}
    pub games: Map<String, Value>,
    /// {"appid", "name"} of the running game
    pub game: Option<(String, String)>,
}

/// vibrance_panel's cache key: ("edid", path, identity) or ("external", external, path, identity).
#[derive(Clone, Debug, PartialEq)]
pub struct PanelKey {
    pub external: Option<bool>,
    pub edid_path: Option<String>,
    pub identity: Option<x11::FileIdentity>,
}

impl PluginState {
    pub fn new() -> Self {
        PluginState {
            public: match json!({
                "ready": false,
                "reason": "starting up",
                "sdr_enabled": false,
                "hdr_enabled": false,
                "sdr_saturation": SAT_DEFAULT,
                "hdr_saturation": SAT_DEFAULT,
                "sdr_applied": false,
                "sdr_look_applied": false,
                "hdr_applied": false,
                "hdr_applied_saturation": null,
                "sdr_look_saturation": null,
                "sdr_error": "",
                "sdr_look_error": "",
                "hdr_error": "",
                "settings_error": "",
                "settings_notice": "",
                "settings_loaded": false,
                "generating": false,
                "sdr_generating": false,
                "conflict": "",
                "external_display": false,
                "hdr_supported": true,
                "sdr_min": SDR_MIN,
                "sdr_max": SDR_MAX_WIDE,
                "sdr_soft_limit": SDR_SOFT_WIDE,
                "hdr_min": HDR_MIN,
                "hdr_max": HDR_MAX,
                "hdr_soft_limit": HDR_SOFT_LIMIT,
                "scope": "",
                "games": {},
                "game": null,
            }) {
                Value::Object(m) => m,
                _ => unreachable!(),
            },
            sdr_baseline: None,
            last_sdr_written: None,
            last_sdr_attempted: None,
            sdr_generation: 0,
            looks: Default::default(),
            sdr_white_point: D65,
            reassert_strikes: 0,
            slow_checks: 0,
            panel_cache_key: None,
            panel_cache_complete: false,
            unloading: false,
            save_generation: 0,
            settings_dirty: false,
            settings_loaded: false,
            foreign_sdr_seen: None,
            foreign_active_ticks: 0,
            disconnected: false,
            session_identity: None,
            connect_ours: vec![],
            reassert_generation: 0,
            sdr_neutral_atom: 1.0,
            sdr_atom_span: 2.0,
            display_scan_logged: None,
            look_errors_logged: vec![],
            everyday: None,
            games: Map::new(),
            game: None,
        }
    }

    pub fn b(&self, key: &str) -> bool {
        self.public
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
    pub fn f(&self, key: &str) -> f64 {
        self.public.get(key).and_then(Value::as_f64).unwrap_or(0.0)
    }
    pub fn s(&self, key: &str) -> &str {
        self.public.get(key).and_then(Value::as_str).unwrap_or("")
    }
    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.public.insert(key.to_owned(), value.into());
    }
    pub fn look(&mut self, look: Look) -> &mut LookState {
        &mut self.looks[look as usize]
    }

    /// An operation may clear only its own error, never another half's.
    pub fn set_error(&mut self, component: &str, message: &str) {
        self.set(&format!("{component}_error"), message);
        if self.b("ready") {
            let errors: Vec<&str> = ["sdr", "sdr_look", "hdr", "settings"]
                .iter()
                .map(|p| self.s(&format!("{p}_error")))
                .filter(|e| !e.is_empty())
                .collect();
            let reason = if errors.is_empty() {
                "ready".to_owned()
            } else {
                errors.join("; ")
            };
            self.set("reason", reason);
        }
    }
}

pub static STATE: LazyLock<Mutex<PluginState>> = LazyLock::new(|| Mutex::new(PluginState::new()));

/// The state, held only between two steps: never across a read or write of gamescope, never across an await.
pub fn st() -> MutexGuard<'static, PluginState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_error(component: &str, message: &str) {
    st().set_error(component, message);
}

/// Guard restores: a replaced server is adopted before anything of ours is written to it.
pub fn can_restore_session() -> bool {
    let (known, disconnected) = {
        let s = st();
        (s.session_identity.clone(), s.disconnected)
    };
    match known {
        None => !disconnected,
        Some(known) => x11::session_identity() == Some(known),
    }
}
