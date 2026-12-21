// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek
// https://github.com/Rayekkk/DeckyVibranceHDR

//! DeckyVibranceHDR - saturation control for both SDR and HDR content under gamescope.
//!
//! Three gamescope interfaces, picked per display rather than per device:
//! - SDR has a dial of its own, GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS; where its neutral sits and how far it goes depend
//!   on the panel (panel.rs).
//! - Where that atom gives out (a standard-gamut panel past 200%), GAMESCOPE_COLOR_LOOK_G22 takes over: a .cube LUT
//!   applied to SDR content.
//! - HDR has no dial at all; GAMESCOPE_COLOR_LOOK_PQ gets the same treatment (lut.rs says why the maths is in ICtCp).
//!
//! Every RPC answers {ok, error?, state?} (DeckyKit D2, dk::rpc) and hands the work to `control`. Answers, files and
//! the atoms written are those of DeckyVibranceHDR 1.x (Python), so settings and the panel carry over.

mod control;
mod edid;
mod effects;
mod lut;
mod lutfile;
mod panel;
mod state;
mod x11;

#[cfg(test)]
#[rustfmt::skip]
mod golden;
#[cfg(test)]
mod outside_tests;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use dk::plugin::{Plugin, info};
use dk::rpc::{Boundary, Methods, Ready, ok};
use dk::update::{Config, Updates};
use serde_json::{Value, json};

use state::{LOG, st};

const REPOSITORY: &str = "Rayekkk/DeckyVibranceHDR";
/// Files every release keeps for the updaters of DeckyVibranceHDR 1.x, which require them.
const LEGACY: [&str; 2] = ["vibrance_lut.py", "lego_updater.py"];

fn public() -> Value {
    Value::Object(st().public.clone())
}

/// What a setter answers: the state after the change.
fn answer(result: control::Answer) -> Result<Value, dk::Error> {
    Ok(ok(Some(Value::Object(result?))))
}

fn plugin(updates: Rc<Updates>, version: String, home: String, ready: Ready) -> Plugin {
    // A refusal (bad input, or settings not loaded yet) answers with the state as it is; any other error is a bug.
    let rpc = Boundary::new(Some(ready.clone())).state(|| async { Ok(public()) });
    let none = || json!(null);
    let (u1, u2, u3, u4) = (updates.clone(), updates.clone(), updates.clone(), updates);
    let started = version.clone();
    Plugin::new()
        .rpc(&rpc, "get_state", &[], &[], |[]| async {
            answer(control::get_state().await)
        })
        .rpc(&rpc, "get_version", &[], &[], move |[]| {
            // home: the About page shows a saved update under it as ~/…
            let reply = json!({"ok": true, "version": version, "home": home});
            async move { Ok(reply) }
        })
        .rpc(&rpc, "check_for_updates", &[], &[], move |[]| {
            let u = u1.clone();
            async move { Ok(u.check(true).await) }
        })
        .rpc(
            &rpc,
            "perform_update",
            &["expected_version"],
            &[],
            move |[expected]| {
                let u = u2.clone();
                let expected = expected.as_str().unwrap_or_default().to_owned();
                async move { Ok(u.download(&expected).await) }
            },
        )
        .rpc(
            &rpc,
            "set_sdr_enabled",
            &["enabled"],
            &[("saturation", none())],
            |[enabled, saturation]| async move {
                answer(control::set_sdr_enabled(&enabled, Some(&saturation)).await)
            },
        )
        .rpc(
            &rpc,
            "set_hdr_enabled",
            &["enabled"],
            &[("saturation", none())],
            |[enabled, saturation]| async move {
                answer(control::set_hdr_enabled(&enabled, Some(&saturation)).await)
            },
        )
        .rpc(&rpc, "set_sdr_saturation", &["value"], &[], |[value]| async move {
            answer(control::set_sdr_saturation(&value).await)
        })
        .rpc(&rpc, "set_hdr_saturation", &["value"], &[], |[value]| async move {
            answer(control::set_hdr_saturation(&value).await)
        })
        .rpc(&rpc, "reset", &[], &[], |[]| async {
            answer(control::reset().await)
        })
        .rpc(
            &rpc,
            "set_game",
            &["appid"],
            &[("name", json!(""))],
            |[appid, name]| async move { answer(control::set_game(&appid, &name).await) },
        )
        .rpc(
            &rpc,
            "set_own_settings",
            &["enabled", "appid"],
            &[],
            |[enabled, appid]| async move {
                answer(control::set_own_settings(&enabled, &appid).await)
            },
        )
        .rpc(&rpc, "forget_game", &["appid"], &[], |[appid]| async move {
            answer(control::forget_game(&appid).await)
        })
        .on_main(move || async move {
            info!("{LOG} startup v{started}");
            // The state exists from the start: calls answer from here on, "starting up" until it is.
            ready.set();
            control::main().await;
        })
        // Nothing here may wait for long: close() never waits for the network.
        .on_unload(move || async move {
            control::unload().await;
            u3.close();
        })
        // Decky runs this on every update too (uninstall + install): the generated LUTs go, settings stay. Its
        // shutdown has just run the unload step; repeating it would spend the stop budget restoring twice.
        .on_uninstall(move || async move {
            if !st().unloading {
                control::unload().await;
                u4.close();
            }
            control::uninstall().await;
        })
}

fn main() {
    // without these folders every path would be relative to wherever the process was started
    let folders = (
        dk::user_home(),
        dk::plugin::plugin_dir(),
        dk::plugin::settings_dir(),
    );
    let (Ok(home), Some(plugin_dir), Some(settings_dir)) = folders else {
        eprintln!(
            "DeckyVibranceHDR cannot start: Decky did not say where the home, plugin and settings folders are"
        );
        std::process::exit(1);
    };
    let version = dk::plugin_version(&plugin_dir, env!("CARGO_PKG_VERSION"));
    effects::set_settings_dir(settings_dir.clone());
    control::set_settings_path(settings_dir.join("settings.json"));
    let mut config = Config::new(
        REPOSITORY,
        "DeckyVibranceHDR",
        "Decky Vibrance HDR",
        &version,
        &home,
    );
    config.package_name = Some("deckyvibrancehdr".into());
    config
        .required
        .extend(LEGACY.iter().map(|s| (*s).to_owned()));
    let updates = Rc::new(Updates::new(config));
    let home = home.to_string_lossy().into_owned();
    plugin(updates, version, home, Ready::new()).run()
}
