// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2026 Rayek

//! Talking to gamescope: its X servers and the root-window atoms on them (vibrance_x11.py).
//!
//! Every read and write goes through xprop, the one X client every gamescope session ships, run by dk::process (the
//! system's libraries, a timeout). Under an emulator (an x86-64 backend under FEX) it is the host's native xprop.
//!
//! gamescope runs an X server per XWayland instance and listens on the root window of every one of them, so a write to
//! any of them takes effect. What cannot be assumed is that a given server is there at all, and xprop exits 0 whether
//! or not the atom it was asked for exists. The server is picked by looking for gamescope's own atoms, favouring the
//! one carrying the docking state, then the fuller surface.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dk::process::{self, Options};

pub const ATOM_SDR_WIDENESS: &str = "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS";
pub const ATOM_LOOK_PQ: &str = "GAMESCOPE_COLOR_LOOK_PQ";
pub const ATOM_LOOK_G22: &str = "GAMESCOPE_COLOR_LOOK_G22";
pub const ATOM_EDID_PATH: &str = "GAMESCOPE_DISPLAY_EDID_PATH";
pub const ATOM_IS_EXTERNAL: &str = "GAMESCOPE_DISPLAY_IS_EXTERNAL";

const SOCKET_DIR: &str = "/tmp/.X11-unix";
const FALLBACK: [&str; 2] = [":0", ":1"];

/// The server in use and every server found, both replaced by `pick_display`; scans in a row that found gamescope
/// but could not read every server.
struct Servers {
    display: String,
    displays: Vec<String>,
    deferred: u32,
}

static SERVERS: Mutex<Servers> = Mutex::new(Servers {
    display: String::new(),
    displays: Vec::new(),
    deferred: 0,
});

/// How long one xprop may take; the plugin shortens it while unloading.
pub static TIMEOUT_MS: AtomicU64 = AtomicU64::new(3000);

/// xprop's path; the tests put a stand-in here.
#[cfg(test)]
pub static PROGRAM: Mutex<String> = Mutex::new(String::new());

fn servers() -> std::sync::MutexGuard<'static, Servers> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The X server in use (`DISPLAY`).
pub fn display() -> String {
    let s = servers();
    if s.display.is_empty() {
        FALLBACK[0].to_owned()
    } else {
        s.display.clone()
    }
}

fn displays() -> Vec<String> {
    let s = servers();
    if s.displays.is_empty() {
        FALLBACK.iter().map(|d| (*d).to_owned()).collect()
    } else {
        s.displays.clone()
    }
}

fn program() -> String {
    #[cfg(test)]
    {
        let program = PROGRAM.lock().unwrap_or_else(|e| e.into_inner());
        if !program.is_empty() {
            return program.clone();
        }
    }
    // The host's own xprop under an emulator: an emulated one is slow, or missing.
    match process::emulated() {
        true => process::host_path("/usr/bin/xprop"),
        false => "xprop".to_owned(),
    }
}

/// Whether xprop is on the PATH children get (`shutil.which("xprop", path=...)`).
pub fn installed() -> bool {
    let env = process::system_env(&[]);
    let path = env
        .get(std::ffi::OsStr::new("PATH"))
        .cloned()
        .unwrap_or_default();
    std::env::split_paths(&path).any(|dir| {
        let file = dir.join("xprop");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(&file)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        file.is_file()
    })
}

fn timeout() -> Duration {
    Duration::from_millis(TIMEOUT_MS.load(Ordering::SeqCst))
}

fn options(display: &str) -> Options {
    Options {
        env: Some(process::system_env(&[
            ("DISPLAY", display),
            ("LC_ALL", "C.UTF-8"),
        ])),
        ..Options::default()
    }
}

/// stdout of `xprop -root ...`, or None when xprop could not run or timed out.
///
/// xprop exits 0 with nothing useful when an atom is absent and prints nothing when the server is gone, so "" is an
/// answer. None is not: it says nothing about gamescope, only that this one read did not complete.
async fn xprop(args: &[&str], display: Option<&str>) -> Option<String> {
    let display = display.map_or_else(self::display, str::to_owned);
    let mut argv = vec![program(), "-root".to_owned()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    process::run(&argv, timeout(), options(&display))
        .await
        .ok()
        .map(|out| out.stdout_text())
}

async fn xprop_set(name: &str, format: &str, value: &str) -> bool {
    let argv = [&program(), "-root", "-f", name, format, "-set", name, value];
    let options = Options {
        check: true,
        ..options(&display())
    };
    process::run(&argv, timeout(), options).await.is_ok()
}

/// gamescope stores these floats bit-cast into a CARDINAL.
pub fn float_to_cardinal(value: f64) -> u32 {
    (value as f32).to_bits()
}

pub fn cardinal_to_float(raw: i128) -> Option<f64> {
    let value = f32::from_bits((raw & 0xFFFF_FFFF) as u32);
    value.is_finite().then_some(f64::from(value))
}

/// Python's `int(text)` for what xprop prints: an optional sign and decimal digits.
fn py_int(text: &str) -> Option<i128> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.strip_prefix('+').unwrap_or(text).parse().ok()
}

