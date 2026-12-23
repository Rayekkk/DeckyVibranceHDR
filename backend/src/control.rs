// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! The logic behind every RPC, its workers and the monitor.
//!
//! Everything runs on dk::plugin's one thread, so code between two awaits runs alone; xprop is started from that
//! thread (dk::process), a LUT build and a settings write run on a blocking one.
//!
//! - A slider is acted on once it stops moving: a LUT build costs some tens of milliseconds (DEBOUNCE_S), a save four
//!   fsyncs (SLIDER_SAVE_S; any other change is saved at once); the SDR atom coalesces SDR_COALESCE_S, so a drag never writes out of order.
//! - After a suspend (CLOCK_BOOTTIME gaining on the monotonic clock) and after startup, the values go back several
//!   times (REASSERT_DELAYS_S): gamescope can clobber them while it settles.
//! - gamescope found at startup is a race, not a verdict: the plugin keeps looking, and waits for its atoms to stop
//!   appearing before writing anything.
//! - One disagreement on the SDR atom is gamescope resetting it; a run of them is another plugin (vibrantDeck) holding
//!   the other end, the only case worth telling the user about.
//! - Docking swaps the panel without restarting anything, so the display is read again every PANEL_CHECK_INTERVAL_S;
//!   the expensive checks run on every SLOW_CHECK_EVERY-th watch tick.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use dk::Error;
use dk::plugin::{error, info, warn};
use dk::rpc::ok;
use serde_json::{Map, Value};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncGuard, Notify};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::effects::{self, sdr_foreign, sdr_ours, sdr_split};
use crate::lut::D65;
use crate::lutfile;
use crate::panel;
use crate::state::{
    HDR_MAX, HDR_MIN, LOG, Look, MAX_GAMES, SAT_DEFAULT, SDR_MAX_WIDE, SDR_MIN, st,
};
use crate::x11::{self, ATOM_SDR_WIDENESS};

/// Longer than the time between two steps of a held slider: a colour table is a 1 MB write, so one per move, not one
/// per step.
const DEBOUNCE_S: f64 = 0.2;
const SDR_COALESCE_S: f64 = 0.05;
const SLIDER_SAVE_S: f64 = DEBOUNCE_S;
const SUSPEND_POLL_S: f64 = 1.0;
const SUSPEND_SLACK_S: f64 = 2.0;
const REASSERT_DELAYS_S: [f64; 5] = [0.3, 1.0, 2.5, 5.0, 8.0];
const GAMESCOPE_RETRY_FIRST_S: f64 = 1.0;
const GAMESCOPE_RETRY_MAX_S: f64 = 15.0;
const GAMESCOPE_SETTLE_S: f64 = if cfg!(test) { 0.1 } else { 1.0 };
const GAMESCOPE_SETTLE_TRIES: usize = 12;
const SETTINGS_RETRY_S: f64 = 1.0;
const CONFLICT_STRIKES: u32 = 3;
const WATCH_INTERVAL_S: f64 = 4.0;
const PANEL_CHECK_INTERVAL_S: f64 = 5.0;
const SLOW_CHECK_EVERY: u32 = 4;
const UNLOAD_XPROP_TIMEOUT_MS: u64 = 250;

pub const KEYS: [&str; 4] = [
    "sdr_enabled",
    "hdr_enabled",
    "sdr_saturation",
    "hdr_saturation",
];

type BoxFut = Pin<Box<dyn Future<Output = ()> + Send>>;
type Job = Arc<dyn Fn() -> BoxFut + Send + Sync>;
type Answer = Result<Value, Error>;

/// Where settings.json lives; main sets it.
static SETTINGS_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where settings.json lives.
pub fn set_settings_path(path: PathBuf) {
    *SETTINGS_PATH.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

static MUTATION: LazyLock<AsyncMutex<()>> = LazyLock::new(|| AsyncMutex::new(()));

/// A flag that wakes whoever waits for it.
#[derive(Default)]
pub struct Event {
    flag: AtomicBool,
    notify: Notify,
}

impl Event {
    fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    fn clear(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.flag.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// The running tasks; the worker of each component, its newest job and when that is due; the wake-up from a suspend.
#[derive(Default)]
struct Sched {
    next: u64,
    tasks: Vec<(u64, AbortHandle)>,
    workers: HashMap<&'static str, (u64, AbortHandle)>,
    jobs: HashMap<&'static str, (u64, Job)>,
    due: HashMap<&'static str, Instant>,
    resume: Option<Arc<Event>>,
}

static SCHED: LazyLock<Mutex<Sched>> = LazyLock::new(|| Mutex::new(Sched::default()));

fn sched() -> std::sync::MutexGuard<'static, Sched> {
    SCHED.lock().unwrap_or_else(|e| e.into_inner())
}

/// What `work` gives; None when it panicked (the log has its file and line), so that what comes after still runs.
async fn caught<T>(work: impl Future<Output = T>) -> Option<T> {
    dk::caught_async(async { Ok(work.await) }).await.ok()
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

/// What every call answers: the state after it.
fn answer() -> Answer {
    Ok(ok(Some(Value::Object(st().public.clone()))))
}

/// The mutation lock for an exported setter; None once unloading has begun.
async fn mutation() -> Result<Option<AsyncGuard<'static, ()>>, Error> {
    let guard = MUTATION.lock().await;
    let (unloading, loaded) = {
        let s = st();
        (s.unloading, s.settings_loaded)
    };
    if unloading {
        return Ok(None);
    }
    if !loaded {
        return Err(Error::refusal(
            "The settings have not loaded yet. Try again in a moment.",
        ));
    }
    Ok(Some(guard))
}

const GAME_CHANGED: &str = "the running game changed; check the settings and try again";

/// The mutation lock for a change made to `scope`, the settings the panel showed (None: whichever are live): a game may
/// have started or ended since.
async fn mutation_in(scope: Option<String>) -> Result<Option<AsyncGuard<'static, ()>>, Error> {
    let guard = mutation().await?;
    if guard.is_some() && scope.is_some_and(|scope| scope != st().s("scope")) {
        return Err(Error::refusal(GAME_CHANGED));
    }
    Ok(guard)
}

/// Seconds of suspend the tests pretend have passed.
#[cfg(test)]
pub static SLEPT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Seconds since boot, counting suspend (CLOCK_BOOTTIME, which /proc/uptime reads); the monotonic clock without it.
fn boottime(fallback: Instant) -> f64 {
    let seconds = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or_else(|| fallback.elapsed().as_secs_f64());
    #[cfg(test)]
    let seconds = seconds + f64::from(SLEPT.load(Ordering::SeqCst));
    seconds
}

/// A setting as the file holds it: a damaged one gets its default, a number outside its range the nearest end.
fn setting(key: &str, source: &Map<String, Value>) -> Value {
    let value = source.get(key);
    let within = |min, max| {
        let number = value.and_then(Value::as_f64).unwrap_or(SAT_DEFAULT);
        Value::from(number.clamp(min, max))
    };
    match key {
        "sdr_saturation" => within(SDR_MIN, SDR_MAX_WIDE),
        "hdr_saturation" => within(HDR_MIN, HDR_MAX),
        _ => value.and_then(Value::as_bool).unwrap_or(false).into(),
    }
}

/// Steam app ids, also the large ones of non-Steam shortcuts: `[1-9][0-9]{0,9}`.
pub fn is_appid(appid: &str) -> bool {
    let b = appid.as_bytes();
    (1..=10).contains(&b.len()) && b[0] != b'0' && b.iter().all(u8::is_ascii_digit)
}

/// The name with runs of whitespace joined by one space, at most 100 characters; else `"App <id>"`.
fn game_name(name: &str, appid: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return format!("App {appid}");
    }
    words.join(" ").chars().take(100).collect()
}

