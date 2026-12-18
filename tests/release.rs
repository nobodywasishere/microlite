#[test]
fn release_has_matching_editor_notes_and_benchmark_record() {
    let version = env!("CARGO_PKG_VERSION");
    let extension: serde_json::Value =
        serde_json::from_str(include_str!("../extension/package.json")).unwrap();
    assert_eq!(extension["version"], version);

    let features = include_str!("../FEATURES.md");
    assert!(features.contains(&format!("**Microlite {version} ·")));
    let changes = features.split("\n## ").nth(1).unwrap();
    assert_eq!(
        changes.lines().next().unwrap(),
        format!("Changes in {version}")
    );
    assert!(changes.lines().any(|line| line.starts_with("- ")));

    let comparison = format!(" to {version}");
    let record = include_str!("../bench/phase-baseline.md")
        .split("\n## ")
        .find(|section| {
            section
                .lines()
                .next()
                .is_some_and(|title| title.ends_with(&comparison))
        })
        .expect("record the comparison against the previous release");
    for workload in [
        "Native definitions",
        "WASM definitions",
        "Revert to definition",
    ] {
        assert!(record.contains(workload), "missing {workload} results");
    }
    assert!(record.contains("timing gate passed") || record.contains("timing gate failed"));
}
