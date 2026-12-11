// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::OpaqueConfig;
use crate::infrastructure::{KafkaConfig, hsm_wrapper::Pkcs11Config};
use config::{Config, ConfigError, Environment};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    // Two-key PEM config: explicit separate JWS and JWE keys.
    // Takes precedence over SERVER_PRIVATE_KEY when set.
    pub server_jws_private_key: Option<String>,
    pub server_jwe_private_key: Option<String>,
    // Legacy single-key PEM config (used when server_jws_private_key is absent).
    pub server_private_key: Option<String>,
    /// Legacy separate JWE key; prefer SERVER_JWE_PRIVATE_KEY in new deployments.
    pub server_encryption_key: Option<String>,
    pub opaque_server_setup: Option<String>,
    pub opaque_server_identifier: String,

    // HSM key derivation (used when present, supersedes PEM config)
    pub hsm_root_key_label: Option<String>,
    pub jws_domain_separator: Option<String>,
    pub jwe_domain_separator: Option<String>,
    pub opaque_domain_separator: Option<String>,

    pub opaque_context: String,

    pub pkcs11_lib: String,
    pub pkcs11_slot_token_label: String,
    pub pkcs11_so_pin: Option<String>,
    pub pkcs11_user_pin: Option<String>,
    pub pkcs11_wrap_key_alias: String,
    /// Label used for ephemeral EC key pairs generated in the HSM (PKCS#11 session objects).
    pub hsm_key_label: String,
    /// bootstrap servers, comma separated list
    /// <https://github.com/confluentinc/librdkafka/blob/master/CONFIGURATION.md>
    pub kafka_bootstrap_servers: String,

    /// <https://github.com/confluentinc/librdkafka/blob/master/CONFIGURATION.md>
    pub kafka_broker_address_family: String,
    pub kafka_group_id: String,
    pub kafka_group_instance_id: String,
    /// Worker threads per pod executing HSM requests. Requests for one
    /// device always run on the same thread (see `Dispatcher`).
    pub hsm_worker_tasks_request: usize,
    pub hsm_worker_tasks_state_init: usize,
    /// Bounded queue depth per worker thread.
    pub hsm_worker_queue_depth_request: usize,
    pub hsm_worker_queue_depth_state_init: usize,
    /// `linger.ms` for the response producers (librdkafka default is 5).
    pub kafka_producer_linger_ms: u64,
}

/// Settings that may be supplied as a file path via `<NAME>_FILE` (e.g. vault-agent
/// rendered secrets) instead of directly in `<NAME>`. The file wins over the plain variable.
const FILE_BACKED_SECRETS: &[&str] = &[
    "server_private_key",
    "server_jws_private_key",
    "server_jwe_private_key",
    "server_encryption_key",
    "opaque_server_setup",
    "pkcs11_so_pin",
    "pkcs11_user_pin",
];

/// Reads `<NAME>_FILE` for each name in [`FILE_BACKED_SECRETS`] via `lookup` and returns
/// `(name, trimmed file contents)` pairs. An unreadable file is an error: silently falling
/// back to another key source would hide a misconfigured secret mount.
fn secrets_from_files(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(&'static str, String)>, ConfigError> {
    let mut out = Vec::new();
    for name in FILE_BACKED_SECRETS {
        let var = format!("{}_FILE", name.to_uppercase());
        let Some(path) = lookup(&var).filter(|p| !p.is_empty()) else {
            continue;
        };
        let content = std::fs::read_to_string(&path)
            .map_err(|e| ConfigError::Message(format!("{var}: cannot read {path}: {e}")))?;
        out.push((*name, content.trim().to_owned()));
    }
    Ok(out)
}

impl AppConfig {
    pub fn new() -> Result<Self, ConfigError> {
        dotenvy::dotenv().ok();
        let mut builder = Config::builder();
        for (name, value) in secrets_from_files(|k| std::env::var(k).ok())? {
            builder = builder.set_override(name, value)?;
        }
        builder
            .set_default("kafka_group_id", "rust-grp")?
            .set_default("kafka_group_instance_id", "consumer-1")?
            .set_default("kafka_broker_address_family", "v4")?
            .set_default("hsm_worker_tasks_request", 16)?
            .set_default("hsm_worker_tasks_state_init", 4)?
            .set_default("hsm_worker_queue_depth_request", 64)?
            .set_default("hsm_worker_queue_depth_state_init", 32)?
            .set_default("kafka_producer_linger_ms", 5)?
            .set_default("opaque_context", "RPS-Ops")?
            .set_default("opaque_server_identifier", "cloud-wallet.digg.se")?
            .set_default("hsm_key_label", "wallet-hsm-key")?
            .add_source(Environment::default())
            .build()?
            .try_deserialize()
    }
}

impl From<AppConfig> for KafkaConfig {
    fn from(value: AppConfig) -> Self {
        Self {
            bootstrap_servers: value.kafka_bootstrap_servers,
            broker_address_family: value.kafka_broker_address_family,
            group_id: value.kafka_group_id,
            group_instance_id: value.kafka_group_instance_id,
            request_worker_tasks: value.hsm_worker_tasks_request,
            request_worker_queue_depth: value.hsm_worker_queue_depth_request,
            state_init_worker_tasks: value.hsm_worker_tasks_state_init,
            state_init_worker_queue_depth: value.hsm_worker_queue_depth_state_init,
            producer_linger_ms: value.kafka_producer_linger_ms,
        }
    }
}

impl From<AppConfig> for Pkcs11Config {
    fn from(val: AppConfig) -> Self {
        Self {
            lib_path: val.pkcs11_lib,
            slot_token_label: val.pkcs11_slot_token_label,
            so_pin: val.pkcs11_so_pin,
            user_pin: val.pkcs11_user_pin,
            wrap_key_alias: val.pkcs11_wrap_key_alias,
        }
    }
}

impl From<AppConfig> for OpaqueConfig {
    fn from(value: AppConfig) -> Self {
        Self {
            opaque_server_setup: value.opaque_server_setup,
            opaque_context: value.opaque_context,
            opaque_server_identifier: value.opaque_server_identifier,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn reads_secret_from_file_and_trims() {
        let path = std::env::temp_dir().join(format!("r2ps-secret-{}", std::process::id()));
        std::fs::write(&path, "  secret-value\n").unwrap();
        let env = HashMap::from([(
            "OPAQUE_SERVER_SETUP_FILE".to_owned(),
            path.to_str().unwrap().to_owned(),
        )]);
        let got = secrets_from_files(|k| env.get(k).cloned()).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(
            got,
            vec![("opaque_server_setup", "secret-value".to_owned())]
        );
    }

    #[test]
    fn unset_or_empty_is_skipped() {
        let env = HashMap::from([("SERVER_PRIVATE_KEY_FILE".to_owned(), String::new())]);
        assert!(
            secrets_from_files(|k| env.get(k).cloned())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn missing_file_is_error() {
        let env = HashMap::from([(
            "PKCS11_USER_PIN_FILE".to_owned(),
            "/nonexistent/pin".to_owned(),
        )]);
        let err = secrets_from_files(|k| env.get(k).cloned()).unwrap_err();
        assert!(err.to_string().contains("PKCS11_USER_PIN_FILE"));
    }
}