fn saved_games(saved: &Map<String, Value>) -> Map<String, Value> {
    let mut kept = Map::new();
    let Some(Value::Object(games)) = saved.get("games") else {
        return kept;
    };
    for (appid, game) in games {
        if kept.len() < MAX_GAMES
            && is_appid(appid)
            && let Value::Object(game) = game
        {
            let mut entry = Map::new();
            let name = game.get("name").and_then(Value::as_str);
            entry.insert(
                "name".into(),
                game_name(name.unwrap_or_default(), appid).into(),
            );
            for key in KEYS {
                entry.insert(key.into(), setting(key, game));
            }
            // what the plugin does not know (a newer version's) stays, after the settings
            for (key, value) in game {
                entry.entry(key).or_insert_with(|| value.clone());
            }
            kept.insert(appid.clone(), Value::Object(entry));
        }
    }
    kept
}

fn live_values() -> Map<String, Value> {
    let s = st();
    KEYS.iter()
        .map(|k| {
            (
                k.to_string(),
                s.public.get(*k).cloned().unwrap_or(Value::Null),
            )
        })
        .collect()
}

/// What settings.json holds: the everyday values at the top level, each game's own under "games".
fn settings_values(saved: &Map<String, Value>) -> Map<String, Value> {
    let mut values = live_values();
    let s = st();
    let mut games = s.games.clone();
    let scope = s.s("scope").to_owned();
    if !scope.is_empty()
        && let (Some(Value::Object(game)), Some(everyday)) = (games.get_mut(&scope), &s.everyday)
    {
        for (k, v) in values {
            game.insert(k, v);
        }
        values = everyday.clone();
    }
    if !games.is_empty() || saved.contains_key("games") {
        values.insert("games".into(), Value::Object(games));
    }
    values
}

fn publish_games() {
    let mut s = st();
    let names: Map<String, Value> = s
        .games
        .iter()
        .map(|(id, g)| (id.clone(), g.get("name").cloned().unwrap_or(Value::Null)))
        .collect();
    s.set("games", Value::Object(names));
}

async fn pick_display() -> Option<String> {
    let (best, scan) = x11::pick_display().await;
    let changed = {
        let mut s = st();
        let changed = s.display_scan_logged.as_ref() != Some(&scan);
        if changed {
            s.display_scan_logged = Some(scan.clone());
        }
        changed
    };
    if changed {
        info!("{LOG} {scan}");
    }
    best
}

// ---- exported ----

pub async fn get_state((): ()) -> Answer {
    answer()
}

pub async fn set_sdr_enabled(
    (enabled, saturation, scope): (bool, Option<f64>, Option<String>),
) -> Answer {
    let saturation = saturation.map(|v| v.clamp(SDR_MIN, SDR_MAX_WIDE));
    let Some(_guard) = mutation_in(scope).await? else {
        return answer();
    };
    if enabled {
        capture_sdr_baseline().await;
    }
    notice_read();
    if let Some(v) = saturation {
        st().set("sdr_saturation", v);
    }
    if enabled && st().b("external_display") {
        if saturation.is_some() {
            schedule_save();
        }
        return answer();
    }
    st().set("sdr_enabled", enabled);
    if !enabled {
        invalidate_sdr_jobs();
    }
    schedule_save();
    let disconnected = st().disconnected;
    if enabled && !disconnected {
        effects::apply_sdr().await;
        schedule_look(Look::Sdr);
    } else if !enabled {
        effects::release_sdr().await;
    }
    answer()
}

pub async fn set_hdr_enabled(
    (enabled, saturation, scope): (bool, Option<f64>, Option<String>),
) -> Answer {
    let saturation = saturation.map(|v| v.clamp(HDR_MIN, HDR_MAX));
    let Some(_guard) = mutation_in(scope).await? else {
        return answer();
    };
    notice_read();
    if let Some(v) = saturation {
        st().set("hdr_saturation", v);
    }
    let blocked = {
        let s = st();
        s.b("external_display") || !s.b("hdr_supported")
    };
    if enabled && blocked {
        if saturation.is_some() {
            schedule_save();
        }
        return answer();
    }
    st().set("hdr_enabled", enabled);
    if !enabled {
        invalidate_hdr_jobs();
    }
    schedule_save();
    let disconnected = st().disconnected;
    if enabled && !disconnected {
        schedule_look(Look::Hdr);
    } else if !enabled {
        effects::release_look(Look::Hdr).await;
    }
    answer()
}

pub async fn set_sdr_saturation((value, scope): (f64, Option<String>)) -> Answer {
    let Some(_guard) = mutation_in(scope).await? else {
        return answer();
    };
    let value = value.clamp(SDR_MIN, SDR_MAX_WIDE);
    notice_read();
    let changed = value != st().f("sdr_saturation");
    st().set("sdr_saturation", value);
    if changed {
        schedule_save_in(SLIDER_SAVE_S);
        schedule_sdr();
        schedule_look(Look::Sdr);
    } else {
        retry_settings_save();
        let (target, _look) = sdr_split(value);
        let retry = {
            let s = st();
            s.b("sdr_enabled")
                && !s.disconnected
                && !s.b("external_display")
                && (!s.s("sdr_error").is_empty()
                    || !s.b("sdr_applied")
                    || s.last_sdr_written != Some(target))
        };
        if retry {
            schedule_sdr();
        }
        retry_pending_looks(Some(Look::Sdr), false);
    }
    answer()
}

