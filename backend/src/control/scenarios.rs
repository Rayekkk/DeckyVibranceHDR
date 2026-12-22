// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! Docking, a gamescope restart, sleep, games, other writers and failing writes, against the stand-in xprop
//! (tests/diff/x11/xprop, needs python3). The plugin starts as it does in Decky; then its monitor is stopped and the
//! tests run the ticks themselves, so nothing depends on how long a tick takes to come.

use std::os::unix::fs::PermissionsExt;

use nix::fcntl::{Flock, FlockArg};
use serde_json::json;

use super::*;
use crate::golden::EDIDS;
use crate::state::PluginState;
use crate::tests::{Scratch, builds};
use crate::x11::{ATOM_EDID_PATH, ATOM_IS_EXTERNAL, ATOM_LOOK_G22, ATOM_LOOK_PQ};

const SDR: &str = ATOM_SDR_WIDENESS;
const THEIRS: &str = "/usr/share/gamescope/looks/theirs.cube";
/// Rows of golden.rs's EDIDS: a wide gamut with PQ, a standard one without, Rec.709 with PQ.
const WIDE: usize = 0;
const STANDARD: usize = 1;
const REC709_PQ: usize = 3;

const FAILING: &str = r#"#!/bin/sh
here=$(dirname "$0")
if [ -f "$here/fail" ]; then
    case "$*" in *"-set $(cat "$here/fail")"*) exit 1 ;; esac
fi
exec python3 -I -S "$here/fake" "$@"
"#;

fn float(value: f64) -> Value {
    json!(["CARDINAL", x11::float_to_cardinal(value).to_string()])
}

fn text(value: &str) -> Value {
    json!(["UTF8_STRING", format!("\"{value}\"")])
}

fn edid_bytes(index: usize) -> Vec<u8> {
    let hex = EDIDS[index].0;
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

/// A machine of its own for each test: gamescope's X server, its panel and the plugin's folders.
struct Life {
    dir: Scratch,
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Life {
    fn drop(&mut self) {
        // the other tests start from a fresh plugin on the machine's own folders
        *st() = PluginState::new();
        *x11::SOCKETS.lock().unwrap() = None;
        panel::DRM_SYSFS.lock().unwrap().clear();
        SLEPT.store(0, Ordering::SeqCst);
        x11::TIMEOUT_MS.store(3000, Ordering::SeqCst);
    }
}

impl Life {
    /// gamescope on :0 with somebody else's SDR value (0.4) and HDR look, on a panel with this EDID.
    fn new(name: &str, edid: usize) -> Self {
        let alone = builds();
        let dir = Scratch::new(name);
        *st() = PluginState::new();
        let life = Life { dir, _alone: alone };
        for folder in ["settings", "sockets", "drm"] {
            std::fs::create_dir_all(life.path(folder)).unwrap();
        }
        for (file, content) in [
            ("fake", include_str!("../../../tests/diff/x11/xprop")),
            ("xprop", FAILING),
        ] {
            std::fs::write(life.path(file), content).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(life.path(file), mode).unwrap();
        }
        for (file, index) in [("wide", WIDE), ("rec709", REC709_PQ), ("edid", edid)] {
            std::fs::write(life.path(file), edid_bytes(index)).unwrap();
        }
        std::fs::write(life.path("sockets/X0"), "").unwrap();
        std::fs::write(life.path("x11.json"), "{}").unwrap();
        life.server(":0", life.gamescope(0.4));
        *x11::PROGRAM.lock().unwrap() = life.text_path("xprop");
        *x11::SOCKETS.lock().unwrap() = Some(life.path("sockets"));
        *panel::DRM_SYSFS.lock().unwrap() = life.text_path("drm");
        effects::set_settings_dir(life.path("settings"));
        set_settings_path(life.path("settings/settings.json"));
        life
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    fn text_path(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }

    fn gamescope(&self, sdr: f64) -> Value {
        json!({
            "GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"],
            ATOM_IS_EXTERNAL: ["CARDINAL", "0"],
            ATOM_EDID_PATH: text(&self.text_path("edid")),
            SDR: float(sdr),
            ATOM_LOOK_PQ: text(THEIRS),
        })
    }

    /// The X servers' file, under the lock the stand-in takes.
    fn x11<T>(&self, change: impl FnOnce(&mut Value) -> T) -> T {
        let file = std::fs::File::open(self.path("x11.json")).unwrap();
        let _lock = Flock::lock(file, FlockArg::LockExclusive).unwrap();
        let data = std::fs::read(self.path("x11.json")).unwrap();
        let mut servers = serde_json::from_slice(&data).unwrap();
        let result = change(&mut servers);
        std::fs::write(self.path("x11.json"), servers.to_string()).unwrap();
        result
    }

    fn server(&self, display: &str, atoms: Value) {
        self.x11(|servers| servers[display] = atoms);
    }

    fn set(&self, atom: &str, value: Value) {
        self.x11(|servers| servers[":0"][atom] = value);
    }

    fn atom(&self, atom: &str) -> Value {
        self.x11(|servers| servers[":0"].get(atom).cloned().unwrap_or(Value::Null))
    }

    /// The file a look atom names, without its folder; "" for none.
    fn look(&self, atom: &str) -> String {
        let value = self.atom(atom);
        let path = value[1].as_str().unwrap_or_default().trim_matches('"');
        path.rsplit('/').next().unwrap_or_default().to_owned()
    }

    /// The HDR table of ours that is not on the screen, as an earlier write left it.
    fn other_table(&self) -> String {
        let other = match self.look(ATOM_LOOK_PQ).as_str() {
            "hdr-look-0.cube" => "settings/hdr-look-1.cube",
            _ => "settings/hdr-look-0.cube",
        };
        std::fs::write(self.path(other), "old").unwrap();
        self.text_path(other)
    }

    /// Writes to the atoms whose names start so fail, as when gamescope does not take them.
    fn fail_writes(&self, atom: Option<&str>) {
        match atom {
            Some(atom) => std::fs::write(self.path("fail"), atom).unwrap(),
            None => drop(std::fs::remove_file(self.path("fail"))),
        }
    }

    fn saved(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path("settings/settings.json")).unwrap())
            .unwrap()
    }

    fn save(&self, values: Value) {
        std::fs::write(self.path("settings/settings.json"), values.to_string()).unwrap();
    }

    /// Everything on the screen as it was before the plugin.
    #[track_caller]
    fn untouched(&self) {
        assert_eq!(self.atom(SDR), float(0.4));
        assert_eq!(self.look(ATOM_LOOK_PQ), "theirs.cube");
        assert_eq!(self.look(ATOM_LOOK_G22), "");
    }

    fn run(&self, test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            test.await;
            unload().await;
        });
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}; {:?}", st().public);
}

