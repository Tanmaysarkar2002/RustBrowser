# ADR 0006: Sessions as one atomically replaced file

**Status:** Accepted · **Date:** 2026-12-11

## Context
Open tabs, pinned tabs, groups and workspaces must survive a restart and a crash. The feasibility study (§8.7) planned an append-only session journal in SQLite (WAL), compacted when idle.

Today a session is small: a few hundred bytes per tab, under 100 KB for a few hundred tabs. It changes a few times a minute at most, because only opening, closing, moving, pinning and navigating tabs change it.

## Decision
- **One file.** The session is one JSON file, `session.json` in the profile directory (`$XDG_DATA_HOME/ferro`). It holds, per workspace: its name, groups, tabs in display order (URL, title, pinned, "never sleep", group), and the tab that was showing.
- **Atomic writes.** Each save writes `session.json.tmp`, flushes it to disk, renames the old file to `session.json.bak`, renames the new one into place, and flushes the directory.
- **Crash safety.** A crash at any point leaves a complete file, either the main one or the backup, and loading falls back to the backup. A damaged pair is moved aside (`.damaged-<time>`), not overwritten.
- **When to save.** The shell saves on change, at most every 2 s, and once more when the window closes. Change is detected by comparing the serialized session with the last one written. That costs microseconds per tick and needs no dirty flags spread through the code.
- **Restore.** Every restored tab is Unloaded. Only the tab that was showing loads. URLs given on the command line open as new tabs, and the first one is shown.
- **Versioning.** Files carry a `version`. New fields get defaults; only breaking changes bump the version. A file from a newer version is neither restored nor overwritten.
- **Privacy.** The file is readable by the user only (0600 on Unix). It holds no form data, page state or history (see below).
- **Opting out.** `--no-session` turns sessions off, and `--session=PATH` uses another file. Scenarios never touch the session.

## What is not in the session
- **Form snapshots** (ADR 0005). They stay in memory until there is encrypted storage.
- **Back/forward history.** CEF does not expose a way to restore it (patch P1). Across discards, the engine keeps it in memory (ADR 0008).
- **Lifecycle states and page signals.** They describe a running page.

## Alternatives considered
- **SQLite journal, as in the study.** It suits large, frequently changing data such as history and per-site statistics, which will arrive with `rb-profile`. For the session alone it adds a C dependency, a schema and compaction, and gains nothing at this size. Revisit if session writes become measurable, or once history lives in SQLite anyway and the session can share it.
- **Serializing `TabStore` directly.** That ties the file format to in-memory types and ids. The explicit `Session` format uses indexes, so ids are regenerated on load and the model can change freely.

## Consequences
- Verified in Ferro:
  - four tabs, two of them pinned, survived a `kill -9`, because the periodic save had already run;
  - the next start restored the tabs, the pins and the active tab, loading only the active tab.
- Unit tests cover:
  - the round trip;
  - tolerance of bad data (`javascript:` URLs dropped, bad indexes ignored);
  - backup fallback, including a crash between the two renames;
  - refusing newer formats;
  - quarantining damaged files;
  - file permissions.
