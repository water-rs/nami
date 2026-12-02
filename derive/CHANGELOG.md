# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0](https://github.com/water-rs/nami/compare/derive-v0.5.0...derive-v0.6.0) - 2026-12-02

### Added

- *(project)* per-field lenses with borrowed reads and field-filtered notifications

### Fixed

- *(derive)* [**breaking**] preserve field visibility and resolve crate path in Project derive

### Other

- require rustc 1.100 for core::mem::DropGuard

## [0.5.0](https://github.com/water-rs/nami/compare/derive-v0.4.0...derive-v0.5.0) - 2026-10-15

### Fixed

- *(project)* name the nami path with `#[project(crate = path)]`, so the derive compiles through a re-export
- *(project)* document the generated projection struct and its fields
- *(collection)* [**breaking**] keep diagnostics out of release builds
- *(s)* resolve the s! expansion through $crate

## [0.4.0](https://github.com/water-rs/nami/compare/derive-v0.3.1...derive-v0.4.0) - 2026-10-05

### Added

- [**breaking**] rename Signal::get to Signal::snapshot

### Other

- Merge remote-tracking branch 'origin/main' into release/nami-0.12

## [0.3.1](https://github.com/water-rs/nami/compare/derive-v0.3.0...derive-v0.3.1) - 2026-08-27

### Other

- release

## [0.3.0](https://github.com/water-rs/nami/compare/derive-v0.2.4...derive-v0.3.0) - 2026-08-27

### Fixed

- [**breaking**] give the derive crate its own breaking version

## [0.2.4](https://github.com/water-rs/nami/compare/derive-v0.2.3...derive-v0.2.4) - 2026-08-25

### Changed

- Update generated signal expressions for the current Nami API.

## [0.2.2](https://github.com/water-rs/nami/compare/derive-v0.2.1...derive-v0.2.2) - 2025-12-05

### Other

- Remove unused dev-dependency 'nami' from Cargo.toml
- Remove unmaintained  dependency by updating nami-derive dev-dependency
- Update dependencies and CI configuration for improved stability and performance
- Replace get_mut with with_mut for improved performance in binding operations
