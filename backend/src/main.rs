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
//! Every RPC answers {ok, error?, state?} (dk::rpc); `control` does the work. Files and the atoms written are those of
//! DeckyVibranceHDR 1.x (Python), so settings carry over; the differences on purpose are in tests/diff/README.md.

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
use dk::rpc::{Boundary, Ready, TypedMethods, on};
use dk::update::{Config, Updates};
use serde_json::{Value, json};

use state::{LOG, st};

const REPOSITORY: &str = "Rayekkk/DeckyVibranceHDR";
/// Files every release keeps for the updaters of DeckyVibranceHDR 1.x, which require them.
const LEGACY: [&str; 2] = ["vibrance_lut.py", "lego_updater.py"];

/// The plugin itself, for its About page and updates; what it does to the colors is `control`'s.
struct About {
    updates: Updates,
    version: String,
    home: String,
}

impl About {
    async fn get_version(self: Rc<Self>, (): ()) -> Result<Value, dk::Error> {
        // home: the About page shows a saved update under it as ~/…
        Ok(json!({"ok": true, "version": self.version, "home": self.home}))
    }

    async fn check_for_updates(self: Rc<Self>, (): ()) -> Result<Value, dk::Error> {
        Ok(self.updates.check(true).await)
    }

    async fn perform_update(
        self: Rc<Self>,
        (expected_version,): (String,),
    ) -> Result<Value, dk::Error> {
        Ok(self.updates.download(&expected_version).await)
    }
}

fn plugin(about: Rc<About>, ready: Ready) -> Plugin {
    // A refusal (settings not loaded yet, a game that is not running) answers with the state as it is.
    let rpc = Boundary::new(Some(ready.clone()))
        .state(|| async { Ok(Value::Object(st().public.clone())) });
    let (boot, end, removed) = (about.clone(), about.clone(), about.clone());
    Plugin::new()
        .rpc(
            &rpc,
            "get_state",
            &[],
            &[],
            on(&about, |_, args| control::get_state(args)),
        )
        .rpc(
            &rpc,
            "get_version",
            &[],
            &[],
            on(&about, About::get_version),
        )
        .rpc(
            &rpc,
            "check_for_updates",
            &[],
            &[],
            on(&about, About::check_for_updates),
        )
        .rpc(
            &rpc,
            "perform_update",
            &["expected_version"],
            &[],
            on(&about, About::perform_update),
        )
        .rpc(
            &rpc,
            "set_sdr_enabled",
            &["enabled"],
            &[("saturation", json!(null))],
            on(&about, |_, args| control::set_sdr_enabled(args)),
        )
        .rpc(
            &rpc,
            "set_hdr_enabled",
            &["enabled"],
            &[("saturation", json!(null))],
            on(&about, |_, args| control::set_hdr_enabled(args)),
        )
        .rpc(
            &rpc,
            "set_sdr_saturation",
            &["value"],
            &[],
            on(&about, |_, args| control::set_sdr_saturation(args)),
        )
        .rpc(
            &rpc,
            "set_hdr_saturation",
            &["value"],
            &[],
            on(&about, |_, args| control::set_hdr_saturation(args)),
        )
        .rpc(
            &rpc,
            "reset",
            &[],
            &[],
            on(&about, |_, args| control::reset(args)),
        )
        .rpc(
            &rpc,
            "set_game",
            &["appid"],
            &[("name", json!(""))],
            on(&about, |_, args| control::set_game(args)),
        )
        .rpc(
            &rpc,
            "set_own_settings",
            &["enabled", "appid"],
            &[],
            on(&about, |_, args| control::set_own_settings(args)),
        )
        .rpc(
            &rpc,
            "forget_game",
            &["appid"],
            &[],
            on(&about, |_, args| control::forget_game(args)),
        )
        .on_main(move || async move {
            info!("{LOG} startup v{}", boot.version);
            // The state exists from the start: calls answer from here on, "starting up" until it is.
            ready.set();
            control::main().await;
        })
        // Nothing here may wait for long: close() never waits for the network.
        .on_unload(move || async move {
            control::unload().await;
            end.updates.close();
        })
        // Decky runs this on every update too (uninstall + install): the generated LUTs go, settings stay. Its
        // shutdown has just run the unload step; repeating it would spend the stop budget restoring twice.
        .on_uninstall(move || async move {
            if !st().unloading {
                control::unload().await;
                removed.updates.close();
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
    let about = About {
        updates: Updates::new(config),
        version,
        home: home.to_string_lossy().into_owned(),
    };
    plugin(Rc::new(about), Ready::new()).run()
}
