//! Normal-mode key and multi-key chord decoding.

/// Decode a `KeyEvent` in `Normal` mode given an optional `PendingChord`.
#[must_use]
pub fn decode_normal_key(
    event: super::KeyEvent,
    pending: Option<super::PendingChord>,
) -> super::KeyCommand {
    if event.key == super::Key::Esc {
        return super::KeyCommand::ReturnNormal;
    }

    if event.mods.ctrl && !event.mods.alt && !event.mods.meta {
        return match event.key {
            super::Key::Char('k') | super::Key::Char('K') => super::KeyCommand::OpenFuzzyPicker,
            super::Key::Char('o') => super::KeyCommand::JumpBack,
            super::Key::Char('i') => super::KeyCommand::JumpForward,
            _ => super::KeyCommand::NoOp,
        };
    }

    if let Some(chord) = pending {
        return decode_chord(chord, event.key);
    }

    decode_unprefixed(event)
}

fn decode_unprefixed(event: super::KeyEvent) -> super::KeyCommand {
    match event.key {
        super::Key::Char('1') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Cockpit)
        }
        super::Key::Char('2') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Mosaic)
        }
        super::Key::Char('3') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Review)
        }
        super::Key::Char('4') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::CiFleet)
        }
        super::Key::Char('j') | super::Key::Down => super::KeyCommand::MoveDown,
        super::Key::Char('k') | super::Key::Up => super::KeyCommand::MoveUp,
        super::Key::Char('h') | super::Key::Left => super::KeyCommand::MoveLeft,
        super::Key::Char('l') | super::Key::Right => super::KeyCommand::MoveRight,
        super::Key::Enter if event.mods.shift => super::KeyCommand::InspectNewSplit,
        super::Key::Enter => super::KeyCommand::InspectAdjacent,
        super::Key::Tab => super::KeyCommand::Window(super::WindowAction::FocusNext),
        super::Key::BackTab => super::KeyCommand::Window(super::WindowAction::FocusPrev),
        super::Key::Char('z') => super::KeyCommand::Window(super::WindowAction::ToggleZoom),
        super::Key::Char(' ') => super::KeyCommand::StartChord(super::PendingChord::Space),
        super::Key::Char('g') => super::KeyCommand::StartChord(super::PendingChord::Goto),
        super::Key::Char('[') => super::KeyCommand::StartChord(super::PendingChord::Prev),
        super::Key::Char(']') => super::KeyCommand::StartChord(super::PendingChord::Next),
        super::Key::Char('y') => super::KeyCommand::StartChord(super::PendingChord::Yank),
        super::Key::Char(':') => super::KeyCommand::OpenExBar,
        super::Key::Char('/') => super::KeyCommand::OpenFilterBar,
        super::Key::Char('?') => super::KeyCommand::OpenHelp,
        super::Key::Char('x') => super::KeyCommand::SelectToggle,
        super::Key::Char('X') => super::KeyCommand::SelectRange,
        super::Key::Char('%') => super::KeyCommand::SelectAllFiltered,
        super::Key::Char(',') => super::KeyCommand::SelectCollapse,
        super::Key::Char(ch) => decode_verb_key(ch),
        _ => super::KeyCommand::NoOp,
    }
}

fn decode_verb_key(ch: char) -> super::KeyCommand {
    let verb = match ch {
        'o' => crate::policy::Verb::OpenSplits,
        'i' => crate::policy::Verb::PromptAgent,
        'n' => crate::policy::Verb::NudgeAgentPrefill,
        '>' => crate::policy::Verb::PipeContext,
        'r' => crate::policy::Verb::RenewClaim30m,
        'R' => crate::policy::Verb::RenewClaim60m,
        'p' => crate::policy::Verb::ProbeReconcile,
        'w' => crate::policy::Verb::WakeCampaign,
        'a' => crate::policy::Verb::AcceptPlan,
        'A' => crate::policy::Verb::ApproveUntrustedRun,
        'c' => crate::policy::Verb::CommentReview,
        'v' => crate::policy::Verb::ReviewVerdict,
        'm' => crate::policy::Verb::MarkFileViewed,
        'q' => crate::policy::Verb::EnqueueMergeQueue,
        'C' => crate::policy::Verb::InterruptAttempt,
        'D' => crate::policy::Verb::CancelAttempt,
        _ => return super::KeyCommand::NoOp,
    };
    super::KeyCommand::InvokeVerb(verb)
}

fn decode_chord(chord: super::PendingChord, key: super::Key) -> super::KeyCommand {
    match chord {
        super::PendingChord::Space => decode_space_chord(key),
        super::PendingChord::SpaceWindow => decode_window_chord(key),
        super::PendingChord::SpacePerspective => decode_perspective_chord(key),
        super::PendingChord::Goto => decode_goto_chord(key),
        super::PendingChord::Prev => decode_semantic_chord(key, true),
        super::PendingChord::Next => decode_semantic_chord(key, false),
        super::PendingChord::Yank => decode_yank_chord(key),
    }
}

