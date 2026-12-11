use std::sync::Arc;
use std::time::Duration;

use eyre::WrapErr as _;
use opentelemetry::trace::{SpanKind, TracerProvider};
#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
use opentelemetry_datadog::{ApiVersion, ModelConfig};
use opentelemetry_sdk::runtime::Tokio;
use opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor;
use opentelemetry_sdk::trace::{
    BatchConfigBuilder, Sampler, SdkTracer, SdkTracerProvider, SpanData,
};
use serde::Serializer;
use serde::ser::SerializeMap;
use time::OffsetDateTime;
use time::macros::format_description;
use tracing::level_filters::LevelFilter;
use tracing::subscriber::Interest;
use tracing::{Event, Subscriber};
use tracing_serde::AsSerde;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{
    FmtContext, FormatEvent, FormatFields, FormattedFields,
};
use tracing_subscriber::layer::Filter;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::config::LogFormat;
use crate::tracing::export::{
    AgentClient, CountingProcessor, Failures, ReportingExporter, SpanStats,
};
use crate::tracing::id_generator::ReducedIdGenerator;
use crate::tracing::{
    WriteAdapter, opentelemetry_span_id, opentelemetry_trace_id,
};

pub fn datadog_layer<S>(
    service_name: &str,
    endpoint: &str,
    log_format: LogFormat,
) -> eyre::Result<(impl Layer<S>, SdkTracerProvider)>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let (provider, _stats) =
        datadog_provider(service_name, endpoint, Failures::Propagate)?;
    opentelemetry::global::set_tracer_provider(provider.clone());
    let otel_layer =
        tracing_opentelemetry::OpenTelemetryLayer::new(tracer(&provider));
    let format_layer = datadog_format_layer(log_format);

    Ok((format_layer.and_then(otel_layer), provider))
}

/// Create a Datadog layer with separate filters for log output and exported spans.
///
/// `log_filter` uses [`EnvFilter`] directives and applies to log lines only.
/// `span_filter` decides which spans reach the Datadog Agent, so verbose
/// dependency spans are not exported just because they exist.
pub fn datadog_layer_with_filters<S>(
    service_name: &str,
    endpoint: &str,
    log_format: LogFormat,
    log_filter: &str,
    span_filter: Targets,
) -> eyre::Result<(impl Layer<S>, SdkTracerProvider)>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let (provider, _stats) =
        datadog_provider(service_name, endpoint, Failures::Propagate)?;
    opentelemetry::global::set_tracer_provider(provider.clone());
    let layer = filtered_layers(
        tracer(&provider),
        log_format,
        log_filter,
        span_filter,
        std::io::stdout,
    );

    Ok((layer, provider))
}

pub(crate) fn tracer(provider: &SdkTracerProvider) -> SdkTracer {
    // Use a static string for the tracer name since provider.tracer() requires 'static
    provider.tracer("telemetry-batteries")
}

/// Log and span layers, each behind its own filter.
pub(crate) fn filtered_layers<S, W>(
    tracer: SdkTracer,
    log_format: LogFormat,
    log_filter: &str,
    span_filter: Targets,
    writer: W,
) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let otel_layer = tracing_opentelemetry::OpenTelemetryLayer::new(tracer)
        .with_filter(span_filter);
    let format_layer = format_layer_with_writer(log_format, writer)
        .with_filter(EnvFilter::new(log_filter));

    format_layer.and_then(otel_layer)
}

/// The layers the standard initialization installs: the filtered log and
/// span layers, with their callsite interest decided by [`CallsiteInterest`].
///
/// Not for the public constructors: a layer that switches callsites off does
/// so for every other layer of the application's subscriber too.
pub(crate) fn standard_layers<S, W>(
    tracer: SdkTracer,
    log_format: LogFormat,
    log_filter: &str,
    span_filter: Targets,
    filter: Option<Targets>,
    writer: W,
) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let interest = CallsiteInterest::new(log_filter, &span_filter, filter);
    filtered_layers(tracer, log_format, log_filter, span_filter, writer)
        .and_then(interest)
}

