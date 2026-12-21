# Contributing to Putaway

Thanks for helping build a small, trustworthy file organizer.

## Before you start

- Keep changes focused: one feature, fix, or documentation improvement at a
  time.
- Open an issue or design discussion before adding a new way for Putaway to
  move, rename, overwrite, or delete files.
- Do not commit personal configuration, private paths, screenshots, filenames,
  or project names. Public examples must use generic data.
- Classifier changes need tests that show the decision and its reasons.
- Executor and history changes need apply-and-undo integration tests.

## Safety rules

Contributions must preserve these invariants:

- Dry-run before apply.
- Never overwrite an existing file.
- Never auto-delete a file.
- Uncertain files stay where they are.
- Every applied batch is recorded and undoable.
- Extensions and AI integrations may suggest; only the core executor may move
  files.

## Local checks

Run these before opening a pull request:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

## Pull requests

Explain:

1. What changed.
2. Why it belongs in Putaway.
3. How it was tested.
4. Whether it affects configuration compatibility or file-moving safety.

Small, reviewed, well-tested changes are preferred over large rewrites.
