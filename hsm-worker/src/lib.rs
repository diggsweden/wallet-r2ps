// SPDX-FileCopyrightText: 2026 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::WorkerRequestUseCase;
use crate::infrastructure::bootstrap::build_services;
use crate::infrastructure::config::app_config::AppConfig;
use crate::infrastructure::{
    KafkaConfig, StateInitRequestKafkaReceiver, WorkerRequestKafkaReceiver,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{debug, info};

pub mod application;
pub mod domain;
pub mod infrastructure;

pub fn run() {
    // config from env
    let app_config = AppConfig::new().unwrap();

    let kafka_config: Arc<KafkaConfig> = Arc::new(app_config.clone().into());

    // Handle Ctrl+C
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    ctrlc::set_handler(move || {
        debug!("Received shutdown signal");
        r.store(false, Ordering::Relaxed);
    })
    .expect("Error setting Ctrl-C handler");

    let (worker_service, state_init_service) = build_services(&app_config, kafka_config.clone());
    let worker_use_case: Arc<dyn WorkerRequestUseCase + Send + Sync> = Arc::new(worker_service);
    let state_init_service = Arc::new(state_init_service);

    // start request consumer and workers
    let worker_kafka_receiver = WorkerRequestKafkaReceiver::new(worker_use_case, running.clone());
    let mut handles = worker_kafka_receiver.start(
        kafka_config.clone(),
        kafka_config.request_worker_tasks,
        kafka_config.request_worker_queue_depth,
    );

    // start state init request consumer and workers
    let state_init_receiver =
        StateInitRequestKafkaReceiver::new(state_init_service, running.clone());
    handles.extend(state_init_receiver.start(
        kafka_config.clone(),
        kafka_config.state_init_worker_tasks,
        kafka_config.state_init_worker_queue_depth,
    ));

    info!(
        request_workers = kafka_config.request_worker_tasks,
        state_init_workers = kafka_config.state_init_worker_tasks,
        "HSM worker started"
    );

    // wait until all consumer and worker threads finish
    for handle in handles {
        let _ = handle.join();
    }
}
