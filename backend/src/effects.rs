// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2026 Rayek

//! What the plugin puts on gamescope, and how it takes it back (vibrance_effects.py): the SDR atom and the two looks,
//! restoring whatever was there before, telling our values from somebody else's and claiming our own leftovers after a
//! reconnect. control.rs decides when these run (under the mutation lock where Python holds it).
//!
//! gamescope's own "nobody has set this" is a negative wideness: both branches of buildSDRColorimetry turn it into
//! that branch's native gamut, so writing it back is the only value that means "off" on either kind of panel (1.0 is
//! neutral on one branch and the harshest setting on the other).

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use drl_plugin::{error, info};

use crate::lut::Encoding;
use crate::lutfile;
use crate::state::{LOG, Look, SAT_DEFAULT, can_restore_session, set_error, st};
use crate::x11::{self, ATOM_SDR_WIDENESS};

/// Where LUT files go when Decky gives no runtime folder; main sets it.
static SETTINGS_DIR: Mutex<String> = Mutex::new(String::new());

/// Where LUT files go when the loader gives no runtime folder.
pub fn set_settings_dir(dir: PathBuf) {
    *SETTINGS_DIR.lock().unwrap_or_else(|e| e.into_inner()) = dir.to_string_lossy().into_owned();
}

pub const SDR_UNSET: f64 = -1.0;
pub const SDR_LOOK_PER_UNIT: f64 = 0.5;
pub const SDR_LOOK_CEILING: f64 = 1.5;
pub const SDR_SOFT_STANDARD: f64 = 2.6;

fn name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// (atom value, look saturation) of a slider position on this mapping.
pub fn sdr_split_with(value: f64, neutral: f64, span: f64) -> (f64, f64) {
    if value == SAT_DEFAULT {
        return (SDR_UNSET, 1.0);
    }
    let above = value - SAT_DEFAULT;
    let on_atom = if span < above { span } else { above };
    let remainder = if 0.0 > above - span {
        0.0
    } else {
        above - span
    };
    let look = 1.0 + remainder * SDR_LOOK_PER_UNIT;
    let look = if SDR_LOOK_CEILING < look {
        SDR_LOOK_CEILING
    } else {
        look
    };
    (neutral + on_atom, look)
}

pub fn sdr_split(value: f64) -> (f64, f64) {
    let (neutral, span) = {
        let s = st();
        (s.sdr_neutral_atom, s.sdr_atom_span)
    };
    sdr_split_with(value, neutral, span)
}

pub fn runtime_dir() -> String {
    let env = std::env::var("DECKY_PLUGIN_RUNTIME_DIR").unwrap_or_default();
    let path = if env.is_empty() {
        SETTINGS_DIR
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    } else {
        env
    };
    let _ = std::fs::create_dir_all(&path); // the LUT write that follows fails and reports it
    path
}

/// Build the .cube and return its path, or None on failure (also when cancelled).
///
/// Two slots alternate rather than one file being rewritten: a changing path makes gamescope reload for certain, and
/// leaves the previous LUT intact until the new one is complete. The build runs off the event loop (a third of a
/// second in Python, a few hundredths here).
pub async fn write_look(
    saturation: f64,
    slot: u8,
    encoding: Encoding,
    prefix: &'static str,
    white: (f64, f64),
    cancelled: impl Fn() -> bool + Send + 'static,
) -> Option<String> {
    let path = Path::new(&runtime_dir()).join(format!("{prefix}-{slot}.cube"));
    let target = path.clone();
    let built = tokio::task::spawn_blocking(move || {
        lutfile::write(&target, saturation, encoding, white, &cancelled)
    })
    .await
    .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
    match built {
        Err(e) => {
            // Retried every slow tick; by its text alone, as each try's temporary has a new name.
            let shown = e.shown();
            let logged = st()
                .look_errors_logged
                .iter()
                .any(|(p, t)| *p == prefix && *t == shown);
            if !logged {
                error!("{LOG} could not write look: {}", e.message());
                let mut s = st();
                s.look_errors_logged.retain(|(p, _)| *p != prefix);
                s.look_errors_logged.push((prefix, shown));
            }
            None
        }
        Ok(built) => {
            st().look_errors_logged.retain(|(p, _)| *p != prefix);
            built.then(|| path.to_string_lossy().into_owned())
        }
    }
}

