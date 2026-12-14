//! Prometheus metrics initialization.

use eyre::eyre;
use metrics_exporter_prometheus::PrometheusBuilder;

use crate::config::{PrometheusConfig, PrometheusMode};

/// Initialize Prometheus metrics with the given configuration.
pub(crate) fn init(config: &PrometheusConfig) -> eyre::Result<()> {
    let mut builder = PrometheusBuilder::new();

    builder = match config.mode {
        PrometheusMode::Http => builder.with_http_listener(config.listen),
        PrometheusMode::Push => {
            let endpoint = config.endpoint.as_deref().ok_or_else(|| {
                eyre!("Prometheus push mode needs a push gateway endpoint")
            })?;
            builder.with_push_gateway(
                endpoint,
                config.interval,
                None::<String>,
                None::<String>,
                false, // use_http_post_method - use PUT by default per prometheus spec
            )?
        }
    };

    builder.install()?;
    Ok(())
}
