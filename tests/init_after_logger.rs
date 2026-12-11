//! A `log` logger installed before telemetry makes initialization fail with
//! the subscriber already in place. Its own process: both the logger and the
//! subscriber are global.

use telemetry_batteries::{TelemetryConfig, try_init_with_config};

struct Discard;

impl log::Log for Discard {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        false
    }

    fn log(&self, _: &log::Record<'_>) {}

    fn flush(&self) {}
}

#[test]
fn an_earlier_logger_fails_initialization_and_leaves_the_subscriber() {
    log::set_logger(&Discard).unwrap();

    let first = try_init_with_config(TelemetryConfig::default())
        .err()
        .expect("initialization fails after another logger");
    let second = try_init_with_config(TelemetryConfig::default())
        .err()
        .expect("initialization cannot be tried again");

    assert!(format!("{first:#}").contains("set a logger"), "{first:#}");
    assert_eq!(
        second.to_string(),
        "a tracing subscriber is already installed"
    );
}