/// Wait for the queued writes, builds and saves.
async fn settle() {
    let workers = ["sdr", "sdr_look", "hdr", "settings"];
    until("workers", || !workers.iter().any(|w| worker_alive(w))).await;
}

/// End the repeated writes after a connect or a wake-up, so that a test sees only what it asked for.
fn stop_reassert() {
    let mut sched = sched();
    if let Some((id, handle)) = sched.workers.remove("reassert") {
        handle.abort();
        sched.tasks.retain(|(t, _)| *t != id);
    }
}

/// Start the plugin and wait until it is connected; its monitor keeps running.
async fn start_with_monitor() {
    main().await;
    until("ready", || st().b("ready")).await;
    drop(MUTATION.lock().await); // connect() holds it until everything is applied
    stop_reassert();
    settle().await;
}

async fn start() {
    start_with_monitor().await;
    for (_, task) in std::mem::take(&mut sched().tasks) {
        task.abort();
    }
}

async fn check_panel() {
    panel_tick().await;
    stop_reassert();
    settle().await;
}

/// gamescope gone for a moment, then the same session again, with this HDR look if one is given.
async fn away(life: &Life, look: Option<&str>) {
    let mut held = life.x11(|servers| std::mem::replace(&mut servers[":0"], json!({})));
    if let Some(look) = look {
        held[ATOM_LOOK_PQ] = text(look);
    }
    tokio::join!(check_panel(), async {
        until("disconnected", || !st().b("ready")).await;
        life.server(":0", held);
    });
    assert!(st().b("ready"));
}

async fn dock(life: &Life, docked: bool) {
    let value = if docked { "1" } else { "0" };
    life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", value]));
    check_panel().await;
}

/// Enough watch ticks for the slow checks to run `times` times.
async fn slow_ticks(times: u32) {
    for _ in 0..times * SLOW_CHECK_EVERY {
        watch_tick().await;
    }
    settle().await;
}

async fn sdr_on(value: f64) {
    set_sdr_enabled((true, Some(value))).await.unwrap();
    settle().await;
}

async fn hdr_on(value: f64) {
    set_hdr_enabled((true, Some(value))).await.unwrap();
    settle().await;
}

async fn sdr_to(value: f64) {
    set_sdr_saturation((value,)).await.unwrap();
    settle().await;
}

/// The panel's report of the running game; "" for none.
async fn play(appid: &str) {
    let game = (appid.to_owned(), "Game".to_owned());
    set_game(game).await.unwrap();
}

/// Own settings on or off for this game; the state after.
async fn own(on: bool, appid: &str) -> Result<Value, Error> {
    let answer = set_own_settings((on, appid.to_owned())).await?;
    Ok(answer["state"].clone())
}

async fn forget(appid: &str) -> Result<Value, Error> {
    let answer = forget_game((appid.to_owned(),)).await?;
    Ok(answer["state"].clone())
}

async fn both_off() {
    set_sdr_enabled((false, None)).await.unwrap();
    set_hdr_enabled((false, None)).await.unwrap();
    settle().await;
}

/// A text of the public state.
fn shown(key: &str) -> String {
    st().s(key).to_owned()
}

