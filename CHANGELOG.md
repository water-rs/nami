# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.14.0](https://github.com/water-rs/nami/compare/v0.13.0...v0.14.0) - 2026-12-02

### Added

- *(collection)* add StateList::bindings() identity-keyed element bindings
- *(zip)* add flat n-ary SignalTuple::zip and extend FlattenMap to 14 elements
- *(project)* per-field lenses with borrowed reads and field-filtered notifications
- *(collection)* add CollectionExt::len_signal and is_empty_signal
- *(collection)* add StateList::move_item and StateList::position
- *(core)* implement constant Signal for core::ops range types
- add the scan combinator for stateful once-per-change steps

### Fixed

- *(binding)* [**breaking**] make equal_to write through and remove condition and then
- *(derive)* [**breaking**] preserve field visibility and resolve crate path in Project derive
- [**breaking**] str_contains borrows its pattern instead of capturing its type
- [**breaking**] derived signals no longer capture the receiver's lifetime
- *(signal)* keep a Scan's upstream watch alive for as long as any watch

### Other

- *(collection)* [**breaking**] rename StateList to BindingList and StateListBindings to ElementBindings
- *(collection)* cover detached, reidentified, and batch unwind paths for StateList::bindings
- Merge remote-tracking branch 'origin/main' into feat/67-project-field-lens
- Merge remote-tracking branch 'origin/main' into feat/67-project-field-lens
- Merge remote-tracking branch 'origin/main' into feat/68-collection-len-signal
- Merge remote-tracking branch 'origin/main' into feat/67-project-field-lens
- Merge remote-tracking branch 'origin/main' into feat/68-collection-len-signal
- Merge remote-tracking branch 'origin/main' into feat/68-collection-len-signal
- Merge remote-tracking branch 'origin/main' into refactor/93-into-signal-static
- *(signal)* [**breaking**] bound IntoSignal by 'static, provide into_computed, and remove IntoComputed
- *(binding)* restore binding(impl Into<T>), Binding::container, and typed constructors
- *(binding)* [**breaking**] replace container and typed constructors with Binding::new and typed binding()
- Merge remote-tracking branch 'origin/main' into fix/69-binding-equal-to-writable
- Merge remote-tracking branch 'origin/main' into feat/4370-project-visibility
- *(collection)* [**breaking**] rename List to StateList
- implement constant Signal for NonZero and 128-bit integers
- Merge branch 'main' into drop-machete-unused-deps
- replace the cargo-machete job with cargo::unused_dependencies
- require rustc 1.100 for core::mem::DropGuard
- [**breaking**] remove OnDrop in favor of core::mem::DropGuard
- release from main and retire dev
- drop the typos check

## [0.13.0](https://github.com/water-rs/nami/compare/v0.12.0...v0.13.0) - 2026-10-15

### Added

- *(batch)* coalesce watcher notifications with nami::batch
- *(signal)* add Signal::with_ref, a borrowing read
- *(collection)* [**breaking**] rename Collection::len to count, drop is_empty, add with_range
- *(collection)* [**breaking**] List mutators take &mut self; warn on reentrant mutation
- *(collection)* [**breaking**] notify collection watchers only on actual changes
- *(collection)* [**breaking**] give Collection its own Id type; index ids for immutable sequences
- *(collection)* [**breaking**] pass collection watchers a borrowed slice
- *(collection)* [**breaking**] let collection watcher guards move their range in place
- *(collection)* [**breaking**] identify items through Identifiable instead of an identity parameter
- *(list)* [**breaking**] accept any identity in List::new and default to ByIndex
- *(collection)* [**breaking**] identify items by id and report changes by id

### Fixed

- *(project)* name the nami path with `#[project(crate = path)]`, so the derive compiles through a re-export
- *(project)* document the generated projection struct and its fields
- *(collection)* [**breaking**] keep diagnostics out of release builds
- *(collection)* flag duplicate ids across the whole snapshot
- *(list)* drop the redundant must_use on iter
- *(s)* resolve the s! expansion through $crate

### Other

