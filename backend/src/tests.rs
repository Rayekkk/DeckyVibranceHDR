// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! What reaches the display or the disk, checked against the Python plugin's own output (golden.rs, written by
//! tests/golden.py from DeckyVibranceHDR 1.4.0), and the plugin's whole life against a stand-in xprop.

use std::cell::RefCell;
#[cfg(target_os = "linux")]
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;

use dk::fs::{fault, sha256, sweep_temp};
use dk::rpc::Ready;
use dk::update::{Channel, Config, Updates};
use serde_json::{Value, json};

use crate::golden::{EDIDS, LUTS, SDR_SPLIT, SETTINGS_JSON};
use crate::lut::{self, Encoding};
#[cfg(target_os = "linux")]
use crate::panel;
use crate::state::{PluginState, st};
use crate::{About, REPOSITORY, control, edid, effects, lutfile, plugin, x11};

fn encoding(name: &str) -> Encoding {
    if name == "pq" {
        Encoding::Pq
    } else {
        Encoding::G22
    }
}

/// Where a test makes the plugin's work go wrong: after every xprop, in the middle of a colour table's write and before
/// and after that of the settings.
#[cfg(target_os = "linux")]
pub mod trial {
    use dk::fs::fault;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    static LEFT: Mutex<Option<u32>> = Mutex::new(None);
    /// 0: not on trial, 1: full, 2: with room again.
    static DISK: AtomicU32 = AtomicU32::new(0);

    pub fn step() {
        let mut left = LEFT.lock().unwrap();
        let now = *left == Some(0);
        *left = left.and_then(|n| n.checked_sub(1));
        drop(left);
        assert!(!now, "a trial");
    }

    pub fn panic_at(step: u32) {
        *LEFT.lock().unwrap() = Some(step);
    }

    /// Whether the panic asked for came.
    pub fn panicked() -> bool {
        LEFT.lock().unwrap().is_none()
    }

    /// The faults of dk are per thread: this is the one that writes.
    pub fn disk() {
        match DISK.load(SeqCst) {
            0 => {}
            1 => fault::fail_after_bytes(0, fault::ENOSPC),
            _ => fault::clear(),
        }
    }

    pub fn disk_full(full: bool) {
        DISK.store(if full { 1 } else { 2 }, SeqCst);
    }

    pub fn over() {
        *LEFT.lock().unwrap() = None;
        DISK.store(0, SeqCst);
    }
}

/// A folder of its own for each test, removed afterwards.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vibrance-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn every_lut_is_byte_for_byte_pythons() {
    for &(enc, saturation, size, x, y, sha) in LUTS {
        let text = lut::generate(saturation, size, encoding(enc), (x, y), &|| false).unwrap();
        assert_eq!(
            sha256(text.as_bytes()),
            sha,
            "{enc} {saturation} {size} ({x}, {y})"
        );
    }
}

#[test]
fn black_stays_black_and_neutral_is_the_identity() {
    // OLED: a raised black floor would light every pixel; gamescope's bRaisesBlackLevelFloor stays false
    for (enc, white) in [
        (Encoding::Pq, lut::D65),
        (Encoding::G22, lut::D65),
        (Encoding::G22, (0.3125, 0.3291)),
    ] {
        for saturation in [1.0, 1.01, 1.3, 1.5] {
            let text = lut::generate(saturation, 33, enc, white, &|| false).unwrap();
            let first = text.lines().nth(6).unwrap();
            assert_eq!(first, "0.000000 0.000000 0.000000", "{enc:?} {saturation}");
        }
    }
    let neutral = lut::generate(1.0, 3, Encoding::Pq, lut::D65, &|| false).unwrap();
    let rows: Vec<&str> = neutral.lines().skip(6).collect();
    assert_eq!(rows[0], "0.000000 0.000000 0.000000");
    assert_eq!(rows[1], "0.500000 0.000000 0.000000");
    assert_eq!(rows[26], "1.000000 1.000000 1.000000");
}