#[test]
fn docking_gives_the_screen_back_and_undocking_applies_the_settings_again() {
    let life = Life::new("dock", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));

        dock(&life, true).await;
        assert!(st().b("external_display"));
        life.untouched();
        sdr_to(2.5).await;
        set_hdr_saturation((1.4,)).await.unwrap();
        settle().await;
        life.untouched();
        assert_eq!(life.saved()["sdr_saturation"], 2.5, "kept for later");

        dock(&life, false).await;
        assert_eq!(life.atom(SDR), float(2.5));
        assert_eq!(st().f("hdr_applied_saturation"), 1.4);
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        both_off().await;
        life.untouched();
    });
}

#[test]
fn nothing_is_switched_on_or_put_back_on_an_external_display() {
    let life = Life::new("docked", WIDE);
    life.save(json!({"hdr_enabled": true, "hdr_saturation": 1.3}));
    life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", "1"]));
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        assert!(!st().b("sdr_enabled"));
        assert_eq!(life.saved()["sdr_saturation"], 2.0);
        life.untouched();

        dock(&life, false).await;
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        sdr_on(2.0).await;
        // docked while asleep: the values must not go back before the plugin has looked at the display
        life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", "1"]));
        life.set(SDR, float(0.7));
        effects::reassert().await;
        assert_eq!(life.atom(SDR), float(0.7));
    });
}

#[test]
fn a_restarted_gamescope_gets_the_settings_and_later_its_own_values_back() {
    let life = Life::new("restart", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        // the new session has another value of its own, and no look
        let mut fresh = life.gamescope(0.6);
        fresh.as_object_mut().unwrap().shift_remove(ATOM_LOOK_PQ);
        life.server(":0", fresh);
        std::fs::write(life.path("sockets/new"), "").unwrap();
        std::fs::rename(life.path("sockets/new"), life.path("sockets/X0")).unwrap();

        set_sdr_enabled((false, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.6), "no old value in a new session");
        assert!(shown("sdr_error").contains("waiting for gamescope"));
        set_sdr_enabled((true, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.6));

        check_panel().await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        assert_eq!(shown("reason"), "ready");
        both_off().await;
        assert_eq!(life.atom(SDR), float(0.6));
        assert_eq!(life.look(ATOM_LOOK_PQ), "");
    });
}

#[test]
fn gamescope_gone_for_a_moment_keeps_what_was_there_before_the_plugin() {
    let life = Life::new("gone", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        let held = life.x11(|servers| std::mem::replace(&mut servers[":0"], json!({})));
        watch_tick().await;
        assert!(shown("sdr_error").contains("could not reach gamescope"));
        assert_eq!(life.atom(SDR), Value::Null, "nothing to write to");
        life.server(":0", held);
        away(&life, None).await;
        both_off().await;
        life.untouched();
    });
}

#[test]
fn waking_up_puts_the_values_back() {
    let life = Life::new("wake", WIDE);
    life.run(async {
        start_with_monitor().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        stop_reassert();
        let before = st().reassert_generation;
        life.set(ATOM_LOOK_PQ, text(""));
        SLEPT.store(60, Ordering::SeqCst);
        until("the wake-up", || st().reassert_generation > before).await;
        // the first of the repeated writes; the monitor's own check of the look may be 16 s away
        until("the look", || !life.look(ATOM_LOOK_PQ).is_empty()).await;
        assert_eq!(life.atom(SDR), float(2.0));
    });
}

#[test]
fn a_standard_panel_gets_the_atom_first_and_a_look_past_its_end() {
    let life = Life::new("standard", STANDARD);
    life.save(json!({"hdr_enabled": true, "hdr_saturation": 1.3}));
    life.run(async {
        start().await;
        assert!(!st().b("hdr_supported"));
        assert_eq!(life.saved()["hdr_enabled"], false, "no PQ: switched off");
        hdr_on(1.4).await;
        assert!(!st().b("hdr_enabled"));
        assert_eq!(life.look(ATOM_LOOK_PQ), "theirs.cube");

        sdr_on(1.5).await;
        assert_eq!(life.atom(SDR), float(0.5));
        assert_eq!(life.look(ATOM_LOOK_G22), "");
        sdr_to(3.0).await;
        assert_eq!(life.atom(SDR), float(1.0));
        let look = life.look(ATOM_LOOK_G22);
        let table = std::fs::read_to_string(life.path("settings").join(&look)).unwrap();
        let white = crate::edid::white_point(&edid_bytes(STANDARD));
        let expected = crate::lut::generate(1.5, 33, crate::lut::Encoding::G22, white, &|| false);
        assert!(table == expected.unwrap(), "{look}: another table");
        sdr_to(1.0).await;
        assert_eq!(life.atom(SDR), float(-1.0));
        assert_eq!(life.look(ATOM_LOOK_G22), "");
    });
}

#[test]
fn another_panel_behind_the_same_path_is_noticed() {
    let life = Life::new("swap", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        // an empty file where gamescope writes the EDID is one not written yet
        std::fs::write(life.path("edid"), "").unwrap();
        check_panel().await;
        assert_eq!(life.atom(SDR), float(2.0));
        std::fs::write(life.path("edid"), edid_bytes(REC709_PQ)).unwrap();
        check_panel().await;
        assert_eq!(life.atom(SDR), float(1.0));
        assert!(st().b("hdr_supported"));
        // straight from one known panel to another
        std::fs::write(life.path("edid"), edid_bytes(WIDE)).unwrap();
        check_panel().await;
        assert_eq!(life.atom(SDR), float(2.0));
    });
}

