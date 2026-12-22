// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! Generated settings.json files, read as `main` reads them: the file, then each value and each game.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::json;

use super::*;
use crate::tests::{Scratch, builds};

fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None, // no regression files in the repository
        ..ProptestConfig::default()
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn text() -> impl Strategy<Value = String> {
    let special = "\"\\\n/ \0\u{85}\u{e9}\u{1F50A}";
    let one = prop_oneof![any::<char>(), select(special.chars().collect::<Vec<_>>())];
    vec(one, 0..6).prop_map(String::from_iter)
}

/// A value of a kind that is neither a switch, a number nor a game.
fn junk() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        text().prop_map(Value::from),
        Just(json!("2.0")),
        Just(json!([1.5])),
    ]
}

/// What the file holds under a setting (None: nothing) and what the plugin must make of it.
type Field = (Option<Value>, Value);

fn switch() -> impl Strategy<Value = Field> {
    prop_oneof![
        3 => any::<bool>().prop_map(|on| (Some(json!(on)), json!(on))),
        1 => junk().prop_map(|v| (Some(v), json!(false))),
        1 => any::<i64>().prop_map(|n| (Some(json!(n)), json!(false))),
        1 => Just((None, json!(false))),
    ]
}

fn slider(max: f64) -> impl Strategy<Value = Field> {
    let same = |v: f64| (Some(json!(v)), json!(v));
    prop_oneof![
        3 => (1.0..=max).prop_map(same),
        1 => select(vec![1.0, max]).prop_map(same),
        1 => (-1e300..1.0).prop_map(|v: f64| (Some(json!(v)), json!(1.0))),
        1 => (max..1e300).prop_map(move |v: f64| (Some(json!(v)), json!(max))),
        1 => (4..=u64::MAX).prop_map(move |n| (Some(json!(n)), json!(max))),
        1 => (i64::MIN..=1).prop_map(|n| (Some(json!(n)), json!(1.0))),
        1 => prop_oneof![junk(), any::<bool>().prop_map(Value::from)].prop_map(|v| (Some(v), json!(1.0))),
        1 => Just((None, json!(1.0))),
    ]
}

/// The four settings as a file may hold them, and as they must be read.
fn settings() -> impl Strategy<Value = (Map<String, Value>, Map<String, Value>)> {
    (switch(), switch(), slider(3.0), slider(1.5)).prop_map(|(sdr_on, hdr_on, sdr, hdr)| {
        let (mut held, mut read) = (Map::new(), Map::new());
        for (key, (value, expected)) in KEYS.into_iter().zip([sdr_on, hdr_on, sdr, hdr]) {
            held.extend(value.map(|v| (key.to_owned(), v)));
            read.insert(key.to_owned(), expected);
        }
        (held, read)
    })
}

/// A game's name as a file may hold it and, when there is one in it, as it must be read.
fn name() -> impl Strategy<Value = (Option<Value>, Option<String>)> {
    let letter = any::<char>().prop_filter("no space", |c| !c.is_whitespace());
    let word = vec(letter, 1..40).prop_map(String::from_iter);
    let space = select(vec![
        " ", "  ", "\t", "\r\n", "\u{a0}", "\u{3000}", "\u{85} ",
    ]);
    prop_oneof![
        4 => vec((word, space), 0..6).prop_map(|words| {
            let held: String = words.iter().flat_map(|(w, s)| [s, w.as_str(), s]).collect();
            let tidy: Vec<_> = words.into_iter().map(|w| w.0).collect();
            let tidy: String = tidy.join(" ").chars().take(100).collect();
            (Some(json!(held)), (!tidy.is_empty()).then_some(tidy))
        }),
        1 => prop_oneof![Just(json!(5)), Just(json!(null)), Just(json!(["x"]))].prop_map(|v| (Some(v), None)),
        1 => Just((None, None)),
    ]
}

fn appid() -> impl Strategy<Value = String> {
    prop_oneof!["[1-9][0-9]{0,9}", Just("4294967295".to_owned())]
}

/// Entries of "games": (key, what the file holds, what must be read or None when the entry is no game).
type Entry = (String, Value, Option<Value>);

