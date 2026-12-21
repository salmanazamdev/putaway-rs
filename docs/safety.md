# Safety invariants

Putaway touches files people care about. These rules are not preferences;
they are invariants that features and extensions must preserve.

## Non-negotiable rules

1. **Dry-run before apply.** A scan can explain a proposed batch without
   changing any file.
2. **Never overwrite.** If a destination exists, Putaway must choose a safe
   alternative name or send the file to review.
3. **Never auto-delete.** Exact duplicates are reported for review, not
   silently removed.
4. **Uncertain files stay put.** Low confidence means no move.
5. **Incomplete files are ignored.** Partial downloads and files that are
   still changing must become stable before classification.
6. **Every batch is recorded.** History stores the original and destination
   paths needed to reverse an applied batch.
7. **Undo must restore exact paths.** Undo is tested as a core feature, not
   treated as a convenience extra.
8. **Only the executor moves files.** Classifiers, extensions, AI providers,
   and user interfaces return suggestions or intent; they do not perform
   filesystem mutations.
9. **Private configuration stays private.** Real paths, project names, and
   personal rules belong in local configuration, never in public examples or
   test fixtures.
10. **No silent network use.** The core works offline. Optional network or AI
    features must be explicit, disabled by default, and limited to the minimum
    data required.

## Failure behaviour

When Putaway cannot prove that an operation is safe, it should stop that
operation, explain why, and leave the file where it is. A skipped file is a
minor inconvenience; a lost or overwritten file is a trust-breaking bug.

Cross-volume moves, locked files, symlinks, case-sensitive filesystems,
external drives, and permission errors must be handled explicitly and tested
before automatic watching is considered stable.