#[test]
fn without_gamescopes_path_the_kernels_built_in_panel_counts() {
    let life = Life::new("kernel", WIDE);
    life.x11(|servers| {
        let atoms = servers[":0"].as_object_mut().unwrap();
        atoms.shift_remove(ATOM_EDID_PATH);
    });
    for (name, status, edid) in [
        ("card0-eDP-1", "disconnected\n", edid_bytes(WIDE)),
        ("card1-DP-1", "connected\n", edid_bytes(WIDE)),
        ("card1-DSI-1", "connected\n", vec![]),
    ] {
        let dir = life.path("drm").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("status"), status).unwrap();
        std::fs::write(dir.join("edid"), edid).unwrap();
    }
    life.run(async {
        start().await;
        let path = panel::builtin_panel_edid_path().unwrap();
        assert!(path.ends_with("card1-DSI-1/edid"), "{path}");
        // an empty kernel EDID is Rec.709, as gamescope takes it, and says nothing about HDR
        sdr_on(1.5).await;
        assert_eq!(life.atom(SDR), float(0.5));
        assert!(st().b("hdr_supported"));
        let read = async || panel::probe_panel(None).await.2;
        assert_eq!(read().await, Some(vec![]), "read again until it is there");
        std::fs::write(&path, edid_bytes(STANDARD)).unwrap();
        check_panel().await;
        assert!(st().b("hdr_supported"), "no PQ there does not rule HDR out");
        assert_eq!(read().await, None, "a whole one is read once");
    });
}

#[test]
fn an_edid_path_that_is_a_pipe_does_not_hang() {
    let dir = Scratch::new("pipe");
    let pipe = dir.0.join("edid");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    assert_eq!(panel::read_edid(&pipe.to_string_lossy()), None);
}

#[test]
fn a_value_dropped_once_goes_back_quietly_and_a_fight_is_named() {
    let life = Life::new("fight", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        for strike in 1..=CONFLICT_STRIKES {
            assert_eq!(shown("conflict"), "", "strike {strike}");
            life.set(SDR, float(0.9));
            watch_tick().await;
            assert_eq!(life.atom(SDR), float(2.0), "strike {strike}");
        }
        assert!(shown("conflict").contains("keeps overwriting the same SDR setting"));
        watch_tick().await;
        assert_eq!(shown("conflict"), "", "over once the value stays");
        // switched off after somebody else took over: theirs stays
        life.set(SDR, float(0.9));
        both_off().await;
        assert_eq!(life.atom(SDR), float(0.9));
    });
}

#[test]
fn a_writer_on_another_x_server_is_named_until_it_goes_quiet() {
    let life = Life::new("other-server", WIDE);
    std::fs::write(life.path("sockets/X1"), "").unwrap();
    let other = |value: f64| json!({"GAMESCOPE_FOCUSED_APP": ["CARDINAL", "0"], SDR: float(value)});
    life.server(":1", other(1.1));
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        slow_ticks(2).await;
        assert_eq!(shown("conflict"), "", "a value that only sits there");
        life.server(":1", other(1.2));
        slow_ticks(1).await;
        assert!(shown("conflict").contains("from a different X server"));
        slow_ticks(CONFLICT_STRIKES).await;
        assert_eq!(shown("conflict"), "");
    });
}

#[test]
fn a_replaced_look_goes_back_and_the_newer_foreign_one_is_restored() {
    let life = Life::new("look", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        life.set(ATOM_LOOK_PQ, text("/newer.cube"));
        slow_ticks(1).await;
        assert_eq!(life.look(ATOM_LOOK_PQ), ours);
        // its file is gone: a new table, never a path to nothing
        std::fs::remove_file(life.path("settings").join(&ours)).unwrap();
        slow_ticks(1).await;
        let rebuilt = life.look(ATOM_LOOK_PQ);
        assert!(life.path("settings").join(&rebuilt).is_file(), "{rebuilt}");
        set_hdr_saturation((1.0,)).await.unwrap();
        settle().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "newer.cube", "100% is no look");
    });
}

#[test]
fn a_failed_write_or_build_is_shown_and_made_up_for() {
    let life = Life::new("failures", WIDE);
    // a folder where the first table goes
    std::fs::create_dir_all(life.path("settings/hdr-look-1.cube/full")).unwrap();
    life.run(async {
        start().await;
        life.fail_writes(Some(SDR));
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        assert!(!st().b("sdr_applied") && !st().b("generating"));
        assert_eq!(shown("sdr_error"), "could not write SDR to gamescope");
        assert_eq!(shown("hdr_error"), "could not build the HDR LUT");
        let reason = shown("reason");
        assert!(reason.contains("SDR") && reason.contains("HDR"), "{reason}");
        life.untouched();

        life.fail_writes(None);
        std::fs::remove_dir_all(life.path("settings/hdr-look-1.cube")).unwrap();
        slow_ticks(1).await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert_eq!(life.look(ATOM_LOOK_PQ), "hdr-look-1.cube");
        assert_eq!(shown("reason"), "ready");

        // a restore that failed is tried again while the effect is off
        life.fail_writes(Some("GAMESCOPE"));
        both_off().await;
        assert_eq!(life.atom(SDR), float(2.0));
        life.fail_writes(None);
        slow_ticks(1).await;
        life.untouched();
        assert_eq!(shown("reason"), "ready");
    });
}