#[test]
fn a_cancelled_or_invalid_build_writes_nothing() {
    assert_eq!(
        lut::generate(1.2, 33, Encoding::Pq, lut::D65, &|| true),
        Err(lut::LutError::Cancelled)
    );
    assert!(matches!(
        lut::generate(f64::NAN, 33, Encoding::Pq, lut::D65, &|| false),
        Err(lut::LutError::Invalid(_))
    ));
    assert!(matches!(
        lut::generate(1.2, 1, Encoding::Pq, lut::D65, &|| false),
        Err(lut::LutError::Invalid(_))
    ));
    let bad_white = lut::generate(1.2, 33, Encoding::G22, (0.0, 0.3), &|| false);
    assert_eq!(
        bad_white,
        Err(lut::LutError::Invalid("invalid source white point".into()))
    );
}

#[test]
fn the_sdr_atom_gets_pythons_bits_for_every_slider_step() {
    for line in SDR_SPLIT.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let value: f64 = f[0].parse().unwrap();
        for (i, (neutral, span)) in [(1.0, 2.0), (0.0, 1.0)].into_iter().enumerate() {
            let (atom, look) = effects::sdr_split_with(value, neutral, span);
            assert_eq!(
                x11::float_to_cardinal(atom).to_string(),
                f[1 + 2 * i],
                "{line}"
            );
            assert_eq!(format!("{look:?}"), f[2 + 2 * i], "{line}");
        }
    }
    // neutral is gamescope's own "unset" on both mappings: neither panel is touched at 100%
    for (neutral, span) in [(1.0, 2.0), (0.0, 1.0)] {
        assert_eq!(
            effects::sdr_split_with(1.0, neutral, span),
            (effects::SDR_UNSET, 1.0)
        );
    }
}

#[test]
fn the_edid_reads_as_python_reads_it() {
    for &(hex, valid, red, white, pq) in EDIDS {
        let blob: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(edid::valid(Some(&blob)), valid, "{hex}");
        assert_eq!(edid::red_primary(&blob), red, "{hex}");
        assert_eq!(edid::white_point(&blob), white, "{hex}");
        assert_eq!(edid::supports_pq(&blob), pq, "{hex}");
    }
}

#[test]
fn settings_are_written_as_python_writes_them() {
    let _builds = builds();
    let value = dk::json::parse(SETTINGS_JSON.as_bytes(), None).unwrap();
    assert_eq!(
        format!("{}\n", dk::json::dumps(&value, Some(1))),
        SETTINGS_JSON
    );
    let dir = Scratch::new("settings");
    let path = dir.0.join("settings.json");
    let mut saved = serde_json::Map::new();
    let values = value.as_object().unwrap().clone();
    lutfile::write_settings(&mut saved, &path, values).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SETTINGS_JSON);
    assert_eq!(
        std::fs::read_to_string(dir.0.join("settings.json.last-good")).unwrap(),
        SETTINGS_JSON
    );
    #[cfg(unix)]
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn damaged_settings_are_kept_and_named_in_the_notice() {
    let _builds = builds(); // the saved values are the whole process's
    let dir = Scratch::new("recover");
    let path = dir.0.join("settings.json");
    assert_eq!(lutfile::load_settings(&path).unwrap(), "");
    std::fs::write(&path, "").unwrap(); // Decky's empty first file
    assert_eq!(lutfile::load_settings(&path).unwrap(), "");
    let mut saved = serde_json::Map::new();
    let values = json!({"sdr_enabled": true}).as_object().unwrap().clone();
    lutfile::write_settings(&mut saved, &path, values).unwrap();
    std::fs::write(&path, "{broken").unwrap();
    let notice = lutfile::load_settings(&path).unwrap();
    assert!(
        notice.starts_with(
            "The saved settings were damaged, so the last good copy is in use. The damaged file is kept as \
             settings.json.corrupt-"
        ),
        "{notice}"
    );
    assert_eq!(lutfile::saved()["sdr_enabled"], true);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        lutfile::load_settings(&path).unwrap(),
        "",
        "a missing file comes back from its good copy: nothing was lost"
    );
    assert_eq!(lutfile::saved()["sdr_enabled"], true);
    std::fs::remove_file(dir.0.join("settings.json.last-good")).unwrap();
    std::fs::write(&path, "[1]").unwrap();
    let notice = lutfile::load_settings(&path).unwrap();
    assert!(notice.starts_with(
        "The saved settings could not be read, so defaults are in use. The old file is kept as settings.json.corrupt-"
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1]");
}

