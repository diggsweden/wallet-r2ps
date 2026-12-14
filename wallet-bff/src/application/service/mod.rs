// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::application::port::incoming::ResponseUseCase;
use crate::application::port::outgoing::{DeviceStatePort, ResponseStorePort};
use crate::domain::{CachedResponse, HsmWorkerResponse};
use std::sync::Arc;

/// How often a poll checks the local cache while waiting.
const LOCAL_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// How often a poll checks the shared response store while waiting.
const STORE_POLL_INTERVAL: Duration = Duration::from_millis(250);

struct PendingEntry {
    state_key: String,
    ttl_seconds: u64,
    tx: oneshot::Sender<CachedResponse>,
}

struct CachedEntry {
    response: CachedResponse,
    expires_at: Instant,
}

pub struct ResponseService {
    device_state_port: Arc<dyn DeviceStatePort>,
    response_store: Arc<dyn ResponseStorePort>,
    pending: Mutex<HashMap<String, PendingEntry>>,
    cache: Mutex<HashMap<String, CachedEntry>>,
    response_ttl: Duration,
}

impl ResponseService {
    pub fn new(
        device_state_port: Arc<dyn DeviceStatePort>,
        response_store: Arc<dyn ResponseStorePort>,
        response_ttl: Duration,
    ) -> Self {
        Self {
            device_state_port,
            response_store,
            pending: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            response_ttl,
        }
    }

    /// Cache a response for polling: in the local cache, and in the shared
    /// store so that a poll landing on another instance also finds it.
    fn cache_response(&self, response: CachedResponse) {
        let store = self.response_store.clone();
        let shared = response.clone();
        let ttl = self.response_ttl.as_secs();
        tokio::spawn(async move {
            store.save(&shared, ttl).await;
        });

        let entry = CachedEntry {
            expires_at: Instant::now() + self.response_ttl,
            response,
        };
        self.cache
            .lock()
            .unwrap()
            .insert(entry.response.request_id.clone(), entry);
    }

    fn load_from_local_cache(&self, request_id: &str) -> Option<CachedResponse> {
        let mut map = self.cache.lock().unwrap();
        if let Some(entry) = map.get(request_id) {
            if entry.expires_at > Instant::now() {
                return Some(entry.response.clone());
            }
            map.remove(request_id);
        }
        None
    }
}

#[async_trait::async_trait]
impl ResponseUseCase for ResponseService {
    fn register_pending(
        &self,
        request_id: &str,
        state_key: &str,
        ttl_seconds: u64,
    ) -> oneshot::Receiver<CachedResponse> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            request_id.to_string(),
            PendingEntry {
                state_key: state_key.to_string(),
                ttl_seconds,
                tx,
            },
        );
        rx
    }

    fn response_ready(&self, response: HsmWorkerResponse) {
        let entry = self.pending.lock().unwrap().remove(&response.request_id);

        let cached = CachedResponse::from(response);

        if let Some(e) = entry {
            // Save device state asynchronously via a spawned task so we don't
            // block the Kafka consumer thread. The state_key and ttl come from
            // the in-memory pending entry rather than Redis.
            if let Some(ref state_jws) = cached.state_jws {
                let port = self.device_state_port.clone();
                let key = e.state_key.clone();
                let jws = state_jws.clone();
                let ttl = e.ttl_seconds;
                tokio::spawn(async move {
                    port.save(&key, &jws, ttl).await;
                });
            }

            info!("Response ready for requestId: {}", cached.request_id);

            if e.tx.send(cached.clone()).is_err() {
                // Receiver was dropped (HTTP handler timed out); cache for polling.
                self.cache_response(cached);
            }
        } else {
            // No sync waiter — this can happen when a pod restarts and reuses a
            // topic that still has responses from the previous session. Caching
            // it in the shared store lets the client's polls find it on any pod.
            warn!(
                "No pending entry for requestId: {}, caching for polling",
                cached.request_id
            );
            self.cache_response(cached);
        }
    }

    async fn wait_for_response(&self, request_id: &str, timeout_ms: u64) -> Option<CachedResponse> {
        // Responses arrive on the instance that sent the request (per-pod
        // response topic), but the poll can land on any instance. Check the
        // local cache often and the shared store less often.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut next_store_check = tokio::time::Instant::now();
        loop {
            if let Some(response) = self.load_from_local_cache(request_id) {
                return Some(response);
            }
            let now = tokio::time::Instant::now();
            if now >= next_store_check || now >= deadline {
                if let Some(response) = self.response_store.load(request_id).await {
                    return Some(response);
                }
                next_store_check = tokio::time::Instant::now() + STORE_POLL_INTERVAL;
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(LOCAL_POLL_INTERVAL).await;
        }
    }
}
