//! Stdout tracing initialization.

use crate::config::LogFormat;
use crate::tracing::{TracingShutdownHandle, filtered_registry};
use eyre::WrapErr as _;
use tracing::Subscriber;
use tracing_subscriber::{
    EnvFilter, Layer, filter::Targets, fmt, fmt::MakeWriter,
    layer::SubscriberExt, util::SubscriberInitExt,
};

/// Initialize stdout tracing with the specified format and log level.
///
/// Note: For `DatadogJson` format without Datadog span export, this falls back to
/// standard JSON format since trace correlation requires the OpenTelemetry layer.
pub(crate) fn init(
    format: LogFormat,
    log_level: &str,
    filter: Option<Targets>,
) -> eyre::Result<TracingShutdownHandle> {
    subscriber(format, log_level, filter, std::io::stdout)
        .try_init()
        .wrap_err("installing the global tracing subscriber")?;

    Ok(TracingShutdownHandle::empty())
}

fn subscriber<W>(
    format: LogFormat,
    log_level: &str,
    filter: Option<Targets>,
    writer: W,
) -> impl Subscriber + Send + Sync
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let layer = fmt::layer().with_writer(writer);
    let layer: Box<dyn Layer<_> + Send + Sync> = match format {
        LogFormat::Pretty => Box::new(
            layer
                .pretty()
                .with_target(false)
                .with_line_number(true)
                .with_file(true),
        ),
        // DatadogJson without the Datadog backend falls back to standard JSON
        // since trace correlation requires the OpenTelemetry layer.
        LogFormat::Json | LogFormat::DatadogJson => Box::new(layer.json()),
        LogFormat::Compact => Box::new(layer.compact()),
    };

    // The log filter is applied to the whole subscriber, not to the fmt
    // layer: a per-layer filter loses the event or span that follows a
    // `log::log_enabled!` call
    // (https://github.com/tokio-rs/tracing/issues/2519).
    filtered_registry(filter)
        .with(EnvFilter::new(log_level))
        .with(layer)
}

#[cfg(test)]
mod tests {
    use tracing::Level;
    use tracing::level_filters::LevelFilter;
    use tracing_subscriber::filter::Targets;

    use super::subscriber;
    use crate::config::LogFormat;
    use crate::tracing::test_support::BufWriter;

    #[test]
    fn the_filter_silences_a_target_whatever_the_log_level() {
        let logs = BufWriter::new();
        let filter = Targets::new()
            .with_default(Level::TRACE)
            .with_target("rpc_client", LevelFilter::OFF);
        let subscriber =
            subscriber(LogFormat::Json, "trace", Some(filter), logs.clone());

        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(
                target: "rpc_client",
                "request to https://rpc.example/v1/secret-key failed"
            );
            tracing::info!("handled");
        });

        let lines: Vec<serde_json::Value> = logs
            .contents()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["fields"]["message"], "handled");
    }
}
