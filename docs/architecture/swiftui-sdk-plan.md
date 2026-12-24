# Optional SwiftUI client

The client uses the Rust SDK as its source of truth. The CLI and SDK remain
usable without the app, a service, or a network connection. This is a design
for a future client; no Swift bindings or app are shipped here.

## Contract and bridge

Start the bridge after the SDK configuration, report schema and cancellation
semantics have compatibility tests. Evaluate a small versioned C ABI or UniFFI
against those contracts before adding a binding dependency. Expose opaque run
and cancellation handles, owned result buffers with an explicit release
function, and typed errors. Do not pass Rust references or unwind across the
boundary. Keep report schema versions and unknown fields visible to clients.

Use `Optimizer::simulate` for previews and `Optimizer::optimize_with_progress`
for explicitly confirmed runs. Run work off the main actor. Progress events
are advisory and run on the calling thread: copy and dispatch them to the
main actor, allowing coalescing. A cloned `CancellationToken` requests a
cooperative stop; keep the run handle alive until it returns its report or
error. Never infer completion from a progress event alone.

## User flow and checks

Offer folder selection, a preview with reasons and uncertainty, explicit
confirmation before changes, progress and cancellation, and a report with
recovery guidance. Profiles change cost settings without relaxing safety rules.
Store local preferences separately from the index. Do not start background
optimization without explicit activation.

Before release, exercise bridge ownership and cancellation under repeated
runs, validate reports against CLI output for the same fixture, and test
permissions, partial failures and recovery on native macOS. Check accessibility
and keyboard navigation in the app. Keep core integration tests independent
of SwiftUI.
