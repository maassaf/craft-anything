//! A website pin owns one loopback origin, including while it is stopped. The pin keeps its
//! address; the configuration keeps the allocated ports so another pin cannot inherit its
//! browser storage. Removing a pin releases its listener, not that historical reservation.

use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::{fs, serve};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

const VERSION: u32 = 1;
const ADDRESS_FILE: &str = "site-address.json";
const MAX_RECORD: u64 = 8 << 20;
const LOCK_WAIT: Duration = Duration::from_millis(250);
const PORT_ATTEMPTS: usize = 256;

#[derive(Serialize, Deserialize)]
struct Address {
    version: u32,
    port: u16,
    owner: String,
}

#[derive(Serialize, Deserialize)]
struct Ports {
    version: u32,
    owners: BTreeMap<u16, String>,
}

impl Default for Ports {
    fn default() -> Self {
        Self { version: VERSION, owners: BTreeMap::new() }
    }
}

/// The listener is closed before its lease is released, so another session cannot race its
/// shutdown. The lock file stays outside the deletable pin folder.
pub(super) struct Served {
    pub server: serve::StaticServer,
    _lease: File,
}

fn bad_record(path: &Path, why: impl std::fmt::Display) -> ToolError {
    ToolError::invalid(format!("The saved pinned-website address in {} cannot be read: {why}", path.display()))
        .with_remediation("Keep the saved file and update Craft Anything or repair it before opening the pin again; its address has not been changed.")
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, ToolError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ToolError::io(path.display(), error)),
        Ok(metadata) if !metadata.is_file() => return Err(bad_record(path, "not a regular file")),
        Ok(_) => {}
    }
    let bytes = fs::read_file_capped(path, MAX_RECORD)?;
    let mut document: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| bad_record(path, error))?;
    let version = document
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad_record(path, "the version must be a whole number"))?;
    crate::versioned::upgrade(&mut document, version, VERSION, &[]).map_err(|error| bad_record(path, error))?;
    serde_json::from_value(document).map(Some).map_err(|error| bad_record(path, error))
}

fn save<T: Serialize>(path: &Path, record: &T) -> Result<(), ToolError> {
    let bytes = serde_json::to_vec(record).map_err(|error| ToolError::internal(error.to_string()))?;
    fs::write_atomic_private(path, &bytes)
}

fn valid_owner(owner: &str) -> bool {
    owner.len() == 64 && owner.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn lock(path: &Path) -> Result<File, ToolError> {
    let file = fs::open_lock_file(path, true)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => std::thread::sleep(Duration::from_millis(5)),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another session is using this pinned website or assigning a pinned-website address.")
                    .with_remediation("Stop the pin in the other session, or wait for its current operation to finish, then try again."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
}

pub(super) fn lease(pin_dir: &Path) -> Result<File, ToolError> {
    let parent = pin_dir.parent().ok_or_else(|| ToolError::internal("a pin must have a parent folder"))?;
    let locks = parent.join(".site-locks");
    match std::fs::create_dir(&locks) {
        Ok(()) => fs::set_private_dir(&locks)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(ToolError::io(locks.display(), error)),
    }
    let name = pin_dir.file_name().ok_or_else(|| ToolError::internal("a pin must have a folder name"))?;
    let mut name = name.to_os_string();
    name.push(".lock");
    lock(&locks.join(name))
}

fn available(ports: &Ports) -> Result<TcpListener, ToolError> {
    for _ in 0..PORT_ATTEMPTS {
        let listener = serve::bind_loopback(0).map_err(|error| ToolError::io("the pinned website's loopback address", error))?;
        let port = listener.local_addr().map_err(|error| ToolError::io("the pinned website's loopback address", error))?.port();
        if !ports.owners.contains_key(&port) {
            return Ok(listener);
        }
        // Binding port zero lets the OS avoid its excluded ranges. A stopped pin's port is
        // available to the OS but still belongs to that pin, so ask for another.
    }
    Err(ToolError::new(ErrorCode::OverLimit, "Couldn't find a free loopback port that has not been assigned to another pinned website.")
        .with_remediation("Close other local servers and try again. Existing pins keep their saved addresses."))
}

pub(super) fn open(pin_dir: &Path, directory: &Path, config: &Path) -> Result<Served, ToolError> {
    let lease = lease(pin_dir)?;
    // Do not recreate a pin removed before its lease was acquired.
    std::fs::metadata(pin_dir.join(super::PIN_FILE)).map_err(|error| ToolError::io(pin_dir.display(), error))?;
    let directory = std::fs::canonicalize(directory).map_err(|error| ToolError::io(directory.display(), error))?;
    if !directory.is_dir() {
        return Err(ToolError::invalid("The pinned website's copy is not a folder."));
    }
    let address_path = pin_dir.join(ADDRESS_FILE);
    let saved: Option<Address> = read(&address_path)?;
    if saved.as_ref().is_some_and(|address| address.port == 0 || !valid_owner(&address.owner)) {
        return Err(bad_record(&address_path, "invalid port or owner"));
    }
    let registry = config.join("pin-sites");
    std::fs::create_dir_all(&registry).map_err(|error| ToolError::io(registry.display(), error))?;
    fs::set_private_dir(&registry)?;
    let _allocation = lock(&registry.join("ports.lock"))?;
    let ports_path = registry.join("ports.json");
    let mut ports: Ports = read(&ports_path)?.unwrap_or_default();
    if ports.owners.iter().any(|(port, owner)| *port == 0 || !valid_owner(owner)) {
        return Err(bad_record(&ports_path, "invalid port or owner"));
    }
    let listener = match &saved {
        Some(address) => {
            if ports.owners.get(&address.port).is_some_and(|owner| *owner != address.owner) {
                return Err(ToolError::new(ErrorCode::BadSettings, "This pinned website's saved address is reserved for a different pin.")
                    .with_remediation("Use the configuration that opened this pin. Its saved address has not been changed."));
            }
            serve::bind_loopback(address.port).map_err(|error| {
                ToolError::new(ErrorCode::ProgramFailed, format!("The pinned website's address http://127.0.0.1:{}/ is unavailable: {error}", address.port))
                    .with_remediation(
                        "Close the program using that port, or wait for its connections to close, then try again. The pin keeps its saved address.",
                    )
            })?
        }
        None => available(&ports)?,
    };
    let port = listener.local_addr().map_err(|error| ToolError::io("the pinned website's loopback address", error))?.port();
    let fresh = saved.is_none();
    let address = saved.unwrap_or_else(|| Address {
        version: VERSION,
        port,
        owner: hex::encode(Sha256::digest(format!("{}|{port}|{}", super::key(pin_dir), ports.owners.len()).as_bytes())),
    });
    let added = !ports.owners.contains_key(&port);
    if added {
        ports.owners.insert(port, address.owner.clone());
        save(&ports_path, &ports)?;
    }
    if fresh && let Err(mut error) = save(&address_path, &address) {
        // No server has started. Roll back the unused allocation while still holding its lock.
        // If rollback itself fails, retaining the reservation is safer than handing it on.
        if added {
            ports.owners.remove(&port);
            if let Err(rollback) = save(&ports_path, &ports) {
                error.message.push_str(&format!(" Its unused port reservation was kept because it could not be removed: {}", rollback.message));
            }
        }
        return Err(error);
    }
    let server = serve::serve_listener(&directory, listener).map_err(|error| ToolError::io(directory.display(), error))?;
    Ok(Served { server, _lease: lease })
}
