use super::*;
use crate::compress::tests::tempdir;
use std::os::unix::fs::symlink;

fn scan_paths(paths: &[PathBuf]) -> Scan {
    scan(
        paths,
        &Options {
            exclude: &[],
            open_for_writing: &HashSet::new(),
            min_size: 1,
            dry_run: true,
        },
        &ScanStats::default(),
    )
}

#[test]
fn hard_links_are_not_candidates_for_replacement() {
    let root = tempdir();
    let first = root.join("first");
    let second = root.join("second");
    std::fs::write(&first, vec![b'a'; 32 * 1024]).unwrap();
    std::fs::hard_link(&first, &second).unwrap();
    let result = scan_paths(std::slice::from_ref(&root));
    assert!(result.files.is_empty());
    assert_eq!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap()
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scans_only_selected_files_and_deduplicates_overlapping_roots() {
    let root = std::fs::canonicalize(tempdir()).unwrap();
    let nested = root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let first = root.join("first");
    let other = root.join("other");
    let inside = nested.join("inside");
    let link = root.join("link");
    for path in [&first, &other, &inside] {
        std::fs::write(path, vec![b'a'; 32 * 1024]).unwrap();
    }
    symlink(&other, &link).unwrap();

    let selected = scan_paths(&[first.clone(), first.clone(), link]);
    assert_eq!(selected.files.len(), 1);
    assert_eq!(selected.path(&selected.files[0]), first);
    let file = &selected.files[0];
    assert!(file.atime.sec > 0 && file.mtime.sec > 0 && file.ctime.sec > 0);

    let mixed = scan_paths(&[nested, inside.clone(), first.clone()]);
    let paths: HashSet<_> = mixed.files.iter().map(|file| mixed.path(file)).collect();
    assert_eq!(paths, HashSet::from([first, inside]));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn protected_workloads_are_not_candidates_even_when_explicit() {
    let root = std::fs::canonicalize(tempdir()).unwrap();
    let git = root.join(".git");
    std::fs::create_dir(&git).unwrap();
    let object = git.join("object");
    let database = root.join("data.sqlite");
    let document = root.join("document");
    for path in [&object, &database, &document] {
        std::fs::write(path, vec![b'a'; 32 * 1024]).unwrap();
    }
    let scan = scan_paths(&[root.clone(), git, object, database]);
    assert_eq!(scan.files.len(), 1);
    assert_eq!(scan.path(&scan.files[0]), document);
    std::fs::remove_dir_all(root).unwrap();
}