#[test]
fn a_game_gets_its_own_values_and_leaving_it_brings_the_everyday_ones_back() {
    let life = Life::new("game", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        play("42").await;
        assert_eq!(shown("scope"), "", "no settings of its own yet");
        let state = own(true, "42").await.unwrap();
        assert_eq!(state["scope"], "42");
        assert_eq!(state["games"], json!({"42": "Game"}));
        assert_eq!(state["sdr_saturation"], 2.0, "starts from what is on");
        let hdr = life.look(ATOM_LOOK_PQ);
        sdr_to(2.5).await;

        play("").await;
        settle().await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert_eq!(life.look(ATOM_LOOK_PQ), hdr, "HDR is the same in both");
        let saved = life.saved();
        assert_eq!(saved["sdr_saturation"], 2.0);
        assert_eq!(saved["games"]["42"]["sdr_saturation"], 2.5);

        play("42").await;
        assert_eq!(life.atom(SDR), float(2.5));
        // the reset is the game's only
        reset(()).await.unwrap();
        settle().await;
        life.untouched();
        assert_eq!(life.saved()["games"]["42"]["sdr_enabled"], false);
        assert_eq!(life.saved()["sdr_enabled"], true);

        let state = own(false, "42").await.unwrap();
        settle().await;
        assert_eq!(state["scope"], "");
        assert_eq!(life.atom(SDR), float(2.0));
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        assert_eq!(life.saved()["games"], json!({}));

        own(true, "42").await.unwrap();
        set_sdr_enabled((false, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.4));
        let state = forget("42").await.unwrap();
        assert_eq!(state["games"], json!({}));
        assert_eq!(life.atom(SDR), float(2.0), "forgotten while it runs");
    });
}

#[test]
fn game_changes_that_make_no_sense_are_refused() {
    let life = Life::new("refusals", WIDE);
    life.run(async {
        start().await;
        for no_id in ["../x", "042"] {
            let refused = set_game((no_id.into(), String::new())).await.unwrap_err();
            assert!(refused.is_refusal(), "{refused}");
        }
        play("42").await;
        // the panel still showed the game before this one
        assert!(own(true, "41").await.is_err());
        assert!(forget("41").await.is_err());
        for id in 100..100 + MAX_GAMES {
            st().games.insert(id.to_string(), json!({"name": "x"}));
        }
        let full = own(true, "42").await.unwrap_err();
        assert!(full.message().contains("at most 200 games"), "{full}");
        assert_eq!(st().games.len(), MAX_GAMES);
    });
}

#[test]
fn reset_gives_the_screen_back_and_is_saved() {
    let life = Life::new("reset", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        reset(()).await.unwrap();
        settle().await;
        life.untouched();
        let defaults = json!({"sdr_enabled": false, "hdr_enabled": false, "sdr_saturation": 1.0, "hdr_saturation": 1.0});
        assert_eq!(life.saved(), defaults);
    });
}

#[test]
fn values_left_by_a_killed_plugin_are_not_taken_for_gamescopes() {
    let life = Life::new("leftover", WIDE);
    life.save(json!({"sdr_enabled": true, "sdr_saturation": 2.0}));
    life.set(SDR, float(2.0));
    let old = life.text_path("settings/hdr-look-0.cube");
    std::fs::write(&old, "old").unwrap();
    life.set(ATOM_LOOK_PQ, text(&old));
    life.run(async {
        start().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "", "HDR is off: our old look goes");
        both_off().await;
        assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
    });
}

#[test]
fn settings_that_cannot_be_read_are_never_overwritten() {
    let life = Life::new("unread", WIDE);
    // a folder in its place: an error for root too
    let path = life.path("settings/settings.json");
    std::fs::create_dir(&path).unwrap();
    life.run(async {
        tokio::join!(main(), async {
            until("the error", || !shown("settings_error").is_empty()).await;
            assert!(shown("reason").starts_with("could not load settings: "));
            assert!(set_sdr_saturation((2.0,)).await.is_err());
            assert!(reset(()).await.is_err());
            persist();
            assert!(path.is_dir());
            std::fs::remove_dir(&path).unwrap();
            life.save(json!({"sdr_enabled": true, "sdr_saturation": 2.5, "unknown": 7}));
        });
        until("applied", || life.atom(SDR) == float(2.5)).await;
        settle().await;
        assert_eq!(shown("settings_error"), "");
        assert_eq!(life.saved()["unknown"], 7, "a newer version's key");
    });
}

