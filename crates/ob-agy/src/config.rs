//! User settings stored next to the profile index. `minRemaining` is the reserve
//! an account must keep before auto-switch uses it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DEFAULT_MIN_REMAINING: f64 = 5.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub min_remaining: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_remaining: DEFAULT_MIN_REMAINING,
        }
    }
}

fn valid_percent(value: f64) -> bool {
    value.is_finite() && (0.0..=100.0).contains(&value)
}

pub fn load_config(vault_dir: &Path) -> Config {
    let path = vault_dir.join("config.json");
    let parsed = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    parsed
        .and_then(|value| {
            value
                .get("minRemaining")
                .and_then(serde_json::Value::as_f64)
        })
        .filter(|value| valid_percent(*value))
        .map(|min_remaining| Config { min_remaining })
        .unwrap_or_default()
}

pub fn save_config(vault_dir: &Path, config: Config) -> Result<()> {
    crate::vault::create_private_dir_public(vault_dir);
    let data = format!(
        "{}\n",
        serde_json::to_string_pretty(&config).map_err(|err| Error::internal(err.to_string()))?
    );
    let path = vault_dir.join("config.json");
    write_private(path.as_path(), data.as_bytes())?;
    Ok(())
}

pub fn parse_min_remaining(raw: &str) -> Result<f64> {
    let trimmed = raw.trim();
    let number = trimmed.strip_suffix('%').unwrap_or(trimmed);
    let value: f64 = if number.trim().is_empty() {
        0.0
    } else {
        number.trim().parse().map_err(|_| min_error())?
    };
    if !value.is_finite() || !(0.0..=100.0).contains(&value) {
        return Err(min_error());
    }
    Ok((value * 10.0).round() / 10.0)
}

fn min_error() -> Error {
    Error::user("min: expected a percentage between 0 and 100 (for example `agyp min 5`)")
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|err| Error::internal(format!("cannot write {}: {err}", path.display())))?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_percentages_and_rounds_to_one_decimal() {
        assert_eq!(parse_min_remaining("12.5%").expect("percent"), 12.5);
        assert_eq!(parse_min_remaining(" 5 ").expect("spaces"), 5.0);
        assert!(parse_min_remaining("150").is_err());
        assert!(parse_min_remaining("abc").is_err());
    }
}
