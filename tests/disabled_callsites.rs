//! An event that neither the log filter nor the span filter wants costs
//! nothing: its fields are not evaluated. Its own process, with one test:
//! callsite interest is shared by every subscriber alive in a process, so
//! another test's subscriber would keep the callsite switched on.

use std::sync::atomic::{AtomicUsize, Ordering};

use telemetry_batteries::LogFormat;
use telemetry_batteries::tracing::layers::datadog::datadog_layer_with_filters;
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filtered_out_event_does_not_evaluate_its_fields() {
    let silence_one_target = Targets::new()
        .with_default(Level::TRACE)
        .with_target("secret", LevelFilter::OFF);

    for filter in [None, Some(silence_one_target)] {
        // Nothing is exported, so the agent is never contacted.
        let (layer, _provider) = datadog_layer_with_filters(
            "disabled-callsites-test",
            "http://127.0.0.1:1",
            LogFormat::DatadogJson,
            "info",
            Targets::new().with_default(Level::INFO),
        )
        .unwrap();
        // The stack the standard initialization installs.
        let subscriber =
            tracing_subscriber::registry().with(filter).with(layer);
        let evaluated = AtomicUsize::new(0);
        let expensive = || evaluated.fetch_add(1, Ordering::Relaxed);

        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..5 {
                tracing::debug!(
                    target: "unrelated_dependency",
                    value = expensive(),
                    "verbose"
                );
            }
        });

        assert_eq!(evaluated.load(Ordering::Relaxed), 0);
    }
}
