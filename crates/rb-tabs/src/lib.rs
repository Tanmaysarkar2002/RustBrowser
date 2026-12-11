//! The tab model: tabs, groups and workspaces.
//!
//! This is the single source of truth for what the user has open. It knows
//! nothing about the engine; the browser coordinator keeps the two in step.

use rb_core::{GroupId, IdGen, Millis, PageSnapshot, TabId, TabState, WorkspaceId};
use rb_lifecycle::{Signals, TabInfo};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TabError {
    #[error("unknown tab {0}")]
    UnknownTab(TabId),
    #[error("unknown workspace {0}")]
    UnknownWorkspace(WorkspaceId),
    #[error("unknown group {0}")]
    UnknownGroup(GroupId),
    #[error("group {group} belongs to another workspace than tab {tab}")]
    GroupWorkspaceMismatch { tab: TabId, group: GroupId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub workspace: WorkspaceId,
    pub group: Option<GroupId>,
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub state: TabState,
    pub state_since: Millis,
    pub last_active: Millis,
    pub activations: u32,
    pub memory_bytes: Option<u64>,
    pub heavy_site: bool,
    pub signals: Signals,
    /// The page's form fields and scroll position, saved when the tab was
    /// discarded and re-applied when it is restored. Memory only: it may hold
    /// anything the user typed, so sessions do not persist it (yet).
    #[serde(skip)]
    pub snapshot: Option<PageSnapshot>,
}

impl Tab {
    pub fn lifecycle_info(&self) -> TabInfo {
        TabInfo {
            id: self.id,
            state: self.state,
            last_active: self.last_active,
            state_since: self.state_since,
            activations: self.activations,
            memory_bytes: self.memory_bytes,
            heavy_site: self.heavy_site,
            signals: self.signals,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub workspace: WorkspaceId,
    pub name: String,
    /// A palette index, not a raw colour, so themes can restyle groups.
    pub color: u8,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// Display order of the workspace's tabs.
    pub order: Vec<TabId>,
    pub active: Option<TabId>,
}

/// What changed when a tab was activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activation {
    /// The tab that was active in the same workspace before, now hidden.
    pub previous: Option<TabId>,
    /// The state the activated tab was in, which tells the caller what the
    /// engine must do (nothing, show, resume, or reload).
    pub from_state: TabState,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct TabStore {
    tabs: BTreeMap<TabId, Tab>,
    groups: BTreeMap<GroupId, Group>,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    #[serde(skip)]
    ids: IdGen,
}

impl TabStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_workspace(&mut self, name: impl Into<String>) -> WorkspaceId {
        let id = WorkspaceId(self.ids.next_raw());
        self.workspaces.insert(
            id,
            Workspace {
                id,
                name: name.into(),
                order: Vec::new(),
                active: None,
            },
        );
        id
    }

    pub fn add_group(
        &mut self,
        workspace: WorkspaceId,
        name: impl Into<String>,
        color: u8,
    ) -> Result<GroupId, TabError> {
        self.workspace(workspace)?;
        let id = GroupId(self.ids.next_raw());
        self.groups.insert(
            id,
            Group {
                id,
                workspace,
                name: name.into(),
                color,
                collapsed: false,
            },
        );
        Ok(id)
    }

    /// Open a tab at the end of the workspace, or right after `after`.
    /// The new tab starts `Unloaded`: nothing is loaded until it is activated.
    pub fn open(
        &mut self,
        workspace: WorkspaceId,
        url: impl Into<String>,
        after: Option<TabId>,
        now: Millis,
    ) -> Result<TabId, TabError> {
        let id = TabId(self.ids.next_raw());
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .ok_or(TabError::UnknownWorkspace(workspace))?;
        let pinned = ws.order.iter().filter(|t| self.tabs[*t].pinned).count();
        // New tabs are never pinned, so they never go inside the pinned block.
        let pos = after
            .and_then(|a| ws.order.iter().position(|t| *t == a))
            .map_or(ws.order.len(), |p| p + 1)
            .max(pinned);
        ws.order.insert(pos, id);
        let url = url.into();
        self.tabs.insert(
            id,
            Tab {
                id,
                workspace,
                group: None,
                title: url.clone(),
                url,
                pinned: false,
                state: TabState::Unloaded,
                state_since: now,
                last_active: now,
                activations: 0,
                memory_bytes: None,
                heavy_site: false,
                signals: Signals::default(),
                snapshot: None,
            },
        );
        Ok(id)
    }

    /// Remove a tab. If it was active, the neighbouring tab becomes the
    /// workspace's active candidate (returned) — the caller activates it.
    pub fn close(&mut self, id: TabId) -> Result<(Tab, Option<TabId>), TabError> {
        let tab = self.tabs.remove(&id).ok_or(TabError::UnknownTab(id))?;
        let ws = self
            .workspaces
            .get_mut(&tab.workspace)
            .expect("tab references a live workspace");
        let pos = ws
            .order
            .iter()
            .position(|t| *t == id)
            .expect("tab is in its workspace order");
        ws.order.remove(pos);
        let next = if ws.active == Some(id) {
            ws.active = None;
            ws.order.get(pos).or_else(|| ws.order.last()).copied()
        } else {
            None
        };
        Ok((tab, next))
    }

    /// Mark `id` active in its workspace. The previously active tab becomes `Hidden`.
    /// Lifecycle bookkeeping only: the caller drives the engine from the result.
    pub fn activate(&mut self, id: TabId, now: Millis) -> Result<Activation, TabError> {
        let workspace = self.tab(id)?.workspace;
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        let previous = ws.active.filter(|p| *p != id);
        ws.active = Some(id);

        if let Some(prev) = previous {
            let p = self.tabs.get_mut(&prev).expect("active tab exists");
            if p.state == TabState::Active {
                p.state = TabState::Hidden;
                p.state_since = now;
            }
        }
        let t = self.tabs.get_mut(&id).expect("checked above");
        let from_state = t.state;
        if t.state != TabState::Active {
            t.state = TabState::Active;
            t.state_since = now;
        }
        t.last_active = now;
        t.activations = t.activations.saturating_add(1);
        Ok(Activation {
            previous,
            from_state,
        })
    }

    /// Move a tab to `index` within its workspace (clamped).
    pub fn move_tab(&mut self, id: TabId, index: usize) -> Result<(), TabError> {
        let workspace = self.tab(id)?.workspace;
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        ws.order.retain(|t| *t != id);
        ws.order.insert(index.min(ws.order.len()), id);
        Ok(())
    }

    /// Pin or unpin a tab. Pinned tabs come first in their workspace: pinning
    /// moves the tab to the end of the pinned block, unpinning to the start of
    /// the rest.
    pub fn set_pinned(&mut self, id: TabId, pinned: bool) -> Result<(), TabError> {
        let t = self.tab_mut(id)?;
        if t.pinned == pinned {
            return Ok(());
        }
        t.pinned = pinned;
        let workspace = t.workspace;
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        ws.order.retain(|t| *t != id);
        let others_pinned = ws.order.iter().filter(|t| self.tabs[*t].pinned).count();
        ws.order.insert(others_pinned, id);
        Ok(())
    }

    pub fn set_group(&mut self, id: TabId, group: Option<GroupId>) -> Result<(), TabError> {
        let ws = self.tab(id)?.workspace;
        if let Some(g) = group {
            let grp = self.groups.get(&g).ok_or(TabError::UnknownGroup(g))?;
            if grp.workspace != ws {
                return Err(TabError::GroupWorkspaceMismatch { tab: id, group: g });
            }
        }
        self.tab_mut(id)?.group = group;
        Ok(())
    }

    /// Record a lifecycle state change decided elsewhere (planner, engine event).
    pub fn set_state(&mut self, id: TabId, state: TabState, now: Millis) -> Result<(), TabError> {
        let t = self.tab_mut(id)?;
        if t.state != state {
            t.state = state;
            t.state_since = now;
        }
        if !state.is_loaded() {
            t.memory_bytes = None;
        }
        Ok(())
    }

    pub fn tab(&self, id: TabId) -> Result<&Tab, TabError> {
        self.tabs.get(&id).ok_or(TabError::UnknownTab(id))
    }

    pub fn tab_mut(&mut self, id: TabId) -> Result<&mut Tab, TabError> {
        self.tabs.get_mut(&id).ok_or(TabError::UnknownTab(id))
    }

    pub fn workspace(&self, id: WorkspaceId) -> Result<&Workspace, TabError> {
        self.workspaces
            .get(&id)
            .ok_or(TabError::UnknownWorkspace(id))
    }

    pub fn workspaces(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.values()
    }

    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.values()
    }

    /// Tabs of a workspace in display order.
    pub fn tabs_in(&self, workspace: WorkspaceId) -> Result<impl Iterator<Item = &Tab>, TabError> {
        let ws = self.workspace(workspace)?;
        Ok(ws.order.iter().map(|id| &self.tabs[id]))
    }

    /// Groups of a workspace, in creation order.
    pub fn groups_in(&self, workspace: WorkspaceId) -> impl Iterator<Item = &Group> {
        self.groups
            .values()
            .filter(move |g| g.workspace == workspace)
    }

    /// Record which tab a workspace shows when the user switches to it,
    /// without loading or changing any tab (session restore of workspaces
    /// other than the current one).
    pub fn remember_active(&mut self, workspace: WorkspaceId, tab: TabId) -> Result<(), TabError> {
        if self.tab(tab)?.workspace != workspace {
            return Err(TabError::UnknownTab(tab));
        }
        self.workspaces
            .get_mut(&workspace)
            .ok_or(TabError::UnknownWorkspace(workspace))?
            .active = Some(tab);
        Ok(())
    }

    pub fn lifecycle_snapshot(&self) -> Vec<TabInfo> {
        self.tabs.values().map(Tab::lifecycle_info).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (TabStore, WorkspaceId) {
        let mut s = TabStore::new();
        let ws = s.add_workspace("Research");
        (s, ws)
    }

    #[test]
    fn open_inserts_after_anchor() {
        let (mut s, ws) = store();
        let a = s.open(ws, "a", None, Millis::ZERO).unwrap();
        let b = s.open(ws, "b", None, Millis::ZERO).unwrap();
        let c = s.open(ws, "c", Some(a), Millis::ZERO).unwrap();
        let order: Vec<_> = s.tabs_in(ws).unwrap().map(|t| t.id).collect();
        assert_eq!(order, vec![a, c, b]);
    }

    #[test]
    fn activation_hides_previous_and_reports_state() {
        let (mut s, ws) = store();
        let a = s.open(ws, "a", None, Millis::ZERO).unwrap();
        let b = s.open(ws, "b", None, Millis::ZERO).unwrap();
        assert_eq!(
            s.activate(a, Millis(1)).unwrap(),
            Activation {
                previous: None,
                from_state: TabState::Unloaded
            }
        );
        let act = s.activate(b, Millis(2)).unwrap();
        assert_eq!(
            act,
            Activation {
                previous: Some(a),
                from_state: TabState::Unloaded
            }
        );
        assert_eq!(s.tab(a).unwrap().state, TabState::Hidden);
        assert_eq!(s.tab(a).unwrap().state_since, Millis(2));
        assert_eq!(s.tab(b).unwrap().activations, 1);
    }

    #[test]
    fn closing_active_tab_suggests_neighbour() {
        let (mut s, ws) = store();
        let a = s.open(ws, "a", None, Millis::ZERO).unwrap();
        let b = s.open(ws, "b", None, Millis::ZERO).unwrap();
        let c = s.open(ws, "c", None, Millis::ZERO).unwrap();
        s.activate(b, Millis(1)).unwrap();
        assert_eq!(s.close(b).unwrap().1, Some(c));
        s.activate(c, Millis(2)).unwrap();
        assert_eq!(s.close(c).unwrap().1, Some(a));
    }

    #[test]
    fn pinned_tabs_lead_and_new_tabs_stay_out_of_them() {
        let (mut s, ws) = store();
        let a = s.open(ws, "a", None, Millis::ZERO).unwrap();
        let b = s.open(ws, "b", None, Millis::ZERO).unwrap();
        let c = s.open(ws, "c", None, Millis::ZERO).unwrap();
        let order = |s: &TabStore| s.tabs_in(ws).unwrap().map(|t| t.id).collect::<Vec<_>>();
        s.set_pinned(c, true).unwrap();
        s.set_pinned(b, true).unwrap();
        assert_eq!(order(&s), vec![c, b, a]);
        // Opening "after" a pinned tab lands after the pinned block.
        let d = s.open(ws, "d", Some(c), Millis::ZERO).unwrap();
        assert_eq!(order(&s), vec![c, b, d, a]);
        s.set_pinned(c, false).unwrap();
        assert_eq!(order(&s), vec![b, c, d, a]);
        assert!(!s.tab(c).unwrap().pinned);
    }

    #[test]
    fn groups_cannot_cross_workspaces() {
        let (mut s, ws) = store();
        let other = s.add_workspace("Work");
        let g = s.add_group(other, "Spike", 0).unwrap();
        let t = s.open(ws, "a", None, Millis::ZERO).unwrap();
        assert_eq!(
            s.set_group(t, Some(g)),
            Err(TabError::GroupWorkspaceMismatch { tab: t, group: g })
        );
    }

    #[test]
    fn discarding_clears_memory_figure() {
        let (mut s, ws) = store();
        let t = s.open(ws, "a", None, Millis::ZERO).unwrap();
        s.tab_mut(t).unwrap().memory_bytes = Some(10);
        s.set_state(t, TabState::Discarded, Millis(5)).unwrap();
        assert_eq!(s.tab(t).unwrap().memory_bytes, None);
    }
}
