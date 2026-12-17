//! Web management dashboard & LinkSave cloud-save configuration skeleton.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebConfig {
    pub enabled: bool,
    pub bind_addr: String,
    pub port: u16,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_addr: "0.0.0.0".into(),
            port: 8080,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudSyncProvider {
    Disabled,
    LinkSave,
    WebDav,
}

impl Default for CloudSyncProvider {
    fn default() -> Self {
        Self::Disabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CloudSyncConfig {
    pub provider: CloudSyncProvider,
    pub endpoint: String,
    pub auto_pull_before_launch: bool,
    pub auto_push_after_exit: bool,
}

impl WebConfig {
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_web_config_json() {
        let cfg = WebConfig::default();
        let json = cfg.to_json_pretty().expect("serialize");
        let parsed: WebConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(cfg, parsed);
    }
}