/// Decides once per callsite whether the log or the span filter could ever
/// want it, in place of the callsite interest of the two per-layer filters.
///
/// A callsite neither wants is switched off for good, so a disabled `debug!`
/// costs one cached check: its fields are not evaluated and its spans are not
/// created.
///
/// Every other callsite consults the filters each time it is hit. Per-layer
/// filters record their verdict in thread-local state when a callsite is
/// checked and read it back when the event arrives. A check that no event
/// follows (`tracing::enabled!`, `log::log_enabled!`) leaves its verdict
/// behind, and a callsite whose interest is cached skips the check, so its
/// next event would be judged by the stale verdict and could be dropped
/// (https://github.com/tokio-rs/tracing/issues/2519). Checking every time
/// overwrites the state first.
///
/// A log filter with span-scoped directives (`[span{field=value}]=level`)
/// gets no such layer: `EnvFilter` enables the spans those directives name
/// through its own cached interest, which re-checking would bypass.
struct CallsiteInterest {
    logs: EnvFilter,
    spans: Targets,
    /// The application's own filter, which sits below these layers. What it
    /// rejects is wanted by nobody, whatever the other two say.
    allowed: Option<Targets>,
}

impl CallsiteInterest {
    fn new(
        log_filter: &str,
        span_filter: &Targets,
        filter: Option<Targets>,
    ) -> Option<Self> {
        let span_scoped = log_filter.contains('[');
        (!span_scoped).then(|| Self {
            // A second instance of the log filter: `EnvFilter` cannot be
            // cloned.
            logs: EnvFilter::new(log_filter),
            spans: span_filter.clone(),
            allowed: filter,
        })
    }

    /// The most verbose level either filter lets through, if both say.
    fn max_level<S>(&self) -> Option<LevelFilter>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        let logs = Filter::<S>::max_level_hint(&self.logs)?;
        let spans = Filter::<S>::max_level_hint(&self.spans)?;
        Some(logs.max(spans))
    }

    fn wanted<S>(&self, metadata: &'static tracing::Metadata<'static>) -> bool
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        let allowed = self.allowed.as_ref().is_none_or(|allowed| {
            !Filter::<S>::callsite_enabled(allowed, metadata).is_never()
        });
        allowed
            && (!Filter::<S>::callsite_enabled(&self.logs, metadata).is_never()
                || !Filter::<S>::callsite_enabled(&self.spans, metadata)
                    .is_never())
    }
}

impl<S> Layer<S> for CallsiteInterest
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn register_callsite(
        &self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> Interest {
        if self.wanted::<S>(metadata) {
            Interest::sometimes()
        } else {
            Interest::never()
        }
    }

    /// For checks that have no callsite, such as those of the `log` bridge:
    /// rejects what is too verbose for both filters.
    fn enabled(
        &self,
        metadata: &tracing::Metadata<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        self.max_level::<S>()
            .is_none_or(|max_level| *metadata.level() <= max_level)
    }

    /// Without it the subscriber has no level hint, and the `log` bridge
    /// forwards records of every level.
    fn max_level_hint(&self) -> Option<LevelFilter> {
        self.max_level::<S>()
    }
}

/// The batch processor spawns its export task on the current Tokio runtime
/// and panics without one.
pub(crate) fn check_runtime() -> eyre::Result<()> {
    eyre::ensure!(
        tokio::runtime::Handle::try_current().is_ok(),
        "exporting spans to Datadog needs a Tokio runtime; initialize telemetry inside one"
    );
    Ok(())
}

