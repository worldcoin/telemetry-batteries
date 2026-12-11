//! Configuration types for telemetry initialization.

use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use bon::Builder;
use eyre::eyre;
use tracing::Level;
use tracing_subscriber::filter::Targets;

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFormat {
    /// Pretty-printed human-readable output.
    Pretty,
    /// JSON-formatted output (default).
    #[default]
    Json,
    /// Compact single-line output.
    Compact,
    /// JSON with dd.trace_id/dd.span_id for Datadog log correlation.
    DatadogJson,
}

impl LogFormat {
    fn from_str(s: &str) -> eyre::Result<Self> {
        match s.to_lowercase().as_str() {
            "pretty" => Ok(Self::Pretty),
            "json" => Ok(Self::Json),
            "compact" => Ok(Self::Compact),
            "datadog" | "datadog_json" | "datadogjson" => Ok(Self::DatadogJson),
            _ => Err(eyre!(
                "invalid LOG_FORMAT: expected 'pretty', 'json', 'compact', or 'datadog_json', got '{s}'"
            )),
        }
    }
}

/// Metrics backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetricsBackend {
    /// Prometheus metrics exporter.
    Prometheus,
    /// StatsD metrics exporter.
    Statsd,
    /// Disable metrics (default).
    #[default]
    None,
}

impl MetricsBackend {
    fn from_otel_exporter(s: &str) -> eyre::Result<Self> {
        match s.to_lowercase().as_str() {
            "prometheus" => Ok(Self::Prometheus),
            "statsd" => Ok(Self::Statsd),
            "none" => Ok(Self::None),
            _ => Err(eyre!(
                "unsupported OTEL_METRICS_EXPORTER: expected 'prometheus', 'statsd', or 'none', got '{s}'"
            )),
        }
    }
}

/// Prometheus export mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrometheusMode {
    /// Run HTTP listener for scraping (default).
    #[default]
    Http,
    /// Push metrics to push gateway.
    Push,
}

/// Prometheus-specific configuration.
#[derive(Debug, Clone, Builder)]
#[non_exhaustive]
pub struct PrometheusConfig {
    /// Export mode (http listener or push gateway).
    #[builder(default)]
    pub mode: PrometheusMode,

    /// Listen address for HTTP mode.
    #[builder(default = default_prometheus_listen())]
    pub listen: SocketAddr,

    /// Push gateway endpoint.
    pub endpoint: Option<String>,

    /// Push interval in seconds.
    #[builder(default = Duration::from_secs(10))]
    pub interval: Duration,
}

impl Default for PrometheusConfig {
    fn default() -> Self {
        Self {
            mode: PrometheusMode::default(),
            listen: default_prometheus_listen(),
            endpoint: None,
            interval: Duration::from_secs(10),
        }
    }
}

/// All interfaces, so a scraper outside the container can reach it, on the
/// OpenTelemetry Prometheus exporter's port.
fn default_prometheus_listen() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PROMETHEUS_PORT)
}

const DEFAULT_PROMETHEUS_PORT: u16 = 9464;

/// StatsD-specific configuration.
#[derive(Debug, Clone, Builder)]
#[non_exhaustive]
pub struct StatsdConfig {
    /// StatsD server host.
    #[builder(default = "localhost".to_owned())]
    pub host: String,

    /// StatsD server port.
    #[builder(default = 8125)]
    pub port: u16,

    /// Metric name prefix.
    pub prefix: Option<String>,

    /// Queue size for the exporter.
    #[builder(default = 5000)]
    pub queue_size: usize,

    /// Buffer size for the exporter.
    #[builder(default = 1024)]
    pub buffer_size: usize,

    /// Tags added to every metric, e.g. Datadog's unified service tags.
    #[builder(default)]
    pub default_tags: Vec<(String, String)>,

    /// How often buffered metrics are sent. Zero sends only when the buffer is full.
    #[builder(default = DEFAULT_STATSD_FLUSH_INTERVAL)]
    pub flush_interval: Duration,
}

