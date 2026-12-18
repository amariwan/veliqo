    use super::*;

    #[test]
    fn same_device_and_inode() {
        assert!(same_file(1, 2, 1, 2));
    }

    #[test]
    fn different_inode_is_not_same() {
        assert!(!same_file(1, 2, 1, 3));
    }

    #[test]
    fn different_device_is_not_same() {
        assert!(!same_file(1, 2, 9, 2));
    }
