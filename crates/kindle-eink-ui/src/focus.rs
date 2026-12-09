//! First-class focus tree, hardware button routing, modal focus trapping, and
//! semantic accessibility export for Kindle E-ink applications.

use crate::types::RectI32;

/// Opaque stable identifier for a node in a [`FocusTree`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FocusId(pub u32);

/// Accessibility and interaction role of a [`FocusNode`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SemanticRole {
    Button,
    Tab,
    TextInput,
    Slider,
    Toggle,
    ListItem,
    ReaderPage,
    Heading,
    Dialog,
}

impl SemanticRole {
    /// Canonical lowercase role identifier for semantic tree export.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Tab => "tab",
            Self::TextInput => "text_input",
            Self::Slider => "slider",
            Self::Toggle => "toggle",
            Self::ListItem => "list_item",
            Self::ReaderPage => "reader_page",
            Self::Heading => "heading",
            Self::Dialog => "dialog",
        }
    }

    /// Return `true` for interactive roles that can hold keyboard/hardware focus.
    /// Structural landmarks (`Heading`, `Dialog`) remain in the semantic tree
    /// for accessibility export without capturing sequential Tab focus.
    #[inline]
    pub const fn is_interactive(self) -> bool {
        !matches!(self, Self::Heading | Self::Dialog)
    }
}

/// Focusable or semantic node registered in a [`FocusTree`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FocusNode {
    pub id: FocusId,
    pub rect: RectI32,
    pub role: SemanticRole,
    pub label: String,
    pub enabled: bool,
    pub tab_index: i32,
}

impl FocusNode {
    pub fn new(id: FocusId, rect: RectI32, role: SemanticRole, label: impl Into<String>) -> Self {
        Self {
            id,
            rect,
            role,
            label: label.into(),
            enabled: true,
            tab_index: 0,
        }
    }

    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn with_tab_index(mut self, tab_index: i32) -> Self {
        self.tab_index = tab_index;
        self
    }

    /// Return `true` iff this node can receive focus (enabled, interactive role,
    /// non-empty bounding box).
    #[inline]
    pub const fn is_focusable(&self) -> bool {
        self.enabled && self.role.is_interactive() && !self.rect.is_empty()
    }

    /// Return `true` iff this node participates in sequential Tab / BackTab order
    /// (`is_focusable() && tab_index >= 0`).
    #[inline]
    pub const fn is_tab_reachable(&self) -> bool {
        self.is_focusable() && self.tab_index >= 0
    }
}

/// Physical Kindle / gamepad / keyboard navigation buttons routed through [`FocusTree`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HardwareKey {
    PageNext,
    PagePrev,
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
    Home,
}

/// Spatial movement direction for directional focus traversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum FocusDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Outcome of routing a [`HardwareKey`] through [`FocusTree::dispatch_key`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FocusDispatchOutcome {
    /// Focus moved to the indicated node.
    Focused(FocusId),
    /// Currently focused node was activated (`HardwareKey::Select`).
    Activated(FocusId),
    /// Reader pagination triggered (`HardwareKey::PageNext` / `PagePrev`).
    PageTurn {
        forward: bool,
        target: Option<FocusId>,
    },
    /// Back navigation or modal dismissal requested (`HardwareKey::Back`).
    Back { modal_active: bool },
    /// Home button pressed (`HardwareKey::Home`).
    Home,
    /// Key produced no state change or action (e.g., blocked by modal trap).
    Unhandled,
}

/// Snapshot of a node's accessibility metadata exported from [`FocusTree`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticEntry {
    pub id: FocusId,
    pub role: SemanticRole,
    pub label: String,
    pub rect: RectI32,
    pub enabled: bool,
    pub focused: bool,
    pub in_active_scope: bool,
}

#[derive(Clone, Debug)]
enum ModalScope {
    Members(Vec<FocusId>),
    Bounds(RectI32),
}

#[derive(Clone, Debug)]
struct ModalTrap {
    dialog_id: FocusId,
    scope: ModalScope,
    previous_focus: Option<FocusId>,
}

impl ModalTrap {
    fn contains(&self, node: &FocusNode) -> bool {
        if node.id == self.dialog_id {
            return true;
        }
        match &self.scope {
            ModalScope::Members(ids) => ids.contains(&node.id),
            ModalScope::Bounds(bounds) => {
                !bounds.is_empty() && !node.rect.is_empty() && bounds.overlaps(node.rect)
            }
        }
    }
}