#[test]
fn a_failed_save_is_shown_and_tried_again() {
    let life = Life::new("save", WIDE);
    let path = life.path("settings/settings.json");
    life.run(async {
        start().await;
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        sdr_on(2.0).await;
        let error = shown("settings_error");
        assert!(error.starts_with("could not save settings: "), "{error}");
        assert!(!error.contains(&life.text_path("")), "{error}");
        assert_eq!(life.atom(SDR), float(2.0), "the colors do not wait for it");
        std::fs::remove_dir(&path).unwrap();
        check_panel().await;
        assert_eq!(shown("settings_error"), "");
        assert_eq!(life.saved()["sdr_saturation"], 2.0);
    });
}

#[test]
fn the_right_x_server_is_found() {
    let life = Life::new("servers", WIDE);
    // three servers, and names that are not a server's
    for name in ["X1", "X12", "X", "Y1", "X1.lock"] {
        std::fs::write(life.path("sockets").join(name), "").unwrap();
    }
    life.run(async {
        life.server(":0", json!({}));
        life.server(":12", life.gamescope(0.4));
        let (found, scan) = x11::pick_display().await;
        assert_eq!(found.as_deref(), Some(":12"));
        assert_eq!(
            scan,
            ":0: 0 gamescope atoms; :1: 0 gamescope atoms; :12: 5 gamescope atoms, docking state"
        );
        life.server(":12", json!({}));

        let pick = async || x11::pick_display().await.0;
        for display in [":0", ":1"] {
            life.server(display, life.gamescope(0.4));
        }
        assert_eq!(pick().await.as_deref(), Some(":0"), "the first of equals");
        let mut fuller = json!({});
        for n in 0..9 {
            fuller[format!("GAMESCOPE_{n}")] = json!(["CARDINAL", "0"]);
        }
        life.server(":0", fuller);
        life.server(":1", life.gamescope(0.4));
        assert_eq!(
            pick().await.as_deref(),
            Some(":1"),
            "the docking state wins"
        );
        life.server(":0", json!({"_NET_WM_NAME": text("desktop")}));
        life.server(":1", json!({"GAMESCOPE_A": ["CARDINAL", "0"]}));
        assert_eq!(pick().await.as_deref(), Some(":1"), "not the desktop");
        // a server that does not answer may be the one with the docking state, but not for ever
        x11::TIMEOUT_MS.store(400, Ordering::SeqCst);
        life.server(":0", json!("hang"));
        for _ in 0..3 {
            assert_eq!(pick().await, None);
        }
        assert_eq!(pick().await.as_deref(), Some(":1"));
        x11::TIMEOUT_MS.store(3000, Ordering::SeqCst);
        life.server(":0", json!({}));
        life.server(":1", json!({}));
        assert_eq!(pick().await, None);
    });
}

#[test]
fn an_x_server_without_a_socket_file_is_driven_too() {
    let life = Life::new("no-socket", WIDE);
    std::fs::remove_file(life.path("sockets/X0")).unwrap();
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        both_off().await;
        life.untouched();
    });
}

#[test]
fn what_the_plugin_waits_for_is_named() {
    let life = Life::new("waiting", WIDE);
    life.server(":0", json!({}));
    for (program, reason) in [
        ("missing", "xprop is missing; install xorg-xprop"),
        ("xprop", "waiting for gamescope to come up"),
    ] {
        *x11::PROGRAM.lock().unwrap() = life.text_path(program);
        life.run(async {
            main().await;
            until("the reason", || shown("reason") != "starting up").await;
            assert_eq!(shown("reason"), reason);
        });
    }
}

#[test]
fn nothing_is_put_back_while_unloading_disconnected_docked_or_off() {
    let life = Life::new("not-now", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        life.set(SDR, float(0.7));
        life.set(ATOM_LOOK_PQ, text(""));
        let switch = |why: &str, on: bool| {
            let mut s = st();
            match why {
                "unloading" => s.unloading = on,
                "disconnected" => s.disconnected = on,
                _ => s.set("external_display", on),
            }
        };
        for why in ["unloading", "disconnected", "docked"] {
            switch(why, true);
            effects::apply_sdr().await;
            effects::reassert().await;
            assert_eq!(life.atom(SDR), float(0.7), "{why}");
            assert_eq!(life.look(ATOM_LOOK_PQ), "", "{why}");
            switch(why, false);
        }
        st().set("sdr_enabled", false);
        effects::apply_sdr().await;
        assert_eq!(life.atom(SDR), float(0.7), "off");
        st().set("sdr_enabled", true);
        effects::reassert().await;
        assert_eq!(life.atom(SDR), float(2.0));
        assert_eq!(life.look(ATOM_LOOK_PQ), ours);
    });
}

#[test]
fn a_write_that_arrived_though_it_failed_is_taken_back() {
    let life = Life::new("arrived", WIDE);
    life.run(async {
        start().await;
        // as when xprop is stopped for taking too long just after its write
        life.fail_writes(Some(SDR));
        sdr_on(2.0).await;
        assert!(!st().b("sdr_applied"));
        life.set(SDR, float(2.0));
        life.fail_writes(None);
        hdr_on(1.3).await;
        life.set(ATOM_LOOK_PQ, text(&life.other_table()));
        both_off().await;
        life.untouched();
    });
}