pub async fn set_hdr_saturation((value, scope): (f64, Option<String>)) -> Answer {
    let Some(_guard) = mutation_in(scope).await? else {
        return answer();
    };
    let value = value.clamp(HDR_MIN, HDR_MAX);
    notice_read();
    let changed = value != st().f("hdr_saturation");
    st().set("hdr_saturation", value);
    if changed {
        schedule_save_in(SLIDER_SAVE_S);
        schedule_look(Look::Hdr);
    } else {
        retry_settings_save();
        retry_pending_looks(Some(Look::Hdr), false);
    }
    answer()
}

pub async fn reset((scope,): (Option<String>,)) -> Answer {
    let Some(_guard) = mutation_in(scope).await? else {
        return answer();
    };
    notice_read();
    {
        let mut s = st();
        s.set("sdr_saturation", SAT_DEFAULT);
        s.set("hdr_saturation", SAT_DEFAULT);
        s.set("sdr_enabled", false);
        s.set("hdr_enabled", false);
    }
    invalidate_sdr_jobs();
    invalidate_hdr_jobs();
    schedule_save();
    effects::release_sdr().await;
    effects::release_look(Look::Hdr).await;
    answer()
}

/// The game that runs now; "" for none.
pub async fn set_game((appid, name): (String, String)) -> Answer {
    if !appid.is_empty() && !is_appid(&appid) {
        return Err(Error::refusal("invalid game"));
    }
    let name = game_name(&name, &appid);
    let Some(_guard) = mutation().await? else {
        return answer();
    };
    let scope = match st().games.contains_key(&appid) {
        true => appid.clone(),
        false => String::new(),
    };
    before_scope(&scope).await;
    {
        let mut s = st();
        let shown = match appid.is_empty() {
            true => Value::Null,
            false => serde_json::json!({"appid": appid, "name": name}),
        };
        s.set("game", shown);
        s.game = (!appid.is_empty()).then_some((appid, name));
    }
    switch_scope(&scope).await;
    answer()
}

/// `appid` is the game the panel shows: another one may have started since.
pub async fn set_own_settings((enabled, appid): (bool, String)) -> Answer {
    let Some(_guard) = mutation().await? else {
        return answer();
    };
    let (running, known) = {
        let s = st();
        let running = s.game.clone();
        (running, s.games.contains_key(&appid))
    };
    let Some((_, name)) = running.filter(|(id, _)| *id == appid) else {
        return Err(Error::refusal(GAME_CHANGED));
    };
    if enabled {
        if !known {
            if st().games.len() >= MAX_GAMES {
                return Err(Error::refusal(format!(
                    "at most {MAX_GAMES} games can have their own settings; forget one first"
                )));
            }
            let mut entry = Map::new();
            entry.insert("name".into(), name.into());
            entry.extend(live_values());
            st().games.insert(appid.clone(), Value::Object(entry));
            publish_games();
        }
        notice_read();
        schedule_save();
        switch_scope(&appid).await;
    } else {
        drop_game(&appid).await;
    }
    answer()
}

pub async fn forget_game((appid,): (String,)) -> Answer {
    let Some(_guard) = mutation().await? else {
        return answer();
    };
    if !st().games.contains_key(&appid) {
        return Err(Error::refusal("that game has no settings of its own"));
    }
    drop_game(&appid).await;
    answer()
}

// ---- internals ----

/// Before SDR goes on: what the atom holds is what switching it off puts back. Called before anything else changes, so
/// that a call broken off in here has changed nothing.
async fn capture_sdr_baseline() {
    let read = {
        let s = st();
        let on = s.b("sdr_enabled") || s.b("sdr_applied") || s.last_sdr_attempted.is_some();
        !on && !s.disconnected && !s.b("external_display")
    };
    if read && let Some(live) = x11::read_float_atom(ATOM_SDR_WIDENESS).await {
        st().sdr_baseline = Some(live);
    }
}

/// The values of `scope` ("" the everyday ones); None when they are the live ones already.
fn scope_values(scope: &str) -> Option<Map<String, Value>> {
    let s = st();
    let of_scope = match scope {
        _ if s.s("scope") == scope => None,
        "" => s.everyday.as_ref(),
        _ => s.games.get(scope).and_then(Value::as_object),
    };
    let values = KEYS.iter().map(|k| {
        let value = of_scope?.get(*k).cloned().unwrap_or(Value::Null);
        Some(((*k).to_owned(), value))
    });
    values.collect()
}

/// To run before anything changes for a switch to `scope`.
async fn before_scope(scope: &str) {
    if scope_values(scope).is_some_and(|values| values["sdr_enabled"] == true) {
        capture_sdr_baseline().await;
    }
}

/// A change made in the panel: what the notice says of the settings in use no longer holds. The log keeps it.
fn notice_read() {
    st().set("settings_notice", "");
}

/// Forget a game's own settings; the everyday ones come back if it is the one that runs.
async fn drop_game(appid: &str) {
    let live = st().s("scope") == appid;
    if live {
        before_scope("").await;
    }
    notice_read();
    st().games.shift_remove(appid);
    publish_games();
    schedule_save();
    if live {
        switch_scope("").await;
    }
}

/// Make `scope`'s values the live ones ("" the everyday ones). Runs under the mutation lock. All that is remembered
/// changes, and its save is due, before the first await: a call broken off later leaves only the screen behind, which
/// the monitor puts right.
async fn switch_scope(scope: &str) {
    let Some(values) = scope_values(scope) else {
        return;
    };
    let live = live_values();
    {
        let mut s = st();
        let current = s.s("scope").to_owned();
        if let Some(Value::Object(game)) = s.games.get_mut(&current) {
            game.extend(live.clone());
        }
        if current.is_empty() {
            s.everyday = Some(live.clone());
        } else if scope.is_empty() {
            s.everyday = None;
        }
        s.set("scope", scope);
    }
    schedule_save();
    let game = st()
        .game
        .as_ref()
        .map_or("none".to_owned(), |g| g.0.clone());
    info!(
        "{LOG} game {game}: {}",
        if scope.is_empty() {
            "the everyday settings"
        } else {
            "its own settings"
        }
    );
    if values != live {
        apply_values(values).await;
    }
}

