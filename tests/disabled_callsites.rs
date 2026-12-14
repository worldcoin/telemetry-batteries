//! An event that neither the log filter nor the span filter wants costs
//! nothing: its fields are not evaluated. Its own process, with one test:
//! callsite interest is shared by every subscriber alive in a process, so
//! another test's subscriber would keep the callsite switched on.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use telemetry_batteries::{TelemetryConfig, init_with_config};
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filtered_out_event_does_not_evaluate_its_fields() {
    // Datadog export with logs and spans at INFO and one silenced target.
    // Nothing is exported, so the agent is never contacted.
    let _guard = init_with_config(
        TelemetryConfig::builder()
            .service_name("disabled-callsites-test".to_owned())
            .datadog_endpoint("http://127.0.0.1:1".to_owned())
            .log_filter("info".to_owned())
            // With a `filter`, the per-layer filters alone would keep every
            // callsite switched on.
            .filter(
                Targets::new()
                    .with_default(Level::TRACE)
                    .with_target("secret", LevelFilter::OFF),
            )
            .shutdown_timeout(Duration::from_millis(100))
            .build(),
    )
    .unwrap();
    let evaluated = AtomicUsize::new(0);
    let expensive = || evaluated.fetch_add(1, Ordering::Relaxed);

    for _ in 0..5 {
        tracing::debug!(
            target: "unrelated_dependency",
            value = expensive(),
            "verbose"
        );
    }

    assert_eq!(evaluated.load(Ordering::Relaxed), 0);
}
