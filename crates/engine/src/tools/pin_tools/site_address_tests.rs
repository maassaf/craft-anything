//! Website pin fixtures are our own inline HTML, served through the registered tools.

use super::*;
use crate::workspace::TargetRef;
use crate::{CallOptions, Caller, Consent, Engine, Session};

fn call(engine: &Engine, id: &str, params: Value) -> Result<Value, ToolError> {
    engine.call(id, params, CallOptions::new(Caller::Cli).with_consent(Consent::Granted)).map(|out| out.to_json()["result"].clone())
}

fn engine(config: &Path) -> Engine {
    let mut session = Session::isolated(config);
    session.settings.engines.only_configured = true;
    session.cargo_env = Some(crate::outputs::CargoEnv::default());
    Engine::new(session)
}

fn website(root: &Path) -> Workspace {
    let ws = Workspace::create(root, "Site", "a page", TargetRef::None).unwrap();
    std::fs::create_dir_all(ws.app_dir().join("dist")).unwrap();
    std::fs::write(ws.app_dir().join("dist/index.html"), "our pinned page").unwrap();
    ws
}

fn create(engine: &Engine, ws: &Workspace) -> Value {
    call(engine, "project_pin_create", json!({"project": ws.root})).unwrap()["pin"]["id"].clone()
}

fn open(engine: &Engine, ws: &Workspace, pin: &Value) -> Result<Value, ToolError> {
    call(engine, "project_pin_open", json!({"project": ws.root, "pin": pin}))
}

fn stop(engine: &Engine, ws: &Workspace, pin: &Value) {
    assert_eq!(call(engine, "project_pin_stop", json!({"project": ws.root, "pin": pin})).unwrap()["stopped"], 1);
}

#[test]
fn a_pinned_website_keeps_its_address_after_stop_rename_and_a_new_session() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let ws = website(temp.path());
    let first = engine(&config);
    let pin = create(&first, &ws);
    let url = open(&first, &ws, &pin).unwrap()["url"].as_str().unwrap().to_owned();
    // Unix additionally promises immediate reuse after real HTTP requests. Other platforms
    // may need their connections to close; they still verify the address across every reopen.
    #[cfg(unix)]
    assert!(super::tests::fetch(&url).ends_with("our pinned page"));
    stop(&first, &ws, &pin);
    drop(first);

    let next = engine(&config);
    call(&next, "project_pin_rename", json!({"project": ws.root, "pin": pin, "name": "Kept page"})).unwrap();
    let reopened = open(&next, &ws, &pin).unwrap();
    assert_eq!(reopened["url"], url, "the browser sees the same origin after a new session");
    #[cfg(unix)]
    assert!(super::tests::fetch(&url).ends_with("our pinned page"));
    stop(&next, &ws, &pin);
    assert_eq!(open(&next, &ws, &pin).unwrap()["url"], url, "stop and reopen also keep it");
    assert!(super::tests::fetch(&url).ends_with("our pinned page"));
}

#[test]
fn an_occupied_pinned_website_address_is_not_silently_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let e = engine(&temp.path().join("settings"));
    let ws = website(temp.path());
    let pin = create(&e, &ws);
    let url = open(&e, &ws, &pin).unwrap()["url"].as_str().unwrap().to_owned();
    stop(&e, &ws, &pin);
    let occupied = std::net::TcpListener::bind(url.trim_start_matches("http://").trim_end_matches('/')).unwrap();
    let error = open(&e, &ws, &pin).unwrap_err();
    assert!(error.message.contains("address") || error.message.contains("port"), "{error:?}");
    assert!(!call(&e, "project_pins_list", json!({"project": ws.root})).unwrap()["pins"][0]["running"].as_bool().unwrap());
    drop(occupied);
    assert_eq!(open(&e, &ws, &pin).unwrap()["url"], url, "the saved address survives the conflict");
}

#[test]
fn a_stopped_pins_address_is_not_given_to_another_pin() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let ws = website(temp.path());
    let first = engine(&config);
    let one = create(&first, &ws);
    let first_url = open(&first, &ws, &one).unwrap()["url"].clone();
    stop(&first, &ws, &one);
    drop(first);

    let next = engine(&config);
    let two = create(&next, &ws);
    let second_url = open(&next, &ws, &two).unwrap()["url"].clone();
    assert_ne!(first_url, second_url, "a stopped pin still owns its origin");
    assert_eq!(open(&next, &ws, &one).unwrap()["url"], first_url);
}

#[test]
fn concurrent_sessions_do_not_publish_two_addresses_for_one_pin() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let ws = website(temp.path());
    let one = Arc::new(engine(&config));
    let two = Arc::new(engine(&config));
    let pin = create(&one, &ws);
    let ready = Arc::new(std::sync::Barrier::new(2));
    let first = one.clone();
    let project = ws.root.clone();
    let id = pin.clone();
    let barrier = ready.clone();
    let worker = std::thread::spawn(move || {
        barrier.wait();
        call(&first, "project_pin_open", json!({"project": project, "pin": id}))
    });
    ready.wait();
    let a = open(&two, &ws, &pin);
    let b = worker.join().unwrap();
    assert_ne!(a.is_ok(), b.is_ok(), "one session serves the pin; the other reports it is busy: {a:?}, {b:?}");
    let url = a.as_ref().or(b.as_ref()).unwrap()["url"].as_str().unwrap();
    assert!(super::tests::fetch(url).ends_with("our pinned page"));
}