/// Unix only: an unchanged file is told by its identity (inode, times), which Windows does not give.
#[cfg(unix)]
#[test]
fn a_lut_file_is_published_whole_and_not_rebuilt() {
    let _builds = builds();
    let dir = Scratch::new("lutfile");
    let path = dir.0.join("hdr-look-1.cube");
    let (_, saturation, _, x, y, sha) = LUTS[4];
    std::fs::write(&path, "").unwrap();
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    std::fs::set_permissions(&path, private).unwrap();
    assert!(lutfile::write(&path, saturation, Encoding::Pq, (x, y), &|| false).unwrap());
    let written = std::fs::read(&path).unwrap();
    assert_eq!(sha256(&written), sha);
    assert_eq!(mode(&path), 0o644);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(lutfile::write(&path, saturation, Encoding::Pq, (x, y), &|| false).unwrap());
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
    assert!(!lutfile::write(&path, 1.31, Encoding::Pq, (x, y), &|| true).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), written);
    let leftovers = std::fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

/// Both looks switch between two files, so going back to any of the four must not cost a build.
#[cfg(unix)]
#[test]
fn all_four_tables_are_remembered() {
    let _builds = builds();
    let dir = Scratch::new("lut-four");
    let paths = ["hdr-look-0", "hdr-look-1", "sdr-look-0", "sdr-look-1"]
        .map(|name| dir.0.join(format!("{name}.cube")));
    let write_all = || {
        paths.each_ref().map(|path| {
            assert!(lutfile::write(path, 1.2, Encoding::Pq, lut::D65, &|| false).unwrap());
            x11::file_identity(path).unwrap()
        })
    };
    assert_eq!(write_all(), write_all(), "a table was built again");
}

#[cfg(unix)]
#[test]
fn a_file_is_known_by_its_time_to_the_nanosecond() {
    let dir = Scratch::new("identity");
    let path = dir.0.join("file");
    let time = std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_789);
    let file = std::fs::File::create(&path).unwrap();
    file.set_modified(time).unwrap();
    let [.., modified, _changed] = x11::file_identity(&path).unwrap();
    assert_eq!(modified, 1_700_000_000_123_456_789);
}

/// `lutfile::DISABLED` is the whole process's, and the life test ends with it set.
static BUILDS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn builds() -> std::sync::MutexGuard<'static, ()> {
    let guard = BUILDS.lock().unwrap_or_else(|e| e.into_inner());
    lutfile::DISABLED.store(false, std::sync::atomic::Ordering::SeqCst);
    guard
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_table_stopped_before_it_is_in_place_leaves_the_old_one() {
    let _builds = builds();
    let dir = Scratch::new("lut-stopped");
    let path = dir.0.join("hdr-look-0.cube");
    std::fs::write(&path, "old").unwrap();
    let write = |cancelled: &dyn Fn() -> bool| {
        lutfile::write(&path, 1.2, Encoding::Pq, lut::D65, cancelled)
    };
    // cancelled only once the whole table is in the temp file
    let written = || {
        std::fs::read_dir(&dir.0).unwrap().flatten().any(|e| {
            e.path() != path && std::fs::metadata(e.path()).is_ok_and(|info| info.len() > 0)
        })
    };
    assert!(!write(&written).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");

    lutfile::DISABLED.store(true, std::sync::atomic::Ordering::SeqCst); // the plugin unloads
    let unloading = write(&|| false);
    lutfile::DISABLED.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(!unloading.unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(names(&dir.0), ["hdr-look-0.cube"]);
}

#[test]
fn a_build_removes_only_old_temp_files_of_its_own_table() {
    let _builds = builds();
    let dir = Scratch::new("lut-stale");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    for (name, stale) in [
        ("hdr-look-0.cube.x1.tmp", true),  // versions before 1.4
        ("hdr-look-0.cube.x2.tmp", false), // another instance may still be writing it
        ("hdr-look-0.cube.bak", true),
        ("hdr-look-1.cube.x1.tmp", true),
    ] {
        let file = std::fs::File::create(dir.0.join(name)).unwrap();
        if stale {
            file.set_modified(old).unwrap();
        }
    }
    let path = dir.0.join("hdr-look-0.cube");
    assert!(lutfile::write(&path, 1.2, Encoding::Pq, lut::D65, &|| false).unwrap());
    assert_eq!(
        names(&dir.0),
        [
            "hdr-look-0.cube",
            "hdr-look-0.cube.bak",
            "hdr-look-0.cube.x2.tmp",
            "hdr-look-1.cube.x1.tmp"
        ]
    );
}

/// Uninstalling deletes the tables after this wait: a build that ended later would leave its file behind.
#[test]
fn waiting_for_the_writer_lasts_until_the_table_is_in_place() {
    let _builds = builds();
    let dir = Scratch::new("lut-wait");
    let path = dir.0.join("hdr-look-0.cube");
    let (started, building) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            let running = move || {
                let _ = started.send(());
                false
            };
            lutfile::write(&path, 1.2, Encoding::Pq, lut::D65, &running).unwrap()
        });
        building.recv().unwrap();
        lutfile::wait_for_writer();
        assert!(path.exists());
    });
}