/// Put a whole set of values on screen; only a half whose values changed is touched.
async fn apply_values(values: Map<String, Value>) {
    let (sdr, hdr) = {
        let s = st();
        let differs = |k: &str| values.get(k) != s.public.get(k);
        (
            differs("sdr_enabled") || differs("sdr_saturation"),
            differs("hdr_enabled") || differs("hdr_saturation"),
        )
    };
    if sdr {
        invalidate_sdr_jobs();
    }
    if hdr {
        invalidate_hdr_jobs();
    }
    st().public.extend(values);
    let apply = {
        let s = st();
        !s.disconnected && !s.b("external_display")
    };
    if apply {
        apply_both(false, false, sdr, hdr).await;
    }
}

fn settings_path() -> PathBuf {
    SETTINGS_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| PathBuf::from("settings.json"))
}

/// Disk work only; the error text for the panel, or "".
fn write_settings(values: Option<Map<String, Value>>) -> String {
    let result = (|| -> Result<(), Error> {
        let mut saved = lutfile::saved();
        let (loaded, unloading) = {
            let s = st();
            (s.settings_loaded, s.unloading)
        };
        if !loaded {
            return Err(Error::other(
                "settings have not loaded; refusing to overwrite the saved file",
            ));
        }
        if values.is_some() && unloading {
            return Ok(()); // an older snapshot; unload's final flush has the newest values
        }
        let values = values.unwrap_or_else(|| settings_values(&saved));
        lutfile::write_settings(&mut saved, &settings_path(), values)
    })();
    match result {
        Ok(()) => String::new(),
        Err(e) => {
            let reason = e.shown();
            let message = format!("could not save settings: {reason}");
            if message != st().s("settings_error") {
                error!("{LOG} settings save failed: {reason}");
            }
            message
        }
    }
}

/// Unload's synchronous durability barrier.
fn persist() {
    if !st().settings_loaded {
        return;
    }
    let error = write_settings(None);
    let mut s = st();
    s.settings_dirty = !error.is_empty();
    s.set_error("settings", &error);
}

fn schedule_save() {
    schedule_save_in(SDR_COALESCE_S);
}

fn schedule_save_in(delay: f64) {
    let token = {
        let mut s = st();
        if !s.settings_loaded {
            return;
        }
        s.settings_dirty = true;
        s.save_generation += 1;
        s.save_generation
    };
    let run: Job = Arc::new(move || {
        Box::pin(async move {
            debounce("settings").await;
            let values = {
                let _guard = MUTATION.lock().await;
                let (generation, unloading) = {
                    let s = st();
                    (s.save_generation, s.unloading)
                };
                if token != generation || unloading {
                    return;
                }
                let saved = lutfile::saved().clone();
                settings_values(&saved)
            };
            let error = dk::blocking(move || Ok(write_settings(Some(values))))
                .await
                .unwrap_or_else(|e| format!("could not save settings: {}", e.shown()));
            let _guard = MUTATION.lock().await;
            let mut s = st();
            if token == s.save_generation && !s.unloading {
                s.settings_dirty = !error.is_empty();
                s.set_error("settings", &error);
            }
        })
    });
    queue_worker("settings", token, run, delay);
}

fn worker_alive(component: &str) -> bool {
    let sched = sched();
    sched.workers.get(component).is_some_and(|(id, handle)| {
        !handle.is_finished() && sched.tasks.iter().any(|(t, _)| t == id)
    })
}

fn retry_settings_save() {
    let wanted = {
        let s = st();
        s.settings_dirty && !s.unloading
    };
    if wanted && !worker_alive("settings") {
        schedule_save();
    }
}

async fn debounce(component: &'static str) {
    loop {
        let due = sched()
            .due
            .get(component)
            .copied()
            .unwrap_or_else(Instant::now);
        let now = Instant::now();
        if due <= now {
            return;
        }
        tokio::time::sleep(due - now).await;
    }
}

/// One task per component, with one latest request.
fn queue_worker(component: &'static str, token: u64, run: Job, delay: f64) {
    {
        let mut sched = sched();
        sched.jobs.insert(component, (token, run));
        sched.due.insert(component, Instant::now() + secs(delay));
    }
    if worker_alive(component) {
        return;
    }
    let id = track(Box::pin(async move {
        while !st().unloading {
            let Some((current, job)) = sched().jobs.get(component).cloned() else {
                return;
            };
            job().await;
            if sched().jobs.get(component).map(|j| j.0) == Some(current) {
                return;
            }
        }
    }));
    let mut sched = sched();
    if let Some(handle) = sched
        .tasks
        .iter()
        .find(|(t, _)| *t == id)
        .map(|(_, h)| h.clone())
    {
        sched.workers.insert(component, (id, handle));
    }
}

fn invalidate_sdr_jobs() {
    let mut s = st();
    s.sdr_generation += 1;
    s.look(Look::Sdr).generation += 1;
    s.set("sdr_generating", false);
}

fn invalidate_hdr_jobs() {
    let mut s = st();
    s.look(Look::Hdr).generation += 1;
    s.set("generating", false);
}

/// A task the plugin cancels when it unloads.
fn track(fut: BoxFut) -> u64 {
    let id = {
        let mut sched = sched();
        sched.next += 1;
        sched.next
    };
    let handle = tokio::spawn(async move {
        fut.await;
        sched().tasks.retain(|(t, _)| *t != id);
    });
    sched().tasks.push((id, handle.abort_handle()));
    id
}

/// Write once the slider has been still for SDR_COALESCE_S.
fn schedule_sdr() {
    let token = {
        let mut s = st();
        s.sdr_generation += 1;
        s.sdr_generation
    };
    let run: Job = Arc::new(move || {
        Box::pin(async move {
            debounce("sdr").await;
            let _guard = MUTATION.lock().await;
            let apply = {
                let s = st();
                if token != s.sdr_generation || s.unloading {
                    return;
                }
                s.b("sdr_enabled") && !s.b("external_display")
            };
            if apply {
                effects::apply_sdr().await;
            }
        })
    });
    queue_worker("sdr", token, run, SDR_COALESCE_S);
}

/// Rebuild a look once its slider has been still for DEBOUNCE_S.
fn schedule_look(look: Look) {
    let spec = look.spec();
    let token = {
        let mut s = st();
        s.look(look).generation += 1;
        s.look(look).generation
    };
    if effects::look_enabled(look) && effects::look_wanted(look) != SAT_DEFAULT {
        st().set(spec.generating, true);
    }
    let current = move || {
        let (generation, unloading, disconnected, external) = {
            let mut s = st();
            (
                s.look(look).generation,
                s.unloading,
                s.disconnected,
                s.b("external_display"),
            )
        };
        token == generation
            && !unloading
            && !disconnected
            && effects::look_enabled(look)
            && !external
    };
    let run: Job = Arc::new(move || {
        Box::pin(async move {
            caught(build_look(look, token, current)).await; // a later check builds it again
            let mut s = st();
            if token == s.look(look).generation {
                s.set(spec.generating, false);
            }
        })
    });
    queue_worker(spec.worker, token, run, DEBOUNCE_S);
}