#[test]
fn a_newer_address_record_is_kept_instead_of_assigning_another_origin() {
    let temp = tempfile::tempdir().unwrap();
    let e = engine(&temp.path().join("settings"));
    let ws = website(temp.path());
    let id = create(&e, &ws);
    let pin = pins::get(&ws, id.as_u64().unwrap() as u32).unwrap();
    let path = pin.dir(&ws).join("site-address.json");
    let newer = br#"{"version":99,"port":54321,"future":"keep me"}"#;
    std::fs::write(&path, newer).unwrap();
    assert!(open(&e, &ws, &id).is_err(), "an unknown address format cannot be discarded");
    assert_eq!(std::fs::read(path).unwrap(), newer);
    assert_eq!(call(&e, "project_pins_list", json!({"project": ws.root})).unwrap()["pins"][0]["running"], false);
}

#[test]
fn a_damaged_port_registry_cannot_forget_stopped_pins() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let e = engine(&config);
    let ws = website(temp.path());
    let id = create(&e, &ws);
    std::fs::create_dir_all(config.join("pin-sites")).unwrap();
    let path = config.join("pin-sites/ports.json");
    let damaged = b"{\"version\":1,\"owners\":";
    std::fs::write(&path, damaged).unwrap();
    assert!(open(&e, &ws, &id).is_err(), "a damaged registry is not an empty registry");
    assert_eq!(std::fs::read(path).unwrap(), damaged);
    assert!(!pins::get(&ws, id.as_u64().unwrap() as u32).unwrap().dir(&ws).join("site-address.json").exists());
}

#[cfg(unix)]
#[test]
fn an_address_that_cannot_be_saved_does_not_start_serving_or_consume_a_port() {
    use std::os::unix::fs::PermissionsExt as _;

    struct Restore(std::path::PathBuf, std::fs::Permissions);
    impl Drop for Restore {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let e = engine(&config);
    let ws = website(temp.path());
    let id = create(&e, &ws);
    let pin = pins::get(&ws, id.as_u64().unwrap() as u32).unwrap();
    let folder = pin.dir(&ws);
    let restore = Restore(folder.clone(), std::fs::metadata(&folder).unwrap().permissions());
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = open(&e, &ws, &id);
    drop(restore);
    assert!(result.is_err(), "a pin whose address cannot be saved is not served: {result:?}");
    assert!(!folder.join("site-address.json").exists());
    assert_eq!(call(&e, "project_pins_list", json!({"project": ws.root})).unwrap()["pins"][0]["running"], false);
    let record: Value = serde_json::from_slice(&std::fs::read(config.join("pin-sites/ports.json")).unwrap()).unwrap();
    assert!(record["owners"].as_object().unwrap().is_empty(), "the unused allocation was rolled back");
    let url = open(&e, &ws, &id).unwrap()["url"].as_str().unwrap().to_owned();
    assert!(super::tests::fetch(&url).ends_with("our pinned page"));
}

#[test]
fn deleting_a_pin_waits_for_its_other_session_and_releases_its_listener() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let first = engine(&config);
    let other = engine(&config);
    let ws = website(temp.path());
    let id = create(&first, &ws);
    let url = open(&first, &ws, &id).unwrap()["url"].as_str().unwrap().to_owned();
    let address: std::net::SocketAddr = url.trim_start_matches("http://").trim_end_matches('/').parse().unwrap();
    let registry = std::fs::read(config.join("pin-sites/ports.json")).unwrap();

    assert!(call(&other, "project_pin_delete", json!({"project": ws.root, "pin": id, "confirm": true})).is_err());
    assert!(super::tests::fetch(&url).ends_with("our pinned page"), "another session cannot delete the live pin's files");
    stop(&first, &ws, &id);
    call(&other, "project_pin_delete", json!({"project": ws.root, "pin": id, "confirm": true})).unwrap();
    // The history belongs to the browser origin, even after the pin itself is gone.
    assert_eq!(std::fs::read(config.join("pin-sites/ports.json")).unwrap(), registry);
    assert!(std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(1)).is_err(), "the old listener is closed");
    #[cfg(unix)]
    {
        let listener = craft_anything_platform::serve::bind_loopback(address.port()).unwrap();
        drop(listener);
    }
    let replacement = create(&other, &ws);
    assert_ne!(open(&other, &ws, &replacement).unwrap()["url"], url);
}

#[test]
fn a_new_pin_never_reuses_a_port_from_retained_history() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("settings");
    let e = engine(&config);
    let ws = website(temp.path());
    let id = create(&e, &ws);
    // Every possible OS choice belongs to an older pin. This makes the ownership check
    // deterministic instead of hoping port zero happens to choose one particular old port.
    let owners: std::collections::BTreeMap<u16, String> = (1..=u16::MAX).map(|port| (port, format!("{port:064x}"))).collect();
    let history = serde_json::to_vec(&json!({"version": 1, "owners": owners})).unwrap();
    std::fs::create_dir_all(config.join("pin-sites")).unwrap();
    let path = config.join("pin-sites/ports.json");
    std::fs::write(&path, &history).unwrap();

    assert_eq!(open(&e, &ws, &id).unwrap_err().code, ErrorCode::OverLimit);
    assert_eq!(std::fs::read(path).unwrap(), history, "exhaustion does not discard older origins");
    assert_eq!(call(&e, "project_pins_list", json!({"project": ws.root})).unwrap()["pins"][0]["running"], false);
    assert!(!pins::get(&ws, id.as_u64().unwrap() as u32).unwrap().dir(&ws).join("site-address.json").exists());
}