#[test]
fn a_lut_killed_or_out_of_space_at_any_step_leaves_a_whole_table() {
    let _builds = builds();
    let dir = Scratch::new("lut-faults");
    let path = dir.0.join("hdr-look-0.cube");
    let build = |saturation| lutfile::write(&path, saturation, Encoding::Pq, lut::D65, &|| false);
    assert!(build(1.1).unwrap());
    let old = std::fs::read(&path).unwrap();
    fault::record();
    assert!(build(1.2).unwrap());
    let steps = fault::steps().len();
    fault::clear();
    let new = std::fs::read(&path).unwrap();
    assert!(steps > 2 && old != new);

    std::fs::write(&path, &old).unwrap();
    fault::fail_after_bytes(1000, fault::ENOSPC);
    assert!(build(1.2).is_err());
    fault::clear();
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(names(&dir.0), ["hdr-look-0.cube"]);

    let mut left = 0;
    for step in 0..steps {
        std::fs::write(&path, &old).unwrap();
        fault::kill_at_step(step);
        let _ = build(1.2);
        fault::clear();
        let now = std::fs::read(&path).unwrap();
        assert!(now == old || now == new, "step {step}");
        left += sweep_temp(&dir.0).unwrap().len(); // what the next start does
        assert_eq!(names(&dir.0), ["hdr-look-0.cube"], "step {step}");
    }
    assert!(left > 0, "no step left a temp file: nothing was tested");
}

#[test]
fn settings_survive_a_full_disk_and_a_kill_at_any_step() {
    let _builds = builds();
    let dir = Scratch::new("settings-faults");
    let path = dir.0.join("settings.json");
    let values = |sdr: f64| {
        let values = json!({"sdr_saturation": sdr});
        values.as_object().unwrap().clone()
    };
    let mut saved = serde_json::Map::new();
    lutfile::write_settings(&mut saved, &path, values(2.0)).unwrap();
    fault::record();
    lutfile::write_settings(&mut saved, &path, values(2.5)).unwrap();
    let steps = fault::steps().len();
    fault::fail_after_bytes(0, fault::ENOSPC);
    assert!(lutfile::write_settings(&mut saved, &path, values(3.0)).is_err());
    fault::clear();
    assert_eq!(saved, values(2.5), "a failed save is not taken as saved");
    for step in 0..steps {
        lutfile::write_settings(&mut saved, &path, values(2.0)).unwrap();
        fault::kill_at_step(step);
        let _ = lutfile::write_settings(&mut saved, &path, values(2.5));
        fault::clear();
        sweep_temp(&dir.0).unwrap();
        let read = dk::fs::read_json(&path, Value::Null, &Default::default()).unwrap();
        let kept = read["sdr_saturation"].as_f64();
        assert!(matches!(kept, Some(2.0 | 2.5)), "step {step}: {read}");
        assert_eq!(names(&dir.0), ["settings.json", "settings.json.last-good"]);
    }
}

#[test]
fn uninstalling_removes_every_table_and_the_rest_of_a_killed_build_only() {
    let dir = Scratch::new("uninstall");
    for name in [
        "hdr-look-0.cube",
        "sdr-look-1.cube",
        ".hdr-look-1.cube.4242.0123456789ab.tmp",
        "sdr-look-0.cube.x1.tmp", // versions before 1.4
        "hdr-look-0.cube.bak",
        "hdr-look-2.cube",
        "settings.json",
        "theirs.cube",
    ] {
        std::fs::write(dir.0.join(name), "x").unwrap();
    }
    lutfile::remove_all(&dir.0);
    assert_eq!(
        names(&dir.0),
        [
            "hdr-look-0.cube.bak",
            "hdr-look-2.cube",
            "settings.json",
            "theirs.cube"
        ]
    );
}

