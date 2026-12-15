// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! Which panel the plugin is driving, and what that means for the sliders (vibrance_panel.py, and vibrance_host.py's
//! EDID reads).
//!
//! The slider is mapped onto the branch of gamescope's buildSDRColorimetry the panel takes, decided by its
//! BIsWideGamut test on the EDID's red primary. Wide gamut: 0.0 is Rec.709, 1.0 the native gamut and nothing clamps,
//! so neutral is 1.0. Anything else: 0.0 is native and cfit() clamps at 1.0, so neutral is 0.0 and the atom gives out
//! at the slider's 200%; a look carries the rest. Calibration comes only from the EDID: gamescope's display scripts
//! are deliberately not read. An external display is somebody else's panel, so the plugin steps off it.

use std::io::Read;
use std::path::Path;
use std::sync::Mutex;

use dk::plugin::info;

use crate::edid;
use crate::effects::SDR_SOFT_STANDARD;
use crate::state::{LOG, PanelKey, SDR_MIN, SDR_SOFT_WIDE, clamp, st};
use crate::x11::{self, ATOM_EDID_PATH, ATOM_IS_EXTERNAL, file_identity};

const WIDE_GAMUT_RED_X: f64 = 0.650;
const WIDE_GAMUT_RED_Y: f64 = 0.320;
pub static DRM_SYSFS: Mutex<String> = Mutex::new(String::new());

fn drm_sysfs() -> String {
    let dir = DRM_SYSFS.lock().unwrap_or_else(|e| e.into_inner());
    if dir.is_empty() {
        "/sys/class/drm".to_owned()
    } else {
        dir.clone()
    }
}

/// (external, cache key, EDID bytes or None)
pub type Probe = (Option<bool>, PanelKey, Option<Vec<u8>>);

/// Read regular EDID metadata without waiting for a FIFO or device producer: opened before fstat (no race), with
/// O_NONBLOCK, following symlinks as sysfs EDID paths are.
pub fn read_edid(path: &str) -> Option<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits());
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = vec![];
    file.take(128 * 256 + 1).read_to_end(&mut data).ok()?;
    Some(data)
}

/// The built-in panel's EDID as the kernel reports it: an eDP, DSI or LVDS connector that is connected.
pub fn builtin_panel_edid_path() -> Option<String> {
    let root = drm_sysfs();
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    for name in names {
        if !["-eDP-", "-DSI-", "-LVDS-"]
            .iter()
            .any(|kind| name.contains(kind))
        {
            continue;
        }
        let dir = Path::new(&root).join(&name);
        match std::fs::read(dir.join("status"))
            .ok()
            .and_then(|s| String::from_utf8(s).ok())
        {
            Some(status) if status.is_ascii() && status.trim() == "connected" => {}
            _ => continue,
        }
        return Some(dir.join("edid").to_string_lossy().into_owned());
    }
    None
}

pub fn panel_supports_hdr(blob: Option<&[u8]>) -> Option<bool> {
    let supported = edid::supports_pq(blob?);
    if let Some(s) = supported {
        info!(
            "{LOG} panel {} PQ in its CTA-861 block",
            if s {
                "advertises"
            } else {
                "does not advertise"
            }
        );
    }
    supported
}

pub fn panel_is_wide_gamut(blob: Option<&[u8]>) -> Option<bool> {
    let (red_x, red_y) = edid::red_primary(blob?)?;
    let wide = red_x > WIDE_GAMUT_RED_X && red_y < WIDE_GAMUT_RED_Y;
    info!(
        "{LOG} panel red {red_x:.4},{red_y:.4} - {}",
        if wide { "wide gamut" } else { "standard gamut" }
    );
    Some(wide)
}

/// One root dump for session health and the panel's atoms: (count, probe), None when the dump did not complete (a
/// slow xprop is no verdict on the session).
pub async fn monitor_probe() -> Option<(usize, Option<Probe>)> {
    let out = x11::read_root_properties(&x11::display()).await?;
    let count = out.lines().filter(|l| l.starts_with("GAMESCOPE")).count();
    if count == 0 {
        return Some((0, None));
    }
    let (mut external, mut edid) = ("", "");
    for line in out.lines() {
        let name = line.split('(').next().unwrap_or_default();
        let name = name.split('=').next().unwrap_or_default().trim();
        if name == ATOM_IS_EXTERNAL {
            external = line;
        } else if name == ATOM_EDID_PATH {
            edid = line;
        }
    }
    let external = x11::parse_int_atom(external).map(|v| v != 0);
    let edid_path = match external {
        Some(true) => None,
        _ => x11::parse_string_atom(edid),
    };
    Some((count, Some(probe_panel(Some((external, edid_path))).await)))
}

