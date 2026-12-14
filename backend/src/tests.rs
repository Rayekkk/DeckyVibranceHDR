// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2026 Rayek

//! What reaches the display or the disk, checked against the Python plugin's own output (golden.rs, written by
//! tests/golden.py from DeckyVibranceHDR 1.4.0), and the plugin's whole life against a stand-in xprop.

use std::path::PathBuf;

use sha2::Digest;

use crate::golden::{EDIDS, LUTS, SDR_SPLIT, SETTINGS_JSON};
use crate::lut::{self, Encoding};
use crate::{edid, effects, lutfile, x11};

fn encoding(name: &str) -> Encoding {
    if name == "pq" {
        Encoding::Pq
    } else {
        Encoding::G22
    }
}

fn sha256(data: &[u8]) -> String {
    dk::fs::hex(&sha2::Sha256::digest(data))
}

/// A folder of its own for each test, removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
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
    let dir = Scratch::new("recover");
    let path = dir.0.join("settings.json");
    assert_eq!(lutfile::load_settings(&path).unwrap(), "");
    std::fs::write(&path, "").unwrap(); // Decky's empty first file
    assert_eq!(lutfile::load_settings(&path).unwrap(), "");
    let mut saved = serde_json::Map::new();
    let values = serde_json::json!({"sdr_enabled": true})
        .as_object()
        .unwrap()
        .clone();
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
    let dir = Scratch::new("lutfile");
    let path = dir.0.join("hdr-look-1.cube");
    let (_, saturation, _, x, y, sha) = LUTS[4];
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

/// The plugin's whole life against the stand-in xprop (tests/diff/x11/xprop, needs python3): start, SDR and HDR on,
/// then the unload puts every atom back as it was. Linux only.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_is_given_back_on_unload() {
    use crate::control;
    use crate::state::st;
    use serde_json::{Value, json};
    use std::time::Duration;

    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        eprintln!("python3 is missing: skipped");
        return;
    }
    let dir = Scratch::new("life");
    let fake = dir.0.join("xprop");
    std::fs::write(&fake, include_str!("../../tests/diff/x11/xprop")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let baseline = (-1.0f64 as f32).to_bits(); // gamescope's own "unset", there before the plugin
    let atoms = json!({
        "GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"],
        "GAMESCOPE_DISPLAY_IS_EXTERNAL": ["CARDINAL", "0"],
        "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS": ["CARDINAL", baseline.to_string()],
        "GAMESCOPE_COLOR_LOOK_PQ": ["UTF8_STRING", "\"/usr/share/gamescope/looks/theirs.cube\""],
    });
    let servers = json!({":0": atoms, ":1": atoms});
    std::fs::write(dir.0.join("x11.json"), servers.to_string()).unwrap();
    *x11::PROGRAM.lock().unwrap() = fake.to_string_lossy().into_owned();
    effects::set_settings_dir(dir.0.join("settings"));
    control::set_settings_path(dir.0.join("settings/settings.json"));
    let read = || -> Value {
        serde_json::from_slice(&std::fs::read(dir.0.join("x11.json")).unwrap()).unwrap()
    };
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
        let state = control::set_sdr_enabled(&json!(true), Some(&json!(2.0)))
            .await
            .unwrap();
        assert_eq!(state["sdr_applied"], true);
        let display = x11::display();
        let sdr = &read()[&display]["GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS"][1];
        assert_eq!(
            sdr,
            &json!((2.0f32).to_bits().to_string()),
            "wide mapping: 200% is 2.0"
        );
        control::set_hdr_enabled(&json!(true), Some(&json!(1.3)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(st().public["hdr_applied"], true, "{:?}", st().public);
        let look = read()[&display]["GAMESCOPE_COLOR_LOOK_PQ"][1].clone();
        assert!(
            look.as_str().unwrap().ends_with("hdr-look-1.cube\""),
            "{look}"
        );
        let refused = control::set_hdr_saturation(&json!("x")).await.unwrap_err();
        assert_eq!(refused.0, "saturation must be a finite number");
        control::unload().await;
        control::uninstall().await;
    });
    let after = read();
    assert_eq!(after[":0"], atoms, "every atom as the plugin found it");
    assert_eq!(after[":1"], atoms);
    assert!(!dir.0.join("settings/hdr-look-1.cube").exists());
    let saved: Value =
        serde_json::from_slice(&std::fs::read(dir.0.join("settings/settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        saved,
        json!({"sdr_enabled": true, "hdr_enabled": true, "sdr_saturation": 2.0, "hdr_saturation": 1.3})
    );
}
