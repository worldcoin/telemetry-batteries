pub(crate) mod datadog;
pub(crate) mod export;
pub(crate) mod id_generator;
pub mod layers;
pub mod middleware;
pub mod reqwest;
pub(crate) mod stdout;

use opentelemetry::Context;
use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceId};
pub(crate) use opentelemetry_sdk::trace::SdkTracerProvider;

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use export::SpanStats;
use tracing_opentelemetry::OpenTelemetrySpanExt;
pub use tracing_subscriber::Registry;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::{Layered, SubscriberExt};

/// A registry behind the application's own filter. Layers added on top only
/// see what the filter lets through, so it applies to logs and spans alike.
pub(crate) fn filtered_registry(
    filter: Option<Targets>,
) -> Layered<Option<Targets>, Registry> {
    tracing_subscriber::registry().with(filter)
}

/// Handle that shuts down the tracing provider when dropped.
#[must_use]
pub(crate) struct TracingShutdownHandle {
    exporting: Option<Exporting>,
}

struct Exporting {
    provider: SdkTracerProvider,
    stats: Arc<SpanStats>,
    timeout: Duration,
}

/// How flushing the remaining spans at shutdown ended.
#[derive(Debug, PartialEq, Eq)]
enum Flush {
    Completed,
    /// The flush ran, but the agent did not take every span.
    Incomplete {
        unexported_spans: u64,
    },
    Failed {
        error: String,
        unexported_spans: u64,
    },
    TimedOut {
        unexported_spans: u64,
    },
}

impl TracingShutdownHandle {
    pub fn new(
        provider: SdkTracerProvider,
        stats: Arc<SpanStats>,
        timeout: Duration,
    ) -> Self {
        Self {
            exporting: Some(Exporting {
                provider,
                stats,
                timeout,
            }),
        }
    }

    pub fn empty() -> Self {
        Self { exporting: None }
    }
}

impl Exporting {
    /// Flushes buffered spans, waiting at most `timeout`.
    ///
    /// The provider's own shutdown has no deadline with the async batch
    /// processor: it waits for every queued export, each of which can take as
    /// long as the exporter's timeout. So it runs on a helper thread that is
    /// left behind if it does not finish in time.
    fn flush(self) -> Flush {
        let Self {
            provider,
            stats,
            timeout,
        } = self;
        // Failures before this point were reported when they happened.
        let failed_before = stats.failed();
        let unexported = || stats.undelivered_since(failed_before);
        let (done, result) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("telemetry-shutdown".to_owned())
            .spawn(move || {
                let _ = done.send(provider.shutdown());
            });
        if let Err(error) = spawned {
            return Flush::Failed {
                error: format!("spawning the shutdown thread: {error}"),
                unexported_spans: unexported(),
            };
        }

        match result.recv_timeout(timeout) {
            Ok(Ok(())) => match unexported() {
                0 => Flush::Completed,
                unexported_spans => Flush::Incomplete { unexported_spans },
            },
            Ok(Err(error)) => Flush::Failed {
                error: error.to_string(),
                unexported_spans: unexported(),
            },
            Err(RecvTimeoutError::Timeout) => Flush::TimedOut {
                unexported_spans: unexported(),
            },
            Err(RecvTimeoutError::Disconnected) => Flush::Failed {
                error: "the shutdown thread panicked".to_owned(),
                unexported_spans: unexported(),
            },
        }
    }
}

impl Drop for TracingShutdownHandle {
    fn drop(&mut self) {
        let Some(exporting) = self.exporting.take() else {
            return;
        };
        let timeout_ms = exporting.timeout.as_millis() as u64;
        match exporting.flush() {
            Flush::Completed => {}
            Flush::Incomplete { unexported_spans } => tracing::warn!(
                unexported_spans,
                "spans were not confirmed exported at shutdown"
            ),
            Flush::Failed {
                error,
                unexported_spans,
            } => tracing::warn!(
                error,
                unexported_spans,
                "flushing spans at shutdown failed"
            ),
            Flush::TimedOut { unexported_spans } => tracing::warn!(
                timeout_ms,
                unexported_spans,
                "flushing spans at shutdown timed out; spans not confirmed exported by now are lost if the process exits"
            ),
        }
    }
}

