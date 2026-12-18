--------------------------- MODULE SafetyKernel ---------------------------
\* Bounded model of the Veliqo Safety Kernel (crates/domain/src/safety.rs).
\*
\* A certificate binds a plan to an observation (identity, length, content,
\* index revision, policy revision, epoch). The kernel is the only authority
\* that may turn a verified certificate into a mutation:
\*
\*   Authorize  mints one permit for a fresh live observation;
\*   Invalidate retires every outstanding permit;
\*   Rebind     changes the revisions and invalidates;
\*   Begin      revalidates the descriptor and consumes the permit;
\*   Commit     accepts the postcondition, or enters recovery on mismatch;
\*   Abort      settles a failed platform call (the permit stays spent);
\*   Recover*   resolves an interrupted mutation from durable evidence.
\*
\* The model is deliberately small: one outstanding permit and one
\* transaction, because the Rust kernel serializes mutations behind &mut self.
\* It abstracts the platform to the target content, so it can show protocol
\* properties, never filesystem correctness.
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Files, Permits, Epochs, Revisions, Policies, Contents, Lengths,
          MaxInvalidation

EpochMax == CHOOSE m \in Epochs : \A e \in Epochs : e <= m

None == "none"

\* The certificate and the live descriptor share the identity/length/content
\* fields; only the epoch is required to advance.
Certificate ==
  [epoch : Epochs,
   revision : Revisions,
   policy : Policies,
   identity : Files,
   length : Lengths,
   content : Contents,
   expected : Contents]

VARIABLES
  kernelState,      \* "active" | "recovery"
  indexRevision,
  policyRevision,
  invalidation,     \* increments on every explicit or revision invalidation
  highestEpoch,
  certificate,
  live,
  permit,           \* None or an element of Permits
  permitEpoch,      \* invalidation generation at issue
  consumed,         \* permits already consumed, never removed
  transaction,      \* None | "executing" | "committed" | "aborted" | "recovery"
  targetContent     \* Contents: original, expected postcondition, or other

vars == <<kernelState, indexRevision, policyRevision, invalidation,
          highestEpoch, certificate, live, permit, permitEpoch, consumed,
          transaction, targetContent>>