/// Read display metadata without mutating settings or owning atoms.
pub async fn probe_panel(metadata: Option<(Option<bool>, Option<String>)>) -> Probe {
    let metadata = match metadata {
        Some(m) => m,
        None => {
            // One root dump, as the monitor takes: two reads let a timed-out IS_EXTERNAL pass for an absent one.
            if let Some((_, Some(probe))) = Box::pin(monitor_probe()).await {
                return probe;
            }
            (None, None)
        }
    };
    let (external, mut edid_path) = metadata;
    if edid_path.as_ref().is_none_or(|p| p.is_empty()) && external != Some(true) {
        edid_path = builtin_panel_edid_path();
    }
    let identity = edid_path
        .as_ref()
        .filter(|p| !p.is_empty())
        .and_then(|p| file_identity(Path::new(p)));
    let key = PanelKey {
        external: external.map(|_| external == Some(true)),
        edid_path: edid_path.clone(),
        identity,
    };
    let cached = {
        let s = st();
        s.panel_cache_key.as_ref() == Some(&key) && s.panel_cache_complete
    };
    let blob = match &edid_path {
        Some(p) if external != Some(true) && !cached && !p.is_empty() => read_edid(p),
        _ => None,
    };
    (external, key, blob)
}

type Shape = (u64, u64, bool, bool, u64, u64);

fn panel_shape() -> Shape {
    let s = st();
    (
        s.sdr_neutral_atom.to_bits(),
        s.sdr_atom_span.to_bits(),
        s.b("hdr_supported"),
        s.b("external_display"),
        s.sdr_white_point.0.to_bits(),
        s.sdr_white_point.1.to_bits(),
    )
}

pub fn use_mapping(wide: bool) {
    let mut s = st();
    if wide {
        (s.sdr_neutral_atom, s.sdr_atom_span) = (1.0, 2.0);
        s.set("sdr_soft_limit", SDR_SOFT_WIDE);
    } else {
        (s.sdr_neutral_atom, s.sdr_atom_span) = (0.0, 1.0);
        s.set("sdr_soft_limit", SDR_SOFT_STANDARD);
    }
}

/// Line the slider up with the branch this display takes; true when something moved.
pub async fn configure_for_panel(probe: Option<Probe>) -> bool {
    let (external, key, blob) = match probe {
        Some(probe) => probe,
        None => probe_panel(None).await,
    };
    {
        let s = st();
        if s.panel_cache_key.as_ref() == Some(&key) && s.panel_cache_complete {
            return false;
        }
    }
    let before = panel_shape();
    let kernel_edid = key
        .edid_path
        .as_ref()
        .is_some_and(|p| p.starts_with(&format!("{}/", drm_sysfs().trim_end_matches('/'))));
    {
        let mut s = st();
        s.panel_cache_key = Some(key);
        s.set("external_display", external == Some(true));
        if external == Some(true) {
            s.panel_cache_complete = true;
            drop(s);
            return before != panel_shape();
        }
    }
    let blob = blob.as_deref();
    let mut wide = panel_is_wide_gamut(blob);
    if blob == Some(&[][..]) && kernel_edid {
        wide = Some(false);
    }
    if edid::valid(blob) {
        st().sdr_white_point = edid::white_point(blob.unwrap_or_default());
    }
    if let Some(wide) = wide {
        use_mapping(wide);
    }
    let mut hdr = panel_supports_hdr(blob);
    if hdr == Some(false) && kernel_edid {
        hdr = None;
    }
    {
        let mut s = st();
        if let Some(hdr) = hdr {
            s.set("hdr_supported", hdr);
        }
        s.panel_cache_complete = (wide.is_some() && hdr.is_some()) || edid::valid(blob);
        let max = s.f("sdr_max");
        let sat = s.public["sdr_saturation"].clone();
        if let Ok(v) = clamp(&sat, SDR_MIN, max) {
            s.set("sdr_saturation", v);
        }
    }
    let after = panel_shape();
    if before != after {
        let s = st();
        let line = format!(
            "{LOG} SDR neutral atom {:.1}, atom span {:.1}, slider up to {:.1}, HDR half {}",
            s.sdr_neutral_atom,
            s.sdr_atom_span,
            s.f("sdr_max"),
            if s.b("hdr_supported") { "on" } else { "off" }
        );
        drop(s);
        info!("{line}");
    }
    before != after
}
