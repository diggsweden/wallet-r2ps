// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use std::sync::Arc;

use redis::AsyncCommands;
use tracing::error;

use crate::application::port::outgoing::ResponseStorePort;
use crate::domain::CachedResponse;
use crate::infrastructure::adapters::outgoing::redis::{SharedConnection, with_redis_retry};

const KEY_PREFIX: &str = "bff:response:";

pub struct ResponseStoreRedisAdapter {
    conn: Arc<SharedConnection>,
}

impl ResponseStoreRedisAdapter {
    pub fn new(conn: Arc<SharedConnection>) -> Self {
        Self { conn }
    }
}

fn key(request_id: &str) -> String {
    format!("{KEY_PREFIX}{request_id}")
}

#[async_trait::async_trait]
impl ResponseStorePort for ResponseStoreRedisAdapter {
    async fn save(&self, response: &CachedResponse, ttl_seconds: u64) {
        let value = match serde_json::to_string(response) {
            Ok(v) => v,
            Err(e) => {
                error!(
                    "Failed to serialize response for requestId {}: {}",
                    response.request_id, e
                );
                return;
            }
        };
        let key = key(&response.request_id);
        let result = with_redis_retry(&self.conn, "response_store.save", &key, |mut conn| {
            let key = key.clone();
            let value = value.clone();
            async move { conn.set_ex::<_, _, ()>(key, value, ttl_seconds).await }
        })
        .await;
        if let Err(e) = result {
            error!("Failed to save response for key {}: {}", key, e);
        }
    }

    async fn load(&self, request_id: &str) -> Option<CachedResponse> {
        let key = key(request_id);
        let value = with_redis_retry(&self.conn, "response_store.load", &key, |mut conn| {
            let key = key.clone();
            async move { conn.get::<_, Option<String>>(key).await }
        })
        .await
        .map_err(|e| error!("Failed to load response for key {}: {}", key, e))
        .ok()
        .flatten()?;
        serde_json::from_str(&value)
            .map_err(|e| error!("Failed to deserialize response for key {}: {}", key, e))
            .ok()
    }
}