/// The panel's own calls are taken; one it does not make changes nothing and shows no internals.
#[test]
fn calls_take_the_values_the_panel_sends() {
    let _builds = builds();
    let dir = Scratch::new("calls");
    control::set_settings_path(dir.0.join("settings.json"));
    let clean = || {
        let mut s = st();
        *s = PluginState::new();
        s.settings_loaded = true;
        s.disconnected = true; // nothing goes to a screen
    };
    let home = std::env::temp_dir();
    let about = About {
        updates: Updates::new(Config::new(REPOSITORY, "D", "D", "1.0.0", &home)),
        version: "1.0.0".into(),
        home: "/home/deck".into(),
    };
    let ready = Ready::new();
    ready.set();
    let plugin = plugin(Rc::new(about), ready);
    let call = |name: &str, args: &Value| {
        let args = args.as_array().unwrap().clone();
        plugin.call(name, args).unwrap()
    };
    clean();
    assert_eq!(
        call("get_version", &json!([])),
        json!({"ok": true, "version": "1.0.0", "home": "/home/deck"})
    );
    for (name, args, key, value) in [
        (
            "set_sdr_enabled",
            json!([true, 2]),
            "sdr_saturation",
            json!(2.0),
        ),
        (
            "set_sdr_enabled",
            json!([true, 9.5]),
            "sdr_saturation",
            json!(3.0),
        ),
        (
            "set_sdr_enabled",
            json!([false]),
            "sdr_enabled",
            json!(false),
        ),
        (
            "set_hdr_enabled",
            json!([true, 1.25]),
            "hdr_saturation",
            json!(1.25),
        ),
        (
            "set_hdr_enabled",
            json!([true, null]),
            "hdr_saturation",
            json!(1.25),
        ),
        (
            "set_sdr_saturation",
            json!([1]),
            "sdr_saturation",
            json!(1.0),
        ),
        (
            "set_hdr_saturation",
            json!([1e308]),
            "hdr_saturation",
            json!(1.5),
        ),
        (
            "set_game",
            json!(["42", " A  game"]),
            "game",
            json!({"appid": "42", "name": "A game"}),
        ),
        (
            "set_own_settings",
            json!([true, "42"]),
            "games",
            json!({"42": "A game"}),
        ),
        ("forget_game", json!(["42"]), "games", json!({})),
        (
            "set_game",
            json!(["7"]),
            "game",
            json!({"appid": "7", "name": "App 7"}),
        ),
        ("set_game", json!([""]), "game", json!(null)),
        ("reset", json!([]), "hdr_enabled", json!(false)),
        ("get_state", json!([]), "scope", json!("")),
    ] {
        let answer = call(name, &args);
        assert_eq!(answer["ok"], true, "{name} {args}: {answer}");
        assert_eq!(answer["state"][key], value, "{name} {args}");
    }
    let refused = call("set_game", &json!(["0123", ""]));
    assert_eq!(refused["error"], "invalid game");
    assert_eq!(refused["state"]["ready"], false, "with the state as it is");
    let late = call("set_sdr_saturation", &json!([2, "42"]));
    assert_eq!(
        late["error"], "the running game changed; check the settings and try again",
        "no game's settings are in use"
    );
    clean();
    let before = st().public.clone();
    for (name, args) in [
        ("set_sdr_enabled", json!([])),
        ("set_sdr_enabled", json!(["yes"])),
        ("set_hdr_enabled", json!([1])),
        ("set_hdr_enabled", json!([true, "x"])),
        ("set_sdr_saturation", json!([true])),
        ("set_hdr_saturation", json!([null])),
        ("set_game", json!([5])),
        ("set_own_settings", json!(["on", "1"])),
        ("forget_game", json!([42])),
        ("set_sdr_saturation", json!([1, 42])),
        ("reset", json!([1])),
    ] {
        let expected = json!({"ok": false, "error": dk::rpc::UNEXPECTED});
        assert_eq!(call(name, &args), expected, "{name} {args}");
    }
    assert_eq!(st().public, before);
    *st() = PluginState::new();
}