/// Deterministic focus manager supporting Tab/BackTab order, geometric
/// directional traversal, nested modal focus traps, hardware key dispatch,
/// and accessibility semantic tree export.
#[derive(Clone, Debug, Default)]
pub struct FocusTree {
    nodes: Vec<FocusNode>,
    focused: Option<FocusId>,
    modal_stack: Vec<ModalTrap>,
}

impl FocusTree {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            focused: None,
            modal_stack: Vec::new(),
        }
    }

    /// Remove all nodes, focus state, and active modal traps.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.focused = None;
        self.modal_stack.clear();
    }

    /// Insert or replace a [`FocusNode`] by its [`FocusId`].
    pub fn push(&mut self, node: FocusNode) {
        if let Some(existing) = self.nodes.iter_mut().find(|n| n.id == node.id) {
            *existing = node;
        } else {
            self.nodes.push(node);
        }
    }

    #[inline]
    pub fn nodes(&self) -> &[FocusNode] {
        &self.nodes
    }

    #[inline]
    pub fn get(&self, id: FocusId) -> Option<&FocusNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    #[inline]
    pub const fn focused(&self) -> Option<FocusId> {
        self.focused
    }

    #[inline]
    pub fn focused_node(&self) -> Option<&FocusNode> {
        let id = self.focused?;
        self.get(id)
    }

    #[inline]
    pub fn has_modal_trap(&self) -> bool {
        !self.modal_stack.is_empty()
    }

    #[inline]
    pub fn active_modal_dialog(&self) -> Option<FocusId> {
        self.modal_stack.last().map(|t| t.dialog_id)
    }

    /// Return `true` iff `node` is permitted by the topmost active modal trap
    /// (or always `true` when no modal trap is active).
    #[inline]
    pub fn is_in_active_scope(&self, node: &FocusNode) -> bool {
        match self.modal_stack.last() {
            Some(trap) => trap.contains(node),
            None => true,
        }
    }

    /// Programmatically move focus to `id` if it exists, is focusable, and lies
    /// within the active modal scope.
    pub fn set_focus(&mut self, id: FocusId) -> bool {
        let Some(node) = self.get(id) else {
            return false;
        };
        if !node.is_focusable() || !self.is_in_active_scope(node) {
            return false;
        }
        self.focused = Some(id);
        true
    }

    /// Clear current focus.
    pub fn clear_focus(&mut self) {
        self.focused = None;
    }

    /// Push a modal focus trap restricting traversal and `set_focus` to `members`.
    /// Saves the previous focus for restoration on [`Self::pop_modal_trap`] and
    /// immediately moves focus to the first tab-reachable member if current focus
    /// falls outside the trap.
    pub fn push_modal_trap(
        &mut self,
        dialog_id: FocusId,
        members: impl IntoIterator<Item = FocusId>,
    ) {
        let previous_focus = self.focused;
        let trap = ModalTrap {
            dialog_id,
            scope: ModalScope::Members(members.into_iter().collect()),
            previous_focus,
        };
        self.modal_stack.push(trap);
        self.ensure_focus_in_scope();
    }

    /// Push a geometric modal focus trap restricting focus to nodes overlapping
    /// `bounds` (matching a modal dialog's physical/logical bounds).
    pub fn push_modal_trap_in_rect(&mut self, dialog_id: FocusId, bounds: RectI32) {
        let previous_focus = self.focused;
        let trap = ModalTrap {
            dialog_id,
            scope: ModalScope::Bounds(bounds),
            previous_focus,
        };
        self.modal_stack.push(trap);
        self.ensure_focus_in_scope();
    }

    /// Pop the topmost modal focus trap and restore the focus that was active
    /// prior to opening the modal (if still focusable in the restored scope).
    pub fn pop_modal_trap(&mut self) -> Option<FocusId> {
        let trap = self.modal_stack.pop()?;
        if let Some(prev) = trap.previous_focus
            && self.set_focus(prev)
        {
            return Some(trap.dialog_id);
        }
        self.ensure_focus_in_scope();
        Some(trap.dialog_id)
    }

    fn ensure_focus_in_scope(&mut self) {
        if let Some(cur) = self.focused
            && let Some(node) = self.get(cur)
            && node.is_focusable()
            && self.is_in_active_scope(node)
        {
            return;
        }
        let order = self.tab_order_ids();
        self.focused = order.first().copied();
    }

    /// Deterministic ascending `(tab_index, insertion_order)` list of all
    /// tab-reachable focusable nodes in the active modal scope.
    pub fn tab_order_ids(&self) -> Vec<FocusId> {
        let mut entries: Vec<(i32, usize, FocusId)> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.is_tab_reachable() && self.is_in_active_scope(n))
            .map(|(idx, n)| (n.tab_index, idx, n.id))
            .collect();
        entries.sort_by_key(|&(tab_index, idx, _)| (tab_index, idx));
        entries.into_iter().map(|(_, _, id)| id).collect()
    }

    /// Advance focus forward in deterministic Tab order (wrapping around within
    /// the active scope / modal trap).
    pub fn tab_next(&mut self) -> Option<FocusId> {
        let order = self.tab_order_ids();
        if order.is_empty() {
            self.focused = None;
            return None;
        }
        let next = match self.focused.and_then(|id| order.iter().position(|&x| x == id)) {
            Some(pos) => order[(pos + 1) % order.len()],
            None => order[0],
        };
        self.focused = Some(next);
        Some(next)
    }

    /// Move focus backward in deterministic BackTab order (wrapping around within
    /// the active scope / modal trap).
    pub fn tab_prev(&mut self) -> Option<FocusId> {
        let order = self.tab_order_ids();
        if order.is_empty() {
            self.focused = None;
            return None;
        }
        let prev = match self.focused.and_then(|id| order.iter().position(|&x| x == id)) {
            Some(pos) => order[(pos + order.len() - 1) % order.len()],
            None => *order.last().expect("non-empty"),
        };
        self.focused = Some(prev);
        Some(prev)
    }

    /// Move focus geometrically in `direction` (`Up`, `Down`, `Left`, `Right`)
    /// within the active modal scope using deterministic spatial-navigation
    /// scoring (favoring aligned candidates along the cross axis).
    pub fn move_focus(&mut self, direction: FocusDirection) -> Option<FocusId> {
        let cur_node = match self.focused.and_then(|id| self.get(id)) {
            Some(n) if n.is_focusable() && self.is_in_active_scope(n) => n.clone(),
            _ => return self.tab_next(),
        };

        let cur_cx = cur_node.rect.x * 2 + cur_node.rect.w;
        let cur_cy = cur_node.rect.y * 2 + cur_node.rect.h;

        let mut best: Option<((i64, i64, usize, u32), FocusId)> = None;

        for (idx, cand) in self.nodes.iter().enumerate() {
            if cand.id == cur_node.id || !cand.is_focusable() || !self.is_in_active_scope(cand) {
                continue;
            }
            let cand_cx = cand.rect.x * 2 + cand.rect.w;
            let cand_cy = cand.rect.y * 2 + cand.rect.h;

            let (primary_delta, cross_delta, cross_overlap) = match direction {
                FocusDirection::Right => {
                    if cand_cx <= cur_cx {
                        continue;
                    }
                    let overlap = ranges_overlap(
                        cur_node.rect.y,
                        cur_node.rect.bottom(),
                        cand.rect.y,
                        cand.rect.bottom(),
                    );
                    (
                        i64::from(cand_cx - cur_cx),
                        i64::from((cand_cy - cur_cy).abs()),
                        overlap,
                    )
                }
                FocusDirection::Left => {
                    if cand_cx >= cur_cx {
                        continue;
                    }
                    let overlap = ranges_overlap(
                        cur_node.rect.y,
                        cur_node.rect.bottom(),
                        cand.rect.y,
                        cand.rect.bottom(),
                    );
                    (
                        i64::from(cur_cx - cand_cx),
                        i64::from((cand_cy - cur_cy).abs()),
                        overlap,
                    )
                }
                FocusDirection::Down => {
                    if cand_cy <= cur_cy {
                        continue;
                    }
                    let overlap = ranges_overlap(
                        cur_node.rect.x,
                        cur_node.rect.right(),
                        cand.rect.x,
                        cand.rect.right(),
                    );
                    (
                        i64::from(cand_cy - cur_cy),
                        i64::from((cand_cx - cur_cx).abs()),
                        overlap,
                    )
                }
                FocusDirection::Up => {
                    if cand_cy >= cur_cy {
                        continue;
                    }
                    let overlap = ranges_overlap(
                        cur_node.rect.x,
                        cur_node.rect.right(),
                        cand.rect.x,
                        cand.rect.right(),
                    );
                    (
                        i64::from(cur_cy - cand_cy),
                        i64::from((cand_cx - cur_cx).abs()),
                        overlap,
                    )
                }
            };

            let cross_weight: i64 = if cross_overlap { 2 } else { 8 };
            let score = primary_delta
                .saturating_mul(primary_delta)
                .saturating_add(cross_weight.saturating_mul(cross_delta.saturating_mul(cross_delta)));
            let key = (score, primary_delta, idx, cand.id.0);
            if best.is_none_or(|(best_key, _)| key < best_key) {
                best = Some((key, cand.id));
            }
        }

        let (_, next_id) = best?;
        self.focused = Some(next_id);
        Some(next_id)
    }

    /// Route a [`HardwareKey`] through the focus tree respecting active modal
    /// focus traps.
    pub fn dispatch_key(&mut self, key: HardwareKey) -> FocusDispatchOutcome {
        match key {
            HardwareKey::Up => self
                .move_focus(FocusDirection::Up)
                .map_or(FocusDispatchOutcome::Unhandled, FocusDispatchOutcome::Focused),
            HardwareKey::Down => self
                .move_focus(FocusDirection::Down)
                .map_or(FocusDispatchOutcome::Unhandled, FocusDispatchOutcome::Focused),
            HardwareKey::Left => self
                .move_focus(FocusDirection::Left)
                .map_or(FocusDispatchOutcome::Unhandled, FocusDispatchOutcome::Focused),
            HardwareKey::Right => self
                .move_focus(FocusDirection::Right)
                .map_or(FocusDispatchOutcome::Unhandled, FocusDispatchOutcome::Focused),
            HardwareKey::Select => {
                if let Some(id) = self.focused
                    && let Some(node) = self.get(id)
                    && node.is_focusable()
                    && self.is_in_active_scope(node)
                {
                    FocusDispatchOutcome::Activated(id)
                } else {
                    FocusDispatchOutcome::Unhandled
                }
            }
            HardwareKey::PageNext | HardwareKey::PagePrev => {
                let forward = key == HardwareKey::PageNext;
                let reader_target = self
                    .focused_node()
                    .filter(|n| {
                        n.role == SemanticRole::ReaderPage
                            && n.is_focusable()
                            && self.is_in_active_scope(n)
                    })
                    .map(|n| n.id)
                    .or_else(|| {
                        self.nodes
                            .iter()
                            .find(|n| {
                                n.role == SemanticRole::ReaderPage
                                    && n.is_focusable()
                                    && self.is_in_active_scope(n)
                            })
                            .map(|n| n.id)
                    });
                // If a modal trap is active and contains no ReaderPage, block
                // background pagination so hardware page buttons cannot leak behind modals.
                if self.has_modal_trap() && reader_target.is_none() {
                    FocusDispatchOutcome::Unhandled
                } else {
                    FocusDispatchOutcome::PageTurn {
                        forward,
                        target: reader_target,
                    }
                }
            }
            HardwareKey::Back => FocusDispatchOutcome::Back {
                modal_active: self.has_modal_trap(),
            },
            HardwareKey::Home => FocusDispatchOutcome::Home,
        }
    }

    /// Export the complete semantic accessibility snapshot for all nodes in the tree.
    pub fn semantic_entries(&self) -> Vec<SemanticEntry> {
        self.nodes
            .iter()
            .map(|n| SemanticEntry {
                id: n.id,
                role: n.role,
                label: n.label.clone(),
                rect: n.rect,
                enabled: n.enabled,
                focused: self.focused == Some(n.id),
                in_active_scope: self.is_in_active_scope(n),
            })
            .collect()
    }

    /// Export `(FocusId, SemanticRole, label)` tuples for all nodes currently in
    /// the active scope (skipping empty labels).
    pub fn export_semantic_labels(&self) -> Vec<(FocusId, SemanticRole, String)> {
        self.nodes
            .iter()
            .filter(|n| self.is_in_active_scope(n) && !n.label.is_empty())
            .map(|n| (n.id, n.role, n.label.clone()))
            .collect()
    }

    /// Render a deterministic human-readable semantic tree dump for accessibility
    /// inspection and golden tests.
    pub fn export_accessibility_text(&self) -> String {
        let mut out = String::new();
        for entry in self.semantic_entries() {
            if !entry.in_active_scope {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(entry.role.as_str());
            out.push_str("] ");
            out.push_str(&entry.label);
            if !entry.enabled {
                out.push_str(" (disabled)");
            }
            if entry.focused {
                out.push_str(" (focused)");
            }
        }
        out
    }
}

