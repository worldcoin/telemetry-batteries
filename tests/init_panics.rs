//! `init_with_config` panics with the reason when telemetry cannot be set
//! up, and blames the application's call. Its own process: the panic hook is
//! global.

use std::panic;
use std::sync::{Arc, Mutex};

use telemetry_batteries::{TelemetryConfig, init_with_config};

#[test]
fn initialization_that_cannot_succeed_panics_with_the_reason() {
    let location = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&location);
    panic::set_hook(Box::new(move |info| {
        *seen.lock().unwrap() =
            info.location().map(|at| (at.file().to_owned(), at.line()));
    }));

    // Span export needs a Tokio runtime, and this test has none.
    let call_line = line!() + 2;
    let panic = panic::catch_unwind(|| {
        let _guard = init_with_config(
            TelemetryConfig::builder()
                .service_name("init-panics-test".to_owned())
                .build(),
        );
    })
    .expect_err("initialization panics");
    // Back to the default hook, so a failed assertion below is reported.
    drop(panic::take_hook());
    let location = location.lock().unwrap().take();

    let message = panic.downcast_ref::<String>().expect("a formatted panic");
    assert!(
        message.starts_with(
            "failed to initialize telemetry: exporting spans to Datadog needs a Tokio runtime"
        ),
        "{message}"
    );
    assert_eq!(location, Some((file!().to_owned(), call_line)));
}
