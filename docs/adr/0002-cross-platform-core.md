# ADR 0002: Cross-platform core from the first commit

## Status

Accepted.

## Context

Putaway is intended for Windows and macOS users. Building for one platform
first and porting later would let platform assumptions leak into the core.

## Decision

Use one shared Rust core for configuration, classification, naming, planning,
execution, history, and review. Keep platform-specific behaviour behind a
small platform layer. Run CI on Windows, macOS, and Linux.

## Consequences

- Filesystem differences are discovered early.
- Presets and configuration remain portable where possible.
- Tray, menu-bar, startup, notification, and installer work can differ
  without forking the product.
- A platform may be labelled beta until it has enough real-world testing, but
  it is not a separate codebase.