- *(binding)* [**breaking**] make Binding and Computed one pointer wide
- *(binding)* lend Container values without cloning
- *(watcher)* divan notify benches and extra zero-alloc tests (part of #39)
- *(collection)* compute ids lazily and match small middles linearly
- *(collection)* criterion benchmarks for the id diff
- *(collection)* fix shadowing test bindings
- *(collection)* [**breaking**] rename Collection::get/id to get_item/get_id
- *(collection)* drop redundant clone in with_range test
- *(collection)* update copy-on-write note for borrowed watchers
- *(collection)* [**breaking**] make Collection::id a required method
- build nami and nami-core for a bare-metal target in CI
- *(watcher)* allocation-free notify path
- pass the release pull request's gate without CI

## [0.12.0](https://github.com/water-rs/nami/compare/v0.11.2...v0.12.0) - 2026-10-05

### Added

- *(collection)* [**breaking**] notifications carry a typed CollectionChange
- implement constant Signal for kurbo types behind a kurbo feature
- [**breaking**] rename BindingMailbox::get/get_as to snapshot/snapshot_as
- [**breaking**] rename Signal::get to Signal::snapshot
- add on_unimplemented diagnostics to Signal, Collection, IntoSignal and IntoComputed ([#18](https://github.com/water-rs/nami/pull/18))

### Fixed

- *(ci)* repair lint checks and trusted publishing
- *(distinct)* make Distinct::new const
- *(distinct)* deduplicate per watcher, not across clones
- *(async_signal)* keep debounce/throttle upstream alive for the watch's lifetime
- *(watcher)* drop cancelled watcher after releasing inner borrow

### Other

- Merge remote-tracking branch 'origin/main' into release/nami-0.12
- let the PR source gate accept release-plz release branches ([#22](https://github.com/water-rs/nami/pull/22))
- prebuilt cargo-outdated + incremental/debuginfo trims ([#20](https://github.com/water-rs/nami/pull/20))
- narrow push trigger to integration branches
- run tests with cargo nextest ([#17](https://github.com/water-rs/nami/pull/17))
- publish to crates.io via OIDC trusted publishing ([#13](https://github.com/water-rs/nami/pull/13))
- gate pull requests into main so only dev may merge ([#14](https://github.com/water-rs/nami/pull/14))
- add rust-cache to dep-check workflow
- add weekly dependency check workflow

## [0.11.2](https://github.com/water-rs/nami/compare/v0.11.1...v0.11.2) - 2026-08-27

### Other

- release

## [0.11.1](https://github.com/water-rs/nami/compare/v0.11.0...v0.11.1) - 2026-08-27

### Fixed

- [**breaking**] give the derive crate its own breaking version

## [0.11.0](https://github.com/water-rs/nami/compare/v0.10.1...v0.11.0) - 2026-08-25

### Added

- *(core)* Observe the reactive graph behind an opt-in feature.
- Add atomic list replacement and signal-backed reactive collections.
- Implement `Signal` for fixed-size arrays.

### Changed

- **Breaking:** Rename the string signal helpers so they no longer shadow slice methods.
- Upgrade the executor and reactive dependency stack.
- Remove renderer-owned local-binding hooks in favor of explicit signal state.

### Fixed

- Keep graph observation safe when a signal is dropped during thread teardown.
- Prevent `Distinct::watch` from double-borrowing its watcher state.

## [0.10.0](https://github.com/water-rs/nami/compare/v0.9.1...v0.10.0) - 2026-01-22

### Other

- Add usize and isize bindings
- Use macro to add typed Binding constructors

## [0.9.1](https://github.com/water-rs/nami/compare/v0.9.0...v0.9.1) - 2025-12-05

### Added

- Extend Signal trait to support Option and Result types with appropriate watch and get methods
- Introduce Distinct signal implementation to notify only on value changes

### Other

- Remove unused dev-dependency 'nami' from Cargo.toml
- Update git release name format in release configuration
- Remove changelog configuration from release settings
- Remove outdated file update configuration from release settings
- Update release configuration by removing default commit message template
- Remove unmaintained  dependency by updating nami-derive dev-dependency
- Add rust-cache action to CI workflow for improved build caching
- Update CI workflow to include lockfile generation before security audit
- Update CI workflow permissions for enhanced security and access control
- Update dependencies and CI configuration for improved stability and performance
- Optimize Signal trait implementation and enhance SignalStream constructor for better performance
- Add release configuration and update CI workflows for improved release management
- Revise SignalStream implementation to utilize async channels and improve polling logic
