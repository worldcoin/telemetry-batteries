# telemetry-batteries

Batteries-included telemetry for Rust applications. Configure tracing, metrics, and error reporting with a single function call.

## Quick Start

```rust,no_run
#[tokio::main]
async fn main() -> eyre::Result<()> {
    // Initialize from environment variables
    let _guard = telemetry_batteries::init();

    tracing::info!("Hello, telemetry!");

    Ok(())
}
```

`init()` panics when telemetry cannot be set up, for example on an invalid
setting. `try_init()` returns the error instead, and leaves the process as it
was, so another configuration can be tried.

Initialize telemetry before, or instead of, any other `log` logger. With one
already installed, initialization fails after the tracing subscriber is in
place, and cannot be tried again.

The guard must be kept alive for the duration of your application. When dropped, it gracefully shuts down the telemetry providers.

Dropping the guard flushes buffered spans and waits for the agent at most
`shutdown_timeout` (5 seconds by default, set through `TelemetryConfig`). After
that the guard stops waiting and logs a warning with the number of spans not
delivered yet; they are lost if the process then exits. The flush needs a
multi-threaded Tokio runtime: on a current-thread runtime the export task cannot
run while the guard is being dropped.

One case is not flushed: when the span queue is full at shutdown (2048 spans
waiting), it has no room for the shutdown request, and the waiting spans are
reported as lost at once.

A batch the agent does not accept is dropped. The first failure after a
successful export is logged as a warning with its cause; while the outage lasts,
failures are only counted. Two counters go to the configured metrics backend:

| Metric | Meaning |
|--------|---------|
| `telemetry_batteries.spans.exported` | spans delivered to the agent |
| `telemetry_batteries.spans.export_failed` | spans in batches the agent did not accept |

`init()` also installs a global panic hook. Panics are logged with `tracing::error`
and structured fields like `source`, `payload_type`, location, thread, and
backtrace; normal panic unwind/abort behavior is unchanged.

For fatal top-level errors, opt into the same panic path:

```rust,no_run
use telemetry_batteries::TopLevelResultExt;

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let _guard = telemetry_batteries::init();
    run().await.panic_on_top_level_error();
    Ok(())
}

async fn run() -> eyre::Result<()> {
    eyre::bail!("fatal startup error")
}
```

## Configuration

Configuration is done through environment variables for each telemetry
backend. Local pretty logs are enabled by default. Datadog distributed tracing
is enabled automatically when a service name is present:

```bash
DD_SERVICE=my-service cargo run
```