pub fn trace_to_headers(headers: &mut http::HeaderMap) {
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(
            &propagation_context(),
            &mut opentelemetry_http::HeaderInjector(headers),
        );
    });
}

/// The OpenTelemetry context to hand on from here.
///
/// The current tracing span carries it, unless the span filter kept that
/// span out of the export. Then it is the context of the nearest exported
/// ancestor, which the OpenTelemetry layer keeps as the thread's current
/// context while that ancestor is entered.
fn propagation_context() -> Context {
    let context = tracing::Span::current().context();
    if context.span().span_context().is_valid() {
        context
    } else {
        Context::current()
    }
}

/// Otel trace id of the currently active span, if any.
///
/// Reads the OpenTelemetry context that `OpenTelemetryLayer` attaches to the
/// thread when a tracing span is entered, so this only reports ids for spans
/// that are currently entered.
pub fn opentelemetry_trace_id() -> Option<u128> {
    let trace_id = current_span_context()?.trace_id();
    Some(u128::from_be_bytes(trace_id.to_bytes()))
}

/// Otel span id of the currently active span, if any.
///
/// Same caveat as [`opentelemetry_trace_id`]: the id is only available while
/// the span is entered, so span end events report nothing.
pub fn opentelemetry_span_id() -> Option<u64> {
    let span_id = current_span_context()?.span_id();
    Some(u64::from_be_bytes(span_id.to_bytes()))
}

/// Span context of the active Otel span, or `None` when no span is active or
/// no Otel layer is installed.
fn current_span_context() -> Option<SpanContext> {
    let context = Context::current();
    let span_context = context.span().span_context().clone();

    if span_context.is_valid() {
        Some(span_context)
    } else {
        None
    }
}

/// Sets the current span's parent to the specified context
pub fn trace_from_ctx(ctx: SpanContext) {
    let parent_ctx = Context::new().with_remote_span_context(ctx);
    let _ = tracing::Span::current().set_parent(parent_ctx);
}

// Extracts the trace id and span id from the current span
pub fn extract_span_ids() -> (TraceId, SpanId) {
    let current_context = propagation_context();
    let span_ref = current_context.span();

    let span_context = span_ref.span_context();
    let trace_id = span_context.trace_id();
    let span_id = span_context.span_id();

    (trace_id, span_id)
}

pub struct WriteAdapter<'a> {
    fmt_write: &'a mut dyn std::fmt::Write,
}

impl<'a> WriteAdapter<'a> {
    pub fn new(fmt_write: &'a mut dyn std::fmt::Write) -> Self {
        Self { fmt_write }
    }
}