fn decode_space_chord(key: super::Key) -> super::KeyCommand {
    match key {
        super::Key::Char(' ') | super::Key::Char('f') => super::KeyCommand::OpenFuzzyPicker,
        super::Key::Char('b') => super::KeyCommand::OpenBufferList,
        super::Key::Char('w') => super::KeyCommand::StartChord(super::PendingChord::SpaceWindow),
        super::Key::Char('p') => {
            super::KeyCommand::StartChord(super::PendingChord::SpacePerspective)
        }
        super::Key::Char('a') => super::KeyCommand::OpenActionMenu,
        super::Key::Char('?') => super::KeyCommand::OpenHelp,
        _ => super::KeyCommand::ReturnNormal,
    }
}

fn decode_window_chord(key: super::Key) -> super::KeyCommand {
    let action = match key {
        super::Key::Char('v') => super::WindowAction::SplitVertical,
        super::Key::Char('s') => super::WindowAction::SplitHorizontal,
        super::Key::Char('h') => super::WindowAction::FocusLeft,
        super::Key::Char('j') => super::WindowAction::FocusDown,
        super::Key::Char('k') => super::WindowAction::FocusUp,
        super::Key::Char('l') => super::WindowAction::FocusRight,
        super::Key::Char('1') => super::WindowAction::FocusIndex(1),
        super::Key::Char('2') => super::WindowAction::FocusIndex(2),
        super::Key::Char('3') => super::WindowAction::FocusIndex(3),
        super::Key::Char('4') => super::WindowAction::FocusIndex(4),
        super::Key::Char('z') => super::WindowAction::ToggleZoom,
        super::Key::Char('q') => super::WindowAction::ClosePane,
        super::Key::Char('=') => super::WindowAction::Equalize,
        _ => return super::KeyCommand::ReturnNormal,
    };
    super::KeyCommand::Window(action)
}

fn decode_perspective_chord(key: super::Key) -> super::KeyCommand {
    match key {
        super::Key::Char('1') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Cockpit)
        }
        super::Key::Char('2') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Mosaic)
        }
        super::Key::Char('3') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::Review)
        }
        super::Key::Char('4') => {
            super::KeyCommand::SwitchPerspective(crate::locator::Perspective::CiFleet)
        }
        _ => super::KeyCommand::ReturnNormal,
    }
}

fn decode_goto_chord(key: super::Key) -> super::KeyCommand {
    let target = match key {
        super::Key::Char('c') => super::GraphTarget::Cairn,
        super::Key::Char('l') => super::GraphTarget::ClaimLease,
        super::Key::Char('a') => super::GraphTarget::Attempt,
        super::Key::Char('p') => super::GraphTarget::HerdrPane,
        super::Key::Char('r') => super::GraphTarget::CiRun,
        super::Key::Char('d') => super::GraphTarget::JjDiff,
        super::Key::Char('q') => super::GraphTarget::MergeQueue,
        super::Key::Char('m') => super::GraphTarget::Machine,
        super::Key::Char('s') => super::GraphTarget::Swarm,
        super::Key::Char('[') => super::GraphTarget::CausalPrev,
        super::Key::Char(']') => super::GraphTarget::CausalNext,
        _ => return super::KeyCommand::ReturnNormal,
    };
    super::KeyCommand::GraphJump(target)
}

fn decode_semantic_chord(key: super::Key, is_prev: bool) -> super::KeyCommand {
    let jump = match key {
        super::Key::Char('e') => super::SemanticJump::Escalation,
        super::Key::Char('f') => super::SemanticJump::FailureOrHunk,
        super::Key::Char('c') => super::SemanticJump::ExpiringClaim,
        super::Key::Char('d') => super::SemanticJump::OpenDecision,
        super::Key::Char('s') => super::SemanticJump::SwarmSeq,
        _ => return super::KeyCommand::ReturnNormal,
    };
    if is_prev {
        super::KeyCommand::SemanticPrev(jump)
    } else {
        super::KeyCommand::SemanticNext(jump)
    }
}

fn decode_yank_chord(key: super::Key) -> super::KeyCommand {
    let verb = match key {
        super::Key::Char('i') => crate::policy::Verb::YankIdentity,
        super::Key::Char('u') => crate::policy::Verb::YankUrl,
        super::Key::Char('a') => crate::policy::Verb::YankAttach,
        super::Key::Char('c') => crate::policy::Verb::YankCli,
        _ => return super::KeyCommand::ReturnNormal,
    };
    super::KeyCommand::InvokeVerb(verb)
}