#[test]
fn a_look_somebody_else_put_up_stays_when_hdr_goes_off() {
    let life = Life::new("newer", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        life.set(ATOM_LOOK_PQ, text("/newer.cube"));
        both_off().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "newer.cube");
    });
}

#[test]
fn the_look_to_restore_is_remembered_when_the_atom_cannot_be_read() {
    let life = Life::new("remembered", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        both_off().await;
        life.untouched();
        life.set(ATOM_LOOK_PQ, text("")); // reads as a failed read does
        hdr_on(1.3).await;
        both_off().await;
        life.untouched();
    });
}

#[test]
fn a_table_of_ours_on_screen_is_not_written_over() {
    let life = Life::new("late", WIDE);
    life.run(async {
        start().await;
        // an older instance of the plugin, still stopping, wrote it after this one had looked
        let late = life.text_path("settings/hdr-look-1.cube");
        std::fs::write(&late, "late").unwrap();
        life.set(ATOM_LOOK_PQ, text(&late));
        hdr_on(1.3).await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "hdr-look-0.cube");
        assert_eq!(std::fs::read_to_string(&late).unwrap(), "late");
        both_off().await;
        life.untouched();
    });
}

#[test]
fn a_look_switched_off_or_without_its_file_is_not_put_back() {
    let life = Life::new("not-back", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        life.fail_writes(Some(ATOM_LOOK_PQ));
        both_off().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), ours);
        let error = "could not restore the previous HDR look";
        assert_eq!(shown("hdr_error"), error);
        life.set(ATOM_LOOK_PQ, text(""));
        life.fail_writes(None);
        effects::reassert_looks_if_dropped().await;
        effects::reassert().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "", "off");

        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        std::fs::remove_file(life.path("settings").join(ours)).unwrap();
        life.set(ATOM_LOOK_PQ, text("/newer.cube"));
        effects::reassert_looks_if_dropped().await;
        effects::reassert().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "newer.cube", "no file");
    });
}

#[test]
fn a_look_that_could_not_go_at_100_percent_goes_at_the_next_check() {
    let life = Life::new("neutral", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        life.fail_writes(Some(ATOM_LOOK_PQ));
        set_hdr_saturation((1.0,)).await.unwrap();
        settle().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), ours);
        life.fail_writes(None);
        effects::reassert_looks_if_dropped().await;
        life.untouched();
        assert_eq!(shown("hdr_error"), "");
    });
}

#[test]
fn a_look_error_stays_until_the_look_asked_for_is_up() {
    let life = Life::new("look-error", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        let old = life.look(ATOM_LOOK_PQ);
        life.fail_writes(Some(ATOM_LOOK_PQ));
        set_hdr_saturation((1.4,)).await.unwrap();
        settle().await;
        let error = "could not write the HDR LUT to gamescope";
        assert_eq!(shown("hdr_error"), error);
        life.set(ATOM_LOOK_PQ, text(""));
        life.fail_writes(None);
        effects::reassert().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), old);
        assert_eq!(shown("hdr_error"), error, "130% is up, not 140%");
        slow_ticks(1).await;
        assert_eq!(st().f("hdr_applied_saturation"), 1.4);
        assert_eq!(shown("hdr_error"), "");

        life.fail_writes(Some(ATOM_LOOK_PQ));
        effects::reassert().await;
        let error = "could not reapply the HDR LUT to gamescope";
        assert_eq!(shown("hdr_error"), error);
        life.fail_writes(None);
        effects::reassert().await;
        assert_eq!(shown("hdr_error"), "", "140% is up");
    });
}

#[test]
fn a_look_refused_twice_waits_for_the_slow_check() {
    let life = Life::new("refused-look", WIDE);
    life.run(async {
        start().await;
        st().slow_checks = 0;
        life.fail_writes(Some(ATOM_LOOK_PQ));
        hdr_on(1.3).await;
        let error = "could not write the HDR LUT to gamescope";
        assert_eq!(shown("hdr_error"), error);
        watch_tick().await; // the one quick retry
        settle().await;
        life.fail_writes(None);
        watch_tick().await;
        settle().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "theirs.cube");
        slow_ticks(1).await;
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        assert_eq!(shown("hdr_error"), "");
    });
}

#[test]
fn a_reconnect_keeps_our_look_and_learns_a_newer_foreign_one() {
    let life = Life::new("reconnect", WIDE);
    life.run(async {
        start().await;
        hdr_on(1.3).await;
        let ours = life.look(ATOM_LOOK_PQ);
        away(&life, None).await;
        assert_eq!(life.look(ATOM_LOOK_PQ), ours, "not built again");
        // our other file, of unknown content: the right table goes to the file not on screen
        away(&life, Some(&life.other_table())).await;
        assert_eq!(life.look(ATOM_LOOK_PQ), ours);
        assert_eq!(st().f("hdr_applied_saturation"), 1.3);

        away(&life, Some("/newer.cube")).await;
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        both_off().await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "newer.cube");
        away(&life, Some("/newest.cube")).await;
        assert_eq!(life.look(ATOM_LOOK_PQ), "newest.cube", "HDR is off");
    });
}