fn entry() -> impl Strategy<Value = Entry> {
    let not_an_id = prop_oneof![
        text().prop_filter("not an id", |t| !t.bytes().all(|b| b.is_ascii_digit())),
        "0[0-9]{0,9}",
        "[1-9][0-9]{10,12}",
        "[1-9][0-9]{0,3}[ a-z.]",
        Just("-5".to_owned()),
        Just("\u{661}\u{662}".to_owned()),
        Just(String::new()),
    ];
    let game = || {
        (name(), settings()).prop_map(|((name, tidy), (mut held, mut read))| {
            held.extend(name.map(|n| ("name".to_owned(), n)));
            for game in [&mut held, &mut read] {
                game.insert("later".into(), json!({"unknown": [1, 1.0]}));
            }
            read.extend(tidy.map(|n| ("name".to_owned(), json!(n))));
            (Value::Object(held), read)
        })
    };
    prop_oneof![
        3 => (appid(), game()).prop_map(|(id, (held, mut read))| {
            read.entry("name").or_insert_with(|| json!(format!("App {id}")));
            (id, held, Some(Value::Object(read)))
        }),
        1 => (not_an_id, game()).prop_map(|(id, (held, _))| (id, held, None)),
        1 => (appid(), prop_oneof![junk(), Just(json!(7)), Just(json!(true))]).prop_map(|(id, v)| (id, v, None)),
    ]
}

/// A "games" object with good and bad entries mixed, and the games that must be read from it, in its order.
fn games() -> impl Strategy<Value = (Map<String, Value>, Map<String, Value>)> {
    vec(entry(), 0..8).prop_map(|entries| {
        let (mut held, mut read) = (Map::new(), Map::new());
        for (key, value, expected) in entries {
            if !held.contains_key(&key) {
                held.insert(key.clone(), value);
                read.extend(expected.map(|game| (key, game)));
            }
        }
        (held, read)
    })
}

/// The whole file, and the settings and games that must be read from it.
fn file() -> impl Strategy<Value = (Map<String, Value>, Map<String, Value>)> {
    (settings(), games(), junk(), any::<bool>()).prop_map(
        |((mut held, mut read), (games, kept), other, listed)| {
            held.insert("later".into(), other); // a key of a newer version
            if listed {
                held.insert("games".into(), Value::Object(games));
            }
            let kept = if listed { kept } else { Map::new() };
            read.insert("games".into(), Value::Object(kept));
            (held, read)
        },
    )
}

/// What `main` takes over from the loaded file.
fn taken(saved: &Map<String, Value>) -> Map<String, Value> {
    let mut values: Map<_, _> = KEYS
        .iter()
        .map(|key| (key.to_string(), setting(key, saved)))
        .collect();
    values.insert("games".into(), Value::Object(saved_games(saved)));
    values
}

fn defaults() -> Map<String, Value> {
    object(json!({
        "sdr_enabled": false, "hdr_enabled": false, "sdr_saturation": 1.0, "hdr_saturation": 1.0, "games": {}
    }))
}

/// The order of games is the panel's; a map's `==` does not look at it.
fn order(values: &Map<String, Value>) -> Vec<&String> {
    values["games"].as_object().unwrap().keys().collect()
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn a_bad_value_or_game_costs_only_itself((held, read) in file()) {
        let taken = taken(&held);
        prop_assert_eq!(&taken, &read);
        prop_assert_eq!(order(&taken), order(&read));
    }

    #[test]
    fn games_that_are_no_object_are_no_games(games in junk()) {
        let saved = object(json!({"games": games}));
        prop_assert!(saved_games(&saved).is_empty());
    }
}

proptest! {
    #![proptest_config(config(16))]

    #[test]
    fn only_the_first_games_up_to_the_limit_are_read(count in 190..220usize, bad in 0..190usize) {
        let mut games = Map::new();
        for id in 1..=count {
            if id == bad {
                games.insert("x".into(), json!({}));
            }
            games.insert(id.to_string(), json!({"sdr_saturation": 2.0}));
        }
        let kept = saved_games(&object(json!({"games": games})));
        let ids: Vec<_> = (1..=count.min(MAX_GAMES)).map(|id| id.to_string()).collect();
        prop_assert_eq!(kept.keys().cloned().collect::<Vec<_>>(), ids);
    }
}

