    use super::*;

    #[test]
    fn stays_within_root() {
        let root = Path::new("/root");
        assert_eq!(
            normalize_within(root, Path::new("a/b")).unwrap(),
            root.join("a/b")
        );
    }

    #[test]
    fn rejects_escape() {
        assert_eq!(
            normalize_within(Path::new("/root"), Path::new("../etc")),
            None
        );
    }

    #[test]
    fn rejects_absolute() {
        assert_eq!(
            normalize_within(Path::new("/root"), Path::new("/etc/passwd")),
            None
        );
    }

    #[test]
    fn collapses_inner_parent() {
        let root = Path::new("/root");
        assert_eq!(
            normalize_within(root, Path::new("a/../b")).unwrap(),
            root.join("b")
        );
    }
