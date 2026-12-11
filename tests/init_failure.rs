//! A failed initialization leaves the process able to initialize again. Its
//! own process: the global subscriber can be installed only once.

use telemetry_batteries::{
    MetricsBackend, MetricsConfig, PrometheusConfig, PrometheusMode,
    TelemetryConfig, init_with_config,
};

#[test]
fn a_rejected_configuration_does_not_block_a_later_initialization() {
    // Span export needs a Tokio runtime, and this test has none.
    let exporting_without_a_runtime = TelemetryConfig::builder()
        .service_name("init-failure-test".to_owned())
        .build();
    let error = init_with_config(exporting_without_a_runtime)
        .err()
        .expect("span export without a runtime is rejected");
    assert_eq!(
        error.to_string(),
        "exporting spans to Datadog needs a Tokio runtime; initialize telemetry inside one"
    );

    let push_without_a_gateway = TelemetryConfig::builder()
        .metrics(
            MetricsConfig::builder()
                .backend(MetricsBackend::Prometheus)
                .prometheus(
                    PrometheusConfig::builder()
                        .mode(PrometheusMode::Push)
                        .build(),
                )
                .build(),
        )
        .build();
    let error = init_with_config(push_without_a_gateway)
        .err()
        .expect("push mode without an endpoint is rejected");
    assert_eq!(
        error.to_string(),
        "Prometheus push mode needs a push gateway endpoint"
    );

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen_on_a_taken_port = TelemetryConfig::builder()
        .metrics(
            MetricsConfig::builder()
                .backend(MetricsBackend::Prometheus)
                .prometheus(
                    PrometheusConfig::builder()
                        .listen(taken.local_addr().unwrap())
                        .build(),
                )
                .build(),
        )
        .build();
    let _error = init_with_config(listen_on_a_taken_port)
        .err()
        .expect("a metrics listener on a taken port is rejected");

    let _guard = init_with_config(TelemetryConfig::default())
        .expect("initialization still works");
}
