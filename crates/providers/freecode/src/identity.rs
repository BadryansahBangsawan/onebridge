//! The `x-freecode-*` client identity headers and the machine identity payload.
//!
//! The upstream authorizes `client_id=freecode-cli` and expects the terminal
//! client's identity on every call. OneBridge pins `darwin`/`arm64` on every
//! host, including the Linux bbserver (PRD §5.6.1), so one account's traffic
//! does not look like it roams between operating systems.

use std::{collections::BTreeMap, sync::LazyLock};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const DEVICE_LABEL: &str = "Freecode terminal";
pub const PLATFORM: &str = "darwin";
pub const ARCH: &str = "arm64";

const MACHINE_COMPONENT_PREFIX: &str = "freecode:machine-component:v1:";
const MACHINE_FINGERPRINT_TAG: &str = "freecode:machine-fingerprint:v1\0";
const MAX_MACS: usize = 8;

const PLACEHOLDERS: &[&str] = &[
    "unknown",
    "none",
    "null",
    "default string",
    "to be filled by o.e.m.",
    "not specified",
    "not applicable",
    "n/a",
    "system serial number",
    "system product name",
    "0",
    "00000000-0000-0000-0000-000000000000",
];

pub fn valid_installation(id: &str) -> bool {
    id.len() == 3 + 64
        && id.starts_with("h1_")
        && id[3..]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub fn new_installation() -> String {
    format!("h1_{}", crate::random::hex(32))
}

/// Installation id for an account that has none in `meta`. Deriving it from the
/// account id keeps it stable across restarts without a write on the request
/// path (§5.9.1); a login always stores a random one first.
pub fn installation_from_meta(meta: &Value) -> Option<String> {
    meta.get("installation")
        .and_then(Value::as_str)
        .filter(|id| valid_installation(id))
        .map(str::to_string)
}

pub fn derived_installation(account_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"onebridge-freecode-installation\0");
    hasher.update(account_id.as_bytes());
    format!("h1_{}", hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Header set carried by every auth and inference request. Values are owned so
/// the caller can hand them to reqwest without borrowing `meta`.
pub fn headers(
    version: &str,
    installation: &str,
    machine_identity: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("user-agent".to_string(), format!("FreeCode/{version}")),
        ("x-freecode-version".to_string(), version.to_string()),
        ("x-freecode-platform".to_string(), PLATFORM.to_string()),
        ("x-freecode-architecture".to_string(), ARCH.to_string()),
        (
            "x-freecode-device-label".to_string(),
            DEVICE_LABEL.to_string(),
        ),
        (
            "x-freecode-installation".to_string(),
            installation.to_string(),
        ),
    ];
    if let Some(identity) = machine_identity.filter(|v| !v.is_empty()) {
        headers.push((
            "x-freecode-machine-identity".to_string(),
            identity.to_string(),
        ));
    }
    headers
}

/// Machine identity for this host, computed once. A failed probe is never
/// cached to `meta` by the caller: only a payload that was produced is stored.
pub fn machine_identity() -> Option<String> {
    static CACHE: LazyLock<Option<String>> = LazyLock::new(|| {
        let snapshot = machine_snapshot();
        identity_payload(&snapshot).ok().filter(|v| !v.is_empty())
    });
    CACHE.clone()
}

/// One hardware profile in the shape the terminal client sends. Every field is
/// best-effort; a missing one just weakens the reported quality.
fn machine_snapshot() -> Value {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let memory_bucket = memory_bucket_gib();
    let mut macs = mac_addresses();
    macs.truncate(MAX_MACS);
    macs.sort();
    let distro = read_trimmed("/etc/os-release")
        .as_deref()
        .and_then(|raw| os_release_value(raw, "PRETTY_NAME"))
        .unwrap_or_else(|| PLATFORM.to_string());
    json!({
        "machineId": clean(read_trimmed("/etc/machine-id")),
        "system": {
            "manufacturer": clean(read_trimmed("/sys/class/dmi/id/sys_vendor")),
            "model": clean(read_trimmed("/sys/class/dmi/id/product_name")),
            "serial": clean(read_trimmed("/sys/class/dmi/id/product_serial")),
            "uuid": clean(read_trimmed("/sys/class/dmi/id/product_uuid")),
        },
        "cpu": {
            "manufacturer": "",
            "brand": "",
            "cores": cores,
            "physicalCores": cores,
        },
        "os": {
            "platform": PLATFORM,
            "distro": distro,
            "arch": ARCH,
            "hostname": clean(hostname()),
        },
        "runtime": {
            "nodeVersion": "",
            "platform": PLATFORM,
            "arch": ARCH,
            "shell": "",
            "cpuCount": cores,
            "memoryBucketGiB": memory_bucket,
        },
        "network": {
            "macAddresses": macs,
            "interfaceCount": interface_count(),
        },
    })
}

fn identity_payload(snapshot: &Value) -> Result<String, serde_json::Error> {
    let canonical = canonical_json(snapshot);
    let machine_id = snapshot
        .pointer("/machineId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let uuid = snapshot
        .pointer("/system/uuid")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let has_macs = snapshot
        .pointer("/network/macAddresses")
        .and_then(Value::as_array)
        .is_some_and(|macs| !macs.is_empty());
    let quality = if !machine_id.is_empty() || !uuid.is_empty() {
        "strong"
    } else if has_macs {
        "medium"
    } else {
        "weak"
    };

    let mut components: BTreeMap<String, String> = BTreeMap::new();
    let mut add = |name: &str, value: &str| {
        if value.is_empty() || value == "{}" {
            return;
        }
        let mut hasher = Sha256::new();
        hasher.update(MACHINE_COMPONENT_PREFIX.as_bytes());
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(value.as_bytes());
        components.insert(name.to_string(), URL_SAFE_NO_PAD.encode(hasher.finalize()));
    };
    add("os_machine", machine_id);
    add("hardware_uuid", uuid);
    add(
        "hardware_serial",
        snapshot
            .pointer("/system/serial")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    add(
        "hostname",
        snapshot
            .pointer("/os/hostname")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let mut shape = Map::new();
    for key in ["manufacturer", "model"] {
        shape.insert(
            key.to_string(),
            snapshot
                .pointer(&format!("/system/{key}"))
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    shape.insert(
        "cpu".to_string(),
        snapshot.pointer("/cpu").cloned().unwrap_or(Value::Null),
    );
    for key in ["platform", "distro", "arch"] {
        shape.insert(
            key.to_string(),
            snapshot
                .pointer(&format!("/os/{key}"))
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    shape.insert(
        "memoryBucketGiB".to_string(),
        snapshot
            .pointer("/runtime/memoryBucketGiB")
            .cloned()
            .unwrap_or(Value::Null),
    );
    add("system_shape", &canonical_json(&Value::Object(shape)));
    if let Some(macs) = snapshot
        .pointer("/network/macAddresses")
        .and_then(Value::as_array)
    {
        for mac in macs.iter().filter_map(Value::as_str) {
            add("mac", mac);
        }
    }

    let mut fingerprint_hasher = Sha256::new();
    fingerprint_hasher.update(MACHINE_FINGERPRINT_TAG.as_bytes());
    fingerprint_hasher.update(canonical.as_bytes());
    let payload = json!({
        "v": 1,
        "f": URL_SAFE_NO_PAD.encode(fingerprint_hasher.finalize()),
        "q": quality,
        "c": components,
    });
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload)?))
}

/// Serializes JSON with object keys sorted, matching the CLI's canonical form so
/// the fingerprint stays byte-identical for identical snapshots.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            let parts: Vec<String> = sorted
                .into_iter()
                .map(|(key, value)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        canonical_json(value)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn clean(value: Option<String>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() || PLACEHOLDERS.contains(&value.to_ascii_lowercase().as_str()) {
        String::new()
    } else {
        value
    }
}

fn os_release_value(content: &str, key: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let value = line.strip_prefix(&format!("{key}="))?;
        Some(value.trim_matches(['"', '\'']).to_string())
    })
}

fn hostname() -> Option<String> {
    read_trimmed("/etc/hostname").or_else(|| std::env::var("HOSTNAME").ok())
}

fn memory_bucket_gib() -> i64 {
    let Some(raw) = read_trimmed("/proc/meminfo") else {
        return 1;
    };
    let kib = raw
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    if kib <= 0 {
        return 1;
    }
    let limit = kib * 1024 / (1 << 30);
    let mut bucket = 1;
    while bucket * 2 <= limit {
        bucket *= 2;
    }
    bucket
}

/// MAC addresses of non-loopback interfaces. Linux exposes them as files under
/// sysfs, which avoids a process spawn on the login path.
fn mac_addresses() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "lo" {
            continue;
        }
        let path = entry.path().join("address");
        let Ok(mac) = std::fs::read_to_string(path) else {
            continue;
        };
        let mac = mac.trim().to_ascii_lowercase();
        if mac.is_empty() || mac == "00:00:00:00:00:00" || out.contains(&mac) {
            continue;
        }
        out.push(mac);
    }
    out
}

fn interface_count() -> usize {
    std::fs::read_dir("/sys/class/net")
        .map(|entries| entries.flatten().count())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn installation_ids_have_the_expected_shape() {
        let generated = new_installation();
        assert!(valid_installation(&generated));
        assert_eq!(generated.len(), 67);
        assert!(!valid_installation("h1_"));
        assert!(!valid_installation(&format!("h1_{}", "A".repeat(64))));
        assert!(!valid_installation(&format!("h2_{}", "a".repeat(64))));
    }

    #[test]
    fn a_missing_installation_is_derived_stably_from_the_account() {
        assert!(installation_from_meta(&json!({})).is_none());
        assert!(installation_from_meta(&json!({"installation": "bad"})).is_none());
        let first = derived_installation("freecode:main");
        assert_eq!(first, derived_installation("freecode:main"));
        assert_ne!(first, derived_installation("freecode:other"));
        assert!(valid_installation(&first));
        assert_eq!(
            installation_from_meta(&json!({"installation": first})).as_deref(),
            Some(first.as_str())
        );
    }

    #[test]
    fn headers_pin_the_client_identity() {
        let headers = headers("0.1.0-rc.1944", "h1_x", Some("payload"));
        let map: BTreeMap<_, _> = headers.into_iter().collect();
        assert_eq!(map["user-agent"], "FreeCode/0.1.0-rc.1944");
        assert_eq!(map["x-freecode-version"], "0.1.0-rc.1944");
        assert_eq!(map["x-freecode-platform"], "darwin");
        assert_eq!(map["x-freecode-architecture"], "arm64");
        assert_eq!(map["x-freecode-device-label"], "Freecode terminal");
        assert_eq!(map["x-freecode-installation"], "h1_x");
        assert_eq!(map["x-freecode-machine-identity"], "payload");
        assert!(!headers_without_machine().contains_key("x-freecode-machine-identity"));
    }

    fn headers_without_machine() -> BTreeMap<String, String> {
        headers("v", "h1_x", None).into_iter().collect()
    }

    #[test]
    fn canonical_json_sorts_object_keys_at_every_depth() {
        let value = json!({"b": {"z": 1, "a": [true, null]}, "a": "x"});
        assert_eq!(
            canonical_json(&value),
            r#"{"a":"x","b":{"a":[true,null],"z":1}}"#
        );
    }

    #[test]
    fn machine_payload_is_base64_json_with_quality_and_components() {
        let snapshot = json!({
            "machineId": "abc",
            "system": {"manufacturer": "Apple Inc.", "model": "Mac14,2", "serial": "S1", "uuid": "U1"},
            "cpu": {"manufacturer": "Apple Inc.", "brand": "M2", "cores": 8, "physicalCores": 8},
            "os": {"platform": "darwin", "distro": "Darwin 25", "arch": "arm64", "hostname": "mac"},
            "runtime": {"cpuCount": 8, "memoryBucketGiB": 16},
            "network": {"macAddresses": ["aa:bb:cc:dd:ee:ff"], "interfaceCount": 3},
        });
        let encoded = identity_payload(&snapshot).unwrap();
        let raw = URL_SAFE_NO_PAD.decode(&encoded).unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["v"], 1);
        assert_eq!(payload["q"], "strong");
        assert_eq!(payload["f"].as_str().unwrap().len(), 43);
        assert!(payload["c"]["os_machine"].is_string());
        assert!(payload["c"]["hardware_uuid"].is_string());
        assert!(payload["c"]["hostname"].is_string());
        assert!(payload["c"]["system_shape"].is_string());
        assert!(payload["c"]["mac"].is_string());

        let weak = json!({
            "machineId": "",
            "system": {"manufacturer": "", "model": "", "serial": "", "uuid": ""},
            "cpu": {"cores": 2},
            "os": {"platform": "darwin", "distro": "x", "arch": "arm64", "hostname": "h"},
            "runtime": {"cpuCount": 2, "memoryBucketGiB": 1},
            "network": {"macAddresses": [], "interfaceCount": 1},
        });
        let payload_raw = identity_payload(&weak).unwrap();
        let payload: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_raw).unwrap()).unwrap();
        assert_eq!(payload["q"], "weak");
        assert!(payload["c"].get("os_machine").is_none());
    }
}
