// SPDX-FileCopyrightText: 2026 Digg - Agency for Digital Government
//
// SPDX-License-Identifier: EUPL-1.2

use crate::application::{WorkerResponseError, WorkerResponseSpiPort};
use crate::domain::HsmWorkerResponse;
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

pub struct WorkerResponseKafkaSender {
    // ThreadedProducer serves delivery reports on its own thread, so
    // send() only enqueues and never blocks the worker that calls it.
    producer: ThreadedProducer<DefaultProducerContext>,
}

impl WorkerResponseKafkaSender {
    pub fn new(config: &KafkaConfig) -> WorkerResponseKafkaSender {
        let producer: ThreadedProducer<DefaultProducerContext> = ClientConfig::new()
            .set("bootstrap.servers", &config.bootstrap_servers)
            .set("broker.address.family", &config.broker_address_family)
            .set("message.timeout.ms", "5000")
            .set("linger.ms", config.producer_linger_ms.to_string())
            .create()
            .expect("Producer creation failed");

        WorkerResponseKafkaSender { producer }
    }
}

impl WorkerResponseSpiPort for WorkerResponseKafkaSender {
    fn send(
        &self,
        worker_response: HsmWorkerResponse,
        response_topic: &str,
    ) -> Result<(), WorkerResponseError> {
        match serde_json::to_string(&worker_response) {
            Ok(output_json) => {
                let key = &worker_response.request_id;
                let request_id = &worker_response.request_id;
                let headers = tracecontext_headers();
                let record = BaseRecord::to(response_topic)
                    .key(key)
                    .headers(headers)
                    .payload(&output_json);

                match self.producer.send(record) {
                    Ok(_) => {
                        // Message enqueued successfully
                        debug!("Message sent: key='{}' request_id='{}'", key, request_id);
                        Ok(())
                    }
                    Err((err, _)) => {
                        error!("Failed to send message: {:?}", err);
                        Err(WorkerResponseError::ConnectionError)
                    }
                }
            }
            Err(e) => {
                error!("Failed to serialize output message: {:?}", e);
                Err(WorkerResponseError::ConnectionError)
            }
        }
    }
}
