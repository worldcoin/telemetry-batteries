# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/worldcoin/telemetry-batteries/compare/v0.4.1...v0.5.0) - 2026-12-11

See "Migrating from 0.4" in the README.

### Added

- [**breaking**] configure telemetry from Datadog and OpenTelemetry variables; `TelemetryPreset` and the `TELEMETRY_*` variables are removed ([#76](https://github.com/worldcoin/telemetry-batteries/pull/76))
- [**breaking**] export spans at INFO and above by default, selectable with `span_filter` ([#88](https://github.com/worldcoin/telemetry-batteries/pull/88))
- [**breaking**] add a target filter that applies to logs and spans ([#89](https://github.com/worldcoin/telemetry-batteries/pull/89))
- [**breaking**] bound the span flush at shutdown with `shutdown_timeout` ([#90](https://github.com/worldcoin/telemetry-batteries/pull/90))
- report span export failures as one warning and counters ([#91](https://github.com/worldcoin/telemetry-batteries/pull/91))
- [**breaking**] name Datadog operations after the span kind ([#92](https://github.com/worldcoin/telemetry-batteries/pull/92))
- [**breaking**] return init errors instead of panicking; config structs are `#[non_exhaustive]`; add `log_filter` ([#94](https://github.com/worldcoin/telemetry-batteries/pull/94))
- [**breaking**] split initialization into panicking `init` and fallible `try_init` ([#111](https://github.com/worldcoin/telemetry-batteries/pull/111))
- support an HTTPS Datadog agent behind optional TLS features ([#109](https://github.com/worldcoin/telemetry-batteries/pull/109))
- *(statsd)* [**breaking**] tag metrics with Datadog service tags and flush on an interval ([#80](https://github.com/worldcoin/telemetry-batteries/pull/80))

### Fixed

- *(deps)* [**breaking**] build against metrics 0.25 ([#87](https://github.com/worldcoin/telemetry-batteries/pull/87))
- replace unmaintained chrono with time ([#98](https://github.com/worldcoin/telemetry-batteries/pull/98))
- *(config)* resolve the agent endpoint the way deployments set it ([#102](https://github.com/worldcoin/telemetry-batteries/pull/102))
- make a failed initialization retryable and flush spans before metrics ([#103](https://github.com/worldcoin/telemetry-batteries/pull/103))
- keep agent URLs out of export errors and report only shutdown losses ([#104](https://github.com/worldcoin/telemetry-batteries/pull/104))
- *(datadog)* make the log and span filters work together ([#105](https://github.com/worldcoin/telemetry-batteries/pull/105))
- follow-ups from the second review round ([#107](https://github.com/worldcoin/telemetry-batteries/pull/107))
- [**breaking**] keep the request path and query string off the request span by default ([#113](https://github.com/worldcoin/telemetry-batteries/pull/113))
- *(stdout)* filter the whole subscriber instead of the fmt layer ([#85](https://github.com/worldcoin/telemetry-batteries/pull/85))
- *(statsd)* send gauge increments and decrements as absolute values ([#81](https://github.com/worldcoin/telemetry-batteries/pull/81))

### Other

- leave health probes untraced by adding them after the layer ([#93](https://github.com/worldcoin/telemetry-batteries/pull/93))
- *(deps)* bump rand and tracing-serde, drop unused dependencies ([#96](https://github.com/worldcoin/telemetry-batteries/pull/96))
- review follow-ups on init, shutdown and endpoint wording ([#114](https://github.com/worldcoin/telemetry-batteries/pull/114))
- test each TLS feature on its own ([#115](https://github.com/worldcoin/telemetry-batteries/pull/115))
- update Backstage catalog ([#86](https://github.com/worldcoin/telemetry-batteries/pull/86))

## [0.4.1](https://github.com/worldcoin/telemetry-batteries/compare/v0.4.0...v0.4.1) - 2026-09-03

### Added

- add route-aware axum tracing ([#78](https://github.com/worldcoin/telemetry-batteries/pull/78))

### Added

- Add route-aware Axum tracing that records `http.route` and names server
  spans from the HTTP method and matched route template.

## [0.4.0](https://github.com/worldcoin/telemetry-batteries/compare/v0.3.2...v0.4.0) - 2026-08-13

### Added

- [**breaking**] bump otel 0.32 deps & reqwest 0.13 ([#77](https://github.com/worldcoin/telemetry-batteries/pull/77))
- propagate traces in reqwest clients ([#74](https://github.com/worldcoin/telemetry-batteries/pull/74))

### Added

- Outgoing trace-context propagation for `reqwest::RequestBuilder` and
  `reqwest-middleware` clients.

## [0.3.2](https://github.com/worldcoin/telemetry-batteries/compare/v0.3.1...v0.3.2) - 2026-06-24

### Other

- remove dead code ([#70](https://github.com/worldcoin/telemetry-batteries/pull/70))
- Nice panic & top level error handling ([#71](https://github.com/worldcoin/telemetry-batteries/pull/71))
- Improve CI workflow ([#68](https://github.com/worldcoin/telemetry-batteries/pull/68))