proptest! {
    // every case writes to the disk
    #![proptest_config(config(24))]

    #[test]
    fn what_is_read_written_and_read_again_stays((held, read) in file()) {
        let _builds = builds(); // lutfile's saved values are the whole process's
        let dir = Scratch::new("outside-round");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, Value::Object(held.clone()).to_string()).unwrap();
        prop_assert_eq!(lutfile::load_settings(&path).unwrap(), "");
        prop_assert_eq!(&*lutfile::saved(), &held);
        let first = taken(&held);
        prop_assert_eq!(&first, &read);
        lutfile::write_settings(&mut lutfile::saved(), &path, first.clone()).unwrap();
        prop_assert_eq!(lutfile::load_settings(&path).unwrap(), "");
        let saved = lutfile::saved().clone();
        prop_assert_eq!(&saved["later"], &held["later"], "a key the plugin does not know");
        for key in KEYS {
            prop_assert_eq!(&saved[key], &first[key]);
        }
        prop_assert_eq!(&saved["games"], &first["games"]);
        let mut again = taken(&saved);
        prop_assert_eq!(order(&again), order(&first));
        // a name cut at 100 characters can end in a space, which the next read drops
        let mut first = first;
        for values in [&mut first, &mut again] {
            for game in values["games"].as_object_mut().unwrap().values_mut() {
                game["name"] = json!(game["name"].as_str().unwrap().trim());
            }
        }
        prop_assert_eq!(again, first);
    }

    #[test]
    fn a_file_cut_anywhere_gives_back_the_last_saved_settings((_, values) in file(), cut in any::<Index>()) {
        let _builds = builds();
        let dir = Scratch::new("outside-cut");
        let path = dir.0.join("settings.json");
        lutfile::write_settings(&mut Map::new(), &path, values.clone()).unwrap();
        let whole = std::fs::read(&path).unwrap();
        let cut = cut.index(whole.len());
        std::fs::write(&path, &whole[..cut]).unwrap();
        let notice = lutfile::load_settings(&path).unwrap();
        prop_assert_eq!(&*lutfile::saved(), &values);
        // an empty file counts as none, and the last byte is only a newline
        if cut == 0 || cut == whole.len() - 1 {
            prop_assert_eq!(notice, "");
        } else {
            let kept = notice
                .strip_prefix("The saved settings were damaged, so the last good copy is in use. The damaged file is kept as ")
                .and_then(|n| n.strip_suffix('.'));
            prop_assert!(kept.is_some(), "{}", notice);
            prop_assert_eq!(&std::fs::read(dir.0.join(kept.unwrap())).unwrap(), &whole[..cut]);
            prop_assert_eq!(std::fs::read(&path).unwrap(), whole);
        }
    }

    #[test]
    fn any_bytes_give_usable_settings_and_stay_on_the_disk(
        bytes in prop_oneof![
            vec(any::<u8>(), 0..96),
            "[\\[\\]{}\":,0-9a-z. ]{0,60}".prop_map(String::into_bytes),
            junk().prop_map(|v| v.to_string().into_bytes()),
        ],
    ) {
        let _builds = builds();
        let dir = Scratch::new("outside-bytes");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, &bytes).unwrap();
        let notice = lutfile::load_settings(&path).unwrap();
        prop_assert_eq!(std::fs::read(&path).unwrap(), &bytes[..]);
        let object = serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v.is_object());
        if !object {
            prop_assert_eq!(taken(&lutfile::saved()), defaults());
            let empty = bytes.iter().all(|b| b" \t\n\r\x0b\x0c".contains(b));
            prop_assert!(empty || notice.contains("so defaults are in use"), "{}", notice);
        }
    }

    /// 64 levels are read; more are damage, never a stack overflow.
    #[test]
    fn a_file_nested_too_deep_is_damaged(depth in prop_oneof![1..130usize, Just(64), Just(65), Just(200_000)]) {
        let _builds = builds();
        let dir = Scratch::new("outside-deep");
        let path = dir.0.join("settings.json");
        let lists = depth - 1;
        let text = format!("{{\"sdr_enabled\": true, \"later\": {}1{}}}", "[".repeat(lists), "]".repeat(lists));
        std::fs::write(&path, text).unwrap();
        let notice = lutfile::load_settings(&path).unwrap();
        prop_assert_eq!(notice.is_empty(), depth <= 64, "{}", notice);
        prop_assert_eq!(&taken(&lutfile::saved())["sdr_enabled"], &json!(depth <= 64));
    }
}

