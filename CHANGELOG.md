# Changelog

All notable changes to Putaway will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Initial Rust project skeleton.
- Project principles, contribution guide, and generic creator example.
- Architecture, safety invariants, and initial architecture decision records.
- TOML configuration models, strict parsing, and validation for duplicate IDs,
  broken references, naming templates, and unsafe relative folders.
- Watched-folder scanner with path expansion, deterministic ordering, skipped
  entry reporting, and read-error collection.
- Deterministic slug generation, naming-template rendering, and numbered
  collision names.
- Deterministic classifier with explicit rules, active-project routing,
  confidence scoring, ambiguity handling, and human-readable reasons.
- Dry-run planner with project folder overrides, review-mode handling, and
  destination collision numbering.
- `putaway scan` CLI command with text and JSON dry-run output.
- Safe executor with complete batch preflight, no-overwrite moves,
  cross-device copy fallback, and rollback on partial failure.
- Append-only JSONL batch history and undo that restores exact original
  paths without overwriting.
- Exact duplicate detection that sends duplicate destinations to review.
- `putaway apply`, `putaway history`, and `putaway undo` CLI commands.
- Persistent active-project state with `putaway project list`, `current`,
  `use`, and `clear` commands that do not rewrite TOML configuration.
- Persistent review queue with one-by-one approval/rejection, stale-source
  protection, and history-recorded approved moves.
- Polling watcher with stable-file detection, automatic ready-file moves in
  auto mode, and review queueing for uncertain files.
