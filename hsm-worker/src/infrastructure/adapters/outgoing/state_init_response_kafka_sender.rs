// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::port::outgoing::state_init_response_spi_port::{
    StateInitResponseError, StateInitResponseSpiPort,
};
use crate::domain::StateInitResponse;
use crate::infrastructure::KafkaConfig;
use crate::infrastructure::kafka_propagation::KafkaHeaderInjector;
use opentelemetry::global;
use rdkafka::ClientConfig;
use rdkafka::producer::{BaseRecord, DefaultProducerContext, ThreadedProducer};
use tracing::{Span, debug, error};
use tracing_opentelemetry::OpenTelemetrySpanExt;

fn tracecontext_headers() -> rdkafka::message::OwnedHeaders {
    let mut injector = KafkaHeaderInjector::default();
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&Span::current().context(), &mut injector);
    });
    injector.into_owned_headers()
}

pub struct StateInitResponseKafkaMessageSender {
    // ThreadedProducer serves delivery reports on its own thread, so
    // send() only enqueues and never blocks the worker that calls it.
    producer: ThreadedProducer<DefaultProducerContext>,
}

impl StateInitResponseKafkaMessageSender {
    pub fn new(config: &KafkaConfig) -> Self {
        let producer: ThreadedProducer<DefaultProducerContext> = ClientConfig::new()
            .set("bootstrap.servers", &config.bootstrap_servers)
            .set("broker.address.family", &config.broker_address_family)
            .set("message.timeout.ms", "5000")
            .set("linger.ms", config.producer_linger_ms.to_string())
            .create()
            .expect("State init response producer creation failed");

        Self { producer }
    }
}

impl StateInitResponseSpiPort for StateInitResponseKafkaMessageSender {
    fn send(
        &self,
        response: StateInitResponse,
        response_topic: &str,
    ) -> Result<(), StateInitResponseError> {
        let output_json = serde_json::to_string(&response).map_err(|e| {
            error!("Failed to serialize state init response: {:?}", e);
            StateInitResponseError::SerializationError
        })?;

        let key = &response.request_id;
        let request_id = &response.request_id;

        let headers = tracecontext_headers();
        let record = BaseRecord::to(response_topic)
            .key(key)
            .headers(headers)
            .payload(&output_json);

        match self.producer.send(record) {
            Ok(_) => {
                debug!(
                    "State init response sent: key='{}' request_id='{}'",
                    key, request_id
                );
                Ok(())
            }
            Err((err, _)) => {
                error!("Failed to send state init response: {:?}", err);
                Err(StateInitResponseError::ConnectionError)
            }
        }?;

        Ok(())
    }
}