async fn build_look(
    look: Look,
    token: u64,
    current: impl Fn() -> bool + Send + Sync + Copy + 'static,
) {
    let spec = look.spec();
    debounce(spec.worker).await;
    let (value, slot, white) = {
        let _guard = MUTATION.lock().await;
        if !current() {
            return;
        }
        let value = effects::look_wanted(look);
        if value == SAT_DEFAULT {
            effects::release_look(look).await;
            return;
        }
        if st().look(look).path.is_none() {
            effects::claim_live_look(look).await;
        }
        let mut s = st();
        let slot = 1 - s.look(look).slot;
        let white = if look == Look::Sdr {
            s.sdr_white_point
        } else {
            D65
        };
        (value, slot, white)
    };
    let cancelled = move || {
        let mut s = st();
        token != s.look(look).generation || s.unloading
    };
    let built =
        effects::write_look(value, slot, spec.encoding, spec.prefix, white, cancelled).await;
    let reason = match &built {
        Err(reason) => format!(": {reason}"),
        Ok(_) => String::new(),
    };
    let Ok(Some(path)) = built else {
        let mut s = st();
        if token == s.look(look).generation {
            s.look(look).failures += 1;
            s.set_error(
                spec.error,
                &format!("could not prepare the {} colors{reason}", spec.label),
            );
        }
        return;
    };
    let _guard = MUTATION.lock().await;
    if current() {
        effects::commit_look(look, &path, slot, value).await;
    }
}

/// Retry a pending look on a monitor tick or an unchanged edit; never supersede an active worker.
fn retry_pending_looks(only: Option<Look>, quick: bool) {
    {
        let s = st();
        if s.unloading || s.disconnected || s.b("external_display") {
            return;
        }
    }
    for look in Look::ALL {
        let spec = look.spec();
        if only.is_some_and(|o| o != look) || !effects::look_enabled(look) {
            continue;
        }
        let (generating, failures, path, applied_saturation, error) = {
            let mut s = st();
            let path = s.look(look).path.clone();
            (
                s.b(spec.generating),
                s.look(look).failures,
                path,
                s.public.get(spec.saturation).cloned(),
                s.s(&format!("{}_error", spec.error)).to_owned(),
            )
        };
        if generating || (quick && failures > 1) {
            continue;
        }
        let value = effects::look_wanted(look);
        let pending = if value == SAT_DEFAULT {
            path.as_ref().is_some_and(|p| !p.is_empty())
        } else {
            applied_saturation.and_then(|v| v.as_f64()) != Some(value)
                || path.as_ref().is_none_or(|p| p.is_empty())
                || !path
                    .as_ref()
                    .is_some_and(|p| std::path::Path::new(p).is_file())
        };
        if pending || !error.is_empty() {
            schedule_look(look);
        }
    }
}

const CONFLICT: &str = "Another plugin (such as vibrantDeck) keeps changing the same colors. Keep only one of them on.";

/// The warning about a writer on another X server, or "".
fn foreign_conflict(foreign: Option<Vec<(String, String)>>, slow_tick: bool) -> String {
    let mut s = st();
    if slow_tick && let Some(foreign) = foreign {
        let changed = !foreign.is_empty()
            && s.foreign_sdr_seen
                .as_ref()
                .is_some_and(|seen| *seen != foreign);
        if changed && s.foreign_active_ticks == 0 {
            info!(
                "{LOG} another program keeps writing the SDR atom on another X server: {foreign:?}"
            );
        }
        s.foreign_active_ticks = if changed {
            CONFLICT_STRIKES
        } else {
            s.foreign_active_ticks.saturating_sub(1)
        };
        s.foreign_sdr_seen = Some(foreign);
    }
    if s.foreign_active_ticks == 0 {
        return String::new();
    }
    CONFLICT.to_owned()
}

/// Nobody can be fighting over the SDR atom while the plugin leaves it alone.
fn end_conflict() {
    let mut s = st();
    s.set("conflict", "");
    s.reassert_strikes = 0;
    s.foreign_sdr_seen = None;
    s.foreign_active_ticks = 0;
}

/// The SDR atom and whether gamescope is still on this display.
async fn read_sdr() -> (Option<f64>, bool) {
    let live = x11::read_float_atom(ATOM_SDR_WIDENESS).await;
    (
        live,
        live.is_some() || x11::count_gamescope_atoms(&x11::display()).await > 0,
    )
}

type ReadingKey = (u64, Option<x11::Identity>, Option<u64>);

fn sdr_reading_key() -> ReadingKey {
    let s = st();
    (
        s.sdr_generation,
        s.session_identity.clone(),
        s.last_sdr_attempted.map(f64::to_bits),
    )
}

/// Put our value back when something drops it, and only call it a conflict once that keeps happening.
async fn watch_once(foreign: Option<Vec<(String, String)>>, sdr: Option<(Option<f64>, bool)>) {
    let slow_tick = {
        let mut s = st();
        s.slow_checks += 1;
        let slow = s.slow_checks >= SLOW_CHECK_EVERY;
        if slow {
            s.slow_checks = 0;
        }
        slow
    };
    if slow_tick {
        if !st().b("sdr_enabled") {
            effects::release_sdr().await;
        }
        if !effects::look_enabled(Look::Hdr) {
            effects::release_look(Look::Hdr).await;
        }
        effects::reassert_looks_if_dropped().await;
    }
    if !st().b("sdr_enabled") {
        end_conflict();
        return;
    }
    if !st().b("sdr_applied") {
        effects::apply_sdr().await;
        return;
    }
    let foreign_conflict = foreign_conflict(foreign, slow_tick);
    {
        let mut s = st();
        if s.reassert_strikes == 0 {
            s.set("conflict", foreign_conflict.clone());
        }
    }
    let (live, present) = match sdr {
        Some(sdr) => sdr,
        None => read_sdr().await,
    };
    let Some(live) = live else {
        if present {
            effects::apply_sdr().await;
        } else {
            crate::state::set_error("sdr", "could not reach gamescope; retrying");
        }
        return;
    };
    let Some(written) = st().last_sdr_written else {
        return;
    };
    let saturation = st().f("sdr_saturation");
    if (live - written).abs() <= 0.001 {
        let (target, _) = sdr_split(saturation);
        if target != written {
            effects::apply_sdr().await;
        } else {
            crate::state::set_error("sdr", "");
        }
        let mut s = st();
        s.set("conflict", foreign_conflict);
        s.reassert_strikes = 0;
        return;
    }
    let strikes = {
        let mut s = st();
        s.reassert_strikes += 1;
        s.reassert_strikes
    };
    info!(
        "{LOG} SDR atom was {live:.3}, putting {:.3} back (strike {strikes})",
        sdr_split(saturation).0
    );
    effects::apply_sdr().await;
    if strikes >= CONFLICT_STRIKES {
        st().set("conflict", CONFLICT);
    }
}

