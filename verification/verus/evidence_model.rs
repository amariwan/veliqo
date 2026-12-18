use vstd::prelude::*;

verus! {
// Abstract acceptance condition for a certificate's evidence.
spec fn evidence_allowed(hash_matches: bool, content_known: bool, generation: u32,
    metadata_known: bool, filesystem_known: bool, minimum_reclaim: u64) -> bool {
    hash_matches && content_known && generation != 0 && metadata_known
        && filesystem_known && minimum_reclaim > 0
}

// Every descriptor field used by the native revalidation must agree.
spec fn transaction_allowed(identity: bool, generation_matches: bool, generation: u32,
    length: bool, modified: bool, change: bool, content: bool, binding: bool) -> bool {
    identity && generation_matches && generation != 0 && length && modified
        && change && content && binding
}

// The decision order is part of the model: original evidence takes precedence.
#[derive(PartialEq, Eq)]
enum RecoveryDecision { Committed, Aborted, Manual }

spec fn recovery_model(original: bool, bound: bool, content_matches: bool,
    content_known: bool, length_matches: bool) -> RecoveryDecision {
    if original { RecoveryDecision::Aborted }
    else if bound && content_matches && content_known && length_matches {
        RecoveryDecision::Committed
    } else { RecoveryDecision::Manual }
}

// Recovery may settle only the original or the fully bound result.
proof fn recovery_is_fail_closed(original: bool, bound: bool, content_matches: bool,
    content_known: bool, length_matches: bool)
    ensures
        (recovery_model(original, bound, content_matches, content_known, length_matches)
            == RecoveryDecision::Aborted) <==> original,
        (recovery_model(original, bound, content_matches, content_known, length_matches)
            == RecoveryDecision::Committed) <==>
            (!original && bound && content_matches && content_known && length_matches),
        (recovery_model(original, bound, content_matches, content_known, length_matches)
            == RecoveryDecision::Manual) <==>
            (!original && !(bound && content_matches && content_known && length_matches)),
{
}

proof fn accepted_evidence_is_complete(hash_matches: bool, content_known: bool,
    generation: u32, metadata_known: bool, filesystem_known: bool, minimum_reclaim: u64)
    ensures
        evidence_allowed(hash_matches, content_known, generation, metadata_known,
            filesystem_known, minimum_reclaim) ==>
            (hash_matches && content_known && generation != 0 && metadata_known
                && filesystem_known && minimum_reclaim > 0),
{
}

proof fn revalidation_requires_every_field(identity: bool, generation_matches: bool,
    generation: u32, length: bool, modified: bool, change: bool, content: bool, binding: bool)
    ensures
        transaction_allowed(identity, generation_matches, generation, length, modified,
            change, content, binding) ==>
            (identity && generation_matches && generation != 0 && length && modified
                && change && content && binding),
{
}

// The runner inserts the production functions with refinement contracts.
// PRODUCTION_PREDICATE
// PRODUCTION_TRANSACTION
// PRODUCTION_RECOVERY
}

fn main() {}
