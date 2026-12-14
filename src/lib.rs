#![doc = include_str!("../README.md")]

pub mod config;
mod guard;
#[cfg(any(feature = "metrics-prometheus", feature = "metrics-statsd"))]
mod metrics;
mod panic_hook;
mod top_level;
pub mod tracing;

pub use config::{
    LogFormat, MetricsBackend, MetricsConfig, PrometheusConfig, PrometheusMode,
    StatsdConfig, TelemetryConfig,
};
use guard::MetricsHandle;
pub use guard::TelemetryGuard;
pub use top_level::TopLevelResultExt;

// Re-export core telemetry crates so downstream consumers use the same
// version as telemetry-batteries, preventing duplicate-version conflicts.
pub use opentelemetry;
pub use tracing_opentelemetry;

/// Reexports of crates that appear in the public API.
///
/// Using these directly instead of adding them yourself to Cargo.toml will help avoid
/// errors where types have the same name but actually are distinct types from different
/// crate versions.
pub mod reexports {
    #[cfg(any(
        feature = "metrics-prometheus",
        feature = "metrics-statsd"
    ))]
    pub use ::metrics;
    pub use ::opentelemetry;
    pub use ::reqwest;
    #[cfg(feature = "reqwest-middleware")]
    pub use ::reqwest_middleware;
    pub use ::tracing_subscriber;
}

/// Initialize telemetry from environment variables.
///
/// This is the main entry point for most applications. Configuration is loaded
/// from environment variables.
///
/// Returns a [`TelemetryGuard`] that must be kept alive for the duration of
/// the application. When dropped, it gracefully shuts down the tracing provider.
///
/// # Panics
///
/// Panics if telemetry cannot be initialized: see [`try_init`] for the
/// reasons and for a version that returns them as an error.
///
/// # Example
///
/// ```ignore
/// fn main() {
///     let _guard = telemetry_batteries::init();
///
///     tracing::info!("Hello, telemetry!");
/// }
/// ```
#[track_caller]
pub fn init() -> TelemetryGuard {
    // A `match`, because a closure would not pass the caller on to the panic.
    match try_init() {
        Ok(guard) => guard,
        Err(error) => initialization_failed(&error),
    }
}

/// Initialize telemetry from environment variables, returning an error
/// instead of panicking when that fails.
///
/// # Errors
///
/// Returns an error if:
/// - Configuration values are invalid
/// - A requested feature is not compiled in
/// - Backend initialization fails
/// - A tracing subscriber is already installed in this process
pub fn try_init() -> eyre::Result<TelemetryGuard> {
    let config = TelemetryConfig::from_env()?;
    try_init_with_config(config)
}

/// Initialize telemetry with the given configuration.
///
/// Use this when you need programmatic control over the configuration.
/// For most use cases, prefer [`init()`] which loads from environment variables.
///
/// Returns a [`TelemetryGuard`] that must be kept alive for the duration of
/// the application. When dropped, it gracefully shuts down the tracing provider.
///
/// # Panics
///
/// Panics if telemetry cannot be initialized: see [`try_init_with_config`]
/// for the reasons and for a version that returns them as an error.
#[track_caller]
pub fn init_with_config(config: TelemetryConfig) -> TelemetryGuard {
    // A `match`, because a closure would not pass the caller on to the panic.
    match try_init_with_config(config) {
        Ok(guard) => guard,
        Err(error) => initialization_failed(&error),
    }
}

#[track_caller]
fn initialization_failed(error: &eyre::Report) -> ! {
    panic!("failed to initialize telemetry: {error:#}")
}

