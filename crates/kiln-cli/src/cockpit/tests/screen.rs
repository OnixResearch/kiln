//! Tests for bounded viewport rendering, ANSI sanitization, narrow prompts, and Unicode widths.

fn assert_frame_bounds(
    frame: &[crate::cockpit::render::frame::Line],
    cols: u16,
    rows: u16,
    view: crate::cockpit::core::args::Tab,
    is_help_visible: bool,
) {
    assert!(
        frame.len() <= usize::from(rows),
        "vertical overflow at {cols}x{rows} view={view:?} help={is_help_visible}: {} > {rows}",
        frame.len()
    );
    for (idx, line) in frame.iter().enumerate() {
        let plain = line.plain_text();
        assert!(
            crate::cockpit::core::text::display_width(&plain) <= usize::from(cols),
            "horizontal overflow at {cols}x{rows} row {idx} view={view:?}: width={} > {cols} ({plain:?})",
            crate::cockpit::core::text::display_width(&plain)
        );
        assert!(
            !plain.chars().any(char::is_control),
            "control char leaked on row {idx}: {plain:?}"
        );
        assert!(
            !plain.to_ascii_lowercase().contains("cordon"),
            "stale cordon vocabulary leaked on row {idx}: {plain:?}"
        );
    }
}

fn assert_chrome_present(
    frame: &[crate::cockpit::render::frame::Line],
    cols: u16,
    rows: u16,
    view: crate::cockpit::core::args::Tab,
    is_help_visible: bool,
) {
    let row0 = frame
        .first()
        .map(crate::cockpit::render::frame::Line::plain_text)
        .unwrap_or_default();
    let row1 = frame
        .get(1)
        .map(crate::cockpit::render::frame::Line::plain_text)
        .unwrap_or_default();
    let last = frame
        .last()
        .map(crate::cockpit::render::frame::Line::plain_text)
        .unwrap_or_default();
    assert!(
        row0.contains("KILN"),
        "header missing KILN at {cols}x{rows}: {row0:?}"
    );
    assert!(
        row0.contains("DISPATCH:"),
        "header missing DISPATCH at {cols}x{rows}: {row0:?}"
    );
    assert!(
        row0.contains("RV:"),
        "header missing RV at {cols}x{rows}: {row0:?}"
    );
    assert!(
        row1.contains("[1]"),
        "tabs missing [1] at {cols}x{rows}: {row1:?}"
    );
    assert!(
        row1.contains("[8]"),
        "tabs missing [8] at {cols}x{rows}: {row1:?}"
    );
    assert!(
        row1.contains(&format!("Active: {}", view.as_str().to_uppercase())),
        "tabs missing Active view at {cols}x{rows}: {row1:?}"
    );
    assert!(
        last.contains("q quit"),
        "footer missing at bottom for {cols}x{rows} help={is_help_visible}: {last:?}"
    );
    if is_help_visible {
        assert!(
            last.contains("KEYS:"),
            "help legend missing KEYS: at {cols}x{rows}: {last:?}"
        );
    }
}

#[test]
fn frame_fits_strict_viewport_bounds_across_all_views_and_sizes() {
    let mut state = super::fixture::rich_ui_state();
    let sizes = [
        (60u16, 20u16),
        (80, 24),
        (100, 30),
        (140, 40),
        (200, 55),
        (40, 12),
    ];
    for (cols, rows) in sizes {
        for view in crate::cockpit::core::args::Tab::ALL {
            for is_help_visible in [false, true] {
                state.view = view;
                state.is_help_visible = is_help_visible;
                state.clamp_selection();
                let frame =
                    crate::cockpit::render::frame::build_screen(&state, cols, rows, 11_000, true);
                assert_frame_bounds(&frame, cols, rows, view, is_help_visible);
                if cols >= 60 && rows >= 20 {
                    assert_chrome_present(&frame, cols, rows, view, is_help_visible);
                }
            }
        }
    }
}

#[test]
fn frame_strips_injected_ansi_and_preserves_filter_cursor_for_wide_input() {
    let mut state = super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Panes;
    state.snapshot.error = Some("bad\x1b[31merror\r\ninjected".to_owned());
    state.notice = Some("status\x1b]7501;spoof\x07line".to_owned());
    state.pane_preview = Some(
        "compiling...\n\x1b]7501;state=working:app=omp:msg=VGVzdA==\x1b\\\n\x1b[32mok\x1b[0m\n"
            .to_owned(),
    );
    state.is_editing_filter = true;
    state.filter = "日本語フィルタ_long_query_".repeat(4);

    let frame = crate::cockpit::render::frame::build_screen(&state, 80, 24, 11_000, false);
    assert!(frame.len() <= 24);
    let mut full_text = String::new();
    for line in &frame {
        let plain = line.plain_text();
        assert!(
            crate::cockpit::core::text::display_width(&plain) <= 80,
            "overflow: {plain:?}"
        );
        assert!(
            !plain.chars().any(char::is_control),
            "control char leaked: {plain:?}"
        );
        assert!(!plain.contains("[31m"), "raw CSI leaked: {plain:?}");
        assert!(!plain.contains("[32m"), "raw CSI leaked: {plain:?}");
        assert!(!plain.contains("]7501;"), "raw OSC leaked: {plain:?}");
        full_text.push_str(&plain);
        full_text.push('\n');
    }
    assert!(full_text.contains("baderrorinjected"), "{full_text}");
    assert!(full_text.contains("statusline"), "{full_text}");
    let filter_line = frame
        .get(2)
        .map(crate::cockpit::render::frame::Line::plain_text)
        .unwrap_or_default();
    assert!(filter_line.starts_with("FILTER: /"), "{filter_line:?}");
    assert!(filter_line.ends_with('_'), "{filter_line:?}");
}

