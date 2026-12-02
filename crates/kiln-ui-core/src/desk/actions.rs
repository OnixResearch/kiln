//! Normal-mode command execution, split window navigation, and exact-identity jump history.

impl super::WorkspaceState {
    pub(super) fn execute_command(
        &mut self,
        cmd: crate::bindings::KeyCommand,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        match cmd {
            crate::bindings::KeyCommand::ReturnNormal => {
                self.pending_chord = None;
                self.overlay = crate::geom::Layer2Overlay::None;
                self.mode = crate::bindings::Mode::Normal;
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::StartChord(chord) => {
                self.pending_chord = Some(chord);
                self.overlay = crate::geom::Layer2Overlay::WhichKey { chord };
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::SwitchPerspective(perspective) => {
                self.switch_perspective(perspective)
            }
            crate::bindings::KeyCommand::MoveDown => {
                self.pending_chord = None;
                alloc::vec![crate::engine::UiEffect::MoveCursor { delta: 1 }]
            }
            crate::bindings::KeyCommand::MoveUp => {
                self.pending_chord = None;
                alloc::vec![crate::engine::UiEffect::MoveCursor { delta: -1 }]
            }
            crate::bindings::KeyCommand::MoveLeft
            | crate::bindings::KeyCommand::MoveRight
            | crate::bindings::KeyCommand::NoOp => {
                self.pending_chord = None;
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::InspectAdjacent => self.inspect_primary(false),
            crate::bindings::KeyCommand::InspectNewSplit => self.inspect_primary(true),
            crate::bindings::KeyCommand::JumpBack => self.jump_back(),
            crate::bindings::KeyCommand::JumpForward => self.jump_forward(),
            crate::bindings::KeyCommand::Window(action) => {
                self.pending_chord = None;
                self.overlay = crate::geom::Layer2Overlay::None;
                self.apply_window_action(action);
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::InvokeVerb(raw_verb) => {
                self.pending_chord = None;
                self.overlay = crate::geom::Layer2Overlay::None;
                self.invoke_verb(raw_verb, now_ms)
            }
            other => self.execute_navigation_or_overlay(other),
        }
    }

    fn execute_navigation_or_overlay(
        &mut self,
        cmd: crate::bindings::KeyCommand,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.pending_chord = None;
        match cmd {
            crate::bindings::KeyCommand::SemanticPrev(target) => {
                self.overlay = crate::geom::Layer2Overlay::None;
                alloc::vec![crate::engine::UiEffect::SemanticNavigate {
                    direction: -1,
                    target,
                }]
            }
            crate::bindings::KeyCommand::SemanticNext(target) => {
                self.overlay = crate::geom::Layer2Overlay::None;
                alloc::vec![crate::engine::UiEffect::SemanticNavigate {
                    direction: 1,
                    target,
                }]
            }
            crate::bindings::KeyCommand::GraphJump(target) => {
                self.overlay = crate::geom::Layer2Overlay::None;
                alloc::vec![crate::engine::UiEffect::GraphCrossJump {
                    from: self.selection.primary.clone(),
                    target,
                }]
            }
            crate::bindings::KeyCommand::SelectToggle => {
                if let Some(primary) = self.selection.primary.clone() {
                    self.selection.toggle(primary);
                }
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::SelectCollapse => {
                self.selection.collapse_to_primary();
                alloc::vec::Vec::new()
            }
            crate::bindings::KeyCommand::OpenFuzzyPicker => {
                self.open_overlay(crate::geom::Layer2Overlay::FuzzyPicker {
                    query: alloc::string::String::new(),
                })
            }
            crate::bindings::KeyCommand::OpenBufferList => {
                self.open_overlay(crate::geom::Layer2Overlay::FuzzyPicker {
                    query: alloc::string::String::from("buf:"),
                })
            }
            crate::bindings::KeyCommand::OpenActionMenu => {
                self.open_overlay(crate::geom::Layer2Overlay::ActionMenu)
            }
            crate::bindings::KeyCommand::OpenHelp => {
                self.open_overlay(crate::geom::Layer2Overlay::Help)
            }
            crate::bindings::KeyCommand::OpenExBar => {
                self.open_dock(crate::geom::Layer1Dock::CommandBar {
                    input: alloc::string::String::new(),
                })
            }
            crate::bindings::KeyCommand::OpenFilterBar => {
                self.open_dock(crate::geom::Layer1Dock::FilterBar {
                    query: alloc::string::String::new(),
                })
            }
            _ => alloc::vec::Vec::new(),
        }
    }

    fn open_overlay(
        &mut self,
        overlay: crate::geom::Layer2Overlay,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.mode = crate::bindings::Mode::Command;
        self.overlay = overlay;
        alloc::vec::Vec::new()
    }

    fn open_dock(
        &mut self,
        dock: crate::geom::Layer1Dock,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.mode = crate::bindings::Mode::Command;
        self.overlay = crate::geom::Layer2Overlay::None;
        self.dock = dock;
        alloc::vec::Vec::new()
    }

    fn switch_perspective(
        &mut self,
        perspective: crate::locator::Perspective,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.pending_chord = None;
        self.overlay = crate::geom::Layer2Overlay::None;
        self.perspective = perspective;
        self.layout = crate::geom::SplitTree::for_perspective(perspective, self.viewport_tier);
        self.focused_pane = crate::geom::PaneId(1);
        self.zoomed_pane = None;
        let buf = self.active_buffer();
        self.record_jump(perspective, buf.clone());
        alloc::vec![crate::engine::UiEffect::SyncUrl {
            query: buf.to_query_string(perspective),
        }]
    }

    fn inspect_primary(&mut self, is_new_split: bool) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.pending_chord = None;
        match self.selection.primary.clone() {
            Some(target) => alloc::vec![crate::engine::UiEffect::InspectTarget {
                target,
                new_split: is_new_split,
            }],
            None => alloc::vec::Vec::new(),
        }
    }

    fn jump_back(&mut self) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.pending_chord = None;
        if self.jump_index > 0 {
            self.jump_index -= 1;
            return self.apply_jump_entry();
        }
        alloc::vec::Vec::new()
    }

    fn jump_forward(&mut self) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.pending_chord = None;
        if self.jump_index + 1 < self.jump_history.len() {
            self.jump_index += 1;
            return self.apply_jump_entry();
        }
        alloc::vec::Vec::new()
    }

    fn split_focused(&mut self, axis: crate::geom::Axis) {
        let new_id = crate::geom::PaneId(self.next_pane_id);
        if self
            .layout
            .split_pane(self.focused_pane, axis, new_id, self.active_buffer())
        {
            self.next_pane_id = self.next_pane_id.saturating_add(1);
            self.focused_pane = new_id;
            self.zoomed_pane = None;
        }
    }

    fn apply_window_action(&mut self, action: crate::bindings::WindowAction) {
        let ids = self.layout.pane_ids();
        match action {
            crate::bindings::WindowAction::SplitVertical => {
                self.split_focused(crate::geom::Axis::Vertical);
            }
            crate::bindings::WindowAction::SplitHorizontal => {
                self.split_focused(crate::geom::Axis::Horizontal);
            }
            crate::bindings::WindowAction::FocusNext
            | crate::bindings::WindowAction::FocusRight
            | crate::bindings::WindowAction::FocusDown => {
                if !ids.is_empty()
                    && let Some(pos) = ids.iter().position(|id| *id == self.focused_pane)
                {
                    let next_idx = if pos + 1 < ids.len() { pos + 1 } else { 0 };
                    if let Some(next) = ids.get(next_idx).copied() {
                        self.focused_pane = next;
                    }
                }
            }
            crate::bindings::WindowAction::FocusPrev
            | crate::bindings::WindowAction::FocusLeft
            | crate::bindings::WindowAction::FocusUp => {
                if let Some(pos) = ids.iter().position(|id| *id == self.focused_pane) {
                    let prev_idx = if pos == 0 {
                        ids.len().saturating_sub(1)
                    } else {
                        pos - 1
                    };
                    if let Some(prev) = ids.get(prev_idx).copied() {
                        self.focused_pane = prev;
                    }
                }
            }
            crate::bindings::WindowAction::FocusIndex(idx) => {
                if idx > 0
                    && let Some(target) = ids.get(usize::from(idx - 1)).copied()
                {
                    self.focused_pane = target;
                }
            }
            crate::bindings::WindowAction::ToggleZoom => {
                self.zoomed_pane = if self.zoomed_pane == Some(self.focused_pane) {
                    None
                } else {
                    Some(self.focused_pane)
                };
            }
            crate::bindings::WindowAction::ClosePane => {
                if self.layout.close_pane(self.focused_pane) {
                    self.zoomed_pane = None;
                    if let Some(first) = self.layout.pane_ids().first().copied() {
                        self.focused_pane = first;
                    }
                }
            }
            crate::bindings::WindowAction::Equalize => self.layout.equalize(),
        }
    }

    pub(super) fn record_jump(
        &mut self,
        perspective: crate::locator::Perspective,
        uri: crate::locator::BufferUri,
    ) {
        if self.jump_index + 1 < self.jump_history.len() {
            self.jump_history.truncate(self.jump_index + 1);
        }
        if self.jump_history.len() >= super::MAX_JUMP_HISTORY {
            self.jump_history.remove(0);
        }
        self.jump_history.push((perspective, uri));
        self.jump_index = self.jump_history.len().saturating_sub(1);
    }

    fn apply_jump_entry(&mut self) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let Some((perspective, uri)) = self.jump_history.get(self.jump_index).cloned() else {
            return alloc::vec::Vec::new();
        };
        self.perspective = perspective;
        self.layout = crate::geom::SplitTree::for_perspective(perspective, self.viewport_tier);
        self.focused_pane = crate::geom::PaneId(1);
        if let Some(pane) = self.layout.find_mut(crate::geom::PaneId(1)) {
            pane.tabs = alloc::vec![uri.clone()];
            pane.active_tab = 0;
        }
        alloc::vec![crate::engine::UiEffect::SyncUrl {
            query: uri.to_query_string(perspective),
        }]
    }
}
