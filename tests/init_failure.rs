//! A failed initialization leaves the process able to initialize again. Its
//! own process: the global subscriber can be installed only once.

use telemetry_batteries::{TelemetryConfig, try_init_with_config};

#[test]
fn a_rejected_configuration_does_not_block_a_later_initialization() {
    // Span export needs a Tokio runtime, and this test has none.
    let exporting_without_a_runtime = TelemetryConfig::builder()
        .service_name("init-failure-test".to_owned())
        .build();
    let error = try_init_with_config(exporting_without_a_runtime)
        .err()
        .expect("span export without a runtime is rejected");
    assert_eq!(
        error.to_string(),
        "exporting spans to Datadog needs a Tokio runtime; initialize telemetry inside one"
    );

    #[cfg(feature = "metrics-prometheus")]
    let working = prometheus::rejected_then_working();
    #[cfg(not(feature = "metrics-prometheus"))]
    let working = TelemetryConfig::default();

    let _guard =
        try_init_with_config(working).expect("initialization still works");
}

#[cfg(feature = "metrics-prometheus")]
mod prometheus {
    use std::net::{SocketAddr, TcpListener};

    use telemetry_batteries::{
        MetricsBackend, MetricsConfig, PrometheusConfig, PrometheusMode,
        TelemetryConfig, try_init_with_config,
    };

    fn with_prometheus(prometheus: PrometheusConfig) -> MetricsConfig {
        MetricsConfig::builder()
            .backend(MetricsBackend::Prometheus)
            .prometheus(prometheus)
            .build()
    }

    fn free_address() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    }

    /// Fails three initializations that involve Prometheus, then returns a
    /// Prometheus configuration that must still work: it would not if one of
    /// the failures had installed the metrics recorder.
    pub(super) fn rejected_then_working() -> TelemetryConfig {
        let push_without_a_gateway = TelemetryConfig::builder()
            .metrics(with_prometheus(
                PrometheusConfig::builder()
                    .mode(PrometheusMode::Push)
                    .build(),
            ))
            .build();
        let error = try_init_with_config(push_without_a_gateway)
            .err()
            .expect("push mode without an endpoint is rejected");
        assert_eq!(
            error.to_string(),
            "Prometheus push mode needs a push gateway endpoint"
        );

        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let listen_on_a_taken_port = TelemetryConfig::builder()
            .metrics(with_prometheus(
                PrometheusConfig::builder()
                    .listen(taken.local_addr().unwrap())
                    .build(),
            ))
            .build();
        let _error = try_init_with_config(listen_on_a_taken_port)
            .err()
            .expect("a metrics listener on a taken port is rejected");

        // The exporter is built, and fails, before metrics are set up.
        let export_to_an_invalid_endpoint = TelemetryConfig::builder()
            .service_name("init-failure-test".to_owned())
            .datadog_endpoint("http://bad host:8126".to_owned())
            .metrics(with_prometheus(
                PrometheusConfig::builder().listen(free_address()).build(),
            ))
            .build();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(async {
                try_init_with_config(export_to_an_invalid_endpoint)
            })
            .err()
            .expect("an invalid agent endpoint is rejected");
        assert_eq!(error.to_string(), "building the Datadog exporter");

        TelemetryConfig::builder()
            .metrics(with_prometheus(
                PrometheusConfig::builder().listen(free_address()).build(),
            ))
            .build()
    }
}
