    use super::*;

    #[test]
    fn merges_overlap() {
        assert_eq!(merge_ranges(&[(0, 10), (5, 20)]), vec![(0, 20)]);
    }

    #[test]
    fn merges_adjacent() {
        assert_eq!(merge_ranges(&[(0, 10), (10, 20)]), vec![(0, 20)]);
    }

    #[test]
    fn keeps_gaps_and_sorts() {
        assert_eq!(merge_ranges(&[(30, 40), (0, 10)]), vec![(0, 10), (30, 40)]);
    }

    #[test]
    fn drops_empty() {
        assert_eq!(merge_ranges(&[(5, 5), (1, 2)]), vec![(1, 2)]);
    }