/// Below the Datadog agent's 10s flush, so a sample lands in the interval it was recorded in.
const DEFAULT_STATSD_FLUSH_INTERVAL: Duration = Duration::from_secs(2);

impl Default for StatsdConfig {
    fn default() -> Self {
        Self {
            host: "localhost".to_owned(),
            port: 8125,
            prefix: None,
            queue_size: 5000,
            buffer_size: 1024,
            default_tags: Vec::new(),
            flush_interval: DEFAULT_STATSD_FLUSH_INTERVAL,
        }
    }
}

/// Metrics configuration.
#[derive(Debug, Clone, Builder, Default)]
#[non_exhaustive]
pub struct MetricsConfig {
    /// Metrics backend to use.
    #[builder(default)]
    pub backend: MetricsBackend,

    /// Prometheus-specific configuration.
    #[builder(default)]
    pub prometheus: PrometheusConfig,

    /// StatsD-specific configuration.
    #[builder(default)]
    pub statsd: StatsdConfig,
}

/// Main telemetry configuration.
#[derive(Debug, Clone, Builder)]
#[non_exhaustive]
pub struct TelemetryConfig {
    /// Service name. Setting it enables the Datadog integration.
    pub service_name: Option<String>,

    /// Override the default log format.
    pub log_format: Option<LogFormat>,

    /// Log filter in [`EnvFilter`](tracing_subscriber::EnvFilter) syntax, for
    /// example `info,my_service=debug`. When unset, `RUST_LOG` is used, and
    /// `info` if that is unset too.
    pub log_filter: Option<String>,

    /// Datadog Agent endpoint.
    /// Defaults to http://localhost:8126.
    pub datadog_endpoint: Option<String>,

    /// Whether distributed spans should be exported to Datadog.
    ///
    /// This does not disable log output. Use `RUST_LOG=off` to disable logs.
    #[builder(default = true)]
    pub tracing_enabled: bool,

    /// Which spans are exported, by target and level. Defaults to `INFO` and
    /// above for every target, so dependency `DEBUG` and `TRACE` spans stay
    /// local. Log output is filtered separately, by `RUST_LOG`.
    ///
    /// ```
    /// use telemetry_batteries::reexports::tracing_subscriber::filter::Targets;
    /// use tracing::Level;
    ///
    /// // Also export this crate's DEBUG spans.
    /// let span_filter = Targets::new()
    ///     .with_default(Level::INFO)
    ///     .with_target("my_service", Level::DEBUG);
    /// ```
    #[builder(default = default_span_filter())]
    pub span_filter: Targets,

    /// A filter applied before `RUST_LOG` and `span_filter`: what it rejects
    /// reaches neither logs nor exported spans, whatever the environment
    /// says. Use it for targets that must stay silent, such as a client
    /// library that logs URLs holding credentials.
    ///
    /// `Targets::new()` enables nothing, so start from a default level:
    ///
    /// ```
    /// use telemetry_batteries::reexports::tracing_subscriber::filter::{
    ///     LevelFilter, Targets,
    /// };
    /// use tracing::Level;
    ///
    /// let filter = Targets::new()
    ///     .with_default(Level::TRACE)
    ///     .with_target("some_http_client", LevelFilter::OFF);
    /// ```
    pub filter: Option<Targets>,

    /// How long dropping the [`TelemetryGuard`](crate::TelemetryGuard) waits
    /// for buffered spans to reach the agent. Spans still unsent after that
    /// are dropped with a warning, so an unresponsive agent cannot hold up
    /// process exit.
    #[builder(default = DEFAULT_SHUTDOWN_TIMEOUT)]
    pub shutdown_timeout: Duration,

    /// Metrics configuration.
    #[builder(default)]
    pub metrics: MetricsConfig,
}

/// A healthy agent takes the final batch in milliseconds; this leaves most of
/// Kubernetes' 30s termination grace period to the application.
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

