// The release gate in bench/phase-baseline.md is optional, so this test only
// checks the version and release notes.
#[test]
fn release_has_matching_editor_version_and_notes() {
    let version = env!("CARGO_PKG_VERSION");
    let extension: serde_json::Value =
        serde_json::from_str(include_str!("../extension/package.json")).unwrap();
    assert_eq!(extension["version"], version);

    let features = include_str!("../FEATURES.md");
    assert!(features.contains(&format!("**Microlite {version} ·")));
    let mut sections = features.split("\n## ").skip(1);
    let mut changes = sections.next().unwrap();
    if changes.lines().next() == Some("Unreleased") {
        changes = sections.next().expect("missing release notes");
    }
    assert_eq!(
        changes.lines().next().unwrap(),
        format!("Changes in {version}")
    );
    assert!(changes.lines().any(|line| line.starts_with("- ")));
}
