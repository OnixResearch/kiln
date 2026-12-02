//! Validator, parser, and stage classifier unit tests.

#[test]
fn change_id_and_content_validators_enforce_hygiene() {
    assert_eq!(
        super::super::validate_change_id("add-projects-api"),
        Ok("add-projects-api".to_owned())
    );
    assert_eq!(super::super::validate_change_id("v2"), Ok("v2".to_owned()));
    for bad in [
        "",
        "-starts-with-dash",
        "UpperCase",
        "../escape",
        "a/b",
        "a\\b",
        "has space",
        "has\nnewline",
        &"a".repeat(97),
    ] {
        assert!(
            super::super::validate_change_id(bad).is_err(),
            "expected error for {bad:?}"
        );
    }

    assert!(super::super::validate_artifact_content("ok markdown").is_ok());
    assert!(super::super::validate_artifact_content("bad\0nul").is_err());
    assert!(
        super::super::validate_artifact_content(
            &"x".repeat(super::super::MAX_CAIRN_ARTIFACT_BYTES + 1)
        )
        .is_err()
    );
}

#[test]
fn task_parser_stage_classifier_and_dependency_cycles_work() {
    let tasks_md = "## Phase 1\n- [x] First done\n- [ ] Second todo\n* [X] Third done\n";
    let items = super::super::parse_task_items(tasks_md);
    assert_eq!(items.len(), 3);
    assert_eq!(
        items.first(),
        Some(&super::super::TaskItem {
            index: 0,
            done: true,
            text: "First done".to_owned(),
        })
    );
    assert_eq!(
        items.get(1),
        Some(&super::super::TaskItem {
            index: 1,
            done: false,
            text: "Second todo".to_owned(),
        })
    );

    assert_eq!(
        super::super::classify_stage(true, "p", "d", tasks_md, 3),
        super::super::CairnStage::Archived
    );
    assert_eq!(
        super::super::classify_stage(false, "p", "d", tasks_md, 3),
        super::super::CairnStage::Ready
    );
    assert_eq!(
        super::super::classify_stage(false, "p", "d", "notes", 0),
        super::super::CairnStage::Tasks
    );
    assert_eq!(
        super::super::classify_stage(false, "p", "d", "", 0),
        super::super::CairnStage::Design
    );
    assert_eq!(
        super::super::classify_stage(false, "p", "", "", 0),
        super::super::CairnStage::Proposal
    );

    let graph = std::collections::BTreeMap::from([
        ("a".to_owned(), vec!["b".to_owned()]),
        ("b".to_owned(), vec!["c".to_owned()]),
        ("c".to_owned(), vec!["a".to_owned()]),
    ]);
    assert!(super::super::has_dependency_cycle(&graph, "a"));

    let acyclic = std::collections::BTreeMap::from([
        ("a".to_owned(), vec!["b".to_owned()]),
        ("b".to_owned(), vec!["c".to_owned()]),
        ("c".to_owned(), Vec::new()),
    ]);
    assert!(!super::super::has_dependency_cycle(&acyclic, "a"));
}

#[test]
fn parse_task_items_supports_extended_markdown_bullets_and_skips_code_fences() {
    let md = "\
## Tasks
- [x] Dash done
*  [ ] Star multi-space todo
+ [X] Plus uppercase done
1. [ ] Ordered dot todo
2) [x] Ordered paren done
```markdown
- [ ] Not a real task inside backtick fence
+ [x] Also ignored
```
~~~
1. [x] Ignored inside tilde fence
~~~
- [x]NoSpaceAfterCheckboxIgnored
- [ ] Final real todo
";
    let items = super::super::parse_task_items(md);
    let pairs: Vec<(bool, &str)> = items
        .iter()
        .map(|item| (item.done, item.text.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (true, "Dash done"),
            (false, "Star multi-space todo"),
            (true, "Plus uppercase done"),
            (false, "Ordered dot todo"),
            (true, "Ordered paren done"),
            (false, "Final real todo"),
        ]
    );
    for (idx, item) in items.iter().enumerate() {
        assert_eq!(item.index, idx);
    }
}
