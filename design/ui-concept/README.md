# UI concept

An original design in the spirit of Dia's calm, sidebar-first browsing. It is not a copy of Dia's look or branding. Interactive canvas: <https://claude.ai/artifact/Efs3ybqNJgMjTFQFCiuWRW>

| Screen | Shows |
|---|---|
| `Main.dc.html` | Vertical tabs in a sidebar, workspaces, pinned sites, tab groups. Each tab shows its lifecycle state (live / frozen ❄ / sleeping ☾ / kept awake for audio). Memory meter, per-site shields count in the address field. |
| `CommandBar.dc.html` | Dark theme, Ctrl/⌘-K command bar searching open tabs (with their sleep state), history and commands such as "Sleep other tabs". Interactive: type to filter. |
| `Compact.dc.html` | Horizontal-tabs layout with the memory panel open: per-tab memory and state, reclaimed memory, "Sleep idle tabs", and the never-sleep rule for forms, audio and calls. |

Design tokens used: ground `#E9E8E4`, surface `#FFFFFF`, ink `#2A2A28`, secondary `#5F5E5A`, accent `#3B5BDB`, frozen `#2F6FB0`; Inter for UI text, JetBrains Mono for code. The `.dc.html` files are the canvas sources (they render inside the canvas viewer).