#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
pub(crate) fn datadog_provider(
    service_name: &str,
    endpoint: &str,
    failures: Failures,
) -> eyre::Result<(SdkTracerProvider, Arc<SpanStats>)> {
    check_runtime()?;

    // Small hack https://github.com/will-bank/datadog-tracing/blob/30cdfba8d00caa04f6ac8e304f76403a5eb97129/src/tracer.rs#L29
    // Until https://github.com/open-telemetry/opentelemetry-rust-contrib/issues/7 is resolved
    // seems to prevent client reuse and avoid the errors in question
    let dd_http_client = reqwest::ClientBuilder::new()
        .pool_idle_timeout(Duration::from_millis(1))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
        .wrap_err("building the Datadog agent HTTP client")?;

    // Build the exporter manually so we can use a tokio-based BatchSpanProcessor.
    // The default install_batch() spawns a thread without tokio runtime, which causes
    // reqwest to panic when doing DNS resolution.
    let exporter = opentelemetry_datadog::new_pipeline()
        .with_http_client(AgentClient(dd_http_client))
        .with_agent_endpoint(endpoint)
        .with_service_name(service_name)
        .with_api_version(ApiVersion::Version05)
        .with_name_mapping(operation_name)
        .build_exporter()
        // The endpoint is not named: an agent URL can carry credentials.
        .wrap_err("building the Datadog exporter")?;

    // SAFETY(backpressure): The async-runtime BatchSpanProcessor uses a bounded
    // channel with try_send(). When max_queue_size is reached, new spans are
    // silently dropped — never queued with backpressure. This guarantees that
    // application HTTP handlers never block or deadlock due to slow span export.
    //
    // The reqwest client has an explicit 30s timeout to prevent export futures
    // from hanging indefinitely when the Datadog agent is slow or unreachable.
    // The BSP's max_export_timeout acts as a secondary guard via
    // future::select cancellation. It is longer than the client's, so the
    // client's timeout comes first and the failure is counted and reported;
    // a cancelled export future reports nothing.
    //
    // Without these timeouts, a slow/unreachable DD agent causes the export
    // future to hang indefinitely, which can exhaust tokio worker threads
    // shared with application HTTP handlers — deadlocking the runtime.
    let batch_config = BatchConfigBuilder::default()
        .with_max_queue_size(2048)
        .with_max_export_batch_size(512)
        .with_scheduled_delay(Duration::from_secs(5))
        .with_max_export_timeout(Duration::from_secs(35))
        .build();

    let stats = Arc::new(SpanStats::default());
    let exporter =
        ReportingExporter::new(exporter, Arc::clone(&stats), failures);
    let batch_processor = BatchSpanProcessor::builder(exporter, Tokio)
        .with_batch_config(batch_config)
        .build();

    let provider = SdkTracerProvider::builder()
        .with_span_processor(CountingProcessor::new(
            batch_processor,
            Arc::clone(&stats),
        ))
        .with_sampler(Sampler::AlwaysOn)
        .with_id_generator(ReducedIdGenerator)
        .build();

    Ok((provider, stats))
}

/// The Datadog operation name: the kind of work a span is. The resource (the
/// span's own name) says which instance of it.
///
/// The exporter's default is the tracer name, which gives every span of every
/// service the same operation.
#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
fn operation_name<'a>(span: &'a SpanData, _config: &'a ModelConfig) -> &'a str {
    let is_http = span
        .attributes
        .iter()
        .any(|attribute| attribute.key.as_str() == "http.request.method");
    match (&span.span_kind, is_http) {
        (SpanKind::Server, true) => "http.server.request",
        (SpanKind::Client, true) => "http.client.request",
        (SpanKind::Server, false) => "server.request",
        (SpanKind::Client, false) => "client.request",
        (SpanKind::Producer, _) => "producer",
        (SpanKind::Consumer, _) => "consumer",
        (SpanKind::Internal, _) => "internal",
    }
}

/// Create a format layer for Datadog.
///
/// If `log_format` is `DatadogJson`, uses the custom Datadog JSON format with trace correlation.
/// Otherwise, uses the standard tracing-subscriber formats.
pub fn datadog_format_layer<S>(
    log_format: LogFormat,
) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    format_layer_with_writer(log_format, std::io::stdout)
}

fn format_layer_with_writer<S, W>(
    log_format: LogFormat,
    writer: W,
) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let layer = fmt::Layer::new().with_writer(writer);
    match log_format {
        LogFormat::DatadogJson => {
            Box::new(layer.json().event_format(DatadogFormat))
        }
        LogFormat::Pretty => Box::new(
            layer
                .pretty()
                .with_target(false)
                .with_line_number(true)
                .with_file(true),
        ),
        LogFormat::Json => Box::new(layer.json()),
        LogFormat::Compact => Box::new(layer.compact()),
    }
}

