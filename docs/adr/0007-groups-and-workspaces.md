# ADR 0007: Tab groups and workspaces

**Status:** Accepted · **Date:** 2026-12-11

## Context
The sidebar lists every tab of the current workspace. With dozens of tabs the list needs structure. Two levels, as in Dia and Arc:
- **Workspaces** (Main, Work, Travel): separate sets of tabs, one on screen at a time.
- **Groups**: named, coloured, collapsible runs of tabs inside a workspace.

`rb-tabs` already had both in its model, and sessions already saved them (ADR 0006). There was no way to use them.

## Decision
- **One order, groups as runs.** A workspace keeps one tab order. Two rules hold after every change:
  - pinned tabs come first;
  - a group's tabs are next to each other.

  `TabStore::normalize` restores this after any move, keeping the order otherwise, with each group placed where its first tab is. The sidebar renders groups by walking the order, and the session format needs no change.
- **Membership rules.**
  - A pinned tab is never in a group: pinning takes it out, and grouping unpins it.
  - Opening a tab next to a grouped tab puts it in that group.
  - Taking a tab out of its group moves it just after the group.
  - A group goes away with its last tab, as in Chrome. Only the group a tab just left is checked, so session restore, which creates groups before filling them, is unaffected.
- **Switching workspaces** hides the tab on screen; it stays that workspace's remembered tab. It then shows the target's remembered tab, without reloading it if it is still loaded. An empty workspace gets a new tab.
- **Lifecycle across workspaces.** Hidden tabs of every workspace freeze and discard under the normal lifecycle policy (ADR 0004). A workspace you are not using costs little memory, and the memory meter counts all workspaces.
- **Deleting a workspace** closes its tabs. The sidebar asks first, naming the number of tabs. The last workspace cannot be deleted. Deleting the workspace on screen shows the one before it first.
- **Moving a tab to another workspace** appends it there, out of its group. If it was on screen, its neighbour takes its place.
- **Names** are user text: one line, trimmed, at most 40 characters (`ui::clean_name`). The sidebar renders them with `textContent`. Group colours are indexes into a palette of 8 defined by the UI, so themes can restyle them.

## UI
- **Workspace chips** sit under the title. The current one shows its name. "+" adds a workspace and asks for a name. Double-click renames; right-click offers rename and delete.
- **Group headers** have a chevron, a colour dot, the name and a count.
  - Click collapses. A collapsed group still shows its active tab.
  - Double-click or F2 renames.
  - Right-click or "…" offers rename, colour, collapse, ungroup and "close group".
- **The tab menu** adds "Add to new group" (then asks for a name), "Add to ‹group›", "Remove from group" and "Move to ‹workspace›".
- **Drag and drop:**
  - between rows;
  - into a group (onto a member or its header);
  - out of a group (onto the top of the header, or an ungrouped row);
  - onto the pinned area to pin;
  - onto a workspace chip to move the tab there.

  The pin drop zone covers the section header, so starting a drag moves nothing under the pointer.
- **The command bar** adds "Switch to ‹workspace›", "New workspace" and "Add tab to a new group".
- **Keyboard:**
  - arrows move through tabs and group headers;
  - Enter or Left/Right collapse a group;
  - F2 renames;
  - Shift+F10 opens the menu on the focused item;
  - Ctrl+Shift+PageUp/PageDown move the active tab one step. Pinned tabs move among the pinned tabs. In the list, a step across a group's edge first enters or leaves the group, so every position can be reached;
  - Ctrl+1 to Ctrl+8 switch to that workspace, and Ctrl+9 to the last one. Ctrl+Alt is left alone, because it is AltGr on many keyboards.
- **Workspace colour and icon:** the workspace menu has 8 colours and 12 emoji, plus "first letter". Both are saved in the session file as optional fields, so older files still load. The core accepts any icon of at most 16 bytes with no spaces or markup characters (`ui::clean_icon`), and a colour index below 8.

## Alternatives considered
- **A tree (groups as containers, each with its own tab list).** It is more general, but every operation (cycle tabs, close, restore, the lifecycle planner) would have to walk a tree, and the session format would change. One flat order with the run rule gives the same UI.
- **Workspaces as separate windows or profiles.** Separate profiles would isolate cookies, which is a different feature (containers). Workspaces here are an organization tool and share the profile.

## Consequences
- Verified in Ferro (Linux, CEF 158):
  - create, name and colour a group;
  - add tabs to it from the menu and by dragging;
  - collapse it, with the collapsed state surviving a restart;
  - create, rename, switch and delete workspaces;
  - DevTools of a tab hides with its workspace and comes back with it;
  - deleting a workspace closes its pages, and memory drops.
- Tests:
  - `rb-tabs`: order invariant, membership rules, drag cases, keyboard steps reaching every position, workspace moves and removal;
  - `rb-browser`: switching hides and shows the right views without reloading, other workspaces still freeze, removal closes views, closing a group;
  - `ferro`: command parsing, name and icon cleaning, command bar entries;
  - `rb-engine-cef`: the shortcut table, including AltGr;
  - the sidebar page (`apps/ferro/ui-tests/sidebar.js`): 27 checks in headless Chromium, covering rendering, menus, renaming, drag and drop, and workspace colours and icons.
- Also verified live: Ctrl+Shift+PageDown, Ctrl+1/Ctrl+2, and a workspace colour and icon picked from the menu surviving a restart.
