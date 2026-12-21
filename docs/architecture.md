# Architecture

Putaway starts as one Rust package with a library and a CLI. Module
boundaries matter from the beginning, but splitting the project into many
crates before the core is proven would slow development down.

## Modules

```text
src/
  lib.rs          Public library surface
  main.rs         Command-line entry point
  config.rs       Configuration models, parsing, and validation
  model.rs        Projects, categories, files, suggestions, and plans
  scanner.rs      File metadata collection
  classifier.rs   Deterministic classification and reasons
  naming.rs       Deterministic filename rendering
  planner.rs      Dry-run batch construction
  executor.rs     The only layer allowed to move files
  history.rs      Applied batches and undo
  watcher.rs      Watched-folder events and file-stability checks
  review.rs       Uncertain files awaiting a human decision
```

## Decision flow

```text
Watched folders
      ↓
Scanner ──→ Classifier ──→ Planner ──→ Dry-run plan
                              │              │
                              │              ↓
                              │          Human review
                              │              │
                              └──────→ Executor ──→ History / undo
```

The classifier decides what a file probably is. The planner turns decisions
into a proposed batch. The executor is the only layer allowed to change the
filesystem. The CLI and any future tray or menu-bar interface only present
state and collect user intent.

## Classification order

1. Ignore incomplete, temporary, hidden, system, and already-managed files.
2. Apply explicit user rules.
3. Apply strong project keyword overrides.
4. Use the active project.
5. Classify the category using extension, filename, source folder, metadata,
   and category rules.
6. Score confidence and explain every decision with reasons.

Uncertain files are not moved. They remain in place and enter a logical
review queue.

## Extension boundary

Optional classifiers, including AI-based classifiers, return structured
suggestions. They do not receive permission to move, rename, overwrite, or
delete files.

Every suggestion still passes through:

- confidence thresholds;
- collision checks;
- dry-run planning;
- human review where required;
- executor safety checks;
- history and undo.

The first extension stage is Rust traits and Cargo features. An external
process protocol using JSON metadata in and JSON suggestions out may follow.
Dynamic plugins are intentionally deferred until the core is stable.

## Platform boundary

The shared core contains configuration, classification, naming, planning,
execution, history, and review logic.

Platform-specific code is limited to:

- default folders;
- filesystem watching;
- tray or menu-bar interfaces;
- startup behaviour;
- notifications;
- permissions;
- installers, signing, and notarization.

Windows and macOS are supported from the first release direction, with Linux
kept compiling and tested in CI. Core logic must not hard-code one user's
paths or one operating system's directory layout.

## Milestones

1. **Dry-run engine (implemented):** config, scanner, classifier, naming,
   planner, and CLI scan output. Moves nothing.
2. **Safe execution (implemented):** apply without overwriting, append-only
   JSONL history, exact duplicate handling, and undo.
3. **Watcher and review:** stable-file detection, active-project switching,
   review queue, and rule learning from repeated corrections.
4. **Usability:** presets, documentation, installers, and a small tray or
   menu-bar interface.