/// Custom JSON formatter for Datadog that includes trace correlation fields
/// and propagates span fields into the log output.
///
/// Fields from ancestor spans (set via `#[instrument(fields(...))]` or
/// `tracing::info_span!`) are flattened into each log line. Inner spans
/// override outer spans, and event-level fields override all span fields.
///
/// Output format:
/// ```json
/// {"timestamp":"...","level":"INFO","target":"my_app","request_id":"abc","message":"...","dd.trace_id":"123","dd.span_id":"456"}
/// ```
pub struct DatadogFormat;

impl<S, N> FormatEvent<S, N> for DatadogFormat
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        let meta = event.metadata();

        let span_id = opentelemetry_span_id();
        let trace_id = opentelemetry_trace_id();

        let mut visit = || {
            let mut serializer =
                serde_json::Serializer::new(WriteAdapter::new(&mut writer));
            let mut serializer = serializer.serialize_map(None)?;

            serializer.serialize_entry(
                "timestamp",
                &format_timestamp(OffsetDateTime::now_utc()),
            )?;
            serializer.serialize_entry("level", &meta.level().as_serde())?;
            serializer.serialize_entry("target", meta.target())?;

            // Propagate fields from ancestor spans (outer-to-inner).
            // Inner span fields override outer; event fields override all.
            if let Some(scope) = ctx.event_scope() {
                for span in scope.from_root() {
                    let extensions = span.extensions();
                    if let Some(fields) = extensions.get::<FormattedFields<N>>()
                        && !fields.is_empty()
                        && let Ok(serde_json::Value::Object(fields)) =
                            serde_json::from_str::<serde_json::Value>(fields)
                    {
                        for (key, value) in fields {
                            serializer.serialize_entry(&key, &value)?;
                        }
                    }
                }
            }

            let mut visitor = tracing_serde::SerdeMapVisitor::new(serializer);
            event.record(&mut visitor);
            serializer = visitor.take_serializer()?;

            if let Some(trace_id) = trace_id {
                // The opentelemetry-datadog crate truncates the 128-bit trace-id
                // into a u64 before formatting it.
                let trace_id = format!("{}", trace_id as u64);
                serializer.serialize_entry("dd.trace_id", &trace_id)?;
            }

            if let Some(span_id) = span_id {
                let span_id = format!("{span_id}");
                serializer.serialize_entry("dd.span_id", &span_id)?;
            }

            serializer.end()
        };

        visit().map_err(|_| std::fmt::Error)?;

        writeln!(writer)
    }
}

/// Formats a UTC timestamp as RFC 3339 with a `+00:00` offset and a fractional
/// second of 0, 3, 6 or 9 digits, whichever is the shortest that is lossless.
fn format_timestamp(timestamp: OffsetDateTime) -> String {
    let format =
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]");
    let mut formatted = timestamp
        .format(&format)
        .expect("a UTC timestamp always matches the format description");

    let nanos = timestamp.nanosecond();
    if nanos.is_multiple_of(1_000_000) {
        if nanos != 0 {
            formatted.push_str(&format!(".{:03}", nanos / 1_000_000));
        }
    } else if nanos.is_multiple_of(1_000) {
        formatted.push_str(&format!(".{:06}", nanos / 1_000));
    } else {
        formatted.push_str(&format!(".{nanos:09}"));
    }

    formatted.push_str("+00:00");
    formatted
}

#[cfg(test)]
mod tests {
    use tracing_subscriber::fmt;
    use tracing_subscriber::prelude::*;

    use time::OffsetDateTime;
    use time::macros::datetime;

    use super::{DatadogFormat, format_timestamp};
    use crate::tracing::test_support::BufWriter;

    fn parse_log_line(raw: &str) -> serde_json::Value {
        let line = raw.trim();
        serde_json::from_str(line).expect("log line is not valid JSON")
    }

