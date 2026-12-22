// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! The .cube files gamescope loads and the plugin's settings.json, both put on disk whole.
//!
//! A LUT is written beside its target and renamed over it (dk::fs), so gamescope never loads half a table; an
//! identical request whose file is unchanged on disk is not built again. settings.json is read strictly, never lost
//! (`.last-good`, damaged content kept as `.corrupt-*`) and replaced whole, keys the plugin does not know surviving.

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use dk::Error;
use dk::fs::{self, Content, Json, WriteOptions};
use serde_json::{Map, Value};

use crate::lut::{self, Encoding, LutError};
use crate::state::Look;
#[cfg(all(test, target_os = "linux"))]
use crate::tests::trial;
use crate::x11::{FileIdentity, file_identity};

/// 33 points: the usual size for a creative LUT; gamescope accepts 2 to 128.
pub const SIZE: usize = 33;
const CANCELLED: &str = "BuildCancelled";

type Request = (u64, usize, Encoding, u64, u64);
/// The lock serialising builds, and the metadata of the newest four.
static LOCK: Mutex<Vec<(String, Request, FileIdentity)>> = Mutex::new(Vec::new());
/// Set while the plugin unloads: no build may publish a file after that.
pub static DISABLED: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Delete the temp files of versions before dk::fs (which sweeps its own) that a killed process left, older than a
/// minute: another instance may still be writing one during a reload.
fn remove_stale(folder: &Path, belongs: impl Fn(&str) -> bool) {
    let folder = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        if belongs(&entry.file_name().to_string_lossy())
            && let Ok(m) = std::fs::symlink_metadata(entry.path())
            && m.modified().is_ok_and(|t| {
                now.duration_since(t)
                    .is_ok_and(|age| age.as_secs_f64() > 60.0)
            })
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn cancelled_error() -> Error {
    Error::new(CANCELLED, "")
}

/// Build the LUT into `path`: Ok(false) when cancelled, an error on failure.
pub fn write(
    path: &Path,
    saturation: f64,
    encoding: Encoding,
    white: (f64, f64),
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, Error> {
    let stop = || DISABLED.load(Ordering::SeqCst) || cancelled();
    let mut cache = lock(&LOCK);
    if stop() {
        return Ok(false);
    }
    let key = path.to_string_lossy().into_owned();
    let request: Request = (
        saturation.to_bits(),
        SIZE,
        encoding,
        white.0.to_bits(),
        white.1.to_bits(),
    );
    if let Some(pos) = cache
        .iter()
        .position(|(p, r, id)| *p == key && *r == request && Some(*id) == file_identity(path))
    {
        if stop() {
            return Ok(false);
        }
        let entry = cache.remove(pos);
        cache.push(entry);
        return Ok(true);
    }
    let folder = path.parent().unwrap_or(Path::new(""));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    remove_stale(folder, |entry| {
        entry.starts_with(&format!("{name}.")) && entry.ends_with(".tmp")
    });
    #[cfg(all(test, target_os = "linux"))]
    trial::disk();
    // The temp file is opened before the build runs: a folder that cannot be written fails before a full 33-cube.
    let mut build = |f: &mut File| -> Result<(), Error> {
        let text =
            lut::generate(saturation, SIZE, encoding, white, cancelled).map_err(|e| match e {
                LutError::Cancelled => cancelled_error(),
                LutError::Invalid(t) => Error::other(t),
            })?;
        if stop() {
            return Err(cancelled_error());
        }
        f.write_all(text.as_bytes())?;
        #[cfg(all(test, target_os = "linux"))]
        trial::step();
        Ok(())
    };
    // the last moment a cancel keeps the new table from gamescope
    let publish = |rename: &mut dyn FnMut() -> Result<(), Error>| {
        if stop() {
            return Err(cancelled_error());
        }
        rename()
    };
    let options = WriteOptions {
        mode: Some(0o644),
        commit: Some(&publish),
        ..WriteOptions::default()
    };
    match fs::write_atomic(path, Content::Writer(&mut build), &options) {
        Err(e) if e.name() == CANCELLED => return Ok(false),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    cache.retain(|(p, _, _)| *p != key);
    if let Some(identity) = file_identity(path) {
        cache.push((key, request, identity));
        while cache.len() > 4 {
            cache.remove(0);
        }
    }
    Ok(true)
}

/// Delete every colour table of the plugin in `folder`, also the temp file of one whose write was killed.
pub fn remove_all(folder: &Path) {
    let ours = |name: &str| {
        Look::ALL.iter().any(|look| {
            (0..2).any(|slot| {
                let table = format!("{}-{slot}.cube", look.spec().prefix);
                let rest = name.strip_prefix('.').unwrap_or(name).strip_prefix(&table);
                rest.is_some_and(|r| r.is_empty() || (r.starts_with('.') && r.ends_with(".tmp")))
            })
        })
    };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if ours(&entry.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Return once no build holds the files.
pub fn wait_for_writer() {
    drop(lock(&LOCK));
}

// ---- settings.json ----

/// The file's content as last read or written; a save merges over it. Its mutex is the settings lock.
static SAVED: std::sync::LazyLock<Mutex<Map<String, Value>>> =
    std::sync::LazyLock::new(|| Mutex::new(Map::new()));

/// The settings lock and what the file holds.
pub fn saved() -> std::sync::MutexGuard<'static, Map<String, Value>> {
    lock(&SAVED)
}

/// Read the file into the saved values; the notice to show when it was damaged, else "". An error means try again
/// later: the file is left as it is.
pub fn load_settings(path: &Path) -> Result<String, Error> {
    let mut saved = saved();
    let options = Json {
        validate: Some(&dk::json::require_object),
        ..Json::default()
    };
    let loaded = fs::load_json(path, Value::Object(Map::new()), &options)?;
    *saved = match loaded.value {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    Ok(match loaded.status {
        fs::Status::Lost => {
            let kept = if loaded.kept.is_empty() {
                String::new()
            } else {
                format!(" The old file is kept as {}.", loaded.kept)
            };
            format!("The saved settings could not be read, so defaults are in use.{kept}")
        }
        fs::Status::Recovered if !loaded.kept.is_empty() => format!(
            "The saved settings were damaged, so the last good copy is in use. The damaged file is kept as {}.",
            loaded.kept
        ),
        // also a missing file put back from its last good copy: nothing was lost
        _ => String::new(),
    })
}

/// Replace the file with `values` merged over what it holds, all or nothing. The caller holds the settings lock.
pub fn write_settings(
    saved: &mut Map<String, Value>,
    path: &Path,
    values: Map<String, Value>,
) -> Result<(), Error> {
    let mut snapshot = saved.clone();
    for (k, v) in values {
        snapshot.insert(k, v);
    }
    #[cfg(all(test, target_os = "linux"))]
    trial::disk();
    #[cfg(all(test, target_os = "linux"))]
    trial::step();
    fs::write_json(path, &Value::Object(snapshot.clone()), &Json::default())?;
    #[cfg(all(test, target_os = "linux"))]
    trial::step();
    *saved = snapshot;
    Ok(())
}
