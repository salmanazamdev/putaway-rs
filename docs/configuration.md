# Configuration

Putaway is configured with TOML. The format is still pre-alpha and may change
before the first release, but the parser already rejects unknown fields so a
spelling mistake cannot silently disable a rule.

See [`examples/creator.toml`](../examples/creator.toml) for a complete generic
example.

## Top-level settings

```toml
version = 1
mode = "review"
active_project = "video-project"
```

- `version` is the configuration format version. Version `1` is currently
  supported.
- `mode` is `"review"` or `"auto"`. Review is the default.
- `active_project` is the project that receives files when no explicit rule or
  stronger project keyword wins.

## Watch folders

```toml
[watch]
folders = ["~/Downloads", "~/Pictures/Screenshots"]
ignore_extensions = ["crdownload", "part", "tmp"]
stable_for_seconds = 5
```

Watched folders are inboxes. Downloads and screenshots are examples, not a
product boundary; any folder where new working files arrive can be watched.

`ignore_extensions` identifies incomplete files. Extensions are written
without a leading dot. `stable_for_seconds` is how long a file must remain
unchanged before Putaway considers it.

The scanner expands a leading `~` and environment references written as
`%NAME%`, `$NAME`, or `${NAME}`. Configuration values themselves are stored
as written. Only files directly inside a watched folder are scanned; nested
folders are not treated as inboxes.

## Naming

```toml
[naming]
template = "{date}_{project_slug}_{slug}.{ext}"
lowercase = true
```

Supported variables are `{date}`, `{project}`, `{project_slug}`, `{category}`,
`{slug}`, `{seq}`, and `{ext}`. A template must contain `{slug}` and `{ext}`.

## Projects

```toml
[[projects]]
id = "video-project"
name = "Video Project"
slug = "video"
root = "~/Projects/video-project"
keywords = ["video-project", "thumbnail"]

[projects.folders]
screenshot = "evidence"
image = "assets"
```

Project IDs and slugs use lowercase letters, numbers, and single hyphens.
Keywords can override the active project when they match strongly.

`projects.folders` maps a category ID to a folder inside the project. Folder
values must be relative and must not escape the project root with `..` or an
absolute path.

## Categories

```toml
[[categories]]
id = "screenshot"
folder = "evidence"
priority = 900
extensions = ["png"]
keywords = ["stats", "ratings"]
source_folder_contains = ["screenshots"]
action = "organize"
```

A category describes what a file is; the project decides where it lives.
Higher-priority categories are considered first.

Optional image checks are `exact_width`, `exact_height`, and
`require_keyword`. Category actions are `"organize"`, `"review"`, and
`"ignore"`.

## Rules

```toml
[[rules]]
name = "Invoices belong to finance"
priority = 1000
filename_contains = ["invoice", "receipt"]
project = "personal-finance"
category = "document"
action = "move"
```

Rules are explicit user instructions and outrank ordinary classification.
A rule must match by `filename_contains`, `extensions`, or both. It may choose
a `project`, a `category`, and a relative `folder` override.

Rule actions are `"move"`, `"review"`, and `"ignore"`. Even a move rule still
passes through dry-run planning, collision checks, history, and undo.

For compatibility with early design drafts, `destination_project`,
`destination_category`, and `destination_folder` are accepted as aliases for
`project`, `category`, and `folder`.

## Validation

Parsing checks TOML syntax and field names. Validation then checks the
meaning of the configuration and reports all problems it finds, including:

- unsupported versions;
- duplicate project IDs, category IDs, and rule names;
- unknown active-project, project, and category references;
- invalid IDs, extensions, and naming templates;
- empty watch folders, project roots, names, and matchers;
- category and rule folders that escape a project root.

Validation does not create folders or move files.