/// The values go back more than once: gamescope may still be settling (after a resume, after startup).
fn reassert_repeatedly() -> BoxFut {
    Box::pin(async {
        let token = {
            let mut s = st();
            s.reassert_strikes = 0;
            s.set("conflict", "");
            s.reassert_generation
        };
        let resume = sched().resume.clone();
        if let Some(event) = &resume {
            event.clear();
        }
        for delay in REASSERT_DELAYS_S {
            match &resume {
                None => tokio::time::sleep(secs(delay)).await,
                Some(event) => {
                    if tokio::time::timeout(secs(delay), event.wait())
                        .await
                        .is_ok()
                    {
                        event.clear();
                        return; // the same worker restarts with the newest resume
                    }
                }
            }
            let _guard = MUTATION.lock().await;
            {
                let s = st();
                if s.unloading || token != s.reassert_generation {
                    return;
                }
            }
            effects::reassert().await;
        }
        st().reassert_strikes = 0;
    })
}

async fn watch_tick() {
    let (mut foreign, mut sdr, mut key) = (None, None, None);
    let (enabled, applied, slow) = {
        let s = st();
        (
            s.b("sdr_enabled"),
            s.b("sdr_applied"),
            s.slow_checks + 1 >= SLOW_CHECK_EVERY,
        )
    };
    if enabled && applied {
        if slow {
            foreign = x11::foreign_sdr_values().await;
        }
        key = Some(sdr_reading_key());
        sdr = Some(read_sdr().await);
    }
    let _guard = MUTATION.lock().await;
    let go = {
        let s = st();
        !s.unloading && !s.disconnected
    };
    if go {
        if sdr.is_some() && key != Some(sdr_reading_key()) {
            sdr = None;
        }
        watch_once(foreign, sdr).await;
        let quick = st().slow_checks != 0;
        retry_pending_looks(None, quick);
    }
}

fn schedule_reassert() {
    let generation = {
        let mut s = st();
        s.reassert_generation += 1;
        s.reassert_generation
    };
    if worker_alive("reassert") {
        if let Some(event) = sched().resume.clone() {
            event.set();
        }
    } else {
        sched().resume = Some(Arc::new(Event::default()));
    }
    queue_worker("reassert", generation, Arc::new(reassert_repeatedly), 0.0);
}

/// Follow the display if it changes underneath us.
async fn refresh_panel(probe: panel::Probe) {
    if st().unloading {
        return;
    }
    let _guard = MUTATION.lock().await;
    if st().unloading {
        return;
    }
    let was_external = st().b("external_display");
    let changed = panel::configure_for_panel(Some(probe)).await;
    if st().b("external_display") {
        if changed {
            info!("{LOG} external display - standing down");
        }
        end_conflict();
        invalidate_sdr_jobs();
        invalidate_hdr_jobs();
        effects::release_sdr().await;
        effects::release_look(Look::Hdr).await;
        return;
    }
    if !changed {
        return;
    }
    info!("{LOG} internal panel configuration changed");
    if was_external {
        let live = x11::read_float_atom(ATOM_SDR_WIDENESS).await;
        if sdr_foreign(live, &sdr_ours(&[])) {
            st().sdr_baseline = live;
        }
    }
    apply_both(false, false, true, true).await;
}

/// Put both halves (or only `sdr` / `hdr`) where the settings say; retry_* keeps a pending look.
async fn apply_both(retry_sdr: bool, retry_hdr: bool, sdr: bool, hdr: bool) {
    let sdr_on = st().b("sdr_enabled");
    if sdr && sdr_on {
        effects::apply_sdr().await;
        if retry_sdr {
            retry_pending_looks(Some(Look::Sdr), false);
        } else {
            schedule_look(Look::Sdr);
        }
    } else if sdr {
        effects::release_sdr().await;
    }
    let (hdr_on, supported) = {
        let s = st();
        (s.b("hdr_enabled"), s.b("hdr_supported"))
    };
    if hdr && hdr_on && supported {
        if retry_hdr {
            retry_pending_looks(Some(Look::Hdr), false);
        } else {
            schedule_look(Look::Hdr);
        }
    } else if hdr {
        if hdr_on {
            invalidate_hdr_jobs();
        }
        effects::release_look(Look::Hdr).await;
    }
}

/// Check the session and the display; true when both were healthy.
async fn panel_tick() -> bool {
    let result = panel::monitor_probe().await;
    let identity = x11::session_identity();
    let (changed_session, disconnected) = {
        let s = st();
        let changed =
            s.session_identity.is_some() && identity.is_some() && identity != s.session_identity;
        (changed, s.disconnected)
    };
    let count = result.as_ref().map(|r| r.0);
    if count == Some(0) || changed_session || disconnected {
        {
            let _guard = MUTATION.lock().await;
            disconnect();
        }
        start_when_ready(false).await;
        return false;
    }
    let Some((_, Some(probe))) = result else {
        return false;
    };
    refresh_panel(probe).await;
    let _guard = MUTATION.lock().await;
    retry_settings_save();
    true
}

fn monitor_loop() -> BoxFut {
    Box::pin(async {
        let started = Instant::now();
        let mut prev_mono = Instant::now();
        let mut prev_boot = boottime(started);
        let (mut since_watch, mut since_panel) = (0.0, 0.0);
        loop {
            tokio::time::sleep(secs(SUSPEND_POLL_S)).await;
            let (mono, boot) = (Instant::now(), boottime(started));
            let elapsed = (mono - prev_mono).as_secs_f64();
            let asleep = (boot - prev_boot) - elapsed;
            (prev_mono, prev_boot) = (mono, boot);
            if asleep > SUSPEND_SLACK_S {
                info!("{LOG} resumed after ~{asleep:.0}s suspended");
                schedule_reassert();
                (since_watch, since_panel) = (0.0, PANEL_CHECK_INTERVAL_S);
                continue;
            }
            since_watch += elapsed;
            since_panel += elapsed;
            if since_panel >= PANEL_CHECK_INTERVAL_S {
                since_panel = 0.0;
                if caught(panel_tick()).await != Some(true) {
                    continue;
                }
            }
            if st().b("external_display") {
                continue;
            }
            if since_watch >= WATCH_INTERVAL_S {
                since_watch = 0.0;
                caught(watch_tick()).await;
            }
        }
    })
}

