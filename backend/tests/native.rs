// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! The program itself, started and stopped as DeckyReloaded does it (over its socket and with SIGTERM), against the
//! stand-in xprop (needs python3).
#![cfg(target_os = "linux")]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);

/// The program and its folder; both gone at the end of the test.
struct Backend {
    child: Child,
    dir: PathBuf,
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_program_starts_and_gives_the_screen_back_when_stopped() {
    if Command::new("python3").arg("-V").output().is_err() {
        eprintln!("python3 is missing: skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("vibrance-native-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    // whatever X servers this computer has, each is the one stand-in
    let xprop = "#!/bin/sh\nDISPLAY=:0 exec python3 -I -S \"$(dirname \"$0\")/fake\" \"$@\"\n";
    let fake = include_str!("../../tests/diff/x11/xprop");
    for (name, text) in [("xprop", xprop), ("fake", fake)] {
        let file = dir.join("bin").join(name);
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let edid = dir.join("edid");
    let panel = include_bytes!("../../tests/diff/drm-oled/card1-eDP-1/edid");
    std::fs::write(&edid, panel).unwrap();
    let servers = json!({":0": {
        "GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"],
        "GAMESCOPE_DISPLAY_IS_EXTERNAL": ["CARDINAL", "0"],
        "GAMESCOPE_DISPLAY_EDID_PATH": ["UTF8_STRING", format!("\"{}\"", edid.display())],
        "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS": ["CARDINAL", 0.4f32.to_bits().to_string()],
        "GAMESCOPE_COLOR_LOOK_PQ": ["UTF8_STRING", "\"/usr/share/gamescope/looks/theirs.cube\""],
    }});
    std::fs::write(dir.join("bin/x11.json"), servers.to_string()).unwrap();
    let atoms = || {
        let out = Command::new(dir.join("bin/xprop")).arg("-root").output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let before = atoms();
    assert!(before.contains("theirs.cube"), "{before}");

    let test = std::env::current_exe().unwrap();
    let program = test.ancestors().nth(2).unwrap().join("backend");
    let socket = dir.join("a.sock");
    let path = std::env::var("PATH").unwrap();
    let child = Command::new(program)
        .env_remove("DRL_PLUGIN_LOG")
        .env("PATH", format!("{}:{path}", dir.join("bin").display()))
        .env("DRL_PLUGIN_SOCKET", &socket)
        .env("DRL_VERSION", "1.0.0")
        .env("HOME", &dir)
        .env("DECKY_USER_HOME", &dir)
        .env("DECKY_PLUGIN_NAME", "DeckyVibranceHDR")
        .env("DECKY_PLUGIN_DIR", dir.join("plugin"))
        .env("DECKY_PLUGIN_SETTINGS_DIR", dir.join("settings"))
        .env("DECKY_PLUGIN_RUNTIME_DIR", dir.join("data"))
        .env("DECKY_PLUGIN_LOG_DIR", dir.join("logs"))
        .spawn()
        .expect("cargo builds the program with this test");
    let mut backend = Backend {
        child,
        dir: dir.clone(),
    };
    let mut write = until("the socket", || UnixStream::connect(&socket).ok());
    write.set_read_timeout(Some(WAIT)).unwrap();
    let mut read = BufReader::new(write.try_clone().unwrap());
    let mut call = |method: &str, args: Value| -> Value {
        writeln!(
            write,
            "{}",
            json!({"id": 1, "method": method, "args": args})
        )
        .unwrap();
        let mut line = String::new();
        read.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        answer["res"]["state"].clone()
    };
    until("ready", || {
        (call("get_state", json!([]))["ready"] == true).then_some(())
    });
    let state = call("set_sdr_enabled", json!([true, 2.0]));
    assert_eq!(state["sdr_applied"], true, "{state}");
    assert!(atoms().contains(&2.0f32.to_bits().to_string()));

    let pid = backend.child.id().to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    assert!(sent.success());
    let ended = until("the end", || backend.child.try_wait().unwrap());
    assert_eq!(ended.code(), Some(0));
    assert_eq!(atoms(), before);
}
