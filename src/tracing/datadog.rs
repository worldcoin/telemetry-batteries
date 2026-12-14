//! Datadog tracing initialization.

use crate::config::LogFormat;
use std::time::Duration;

use eyre::WrapErr as _;

use crate::tracing::export::Failures;
use crate::tracing::layers::datadog::{
    datadog_provider, filtered_layers, tracer,
};
#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
use opentelemetry_datadog::DatadogPropagator;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use super::filtered_registry;

use super::TracingShutdownHandle;

pub(crate) const DEFAULT_DATADOG_AGENT_ENDPOINT: &str = "http://localhost:8126";

/// Initialize Datadog tracing with the given configuration.
///
/// This sets up both logging (with Datadog trace correlation) and span export to the Datadog Agent.
#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
pub(crate) fn init(
    endpoint: Option<&str>,
    service_name: &str,
    log_format: LogFormat,
    log_level: &str,
    span_filter: Targets,
    filter: Option<Targets>,
    shutdown_timeout: Duration,
) -> eyre::Result<TracingShutdownHandle> {
    let endpoint = endpoint.unwrap_or(DEFAULT_DATADOG_AGENT_ENDPOINT);

    let (provider, stats) =
        datadog_provider(service_name, endpoint, Failures::Report)?;
    let dd_layer = filtered_layers(
        tracer(&provider),
        log_format,
        log_level,
        span_filter,
        std::io::stdout,
    );
    filtered_registry(filter)
        .with(dd_layer)
        .try_init()
        .wrap_err("installing the global tracing subscriber")?;

    // Only now that this initialization has won: a failed one must leave the
    // process's tracer provider and propagator as they were.
    opentelemetry::global::set_tracer_provider(provider.clone());
    opentelemetry::global::set_text_map_propagator(DatadogPropagator::new());

    Ok(TracingShutdownHandle::new(
        provider,
        stats,
        shutdown_timeout,
    ))
}