/// The plugin's start: settings, then gamescope.
pub async fn main() {
    {
        let mut s = st();
        s.unloading = false;
        s.settings_loaded = false;
        s.set("settings_loaded", false);
        s.settings_dirty = false;
    }
    x11::TIMEOUT_MS.store(3000, Ordering::SeqCst);
    info!("{LOG} LUT worker: in-process");
    let folders = [
        PathBuf::from(effects::runtime_dir()),
        settings_path()
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default(),
    ];
    let swept = dk::blocking(move || {
        lutfile::wait_for_writer();
        // what writes killed in an earlier run left; a colour table is about 1 MB
        folders
            .iter()
            .try_for_each(|f| dk::fs::sweep_temp(f).map(drop))
    });
    if let Err(e) = swept.await {
        warn!(
            "{LOG} could not remove leftover temp files: {}",
            e.message()
        );
    }
    if st().unloading {
        return;
    }
    lutfile::DISABLED.store(false, Ordering::SeqCst);
    {
        let mut sched = sched();
        sched.workers.clear();
        sched.jobs.clear();
        sched.due.clear();
        sched.tasks.clear();
        sched.resume = None;
    }
    {
        let mut s = st();
        s.disconnected = true;
        s.set("ready", false);
        s.set("reason", "The plugin is starting.");
        s.panel_cache_key = None;
        s.panel_cache_complete = false;
    }
    if !load_settings().await {
        return;
    }
    let saved = lutfile::saved().clone();
    {
        let mut s = st();
        s.set("settings_error", "");
        s.set("reason", "The plugin is starting.");
        for key in KEYS {
            s.set(key, setting(key, &saved));
        }
        s.games = saved_games(&saved);
        s.everyday = None;
        s.set("scope", "");
    }
    publish_games();
    {
        let mut s = st();
        s.settings_loaded = true;
        s.set("settings_loaded", true);
    }
    schedule_save();
    track(Box::pin(start_when_ready(true)));
}

/// Why the settings could not be read: the file's name, never its folder, which holds the user name.
fn load_failure(e: &Error, path: &Path) -> String {
    match (e.errno(), path.file_name()) {
        (Some(_), Some(name)) => format!("{}: {}", e.shown(), name.to_string_lossy()),
        _ => e.shown(), // an UnsafePath names its file itself
    }
}

/// Read the settings file until it loads; false when unloading first.
async fn load_settings() -> bool {
    let mut logged = None;
    while !st().unloading {
        let path = settings_path();
        let failure = match dk::blocking(move || lutfile::load_settings(&path)).await {
            Ok(notice) => {
                if !notice.is_empty() {
                    warn!("{LOG} {notice}");
                    st().set("settings_notice", notice);
                }
                return !st().unloading;
            }
            Err(e) => load_failure(&e, &settings_path()),
        };
        let message = format!("could not load settings: {failure}");
        {
            let mut s = st();
            s.set("reason", message.clone());
            s.set("settings_error", message.clone());
        }
        if logged.as_ref() != Some(&message) {
            warn!("{LOG} {message}");
            logged = Some(message);
        }
        tokio::time::sleep(secs(SETTINGS_RETRY_S)).await;
    }
    false
}

fn disconnect() {
    invalidate_sdr_jobs();
    invalidate_hdr_jobs();
    let mut s = st();
    s.disconnected = true;
    s.set("ready", false);
    s.set(
        "reason",
        "gamescope disconnected; looking for a new session",
    );
    s.panel_cache_key = None;
    s.panel_cache_complete = false;
    s.foreign_sdr_seen = None;
    s.foreign_active_ticks = 0;
}

fn forget_session_ownership() {
    let mut s = st();
    s.sdr_baseline = None;
    s.last_sdr_written = None;
    s.last_sdr_attempted = None;
    for look in Look::ALL {
        s.look(look).path = None;
        s.look(look).baseline = None;
    }
    s.set("sdr_look_saturation", Value::Null);
    s.set("hdr_applied_saturation", Value::Null);
    for key in ["sdr_applied", "hdr_applied", "sdr_look_applied"] {
        s.set(key, false);
    }
}

/// Connect to gamescope, then (once) start the monitor, which connects again after a failure.
fn start_when_ready(start_monitor: bool) -> BoxFut {
    Box::pin(async move {
        caught(connect()).await;
        if start_monitor && !st().unloading {
            track(monitor_loop());
        }
    })
}

async fn connect() {
    if !wait_for_gamescope().await {
        return;
    }
    {
        let _guard = MUTATION.lock().await;
        if st().unloading {
            return;
        }
        let identity = x11::session_identity();
        let Some(preserve) = adopt_session(identity.clone()).await else {
            // still disconnected, so the monitor's next check connects again
            info!("{LOG} gamescope did not say what is on the screen - trying again");
            return;
        };
        let panel_changed = panel::configure_for_panel(None).await;
        let drop_hdr = {
            let s = st();
            !s.b("hdr_supported") && s.b("hdr_enabled")
        };
        if drop_hdr {
            st().set("hdr_enabled", false);
            invalidate_hdr_jobs();
            schedule_save();
        }
        let external = {
            let mut s = st();
            s.session_identity = identity;
            s.connect_ours.clear();
            s.disconnected = false;
            s.set("ready", true);
            s.set("reason", "ready");
            s.b("external_display")
        };
        if !external {
            apply_both(preserve && !panel_changed, preserve, true, true).await;
        }
    }
    if !st().b("external_display") {
        schedule_reassert();
    }
}