fn default_span_filter() -> Targets {
    Targets::new().with_default(Level::INFO)
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            service_name: None,
            log_format: None,
            log_filter: None,
            datadog_endpoint: None,
            tracing_enabled: true,
            span_filter: default_span_filter(),
            filter: None,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            metrics: MetricsConfig::default(),
        }
    }
}

impl TelemetryConfig {
    /// Whether the Datadog integration is enabled.
    pub fn datadog_enabled(&self) -> bool {
        self.service_name
            .as_deref()
            .is_some_and(|service_name| !service_name.trim().is_empty())
    }

    /// Get the effective log format based on the enabled backend and override.
    pub fn effective_log_format(&self) -> LogFormat {
        self.log_format.unwrap_or(if self.datadog_enabled() {
            LogFormat::DatadogJson
        } else {
            LogFormat::Pretty
        })
    }

    /// Get the log level from environment or default.
    ///
    /// Checks `RUST_LOG` and defaults to "info".
    pub fn log_level_from_env() -> String {
        std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_owned())
    }

    /// The log filter in effect: `log_filter`, else `RUST_LOG`, else `info`.
    pub fn effective_log_filter(&self) -> String {
        self.log_filter
            .clone()
            .unwrap_or_else(Self::log_level_from_env)
    }
}

impl TelemetryConfig {
    /// Load configuration from environment variables.
    ///
    /// # Environment Variables
    ///
    /// ## Logging and distributed tracing
    ///
    /// | Variable | Values | Default |
    /// |----------|--------|---------|
    /// | `DD_SERVICE` | string | enables Datadog when set |
    /// | `DD_TRACE_AGENT_URL` | `http://` url, `https://` with a TLS feature | derived from `DD_AGENT_HOST` |
    /// | `DD_AGENT_HOST` | hostname/IP | `localhost` |
    /// | `DD_TRACE_AGENT_PORT` | port | `8126` |
    /// | `DD_TRACE_ENABLED` | true/false/1/0 | `true` |
    /// | `OTEL_TRACES_EXPORTER` | none | - |
    /// | `RUST_LOG` | EnvFilter syntax | `info` |
    /// | `LOG_FORMAT` | pretty/json/compact/datadog_json | (from backend) |
    ///
    /// ## Metrics configuration
    ///
    /// | Variable | Values | Default |
    /// |----------|--------|---------|
    /// | `OTEL_METRICS_EXPORTER` | prometheus/statsd/none | `none` |
    /// | `OTEL_EXPORTER_PROMETHEUS_HOST` | IP or `localhost` | `0.0.0.0` |
    /// | `OTEL_EXPORTER_PROMETHEUS_PORT` | port | `9464` |
    /// | `DD_DOGSTATSD_URL` | udp URL | derived from `DD_AGENT_HOST` |
    /// | `DD_DOGSTATSD_PORT` | port | `8125` |
    ///
    /// StatsD metrics are tagged with Datadog's unified service tags when set: `service` from
    /// `DD_SERVICE`, `env` from `DD_ENV`, `version` from `DD_VERSION`, and
    /// `dd.internal.entity_id` from `DD_ENTITY_ID` (the pod UID, which the agent uses to attach
    /// pod tags to UDP metrics).
    pub fn from_env() -> eyre::Result<Self> {
        Self::from_env_with(|name| env::var(name).ok())
    }