#[test]
fn confirm_prompt_preserves_yn_suffix_at_narrow_widths() {
    let mut state = super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Cairn;
    state.cairn_submode = crate::cockpit::core::model::CairnSubMode::Changes;
    let auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "kiln-cockpit-tui",
        "tui-operator",
    );
    let empty_deps: Vec<String> = Vec::new();
    let candidates = vec![kiln_core::fleet::cairn_dag::CairnLaunchCandidate {
        repository: "brittonr/aspen",
        change_id: "add-consensus-fast-path-acceleration",
        archived: false,
        task_done: 1,
        task_total: 4,
        depends_on: &empty_deps,
    }];
    let plan_witness = kiln_core::fleet::action_witnesses::prove_slurm_cairn_dag_plan(
        &auth,
        &kiln_core::fleet::action_witnesses::SlurmCairnDagInput {
            candidates: &candidates,
            repository: "brittonr/aspen",
            root_change_id: Some("add-consensus-fast-path-acceleration"),
            project_has_checkout: true,
            agent_kind: Some("claude"),
            partition: Some("batch"),
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            slurm: None,
        },
    )
    .ok();
    assert!(plan_witness.is_some());
    state.pending =
        plan_witness.map(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagPlan);
    state.notice = Some(
        "Confirm DRY-RUN Slurm Cairn DAG for brittonr/aspen (add-consensus-fast-path-acceleration) [agent=claude part=batch]? [y/n]"
            .to_owned(),
    );
    for (cols, rows) in [(60u16, 20u16), (80, 24), (100, 30)] {
        let frame = crate::cockpit::render::frame::build_screen(&state, cols, rows, 11_000, false);
        let status_line = frame
            .iter()
            .map(crate::cockpit::render::frame::Line::plain_text)
            .find(|line| line.starts_with("STATUS:"))
            .unwrap_or_default();
        assert!(
            status_line.contains("[y/n]"),
            "confirm [y/n] truncated at {cols}x{rows}: {status_line:?}"
        );
        assert!(
            crate::cockpit::core::text::display_width(&status_line) <= usize::from(cols),
            "confirm status overflow at {cols}x{rows}: {status_line:?}"
        );
    }
}

#[test]
fn unicode_emoji_and_combining_widths_and_panes_preview_non_starvation() {
    assert_eq!(crate::cockpit::core::text::char_display_width('✅'), 2);
    assert_eq!(crate::cockpit::core::text::char_display_width('❌'), 2);
    assert_eq!(crate::cockpit::core::text::char_display_width('⚡'), 2);
    assert_eq!(crate::cockpit::core::text::char_display_width('⭐'), 2);
    assert_eq!(crate::cockpit::core::text::char_display_width('🇯'), 2);
    assert_eq!(
        crate::cockpit::core::text::char_display_width('\u{0301}'),
        0
    );
    assert_eq!(
        crate::cockpit::core::text::char_display_width('\u{200D}'),
        0
    );
    assert_eq!(
        crate::cockpit::core::text::char_display_width('\u{FE0F}'),
        0
    );
    assert_eq!(
        crate::cockpit::core::text::display_width("e\u{0301}✅⚡"),
        5
    );
    assert_eq!(
        crate::cockpit::core::text::display_width(&crate::cockpit::core::text::pad_right_to_width(
            "日本語",
            7
        )),
        7
    );

    let mut state = super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Panes;
    state.is_help_visible = true;
    let frame = crate::cockpit::render::frame::build_screen(&state, 60, 20, 11_000, false);
    assert!(frame.len() <= 20);
    let joined: String = frame
        .iter()
        .map(crate::cockpit::render::frame::Line::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("PANE CAPTURE"),
        "preview header starved at 60x20:\n{joined}"
    );
    assert!(
        joined.contains("  | output line"),
        "preview content lines starved at 60x20:\n{joined}"
    );
}

#[test]
fn header_renders_mantle_status_indicator_and_omits_when_absent() {
    let mut state = super::fixture::rich_ui_state();
    let frame = crate::cockpit::render::frame::build_screen(&state, 100, 24, 11_000, false);
    let row2 = frame
        .get(2)
        .map(crate::cockpit::render::frame::Line::plain_text)
        .unwrap_or_default();
    assert!(
        row2.contains("MANTLE OK | 1/1 BUILDERS | HIT 75% (3/4)"),
        "expected Mantle telemetry row, got: {row2:?}"
    );
    assert!(
        row2.contains("RUST-CACHE:ON"),
        "expected rust-cache indicator on wide terminal, got: {row2:?}"
    );

    state.extras.mantle = None;
    let frame_none = crate::cockpit::render::frame::build_screen(&state, 100, 24, 11_000, false);
    let joined_none: String = frame_none
        .iter()
        .map(crate::cockpit::render::frame::Line::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined_none.contains("MANTLE OK"),
        "mantle row should be omitted when snapshot is None"
    );
}
