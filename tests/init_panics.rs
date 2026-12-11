//! `init_with_config` panics with the reason when telemetry cannot be set up.

use telemetry_batteries::{TelemetryConfig, init_with_config};

#[test]
#[should_panic(
    expected = "failed to initialize telemetry: exporting spans to Datadog needs a Tokio runtime"
)]
fn initialization_that_cannot_succeed_panics_with_the_reason() {
    // Span export needs a Tokio runtime, and this test has none.
    let _guard = init_with_config(
        TelemetryConfig::builder()
            .service_name("init-panics-test".to_owned())
            .build(),
    );
}