    fn from_env_with(
        get: impl Fn(&str) -> Option<String>,
    ) -> eyre::Result<Self> {
        let service_name = get("DD_SERVICE")
            .filter(|service_name| !service_name.trim().is_empty());
        let tracing_enabled = match non_empty(get("OTEL_TRACES_EXPORTER")) {
            Some(value) if value.eq_ignore_ascii_case("none") => false,
            Some(value) => {
                return Err(eyre!(
                    "unsupported OTEL_TRACES_EXPORTER: only 'none' is supported, got '{value}'"
                ));
            }
            None => non_empty(get("DD_TRACE_ENABLED"))
                .map(|value| parse_bool("DD_TRACE_ENABLED", &value))
                .transpose()?
                .unwrap_or(true),
        };

        let log_format = non_empty(get("LOG_FORMAT"))
            .map(|s| LogFormat::from_str(&s))
            .transpose()?;

        let exporting = service_name.is_some() && tracing_enabled;
        let datadog_endpoint = trace_agent_endpoint(&get, exporting)?;
        // --- Metrics configuration ---
        let backend = non_empty(get("OTEL_METRICS_EXPORTER"))
            .map(|value| MetricsBackend::from_otel_exporter(&value))
            .transpose()?
            .unwrap_or_default();

        let prometheus = if backend == MetricsBackend::Prometheus {
            let default = default_prometheus_listen();
            let ip = non_empty(get("OTEL_EXPORTER_PROMETHEUS_HOST"))
                .map(|host| parse_prometheus_host(&host))
                .transpose()?
                .unwrap_or(default.ip());
            let port = non_empty(get("OTEL_EXPORTER_PROMETHEUS_PORT"))
                .map(|value| {
                    parse_port("OTEL_EXPORTER_PROMETHEUS_PORT", &value)
                })
                .transpose()?
                .unwrap_or(default.port());
            PrometheusConfig {
                listen: SocketAddr::new(ip, port),
                ..PrometheusConfig::default()
            }
        } else {
            PrometheusConfig::default()
        };

        let statsd = if backend == MetricsBackend::Statsd {
            let (host, port) = match non_empty(get("DD_DOGSTATSD_URL")) {
                Some(url) => parse_dogstatsd_url(&url)?,
                None => {
                    let host = non_empty(get("DD_AGENT_HOST"))
                        .unwrap_or_else(|| "localhost".to_owned());
                    let port = non_empty(get("DD_DOGSTATSD_PORT"))
                        .map(|value| parse_port("DD_DOGSTATSD_PORT", &value))
                        .transpose()?
                        .unwrap_or(8125);
                    (host, port)
                }
            };
            StatsdConfig {
                host,
                port,
                default_tags: statsd_default_tags(&get),
                ..StatsdConfig::default()
            }
        } else {
            StatsdConfig::default()
        };

        let metrics = MetricsConfig {
            backend,
            prometheus,
            statsd,
        };

        Ok(Self {
            service_name,
            log_format,
            log_filter: None,
            datadog_endpoint,
            tracing_enabled,
            span_filter: default_span_filter(),
            filter: None,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            metrics,
        })
    }
}

/// Datadog unified service tags and entity ID, skipping unset or empty ones.
fn statsd_default_tags(
    get: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    [
        ("service", "DD_SERVICE"),
        ("env", "DD_ENV"),
        ("version", "DD_VERSION"),
        ("dd.internal.entity_id", "DD_ENTITY_ID"),
    ]
    .into_iter()
    .filter_map(|(tag, name)| {
        let value = non_empty(get(name))?;
        Some((tag.to_owned(), value))
    })
    .collect()
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn parse_port(name: &str, value: &str) -> eyre::Result<u16> {
    value
        .parse()
        .map_err(|_| eyre!("invalid {name}: expected u16, got '{value}'"))
}

fn parse_prometheus_host(host: &str) -> eyre::Result<IpAddr> {
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    host.parse().map_err(|_| {
        eyre!(
            "invalid OTEL_EXPORTER_PROMETHEUS_HOST: expected an IP address or 'localhost', got '{host}'"
        )
    })
}

/// Where spans are sent, or `None` for the default agent address.
///
/// The exporter posts over plain HTTP. A `DD_TRACE_AGENT_URL` it cannot use
/// (a Unix socket, as the Datadog admission controller injects in socket
/// mode, or HTTPS) gives way to `DD_AGENT_HOST`. With no host to fall back to
/// it is an error, but only when spans would be exported at all.
fn trace_agent_endpoint(
    get: impl Fn(&str) -> Option<String>,
    exporting: bool,
) -> eyre::Result<Option<String>> {
    let url = non_empty(get("DD_TRACE_AGENT_URL"));
    if let Some(url) = url.as_deref().filter(|url| is_usable_agent_url(url)) {
        return Ok(Some(url.to_owned()));
    }
    if !exporting {
        // Nothing will use the endpoint, so nothing about it is an error.
        return Ok(None);
    }

    // Read only now, so a stray value does not fail a deployment whose
    // endpoint comes from the URL.
    let host = non_empty(get("DD_AGENT_HOST"));
    let port = non_empty(get("DD_TRACE_AGENT_PORT"))
        .map(|value| parse_port("DD_TRACE_AGENT_PORT", &value))
        .transpose()?;
    let from_host = (host.is_some() || port.is_some()).then(|| {
        let host = host.as_deref().unwrap_or("localhost");
        format!("http://{}:{}", url_host(host), port.unwrap_or(8126))
    });

    if url.is_some() && from_host.is_none() {
        // The value is not echoed: an agent URL can carry credentials.
        eyre::bail!(
            "unsupported DD_TRACE_AGENT_URL: expected http://host[:port], \
             or https:// with the `rustls` or `native-tls` feature; \
             set DD_AGENT_HOST to reach the agent over HTTP"
        );
    }
    Ok(from_host)
}

/// Whether the exporter can post to `url`: HTTP to a named host, or HTTPS
/// when the crate is built with TLS, judged by the URL parser the exporter
/// itself uses.
fn is_usable_agent_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        let scheme_supported = match url.scheme() {
            "http" => true,
            "https" => HTTPS_SUPPORTED,
            _ => false,
        };
        scheme_supported && url.has_host()
    })
}