/// The text after `= ` in xprop's line, stripped.
fn value_of(out: &str) -> Option<&str> {
    out.split_once("= ").map(|(_, v)| v.trim())
}

pub fn parse_int_atom(out: &str) -> Option<i128> {
    py_int(value_of(out)?)
}

/// A plain CARDINAL, not one of the floats gamescope bit-casts.
pub async fn read_int_atom(name: &str) -> Option<i128> {
    parse_int_atom(&xprop(&[name], None).await.unwrap_or_default())
}

/// True when gamescope drives something other than the built-in panel; None when the atom is missing (an older
/// build, read as internal).
pub async fn display_is_external() -> Option<bool> {
    read_int_atom(ATOM_IS_EXTERNAL).await.map(|v| v != 0)
}

pub async fn read_float_atom(name: &str) -> Option<f64> {
    cardinal_to_float(read_int_atom(name).await?)
}

pub async fn write_float_atom(name: &str, value: f64) -> bool {
    xprop_set(name, "32c", &float_to_cardinal(value).to_string()).await
}

/// UTF8_STRING, matching what gamescope writes for its own path atoms.
pub async fn write_string_atom(name: &str, value: &str) -> bool {
    xprop_set(name, "8u", value).await
}

pub async fn read_string_atom(name: &str) -> Option<String> {
    parse_string_atom(&xprop(&[name], None).await.unwrap_or_default())
}

/// xprop quotes backslashes and quotes, newlines and tabs, and octal bytes; only that grammar is decoded.
pub fn parse_string_atom(out: &str) -> Option<String> {
    let mut value = value_of(out)?.to_owned();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let raw = &value.as_bytes()[1..value.len() - 1];
        let mut bytes = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            let octal = raw
                .get(i + 1..i + 4)
                .filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
            match (raw[i], octal, raw.get(i + 1)) {
                (b'\\', Some(d), _) => {
                    let n = d.iter().fold(0u32, |n, b| n * 8 + u32::from(b - b'0'));
                    // shortcut: Python fails on \400 and above (bytes([n])); kept as written, xprop never prints them
                    match u8::try_from(n) {
                        Ok(byte) => bytes.push(byte),
                        Err(_) => bytes.extend_from_slice(&raw[i..i + 4]),
                    }
                    i += 4;
                }
                (b'\\', None, Some(&c)) if b"\\\"nt".contains(&c) => {
                    bytes.push(match c {
                        b'n' => b'\n',
                        b't' => b'\t',
                        other => other,
                    });
                    i += 2;
                }
                (byte, _, _) => {
                    bytes.push(byte);
                    i += 1;
                }
            }
        }
        value = String::from_utf8_lossy(&bytes).into_owned();
    }
    (!value.contains('\0') && !value.is_empty()).then_some(value)
}

/// What identifies a file at a stable path: (dev, ino, size, mtime_ns, ctime_ns).
pub type FileIdentity = [i128; 5];

/// Detect replacement, edits and deletion at a stable pathname.
pub fn file_identity(path: &Path) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.as_os_str().is_empty() {
            return None;
        }
        let m = std::fs::metadata(path).ok()?;
        let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
        Some([
            i128::from(m.dev()),
            i128::from(m.ino()),
            i128::from(m.size()),
            ns(m.mtime(), m.mtime_nsec()),
            ns(m.ctime(), m.ctime_nsec()),
        ])
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// The server's socket identifies a session even at the same DISPLAY: (display, the socket's identity).
pub type Identity = (String, FileIdentity);

pub fn session_identity() -> Option<Identity> {
    let display = display();
    let number = display.strip_prefix(':').unwrap_or(&display);
    let number = number.split('.').next().unwrap_or_default();
    let identity = file_identity(&PathBuf::from(SOCKET_DIR).join(format!("X{number}")))?;
    Some((display, identity))
}

pub async fn read_root_properties(display: &str) -> Option<String> {
    xprop(&[], Some(display)).await
}

fn gamescope_lines(out: &str) -> usize {
    out.lines().filter(|l| l.starts_with("GAMESCOPE")).count()
}

pub async fn count_gamescope_atoms(display: &str) -> usize {
    gamescope_lines(&read_root_properties(display).await.unwrap_or_default())
}

