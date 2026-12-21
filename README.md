# Putaway

**Files in. Projects sorted. No AI required.**

Putaway is a local-first, cross-platform Rust file organizer that renames and
routes new files into the right project folders using your rules and active
project.

> Status: pre-alpha. Dry-run planning, safe apply, append-only history, exact
> duplicate detection, and undo are implemented. Watching is next.

## The idea

Most file organizers ask, “What kind of file is this?”

Putaway also asks, “What project am I working on right now?”

Set an active project once. New screenshots, downloads, documents, audio, and
other working files can then be routed into that project's folders unless an
explicit rule or a stronger project keyword says otherwise. Uncertain files
stay where they are and wait for review instead of being guessed into the
wrong place.

Downloads and screenshots are common starting points, but they are not the
boundary of the product. Putaway is for project-based file organization
wherever new files arrive.

## Principles

1. **Local first** — no account, telemetry, subscription, or network access in
   the core.
2. **Deterministic by default** — the same file, configuration, and active
   project produce the same decision, with human-readable reasons.
3. **Safety before cleverness** — dry-run before apply, never overwrite, never
   auto-delete, and make every applied batch undoable.
4. **Small core, open edges** — optional extensions may suggest a
   classification, but they cannot bypass the planner and executor.
5. **Useful without AI** — Putaway must remain complete if no AI extension is
   installed or enabled.
6. **Cross-platform from the start** — one shared Rust core for Windows and
   macOS, with Linux kept compiling and tested in CI.

**Rules are the law. AI is only an advisor.**

## Planned workflow

```text
Configure projects and folders
        ↓
Set the active project
        ↓
Scan watched folders
        ↓
Review the dry-run plan and its reasons
        ↓
Apply confident matches
        ↓
Undo a batch if anything looks wrong
```

The first usable milestone is deliberately boring: configuration parsing,
scanning, classification, naming, and a dry-run planner that moves nothing.
Safe apply and undo come after the decision engine is proven.

## Example configuration

See [`examples/creator.toml`](examples/creator.toml) for a generic example and
[`docs/configuration.md`](docs/configuration.md) for the current schema. The
parser rejects unknown fields, and validation reports broken references and
unsafe folder paths before any planning happens. The format is not stable yet
and may change before the first release.

## Try the dry run

```bash
cargo run -- scan --config examples/creator.toml
cargo run -- scan --config examples/creator.toml --json
```

The scan command reads the configuration, scans watched folders, classifies
files, and prints proposed destinations with confidence and reasons. It does
not create folders or move files.

## Apply and undo

```bash
cargo run -- apply --config examples/creator.toml
cargo run -- history
cargo run -- undo
```

Apply shows the complete plan and asks for confirmation before moving files.
Review items are skipped unless `--include-review` is supplied after reading
the plan. Every applied batch is recorded in append-only JSONL history, and
undo restores exact original paths without overwriting anything.

## Development

Putaway uses Rust 2024 edition and requires Rust 1.85 or newer.

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

See [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening a pull request.

## License

Licensed under either of:

- Apache License, Version 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE))
- MIT License ([`LICENSE-MIT`](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in Putaway shall be dual licensed as above, without
additional terms or conditions.
