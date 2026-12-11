//! Datadog tracing initialization.

use crate::config::LogFormat;
use std::time::Duration;

use eyre::WrapErr as _;

use crate::tracing::export::Failures;
use crate::tracing::layers::datadog::{
    datadog_provider, standard_layers, tracer,
};
#[expect(
    deprecated,
    reason = "no OTel-native Datadog exporter replacement yet"
)]
use opentelemetry_datadog::DatadogPropagator;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use super::filtered_registry;

use super::{SdkTracerProvider, TracingShutdownHandle};

pub(crate) const DEFAULT_DATADOG_AGENT_ENDPOINT: &str = "http://localhost:8126";

/// A Datadog exporter that is built but not yet installed.
///
/// Building it is the part of Datadog initialization that can fail on its
/// input (the endpoint) and touches nothing global, so it happens before any
/// global is claimed. Dropping it unused shuts the exporter down within the
/// shutdown timeout.
pub(crate) struct Exporter {
    provider: SdkTracerProvider,
    handle: TracingShutdownHandle,
}

impl Exporter {
    pub(crate) fn build(
        endpoint: Option<&str>,
        service_name: &str,
        shutdown_timeout: Duration,
    ) -> eyre::Result<Self> {
        let endpoint = endpoint.unwrap_or(DEFAULT_DATADOG_AGENT_ENDPOINT);
        let (provider, stats) =
            datadog_provider(service_name, endpoint, Failures::Report)?;

        Ok(Self {
            provider: provider.clone(),
            handle: TracingShutdownHandle::new(
                provider,
                stats,
                shutdown_timeout,
            ),
        })
    }

    /// Installs the subscriber that logs with Datadog trace correlation and
    /// exports spans through this exporter.
    #[expect(
        deprecated,
        reason = "no OTel-native Datadog exporter replacement yet"
    )]
    pub(crate) fn install(
        self,
        log_format: LogFormat,
        log_level: &str,
        span_filter: Targets,
        filter: Option<Targets>,
    ) -> eyre::Result<TracingShutdownHandle> {
        let dd_layer = standard_layers(
            tracer(&self.provider),
            log_format,
            log_level,
            span_filter,
            filter.clone(),
            std::io::stdout,
        );
        filtered_registry(filter)
            .with(dd_layer)
            .try_init()
            .wrap_err("installing the global tracing subscriber")?;

        // Only now that this initialization has won: a failed one must leave
        // the process's tracer provider and propagator as they were.
        opentelemetry::global::set_tracer_provider(self.provider);
        opentelemetry::global::set_text_map_propagator(DatadogPropagator::new());

        Ok(self.handle)
    }
}
