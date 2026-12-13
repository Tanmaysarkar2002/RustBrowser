# Architecture Decision Records

Each ADR records one decision, the alternatives considered, and its consequences. Status values: **Proposed** → **Accepted** / **Rejected** → **Superseded by NNNN**.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-rendering-engine.md) | Rendering engine: Chromium via CEF, staged integration | Proposed (pending spikes S1, S7) |
| [0002](0002-rust-responsibility-boundary.md) | Rust owns policy and the browser layer; the engine owns mechanisms | Proposed |
| [0003](0003-ui-technology.md) | UI technology: decided by measured spike | Proposed (pending spike S4) |
| [0004](0004-freeze-before-discard.md) | Tab lifecycle: freeze-first, guarded discard | Accepted (after S2) |
| [0005](0005-page-snapshots.md) | Page snapshots before discard | Accepted |
| [0006](0006-session-file.md) | Sessions as one atomically replaced file | Accepted |
| [0007](0007-groups-and-workspaces.md) | Tab groups and workspaces | Accepted |
| [0008](0008-saved-history.md) | Back/forward history across discards | Accepted |
| [0009](0009-encrypted-page-state.md) | Encrypted page state in the session | Accepted |
| [0010](0010-private-windows.md) | Private windows | Accepted |
| [0011](0011-downloads-and-permissions.md) | Downloads and permission prompts | Accepted |
| [0012](0012-history-and-bookmarks.md) | Browsing history and bookmarks | Accepted |
| [0013](0013-windows-sandbox-host.md) | Windows through CEF's sandbox host | Accepted (pending a first run on Windows) |

Background and evidence: [Phase 1 feasibility study](../01-feasibility-study.md).
