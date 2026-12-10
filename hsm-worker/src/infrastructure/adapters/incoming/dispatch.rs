// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

//! Hands Kafka messages from a consumer thread to a pool of worker threads.

use crate::infrastructure::kafka_propagation::KafkaHeaderExtractor;
use opentelemetry::{Context, global};
use rdkafka::Message;
use rdkafka::message::BorrowedMessage;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{JoinHandle, spawn};
use tracing::{debug, error};

/// An owned copy of what a worker needs from a message. `BorrowedMessage`
/// cannot leave the consumer thread, so the payload is copied and the
/// tracecontext is extracted before dispatch.
pub struct Item {
    pub payload: Vec<u8>,
    pub key: Option<String>,
    pub partition: i32,
    pub parent_ctx: Context,
}

impl Item {
    /// Returns `None` for a message without payload.
    pub fn from_message(msg: &BorrowedMessage<'_>) -> Option<Item> {
        let payload = msg.payload()?.to_vec();
        let parent_ctx = global::get_text_map_propagator(|propagator| {
            propagator.extract(&KafkaHeaderExtractor(msg.headers()))
        });
        Some(Item {
            payload,
            key: msg
                .key_view::<str>()
                .and_then(Result::ok)
                .map(str::to_owned),
            partition: msg.partition(),
            parent_ctx,
        })
    }
}

/// Routes each message to a fixed worker by `partition % num_workers`.
///
/// The bff keys messages by device id, so all requests for one device land
/// on one partition and are executed in order by one thread, exactly as with
/// a single consumer thread. This matters: the worker reads session state,
/// performs the HSM operation and then applies the session transition
/// without a lock, so two requests for the same session must never run
/// concurrently. Different partitions run in parallel.
///
/// Each worker has a bounded channel of `queue_depth`. When it is full the
/// consumer thread blocks, Kafka consumer lag grows, and that is the
/// backpressure signal.
pub struct Dispatcher {
    senders: Vec<SyncSender<Item>>,
}

impl Dispatcher {
    pub fn spawn<F>(
        name: &'static str,
        num_workers: usize,
        queue_depth: usize,
        handle: F,
    ) -> (Dispatcher, Vec<JoinHandle<()>>)
    where
        F: Fn(Item) + Send + Sync + Clone + 'static,
    {
        assert!(num_workers >= 1, "{name}: num_workers must be >= 1");
        assert!(queue_depth >= 1, "{name}: queue_depth must be >= 1");

        let mut senders = Vec::with_capacity(num_workers);
        let mut handles = Vec::with_capacity(num_workers + 1);
        for worker_id in 0..num_workers {
            let (tx, rx) = sync_channel::<Item>(queue_depth);
            let handle = handle.clone();
            senders.push(tx);
            handles.push(spawn(move || {
                debug!("{name} worker {worker_id} started");
                while let Ok(item) = rx.recv() {
                    // A panic must not take the worker, and with it every
                    // partition routed here, out of service.
                    if std::panic::catch_unwind(AssertUnwindSafe(|| handle(item))).is_err() {
                        error!("panic in {name} worker {worker_id}, continuing");
                    }
                }
                debug!("{name} worker {worker_id} channel closed, exiting");
            }));
        }
        (Dispatcher { senders }, handles)
    }

    /// Blocks while the target worker's queue is full.
    pub fn dispatch(&self, item: Item) {
        let worker = item.partition.unsigned_abs() as usize % self.senders.len();
        if self.senders[worker].send(item).is_err() {
            error!("dispatch failed, worker {worker} has exited");
        }
    }
}