#[test]
fn the_log_keeps_each_looks_build_error_apart_until_it_ends() {
    let life = Life::new("build-log", WIDE);
    let build = async |look: Look| {
        let spec = look.spec();
        effects::write_look(1.3, 0, spec.encoding, spec.prefix, D65, || false).await
    };
    // the errors already in the log, which are not logged again
    let logged = |look: Look| -> Vec<String> {
        let logged = st().look_errors_logged.clone();
        let of_look = logged.into_iter().filter(|(p, _)| *p == look.spec().prefix);
        of_look.map(|(_, error)| error).collect()
    };
    life.run(async {
        effects::set_settings_dir(life.path("edid/not-a-folder"));
        for look in Look::ALL {
            assert_eq!(build(look).await, None);
        }
        let first = logged(Look::Sdr);
        assert_eq!(first.len(), 1);
        assert_eq!(logged(Look::Hdr), first, "the same error of the other look");

        effects::set_settings_dir(life.path("settings"));
        let table = life.path("settings/sdr-look-0.cube");
        std::fs::create_dir(&table).unwrap();
        assert_eq!(build(Look::Sdr).await, None);
        let second = logged(Look::Sdr);
        assert_eq!(second.len(), 1);
        assert_ne!(second, first, "another error is logged too");
        std::fs::remove_dir(&table).unwrap();
        assert!(build(Look::Sdr).await.is_some());
        assert!(logged(Look::Sdr).is_empty(), "over: the next one is new");
        assert_eq!(logged(Look::Hdr), first);
    });
}

/// Random switches, sliders, docking and panel changes, with some of the writes failing, must end - once the monitor
/// has had its ticks - with gamescope holding what the settings say and nothing in error.
#[test]
fn random_use_always_heals_to_the_settings() {
    for seed in 1..=4u64 {
        let life = Life::new(&format!("random-{seed}"), WIDE);
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut pick = |n: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % n as u64) as usize
        };
        life.run(async {
            let mut log = vec![];
            start().await;
            for _ in 0..14 {
                let broken = [None, None, None, Some(SDR), Some("GAMESCOPE_COLOR_LOOK")];
                life.fail_writes(broken[pick(5)]);
                let sdr = [1.0, 1.4, 2.0, 2.6, 3.0][pick(5)];
                let hdr = [1.0, 1.1, 1.3, 1.5][pick(4)];
                let step = pick(12);
                log.push((step, sdr, hdr));
                match step {
                    0 | 1 => drop(set_sdr_enabled((true, Some(sdr))).await.unwrap()),
                    2 | 3 => drop(set_hdr_enabled((true, Some(hdr))).await.unwrap()),
                    4 => drop(set_sdr_enabled((false, None)).await.unwrap()),
                    5 => drop(set_hdr_enabled((false, None)).await.unwrap()),
                    6 => drop(set_sdr_saturation((sdr,)).await.unwrap()),
                    7 => drop(set_hdr_saturation((hdr,)).await.unwrap()),
                    8 => drop(reset(()).await.unwrap()),
                    9 => {
                        let docked = pick(2).to_string();
                        life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", docked]));
                        panel_tick().await;
                    }
                    10 => {
                        let panel = life.text_path(["wide", "rec709"][pick(2)]);
                        life.set(ATOM_EDID_PATH, text(&panel));
                        panel_tick().await;
                    }
                    _ => watch_tick().await,
                }
                if pick(3) == 0 {
                    settle().await;
                }
            }
            life.fail_writes(None);
            settle().await;
            check_panel().await;
            let built_in = !st().b("external_display");
            if built_in {
                slow_ticks(2).await;
            }

            let state = format!("seed {seed}: {log:?}\n{:?}", st().public);
            let slider = st().f("sdr_saturation");
            let (value, look) = sdr_split(slider);
            let sdr = built_in && st().b("sdr_enabled");
            let expected = if sdr { value } else { 0.4 };
            assert_eq!(life.atom(SDR), float(expected), "{state}");
            let g22 = life.look(ATOM_LOOK_G22);
            if sdr && look != 1.0 {
                assert!(g22.starts_with("sdr-look-"), "{g22}; {state}");
                assert_eq!(st().f("sdr_look_saturation"), look, "{state}");
            } else {
                assert_eq!(g22, "", "{state}");
            }
            let pq = life.look(ATOM_LOOK_PQ);
            let hdr = st().f("hdr_saturation");
            if built_in && st().b("hdr_enabled") && hdr != 1.0 {
                assert!(pq.starts_with("hdr-look-"), "{pq}; {state}");
                assert_eq!(st().f("hdr_applied_saturation"), hdr, "{state}");
            } else {
                assert_eq!(pq, "theirs.cube", "{state}");
            }
            assert_eq!(shown("reason"), "ready", "{state}");
            assert!(
                !st().b("generating") && !st().b("sdr_generating"),
                "{state}"
            );
        });
        life.untouched();
    }
}
