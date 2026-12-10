// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use wallet_bff::application::port::incoming::ResponseUseCase;
use wallet_bff::application::port::outgoing::{DeviceStatePort, ResponseStorePort};
use wallet_bff::application::service::ResponseService;
use wallet_bff::domain::{CachedResponse, HsmWorkerResponse, OuterResponse, Status, TypedJws};

// ── Mocks ────────────────────────────────────────────────────────────────

struct MockDeviceState {
    saves: Mutex<Vec<(String, String, u64)>>,
}

impl MockDeviceState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            saves: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl DeviceStatePort for MockDeviceState {
    async fn save(&self, key: &str, state: &str, ttl_seconds: u64) {
        self.saves
            .lock()
            .unwrap()
            .push((key.to_string(), state.to_string(), ttl_seconds));
    }
    async fn load(&self, _key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

/// In-memory stand-in for the shared (Valkey) response store.
struct MockResponseStore {
    entries: Mutex<HashMap<String, (CachedResponse, u64)>>,
}

impl MockResponseStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
        })
    }
}

#[async_trait]
impl ResponseStorePort for MockResponseStore {
    async fn save(&self, response: &CachedResponse, ttl_seconds: u64) {
        self.entries
            .lock()
            .unwrap()
            .insert(response.request_id.clone(), (response.clone(), ttl_seconds));
    }
    async fn load(&self, request_id: &str) -> Option<CachedResponse> {
        self.entries
            .lock()
            .unwrap()
            .get(request_id)
            .map(|(response, _)| response.clone())
    }
}

// ── Fixtures ─────────────────────────────────────────────────────────────

fn make_service() -> (Arc<MockDeviceState>, ResponseService) {
    let ds = MockDeviceState::new();
    let svc = ResponseService::new(
        ds.clone(),
        MockResponseStore::new(),
        Duration::from_secs(60),
    );
    (ds, svc)
}

/// Two instances (pods) sharing one response store.
fn make_instances() -> (Arc<MockResponseStore>, ResponseService, ResponseService) {
    let store = MockResponseStore::new();
    let a = ResponseService::new(
        MockDeviceState::new(),
        store.clone(),
        Duration::from_secs(60),
    );
    let b = ResponseService::new(
        MockDeviceState::new(),
        store.clone(),
        Duration::from_secs(60),
    );
    (store, a, b)
}

fn worker_response(state_jws: Option<&str>) -> HsmWorkerResponse {
    HsmWorkerResponse {
        request_id: "req-1".to_string(),
        state_jws: state_jws.map(str::to_string),
        outer_response_jws: Some(TypedJws::<OuterResponse>::new("outer.jws".to_string())),
        status: Status::Ok,
        error_message: None,
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn response_ready_delivers_to_registered_pending() {
    let (_ds, svc) = make_service();
    let rx = svc.register_pending("req-1", "device-1", 100);
    svc.response_ready(worker_response(None));
    let result = rx.await.expect("channel closed");
    assert_eq!(result.request_id, "req-1");
    assert_eq!(result.status, Status::Ok);
}

#[tokio::test]
async fn response_ready_no_pending_parks_in_cache() {
    let (_ds, svc) = make_service();
    svc.response_ready(worker_response(None));
    let result = svc.wait_for_response("req-1", 100).await;
    assert!(result.is_some());
    assert_eq!(result.unwrap().request_id, "req-1");
}

#[tokio::test]
async fn response_ready_with_state_jws_saves_device_state() {
    let (ds, svc) = make_service();
    let _rx = svc.register_pending("req-1", "device-1", 100);
    svc.response_ready(worker_response(Some("new.state.jws")));
    // Device state is saved via tokio::spawn — give it time to run.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let saves = ds.saves.lock().unwrap();
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0].0, "device-1");
    assert_eq!(saves[0].1, "new.state.jws");
    assert_eq!(saves[0].2, 100);
}

#[tokio::test]
async fn response_ready_without_state_jws_skips_device_state() {
    let (ds, svc) = make_service();
    let _rx = svc.register_pending("req-1", "device-1", 100);
    svc.response_ready(worker_response(None));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(ds.saves.lock().unwrap().is_empty());
}

#[tokio::test]
async fn response_cached_on_one_instance_is_returned_by_a_poll_on_another() {
    let (_store, a, b) = make_instances();
    // Instance A sent the request; its sync wait timed out (receiver dropped).
    drop(a.register_pending("req-1", "device-1", 100));
    a.response_ready(worker_response(Some("new.state.jws")));

    // The poll lands on instance B, which never saw the request.
    let result = b.wait_for_response("req-1", 1_000).await;

    let result = result.expect("poll on another instance should find the response");
    assert_eq!(result.request_id, "req-1");
    assert_eq!(result.state_jws.as_deref(), Some("new.state.jws"));
}

#[tokio::test]
async fn response_cached_without_pending_entry_is_shared() {
    let (store, a, _b) = make_instances();
    // No pending entry, e.g. a response left on the topic from before a restart.
    a.response_ready(worker_response(None));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(store.entries.lock().unwrap().contains_key("req-1"));
}

#[tokio::test]
async fn response_delivered_to_sync_waiter_is_not_shared() {
    let (store, a, _b) = make_instances();
    let rx = a.register_pending("req-1", "device-1", 100);
    a.response_ready(worker_response(None));
    rx.await.expect("channel closed");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(store.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn poll_for_unknown_request_returns_none_after_timeout() {
    let (_store, _a, b) = make_instances();
    let started = std::time::Instant::now();
    let result = b.wait_for_response("missing", 200).await;
    assert!(result.is_none());
    assert!(started.elapsed() >= Duration::from_millis(200));
}

#[tokio::test]
async fn shared_response_is_stored_with_the_response_ttl() {
    let (store, a, _b) = make_instances();
    a.response_ready(worker_response(None));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ttl = store
        .entries
        .lock()
        .unwrap()
        .get("req-1")
        .map(|(_, ttl)| *ttl);
    assert_eq!(ttl, Some(60));
}
