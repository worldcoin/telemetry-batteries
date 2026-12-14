//! The public Datadog layer leaves other layers of the application's
//! subscriber alone: an event its filters reject still reaches them. Its own
//! process: callsite interest is shared by every subscriber alive in one.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use telemetry_batteries::LogFormat;
use telemetry_batteries::tracing::layers::datadog::datadog_layer_with_filters;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::Context;
use tracing_subscriber::prelude::*;

struct CountEvents(Arc<AtomicUsize>);

impl<S: Subscriber> tracing_subscriber::Layer<S> for CountEvents {
    fn on_event(&self, _event: &Event<'_>, _ctx: Context<'_, S>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sibling_layer_sees_events_the_datadog_filters_reject() {
    let (datadog, _provider) = datadog_layer_with_filters(
        "public-layer-test",
        "http://127.0.0.1:1",
        LogFormat::DatadogJson,
        "info",
        Targets::new().with_default(Level::INFO),
    )
    .unwrap();
    let events = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry()
        .with(CountEvents(Arc::clone(&events)))
        .with(datadog);

    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!("for the sibling only");
    });

    assert_eq!(events.load(Ordering::Relaxed), 1);
}