    #[test]
    fn test_format_timestamp_uses_shortest_lossless_fraction() {
        assert_eq!(
            format_timestamp(datetime!(2026-11-17 10:20:30 UTC)),
            "2026-11-17T10:20:30+00:00"
        );
        assert_eq!(
            format_timestamp(datetime!(2026-11-17 10:20:30.120 UTC)),
            "2026-11-17T10:20:30.120+00:00"
        );
        assert_eq!(
            format_timestamp(datetime!(2026-11-17 10:20:30.000_123 UTC)),
            "2026-11-17T10:20:30.000123+00:00"
        );
        assert_eq!(
            format_timestamp(datetime!(2026-11-17 10:20:30.000_000_123 UTC)),
            "2026-11-17T10:20:30.000000123+00:00"
        );
    }

    #[test]
    fn test_event_timestamp_is_rfc3339_utc() {
        let buf = BufWriter::new();
        let layer = fmt::Layer::new()
            .json()
            .event_format(DatadogFormat)
            .with_writer(buf.clone());
        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("timestamped");
        });

        let log = parse_log_line(&buf.contents());
        let timestamp = log["timestamp"].as_str().unwrap();
        assert!(timestamp.ends_with("+00:00"));
        OffsetDateTime::parse(
            timestamp,
            &time::format_description::well_known::Rfc3339,
        )
        .expect("timestamp is valid RFC 3339");
    }

    #[test]
    fn test_event_without_spans_has_no_span_fields() {
        let buf = BufWriter::new();
        let layer = fmt::Layer::new()
            .json()
            .event_format(DatadogFormat)
            .with_writer(buf.clone());

        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("bare event");
        });

        let log = parse_log_line(&buf.contents());
        assert_eq!(log["message"], "bare event");
        assert!(log.get("dd.trace_id").is_none());
    }

    #[test]
    fn test_span_fields_propagated_to_event() {
        let buf = BufWriter::new();
        let layer = fmt::Layer::new()
            .json()
            .event_format(DatadogFormat)
            .with_writer(buf.clone());

        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("my_span", request_id = "abc-123");
            let _guard = span.enter();
            tracing::info!("inside span");
        });

        let log = parse_log_line(&buf.contents());
        assert_eq!(log["message"], "inside span");
        assert_eq!(log["request_id"], "abc-123");
    }

    #[test]
    fn test_nested_span_fields_inner_overrides_outer() {
        let buf = BufWriter::new();
        let layer = fmt::Layer::new()
            .json()
            .event_format(DatadogFormat)
            .with_writer(buf.clone());

        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            let outer = tracing::info_span!(
                "outer",
                shared = "from_outer",
                outer_only = "yes"
            );
            let _outer_guard = outer.enter();
            let inner = tracing::info_span!(
                "inner",
                shared = "from_inner",
                inner_only = "yes"
            );
            let _inner_guard = inner.enter();
            tracing::info!("nested event");
        });

        let log = parse_log_line(&buf.contents());
        assert_eq!(log["message"], "nested event");
        assert_eq!(log["shared"], "from_inner");
        assert_eq!(log["outer_only"], "yes");
        assert_eq!(log["inner_only"], "yes");
    }

    #[test]
    fn test_event_fields_override_span_fields() {
        let buf = BufWriter::new();
        let layer = fmt::Layer::new()
            .json()
            .event_format(DatadogFormat)
            .with_writer(buf.clone());

        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("my_span", user = "from_span");
            let _guard = span.enter();
            tracing::info!(user = "from_event", "with override");
        });

        let log = parse_log_line(&buf.contents());
        assert_eq!(log["message"], "with override");
        assert_eq!(log["user"], "from_event");
    }

    mod filters {
        use opentelemetry::trace::TracerProvider as _;
        use opentelemetry_sdk::trace::{
            InMemorySpanExporter, SdkTracerProvider, SpanData,
        };
        use tracing::level_filters::LevelFilter;
        use tracing::{Level, Subscriber};
        use tracing_subscriber::filter::Targets;
        use tracing_subscriber::prelude::*;

        use super::{BufWriter, parse_log_line};
        use crate::config::{LogFormat, TelemetryConfig};
        use crate::tracing::filtered_registry;
        use crate::tracing::layers::datadog::{
            CallsiteInterest, standard_layers,
        };
        use crate::tracing::middleware::{
            RequestSpanFields, make_span_from_request,
            make_span_from_request_with,
        };

        struct Telemetry {
            logs: BufWriter,
            spans: InMemorySpanExporter,
            // Dropping the provider shuts the exporter down.
            _provider: SdkTracerProvider,
        }

        impl Telemetry {
            /// The layers `init` installs for Datadog, writing to memory.
            fn subscriber(
                log_filter: &str,
                span_filter: Targets,
            ) -> (impl Subscriber + Send + Sync, Self) {
                Self::subscriber_with_filter(log_filter, span_filter, None)
            }

            fn subscriber_with_filter(
                log_filter: &str,
                span_filter: Targets,
                filter: Option<Targets>,
            ) -> (impl Subscriber + Send + Sync, Self) {
                let logs = BufWriter::new();
                let spans = InMemorySpanExporter::default();
                let provider = SdkTracerProvider::builder()
                    .with_simple_exporter(spans.clone())
                    .build();
                let layers = standard_layers(
                    provider.tracer("test"),
                    LogFormat::DatadogJson,
                    log_filter,
                    span_filter,
                    filter.clone(),
                    logs.clone(),
                );

                (
                    filtered_registry(filter).with(layers),
                    Self {
                        logs,
                        spans,
                        _provider: provider,
                    },
                )
            }

            fn exported(&self) -> Vec<SpanData> {
                self.spans.get_finished_spans().unwrap()
            }

            fn exported_names(&self) -> Vec<String> {
                let mut names: Vec<_> = self
                    .exported()
                    .into_iter()
                    .map(|span| span.name.into_owned())
                    .collect();
                names.sort();
                names
            }
        }

        fn default_span_filter() -> Targets {
            TelemetryConfig::default().span_filter
        }

        /// A handler span, a dependency's DEBUG span inside it, and an
        /// application span inside that.
        fn handle_request_through_a_verbose_dependency() {
            let _handler = tracing::info_span!("handler").entered();
            let _transport = tracing::debug_span!(
                target: "rpc_client",
                "transport",
                url = "https://rpc.example/v1/secret-key"
            )
            .entered();
            tracing::debug!(target: "rpc_client", "sending request");
            let _query = tracing::info_span!("query").entered();
        }

        #[test]
        fn verbose_dependency_spans_are_not_exported_by_default() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", default_span_filter());

            tracing::subscriber::with_default(
                subscriber,
                handle_request_through_a_verbose_dependency,
            );

            assert_eq!(telemetry.exported_names(), ["handler", "query"]);
        }

        #[test]
        fn a_span_below_a_dropped_span_is_parented_to_the_exported_ancestor() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", default_span_filter());

            tracing::subscriber::with_default(
                subscriber,
                handle_request_through_a_verbose_dependency,
            );

            let exported = telemetry.exported();
            let span = |name: &str| {
                exported.iter().find(|span| span.name == name).unwrap()
            };
            assert_eq!(
                span("query").parent_span_id,
                span("handler").span_context.span_id()
            );
        }

        /// `EnvFilter` enables the spans a span-scoped directive names
        /// through its cached callsite interest, so those filters keep it.
        #[test]
        fn span_scoped_log_directives_keep_the_filters_own_callsite_interest() {
            let spans = default_span_filter();

            assert!(
                CallsiteInterest::new("info,my_service=debug", &spans, None)
                    .is_some()
            );
            assert!(
                CallsiteInterest::new(
                    "error,[scope{flag=true}]=debug",
                    &spans,
                    None
                )
                .is_none()
            );
        }

        #[test]
        fn trace_context_is_propagated_from_inside_a_dropped_span() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("debug", default_span_filter());

            let headers = tracing::subscriber::with_default(subscriber, || {
                let _handler = tracing::info_span!("handler").entered();
                let _client =
                    tracing::debug_span!(target: "rpc_client", "call")
                        .entered();
                let mut headers = http::HeaderMap::new();
                opentelemetry::global::set_text_map_propagator(
                    opentelemetry_sdk::propagation::TraceContextPropagator::new(
                    ),
                );
                crate::tracing::trace_to_headers(&mut headers);
                headers
            });

            let exported = telemetry.exported();
            let handler =
                exported.iter().find(|span| span.name == "handler").unwrap();
            let context = &handler.span_context;
            assert_eq!(
                headers["traceparent"],
                format!("00-{}-{}-01", context.trace_id(), context.span_id())
            );
        }

        #[test]
        fn a_span_with_a_dropped_explicit_parent_starts_a_new_trace() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", default_span_filter());

            tracing::subscriber::with_default(subscriber, || {
                let _handler = tracing::info_span!("handler").entered();
                let transport =
                    tracing::debug_span!(target: "rpc_client", "transport");
                let _query =
                    tracing::info_span!(parent: &transport, "query").entered();
            });

            let exported = telemetry.exported();
            let span = |name: &str| {
                exported.iter().find(|span| span.name == name).unwrap()
            };
            assert_ne!(
                span("query").span_context.trace_id(),
                span("handler").span_context.trace_id()
            );
        }

        #[test]
        fn the_span_filter_can_export_a_targets_verbose_spans() {
            let span_filter =
                default_span_filter().with_target("rpc_client", Level::DEBUG);
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", span_filter);

            tracing::subscriber::with_default(
                subscriber,
                handle_request_through_a_verbose_dependency,
            );

            assert_eq!(
                telemetry.exported_names(),
                ["handler", "query", "transport"]
            );
        }

        #[test]
        fn the_filter_silences_a_target_in_logs_and_spans() {
            let filter = Targets::new()
                .with_default(Level::TRACE)
                .with_target("rpc_client", LevelFilter::OFF);
            let export_everything = Targets::new().with_default(Level::TRACE);
            let (subscriber, telemetry) = Telemetry::subscriber_with_filter(
                "trace",
                export_everything,
                Some(filter),
            );

            tracing::subscriber::with_default(subscriber, || {
                handle_request_through_a_verbose_dependency();
                tracing::info!("handled");
            });

            assert_eq!(telemetry.exported_names(), ["handler", "query"]);
            let log = parse_log_line(&telemetry.logs.contents());
            assert_eq!(log["message"], "handled");
        }

        /// https://github.com/tokio-rs/tracing/issues/2519: with per-layer
        /// filters, an `enabled!` or `log_enabled!` check that no event
        /// follows left filter state behind, and the next event from an
        /// already seen callsite was dropped.
        #[test]
        fn an_enabled_check_does_not_swallow_the_next_log_line() {
            let (subscriber, telemetry) = Telemetry::subscriber(
                "verbose_target=debug,info",
                default_span_filter(),
            );
            let log_progress = || tracing::info!("progress");

            tracing::subscriber::with_default(subscriber, || {
                log_progress();
                // Wanted by the log filter only, so the two filters disagree.
                let _ =
                    tracing::enabled!(target: "verbose_target", Level::DEBUG);
                log_progress();
            });

            assert_eq!(telemetry.logs.contents().lines().count(), 2);
        }

        #[test]
        fn the_request_span_is_exported_by_default() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", default_span_filter());
            let request = http::Request::get("/orders").body(()).unwrap();

            tracing::subscriber::with_default(subscriber, || {
                let _request = make_span_from_request(&request).entered();
            });

            assert_eq!(telemetry.exported_names(), ["GET"]);
        }

        /// Everything a request leaves behind: its log line and the
        /// attributes of its exported span.
        fn telemetry_of_a_request(
            make_span: impl FnOnce(&http::Request<()>) -> tracing::Span,
        ) -> String {
            let (subscriber, telemetry) =
                Telemetry::subscriber("info", default_span_filter());
            let request =
                http::Request::get("/orders/order-17?access_token=hunter2")
                    .body(())
                    .unwrap();

            tracing::subscriber::with_default(subscriber, || {
                let _request = make_span(&request).entered();
                tracing::info!("handling request");
            });

            let spans = telemetry.exported();
            assert_eq!(spans.len(), 1);
            format!("{}{:?}", telemetry.logs.contents(), spans[0].attributes)
        }

        #[test]
        fn the_request_span_keeps_the_path_and_query_out_of_logs_and_spans() {
            let telemetry = telemetry_of_a_request(make_span_from_request);

            assert!(telemetry.contains("handling request"));
            assert!(!telemetry.contains("hunter2"), "{telemetry}");
            assert!(!telemetry.contains("order-17"), "{telemetry}");
        }

        #[test]
        fn the_request_span_records_the_path_and_query_on_request() {
            let fields =
                RequestSpanFields::new().url_path(true).url_query(true);

            let telemetry = telemetry_of_a_request(|request| {
                make_span_from_request_with(request, fields)
            });

            assert_eq!(telemetry.matches("/orders/order-17").count(), 2);
            assert_eq!(telemetry.matches("access_token=hunter2").count(), 2);
        }

        #[test]
        fn logs_inside_a_dropped_span_correlate_with_the_exported_ancestor() {
            let (subscriber, telemetry) =
                Telemetry::subscriber("debug", default_span_filter());

            tracing::subscriber::with_default(
                subscriber,
                handle_request_through_a_verbose_dependency,
            );

            let log = parse_log_line(&telemetry.logs.contents());
            let exported = telemetry.exported();
            let handler =
                exported.iter().find(|span| span.name == "handler").unwrap();
            let handler_id =
                u64::from_be_bytes(handler.span_context.span_id().to_bytes());
            assert_eq!(log["message"], "sending request");
            assert_eq!(log["dd.span_id"], handler_id.to_string());
        }
    }

    mod operation_names {
        use opentelemetry::KeyValue;
        use opentelemetry::trace::{
            Span as _, SpanKind, Tracer as _, TracerProvider as _,
        };

        use crate::tracing::export::Failures;
        use crate::tracing::layers::datadog::datadog_provider;
        use crate::tracing::test_support::healthy_agent;

        /// Whether the MessagePack payload holds `text` as a whole string:
        /// a short string is its length byte followed by its bytes, so
        /// `server.request` is not found inside `http.server.request`.
        fn contains(payload: &[u8], text: &str) -> bool {
            let mut encoded = vec![0xa0 | text.len() as u8];
            encoded.extend_from_slice(text.as_bytes());
            payload
                .windows(encoded.len())
                .any(|window| window == encoded)
        }

        /// The operation names in the payload the agent receives for one span
        /// of each kind.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn spans_are_named_after_the_kind_of_work() {
            let (endpoint, payloads) = healthy_agent().await;
            let (provider, _stats) =
                datadog_provider("orders", &endpoint, Failures::Report)
                    .unwrap();
            let tracer = provider.tracer("test");
            let http = || KeyValue::new("http.request.method", "GET");

            let spans = [
                (SpanKind::Server, vec![http()]),
                (SpanKind::Client, vec![http()]),
                (SpanKind::Server, vec![]),
                (SpanKind::Client, vec![]),
                (SpanKind::Producer, vec![]),
                (SpanKind::Consumer, vec![]),
                (SpanKind::Internal, vec![]),
            ];
            for (kind, attributes) in spans {
                tracer
                    .span_builder("work")
                    .with_kind(kind)
                    .with_attributes(attributes)
                    .start(&tracer)
                    .end();
            }
            provider.shutdown().unwrap();

            let payloads = payloads.lock().unwrap();
            let payload = payloads.concat();
            for operation in [
                "http.server.request",
                "http.client.request",
                "server.request",
                "client.request",
                "producer",
                "consumer",
                "internal",
            ] {
                assert!(contains(&payload, operation), "{operation}");
            }
            assert!(!contains(&payload, "telemetry-batteries"));
        }
    }
}