/// Every X server on the box, read off its socket: how many gamescope starts and which numbers they get vary.
fn display_candidates() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(SOCKET_DIR) else {
        return FALLBACK.iter().map(|d| (*d).to_owned()).collect();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.len() > 1 && n.starts_with('X') && n[1..].bytes().all(|b| b.is_ascii_digit()))
        .collect();
    names.sort();
    if names.is_empty() {
        return FALLBACK.iter().map(|d| (*d).to_owned()).collect();
    }
    names.iter().map(|n| format!(":{}", &n[1..])).collect()
}

/// Settle on an X server gamescope is actually behind: one carrying GAMESCOPE_DISPLAY_IS_EXTERNAL wins (docking is
/// read from it), between the rest the fuller surface. The server (or None) and what each one showed, for the log.
pub async fn pick_display() -> (Option<String>, String) {
    let candidates = display_candidates();
    servers().displays = candidates.clone();
    let (mut best, mut best_rank) = (None, (false, 0));
    let mut seen = vec![];
    let mut unanswered = false;
    for candidate in &candidates {
        let out = read_root_properties(candidate).await;
        unanswered |= out.is_none();
        let out = out.unwrap_or_default();
        let count = gamescope_lines(&out);
        let root = out
            .lines()
            .any(|l| l.starts_with(&format!("{ATOM_IS_EXTERNAL}(")));
        seen.push(format!(
            "{candidate}: {count} gamescope atoms{}",
            if root { ", docking state" } else { "" }
        ));
        if count > 0 && (root, count) > best_rank {
            (best, best_rank) = (Some(candidate.clone()), (root, count));
        }
    }
    let scan = seen.join("; ");
    let mut s = servers();
    // A server that timed out may be the one carrying the docking state; ask again rather than settle for the rest.
    // A server that never answers (a hung desktop session) cannot hold gamescope back for long.
    if let Some(best) = &best
        && (best_rank.0 || !unanswered || s.deferred >= 3)
    {
        s.display = best.clone();
        s.deferred = 0;
        return (Some(best.clone()), scan);
    }
    s.deferred = if best.is_some() { s.deferred + 1 } else { 0 }; // in a row only
    (None, scan)
}

/// The SDR atom as found on every X server we are not using; None when a server could not be read.
///
/// A write from any server takes effect while a read only ever sees one of them, so two plugins on different servers
/// fight over the picture without either seeing the other in the value it reads back.
pub async fn foreign_sdr_values() -> Option<Vec<(String, String)>> {
    let current = display();
    let mut found = vec![];
    for candidate in displays() {
        if candidate == current {
            continue;
        }
        let out = xprop(&[ATOM_SDR_WIDENESS], Some(&candidate)).await?;
        if let Some(value) = value_of(&out) {
            found.push((candidate, value.to_owned()));
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_go_out_as_their_32_bit_pattern() {
        assert_eq!(float_to_cardinal(1.0), 1_065_353_216);
        assert_eq!(float_to_cardinal(-1.0), 3_212_836_864);
        assert_eq!(float_to_cardinal(2.5), 1_075_838_976);
        assert_eq!(cardinal_to_float(1_065_353_216), Some(1.0));
        assert_eq!(
            cardinal_to_float(-1_082_130_432),
            Some(-1.0),
            "a signed print"
        );
        assert_eq!(cardinal_to_float(0x7F80_0000), None, "infinity is no value");
    }

    #[test]
    fn atoms_read_as_python_reads_xprops_lines() {
        let line = "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS(CARDINAL) = 1065353216\n";
        assert_eq!(parse_int_atom(line), Some(1_065_353_216));
        assert_eq!(parse_int_atom("X(CARDINAL) = +7"), Some(7));
        assert_eq!(parse_int_atom("X(CARDINAL) = 1, 2"), None);
        assert_eq!(parse_int_atom("X:  not found."), None);
        assert_eq!(parse_int_atom(""), None);
        let path =
            "GAMESCOPE_COLOR_LOOK_PQ(UTF8_STRING) = \"/a b/\\\"q\\\"\\\\\\n\\t\\303\\251.cube\"\n";
        assert_eq!(
            parse_string_atom(path).as_deref(),
            Some("/a b/\"q\"\\\n\t\u{e9}.cube")
        );
        assert_eq!(parse_string_atom("X(UTF8_STRING) = \"\""), None);
        assert_eq!(parse_string_atom("X(UTF8_STRING) = \"a\\000b\""), None);
        assert_eq!(
            parse_string_atom("X(UTF8_STRING) = \"\\x\""),
            Some("\\x".into())
        );
        assert_eq!(parse_string_atom("X(STRING) = plain"), Some("plain".into()));
        assert_eq!(
            gamescope_lines("GAMESCOPE_A(X) = 1\n_NET(X) = 2\nGAMESCOPE_B(X) = 3"),
            2
        );
    }
}
