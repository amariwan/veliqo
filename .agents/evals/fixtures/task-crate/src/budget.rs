//! Bounded resource budgeting.

/// Splits `total` across `parts`.
///
/// Returns `(per_part, remainder_carried_by_last)`. With zero parts the whole
/// budget is returned as the remainder and nothing is allocated.
pub fn split_budget(total: u64, parts: u64) -> (u64, u64) {
    if parts == 0 {
        return (0, total);
    }
    let each = total / parts;
    (each, total - each * (parts - 1))
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
