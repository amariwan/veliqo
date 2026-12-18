    use super::*;

    #[test]
    fn even_split() {
        assert_eq!(split_budget(10, 2), (5, 5));
    }

    #[test]
    fn remainder_stays_with_last_part() {
        assert_eq!(split_budget(10, 3), (3, 4));
    }

    #[test]
    fn zero_parts_allocates_nothing() {
        assert_eq!(split_budget(10, 0), (0, 10));
    }

    #[test]
    fn pieces_never_exceed_total() {
        for total in 0..50u64 {
            for parts in 0..8u64 {
                let (each, last) = split_budget(total, parts);
                if parts > 0 {
                    assert!(each * (parts - 1) + last == total);
                }
            }
        }
    }
