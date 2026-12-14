// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tracing::info;

use crate::application::service::ResponseService;
use crate::infrastructure::adapters::incoming::kafka::{
    r2ps_response_consumer, state_init_cache::StateInitCorrelationService,
    state_init_response_consumer,
};
use crate::infrastructure::adapters::incoming::web::replay_protection::ReplayProtectionState;
use crate::infrastructure::adapters::incoming::web::{self, handlers::AppState};
use crate::infrastructure::adapters::outgoing::kafka::request_sender::{
    KafkaRequestSender, KafkaStateInitSender,
};
use crate::infrastructure::adapters::outgoing::redis::{
    SharedConnection, device_state::DeviceStateRedisAdapter, nonce::NonceRedisAdapter,
    response_store::ResponseStoreRedisAdapter,
};
use crate::infrastructure::config::AppConfig;

pub async fn run() {
    let config = Arc::new(AppConfig::new().expect("Failed to load configuration"));

    info!(
        "Starting wallet-bff on {}:{} (hsm-response: {}, state-init-response: {})",
        config.server_host,
        config.server_port,
        config.hsm_worker_response_topic,
        config.state_init_response_topic,
    );

    // Redis primary (Sentinel-resolved when configured). SharedConnection
    // lets `with_redis_retry` hot-swap the underlying ConnectionManager when
    // Sentinel promotes a new master, so a failover does not require a pod
    // restart to recover.
    let redis_conn = Arc::new(SharedConnection::connect(config.clone()).await);

    let device_state_port = Arc::new(DeviceStateRedisAdapter::new(redis_conn.clone()));
    let response_store = Arc::new(ResponseStoreRedisAdapter::new(redis_conn.clone()));
    let nonce_port = Arc::new(NonceRedisAdapter::new(redis_conn));

    // Kafka producers (inject per-instance response topics)
    let request_sender_port = Arc::new(KafkaRequestSender::new(
        &config.kafka_bootstrap_servers,
        &config.kafka_broker_address_family,
        config.hsm_worker_response_topic.clone(),
    ));
    let state_init_sender_port = Arc::new(KafkaStateInitSender::new(
        &config.kafka_bootstrap_servers,
        &config.kafka_broker_address_family,
        config.state_init_response_topic.clone(),
    ));

    // Response use case
    let response_service = Arc::new(ResponseService::new(
        device_state_port.clone(),
        response_store,
        Duration::from_secs(config.response_ttl_seconds),
    ));

    // Shared server JWE public key — populated from first Kafka state-init response
    let server_jwe_public_key: Arc<OnceLock<_>> = Arc::new(OnceLock::new());

    // State-init in-memory correlation
    let state_init_correlation = Arc::new(StateInitCorrelationService::new(
        device_state_port.clone(),
        server_jwe_public_key.clone(),
    ));

    // Start Kafka consumers
    r2ps_response_consumer::start(
        &config.kafka_bootstrap_servers,
        &config.kafka_group_id,
        &config.hsm_worker_response_topic,
        response_service.clone(),
    );
    state_init_response_consumer::start(
        &config.kafka_bootstrap_servers,
        &config.kafka_group_id,
        &config.state_init_response_topic,
        state_init_correlation.clone(),
    );

    let default_initial_key_curve = config.default_initial_key_curve;

    // Build HTTP router
    let app_state = Arc::new(AppState {
        device_state_port,
        request_sender_port,
        state_init_sender_port,
        response_use_case: response_service,
        state_init_correlation,
        server_jwe_public_key,
        serve_sync: config.serve_sync,
        sync_timeout_ms: config.sync_timeout_ms,
        state_init_timeout_ms: config.state_init_timeout_ms,
        response_events_template_url: config.response_events_template_url.clone(),
        default_initial_key_curve,
    });

    let rp_state = Arc::new(ReplayProtectionState {
        nonce_port,
        nonce_ttl_seconds: config.nonce_ttl_seconds,
    });

    let router = web::router(app_state, rp_state);

    let bind_addr = format!("{}:{}", config.server_host, config.server_port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("Failed to bind TCP listener");

    info!("Listening on {}", bind_addr);

    axum::serve(listener, router).await.expect("Server error");
}
