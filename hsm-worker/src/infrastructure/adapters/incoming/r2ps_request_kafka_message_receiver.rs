// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::WorkerRequestUseCase;
use crate::domain::HsmWorkerRequest;
use crate::infrastructure::KafkaConfig;
use crate::infrastructure::adapters::incoming::dispatch::{Dispatcher, Item};
use opentelemetry::global;
use opentelemetry::metrics::Counter;
use rdkafka::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use serde_json::from_slice;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, spawn};
use std::time::Duration;
use tracing::{debug, error, warn};
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// Lazy-init counter so the global meter provider (set by
/// `infrastructure::telemetry::init`) is in place before we build it.
/// Bumped once per Kafka request message processed.
fn requests_counter() -> &'static Counter<u64> {
    static C: OnceLock<Counter<u64>> = OnceLock::new();
    C.get_or_init(|| {
        global::meter("hsm-worker")
            .u64_counter("r2ps.kafka.requests")
            .with_description("HSM request messages received by hsm-worker")
            .build()
    })
}

pub struct WorkerRequestKafkaReceiver {
    worker_use_case: Arc<dyn WorkerRequestUseCase + Send + Sync>,
    running: Arc<AtomicBool>,
}

impl WorkerRequestKafkaReceiver {
    pub fn new(
        worker_use_case: Arc<dyn WorkerRequestUseCase + Send + Sync>,
        running: Arc<AtomicBool>,
    ) -> WorkerRequestKafkaReceiver {
        WorkerRequestKafkaReceiver {
            worker_use_case,
            running,
        }
    }

    /// Spawns one consumer thread polling `hsm-requests` and `num_workers`
    /// threads executing the requests. See [`Dispatcher`] for why messages
    /// are routed by partition.
    pub fn start(
        &self,
        config: Arc<KafkaConfig>,
        num_workers: usize,
        queue_depth: usize,
    ) -> Vec<JoinHandle<()>> {
        let worker_use_case = self.worker_use_case.clone();
        let (dispatcher, mut handles) =
            Dispatcher::spawn("hsm-requests", num_workers, queue_depth, move |item| {
                process_item(item, worker_use_case.as_ref())
            });
        let running = self.running.clone();

        handles.push(spawn(move || {
            let consumer: BaseConsumer = ClientConfig::new()
                .set("bootstrap.servers", &config.bootstrap_servers)
                .set("broker.address.family", &config.broker_address_family)
                .set("group.id", &config.group_id)
                .set("group.instance.id", &config.group_instance_id)
                // Cooperative-sticky combines two concepts: sticky assignment
                // (minimizing partition movement) and cooperative
                // rebalancing (incremental, non-blocking rebalances).
                .set("partition.assignment.strategy", "cooperative-sticky")
                .set("enable.auto.commit", "true")
                .set("auto.offset.reset", "earliest")
                // Short enough that idle partitions don't stall the fetch,
                // long enough to coalesce a burst. Keep fetch.min.bytes at
                // its default of 1: raising it starves the consumer when the
                // arrival rate is below fetch.min.bytes / fetch.wait.max.ms.
                .set("fetch.wait.max.ms", "50")
                .set("session.timeout.ms", "6000") // Default: 45000ms
                .set("heartbeat.interval.ms", "2000") // Default: 3000ms
                .set("max.poll.interval.ms", "300000")
                .set("connections.max.idle.ms", "540000")
                .set("metadata.max.age.ms", "5000")
                .create()
                .expect("Consumer creation failed");

            // Subscribe to input topic
            consumer
                .subscribe(&["hsm-requests"])
                .expect("Failed to subscribe to topic");

            debug!("Starting Kafka consumer-producer pipeline...");

            while running.load(Ordering::Relaxed) {
                match consumer.poll(Duration::from_millis(100)) {
                    Some(Ok(msg)) => match Item::from_message(&msg) {
                        Some(item) => dispatcher.dispatch(item),
                        None => warn!("Empty message payload"),
                    },
                    Some(Err(e)) => {
                        error!("Kafka error: {}", e);
                    }
                    None => {
                        // No message available, continue polling
                    }
                }
            }
            debug!("Unsubscribing...");
            consumer.unsubscribe();
            drop(consumer);
            // Dropping the dispatcher closes the worker channels; workers
            // finish what is queued and exit.
            drop(dispatcher);
            debug!("Consumer shutdown complete");
        }));

        handles
    }
}

/// Per-message handler, run on a worker thread. Builds an OTel span
/// exported via the tracing-opentelemetry layer (see
/// `infrastructure::telemetry`). The W3C tracecontext was extracted from
/// the message's headers (injected by the bff producer) on the consumer
/// thread, so the span becomes a child of the bff request trace.
fn process_item(item: Item, worker_use_case: &(dyn WorkerRequestUseCase + Send + Sync)) {
    let span = tracing::info_span!("process_request_kafka", partition = item.partition);
    if let Err(err) = span.set_parent(item.parent_ctx) {
        tracing::warn!(?err, "Failed to set parent_ctx");
    }
    let _enter = span.enter();

    requests_counter().add(1, &[]);

    let hsm_worker_request: HsmWorkerRequest = match from_slice(&item.payload) {
        Ok(req) => req,
        Err(e) => {
            error!("Failed to deserialize JSON: {:?}", e);
            error!("Payload: {:?}", String::from_utf8_lossy(&item.payload));
            return;
        }
    };

    debug!("Received message: key={:?}", item.key);

    match worker_use_case.execute(hsm_worker_request) {
        Ok(request_id) => {
            debug!("HsmWorkerRequest {} processed successfully", request_id);
        }
        Err(err) => {
            error!("Error processing message: {:?}", err);
        }
    }
}
