// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

#[derive(Debug, Clone)]
pub struct KafkaConfig {
    pub bootstrap_servers: String,
    pub broker_address_family: String,
    pub group_id: String,
    pub group_instance_id: String,
    /// Worker threads executing `hsm-requests` messages.
    pub request_worker_tasks: usize,
    /// Bounded queue per request worker thread.
    pub request_worker_queue_depth: usize,
    /// Worker threads executing `state-init-requests` messages.
    pub state_init_worker_tasks: usize,
    /// Bounded queue per state-init worker thread.
    pub state_init_worker_queue_depth: usize,
    /// `linger.ms` for the response producers.
    pub producer_linger_ms: u64,
}
