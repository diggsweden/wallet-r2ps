// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::service::state_init_service::StateInitService;
use crate::domain::StateInitRequest;
use crate::infrastructure::KafkaConfig;
use crate::infrastructure::adapters::incoming::dispatch::{Dispatcher, Item};
use rdkafka::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use serde_json::from_slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, spawn};
use std::time::Duration;
use tracing::{debug, error, warn};
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub struct StateInitRequestKafkaReceiver {
    state_init_service: Arc<StateInitService>,
    running: Arc<AtomicBool>,
}

impl StateInitRequestKafkaReceiver {
    pub fn new(state_init_service: Arc<StateInitService>, running: Arc<AtomicBool>) -> Self {
        Self {
            state_init_service,
            running,
        }
    }

    /// Spawns one consumer thread polling `state-init-requests` and
    /// `num_workers` threads executing the requests. See [`Dispatcher`].
    pub fn start(
        &self,
        config: Arc<KafkaConfig>,
        num_workers: usize,
        queue_depth: usize,
    ) -> Vec<JoinHandle<()>> {
        let state_init_service = self.state_init_service.clone();
        let (dispatcher, mut handles) = Dispatcher::spawn(
            "state-init-requests",
            num_workers,
            queue_depth,
            move |item| process_item(item, state_init_service.as_ref()),
        );
        let running = self.running.clone();

        handles.push(spawn(move || {
            let consumer: BaseConsumer = ClientConfig::new()
                .set("bootstrap.servers", &config.bootstrap_servers)
                .set("broker.address.family", &config.broker_address_family)
                .set("group.id", &config.group_id)
                .set(
                    "group.instance.id",
                    format!("{}-state-init", config.group_instance_id),
                )
                .set("partition.assignment.strategy", "cooperative-sticky")
                .set("enable.auto.commit", "true")
                .set("auto.offset.reset", "earliest")
                // See r2ps_request_kafka_message_receiver.
                .set("fetch.wait.max.ms", "50")
                .set("session.timeout.ms", "6000")
                .set("heartbeat.interval.ms", "2000")
                .set("max.poll.interval.ms", "300000")
                .set("connections.max.idle.ms", "540000")
                .set("metadata.max.age.ms", "5000")
                .create()
                .expect("State init request consumer creation failed");

            // Subscribe to state-init-requests topic
            consumer
                .subscribe(&["state-init-requests"])
                .expect("Failed to subscribe to state-init-requests topic");

            debug!("Starting state init Kafka consumer...");

            while running.load(Ordering::Relaxed) {
                match consumer.poll(Duration::from_millis(100)) {
                    Some(Ok(msg)) => match Item::from_message(&msg) {
                        Some(item) => dispatcher.dispatch(item),
                        None => warn!("Empty state init request payload"),
                    },
                    Some(Err(e)) => {
                        error!("Kafka error on state-init-requests: {}", e);
                    }
                    None => {
                        // No message available, continue polling
                    }
                }
            }

            debug!("Unsubscribing from state-init-requests...");
            consumer.unsubscribe();
            drop(consumer);
            drop(dispatcher);
            debug!("State init consumer shutdown complete");
        }));

        handles
    }
}

/// Per-message handler mirroring r2ps_request_kafka_message_receiver: the
/// span becomes a child of the bff producer's trace.
fn process_item(item: Item, state_init_service: &StateInitService) {
    let span = tracing::info_span!("process_state_init_kafka", partition = item.partition);
    if let Err(err) = span.set_parent(item.parent_ctx) {
        tracing::warn!(?err, "Failed to set parent_ctx");
    }
    let _enter = span.enter();

    let state_init_request: StateInitRequest = match from_slice(&item.payload) {
        Ok(req) => req,
        Err(e) => {
            error!("Failed to deserialize state init request: {:?}", e);
            error!("Payload: {:?}", String::from_utf8_lossy(&item.payload));
            return;
        }
    };

    debug!("Received state init request: key='{:?}'", item.key);

    match state_init_service.initialize(state_init_request) {
        Ok(request_id) => {
            debug!("State init request {} processed successfully", request_id);
        }
        Err(err) => {
            error!("Error processing state init request: {:?}", err);
        }
    }
}