/// Initialize telemetry with the given configuration, returning an error
/// instead of panicking when that fails.
///
/// # Errors
///
/// Returns an error if:
/// - A requested feature is not compiled in
/// - Backend initialization fails
/// - A tracing subscriber is already installed in this process
///
/// - A `log` logger is already installed in this process
///
/// A failed initialization leaves the process as it was, so it can be tried
/// again with another configuration. The one exception is a `log` logger
/// installed before this call: the tracing subscriber is installed, the
/// bridge that forwards `log` records to it is refused, and the error is
/// returned with the subscriber in place. Initialize telemetry before, or
/// instead of, any other logger.
pub fn try_init_with_config(
    config: TelemetryConfig,
) -> eyre::Result<TelemetryGuard> {
    let log_format = config.effective_log_format();
    let log_level = config.effective_log_filter();
    let datadog_service = config
        .service_name
        .as_deref()
        .filter(|_| config.datadog_enabled() && config.tracing_enabled);

    // Before anything global is installed, so a rejected configuration
    // leaves the process free to initialize again.
    eyre::ensure!(
        !global_subscriber_is_installed(),
        "a tracing subscriber is already installed"
    );
    check_metrics(&config.metrics)?;
    if datadog_service.is_some() {
        tracing::layers::datadog::check_runtime()?;
    }

    // In order of what can fail on its input or on the outside world, and
    // with the subscriber last: once it is installed, a failure could not be
    // retried. The exporter claims nothing global until it is installed.
    let exporter = datadog_service
        .map(|service_name| {
            tracing::datadog::Exporter::build(
                config.datadog_endpoint.as_deref(),
                service_name,
                config.shutdown_timeout,
            )
        })
        .transpose()?;
    let metrics_handle = init_metrics(&config.metrics)?;
    let tracing_handle = match exporter {
        Some(exporter) => exporter.install(
            log_format,
            &log_level,
            config.span_filter,
            config.filter,
        ),
        None => tracing::stdout::init(log_format, &log_level, config.filter),
    }?;

    panic_hook::install();

    Ok(TelemetryGuard::new(Some(tracing_handle), metrics_handle))
}

/// Whether the process already has a global tracing subscriber.
///
/// Asked from a fresh thread: the calling thread may have a scoped default
/// subscriber, which does not stand in the way of installing the global one.
fn global_subscriber_is_installed() -> bool {
    let installed = std::thread::Builder::new()
        .name("telemetry-init".to_owned())
        .spawn(|| {
            ::tracing::dispatcher::get_default(|current| {
                !current.is::<::tracing::subscriber::NoSubscriber>()
            })
        })
        .map(|probe| probe.join());
    // Without an answer, go on: installing the subscriber reports a conflict
    // itself, only later.
    matches!(installed, Ok(Ok(true)))
}

/// Rejects a metrics configuration that cannot work.
fn check_metrics(config: &MetricsConfig) -> eyre::Result<()> {
    match config.backend {
        MetricsBackend::Prometheus => {
            eyre::ensure!(
                cfg!(feature = "metrics-prometheus"),
                "metrics-prometheus feature not compiled in"
            );
            eyre::ensure!(
                config.prometheus.mode != PrometheusMode::Push
                    || config.prometheus.endpoint.is_some(),
                "Prometheus push mode needs a push gateway endpoint"
            );
        }
        MetricsBackend::Statsd => eyre::ensure!(
            cfg!(feature = "metrics-statsd"),
            "metrics-statsd feature not compiled in"
        ),
        MetricsBackend::None => {}
    }
    Ok(())
}

fn init_metrics(config: &MetricsConfig) -> eyre::Result<MetricsHandle> {
    match config.backend {
        MetricsBackend::Prometheus => {
            #[cfg(feature = "metrics-prometheus")]
            {
                metrics::prometheus::init(&config.prometheus)?;
            }
            #[cfg(not(feature = "metrics-prometheus"))]
            {
                eyre::bail!("metrics-prometheus feature not compiled in");
            }
        }
        MetricsBackend::Statsd => {
            #[cfg(feature = "metrics-statsd")]
            {
                return Ok(MetricsHandle {
                    statsd: Some(metrics::statsd::init(&config.statsd)?),
                });
            }
            #[cfg(not(feature = "metrics-statsd"))]
            {
                eyre::bail!("metrics-statsd feature not compiled in");
            }
        }
        MetricsBackend::None => {
            // No metrics initialization
        }
    }

    Ok(MetricsHandle::default())
}
