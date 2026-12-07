//! Internal access for the repository's integration tests, examples, and benchmarks.

// Unit tests run in the CLI target, where paths and the package version resolve
// against the root manifest. This also covers explicit `--all-targets` builds.
#![cfg(not(test))]

include!("../../../src/modules.rs");
