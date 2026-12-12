//! The tab model: tabs, groups and workspaces.
//!
//! This is the single source of truth for what the user has open. It knows
//! nothing about the engine; the browser coordinator keeps the two in step.
//!
//! Order invariant, kept by every method: in a workspace's `order`, pinned
//! tabs come first, and the tabs of a group are next to each other. Pinned
//! tabs are never in a group.

use rb_core::{GroupId, IdGen, Millis, PageSnapshot, TabId, TabState, WorkspaceId};
use rb_lifecycle::{Signals, TabInfo};
use std::collections::{BTreeMap, HashMap};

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
    #[error("the last workspace cannot be removed")]
    LastWorkspace,
}

#[derive(Debug, Clone, PartialEq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub workspace: WorkspaceId,
    pub name: String,
    /// A palette index, not a raw colour, so themes can restyle groups.
    pub color: u8,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// Display order of the workspace's tabs.
    pub order: Vec<TabId>,
    pub active: Option<TabId>,
    /// Chosen by the user: a palette index (like group colours) and a short
    /// icon (an emoji). `None`: picked from the workspace's position / its
    /// initial.
    pub color: Option<u8>,
    pub icon: Option<String>,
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

#[derive(Debug, Default, Clone)]
pub struct TabStore {
    tabs: BTreeMap<TabId, Tab>,
    groups: BTreeMap<GroupId, Group>,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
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
                color: None,
                icon: None,
            },
        );
        id
    }

    pub fn set_workspace_style(
        &mut self,
        id: WorkspaceId,
        color: Option<u8>,
        icon: Option<String>,
    ) -> Result<(), TabError> {
        let ws = self
            .workspaces
            .get_mut(&id)
            .ok_or(TabError::UnknownWorkspace(id))?;
        ws.color = color;
        ws.icon = icon;
        Ok(())
    }

    /// Move a tab one step up (`down == false`) or down in its list, as the
    /// keyboard does. Pinned tabs move within the pinned tabs. In the list, a
    /// step across a group's edge enters or leaves the group before it moves
    /// past it, so every position is reachable.
    pub fn move_step(&mut self, id: TabId, down: bool) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        let (workspace, group, pinned) = (tab.workspace, tab.group, tab.pinned);
        let order = self.workspace(workspace)?.order.clone();
        let list: Vec<TabId> = order
            .iter()
            .copied()
            .filter(|t| self.tabs[t].pinned == pinned)
            .collect();
        let pos = list
            .iter()
            .position(|t| *t == id)
            .expect("tab is in its list");
        if pinned {
            let target = if down { pos + 1 } else { pos.wrapping_sub(1) };
            if target < list.len() {
                let index = order
                    .iter()
                    .position(|t| *t == list[target])
                    .expect("listed");
                return self.move_tab(id, index);
            }
            return Ok(());
        }
        let neighbour = if down {
            list.get(pos + 1)
        } else {
            pos.checked_sub(1).map(|p| &list[p])
        };
        let next_group = neighbour.map(|n| self.tabs[n].group);
        match (group, next_group) {
            // At the edge of the list.
            (_, None) => {
                if let Some(g) = group {
                    // Leave the group: it stays where it is, outside.
                    let before = if down {
                        None
                    } else {
                        self.first_other(g, id)?.or(list.get(pos + 1).copied())
                    };
                    self.move_tab_before(id, before, None)?;
                }
                Ok(())
            }
            // Past a member of the same group, or between ungrouped tabs.
            (g, Some(ng)) if g == ng => {
                let n = *neighbour.expect("checked");
                let before = if down {
                    list.get(pos + 2).copied()
                } else {
                    Some(n)
                };
                self.move_tab_before(id, before, g)
            }
            // At the edge of its group: step out, staying in place.
            (Some(g), _) => {
                let members = self.group_tabs(g)?;
                let before = if down {
                    // Just after the group.
                    let last = *members.last().expect("tab is a member");
                    let i = list.iter().position(|t| *t == last).expect("listed");
                    list.get(i + 1).copied()
                } else {
                    self.first_other(g, id)?.or(list.get(pos + 1).copied())
                };
                self.move_tab_before(id, before, None)
            }
            // Ungrouped, next to a group: step into it, staying in place.
            (None, Some(Some(ng))) => {
                let before = if down {
                    neighbour.copied()
                } else {
                    list.get(pos + 1).copied()
                };
                self.move_tab_before(id, before, Some(ng))
            }
            (None, Some(None)) => unreachable!("covered by the equal case"),
        }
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
        // A tab opened from a grouped tab joins its group, which keeps the
        // group's tabs together.
        let group = after
            .and_then(|a| self.tabs.get(&a))
            .filter(|a| a.workspace == workspace)
            .and_then(|a| a.group);
        let url = url.into();
        self.tabs.insert(
            id,
            Tab {
                id,
                workspace,
                group,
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
        self.drop_if_empty(tab.group);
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
        self.normalize(workspace);
        Ok(())
    }

    /// Drag and drop: put `id` before `before` (or at the end) and make it a
    /// member of `group` (or of none). A pinned tab dropped in the list is
    /// unpinned.
    pub fn move_tab_before(
        &mut self,
        id: TabId,
        before: Option<TabId>,
        group: Option<GroupId>,
    ) -> Result<(), TabError> {
        let workspace = self.tab(id)?.workspace;
        if let Some(b) = before {
            if self.tab(b)?.workspace != workspace {
                return Err(TabError::UnknownTab(b));
            }
        }
        self.check_group(id, group)?;
        let t = self.tab_mut(id)?;
        let old = t.group;
        t.pinned = false;
        t.group = group;
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        ws.order.retain(|t| *t != id);
        let pos = before
            .filter(|b| *b != id)
            .and_then(|b| ws.order.iter().position(|t| *t == b))
            .unwrap_or(ws.order.len());
        ws.order.insert(pos, id);
        // Joining a group whose tabs are elsewhere: go to the end of them.
        if let Some(g) = group {
            let members: Vec<usize> = ws
                .order
                .iter()
                .enumerate()
                .filter(|(_, t)| **t != id && self.tabs[*t].group == Some(g))
                .map(|(i, _)| i)
                .collect();
            let adjacent = members.iter().any(|&i| i + 1 == pos || i == pos + 1);
            if let (false, Some(&last)) = (adjacent, members.last()) {
                ws.order.remove(pos);
                let last = if last > pos { last - 1 } else { last };
                ws.order.insert(last + 1, id);
            }
        }
        self.normalize(workspace);
        self.drop_if_empty(old);
        Ok(())
    }

    /// Restore the order invariant: pinned tabs first, then each group's
    /// tabs together, where its first tab is. Otherwise keeps the order.
    /// One stable sort: O(n log n) in the workspace's tabs.
    fn normalize(&mut self, workspace: WorkspaceId) {
        let Some(ws) = self.workspaces.get_mut(&workspace) else {
            return;
        };
        let tabs = &self.tabs;
        // Where each group's first unpinned tab is.
        let mut first: HashMap<GroupId, usize> = HashMap::new();
        for (i, t) in ws.order.iter().enumerate() {
            let tab = &tabs[t];
            if let (false, Some(g)) = (tab.pinned, tab.group) {
                first.entry(g).or_insert(i);
            }
        }
        let mut keyed: Vec<((bool, usize), TabId)> = ws
            .order
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let tab = &tabs[t];
                let slot = match (tab.pinned, tab.group) {
                    (false, Some(g)) => first[&g],
                    _ => i,
                };
                ((!tab.pinned, slot), *t)
            })
            .collect();
        keyed.sort_by_key(|(key, _)| *key);
        ws.order.clear();
        ws.order.extend(keyed.into_iter().map(|(_, t)| t));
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
        let old = t.group;
        if pinned {
            t.group = None;
        }
        let workspace = t.workspace;
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        ws.order.retain(|t| *t != id);
        let others_pinned = ws.order.iter().filter(|t| self.tabs[*t].pinned).count();
        ws.order.insert(others_pinned, id);
        self.drop_if_empty(old);
        Ok(())
    }

    /// Add a tab to a group (it moves to the end of the group's tabs), or
    /// take it out of its group (it moves just after the group). A pinned
    /// tab added to a group is unpinned.
    pub fn set_group(&mut self, id: TabId, group: Option<GroupId>) -> Result<(), TabError> {
        self.check_group(id, group)?;
        let tab = self.tab(id)?;
        let (workspace, old) = (tab.workspace, tab.group);
        if old == group && !(group.is_some() && tab.pinned) {
            return Ok(());
        }
        // Where to put it: after the last tab of the group it joins, or of
        // the group it leaves.
        let anchor = group.or(old).and_then(|g| {
            self.workspace(workspace)
                .ok()?
                .order
                .iter()
                .rev()
                .find(|t| **t != id && self.tabs[*t].group == Some(g))
                .copied()
        });
        let t = self.tab_mut(id)?;
        t.group = group;
        if group.is_some() {
            t.pinned = false;
        }
        let ws = self
            .workspaces
            .get_mut(&workspace)
            .expect("tab references a live workspace");
        if let Some(anchor) = anchor {
            ws.order.retain(|t| *t != id);
            let pos = ws
                .order
                .iter()
                .position(|t| *t == anchor)
                .map_or(ws.order.len(), |p| p + 1);
            ws.order.insert(pos, id);
        }
        self.normalize(workspace);
        self.drop_if_empty(old);
        Ok(())
    }

    /// The group's first tab other than `id`.
    fn first_other(&self, group: GroupId, id: TabId) -> Result<Option<TabId>, TabError> {
        Ok(self.group_tabs(group)?.into_iter().find(|t| *t != id))
    }

    /// A group goes away with its last tab.
    fn drop_if_empty(&mut self, group: Option<GroupId>) {
        if let Some(g) = group {
            if !self.tabs.values().any(|t| t.group == Some(g)) {
                self.groups.remove(&g);
            }
        }
    }

    fn check_group(&self, id: TabId, group: Option<GroupId>) -> Result<(), TabError> {
        let ws = self.tab(id)?.workspace;
        if let Some(g) = group {
            let grp = self.groups.get(&g).ok_or(TabError::UnknownGroup(g))?;
            if grp.workspace != ws {
                return Err(TabError::GroupWorkspaceMismatch { tab: id, group: g });
            }
        }
        Ok(())
    }

    pub fn group(&self, id: GroupId) -> Result<&Group, TabError> {
        self.groups.get(&id).ok_or(TabError::UnknownGroup(id))
    }

    pub fn group_mut(&mut self, id: GroupId) -> Result<&mut Group, TabError> {
        self.groups.get_mut(&id).ok_or(TabError::UnknownGroup(id))
    }

    /// Delete a group. Its tabs stay where they are, ungrouped.
    pub fn remove_group(&mut self, id: GroupId) -> Result<Group, TabError> {
        let group = self.groups.remove(&id).ok_or(TabError::UnknownGroup(id))?;
        for t in self.tabs.values_mut().filter(|t| t.group == Some(id)) {
            t.group = None;
        }
        Ok(group)
    }

    /// The tabs of a group, in display order.
    pub fn group_tabs(&self, id: GroupId) -> Result<Vec<TabId>, TabError> {
        let ws = self.group(id)?.workspace;
        Ok(self
            .workspace(ws)?
            .order
            .iter()
            .copied()
            .filter(|t| self.tabs[t].group == Some(id))
            .collect())
    }

    pub fn rename_workspace(
        &mut self,
        id: WorkspaceId,
        name: impl Into<String>,
    ) -> Result<(), TabError> {
        self.workspaces
            .get_mut(&id)
            .ok_or(TabError::UnknownWorkspace(id))?
            .name = name.into();
        Ok(())
    }

    /// Delete a workspace with its groups and tabs, which are returned (the
    /// caller closes their views). The last workspace cannot be removed.
    pub fn remove_workspace(&mut self, id: WorkspaceId) -> Result<Vec<Tab>, TabError> {
        self.workspace(id)?;
        if self.workspaces.len() == 1 {
            return Err(TabError::LastWorkspace);
        }
        let ws = self.workspaces.remove(&id).expect("checked above");
        self.groups.retain(|_, g| g.workspace != id);
        Ok(ws
            .order
            .iter()
            .filter_map(|t| self.tabs.remove(t))
            .collect())
    }

    /// Move a tab to the end of another workspace, out of its group. Like
    /// `close`, returns the neighbour that should become the old
    /// workspace's active tab if this one was active.
    pub fn move_to_workspace(
        &mut self,
        id: TabId,
        to: WorkspaceId,
    ) -> Result<Option<TabId>, TabError> {
        let from = self.tab(id)?.workspace;
        self.workspace(to)?;
        if from == to {
            return Ok(None);
        }
        let old = self
            .workspaces
            .get_mut(&from)
            .expect("tab references a live workspace");
        let pos = old
            .order
            .iter()
            .position(|t| *t == id)
            .expect("tab is in its workspace order");
        old.order.remove(pos);
        let next = if old.active == Some(id) {
            old.active = None;
            old.order.get(pos).or_else(|| old.order.last()).copied()
        } else {
            None
        };
        let t = self.tabs.get_mut(&id).expect("checked above");
        t.workspace = to;
        let old_group = t.group.take();
        self.drop_if_empty(old_group);
        self.workspaces
            .get_mut(&to)
            .expect("checked above")
            .order
            .push(id);
        self.normalize(to);
        Ok(next)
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

    fn order(s: &TabStore, ws: WorkspaceId) -> Vec<TabId> {
        s.tabs_in(ws).unwrap().map(|t| t.id).collect()
    }

    #[test]
    fn group_members_stay_together() {
        let (mut s, ws) = store();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|u| s.open(ws, u, None, Millis::ZERO).unwrap());
        let g = s.add_group(ws, "Docs", 1).unwrap();
        s.set_group(a, Some(g)).unwrap();
        s.set_group(c, Some(g)).unwrap();
        // c joins a at the end of the group.
        assert_eq!(order(&s, ws), vec![a, c, b, d]);
        // A tab opened from a grouped tab joins the group, after it.
        let e = s.open(ws, "e", Some(c), Millis::ZERO).unwrap();
        assert_eq!(s.tab(e).unwrap().group, Some(g));
        assert_eq!(order(&s, ws), vec![a, c, e, b, d]);
        // Leaving the group puts the tab right after it.
        s.set_group(a, None).unwrap();
        assert_eq!(order(&s, ws), vec![c, e, a, b, d]);
        assert_eq!(s.group_tabs(g).unwrap(), vec![c, e]);
        // Pinning takes a tab out of its group and to the front.
        s.set_pinned(e, true).unwrap();
        assert_eq!(s.tab(e).unwrap().group, None);
        assert_eq!(order(&s, ws), vec![e, c, a, b, d]);
        // Deleting the group keeps its tabs in place.
        let g2 = s.add_group(ws, "Solo", 2).unwrap();
        s.set_group(d, Some(g2)).unwrap();
        s.close(d).unwrap();
        assert!(s.group(g2).is_err(), "a group goes away with its last tab");
        s.remove_group(g).unwrap();
        assert_eq!(s.tab(c).unwrap().group, None);
        assert_eq!(order(&s, ws), vec![e, c, a, b]);
    }

    #[test]
    fn dragging_moves_tabs_into_and_out_of_groups() {
        let (mut s, ws) = store();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|u| s.open(ws, u, None, Millis::ZERO).unwrap());
        let g = s.add_group(ws, "G", 0).unwrap();
        s.set_group(b, Some(g)).unwrap();
        s.set_group(c, Some(g)).unwrap();
        // Drop d between b and c, into the group.
        s.move_tab_before(d, Some(c), Some(g)).unwrap();
        assert_eq!(order(&s, ws), vec![a, b, d, c]);
        // Drop c before a, out of the group.
        s.move_tab_before(c, Some(a), None).unwrap();
        assert_eq!(order(&s, ws), vec![c, a, b, d]);
        // Drop a into the group from afar: it lands with its members.
        s.move_tab_before(a, None, Some(g)).unwrap();
        assert_eq!(order(&s, ws), vec![c, b, d, a]);
        // Dropping an ungrouped tab inside a group's run without joining it
        // would split the group: the group closes up instead.
        s.move_tab_before(c, Some(d), None).unwrap();
        let o = order(&s, ws);
        let pos = |t| o.iter().position(|x| *x == t).unwrap();
        assert_eq!(pos(d), pos(b) + 1);
        assert_eq!(pos(a), pos(d) + 1);
        // A pinned tab dragged into the list is unpinned.
        s.set_pinned(a, true).unwrap();
        s.move_tab_before(a, None, None).unwrap();
        assert!(!s.tab(a).unwrap().pinned);
        assert_eq!(*order(&s, ws).last().unwrap(), a);
    }

    #[test]
    fn workspaces_can_be_renamed_removed_and_receive_tabs() {
        let (mut s, ws) = store();
        let work = s.add_workspace("Work");
        let a = s.open(ws, "a", None, Millis::ZERO).unwrap();
        let b = s.open(ws, "b", None, Millis::ZERO).unwrap();
        let g = s.add_group(ws, "G", 0).unwrap();
        s.set_group(b, Some(g)).unwrap();
        s.activate(b, Millis(1)).unwrap();
        // Moving the active tab suggests its neighbour, and leaves its group.
        assert_eq!(s.move_to_workspace(b, work).unwrap(), Some(a));
        assert_eq!(s.tab(b).unwrap().group, None);
        assert_eq!(s.tab(b).unwrap().workspace, work);
        assert_eq!(order(&s, work), vec![b]);
        assert_eq!(order(&s, ws), vec![a]);
        s.rename_workspace(work, "Job").unwrap();
        assert_eq!(s.workspace(work).unwrap().name, "Job");
        let removed = s.remove_workspace(ws).unwrap();
        assert_eq!(removed.iter().map(|t| t.id).collect::<Vec<_>>(), vec![a]);
        assert!(s.tab(a).is_err());
        assert!(s.group(g).is_err(), "its groups go too");
        assert_eq!(s.remove_workspace(work), Err(TabError::LastWorkspace));
    }

    #[test]
    fn keyboard_steps_reach_every_position() {
        let (mut s, ws) = store();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|u| s.open(ws, u, None, Millis::ZERO).unwrap());
        let g = s.add_group(ws, "G", 0).unwrap();
        s.set_group(b, Some(g)).unwrap();
        s.set_group(c, Some(g)).unwrap();
        // a [b c] d: a steps down into the group, then past b, c, out, past d.
        s.move_step(a, true).unwrap();
        assert_eq!(
            (order(&s, ws), s.tab(a).unwrap().group),
            (vec![a, b, c, d], Some(g))
        );
        s.move_step(a, true).unwrap();
        assert_eq!(order(&s, ws), vec![b, a, c, d]);
        s.move_step(a, true).unwrap();
        assert_eq!(order(&s, ws), vec![b, c, a, d]);
        s.move_step(a, true).unwrap();
        assert_eq!(
            (order(&s, ws), s.tab(a).unwrap().group),
            (vec![b, c, a, d], None)
        );
        s.move_step(a, true).unwrap();
        assert_eq!(order(&s, ws), vec![b, c, d, a]);
        s.move_step(a, true).unwrap();
        assert_eq!(order(&s, ws), vec![b, c, d, a], "already last");
        // And back up: past d, into the group at its end, ... out at the top.
        for _ in 0..5 {
            s.move_step(a, false).unwrap();
        }
        assert_eq!(
            (order(&s, ws), s.tab(a).unwrap().group),
            (vec![a, b, c, d], None)
        );
        // The first tab of a group steps up out of it.
        s.move_step(b, false).unwrap();
        assert_eq!(
            (order(&s, ws), s.tab(b).unwrap().group),
            (vec![a, b, c, d], None)
        );
        // A group's only tab leaves it in place, and the group goes away.
        let solo = s.add_group(ws, "Solo", 3).unwrap();
        s.set_group(a, Some(solo)).unwrap();
        s.move_step(a, false).unwrap();
        assert_eq!(
            (order(&s, ws), s.tab(a).unwrap().group),
            (vec![a, b, c, d], None)
        );
        assert!(s.group(solo).is_err());
        // Pinned tabs move among themselves.
        s.set_pinned(d, true).unwrap();
        s.set_pinned(c, true).unwrap();
        assert_eq!(order(&s, ws), vec![d, c, a, b]);
        s.move_step(c, false).unwrap();
        assert_eq!(order(&s, ws), vec![c, d, a, b]);
        s.move_step(d, true).unwrap();
        assert_eq!(order(&s, ws), vec![c, d, a, b], "stays among the pinned");
    }

    #[test]
    fn discarding_clears_memory_figure() {
        let (mut s, ws) = store();
        let t = s.open(ws, "a", None, Millis::ZERO).unwrap();
        s.tab_mut(t).unwrap().memory_bytes = Some(10);
        s.set_state(t, TabState::Discarded, Millis(5)).unwrap();
        assert_eq!(s.tab(t).unwrap().memory_bytes, None);
    }

    /// The quadratic original, kept as the specification.
    fn normalize_reference(s: &TabStore, order: &[TabId]) -> Vec<TabId> {
        let tabs = &s.tabs;
        let mut out: Vec<TabId> = order.iter().copied().filter(|t| tabs[t].pinned).collect();
        let mut placed: Vec<GroupId> = Vec::new();
        for &t in order.iter().filter(|t| !tabs[*t].pinned) {
            match tabs[&t].group {
                None => out.push(t),
                Some(g) if !placed.contains(&g) => {
                    placed.push(g);
                    out.extend(
                        order
                            .iter()
                            .copied()
                            .filter(|m| !tabs[m].pinned && tabs[m].group == Some(g)),
                    );
                }
                Some(_) => {}
            }
        }
        out
    }

    proptest::proptest! {
        #[test]
        fn normalize_matches_reference(
            layout in proptest::collection::vec((proptest::bool::weighted(0.2), proptest::option::of(0u8..4)), 0..40),
            shuffle in proptest::collection::vec(proptest::prelude::any::<proptest::sample::Index>(), 0..40),
        ) {
            let (mut s, ws) = store();
            let groups: Vec<_> = (0..4).map(|_| s.add_group(ws, "G", 0).unwrap()).collect();
            for (i, (pinned, group)) in layout.iter().enumerate() {
                let t = s.open(ws, format!("https://{i}.example/"), None, Millis::ZERO).unwrap();
                let tab = s.tab_mut(t).unwrap();
                tab.pinned = *pinned;
                tab.group = if *pinned { None } else { group.map(|g| groups[g as usize]) };
            }
            // Scramble the order directly, bypassing the invariant.
            let order = &mut s.workspaces.get_mut(&ws).unwrap().order;
            for (i, ix) in shuffle.iter().enumerate() {
                let n = order.len();
                if n > 0 {
                    order.swap(i % n, ix.index(n));
                }
            }
            let scrambled = s.workspace(ws).unwrap().order.clone();
            let want = normalize_reference(&s, &scrambled);
            s.normalize(ws);
            proptest::prop_assert_eq!(&s.workspace(ws).unwrap().order, &want);
        }
    }
}
