use super::*;
#[test]
fn git_empty_tree_matches_known_object() {
    assert_eq!(
        hex(&tree_digest(&BTreeMap::new(), "sha1").unwrap()),
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
    );
}

#[test]
fn legacy_tree_hash_golden() {
    let fixture: Value =
        serde_json::from_str(include_str!("../tests/golden/publication-tree.json")).unwrap();
    for algorithm in ["sha1", "sha256"] {
        let mut tree = BTreeMap::new();
        for file in fixture["files"].as_array().unwrap() {
            let path = file["path"].as_str().unwrap();
            let mode = file["mode"].as_str().unwrap();
            let content = file["content"].as_str().unwrap();
            insert(
                &mut tree,
                path,
                mode.into(),
                object("blob", content.as_bytes(), algorithm).unwrap(),
            )
            .unwrap();
        }
        assert_eq!(
            hex(&tree_digest(&tree, algorithm).unwrap()),
            fixture[algorithm].as_str().unwrap()
        );
    }
}