Standard `OTEL_*` variables follow the
[OpenTelemetry SDK environment-variable specification](https://opentelemetry.io/docs/specs/otel/configuration/sdk-environment-variables/)
for the exporters supported by this crate. Empty `OTEL_*` values are treated as
unset. Datadog-specific variables are retained for selecting and connecting to
the Datadog integration.

### Environment Variables

| Variable | Values | Default |
|----------|--------|---------|
| `DD_SERVICE` | string | enables Datadog when set |
| `DD_TRACE_AGENT_URL` | `http://host[:port]`, or `https://` with a TLS feature | derived from `DD_AGENT_HOST` |
| `DD_AGENT_HOST` | hostname or IP | `localhost` |
| `DD_TRACE_AGENT_PORT` | port | `8126` |
| `DD_TRACE_ENABLED` | `true`, `false`, `1`, `0` | `true` |
| `OTEL_TRACES_EXPORTER` | `none` | - |
| `RUST_LOG` | [EnvFilter syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) | `info` |
| `LOG_FORMAT` | `pretty`, `json`, `compact`, `datadog_json` | `pretty`, or `datadog_json` with Datadog |

`OTEL_TRACES_EXPORTER=none` or the Datadog compatibility setting
`DD_TRACE_ENABLED=false` disables distributed span export without disabling log
output. The standard OpenTelemetry setting takes precedence when both are set.
Use `RUST_LOG=off` to disable logs.
`TelemetryConfig::log_filter` sets the log filter in code; it takes precedence
over `RUST_LOG`.

Spans are posted to the agent over HTTP, or over HTTPS when the crate is built
with the `rustls` or `native-tls` feature. A `DD_TRACE_AGENT_URL` that is a Unix
socket (which the Datadog admission controller injects in socket mode), or HTTPS
without one of those features, cannot be used: `DD_AGENT_HOST` and
`DD_TRACE_AGENT_PORT` are used instead when either is set, and otherwise startup
fails if spans would be exported. On Kubernetes, expose the
agent's trace port on the node and pass the node IP as `DD_AGENT_HOST`.

### Exported Spans

Spans at `INFO` and above are exported; `DEBUG` and `TRACE` spans, which
libraries use for their internals, are not. `RUST_LOG` does not affect this: it
filters log output only. Change the selection with `span_filter`:

```rust
use telemetry_batteries::TelemetryConfig;
use telemetry_batteries::reexports::tracing_subscriber::filter::Targets;
use tracing::Level;

let config = TelemetryConfig::builder()
    .service_name("my-service".to_owned())
    .span_filter(
        Targets::new()
            .with_default(Level::INFO)
            .with_target("my_service", Level::DEBUG),
    )
    .build();
```

A span that is not exported is skipped in the trace: its children attach to the
nearest exported ancestor. A span given such a span as its explicit parent
(`parent: &span`) starts a new trace instead.

Trace context handed on from inside a span that is not exported (outgoing
`reqwest` calls, `trace_to_headers`, `extract_span_ids`) is that of the exported
span entered on the current thread. A spawned task whose own span is not
exported has none: give it an `INFO` span, or carry the caller's span over with
`.in_current_span()` while an exported span is the current one.

Known limits, both from per-layer filtering in `tracing-subscriber`
([tokio-rs/tracing#2519](https://github.com/tokio-rs/tracing/issues/2519)):

- A `tracing::enabled!` or `log::log_enabled!` check written inside the field
  expression of an event or span can make that event or span be judged by the
  wrong filter.
- With span-scoped directives in the log filter (`[span{field=value}]=level`), a
  log line that directly follows such a check outside an event can be dropped.

### Datadog Operation Names

A span's name is its Datadog resource. Its operation name comes from the span
kind: `http.server.request` and `http.client.request` for HTTP spans,
`server.request`, `client.request`, `producer`, `consumer`, and `internal` for
the rest. Trace metrics are named after the operation, for example
`trace.http.server.request.hits`.

### Silencing Targets

`filter` is applied before `RUST_LOG` and `span_filter`. What it rejects reaches
neither logs nor exported spans, whatever the environment says. Use it for a
dependency that logs sensitive values, such as URLs holding credentials:

```rust
use telemetry_batteries::TelemetryConfig;
use telemetry_batteries::reexports::tracing_subscriber::filter::{
    LevelFilter, Targets,
};
use tracing::Level;

let config = TelemetryConfig::builder()
    .filter(
        Targets::new()
            .with_default(Level::TRACE)
            .with_target("some_http_client", LevelFilter::OFF),
    )
    .build();
```

`Targets::new()` enables nothing, so start from `with_default`.

### Metrics Configuration

Metrics are configured independently:

| Variable | Values | Default |
|----------|--------|---------|
| `OTEL_METRICS_EXPORTER` | `prometheus`, `statsd`, `none` | `none` |
| `OTEL_EXPORTER_PROMETHEUS_HOST` | IP address or `localhost` | `0.0.0.0` |
| `OTEL_EXPORTER_PROMETHEUS_PORT` | port | `9464` |
| `DD_DOGSTATSD_URL` | `udp://host[:port]` | derived from `DD_AGENT_HOST` |
| `DD_DOGSTATSD_PORT` | port | `8125` |

Prometheus is enabled by `OTEL_METRICS_EXPORTER=prometheus`, while
`OTEL_METRICS_EXPORTER=none` explicitly disables metrics. This crate does not
currently provide the specification's OTLP or console metrics exporters, so it
defaults to `none` instead of the specification's `otlp`.

StatsD is enabled with `OTEL_METRICS_EXPORTER=statsd`. The `statsd` value is a
documented extension because StatsD is not defined by the OpenTelemetry
specification. `DD_DOGSTATSD_URL` configures its UDP endpoint; otherwise it uses
`DD_AGENT_HOST` and `DD_DOGSTATSD_PORT`, defaulting to `localhost:8125`.
Datadog endpoint variables alone do not select the metrics exporter.

StatsD metrics are tagged with Datadog's unified service tags when the variables
are set: `service` from `DD_SERVICE`, `env` from `DD_ENV` and `version` from
`DD_VERSION`. `DD_ENTITY_ID` (set it to the pod UID via `fieldRef: metadata.uid`)
is sent as `dd.internal.entity_id`, which lets the agent attach pod tags to UDP
metrics. Buffered metrics are flushed every 2 seconds and once more when the
`TelemetryGuard` is dropped. The final flush is best effort: a metric recorded
in the last moments before the drop can be lost.

StatsD is sent over UDP only. A `DD_DOGSTATSD_URL` that is a Unix socket (which
the Datadog admission controller injects in socket mode) fails startup when
StatsD is enabled, also when `DD_AGENT_HOST` is set. Unset it or override it
with a `udp://` URL, and expose the agent's DogStatsD port on the node.

The Prometheus listener binds all interfaces by default so a scraper outside the
container can reach it. The OpenTelemetry specification's default is `localhost`.

### Programmatic Configuration

For more control, use the builder pattern:

```rust,no_run
use telemetry_batteries::{
    TelemetryConfig, LogFormat,
    MetricsConfig, MetricsBackend, StatsdConfig,
};

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let config = TelemetryConfig::builder()
        .service_name("my-service".to_owned())
        .log_format(LogFormat::Pretty)
        .tracing_enabled(true)
        .metrics(MetricsConfig::builder()
            .backend(MetricsBackend::Statsd)
            .statsd(StatsdConfig::builder()
                .host("localhost".to_owned())
                .port(8125)
                .build())
            .build())
        .build();

    let _guard = telemetry_batteries::init_with_config(config);

    tracing::info!("Configured programmatically!");

    Ok(())
}
```

## Usage Examples

```bash
# Local development - pretty logs, no span export
cargo run

# Datadog production
DD_SERVICE=my-service cargo run

# Datadog with pretty logs for debugging
DD_SERVICE=my-service LOG_FORMAT=pretty cargo run

# JSON logs without distributed span export (no trace ids in the log lines)
DD_SERVICE=my-service OTEL_TRACES_EXPORTER=none cargo run

# With Prometheus metrics
OTEL_METRICS_EXPORTER=prometheus cargo run

# With DogStatsD metrics through the Datadog Agent
OTEL_METRICS_EXPORTER=statsd \
DD_AGENT_HOST=127.0.0.1 \
DD_DOGSTATSD_PORT=8125 \
cargo run
```

## Distributed Tracing

For distributed tracing with Axum, enable the `axum` feature:

```toml
telemetry-batteries = { version = "0.4", features = ["axum"] }
```

Then use the route-aware constructor:

```rust,ignore
use axum::{routing::get, Router};
use telemetry_batteries::tracing::middleware::TraceLayer;

let app = Router::new()
    .route("/", get(handler))
    .layer(TraceLayer::new_for_axum());
```

The middleware automatically:

- Creates a span for each request
- Names the span from the HTTP method and matched route template
- Records the matched route as `http.route`
- Extracts trace context from incoming headers (e.g., `traceparent`)

Use `TraceLayer::new()` for framework-neutral Tower services. A custom
low-cardinality route template can be supplied with `with_route_extractor`.

The request span's fields are copied onto every log line written inside the
request, so it does not record the request path or query string: a path can
carry identifiers and a query string can carry credentials. Record them where
that is acceptable:

```rust
use telemetry_batteries::tracing::middleware::{RequestSpanFields, TraceLayer};

let layer = TraceLayer::new()
    .with_span_fields(RequestSpanFields::new().url_path(true).url_query(true));
```

A layer applies to the routes added before it. Add health probes after the
layer to leave them untraced; they are polled every few seconds and would
otherwise make up most of a quiet service's traces:

```rust,ignore
let app = Router::new()
    .route("/orders/{id}", get(order))
    .layer(TraceLayer::new_for_axum())
    // Added after the layer: no span.
    .route("/health", get(health))
    .route("/ready", get(ready));
```

Custom span creation:

```rust
use telemetry_batteries::tracing::middleware::TraceLayer;
use tracing::info_span;

let layer = TraceLayer::new().with_make_span(|req| {
    info_span!(
        "http_request",
        method = %req.method(),
        path = %req.uri().path(),
    )
});
```

### Outgoing requests

Inject the current span's trace context into an individual `reqwest` request:

```rust,ignore
use telemetry_batteries::tracing::reqwest::RequestBuilderExt;

let response = reqwest::Client::new()
    .get("https://example.com")
    .inject_trace_context()
    .send()
    .await?;
```

For `reqwest-middleware`, enable the `reqwest-middleware` feature and attach
`TraceContextMiddleware` once to the client:

```rust,ignore
use telemetry_batteries::tracing::reqwest::middleware::TraceContextMiddleware;

let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new())
    .with(TraceContextMiddleware::new())
    .build();
```

This integration propagates the current context but does not create client spans.

## Migrating from 0.4

| 0.4 | Now |
|-----|-----|
| `TELEMETRY_PRESET=datadog`, `TELEMETRY_SERVICE_NAME` | `DD_SERVICE` |
| `TELEMETRY_DATADOG_ENDPOINT` | `DD_TRACE_AGENT_URL`, or `DD_AGENT_HOST` and `DD_TRACE_AGENT_PORT` |
| `TELEMETRY_LOG_LEVEL` | `RUST_LOG` |
| `TELEMETRY_LOG_FORMAT` | `LOG_FORMAT` |
| `TELEMETRY_METRICS_BACKEND` | `OTEL_METRICS_EXPORTER` |
| `TELEMETRY_STATSD_HOST`, `TELEMETRY_STATSD_PORT` | `DD_AGENT_HOST` and `DD_DOGSTATSD_PORT`, or `DD_DOGSTATSD_URL` |
| `TELEMETRY_PROMETHEUS_LISTEN` | `OTEL_EXPORTER_PROMETHEUS_HOST`, `OTEL_EXPORTER_PROMETHEUS_PORT` (default port `9464`, was `9090`) |
| `TelemetryPreset::Datadog` | `service_name` set |
| `TelemetryPreset::None` | `RUST_LOG=off`, and `OTEL_TRACES_EXPORTER=none` where `DD_SERVICE` is set |
| `TELEMETRY_STATSD_PREFIX`, `TELEMETRY_STATSD_FLUSH_INTERVAL_MS` | `StatsdConfig::builder().prefix(..)`, `.flush_interval(..)` |
| `TELEMETRY_PROMETHEUS_MODE=push`, `TELEMETRY_PROMETHEUS_ENDPOINT`, `TELEMETRY_PROMETHEUS_INTERVAL` | `PrometheusConfig::builder().mode(..)`, `.endpoint(..)`, `.interval(..)` |
| `TELEMETRY_OTLP_ENDPOINT`, `TelemetryConfig::otlp_endpoint`, `TelemetryPreset::Otel` | removed; OTLP export was never implemented |
| `datadog_layer_with_log_filter(..)` | `datadog_layer_with_filters(..)`, which also takes the span filter |
| `datadog_layer(..)` returning the layer and provider | returns a `Result` of them |
| `init()?`, `init_with_config(config)?` | `init()` and `init_with_config(config)` return the guard and panic on failure; `try_init()` and `try_init_with_config(config)` return a `Result` |
| Config struct literals | builders (`TelemetryConfig::builder()`); the structs are `#[non_exhaustive]` |
| `metrics` 0.24 | `metrics` 0.25, or `telemetry_batteries::reexports::metrics` |

Behaviour that changes without a code change:

- `DEBUG` and `TRACE` spans are no longer exported. A request span made with
  `trace_span!` or `debug_span!` in a custom `with_make_span` needs `info_span!`,
  or a `span_filter` that admits its target.
- A task spawned inside a `DEBUG` or `TRACE` span no longer propagates trace
  context, because that span is not exported. Use an `INFO` span, or
  `.in_current_span()` while an exported span is the current one.
- The request span no longer records `url.path` and `url.query`. Turn them on
  with `TraceLayer::with_span_fields` where they hold nothing sensitive; with
  Axum, `http.route` holds the matched route template.
- Datadog operation names are no longer `telemetry_batteries`. Monitors and
  dashboards on `trace.telemetry_batteries.*` metrics need the new names, such
  as `trace.http.server.request.*`.
- StatsD metrics carry `service`, `env` and `version` tags and are flushed every
  2 seconds; a `buffer_size` lowered to force flushing can go back to the
  default.
- Dropping the guard waits at most 5 seconds for the agent.

## Cargo Features

| Feature | Default | Description |
|---------|---------|-------------|
| `axum` | No | Route-aware server tracing for Axum applications |
| `metrics-prometheus` | Yes | Prometheus metrics exporter |
| `metrics-statsd` | Yes | StatsD metrics exporter |
| `reqwest-middleware` | No | Automatic outgoing trace-context propagation for `reqwest-middleware` clients |
| `rustls` | No | HTTPS to the Datadog agent, with rustls |
| `native-tls` | No | HTTPS to the Datadog agent, with the platform's TLS library (needs OpenSSL headers to build on Linux) |

## Examples

See the examples directory:

- `basic.rs` - Minimal setup with environment variables
- `axum_tracing.rs` - Axum server with distributed trace propagation

Run the examples:

```bash
# Basic example with local logging
cargo run --example basic

# Basic example with Datadog
DD_SERVICE=test cargo run --example basic

# Axum server with trace propagation
DD_SERVICE=my-api cargo run --features axum --example axum_tracing
```

## License

Unless otherwise specified, all code in this repository is dual-licensed under
either:

- MIT License ([LICENSE-MIT](LICENSE-MIT))
- Apache License, Version 2.0, with LLVM Exceptions ([LICENSE-APACHE](LICENSE-APACHE))

at your option. This means you may select the license you prefer to use.

Any contribution intentionally submitted for inclusion in the work by you, as
defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