#[test]
fn a_file_over_the_size_limit_is_damaged() {
    let _builds = builds();
    let dir = Scratch::new("outside-size");
    let path = dir.0.join("settings.json");
    for (over, read) in [(0, true), (1, false)] {
        let mut text = "{\"sdr_enabled\": true}".to_owned();
        text.extend(std::iter::repeat_n(
            ' ',
            dk::fs::MAX_JSON_BYTES + over - text.len(),
        ));
        std::fs::write(&path, text).unwrap();
        let _ = std::fs::remove_file(dir.0.join("settings.json.last-good"));
        let notice = lutfile::load_settings(&path).unwrap();
        assert_eq!(notice.is_empty(), read, "{notice}");
        assert_eq!(
            taken(&lutfile::saved())["sdr_enabled"],
            json!(read),
            "{over}"
        );
    }
}

/// settings.json as each release wrote it, and some as people write them: what is read, and the file after a save.
#[test]
fn settings_of_every_release_and_by_hand_are_kept() {
    let _builds = builds();
    let dir = Scratch::new("releases");
    let path = dir.0.join("settings.json");
    // 1.3.0 and later: one space, a newline at the end; also what is written now
    let now = |values: &str| format!("{{\n {values}\n}}\n");
    let values = "\"sdr_enabled\": true,\n \"hdr_enabled\": true,\n \"sdr_saturation\": 2.45,\n \"hdr_saturation\": 1.2";
    let v1_3 = now(values);
    let v1_4 = now(&format!(
        "{values},\n \"games\": {{\n  \"1091500\": {{\n   \"name\": \"Cyberpunk 2077\",\n   \"sdr_enabled\": true,\n   \
         \"hdr_enabled\": false,\n   \"sdr_saturation\": 1.7,\n   \"hdr_saturation\": 1.2\n  }}\n }}"
    ));
    // 1.0.0 to 1.2.0: Decky's own format
    let v1_0 = v1_3.replace("\n \"", "\n    \"").trim_end().to_owned();
    let order = |sdr: &str, hdr: &str| {
        now(&format!(
            "\"sdr_saturation\": {sdr},\n \"hdr_saturation\": {hdr},\n \"sdr_enabled\": true,\n \"hdr_enabled\": false"
        ))
    };
    for (held, after) in [
        (v1_0, v1_3.clone()),
        (v1_3.clone(), v1_3),
        (v1_4.clone(), v1_4.clone()),
        (order("2", "1"), order("2.0", "1.0")),
        (order("2.0", "1.0"), order("2.0", "1.0")),
        (order("25e-1", "1.30"), order("2.5", "1.3")),
        (order("400", "-1"), order("3.0", "1.0")),
        (order("0.99", "1e300"), order("1.0", "1.5")),
        (order("\"2.5\"", "true"), order("1.0", "1.0")),
        // a key the plugin does not know in a game: kept as it is, after the settings
        (
            v1_4.replace("\"name\"", "\"mine\": [2, 2.0], \"name\""),
            v1_4.replace(
                "1.2\n  }",
                "1.2,\n   \"mine\": [\n    2,\n    2.0\n   ]\n  }",
            ),
        ),
        (
            "{\"mine\": [1, 1.0], \"sdr_enabled\": true, \"hdr_saturation\": 1.4}".to_owned(),
            now(
                "\"mine\": [\n  1,\n  1.0\n ],\n \"sdr_enabled\": true,\n \"hdr_saturation\": 1.4,\n \
                 \"hdr_enabled\": false,\n \"sdr_saturation\": 1.0",
            ),
        ),
    ] {
        std::fs::write(&path, &held).unwrap();
        assert_eq!(lutfile::load_settings(&path).unwrap(), "", "{held}");
        let mut values = taken(&lutfile::saved());
        if !held.contains("games") {
            assert_eq!(values.shift_remove("games"), Some(json!({})));
        }
        lutfile::write_settings(&mut lutfile::saved(), &path, values).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after, "{held}");
    }
}