/// The HTTP client is built without TLS unless one of these features asks
/// for it.
const HTTPS_SUPPORTED: bool =
    cfg!(any(feature = "rustls", feature = "native-tls"));

/// A host as it appears in a URL: IPv6 literals in brackets.
fn url_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn parse_dogstatsd_url(value: &str) -> eyre::Result<(String, u16)> {
    let authority = value.strip_prefix("udp://").ok_or_else(|| {
        eyre!(
            "unsupported DD_DOGSTATSD_URL: expected udp://host[:port], got '{value}'"
        )
    })?;
    let authority = authority.parse::<http::uri::Authority>().map_err(|_| {
        eyre!("invalid DD_DOGSTATSD_URL: expected udp://host[:port], got '{value}'")
    })?;

    // `Authority::port` is `None` for an out-of-range port as well as for a
    // missing one, so read the text after the host instead.
    let port = authority.as_str()[authority.host().len()..]
        .strip_prefix(':')
        .map(|port| parse_port("DD_DOGSTATSD_URL port", port))
        .transpose()?
        .unwrap_or(8125);

    // Without the brackets of an IPv6 literal, which a socket address
    // lookup does not accept.
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();

    Ok((host, port))
}

fn parse_bool(name: &str, value: &str) -> eyre::Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(eyre!(
            "invalid {name}: expected 'true', 'false', '1' or '0', got '{value}'"
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(entries: &[(&str, &str)]) -> eyre::Result<TelemetryConfig> {
        let env = entries
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>();

        TelemetryConfig::from_env_with(|name| env.get(name).cloned())
    }

    #[test]
    fn defaults_to_local_logging_without_span_export_backend() {
        let config = config(&[]).unwrap();

        assert!(!config.datadog_enabled());
        assert_eq!(config.effective_log_format(), LogFormat::Pretty);
        assert!(config.tracing_enabled);
        assert_eq!(config.metrics.backend, MetricsBackend::None);
    }

    #[test]
    fn enables_datadog_when_a_service_name_is_present() {
        let config = config(&[("DD_SERVICE", "accounts-api")]).unwrap();

        assert!(config.datadog_enabled());
        assert_eq!(config.service_name.as_deref(), Some("accounts-api"));
        assert_eq!(config.effective_log_format(), LogFormat::DatadogJson);
        assert!(config.tracing_enabled);
    }

    #[test]
    fn empty_service_names_do_not_enable_datadog() {
        for entries in [vec![("DD_SERVICE", "")], vec![("DD_SERVICE", "  ")]] {
            let config = config(&entries).unwrap();
            assert!(!config.datadog_enabled());
            assert_eq!(config.service_name, None);
        }
    }

    #[test]
    fn datadog_native_flag_can_disable_distributed_tracing() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_ENABLED", "false"),
        ])
        .unwrap();

        assert!(config.datadog_enabled());
        assert!(!config.tracing_enabled);
        assert_eq!(config.effective_log_format(), LogFormat::DatadogJson);
    }

    #[test]
    fn opentelemetry_flag_can_disable_distributed_tracing() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("OTEL_TRACES_EXPORTER", "none"),
        ])
        .unwrap();

        assert!(!config.tracing_enabled);
    }

    #[test]
    fn opentelemetry_trace_exporter_takes_precedence_over_datadog() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_ENABLED", "true"),
            ("OTEL_TRACES_EXPORTER", "none"),
        ])
        .unwrap();

        assert!(!config.tracing_enabled);
    }

    #[test]
    fn rejects_invalid_datadog_boolean_values() {
        let error = config(&[("DD_TRACE_ENABLED", "yes")]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid DD_TRACE_ENABLED: expected 'true', 'false', '1' or '0', got 'yes'"
        );
    }

    #[test]
    fn does_not_read_the_legacy_telemetry_namespace() {
        let config = config(&[
            ("TELEMETRY_SERVICE_NAME", "legacy-service"),
            ("TELEMETRY_LOG_FORMAT", "json"),
        ])
        .unwrap();

        assert!(!config.datadog_enabled());
        assert_eq!(config.service_name, None);
        assert_eq!(config.log_format, None);
    }

    #[test]
    fn configures_prometheus_from_opentelemetry_variables() {
        let config = config(&[
            ("LOG_FORMAT", "compact"),
            ("DD_TRACE_AGENT_URL", "http://agent:8126"),
            ("OTEL_METRICS_EXPORTER", "prometheus"),
            ("OTEL_EXPORTER_PROMETHEUS_HOST", "0.0.0.0"),
            ("OTEL_EXPORTER_PROMETHEUS_PORT", "8080"),
        ])
        .unwrap();

        assert_eq!(config.log_format, Some(LogFormat::Compact));
        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://agent:8126")
        );
        assert_eq!(config.metrics.backend, MetricsBackend::Prometheus);
        assert_eq!(
            config.metrics.prometheus.listen,
            "0.0.0.0:8080".parse().unwrap()
        );
    }

    #[test]
    fn uses_opentelemetry_prometheus_defaults() {
        let config =
            config(&[("OTEL_METRICS_EXPORTER", "prometheus")]).unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::Prometheus);
        assert_eq!(
            config.metrics.prometheus.listen,
            "0.0.0.0:9464".parse().unwrap()
        );
    }

    #[test]
    fn treats_empty_opentelemetry_values_as_unset() {
        let configured = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_ENABLED", "false"),
            ("OTEL_TRACES_EXPORTER", ""),
            ("OTEL_METRICS_EXPORTER", "prometheus"),
            ("OTEL_EXPORTER_PROMETHEUS_HOST", ""),
            ("OTEL_EXPORTER_PROMETHEUS_PORT", ""),
        ])
        .unwrap();

        assert!(!configured.tracing_enabled);
        assert_eq!(configured.metrics.backend, MetricsBackend::Prometheus);
        assert_eq!(
            configured.metrics.prometheus.listen,
            "0.0.0.0:9464".parse().unwrap()
        );

        let config = config(&[("OTEL_METRICS_EXPORTER", "")]).unwrap();
        assert_eq!(config.metrics.backend, MetricsBackend::None);
    }

    #[test]
    fn rejects_unsupported_opentelemetry_exporters() {
        let error = config(&[("OTEL_METRICS_EXPORTER", "otlp")]).unwrap_err();

        assert_eq!(
            error.to_string(),
            "unsupported OTEL_METRICS_EXPORTER: expected 'prometheus', 'statsd', or 'none', got 'otlp'"
        );
    }

    #[test]
    fn configures_statsd_from_datadog_url() {
        let config = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_DOGSTATSD_URL", "udp://metrics:18125"),
        ])
        .unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::Statsd);
        assert_eq!(config.metrics.statsd.host, "metrics");
        assert_eq!(config.metrics.statsd.port, 18125);
    }

    #[test]
    fn configures_statsd_from_datadog_host_and_port() {
        let config = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_AGENT_HOST", "10.20.30.40"),
            ("DD_DOGSTATSD_PORT", "18125"),
        ])
        .unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::Statsd);
        assert_eq!(config.metrics.statsd.host, "10.20.30.40");
        assert_eq!(config.metrics.statsd.port, 18125);
    }

    #[test]
    fn uses_statsd_defaults_when_endpoint_variables_are_empty() {
        let config = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_DOGSTATSD_URL", ""),
            ("DD_AGENT_HOST", ""),
            ("DD_DOGSTATSD_PORT", ""),
        ])
        .unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::Statsd);
        assert_eq!(config.metrics.statsd.host, "localhost");
        assert_eq!(config.metrics.statsd.port, 8125);
    }

    #[test]
    fn tags_statsd_metrics_with_unified_service_tags_and_entity_id() {
        let config = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_SERVICE", "accounts-api"),
            ("DD_ENV", "dev"),
            ("DD_VERSION", ""),
            ("DD_ENTITY_ID", "pod-uid"),
        ])
        .unwrap();

        assert_eq!(
            config.metrics.statsd.default_tags,
            [
                ("service".to_owned(), "accounts-api".to_owned()),
                ("env".to_owned(), "dev".to_owned()),
                ("dd.internal.entity_id".to_owned(), "pod-uid".to_owned()),
            ]
        );
    }

    const AGENT_SOCKET: &str = "unix:///var/run/datadog/apm.socket";

    const UNSUPPORTED_AGENT_URL: &str = "unsupported DD_TRACE_AGENT_URL: expected http://host[:port], \
         or https:// with the `rustls` or `native-tls` feature; \
         set DD_AGENT_HOST to reach the agent over HTTP";

    #[test]
    fn rejects_a_trace_agent_url_the_exporter_cannot_post_to() {
        let error = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", AGENT_SOCKET),
        ])
        .unwrap_err();

        assert_eq!(error.to_string(), UNSUPPORTED_AGENT_URL);
    }

    #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
    #[test]
    fn rejects_an_https_trace_agent_url_without_a_tls_feature() {
        let error = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", "https://agent:8126"),
        ])
        .unwrap_err();

        assert_eq!(error.to_string(), UNSUPPORTED_AGENT_URL);
    }

    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    #[test]
    fn accepts_an_https_trace_agent_url_with_a_tls_feature() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", "https://agent:8126"),
            ("DD_AGENT_HOST", "10.20.30.40"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("https://agent:8126")
        );
    }

    #[test]
    fn a_malformed_trace_agent_url_gives_way_to_the_agent_host() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", "http://["),
            ("DD_AGENT_HOST", "10.20.30.40"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://10.20.30.40:8126")
        );
    }

    #[test]
    fn a_trace_agent_url_with_an_impossible_port_gives_way_to_the_agent_host() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", "http://agent:65536"),
            ("DD_AGENT_HOST", "10.20.30.40"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://10.20.30.40:8126")
        );
    }

    #[test]
    fn no_agent_setting_is_an_error_when_spans_are_not_exported() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_ENABLED", "false"),
            ("DD_TRACE_AGENT_URL", AGENT_SOCKET),
            ("DD_TRACE_AGENT_PORT", "not-a-port"),
        ])
        .unwrap();

        assert_eq!(config.datadog_endpoint, None);
    }

    #[test]
    fn an_unused_agent_port_is_not_validated() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", "http://agent:8126"),
            ("DD_TRACE_AGENT_PORT", "not-a-port"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://agent:8126")
        );
    }

    #[test]
    fn an_unusable_trace_agent_url_gives_way_to_the_agent_host() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", AGENT_SOCKET),
            ("DD_AGENT_HOST", "10.20.30.40"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://10.20.30.40:8126")
        );
    }

    #[test]
    fn an_unusable_trace_agent_url_gives_way_to_the_agent_port() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_URL", AGENT_SOCKET),
            ("DD_TRACE_AGENT_PORT", "9126"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://localhost:9126")
        );
    }

    #[test]
    fn an_unusable_trace_agent_url_is_ignored_when_spans_are_not_exported() {
        for entries in [
            vec![("DD_TRACE_AGENT_URL", AGENT_SOCKET)],
            vec![
                ("DD_SERVICE", "accounts-api"),
                ("OTEL_TRACES_EXPORTER", "none"),
                ("DD_TRACE_AGENT_URL", AGENT_SOCKET),
            ],
        ] {
            assert_eq!(config(&entries).unwrap().datadog_endpoint, None);
        }
    }

    #[test]
    fn the_trace_agent_port_alone_applies_to_the_default_host() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_AGENT_PORT", "9126"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://localhost:9126")
        );
    }

    #[test]
    fn an_ipv6_agent_host_is_bracketed_in_the_endpoint() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_AGENT_HOST", "fd00::1"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://[fd00::1]:8126")
        );
    }

    #[test]
    fn a_dogstatsd_url_with_an_ipv6_host_yields_the_bare_address() {
        let config = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_DOGSTATSD_URL", "udp://[fd00::1]:18125"),
        ])
        .unwrap();

        assert_eq!(config.metrics.statsd.host, "fd00::1");
        assert_eq!(config.metrics.statsd.port, 18125);
    }

    #[test]
    fn empty_datadog_and_log_settings_are_treated_as_unset() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_TRACE_ENABLED", ""),
            ("LOG_FORMAT", ""),
        ])
        .unwrap();

        assert!(config.tracing_enabled);
        assert_eq!(config.log_format, None);
    }

    #[test]
    fn datadog_trace_flag_accepts_zero_and_one() {
        for (value, enabled) in [("0", false), ("1", true)] {
            let config = config(&[
                ("DD_SERVICE", "accounts-api"),
                ("DD_TRACE_ENABLED", value),
            ])
            .unwrap();

            assert_eq!(config.tracing_enabled, enabled);
        }
    }

    #[test]
    fn rejects_a_dogstatsd_url_with_an_invalid_port() {
        let error = config(&[
            ("OTEL_METRICS_EXPORTER", "statsd"),
            ("DD_DOGSTATSD_URL", "udp://agent:70000"),
        ])
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "invalid DD_DOGSTATSD_URL port: expected u16, got '70000'"
        );
    }

    #[test]
    fn the_configured_log_filter_is_used_when_set() {
        let config = TelemetryConfig::builder()
            .log_filter("warn,my_service=debug".to_owned())
            .build();

        assert_eq!(config.effective_log_filter(), "warn,my_service=debug");
    }

    #[test]
    fn datadog_variables_do_not_select_a_metrics_exporter() {
        let config = config(&[
            ("DD_AGENT_HOST", "10.20.30.40"),
            ("DD_DOGSTATSD_URL", "udp://metrics:18125"),
            ("DD_DOGSTATSD_PORT", "18125"),
        ])
        .unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::None);
    }

    #[test]
    fn explicit_none_disables_metrics() {
        let config = config(&[("OTEL_METRICS_EXPORTER", "none")]).unwrap();

        assert_eq!(config.metrics.backend, MetricsBackend::None);
    }

    #[test]
    fn discovers_the_datadog_agent_from_standard_environment_variables() {
        let config = config(&[
            ("DD_SERVICE", "accounts-api"),
            ("DD_AGENT_HOST", "10.20.30.40"),
            ("DD_TRACE_AGENT_PORT", "18126"),
        ])
        .unwrap();

        assert_eq!(
            config.datadog_endpoint.as_deref(),
            Some("http://10.20.30.40:18126")
        );
    }
}