/// os.path.realpath (not strict): symlinks resolved as far as the path exists.
pub fn realpath(path: &Path) -> PathBuf {
    let mut absolute = PathBuf::from("/");
    let base = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for component in base.components() {
        match component {
            Component::ParentDir => {
                absolute.pop();
            }
            Component::Normal(part) => absolute.push(part),
            _ => {}
        }
    }
    let mut existing = absolute.clone();
    let mut rest = vec![];
    loop {
        if let Ok(real) = std::fs::canonicalize(&existing) {
            let mut out = real;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (
            existing.file_name().map(|n| n.to_owned()),
            existing.parent().map(Path::to_path_buf),
        ) {
            (Some(part), Some(parent)) => {
                rest.push(part);
                existing = parent;
            }
            _ => return absolute,
        }
    }
}

/// The slot number when `path` names one of this plugin's LUTs.
pub fn own_look_slot(path: Option<&str>, prefix: &str) -> Option<u8> {
    let path = path.filter(|p| !p.is_empty())?;
    let runtime = realpath(Path::new(&runtime_dir()));
    let candidate = realpath(Path::new(path));
    (0..2u8).find(|slot| candidate == runtime.join(format!("{prefix}-{slot}.cube")))
}

pub async fn apply_sdr() {
    let (target, skip) = {
        let s = st();
        let skip = s.unloading || !s.b("sdr_enabled") || s.disconnected || s.b("external_display");
        (s.f("sdr_saturation"), skip)
    };
    if skip {
        return;
    }
    if !can_restore_session() {
        set_error("sdr", "waiting for gamescope before applying SDR");
        return;
    }
    let (target, _look) = sdr_split(target);
    st().last_sdr_attempted = Some(target);
    if x11::write_float_atom(ATOM_SDR_WIDENESS, target).await {
        let mut s = st();
        s.last_sdr_written = Some(target);
        s.set("sdr_applied", true);
        s.set_error("sdr", "");
    } else {
        set_error("sdr", "could not write SDR to gamescope");
    }
}

/// Every SDR value of ours that may still be on the atom.
pub fn sdr_ours(extra: &[f64]) -> Vec<f64> {
    let s = st();
    [s.last_sdr_written, s.last_sdr_attempted]
        .into_iter()
        .flatten()
        .chain(extra.iter().copied())
        .collect()
}

/// A value somebody else left; a failed read (None) is not one.
pub fn sdr_foreign(live: Option<f64>, ours: &[f64]) -> bool {
    live.is_some_and(|live| ours.iter().all(|v| (live - v).abs() > 0.001))
}

pub async fn release_sdr() -> bool {
    let held = {
        let s = st();
        s.b("sdr_applied") || s.last_sdr_attempted.is_some()
    };
    if held && !can_restore_session() {
        set_error("sdr", "waiting for gamescope before restoring SDR");
        return false;
    }
    let look_ok = release_look(Look::Sdr).await;
    if !held {
        set_error("sdr", "");
        return look_ok;
    }
    let live = x11::read_float_atom(ATOM_SDR_WIDENESS).await;
    let ours = sdr_ours(&[]);
    if !ours.is_empty() && sdr_foreign(live, &ours) {
        let mut s = st();
        s.last_sdr_written = None;
        s.last_sdr_attempted = None;
        s.set("sdr_applied", false);
        s.set_error("sdr", "");
        return look_ok;
    }
    let target = st().sdr_baseline.unwrap_or(SDR_UNSET);
    if !x11::write_float_atom(ATOM_SDR_WIDENESS, target).await {
        set_error("sdr", "could not restore the previous gamescope SDR value");
        return false;
    }
    {
        let mut s = st();
        s.last_sdr_written = None;
        s.last_sdr_attempted = None;
        s.set("sdr_applied", false);
        s.set_error("sdr", "");
    }
    info!("{LOG} SDR released, restored {target:.3}");
    look_ok
}

/// Give a look atom back to whatever held it before us (an empty path clears gamescope's look).
pub async fn release_look(look: Look) -> bool {
    let spec = look.spec();
    let owned = st().look(look).path.clone();
    if let Some(owned) = owned {
        if !can_restore_session() {
            set_error(
                spec.error,
                &format!(
                    "waiting for gamescope before restoring the {} look",
                    spec.label
                ),
            );
            return false;
        }
        let live = x11::read_string_atom(spec.atom).await;
        if let Some(live) =
            live.filter(|l| *l != owned && own_look_slot(Some(l), spec.prefix).is_none())
        {
            st().look(look).baseline = Some(live);
        } else {
            let target = st().look(look).baseline.clone().unwrap_or_default();
            if !x11::write_string_atom(spec.atom, &target).await {
                set_error(
                    spec.error,
                    &format!("could not restore the previous {} look", spec.label),
                );
                return false;
            }
            st().look(look).baseline = (!target.is_empty()).then_some(target);
            info!("{LOG} {} look restored", spec.label);
        }
        st().look(look).path = None;
    }
    let mut s = st();
    s.set(spec.saturation, serde_json::Value::Null);
    s.set(spec.applied, false);
    s.look(look).failures = 0;
    s.set_error(spec.error, "");
    true
}

/// Before the first build: a LUT of ours still in the atom is ours again; anything else is the look to restore.
pub async fn claim_live_look(look: Look) {
    let spec = look.spec();
    let live = x11::read_string_atom(spec.atom).await;
    match own_look_slot(live.as_deref(), spec.prefix) {
        None => capture_look_baseline(look, live),
        Some(slot) => {
            let mut s = st();
            s.look(look).path = live;
            s.look(look).slot = slot;
        }
    }
}

/// Point gamescope at a finished LUT and record the outcome.
pub async fn commit_look(look: Look, path: &str, slot: u8, value: f64) {
    let spec = look.spec();
    if !can_restore_session() {
        set_error(
            spec.error,
            &format!(
                "waiting for gamescope before applying the {} look",
                spec.label
            ),
        );
        return;
    }
    capture_look_baseline(look, x11::read_string_atom(spec.atom).await);
    if st().unloading {
        return;
    }
    if x11::write_string_atom(spec.atom, path).await {
        {
            let mut s = st();
            s.look(look).slot = slot;
            s.look(look).path = Some(path.to_owned());
            s.set(spec.applied, true);
            s.set(spec.saturation, value);
            s.look(look).failures = 0;
            s.set_error(spec.error, "");
        }
        info!("{LOG} {} look {value:.2} -> {}", spec.label, name(path));
        return;
    }
    let mut s = st();
    if s.look(look).path.is_none() {
        s.look(look).slot = slot;
        s.look(look).path = Some(path.to_owned());
    }
    s.look(look).failures += 1;
    s.set_error(
        spec.error,
        &format!("could not write the {} LUT to gamescope", spec.label),
    );
}

pub fn look_enabled(look: Look) -> bool {
    let s = st();
    match look {
        Look::Hdr => s.b("hdr_enabled") && s.b("hdr_supported"),
        Look::Sdr => s.b("sdr_enabled"),
    }
}

/// The look saturation the slider asks for; 1.0 means no look.
pub fn look_wanted(look: Look) -> f64 {
    let s = st();
    match look {
        Look::Hdr => s.f("hdr_saturation"),
        Look::Sdr => sdr_split_with(s.f("sdr_saturation"), s.sdr_neutral_atom, s.sdr_atom_span).1,
    }
}

/// Keep a new foreign look before reclaiming an already owned atom.
pub fn capture_look_baseline(look: Look, live: Option<String>) {
    let spec = look.spec();
    let owned = st().look(look).path.clone();
    if let Some(live) = live.filter(|l| !l.is_empty())
        && Some(&live) != owned.as_ref()
        && own_look_slot(Some(&live), spec.prefix).is_none()
    {
        st().look(look).baseline = Some(live);
    }
}

/// Report reassert failures without hiding a pending replacement.
pub async fn reapply_look(look: Look, path: &str, live: Option<String>) {
    let spec = look.spec();
    capture_look_baseline(look, live);
    let requested = look_wanted(look);
    if requested == SAT_DEFAULT {
        release_look(look).await;
        return;
    }
    if !can_restore_session() {
        set_error(
            spec.error,
            &format!(
                "waiting for gamescope before applying the {} look",
                spec.label
            ),
        );
        return;
    }
    if st().unloading {
        return;
    }
    if !x11::write_string_atom(spec.atom, path).await {
        set_error(
            spec.error,
            &format!("could not reapply the {} LUT to gamescope", spec.label),
        );
    } else {
        let mut s = st();
        if s.public
            .get(spec.saturation)
            .and_then(serde_json::Value::as_f64)
            == Some(requested)
        {
            s.set_error(spec.error, "");
        }
    }
}

fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

/// Put a look back if the atom stopped pointing at ours.
pub async fn reassert_looks_if_dropped() {
    for look in Look::ALL {
        let spec = look.spec();
        let (path, applied) = {
            let mut s = st();
            (s.look(look).path.clone(), s.b(spec.applied))
        };
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            continue;
        };
        if !look_enabled(look) || !applied {
            continue;
        }
        let live = x11::read_string_atom(spec.atom).await;
        let neutral = look_wanted(look) == SAT_DEFAULT;
        if !exists(&path) || (live.as_deref() == Some(path.as_str()) && !neutral) {
            continue;
        }
        info!("{LOG} {} needs its look updated", name(&path));
        reapply_look(look, &path, live).await;
    }
}

