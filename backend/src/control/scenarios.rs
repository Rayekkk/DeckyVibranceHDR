// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! Docking, a gamescope restart, sleep, games, other writers and failing writes, against the stand-in xprop
//! (tests/diff/x11/xprop, needs python3). The plugin starts as it does in Decky; then its monitor is stopped and the
//! tests run the ticks themselves, so nothing depends on how long a tick takes to come.

use nix::fcntl::{Flock, FlockArg};
use serde_json::json;

use super::*;
use crate::golden::EDIDS;
use crate::state::PluginState;
use crate::tests::{Machine, Scratch, trial};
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
if [ -f "$here/stall" ] && [ "$*" = "$(cat "$here/stall")" ]; then
    rm "$here/stall"
    exec sleep 60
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

/// The machine of one test, with gamescope's X server and its panel.
struct Life(Machine);

impl Life {
    /// gamescope on :0 with somebody else's SDR value (0.4) and HDR look, on a panel with this EDID.
    fn new(name: &str, edid: usize) -> Self {
        let life = Life(Machine::new(name, FAILING));
        for (file, index) in [("wide", WIDE), ("rec709", REC709_PQ), ("edid", edid)] {
            std::fs::write(life.path(file), edid_bytes(index)).unwrap();
        }
        std::fs::write(life.path("x11.json"), "{}").unwrap();
        life.server(":0", life.gamescope(0.4));
        life
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path(name)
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
        self.0.json("settings/settings.json")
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

    /// gamescope holds what the settings say, and nothing is under way or in error.
    fn as_the_settings_say(&self, what: &str) {
        let state = format!("{what}\n{:?}", st().public);
        let built_in = !st().b("external_display");
        let slider = st().f("sdr_saturation");
        let (value, look) = sdr_split(slider);
        let sdr = built_in && st().b("sdr_enabled");
        let expected = if sdr { value } else { 0.4 };
        assert_eq!(self.atom(SDR), float(expected), "{state}");
        let g22 = self.look(ATOM_LOOK_G22);
        if sdr && look != 1.0 {
            assert!(g22.starts_with("sdr-look-"), "{g22}; {state}");
            assert_eq!(st().f("sdr_look_saturation"), look, "{state}");
        } else {
            assert_eq!(g22, "", "{state}");
        }
        let pq = self.look(ATOM_LOOK_PQ);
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

/// Wait for the queued writes, builds and saves, which start at once: these tests are not about how long a slider rests.
async fn settle() {
    let now = Instant::now();
    sched().due.values_mut().for_each(|due| *due = now);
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

/// The plugin killed outright: nothing is given back or saved, and the next start knows nothing of this one.
async fn killed() {
    for (_, task) in std::mem::take(&mut sched().tasks) {
        task.abort();
    }
    tokio::task::yield_now().await;
    *st() = PluginState::new();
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
    set_sdr_enabled((true, Some(value), None)).await.unwrap();
    settle().await;
}

async fn hdr_on(value: f64) {
    set_hdr_enabled((true, Some(value), None)).await.unwrap();
    settle().await;
}

async fn sdr_to(value: f64) {
    set_sdr_saturation((value, None)).await.unwrap();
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
    set_sdr_enabled((false, None, None)).await.unwrap();
    set_hdr_enabled((false, None, None)).await.unwrap();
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
        set_hdr_saturation((1.4, None)).await.unwrap();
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

        set_sdr_enabled((false, None, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.6), "no old value in a new session");
        assert!(shown("sdr_error").contains("waiting for gamescope"));
        set_sdr_enabled((true, None, None)).await.unwrap();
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
        assert_eq!(shown("conflict"), CONFLICT);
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
        assert_eq!(shown("conflict"), CONFLICT);
        slow_ticks(CONFLICT_STRIKES).await;
        assert_eq!(shown("conflict"), "");
        // on an external display the plugin changes nothing, so there is nothing to fight over
        life.server(":1", other(1.3));
        slow_ticks(1).await;
        assert_eq!(shown("conflict"), CONFLICT);
        dock(&life, true).await;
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
        set_hdr_saturation((1.0, None)).await.unwrap();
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
        assert_eq!(shown("sdr_error"), "The SDR colors could not be changed.");
        assert_eq!(
            shown("hdr_error"),
            "could not prepare the HDR colors: hdr-look-1.cube is not a regular file"
        );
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
fn a_color_table_that_does_not_fit_on_the_disk_says_so() {
    let life = Life::new("table-disk", WIDE);
    life.run(async {
        start().await;
        trial::disk_full(true);
        hdr_on(1.3).await;
        assert_eq!(
            shown("hdr_error"),
            "could not prepare the HDR colors: No space left on device"
        );
        trial::disk_full(false);
        slow_ticks(1).await;
        assert!(life.look(ATOM_LOOK_PQ).starts_with("hdr-look-"));
        assert_eq!(shown("hdr_error"), "");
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
        reset((None,)).await.unwrap();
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
        set_sdr_enabled((false, None, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.4));
        let state = forget("42").await.unwrap();
        assert_eq!(state["games"], json!({}));
        assert_eq!(life.atom(SDR), float(2.0), "forgotten while it runs");
    });
}

/// A reloaded panel reports the running game anew, and own settings can be asked for twice.
#[test]
fn a_game_reported_again_keeps_the_values_set_since_it_started() {
    let life = Life::new("game-again", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        play("42").await;
        own(true, "42").await.unwrap();
        sdr_to(2.5).await;
        let kept = |after: &str| {
            assert_eq!(st().f("sdr_saturation"), 2.5, "{after}");
            assert_eq!(life.atom(SDR), float(2.5), "{after}");
            let saved = life.saved();
            assert_eq!(saved["games"]["42"]["sdr_saturation"], 2.5, "{after}");
            assert_eq!(saved["sdr_saturation"], 2.0, "{after}");
        };
        play("42").await;
        settle().await;
        kept("reported again");
        own(true, "42").await.unwrap();
        settle().await;
        kept("switched on again");
    });
}

/// Another program's value, set while SDR is off, is what comes back after a game or a forgotten game switched SDR on.
#[test]
fn a_value_set_while_sdr_is_off_comes_back_after_a_game() {
    let life = Life::new("game-foreign", WIDE);
    life.run(async {
        start().await;
        play("42").await;
        own(true, "42").await.unwrap();
        sdr_on(2.0).await;
        play("").await;
        assert_eq!(life.atom(SDR), float(0.4));
        life.set(SDR, float(0.7));
        play("42").await;
        assert_eq!(life.atom(SDR), float(2.0));
        play("").await;
        assert_eq!(life.atom(SDR), float(0.7));

        // now the everyday settings have SDR on, and the game's have it off
        sdr_on(2.0).await;
        play("42").await;
        set_sdr_enabled((false, None, None)).await.unwrap();
        life.set(SDR, float(0.6));
        forget("42").await.unwrap();
        assert_eq!(life.atom(SDR), float(2.0));
        set_sdr_enabled((false, None, None)).await.unwrap();
        assert_eq!(life.atom(SDR), float(0.6));
    });
}

/// What the plugin does not know in a game's own settings outlives every save, and goes only with the game.
#[test]
fn unknown_keys_of_a_game_stay_until_it_is_forgotten() {
    let life = Life::new("game-unknown", WIDE);
    let (first, second) = (json!({"a": [1, 1.0, null]}), json!("x"));
    life.save(json!({"games": {
        "42": {"name": "Game", "sdr_saturation": 1.5, "later": first},
        "43": {"name": "Other", "later": second},
    }}));
    let kept = |after: &str| {
        let games = &life.saved()["games"];
        assert_eq!(games["42"]["later"], first, "{after}: {games}");
        assert_eq!(games["43"]["later"], second, "{after}: {games}");
    };
    life.run(async {
        start().await;
        kept("the start");
        play("42").await;
        settle().await;
        kept("the game's start");
        sdr_to(2.2).await;
        assert_eq!(life.saved()["games"]["42"]["sdr_saturation"], 2.2);
        kept("a slider");
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        assert_eq!(life.saved()["games"]["42"]["hdr_enabled"], true);
        kept("the switches");
        both_off().await;
        kept("the switches off");
        own(true, "42").await.unwrap(); // on already
        settle().await;
        kept("own settings again");
        reset((None,)).await.unwrap();
        settle().await;
        kept("reset");

        play("44").await;
        own(true, "44").await.unwrap();
        settle().await;
        assert!(life.saved()["games"]["44"].is_object());
        kept("another game's own settings");
        own(false, "44").await.unwrap();
        settle().await;
        assert!(life.saved()["games"].get("44").is_none());
        kept("another game's own settings off");
        play("").await;
        sdr_to(1.8).await;
        kept("an everyday slider");

        unload().await;
        *st() = PluginState::new();
        start().await;
        play("42").await;
        sdr_to(2.4).await;
        assert_eq!(life.saved()["games"]["42"]["sdr_saturation"], 2.4);
        kept("a restart");

        forget("43").await.unwrap();
        own(false, "42").await.unwrap();
        settle().await;
        assert_eq!(life.saved()["games"], json!({}));
        own(true, "42").await.unwrap();
        settle().await;
        assert!(life.saved()["games"]["42"].get("later").is_none());
    });
}

#[test]
fn game_changes_that_make_no_sense_are_refused() {
    let life = Life::new("refusals", WIDE);
    life.run(async {
        start().await;
        let all = || {
            let s = st();
            (s.public.clone(), s.games.clone(), s.save_generation)
        };
        let before = all();
        for no_id in ["../x", "042"] {
            let refused = set_game((no_id.into(), String::new())).await.unwrap_err();
            assert!(refused.is_refusal(), "{refused}");
        }
        assert_eq!(all(), before);
        play("42").await;
        let before = all();
        // the panel still showed the game before this one
        assert!(own(true, "41").await.unwrap_err().is_refusal());
        assert!(forget("41").await.unwrap_err().is_refusal());
        assert_eq!(all(), before);
        for id in 100..100 + MAX_GAMES {
            st().games.insert(id.to_string(), json!({"name": "x"}));
        }
        let before = all();
        let full = own(true, "42").await.unwrap_err();
        assert!(full.message().contains("at most 200 games"), "{full}");
        assert_eq!(all(), before);
    });
}

/// The panel still showed the settings of before the game started or ended.
#[test]
fn a_change_made_for_settings_no_longer_in_use_is_refused() {
    let life = Life::new("late-change", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        play("42").await;
        own(true, "42").await.unwrap();
        sdr_to(2.5).await;
        for (game, before, sdr) in [("", "42", 2.0), ("42", "", 2.5)] {
            play(game).await;
            settle().await;
            let all = || {
                let s = st();
                (s.public.clone(), s.games.clone(), s.save_generation)
            };
            let kept = all();
            let scope = || Some(before.to_owned());
            for answer in [
                set_sdr_enabled((false, Some(1.7), scope())).await,
                set_hdr_enabled((false, Some(1.2), scope())).await,
                set_sdr_saturation((1.7, scope())).await,
                set_hdr_saturation((1.2, scope())).await,
                reset((scope(),)).await,
            ] {
                assert_eq!(answer.unwrap_err().message(), GAME_CHANGED);
            }
            assert_eq!(all(), kept);
            assert_eq!(life.atom(SDR), float(sdr));
            // the settings in use can be changed
            let now = Some(game.to_owned());
            set_sdr_saturation((sdr + 0.1, now)).await.unwrap();
            settle().await;
            assert_eq!(life.atom(SDR), float(sdr + 0.1));
        }
    });
}

#[test]
fn reset_gives_the_screen_back_and_is_saved() {
    let life = Life::new("reset", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        hdr_on(1.3).await;
        reset((None,)).await.unwrap();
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

/// gamescope's socket is out of reach while the plugin connects, so SDR is on but not applied yet: what a killed plugin
/// left on the atom is not taken for gamescope's when SDR is asked for again.
#[test]
fn a_leftover_is_not_taken_for_gamescopes_after_a_connect_that_could_not_apply() {
    let life = Life::new("leftover-late", WIDE);
    life.save(json!({"sdr_enabled": true, "sdr_saturation": 2.0}));
    life.set(SDR, float(2.0));
    let (sockets, away) = (life.path("sockets"), life.path("sockets-away"));
    life.run(async {
        main().await;
        // connect() knows the session as soon as it holds the lock, and applies SDR some xprop calls later; until() rests
        // 10 ms between looks, which could miss that moment
        let started = Instant::now();
        while MUTATION.try_lock().is_ok() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "timed out: connect; {:?}",
                st().public
            );
            tokio::task::yield_now().await;
        }
        std::fs::rename(&sockets, &away).unwrap();
        until("ready", || st().b("ready")).await;
        drop(MUTATION.lock().await);
        stop_reassert();
        let error = "waiting for gamescope before applying SDR";
        assert_eq!(shown("sdr_error"), error);
        std::fs::rename(&away, &sockets).unwrap();

        sdr_on(2.5).await;
        assert_eq!(life.atom(SDR), float(2.5));
        both_off().await;
        assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
    });
}

/// Killed on the built-in screen, started again on an external display.
#[test]
fn a_value_left_by_a_killed_plugin_goes_when_it_starts_docked() {
    let life = Life::new("leftover-docked", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        killed().await;
        life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", "1"]));
        start().await;
        check_panel().await;
        assert_eq!(life.atom(SDR), float(-1.0), "nothing of ours while docked");
        dock(&life, false).await;
        assert_eq!(life.atom(SDR), float(2.0));
        both_off().await;
        assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
    });
}

/// The same with the screen undocked before the plugin has looked at it.
#[test]
fn a_value_left_by_a_killed_plugin_is_not_taken_for_gamescopes_at_undocking() {
    let life = Life::new("leftover-undocked", WIDE);
    life.run(async {
        start().await;
        sdr_on(2.0).await;
        killed().await;
        life.set(ATOM_IS_EXTERNAL, json!(["CARDINAL", "1"]));
        start().await;
        dock(&life, false).await;
        sdr_to(2.5).await;
        assert_eq!(life.atom(SDR), float(2.5));
        both_off().await;
        assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
    });
}

/// Killed in a game with SDR of its own while the everyday SDR is off.
#[test]
fn a_games_value_left_by_a_killed_plugin_goes_at_the_next_start() {
    let life = Life::new("leftover-game", WIDE);
    life.run(async {
        for playing in [false, true] {
            start().await;
            play("42").await;
            own(true, "42").await.unwrap();
            sdr_on(2.0).await;
            assert_eq!(life.saved()["sdr_enabled"], false);
            assert_eq!(life.atom(SDR), float(2.0));
            killed().await;

            start().await;
            assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
            if playing {
                play("42").await;
                settle().await;
                assert_eq!(life.atom(SDR), float(2.0), "the game still runs");
                play("").await;
                settle().await;
            }
            reset((None,)).await.unwrap();
            settle().await;
            assert_eq!(life.atom(SDR), float(-1.0));
            unload().await;
            *st() = PluginState::new();
        }
    });
}

/// Killed in a game with both effects on, and the next start's first look at one of them times out.
#[test]
fn a_leftover_goes_also_after_a_read_without_an_answer() {
    for (name, read) in [
        (
            "leftover-sdr-unread",
            &format!("{SDR} DECKY_VIBRANCE_HDR_SDR")[..],
        ),
        ("leftover-hdr-unread", ATOM_LOOK_PQ),
    ] {
        let life = Life::new(name, WIDE);
        life.run(async {
            start().await;
            play("42").await;
            own(true, "42").await.unwrap();
            sdr_on(2.0).await;
            hdr_on(1.3).await;
            killed().await;

            std::fs::write(life.path("stall"), format!("-root {read}")).unwrap();
            main().await;
            x11::TIMEOUT_MS.store(1000, Ordering::SeqCst);
            until("the read", || !life.path("stall").exists()).await;
            until("ready", || st().b("ready")).await;
            drop(MUTATION.lock().await);
            stop_reassert();
            settle().await;
            assert_eq!(life.atom(SDR), float(-1.0), "{name}: gamescope's own unset");
            assert_eq!(life.look(ATOM_LOOK_PQ), "", "{name}");
        });
    }
}

/// The slider moved just before the plugin was killed: on the screen already, not in the settings yet.
#[test]
fn a_value_left_before_it_was_saved_goes_too() {
    let life = Life::new("leftover-unsaved", WIDE);
    life.run(async {
        start().await;
        play("42").await;
        own(true, "42").await.unwrap();
        sdr_on(2.0).await;
        set_sdr_saturation((2.3, None)).await.unwrap();
        until("on the screen", || life.atom(SDR) == float(2.3)).await;
        killed().await;
        assert_eq!(life.saved()["games"]["42"]["sdr_saturation"], 2.0);
        start().await;
        assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
    });
}

/// Killed in a game with 2.0 and started with 2.5 everyday, which gamescope does not take: 2.0 is still ours.
#[test]
fn a_value_left_by_a_killed_plugin_is_ours_until_a_new_one_is_written() {
    let life = Life::new("leftover-refused", WIDE);
    life.run(async {
        for switched_off in [true, false] {
            start().await;
            sdr_on(2.5).await;
            play("42").await;
            own(true, "42").await.unwrap();
            sdr_to(2.0).await;
            killed().await;
            life.fail_writes(Some(SDR));
            start().await;
            assert_eq!(life.atom(SDR), float(2.0));
            assert_eq!(shown("sdr_error"), "The SDR colors could not be changed.");
            life.fail_writes(None);
            if switched_off {
                set_sdr_enabled((false, None, None)).await.unwrap();
                assert_eq!(life.atom(SDR), float(-1.0), "gamescope's own unset");
            }
            unload().await;
            assert_eq!(life.atom(SDR), float(-1.0), "switched off: {switched_off}");
            *st() = PluginState::new();
        }
    });
}

/// What somebody else set is theirs, also when it is what the plugin's own settings would give.
#[test]
fn a_value_somebody_else_set_after_the_plugin_was_killed_stays() {
    let life = Life::new("leftover-foreign", WIDE);
    let settings = json!({"sdr_saturation": 1.6, "games": {"42": {"name": "Game", "sdr_enabled": true, "sdr_saturation": 1.8}}});
    life.save(settings);
    life.run(async {
        // killed with 1.8 on the screen, then overwritten; then a gamescope of its own that has 1.8
        for (value, fresh) in [(1.6, false), (0.6, false), (1.8, true)] {
            start().await;
            play("42").await;
            settle().await;
            assert_eq!(life.atom(SDR), float(1.8));
            killed().await;
            match fresh {
                true => life.server(":0", life.gamescope(value)),
                false => life.set(SDR, float(value)),
            }
            start().await;
            assert_eq!(life.atom(SDR), float(value));
            play("42").await;
            settle().await;
            assert_eq!(life.atom(SDR), float(1.8));
            play("").await;
            settle().await;
            assert_eq!(life.atom(SDR), float(value), "back to theirs");
            unload().await;
            assert_eq!(life.atom(SDR), float(value));
            *st() = PluginState::new();
        }
    });
}

/// The plugin killed around the xprop runs that put 2.5 on, over somebody's 0.4 or over 2.0 of ours, and started again with
/// SDR off: a value of ours goes, one that somebody else set meanwhile stays.
#[test]
fn a_plugin_killed_between_its_sdr_writes_leaves_nothing_of_ours() {
    let life = Life::new("killed-between", WIDE);
    let begin = async |ours: Option<f64>| {
        life.server(":0", life.gamescope(0.4));
        life.save(json!({}));
        start().await;
        if let Some(value) = ours {
            sdr_on(value).await;
        }
        let mut s = st();
        s.set("sdr_enabled", true);
        s.set("sdr_saturation", 2.5);
    };
    let restarted = async |theirs: Option<f64>, what: &str| {
        killed().await;
        if let Some(value) = theirs {
            life.set(SDR, float(value));
        }
        let left = life.atom(SDR);
        life.save(json!({}));
        start().await;
        let expected = match theirs {
            Some(value) => float(value),
            None if left == float(0.4) => left,
            None => float(-1.0),
        };
        assert_eq!(life.atom(SDR), expected, "{what}, theirs {theirs:?}");
        unload().await;
        *st() = PluginState::new();
    };
    life.run(async {
        for ours in [None, Some(2.0)] {
            for foreign in [false, true] {
                for step in 0.. {
                    begin(ours).await;
                    trial::panic_at(step);
                    let _ = tokio::spawn(effects::apply_sdr()).await;
                    let done = !trial::panicked();
                    trial::over();
                    // once 2.5 is up, 2.0 is anybody's again
                    let theirs = foreign.then_some(if done { 2.0 } else { 0.7 });
                    restarted(theirs, &format!("{ours:?}, step {step}")).await;
                    if done {
                        assert!(step >= 3, "read, mark and value: {step}");
                        break;
                    }
                }
            }
            // a write refused, or stopped for taking too long just after it was made
            for (atom, arrived) in [(SDR, false), (SDR, true), ("DECKY_VIBRANCE", false)] {
                for theirs in [None, Some(0.7)] {
                    let what = format!("{ours:?}, {atom} failed, arrived {arrived}");
                    begin(ours).await;
                    life.fail_writes(Some(atom));
                    effects::apply_sdr().await;
                    let error = "The SDR colors could not be changed.";
                    assert_eq!(shown("sdr_error"), error, "{what}");
                    assert_eq!(life.atom(SDR), float(ours.unwrap_or(0.4)), "{what}");
                    if arrived {
                        life.set(SDR, float(2.5));
                    }
                    life.fail_writes(None);
                    restarted(theirs, &what).await;
                }
            }
        }
    });
}

/// Once given back, or left to somebody who wrote over it, a value of ours is anybody's.
#[test]
fn a_value_we_no_longer_hold_is_not_ours_at_the_next_start() {
    let life = Life::new("leftover-given-back", WIDE);
    life.run(async {
        for overwritten in [false, true] {
            start().await;
            sdr_on(2.0).await;
            if overwritten {
                life.set(SDR, float(0.7));
            }
            both_off().await;
            life.set(SDR, float(2.0));
            killed().await;
            start().await;
            assert_eq!(life.atom(SDR), float(2.0), "overwritten: {overwritten}");
            sdr_on(2.5).await;
            both_off().await;
            assert_eq!(life.atom(SDR), float(2.0), "overwritten: {overwritten}");
            unload().await;
            *st() = PluginState::new();
        }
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
            let before = st().public.clone();
            for call in CALLS {
                assert!(act(call).await.unwrap_err().is_refusal(), "{call}");
            }
            assert_eq!(st().public, before);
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

/// The notice of damaged settings stays through what the plugin does by itself and a refused call, and goes with the
/// first change made in the panel.
#[test]
fn the_notice_of_damaged_settings_goes_with_the_first_change() {
    let life = Life::new("notice", WIDE);
    let game = json!({"name": "Game", "sdr_enabled": true, "sdr_saturation": 1.5});
    life.run(async {
        for call in [
            "sdr",
            "hdr",
            "sdr slider",
            "hdr slider",
            "reset",
            "own on",
            "own off",
            "forget",
        ] {
            life.save(json!({"games": {"42": game}}));
            std::fs::copy(
                life.path("settings/settings.json"),
                life.path("settings/settings.json.last-good"),
            )
            .unwrap();
            std::fs::write(life.path("settings/settings.json"), "damaged").unwrap();
            start().await;
            play("42").await;
            if call == "own on" {
                play("43").await;
            }
            own(true, "7").await.unwrap_err();
            forget("7").await.unwrap_err();
            settle().await;
            check_panel().await;
            let notice = shown("settings_notice");
            assert!(
                notice.contains("last good copy is in use"),
                "{call}: {notice}"
            );
            match call {
                "sdr" => drop(set_sdr_enabled((true, None, None)).await.unwrap()),
                "hdr" => drop(set_hdr_enabled((true, None, None)).await.unwrap()),
                "sdr slider" => drop(set_sdr_saturation((1.7, None)).await.unwrap()),
                "hdr slider" => drop(set_hdr_saturation((1.2, None)).await.unwrap()),
                "reset" => drop(reset((None,)).await.unwrap()),
                "own on" => drop(own(true, "43").await.unwrap()),
                "own off" => drop(own(false, "42").await.unwrap()),
                _ => drop(forget("42").await.unwrap()),
            }
            assert_eq!(shown("settings_notice"), "", "{call}");
            settle().await;
            unload().await;
            *st() = PluginState::new();
        }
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
        (
            "missing",
            "The system program xprop is missing, so the plugin cannot change colors.",
        ),
        ("xprop", "Waiting for Game Mode to start."),
    ] {
        *x11::PROGRAM.lock().unwrap() = life.text_path(program);
        life.run(async {
            main().await;
            until("the reason", || {
                shown("reason") != "The plugin is starting."
            })
            .await;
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

/// Neither the write nor the one that takes it back is known to have worked, and SDR is off: the value on the atom may
/// still be the plugin's, so switching SDR on again does not take it for somebody else's.
#[test]
fn a_write_that_arrived_and_could_not_be_taken_back_is_still_ours() {
    let life = Life::new("arrived-stays", WIDE);
    life.run(async {
        start().await;
        life.fail_writes(Some(SDR));
        sdr_on(2.0).await;
        life.set(SDR, float(2.0));
        both_off().await;
        assert_eq!(life.atom(SDR), float(2.0), "could not be taken back");
        life.fail_writes(None);

        sdr_on(2.5).await;
        assert_eq!(life.atom(SDR), float(2.5));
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
        let error = "could not restore the earlier HDR colors";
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
        set_hdr_saturation((1.0, None)).await.unwrap();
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
        set_hdr_saturation((1.4, None)).await.unwrap();
        settle().await;
        let error = "could not apply the HDR colors";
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
        let error = "could not put the HDR colors back";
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
        let error = "could not apply the HDR colors";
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
            assert!(build(look).await.is_err());
        }
        let first = logged(Look::Sdr);
        assert_eq!(first.len(), 1);
        assert_eq!(logged(Look::Hdr), first, "the same error of the other look");

        effects::set_settings_dir(life.path("settings"));
        let table = life.path("settings/sdr-look-0.cube");
        std::fs::create_dir(&table).unwrap();
        assert!(build(Look::Sdr).await.is_err());
        let second = logged(Look::Sdr);
        assert_eq!(second.len(), 1);
        assert_ne!(second, first, "another error is logged too");
        std::fs::remove_dir(&table).unwrap();
        assert!(build(Look::Sdr).await.is_ok_and(|path| path.is_some()));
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
                    0 | 1 => drop(set_sdr_enabled((true, Some(sdr), None)).await.unwrap()),
                    2 | 3 => drop(set_hdr_enabled((true, Some(hdr), None)).await.unwrap()),
                    4 => drop(set_sdr_enabled((false, None, None)).await.unwrap()),
                    5 => drop(set_hdr_enabled((false, None, None)).await.unwrap()),
                    6 => drop(set_sdr_saturation((sdr, None)).await.unwrap()),
                    7 => drop(set_hdr_saturation((hdr, None)).await.unwrap()),
                    8 => drop(reset((None,)).await.unwrap()),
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

            life.as_the_settings_say(&format!("seed {seed}: {log:?}"));
        });
        life.untouched();
    }
}

const CALLS: [&str; 12] = [
    "sdr on",
    "sdr off",
    "sdr slider",
    "hdr on",
    "hdr off",
    "hdr slider",
    "reset",
    "play",
    "quit",
    "own on",
    "own off",
    "forget",
];

/// One thing the panel does.
async fn act(what: &str) -> Result<Value, Error> {
    let game = |appid: &str| (appid.to_owned(), "Game".to_owned());
    match what {
        "sdr on" => set_sdr_enabled((true, Some(2.0), None)).await,
        "sdr off" => set_sdr_enabled((false, None, None)).await,
        "sdr slider" => set_sdr_saturation((2.5, None)).await,
        "hdr on" => set_hdr_enabled((true, Some(1.3), None)).await,
        "hdr off" => set_hdr_enabled((false, None, None)).await,
        "hdr slider" => set_hdr_saturation((1.4, None)).await,
        "reset" => reset((None,)).await,
        "play" => set_game(game("42")).await,
        "quit" => set_game(game("")).await,
        "own on" => set_own_settings((true, "42".to_owned())).await,
        "own off" => set_own_settings((false, "42".to_owned())).await,
        "forget" => forget_game(("42".to_owned(),)).await,
        _ => unreachable!("{what}"),
    }
}

/// Every call that changes something, broken off by a panic at each of its steps, or with the disk full: the screen, the
/// memory and the file end up saying the same, nothing stays under way, and the same call again leaves what a good one
/// leaves.
#[test]
fn a_call_broken_off_anywhere_leaves_nothing_half_done() {
    const ON: [&str; 5] = ["play", "own on", "sdr on", "hdr on", "quit"];
    const OFF: [&str; 7] = [
        "sdr on", "hdr on", "play", "own on", "sdr off", "hdr off", "quit",
    ];
    let life = Life::new("trial", WIDE);
    let mut wrong = vec![];
    life.run(async {
        start().await;
        for (before, playing, call) in [
            (&[][..], false, "sdr on"),
            (&["sdr on"], false, "sdr off"),
            (&["sdr on"], false, "sdr slider"),
            (&[], false, "hdr on"),
            (&["hdr on"], false, "hdr off"),
            (&["hdr on"], false, "hdr slider"),
            (&["sdr on", "hdr on"], false, "reset"),
            (&["sdr on"], true, "own on"),
            (&ON, false, "play"),
            (&ON, true, "own off"),
            (&OFF, true, "quit"),
            (&OFF, true, "forget"),
        ] {
            let prepare = async || {
                act("quit").await.unwrap();
                act("reset").await.unwrap();
                let _ = act("forget").await;
                settle().await;
                life.untouched();
                for step in before.iter().chain(playing.then_some(&"play")) {
                    act(step).await.unwrap();
                }
                settle().await;
            };
            let left = || {
                let mut looks = [life.look(ATOM_LOOK_PQ), life.look(ATOM_LOOK_G22)];
                looks.iter_mut().for_each(|l| l.truncate("hdr-look".len()));
                (st().public.clone(), life.saved(), life.atom(SDR), looks)
            };
            let said = async |what: &str| {
                st().slow_checks = SLOW_CHECK_EVERY - 1;
                watch_tick().await;
                check_panel().await;
                life.as_the_settings_say(what);
                assert!(!st().settings_dirty, "{what}: not saved");
                assert_eq!(st().s("settings_error"), "", "{what}");
                let saved = life.saved();
                let memory = settings_values(saved.as_object().unwrap());
                assert_eq!(saved, Value::Object(memory), "{what}: file and memory");
            };
            prepare().await;
            act(call).await.unwrap();
            settle().await;
            said(call).await;
            let good = left();
            for step in 0.. {
                let name = format!("{before:?} {playing} {call}, step {step}");
                prepare().await;
                let prepared = left();
                trial::panic_at(step);
                let answer = tokio::spawn(act(call)).await;
                settle().await;
                if !trial::panicked() {
                    trial::over();
                    assert!(answer.is_ok_and(|a| a.is_ok()), "{name}");
                    break;
                }
                let checked = caught(async {
                    said(&name).await;
                    if ["own off", "forget"].contains(&call) {
                        let gone = st().games.is_empty();
                        assert!(gone || left() == prepared, "{name}: half forgotten");
                    }
                    if let Err(e) = act(call).await {
                        assert!(call == "forget" && e.is_refusal(), "{name}: {e}");
                    }
                    settle().await;
                    assert_eq!(left(), good, "{name}");
                    act("quit").await.unwrap();
                    act("reset").await.unwrap();
                    life.untouched();
                });
                if checked.await.is_none() {
                    wrong.push(name);
                    *st() = PluginState::new();
                    life.server(":0", life.gamescope(0.4));
                    for file in ["settings/settings.json", "settings/settings.json.last-good"] {
                        std::fs::remove_file(life.path(file)).unwrap();
                    }
                    start().await;
                }
            }
            let name = format!("{before:?} {playing} {call}, full disk");
            prepare().await;
            trial::disk_full(true);
            act(call).await.unwrap();
            settle().await;
            let error = shown("settings_error");
            assert!(error.contains("No space left on device"), "{name}: {error}");
            trial::disk_full(false);
            said(&name).await;
            act(call).await.map(drop).unwrap_or_default();
            settle().await;
            assert_eq!(left(), good, "{name}");
        }
    });
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// A panic while connecting, one in the check of the panel and one in that of the atom do not end the monitor.
#[test]
fn the_monitor_goes_on_after_a_panic() {
    let life = Life::new("monitor", WIDE);
    life.save(json!({"sdr_enabled": true, "sdr_saturation": 2.0}));
    let gamescope = life.gamescope(0.4);
    life.server(":0", json!({}));
    life.run(async {
        main().await;
        settle().await; // the first save would take the panic
        trial::panic_at(0);
        life.server(":0", gamescope);
        until("the panic while connecting", trial::panicked).await;
        assert!(!st().b("ready"));
        trial::panic_at(0);
        SLEPT.store(10, Ordering::SeqCst); // a wake-up brings the check of the panel forward
        until("the panic in the panel's check", trial::panicked).await;
        assert!(!st().b("ready"));
        SLEPT.store(20, Ordering::SeqCst);
        until("ready", || st().b("ready")).await;
        drop(MUTATION.lock().await);
        stop_reassert();
        settle().await;
        assert_eq!(life.atom(SDR), float(2.0));
        trial::panic_at(0); // the atom's check comes before the panel's next one
        until("the panic in the atom's check", trial::panicked).await;
        life.set(SDR, float(0.7));
        until("put back", || life.atom(SDR) == float(2.0)).await;
    });
}
