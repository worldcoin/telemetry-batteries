//! Accounting for spans on their way to the exporter.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use opentelemetry::Context;
use opentelemetry_http::{HttpClient, HttpError};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{Span, SpanData, SpanExporter, SpanProcessor};

/// Counts of spans that ended and spans the exporter delivered.
#[derive(Debug, Default)]
pub(crate) struct SpanStats {
    ended: AtomicU64,
    exported: AtomicU64,
}

impl SpanStats {
    /// Spans that ended but were not delivered: still queued, in a failed
    /// batch, or dropped because the queue was full.
    pub(crate) fn unexported(&self) -> u64 {
        self.ended
            .load(Ordering::Relaxed)
            .saturating_sub(self.exported.load(Ordering::Relaxed))
    }
}

/// Span processor that only counts sampled spans as they end.
#[derive(Debug)]
pub(crate) struct EndedSpanCounter(pub(crate) Arc<SpanStats>);

impl SpanProcessor for EndedSpanCounter {
    fn on_start(&self, _span: &mut Span, _cx: &Context) {}

    fn on_end(&self, span: SpanData) {
        if span.span_context.is_sampled() {
            self.0.ended.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

/// Exporter that accounts for every batch and reports failed exports itself.
///
/// A failed batch is counted in `telemetry_batteries.spans.export_failed` and
/// logged as a warning: losing spans does not affect the application, and the
/// SDK would log each failure as an error. Only the first failure after a
/// success is logged, so an agent outage is one line and a counter, not a line
/// per batch.
#[derive(Debug)]
pub(crate) struct ReportingExporter<E> {
    inner: E,
    stats: Arc<SpanStats>,
    failing: AtomicBool,
}

impl<E> ReportingExporter<E> {
    pub(crate) fn new(inner: E, stats: Arc<SpanStats>) -> Self {
        Self {
            inner,
            stats,
            failing: AtomicBool::new(false),
        }
    }
}

impl<E: SpanExporter> SpanExporter for ReportingExporter<E> {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        let spans = batch.len() as u64;
        match self.inner.export(batch).await {
            Ok(()) => {
                self.stats.exported.fetch_add(spans, Ordering::Relaxed);
                metrics::counter!(EXPORTED_SPANS).increment(spans);
                self.failing.store(false, Ordering::Relaxed);
            }
            Err(error) => {
                metrics::counter!(EXPORT_FAILED_SPANS).increment(spans);
                if !self.failing.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        %error,
                        spans,
                        "exporting spans failed; they are dropped, and \
                         further failures are only counted until an export succeeds"
                    );
                }
            }
        }
        // Reported above; an error here would make the SDK log it again.
        Ok(())
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    fn set_resource(&mut self, resource: &opentelemetry_sdk::Resource) {
        self.inner.set_resource(resource);
    }
}

/// Spans delivered to the agent.
pub(crate) const EXPORTED_SPANS: &str = "telemetry_batteries.spans.exported";
/// Spans in batches the agent did not accept.
pub(crate) const EXPORT_FAILED_SPANS: &str =
    "telemetry_batteries.spans.export_failed";

/// HTTP client for the agent whose errors say why a request failed.
///
/// `reqwest` reports only "error sending request" and keeps the reason
/// (connection refused, timed out, DNS) in the error's sources, which the
/// exporter does not print.
#[derive(Debug)]
pub(crate) struct AgentClient(pub(crate) reqwest::Client);

#[async_trait::async_trait]
impl HttpClient for AgentClient {
    async fn send_bytes(
        &self,
        request: http::Request<Bytes>,
    ) -> Result<http::Response<Bytes>, HttpError> {
        self.0
            .send_bytes(request)
            .await
            .map_err(|error| with_sources(error.as_ref()).into())
    }
}

/// The error and its sources, outermost first.
fn with_sources(error: &(dyn std::error::Error + 'static)) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use opentelemetry::trace::{Span as _, Tracer as _, TracerProvider as _};
    use opentelemetry_http::HttpClient as _;
    use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
    use opentelemetry_sdk::trace::{
        InMemorySpanExporter, SdkTracerProvider, SpanData, SpanExporter,
    };
    use tracing_subscriber::prelude::*;

    use super::{
        AgentClient, EXPORT_FAILED_SPANS, EXPORTED_SPANS, ReportingExporter,
        SpanStats,
    };
    use crate::tracing::test_support::BufWriter;

    /// An agent that answers each export with the next scripted result.
    #[derive(Debug)]
    struct ScriptedAgent(Mutex<VecDeque<OTelSdkResult>>);

    impl ScriptedAgent {
        fn answering(results: impl IntoIterator<Item = OTelSdkResult>) -> Self {
            Self(Mutex::new(results.into_iter().collect()))
        }
    }

    impl SpanExporter for ScriptedAgent {
        async fn export(&self, _batch: Vec<SpanData>) -> OTelSdkResult {
            self.0.lock().unwrap().pop_front().unwrap()
        }
    }

    fn refused() -> OTelSdkResult {
        Err(OTelSdkError::InternalFailure(
            "connection refused".to_owned(),
        ))
    }

    fn batch(spans: usize) -> Vec<SpanData> {
        let finished = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(finished.clone())
            .build();
        let tracer = provider.tracer("test");
        for _ in 0..spans {
            tracer.start("work").end();
        }
        finished.get_finished_spans().unwrap()
    }

    /// Counter values and log lines produced while `exports` ran.
    struct Reported {
        counters: Vec<(String, u64)>,
        logs: Vec<serde_json::Value>,
    }

    fn report(exports: impl Future<Output = ()>) -> Reported {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let logs = BufWriter::new();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_writer(logs.clone()),
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        metrics::with_local_recorder(&recorder, || {
            tracing::subscriber::with_default(subscriber, || {
                runtime.block_on(exports)
            })
        });

        let mut counters: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| {
                let DebugValue::Counter(value) = value else {
                    panic!("only counters are recorded");
                };
                (key.key().name().to_owned(), value)
            })
            .collect();
        counters.sort();
        let logs = logs
            .contents()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Reported { counters, logs }
    }

    #[test]
    fn an_outage_is_one_warning_and_a_count_of_the_spans_lost() {
        let exporter = ReportingExporter::new(
            ScriptedAgent::answering([refused(), refused(), Ok(())]),
            Arc::new(SpanStats::default()),
        );

        let reported = report(async {
            exporter.export(batch(2)).await.unwrap();
            exporter.export(batch(3)).await.unwrap();
            exporter.export(batch(4)).await.unwrap();
        });

        assert_eq!(
            reported.counters,
            [
                (EXPORT_FAILED_SPANS.to_owned(), 5),
                (EXPORTED_SPANS.to_owned(), 4),
            ]
        );
        assert_eq!(reported.logs.len(), 1);
        assert_eq!(reported.logs[0]["level"], "WARN");
        assert_eq!(
            reported.logs[0]["fields"]["error"],
            "Operation failed: connection refused"
        );
        assert_eq!(reported.logs[0]["fields"]["spans"], 2);
    }

    #[test]
    fn a_new_outage_after_a_recovery_is_logged_again() {
        let exporter = ReportingExporter::new(
            ScriptedAgent::answering([refused(), Ok(()), refused()]),
            Arc::new(SpanStats::default()),
        );

        let reported = report(async {
            for _ in 0..3 {
                exporter.export(batch(1)).await.unwrap();
            }
        });

        assert_eq!(reported.logs.len(), 2);
    }

    #[tokio::test]
    async fn a_failed_request_says_why_it_failed() {
        // Bound and released, so nothing listens on the port.
        let free_port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = AgentClient(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        );
        let request = http::Request::post(format!(
            "http://127.0.0.1:{free_port}/v0.5/traces"
        ))
        .body(bytes::Bytes::new())
        .unwrap();

        let error = client.send_bytes(request).await.unwrap_err();

        assert!(error.to_string().contains("Connection refused"), "{error}");
    }
}