impl io::Write for WriteAdapter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let s = std::str::from_utf8(buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        self.fmt_write.write_str(s).map_err(io::Error::other)?;

        Ok(s.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod shutdown_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use opentelemetry::trace::{Span as _, Tracer as _, TracerProvider as _};
    use tokio::net::TcpListener;

    use super::export::Failures;
    use super::layers::datadog::datadog_provider;
    use std::sync::atomic::Ordering;

    use super::test_support::{healthy_agent, recovering_agent};
    use super::{Exporting, Flush};

    /// For tests where the flush cannot finish.
    const SHORT: Duration = Duration::from_millis(300);
    /// For tests where it does: generous, so a slow CI machine still passes.
    const AMPLE: Duration = Duration::from_secs(20);
    /// Far below the exporter's 30s request timeout.
    const PROMPT: Duration = Duration::from_secs(3);

    /// An agent that accepts connections and never answers.
    async fn unresponsive_agent() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((connection, _)) = listener.accept().await {
                open.push(connection);
            }
        });
        endpoint
    }

    /// A provider exporting to `endpoint` with three ended spans buffered.
    fn exporting_three_spans(endpoint: &str, timeout: Duration) -> Exporting {
        let (provider, stats) =
            datadog_provider("shutdown-test", endpoint, Failures::Report)
                .unwrap();
        let tracer = provider.tracer("test");
        for _ in 0..3 {
            tracer.start("work").end();
        }
        Exporting {
            provider,
            stats,
            timeout,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn buffered_spans_reach_a_healthy_agent() {
        let (endpoint, payloads) = healthy_agent().await;
        let exporting = exporting_three_spans(&endpoint, AMPLE);
        let stats = Arc::clone(&exporting.stats);

        assert_eq!(exporting.flush(), Flush::Completed);
        assert_eq!(payloads.lock().unwrap().len(), 1);
        assert_eq!(stats.undelivered_since(0), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unresponsive_agent_holds_shutdown_only_for_the_timeout() {
        let endpoint = unresponsive_agent().await;
        let exporting = exporting_three_spans(&endpoint, SHORT);

        let started = Instant::now();
        let flush = exporting.flush();

        assert_eq!(
            flush,
            Flush::TimedOut {
                unexported_spans: 3
            }
        );
        assert!(started.elapsed() < PROMPT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spans_an_unreachable_agent_did_not_take_are_reported() {
        // Bound and released, so nothing listens on the port.
        let free_port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let exporting = exporting_three_spans(
            &format!("http://127.0.0.1:{free_port}"),
            AMPLE,
        );

        assert_eq!(
            exporting.flush(),
            Flush::Incomplete {
                unexported_spans: 3
            }
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_outage_that_ended_is_not_reported_again_at_shutdown() {
        let (endpoint, agent_is_down) = recovering_agent().await;
        let exporting = exporting_three_spans(&endpoint, AMPLE);
        // The outage: these three spans are lost, and reported, here.
        exporting.provider.force_flush().unwrap();
        assert_eq!(exporting.stats.failed(), 3);

        agent_is_down.store(false, Ordering::SeqCst);
        let tracer = exporting.provider.tracer("test");
        tracer.start("work").end();

        assert_eq!(exporting.flush(), Flush::Completed);
    }

    /// On a current-thread runtime the export task shares the thread that is
    /// waiting, so nothing is sent. The wait must still end.
    #[tokio::test]
    async fn a_current_thread_runtime_does_not_hang_shutdown() {
        let (endpoint, _payloads) = healthy_agent().await;
        let exporting = exporting_three_spans(&endpoint, SHORT);

        let started = Instant::now();
        let flush = exporting.flush();

        assert_eq!(
            flush,
            Flush::TimedOut {
                unexported_spans: 3
            }
        );
        assert!(started.elapsed() < PROMPT);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::io;
    use std::sync::{Arc, Mutex};

    use std::sync::atomic::{AtomicBool, Ordering};

    use axum::http::StatusCode;
    use axum::{Router, body::Bytes, routing::post};
    use tokio::net::TcpListener;
    use tracing_subscriber::fmt::MakeWriter;

    /// An agent that accepts trace payloads and keeps them. Returns its
    /// endpoint and the payloads received so far.
    pub(crate) async fn healthy_agent() -> (String, Arc<Mutex<Vec<Bytes>>>) {
        let payloads = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&payloads);
        let app = Router::new().route(
            "/v0.5/traces",
            post(move |payload: Bytes| async move {
                received.lock().unwrap().push(payload);
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (endpoint, payloads)
    }

    /// An agent that refuses trace payloads until told it is back up.
    /// Returns its endpoint and the flag that says it is down.
    pub(crate) async fn recovering_agent() -> (String, Arc<AtomicBool>) {
        let down = Arc::new(AtomicBool::new(true));
        let is_down = Arc::clone(&down);
        let app = Router::new().route(
            "/v0.5/traces",
            post(move || async move {
                if is_down.load(Ordering::SeqCst) {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (endpoint, down)
    }

    /// Collects log output in memory.
    #[derive(Clone)]
    pub(crate) struct BufWriter(Arc<Mutex<Vec<u8>>>);

    impl BufWriter {
        pub(crate) fn new() -> Self {
            Self(Arc::new(Mutex::new(Vec::new())))
        }

        pub(crate) fn contents(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl io::Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for BufWriter {
        type Writer = BufWriter;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }
}