/// Remember foreign baselines and adopt only our own stale paths.
pub async fn capture_existing_looks(preserve: bool) {
    for look in Look::ALL {
        let spec = look.spec();
        let owned = st().look(look).path.clone();
        let live = x11::read_string_atom(spec.atom).await;
        let slot = own_look_slot(live.as_deref(), spec.prefix);
        let mut s = st();
        if preserve
            && owned.is_some()
            && (live.as_ref().is_none_or(|l| l.is_empty()) || slot.is_some())
        {
            if let Some(live) = live.filter(|l| !l.is_empty() && Some(l) != owned.as_ref()) {
                s.look(look).path = Some(live);
                // Python stores the slot even when it is None; a None slot only happens with no live value here
                if let Some(slot) = slot {
                    s.look(look).slot = slot;
                }
                s.set(spec.saturation, serde_json::Value::Null);
            }
            continue;
        }
        s.set(spec.saturation, serde_json::Value::Null);
        s.look(look).baseline = if slot.is_none() { live.clone() } else { None };
        s.look(look).path = if slot.is_none() { None } else { live };
        s.set(spec.applied, slot.is_some());
        if let Some(slot) = slot {
            s.look(look).slot = slot;
        }
    }
}

/// Write the SDR atom again and point gamescope back at the looks on disk.
pub async fn reassert() {
    {
        let s = st();
        if s.unloading || s.disconnected || s.b("external_display") {
            return;
        }
    }
    if x11::display_is_external().await == Some(true) {
        return;
    }
    if st().b("sdr_enabled") {
        apply_sdr().await;
    }
    for look in Look::ALL {
        let spec = look.spec();
        let (path, applied) = {
            let mut s = st();
            (s.look(look).path.clone(), s.b(spec.applied))
        };
        if let Some(path) = path.filter(|p| !p.is_empty())
            && look_enabled(look)
            && applied
            && exists(&path)
        {
            reapply_look(look, &path, x11::read_string_atom(spec.atom).await).await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn realpath_keeps_what_does_not_exist() {
        assert_eq!(
            realpath(Path::new("/nonexistent-x/a/../b.cube")),
            PathBuf::from("/nonexistent-x/b.cube")
        );
    }
}