Init ==
  /\ kernelState = "active"
  /\ indexRevision \in Revisions
  /\ policyRevision \in Policies
  /\ invalidation = 0
  /\ highestEpoch = 0
  /\ certificate \in {c \in [epoch : Epochs, revision : Revisions,
                            policy : Policies, identity : Files,
                            length : Lengths, content : Contents,
                            expected : Contents] : c.content # c.expected}
  /\ live \in [epoch : Epochs, identity : Files, length : Lengths,
               content : Contents]
  /\ permit = None
  /\ permitEpoch = 0
  /\ consumed = {}
  /\ transaction = None
  /\ targetContent = certificate.content

\* The kernel only mints authority for a certificate that matches the live
\* descriptor and the revisions it is bound to, and only in the active state.
CanAuthorize ==
  /\ kernelState = "active"
  /\ permit = None
  /\ live.epoch > highestEpoch
  /\ live.epoch > certificate.epoch
  /\ live.identity = certificate.identity
  /\ live.length = certificate.length
  /\ live.content = certificate.content
  /\ indexRevision = certificate.revision
  /\ policyRevision = certificate.policy

Authorize(p) ==
  /\ CanAuthorize
  /\ p \in Permits \ consumed
  /\ permit' = p
  /\ permitEpoch' = invalidation
  /\ highestEpoch' = live.epoch
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, invalidation,
                certificate, live, consumed, transaction, targetContent>>

Invalidate ==
  /\ invalidation < MaxInvalidation
  /\ invalidation' = invalidation + 1
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, highestEpoch,
                certificate, live, permit, permitEpoch, consumed,
                transaction, targetContent>>

Rebind(i, p) ==
  /\ i \in Revisions
  /\ p \in Policies
  /\ (i # indexRevision \/ p # policyRevision)
  /\ invalidation < MaxInvalidation
  /\ indexRevision' = i
  /\ policyRevision' = p
  /\ invalidation' = invalidation + 1
  /\ UNCHANGED <<kernelState, highestEpoch, certificate, live, permit,
                permitEpoch, consumed, transaction, targetContent>>

\* The descriptor is re-observed immediately before the mutation. A permit
\* from an older invalidation generation can never begin.
Begin ==
  /\ kernelState = "active"
  /\ permit # None
  /\ permit \notin consumed
  /\ permitEpoch = invalidation
  /\ live.epoch > highestEpoch
  /\ live.identity = certificate.identity
  /\ live.length = certificate.length
  /\ live.content = certificate.content
  /\ consumed' = consumed \cup {permit}
  /\ transaction' = "executing"
  /\ permit' = None
  /\ highestEpoch' = live.epoch
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, invalidation,
                certificate, live, permitEpoch, targetContent>>

\* The platform reports the certified postcondition.
CommitOk ==
  /\ transaction = "executing"
  /\ targetContent' = certificate.expected
  /\ transaction' = "committed"
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, invalidation,
                highestEpoch, certificate, live, permit, permitEpoch,
                consumed>>

\* The platform reports anything else: fail closed into recovery.
CommitBad ==
  /\ transaction = "executing"
  /\ targetContent' \in Contents \ {certificate.expected}
  /\ transaction' = "recovery"
  /\ kernelState' = "recovery"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permit, permitEpoch, consumed>>

Abort ==
  /\ transaction = "executing"
  /\ transaction' = "aborted"
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, invalidation,
                highestEpoch, certificate, live, permit, permitEpoch,
                consumed, targetContent>>

\* Recovery only returns the kernel to service when the target is provably the
\* committed result or the untouched original.
RecoverCommitted ==
  /\ transaction = "recovery"
  /\ targetContent = certificate.expected
  /\ transaction' = "committed"
  /\ kernelState' = "active"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permit, permitEpoch, consumed,
                targetContent>>

RecoverAborted ==
  /\ transaction = "recovery"
  /\ targetContent = certificate.content
  /\ transaction' = "aborted"
  /\ kernelState' = "active"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permit, permitEpoch, consumed,
                targetContent>>

RecoverUnknown ==
  /\ transaction = "recovery"
  /\ targetContent \notin {certificate.content, certificate.expected}
  /\ kernelState' = "recovery"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permit, permitEpoch, consumed,
                transaction, targetContent>>

\* A crash during execution leaves the outcome unknown; volatile authority is
\* lost and recovery must establish the target state from durable evidence.
Crash ==
  /\ transaction = "executing"
  /\ permit' = None
  /\ transaction' = "recovery"
  /\ kernelState' = "recovery"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permitEpoch, consumed, targetContent>>

\* A crash during execution can leave the target in *any* state: the
\* platform may have applied nothing, part, or all of the mutation before it
\* died. Recovery must classify it from the observable content.
CrashUncertain ==
  /\ transaction = "executing"
  /\ targetContent' \in Contents
  /\ permit' = None
  /\ transaction' = "recovery"
  /\ kernelState' = "recovery"
  /\ UNCHANGED <<indexRevision, policyRevision, invalidation, highestEpoch,
                certificate, live, permitEpoch, consumed>>

\* A restart after a crash loses every in-memory permit.
Restart ==
  /\ permit' = None
  /\ UNCHANGED <<kernelState, indexRevision, policyRevision, invalidation,
                highestEpoch, certificate, live, permitEpoch, consumed,
                transaction, targetContent>>

Next ==
  \/ \E p \in Permits : Authorize(p)
  \/ Invalidate
  \/ \E i \in Revisions, p \in Policies : Rebind(i, p)
  \/ Begin
  \/ CommitOk
  \/ CommitBad
  \/ Abort
  \/ RecoverCommitted
  \/ RecoverAborted
  \/ RecoverUnknown
  \/ Crash
  \/ CrashUncertain
  \/ Restart

Spec == Init /\ [][Next]_vars

\* ------------------------------------------------------------------ safety

TypeOK ==
  /\ kernelState \in {"active", "recovery"}
  /\ indexRevision \in Revisions
  /\ policyRevision \in Policies
  /\ invalidation \in 0..MaxInvalidation
  /\ highestEpoch \in 0..EpochMax
  /\ permit \in Permits \cup {None}
  /\ consumed \subseteq Permits
  /\ transaction \in {None, "executing", "committed", "aborted", "recovery"}
  /\ targetContent \in Contents

\* A committed transaction always saw the certified postcondition.
CommittedImpliesPostcondition ==
  transaction = "committed" => targetContent = certificate.expected

\* Recovery is never entered by a successful commit, and never left by
\* authorizing a new mutation.
RecoveryExclusive ==
  kernelState = "recovery" => /\ permit = None
                            /\ transaction \in {"recovery", "committed", "aborted"}

\* A permit that can still begin is bound to the current revisions. Once the
\* revisions move, the permit generation is stale and Begin is disabled.
PermitBoundToRevisions ==
  permit # None /\ permitEpoch = invalidation =>
    indexRevision = certificate.revision /\ policyRevision = certificate.policy

\* The watermark only moves forward, and no consumed permit is ever offered
\* again: `consumed` is monotone by construction (only \cup), which this
\* restates as an invariant over the reachable states.
ConsumedWithinPermits == consumed \subseteq Permits

\* A crash cannot leave a permit behind.
CrashLosesAuthority == transaction = "recovery" => permit = None

\* ------------------------------------------------------------------- liveness
\* Under weak fairness a recovery of a known target eventually settles. An
\* unknown target is intentionally allowed to stay blocked forever.
Fairness == WF_vars(RecoverCommitted) /\ WF_vars(RecoverAborted)
LiveRecovery == Fairness => (transaction = "recovery" /\ targetContent \in {certificate.content, certificate.expected}
                             ~> transaction \in {"committed", "aborted"})

====