/// The update calls answer what the updater answers, for the channel and version the panel sent. An installed version
/// that is no release number ends every check before it would ask GitHub; the updater keeps an answer per channel, so
/// asking it again shows which one the call was for.
#[test]
fn update_calls_answer_for_the_channel_and_version_asked() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (name, args, channel, made) in [
        (
            "check_for_updates",
            json!([]),
            Channel::Stable,
            &["check"][..],
        ),
        (
            "check_for_updates",
            json!(["beta"]),
            Channel::Beta,
            &["check"],
        ),
        (
            "perform_update",
            json!(["1.0.1"]),
            Channel::Stable,
            &["check", "download"],
        ),
        (
            "perform_update",
            json!(["1.0.1-pre.1", "beta"]),
            Channel::Beta,
            &["check", "download"],
        ),
        // refused for the version asked for, before any check
        (
            "perform_update",
            json!(["newest", "beta"]),
            Channel::Beta,
            &["download"],
        ),
    ] {
        let events = Rc::new(RefCell::new(vec![]));
        let heard = events.clone();
        let config = Config::new(REPOSITORY, "D", "D", "unknown", &std::env::temp_dir());
        let about = Rc::new(About {
            updates: Updates::new(config)
                .on_event(move |event, _| heard.borrow_mut().push(event.to_owned())),
            version: "unknown".into(),
            home: "/home/deck".into(),
        });
        let ready = Ready::new();
        ready.set();
        let answer = plugin(about.clone(), ready)
            .call(name, args.as_array().unwrap().clone())
            .unwrap();
        assert_eq!(*events.borrow(), made, "{name} {args}: {answer}");
        let kept = runtime.block_on(about.updates.check_in(channel, false));
        assert_eq!(answer["ok"], false, "{name} {args}: {answer}");
        assert_eq!(answer["error"], kept["error"], "{name} {args}");
        if made.contains(&"check") {
            assert_eq!(*events.borrow(), made, "{name} {args}: another channel");
        }
        if name == "check_for_updates" {
            assert_eq!(answer, kept, "{args}");
        }
    }
}

#[cfg(target_os = "linux")]
const XPROP: &str = include_str!("../../tests/diff/x11/xprop");

/// A computer of its own for a test, so that nothing of the real one is read or changed: the stand-in for xprop (needs
/// python3) with its X servers in x11.json, the folder of their sockets with that of :0, an empty one for the kernel's
/// display connectors, and the plugin's settings folder. The plugin is as new in it, and afterwards.
#[cfg(target_os = "linux")]
pub struct Machine {
    dir: Scratch,
    _alone: std::sync::MutexGuard<'static, ()>,
}

