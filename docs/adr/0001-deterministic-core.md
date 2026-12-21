# ADR 0001: Deterministic core, advisory extensions

## Status

Accepted.

## Context

File organization needs to be predictable and reversible. AI can help with
ambiguous files, but an AI guess should not become an unreviewable filesystem
operation.

## Decision

Putaway's core classifier is deterministic and rule-based. The active project,
explicit rules, project keywords, categories, and metadata produce an
explained suggestion.

Optional extensions, including AI providers, use the same suggestion
interface. Their confidence is capped below explicit user rules, and they
cannot move, rename, overwrite, or delete files. The planner and executor
apply the same safety checks to every suggestion.

## Consequences

- Putaway remains useful with no AI installed.
- Decisions can be tested with golden dry-run plans.
- Repeated approved suggestions can become permanent deterministic rules.
- AI is needed less over time instead of becoming a permanent dependency.