#[inline]
const fn ranges_overlap(a0: i32, a1: i32, b0: i32, b1: i32) -> bool {
    a0 < b1 && b0 < a1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_and_backtab_respect_tab_index_enabled_and_interactive_roles() {
        let mut tree = FocusTree::new();
        tree.push(FocusNode::new(
            FocusId(1),
            RectI32::new(0, 0, 200, 40),
            SemanticRole::Heading,
            "Library",
        ));
        tree.push(
            FocusNode::new(
                FocusId(2),
                RectI32::new(0, 50, 120, 48),
                SemanticRole::Button,
                "Second",
            )
            .with_tab_index(2),
        );
        tree.push(
            FocusNode::new(
                FocusId(3),
                RectI32::new(140, 50, 120, 48),
                SemanticRole::Button,
                "Disabled",
            )
            .with_tab_index(1)
            .with_enabled(false),
        );
        tree.push(
            FocusNode::new(
                FocusId(4),
                RectI32::new(280, 50, 120, 48),
                SemanticRole::Tab,
                "First",
            )
            .with_tab_index(0),
        );
        tree.push(
            FocusNode::new(
                FocusId(5),
                RectI32::new(420, 50, 120, 48),
                SemanticRole::Toggle,
                "Third",
            )
            .with_tab_index(2),
        );
        tree.push(
            FocusNode::new(
                FocusId(6),
                RectI32::new(560, 50, 120, 48),
                SemanticRole::TextInput,
                "Programmatic Only",
            )
            .with_tab_index(-1),
        );

        // Expected sequential order: First(4, idx=0) -> Second(2, idx=2) -> Third(5, idx=2).
        // Heading(1), Disabled(3), and negative tab_index(6) are skipped.
        assert_eq!(tree.tab_order_ids(), vec![FocusId(4), FocusId(2), FocusId(5)]);

        assert_eq!(tree.tab_next(), Some(FocusId(4)));
        assert_eq!(tree.tab_next(), Some(FocusId(2)));
        assert_eq!(tree.tab_next(), Some(FocusId(5)));
        assert_eq!(tree.tab_next(), Some(FocusId(4))); // wraps

        assert_eq!(tree.tab_prev(), Some(FocusId(5))); // wraps backward
        assert_eq!(tree.tab_prev(), Some(FocusId(2)));
        assert_eq!(tree.tab_prev(), Some(FocusId(4)));

        // Negative tab_index node can still be focused programmatically.
        assert!(tree.set_focus(FocusId(6)));
        assert_eq!(tree.focused(), Some(FocusId(6)));
    }

    #[test]
    fn directional_movement_and_hardware_key_dispatch_navigate_grid() {
        let mut tree = FocusTree::new();
        // 2x2 button grid + ReaderPage
        tree.push(FocusNode::new(
            FocusId(10),
            RectI32::new(0, 0, 100, 50),
            SemanticRole::Button,
            "TopLeft",
        ));
        tree.push(FocusNode::new(
            FocusId(11),
            RectI32::new(140, 0, 100, 50),
            SemanticRole::Button,
            "TopRight",
        ));
        tree.push(FocusNode::new(
            FocusId(12),
            RectI32::new(0, 80, 100, 50),
            SemanticRole::Button,
            "BottomLeft",
        ));
        tree.push(FocusNode::new(
            FocusId(13),
            RectI32::new(140, 80, 100, 50),
            SemanticRole::Button,
            "BottomRight",
        ));
        tree.push(FocusNode::new(
            FocusId(20),
            RectI32::new(0, 200, 600, 600),
            SemanticRole::ReaderPage,
            "Chapter 1",
        ));

        assert!(tree.set_focus(FocusId(10)));
        assert_eq!(
            tree.dispatch_key(HardwareKey::Right),
            FocusDispatchOutcome::Focused(FocusId(11))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Down),
            FocusDispatchOutcome::Focused(FocusId(13))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Left),
            FocusDispatchOutcome::Focused(FocusId(12))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Up),
            FocusDispatchOutcome::Focused(FocusId(10))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Select),
            FocusDispatchOutcome::Activated(FocusId(10))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::PageNext),
            FocusDispatchOutcome::PageTurn {
                forward: true,
                target: Some(FocusId(20)),
            }
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::PagePrev),
            FocusDispatchOutcome::PageTurn {
                forward: false,
                target: Some(FocusId(20)),
            }
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Home),
            FocusDispatchOutcome::Home
        );
    }

    #[test]
    fn modal_focus_trap_isolates_traversal_blocks_background_and_restores_focus() {
        let mut tree = FocusTree::new();
        tree.push(FocusNode::new(
            FocusId(1),
            RectI32::new(20, 20, 120, 50),
            SemanticRole::Button,
            "Background Menu",
        ));
        tree.push(FocusNode::new(
            FocusId(2),
            RectI32::new(0, 80, 800, 1000),
            SemanticRole::ReaderPage,
            "Book Page",
        ));
        // Modal dialog + its two buttons
        tree.push(FocusNode::new(
            FocusId(100),
            RectI32::new(200, 300, 400, 240),
            SemanticRole::Dialog,
            "Confirm Delete",
        ));
        tree.push(FocusNode::new(
            FocusId(101),
            RectI32::new(220, 460, 150, 56),
            SemanticRole::Button,
            "Cancel",
        ));
        tree.push(FocusNode::new(
            FocusId(102),
            RectI32::new(410, 460, 150, 56),
            SemanticRole::Button,
            "Delete",
        ));

        assert!(tree.set_focus(FocusId(1)));
        tree.push_modal_trap(FocusId(100), [FocusId(101), FocusId(102)]);

        // Focus immediately moved inside modal trap.
        assert!(tree.has_modal_trap());
        assert_eq!(tree.active_modal_dialog(), Some(FocusId(100)));
        assert_eq!(tree.focused(), Some(FocusId(101)));

        // Background focus rejected while modal is active.
        assert!(!tree.set_focus(FocusId(1)));
        // Background page-turn blocked while modal is active.
        assert_eq!(
            tree.dispatch_key(HardwareKey::PageNext),
            FocusDispatchOutcome::Unhandled
        );
        // Back reports modal_active == true.
        assert_eq!(
            tree.dispatch_key(HardwareKey::Back),
            FocusDispatchOutcome::Back { modal_active: true }
        );

        // Tab & directional traversal stay strictly inside the modal trap.
        assert_eq!(tree.tab_next(), Some(FocusId(102)));
        assert_eq!(tree.tab_next(), Some(FocusId(101)));
        assert_eq!(
            tree.dispatch_key(HardwareKey::Right),
            FocusDispatchOutcome::Focused(FocusId(102))
        );
        assert_eq!(
            tree.dispatch_key(HardwareKey::Up),
            FocusDispatchOutcome::Unhandled
        );

        // Popping modal trap restores previous background focus!
        assert_eq!(tree.pop_modal_trap(), Some(FocusId(100)));
        assert!(!tree.has_modal_trap());
        assert_eq!(tree.focused(), Some(FocusId(1)));
    }

    #[test]
    fn semantic_label_export_covers_all_roles_and_active_scope() {
        let mut tree = FocusTree::new();
        tree.push(FocusNode::new(
            FocusId(1),
            RectI32::new(0, 0, 400, 40),
            SemanticRole::Heading,
            "Display Settings",
        ));
        tree.push(FocusNode::new(
            FocusId(2),
            RectI32::new(0, 50, 400, 56),
            SemanticRole::Slider,
            "Brightness",
        ));
        tree.push(
            FocusNode::new(
                FocusId(3),
                RectI32::new(0, 120, 400, 56),
                SemanticRole::ListItem,
                "Warmth",
            )
            .with_enabled(false),
        );
        assert!(tree.set_focus(FocusId(2)));

        let labels = tree.export_semantic_labels();
        assert_eq!(
            labels,
            vec![
                (FocusId(1), SemanticRole::Heading, "Display Settings".to_string()),
                (FocusId(2), SemanticRole::Slider, "Brightness".to_string()),
                (FocusId(3), SemanticRole::ListItem, "Warmth".to_string()),
            ]
        );

        let dump = tree.export_accessibility_text();
        assert_eq!(
            dump,
            "[heading] Display Settings\n[slider] Brightness (focused)\n[list_item] Warmth (disabled)"
        );
    }
}