#[cfg(target_os = "linux")]
impl Machine {
    /// `xprop` is what the plugin runs; the stand-in itself is "fake" beside it.
    pub fn new(name: &str, xprop: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let machine = Machine {
            _alone: builds(),
            dir: Scratch::new(name),
        };
        for folder in ["settings", "sockets", "drm"] {
            std::fs::create_dir(machine.path(folder)).unwrap();
        }
        for (file, content) in [("fake", XPROP), ("xprop", xprop)] {
            std::fs::write(machine.path(file), content).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(machine.path(file), mode).unwrap();
        }
        std::fs::write(machine.path("sockets/X0"), "").unwrap();
        let text = |name: &str| machine.path(name).to_string_lossy().into_owned();
        *st() = PluginState::new();
        *x11::PROGRAM.lock().unwrap() = text("xprop");
        *x11::SOCKETS.lock().unwrap() = text("sockets");
        *panel::DRM_SYSFS.lock().unwrap() = text("drm");
        effects::set_settings_dir(machine.path("settings"));
        control::set_settings_path(machine.path("settings/settings.json"));
        machine
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    pub fn json(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.path(name)).unwrap()).unwrap()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Machine {
    fn drop(&mut self) {
        *st() = PluginState::new();
        for stand_in in [&x11::PROGRAM, &x11::SOCKETS, &panel::DRM_SYSFS] {
            stand_in.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        trial::over();
        control::SLEPT.store(0, std::sync::atomic::Ordering::SeqCst);
        x11::TIMEOUT_MS.store(3000, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The plugin's whole life against the stand-in xprop (tests/diff/x11/xprop, needs python3): start, SDR and HDR on,
/// then the unload puts every atom back as it was. Linux only.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_is_given_back_on_unload() {
    use std::time::Duration;

    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        eprintln!("python3 is missing: skipped");
        return;
    }
    let machine = Machine::new("life", XPROP);
    let leftover = ".hdr-look-0.cube.4194305.0123456789ab.tmp"; // a build killed in an earlier run
    let leftover = machine.path("settings").join(leftover);
    std::fs::write(&leftover, "x").unwrap();
    let baseline = (-1.0f64 as f32).to_bits(); // gamescope's own "unset", there before the plugin
    let atoms = json!({
        "GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"],
        "GAMESCOPE_DISPLAY_IS_EXTERNAL": ["CARDINAL", "0"],
        "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS": ["CARDINAL", baseline.to_string()],
        "GAMESCOPE_COLOR_LOOK_PQ": ["UTF8_STRING", "\"/usr/share/gamescope/looks/theirs.cube\""],
    });
    let servers = json!({":0": atoms, ":1": atoms});
    std::fs::write(machine.path("x11.json"), servers.to_string()).unwrap();
    let read = || machine.json("x11.json");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        control::main().await;
        for _ in 0..100 {
            if st().public["ready"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(st().public["reason"], "ready");
        assert!(!leftover.exists());
        let state = control::set_sdr_enabled((true, Some(2.0), None))
            .await
            .unwrap();
        assert_eq!(state["state"]["sdr_applied"], true);
        let display = x11::display();
        let sdr = &read()[&display]["GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS"][1];
        assert_eq!(
            sdr,
            &json!((2.0f32).to_bits().to_string()),
            "wide mapping: 200% is 2.0"
        );
        control::set_hdr_enabled((true, Some(1.3), None))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(st().public["hdr_applied"], true, "{:?}", st().public);
        let look = read()[&display]["GAMESCOPE_COLOR_LOOK_PQ"][1].clone();
        assert!(
            look.as_str().unwrap().contains("/settings/hdr-look-"),
            "{look}"
        );
        let saved = || machine.json("settings/settings.json")["sdr_saturation"].clone();
        for step in [1.5, 1.6, 1.7] {
            control::set_sdr_saturation((step, None)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(saved(), 2.0, "a moving slider is not saved");
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(saved(), 1.7);
        control::unload().await;
        control::uninstall().await;
    });
    let after = read();
    assert_eq!(after[":0"], atoms, "every atom as the plugin found it");
    assert_eq!(after[":1"], atoms);
    let left = names(&machine.path("settings"));
    assert!(!left.iter().any(|n| n.contains(".cube")), "{left:?}");
    assert_eq!(
        machine.json("settings/settings.json"),
        json!({"sdr_enabled": true, "hdr_enabled": true, "sdr_saturation": 1.7, "hdr_saturation": 1.3})
    );
}

/// The plugin started against the stand-in xprop, stopped while one xprop that has already done its work still runs:
/// `before` sets the plugin up, `change` is under way when the stop comes, `slow` is in that xprop's arguments. The
/// X server and settings.json afterwards.
#[cfg(target_os = "linux")]
fn stopped_during<A, B>(
    name: &str,
    slow: &str,
    delay_s: &str,
    sleep_before: bool,
    before: impl FnOnce() -> A,
    change: impl FnOnce() -> B,
) -> Option<(Value, Value)>
where
    A: Future<Output = ()>,
    B: Future<Output = ()> + 'static,
{
    use std::time::Duration;

    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        eprintln!("python3 is missing: skipped");
        return None;
    }
    let wrapper = if sleep_before {
        format!(
            "#!/bin/sh\nhere=$(dirname \"$0\")\nif [ -f \"$here/slow\" ]; then\n    case \"$*\" in *\"$(cat \"$here/slow\")\"*) touch \"$here/hit\"; sleep {delay_s} ;; esac\nfi\n\"$here/fake\" \"$@\"\n"
        )
    } else {
        format!(
            "#!/bin/sh\nhere=$(dirname \"$0\")\n\"$here/fake\" \"$@\" || exit\nif [ -f \"$here/slow\" ]; then\n    case \"$*\" in *\"$(cat \"$here/slow\")\"*) touch \"$here/hit\"; sleep {delay_s} ;; esac\nfi\n"
        )
    };
    let machine = Machine::new(name, &wrapper);
    let servers = json!({":0": theirs()});
    std::fs::write(machine.path("x11.json"), servers.to_string()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let until = async |what: &str, done: &dyn Fn() -> bool| {
            for _ in 0..1000 {
                if done() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("timed out: {what}");
        };
        control::main().await;
        until("ready", &|| st().public["ready"] == true).await;
        before().await;
        std::fs::write(machine.path("slow"), slow).unwrap();
        let change = tokio::task::spawn_local(change());
        until("the slow xprop", &|| machine.path("hit").exists()).await;
        std::fs::remove_file(machine.path("slow")).unwrap();
        control::unload().await;
        if sleep_before {
            let _ = change.await;
        } else {
            change.abort(); // the process ends here
        }
    });
    Some((
        machine.json("x11.json"),
        machine.json("settings/settings.json"),
    ))
}

/// gamescope's atoms before the plugin, with a look of somebody else's.
#[cfg(target_os = "linux")]
fn theirs() -> Value {
    json!({
        "GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"],
        "GAMESCOPE_DISPLAY_IS_EXTERNAL": ["CARDINAL", "0"],
        "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS": ["CARDINAL", (-1.0f32).to_bits().to_string()],
        "GAMESCOPE_COLOR_LOOK_PQ": ["UTF8_STRING", "\"/usr/share/gamescope/looks/theirs.cube\""],
    })
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_during_the_first_look_gives_the_old_look_back() {
    let stopped = stopped_during(
        "stop-look",
        "-set GAMESCOPE_COLOR_LOOK_PQ",
        "2",
        false,
        async || {},
        async || {
            control::set_hdr_enabled((true, Some(1.3), None))
                .await
                .unwrap();
        },
    );
    if let Some((x11, _)) = stopped {
        assert_eq!(x11[":0"], theirs());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_during_a_game_change_keeps_both_sets_of_settings() {
    let stopped = stopped_during(
        "stop-game",
        "-root GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS",
        "2",
        false,
        async || {
            control::set_sdr_enabled((true, Some(2.0), None))
                .await
                .unwrap();
            let game = ("42".to_owned(), "Game".to_owned());
            control::set_game(game).await.unwrap();
            let own = (true, "42".to_owned());
            control::set_own_settings(own).await.unwrap();
            control::set_sdr_enabled((false, None, None)).await.unwrap();
        },
        async || {
            let none = (String::new(), String::new());
            control::set_game(none).await.unwrap();
        },
    );
    if let Some((_, saved)) = stopped {
        assert_eq!(saved["sdr_enabled"], true, "{saved}");
        assert_eq!(saved["sdr_saturation"], 2.0, "{saved}");
        assert_eq!(saved["games"]["42"]["sdr_enabled"], false, "{saved}");
    }
}

/// The mark takes longer than unload waits for the call: the value that would follow it stays off the restored screen.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_while_the_sdr_value_is_being_marked_leaves_the_value_out() {
    let stopped = stopped_during(
        "stop-sdr-mark",
        "-set DECKY_VIBRANCE_HDR_SDR",
        "1",
        true,
        async || {},
        async || {
            control::set_sdr_enabled((true, Some(2.0), None))
                .await
                .unwrap();
        },
    );
    if let Some((x11, _)) = stopped {
        let sdr = "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS";
        assert_eq!(x11[":0"][sdr], theirs()[sdr]);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_during_an_in_flight_sdr_rpc_waits_and_restores_the_atom() {
    // 0.15s delay BEFORE fake xprop writes the atom fits inside UNLOAD_XPROP_TIMEOUT_MS (250ms),
    // so unload() must wait for MUTATION and restore the atom after the in-flight RPC finishes;
    // without waiting, the delayed write would land after restore and leave saturation set.
    let stopped = stopped_during(
        "stop-sdr-rpc",
        "-set GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS",
        "0.15",
        true,
        async || {},
        async || {
            control::set_sdr_enabled((true, Some(2.0), None))
                .await
                .unwrap();
        },
    );
    if let Some((x11, _)) = stopped {
        assert_eq!(x11[":0"], theirs());
    }
}