/// Wait until gamescope's atoms stop appearing; false when unloading.
async fn wait_for_gamescope() -> bool {
    let mut delay = GAMESCOPE_RETRY_FIRST_S;
    let mut waited = false;
    let mut previous: i64 = -1;
    while !st().unloading {
        while pick_display().await.is_none() {
            if !waited {
                info!("{LOG} no gamescope atoms yet - waiting");
                waited = true;
            }
            let reason = match x11::installed() {
                true => "Waiting for Game Mode to start.",
                false => "The system program xprop is missing, so the plugin cannot change colors.",
            };
            st().set("reason", reason);
            tokio::time::sleep(secs(delay)).await;
            delay = (delay * 2.0).min(GAMESCOPE_RETRY_MAX_S);
        }
        previous = -1;
        let mut count = 0;
        for _ in 0..GAMESCOPE_SETTLE_TRIES {
            count = x11::count_gamescope_atoms(&x11::display()).await as i64;
            if count == 0 || count == previous {
                break;
            }
            previous = count;
            tokio::time::sleep(secs(GAMESCOPE_SETTLE_S)).await;
        }
        if count > 0 {
            break;
        }
        tokio::time::sleep(secs(delay)).await;
        delay = (delay * 2.0).min(GAMESCOPE_RETRY_MAX_S);
    }
    if st().unloading {
        return false;
    }
    info!("{LOG} gamescope settled at {previous} atoms");
    true
}

/// Decide what of ours survives on this server and what to restore; whether this is the session we knew. None when a
/// read got no answer: that is no "nothing there", which would leave a killed plugin's colors on the screen.
async fn adopt_session(identity: Option<x11::Identity>) -> Option<bool> {
    let (previous, extra, known_baseline) = {
        let s = st();
        (
            s.session_identity.clone(),
            s.connect_ours.clone(),
            s.sdr_baseline,
        )
    };
    let preserve = identity.is_some() && identity == previous;
    let held = {
        let s = st();
        s.b("sdr_applied") || s.last_sdr_attempted.is_some()
    };
    // before anything is forgotten, so that the next try knows as much as this one
    let marked = match preserve && held {
        true => None,
        false => Some(x11::read_marked_sdr().await?),
    };
    let ours = sdr_ours(&extra);
    let mut unique: Vec<f64> = vec![];
    for v in &ours {
        if !unique.contains(v) {
            unique.push(*v);
        }
    }
    st().connect_ours = unique;
    if !preserve {
        forget_session_ownership();
    }
    let enabled = st().b("sdr_enabled");
    if let Some((live, left)) = marked {
        if left {
            // ours again, so that it is given back when SDR is off or the display external
            info!(
                "{LOG} SDR {:.3} left by a plugin that was killed",
                live.unwrap_or_default()
            );
            let mut s = st();
            s.last_sdr_written = live; // still ours when the first write of a new value fails
            s.last_sdr_attempted = live;
        }
        if enabled && (previous.is_none() || identity.is_none()) {
            info!("{LOG} SDR was already on; no baseline to keep");
        } else if !left && sdr_foreign(live, &ours) {
            st().sdr_baseline = live;
            info!("{LOG} SDR baseline {:.3}", live.unwrap_or_default());
        } else if live.is_some() {
            st().sdr_baseline = known_baseline;
        }
    }
    effects::capture_existing_looks(preserve)
        .await
        .then_some(preserve)
}

/// Decky kills a plugin five seconds after SIGTERM, so xprop gets a short timeout here and the
/// settings go first: a reload cannot bring back an edit whose debounce has not run yet.
pub async fn unload() {
    x11::TIMEOUT_MS.store(UNLOAD_XPROP_TIMEOUT_MS, Ordering::SeqCst);
    st().unloading = true;
    lutfile::DISABLED.store(true, Ordering::SeqCst);
    invalidate_sdr_jobs();
    invalidate_hdr_jobs();
    // The workers stop before the restore, not after it: one parked on an xprop write is ended with
    // its xprop, so nothing of theirs can land after the values below went back.
    let tasks = std::mem::take(&mut sched().tasks);
    for (_, task) in tasks {
        task.abort();
    }
    tokio::task::yield_now().await;
    // Wait briefly for any in-flight RPC holding MUTATION so its xprop write cannot land after unload's restore.
    let _guard = tokio::time::timeout(
        Duration::from_millis(UNLOAD_XPROP_TIMEOUT_MS),
        MUTATION.lock(),
    )
    .await;
    persist();
    effects::release_sdr().await;
    effects::release_look(Look::Hdr).await;
    info!("{LOG} unloaded");
}

/// With the plugin already stopped (`unload`): the generated LUTs live outside the plugin folder
/// the loader deletes.
pub async fn uninstall() {
    // A LUT build still finishing on its thread could recreate a file behind the cleanup.
    lutfile::wait_for_writer();
    lutfile::remove_all(&PathBuf::from(effects::runtime_dir()));
}

/// The plugin's life against a stand-in gamescope; inside this module to run its ticks by hand.
#[cfg(all(test, target_os = "linux"))]
mod scenarios;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn saved_values_are_repaired_field_by_field() {
        let saved = json!({"sdr_enabled": 1, "hdr_enabled": true, "sdr_saturation": 7, "hdr_saturation": "x"});
        let saved = saved.as_object().unwrap();
        assert_eq!(setting("sdr_enabled", saved), json!(false));
        assert_eq!(setting("hdr_enabled", saved), json!(true));
        assert_eq!(setting("sdr_saturation", saved), json!(3.0));
        assert_eq!(setting("hdr_saturation", saved), json!(1.0));
        assert_eq!(setting("sdr_saturation", &Map::new()), json!(1.0));
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_is_named_without_its_folder() {
        let path = Path::new("/home/someone/settings/settings.json");
        let denied = dk::Error::os(Some(13), "");
        assert_eq!(
            load_failure(&denied, path),
            "Permission denied: settings.json"
        );
    }

    #[test]
    fn games_are_steam_ids_with_tidy_names() {
        assert!(is_appid("1091500") && is_appid("4294967295"));
        assert!(!is_appid("0123") && !is_appid("") && !is_appid("12345678901") && !is_appid("12a"));
        assert_eq!(game_name("  Cyber\tpunk \n 2077 ", "1"), "Cyber punk 2077");
        assert_eq!(game_name(" \t", "7"), "App 7");
        assert_eq!(game_name(&"x".repeat(150), "7").len(), 100);
        let saved = json!({"games": {"0": {}, "42": {"name": "", "sdr_saturation": 2.5}, "43": 5, "44": {"name": 5}}});
        let games = saved_games(saved.as_object().unwrap());
        assert_eq!(games.len(), 2);
        assert_eq!(games["44"]["name"], "App 44");
        assert_eq!(
            games["42"],
            json!({"name": "App 42", "sdr_enabled": false, "hdr_enabled": false, "sdr_saturation": 2.5, "hdr_saturation": 1.0})
        );
    }
}
