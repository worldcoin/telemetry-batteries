//! Initializing twice is an error, not a panic. Its own process: the global
//! subscriber can be installed only once.

use telemetry_batteries::{TelemetryConfig, try_init_with_config};

#[test]
fn a_second_initialization_is_an_error() {
    let _guard = try_init_with_config(TelemetryConfig::default()).unwrap();

    let error = try_init_with_config(TelemetryConfig::default())
        .err()
        .expect("the second initialization fails");

    assert_eq!(
        error.to_string(),
        "a tracing subscriber is already installed"
    );
}
