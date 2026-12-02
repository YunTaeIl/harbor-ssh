use super::*;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("harbor-compat-{}", new_id().unwrap()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("HARBOR-SYNTHETIC-ONLY"), b"").unwrap();
    dir
}

#[test]
fn library_moves_validation_and_unknown_fields() {
    let dir = scratch();
    fs::write(dir.join("sessions.json"),serde_json::to_vec(&json!({"sessions":[{"id":"s","name":"fixture","future":17,"secret":"opaque"}],"hosts":{},"siteExtension":{"keep":true}})).unwrap()).unwrap();
    let store = HarborStore::open_fixture(&dir).unwrap();
    assert!(HarborStore::open_fixture(&dir).is_err());
    let root = store.save_folder(None, "Work", "").unwrap();
    let nested = store.save_folder(None, "Lab", &root).unwrap();
    assert!(store.save_folder(None, "lab", &root).is_err());
    assert!(store.save_folder(Some(&root), "Work", &nested).is_err());
    store.move_profile("s", &root).unwrap();
    store.trust("fixture", "SHA256:test").unwrap();
    assert!(store.trust("fixture", "SHA256:changed").is_err());
    store
        .set_favorite("TEST.invalid", 22, "u", "/한글", true)
        .unwrap();
    store
        .set_favorite("test.invalid", 22, "u", "/한글", true)
        .unwrap();
    store
        .save_preset("fixture", &json!([{"tabs":[{"profileId":"s"}]}]))
        .unwrap();
    assert!(store
        .save_preset("fixture", &json!([{"tabs":[{"profileId":"s"}]}]))
        .is_err());
    let lib = store.library().unwrap();
    assert_eq!(lib["folders"][1]["parentId"], root);
    assert_eq!(lib["sessions"][0]["folderId"], root);
    assert_eq!(lib["sessions"][0]["remembered"], true);
    assert!(lib["sessions"][0].get("secret").is_none());
    assert_eq!(
        lib["favorites"][r#"["test.invalid",22,"u"]"#],
        json!(["/한글"])
    );
    let raw = store.read().unwrap();
    assert_eq!(raw["sessions"][0]["secret"], "opaque");
    assert_eq!(raw["sessions"][0]["future"], 17);
    assert_eq!(raw["siteExtension"]["keep"], true);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn removing_a_folder_deletes_only_its_subtree() {
    let dir = scratch();
    let path = dir.join("sessions.json");
    let other = json!({"id":"keep", "folderId":"other", "secret":"opaque"});
    let root = json!({
        "sessions": [
            {"id":"parent", "folderId":"root"}, {"id":"deep", "folderId":"grandchild"}, other,
            {"id":"unfiled", "folderId":""}
        ],
        "folders": [
            {"id":"root", "parentId":""}, {"id":"child", "parentId":"root"},
            {"id":"grandchild", "parentId":"child"}, {"id":"other", "parentId":""}
        ],
        "hosts":{"shared":"SHA256:fixture"}, "presets":[{"id":"saved"}]
    });
    let bytes = serde_json::to_vec(&root).unwrap();
    fs::write(&path, &bytes).unwrap();
    let store = HarborStore::open_fixture(&dir).unwrap();
    assert!(store.remove_folder("").is_err());
    assert!(store.remove_folder("missing").is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    store.remove_folder("root").unwrap();
    let saved = store.read().unwrap();
    assert_eq!(saved["folders"], json!([root["folders"][3]]));
    assert_eq!(
        saved["sessions"],
        json!([root["sessions"][2], root["sessions"][3]])
    );
    assert_eq!(saved["hosts"], root["hosts"]);
    assert_eq!(saved["presets"], root["presets"]);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_pin_monitor_and_batch_move_use_the_existing_store_format() {
    let dir = scratch();
    let store = HarborStore::open_fixture(&dir).unwrap();
    let mut input = json!({
        "name":"fixture A", "host":"TEST.invalid", "port":2222, "user":"fixture",
        "auth":"password", "remember":true, "password":"generated-fixture"
    });
    let a = store.save_profile(&input).unwrap();
    assert!(monitors_server(&a));
    input["name"] = json!("fixture B");
    input["monitor"] = json!(false);
    let b = store.save_profile(&input).unwrap();
    assert!(!monitors_server(&b));
    let pin = host_key_id("TEST.invalid", 2222);
    assert_eq!(pin, r#"["test.invalid",2222]"#);
    assert_eq!(pin, host_key_id("test.invalid", 2222));
    store.trust(&pin, "SHA256:old").unwrap();
    assert!(store.trust(&pin, "SHA256:new").is_err());
    assert!(store.forget_host_key(&pin, "SHA256:other").is_err());
    assert!(store
        .host_key(&host_key_id("test.invalid", 22))
        .unwrap()
        .is_none());
    store.forget_host_key(&pin, "SHA256:old").unwrap();
    assert!(store.host_key(&pin).unwrap().is_none());
    store.trust(&pin, "SHA256:new").unwrap();

    let x = a["id"].as_str().unwrap();
    let y = b["id"].as_str().unwrap();
    let dest = store.save_folder(None, "합성", "").unwrap();
    assert!(store.move_profiles(&[x, "missing"], &dest).is_err());
    assert_eq!(store.library().unwrap()["sessions"][0]["folderId"], "");
    store.move_profiles(&[x, y], &dest).unwrap();
    let result = store.read().unwrap();
    for entry in result["sessions"].as_array().unwrap() {
        assert_eq!(entry["folderId"], dest);
        assert!(entry["secret"]
            .as_str()
            .is_some_and(|secret| !secret.is_empty()));
    }
    assert_eq!(result["sessions"][1]["monitor"], false);
    assert_eq!(result["hosts"][pin], "SHA256:new");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_file_is_never_replaced() {
    let dir = scratch();
    let path = dir.join("sessions.json");
    let store = HarborStore::open_fixture(&dir).unwrap();
    for raw in [
        b"{broken".as_slice(),
        b"[]",
        br#"{"sessions":{},"hosts":[]}"#,
    ] {
        fs::write(&path, raw).unwrap();
        assert!(store.save_folder(None, "safe", "").is_err());
        assert_eq!(fs::read(&path).unwrap(), raw);
    }
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn null_legacy_collections_accept_mutations() {
    let dir = scratch();
    fs::write(
        dir.join("sessions.json"),
        br#"{"sessions":[],"hosts":{},"folders":null,"presets":null,"favorites":null}"#,
    )
    .unwrap();
    let store = HarborStore::open_fixture(&dir).unwrap();
    assert_eq!(
        store.library().unwrap(),
        json!({"sessions":[],"folders":[],"presets":[],"favorites":{}})
    );
    store.remove_preset("missing").unwrap();
    store
        .set_favorite("fixture.invalid", 22, "user", "/", true)
        .unwrap();
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn concurrent_writes_and_duplicate_import() {
    let dir = scratch();
    let store = HarborStore::open_fixture(&dir).unwrap();
    std::thread::scope(|scope| {
        for i in 0..12 {
            let store = &store;
            scope.spawn(move || store.trust(&format!("fixture-{i}"), "SHA256:test").unwrap());
        }
    });
    assert_eq!(
        store.read().unwrap()["hosts"].as_object().unwrap().len(),
        12
    );
    let row = json!({"name":"한국어","host":"fixture.invalid","port":22,"user":"fake","group":["폴더"],"keyFile":"","needsKey":false});
    let rows = [row.clone(), row];
    assert_eq!(
        store.import_profiles(&rows, "").unwrap(),
        json!({"added":1,"duplicates":1})
    );
    assert_eq!(
        store.import_profiles(&rows, "").unwrap(),
        json!({"added":0,"duplicates":2})
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tailscale_import_reuses_the_folder_and_preserves_existing_sessions() {
    let dir = scratch();
    let store = HarborStore::open_fixture(&dir).unwrap();
    let folder = store.save_folder(None, "Tailscale", "").unwrap();
    store
        .update(|data| {
            data["folders"][0]["source"] = json!("tailscale");
            Ok(())
        })
        .unwrap();
    let custom = store
        .save_profile(&json!({
            "name": "My server", "host": "fd7a:115c:a1e0:0:0:0:0:2",
            "port": 22, "user": "test", "auth": "password", "folderId": folder
        }))
        .unwrap();
    store
        .save_profile(&json!({
            "name": "Unfiled", "host": "100.64.0.2", "port": 22,
            "user": "test", "auth": "password"
        }))
        .unwrap();
    // A raw address profile with this shape was generated by the original importer.
    store
        .import_profiles(
            &[
                json!({
                    "group": [], "name": "fd7a:115c:a1e0::3", "host": "fd7a:115c:a1e0::3",
                    "port": 22, "user": "", "keyFile": ""
                }),
                json!({
                    "group": [], "name": "100.64.0.4", "host": "100.64.0.4",
                    "port": 22, "user": "", "keyFile": ""
                }),
            ],
            &folder,
        )
        .unwrap();
    let ips = std::collections::BTreeMap::from([
        ("100.64.0.2".parse().unwrap(), "office".into()),
        ("100.64.0.4".parse().unwrap(), "workstation".into()),
    ]);
    assert_eq!(
        store.import_tailscale_peers(&ips).unwrap(),
        (folder.clone(), 1, 1)
    );
    store.save_folder(Some(&folder), "Tailnet", "").unwrap();
    let refresh = std::collections::BTreeMap::from([
        ("100.64.0.2".parse().unwrap(), "office".into()),
        ("100.64.0.3".parse().unwrap(), "lab".into()),
    ]);
    assert_eq!(
        store.import_tailscale_peers(&refresh).unwrap(),
        (folder.clone(), 1, 1)
    );
    let library = store.library().unwrap();
    assert_eq!(
        library["folders"],
        json!([{"id": folder, "name": "Tailnet", "parentId": "", "source": "tailscale", "tailscaleIpv4Only": true}])
    );
    let sessions = library["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 5);
    assert_eq!(sessions[0], custom);
    assert_eq!(sessions[1]["folderId"], "");
    assert_eq!(sessions[2]["name"], "100.64.0.4(workstation)");
    assert_eq!(sessions[3]["name"], "100.64.0.2(office)");
    assert_eq!(sessions[3]["host"], "100.64.0.2");
    assert_eq!(sessions[3]["folderId"], folder);
    assert_eq!(sessions[3]["user"], "");
    assert_eq!(sessions[3]["port"], 22);
    assert_eq!(sessions[4]["host"], "100.64.0.3");
    store.remove_folder(&folder).unwrap();
    assert_eq!(store.library().unwrap()["sessions"], json!([sessions[1]]));
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn grouping_sessions_is_atomic_and_batch_delete_keeps_other_sessions() {
    let dir = scratch();
    let store = HarborStore::open_fixture(&dir).unwrap();
    store
        .import_profiles(
            &["a", "b", "c"].map(|name| {
                json!({
                    "group": [], "name": name, "host": "fixture.invalid",
                    "port": 22, "user": "test", "keyFile": ""
                })
            }),
            "",
        )
        .unwrap();
    let before = store.library().unwrap();
    let ids = before["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(store
        .group_profiles(&[ids[0].clone(), "missing".into()], "aborted", "")
        .is_err());
    assert_eq!(store.library().unwrap(), before);
    let folder = store.group_profiles(&ids[..2], "group", "").unwrap();
    let grouped = store.library().unwrap();
    assert_eq!(grouped["sessions"][0]["folderId"], folder);
    assert_eq!(grouped["sessions"][1]["folderId"], folder);
    assert_eq!(grouped["sessions"][2]["folderId"], "");
    store.remove_profiles(&ids[..2]).unwrap();
    assert_eq!(
        store.library().unwrap()["sessions"],
        json!([before["sessions"][2]])
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn key_loss_tamper_and_stale_login_preserve_profile() {
    let dir = scratch();
    let store = HarborStore::open_fixture(&dir).unwrap();
    let mut input = json!({"name":"fixture","host":"synthetic.invalid","port":"22","user":"fixture","auth":"password","remember":true,"password":"generated-test-A"});
    let created = store.save_profile(&input).unwrap();
    let id = created["id"].as_str().unwrap();
    input["id"] = created["id"].clone();
    input["password"] = json!("generated-test-B");
    let updated = store.save_profile(&input).unwrap();
    store
        .remember_login(
            id,
            created["credentialVersion"].as_str(),
            true,
            "stale-test",
        )
        .unwrap();
    assert!(store
        .with_login(id, None, |_, p| p == "generated-test-B")
        .unwrap());
    assert_ne!(created["credentialVersion"], updated["credentialVersion"]);
    let raw = fs::read(dir.join("sessions.json")).unwrap();
    let state = dir.join("Local State");
    let good = fs::read(&state).unwrap();
    let mut damaged: Value = serde_json::from_slice(&good).unwrap();
    damaged["os_crypt"]["encrypted_key"] = json!("not a valid app key");
    fs::write(&state, serde_json::to_vec(&damaged).unwrap()).unwrap();
    assert!(store.with_login(id, None, |_, _| ()).is_err());
    assert!(store.save_profile(&input).is_err());
    assert_eq!(fs::read(dir.join("sessions.json")).unwrap(), raw);
    fs::remove_file(&state).unwrap();
    assert!(store.save_profile(&input).is_err());
    assert!(!state.exists());
    fs::write(&state, good).unwrap();
    assert!(store
        .with_login(id, None, |_, p| p == "generated-test-B")
        .unwrap());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "launched by the released 1.5.1 compatibility harness"]
fn legacy_roundtrip_fixture() {
    let dir = PathBuf::from(std::env::var_os("HARBOR_FIXTURE_DIR").unwrap());
    let store = HarborStore::open_fixture(&dir).unwrap();
    let id = std::env::var("HARBOR_FIXTURE_ID").unwrap();
    let before = std::env::var("HARBOR_FIXTURE_BEFORE").unwrap();
    let after = std::env::var("HARBOR_FIXTURE_AFTER").unwrap();
    let raw = store.read().unwrap();
    let prior = raw["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap();
    assert_eq!(prior["host"], "127.0.0.1");
    let correct = store
        .with_login(&id, None, |_, actual| actual == before)
        .unwrap();
    assert!(correct, "old portable credential was unreadable");
    let mut input = prior.clone();
    input.as_object_mut().unwrap().remove("secret");
    input["remember"] = Value::Bool(true);
    input["password"] = Value::String(after.clone());
    let saved = store.save_profile(&input).unwrap();
    assert_eq!(saved["remembered"], true);
    assert!(saved.get("secret").is_none());
    assert!(store
        .with_login(&id, None, |_, actual| actual == after)
        .unwrap());
    let updated = store.read().unwrap();
    for key in ["folders", "hosts", "favorites", "presets"] {
        assert_eq!(raw[key], updated[key]);
    }
    assert_eq!(raw["sessions"][0]["id"], updated["sessions"][0]["id"]);
}

#[test]
#[ignore = "launched by the fresh-profile compatibility harness"]
fn fresh_native_fixture() {
    let dir = PathBuf::from(std::env::var_os("HARBOR_FIXTURE_DIR").unwrap());
    assert!(!dir.join("Local State").exists());
    let store = HarborStore::open_fixture(&dir).unwrap();
    let folder = store.save_folder(None, "합성 폴더", "").unwrap();
    let port = std::env::var("HARBOR_FIXTURE_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let key = std::env::var("HARBOR_FIXTURE_KEYFILE").unwrap();
    let password = std::env::var("HARBOR_FIXTURE_AFTER").unwrap();
    let profile=store.save_profile(&json!({"name":"portable-fixture","host":"127.0.0.1","port":port,"user":"fixture",
        "auth":if key.is_empty(){"password"}else{"key"},"keyFile":key,"folderId":folder,"password":password,"remember":true})).unwrap();
    assert!(profile.get("secret").is_none());
    store
        .set_favorite("127.0.0.1", port, "fixture", "/fixture", true)
        .unwrap();
    store
        .save_preset(
            "fixture preset",
            &json!([{"tabs":[{"profileId":profile["id"]}]}]),
        )
        .unwrap();
}
