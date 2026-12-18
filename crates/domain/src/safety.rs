//! The Safety Kernel: the single authority that turns optimization evidence
//! into a native filesystem mutation.
//!
//! Optimization intelligence (planning, scoring, caching) only ever produces
//! a [`Certificate`](crate::certificate::Certificate). It cannot name a file
//! descriptor, mint a permit or call a mutating syscall. The kernel owns the
//! authority: it re-observes the live descriptor, checks the certificate
//! against that observation and the current revisions, issues a single-use
//! permit bound to the observed identity, revalidates immediately before the
//! mutation, and verifies the postcondition afterwards.
//!
//! The authority types ([`ExecutionPermit`](crate::safety::ExecutionPermit), [`ExecutingTransaction`](crate::safety::ExecutingTransaction)) have
//! private fields and no public constructor. The only way to obtain one is the
//! kernel's own state machine, so safe code outside this module cannot forge
//! authority. That is the trust boundary: the kernel, the platform adapter
//! that produces [`DescriptorObservation`](crate::safety::DescriptorObservation) and [`Postcondition`](crate::safety::Postcondition) values from
//! real descriptors, and the operating system below it are trusted. The
//! certificate checker cannot authenticate evidence produced by a compromised
//! process, and no Rust type can.
//!
//! Failure is closed. A failed postcondition moves the kernel into
//! [`KernelState::RecoveryRequired`](crate::safety::KernelState::RecoveryRequired), where it refuses new mutations until a
//! recovery decision proves that the target is either the committed result or
//! the untouched original. An unknown target stays blocked.

use std::fmt;

use crate::certificate::{CertificateAction, SafetyBinding, VerifiedCertificate};
use crate::filesystem::FileId;

/// Monotonic identity of one kernel instance. Permits and transactions carry
/// it, so authority from an earlier process cannot be replayed into a new one.
pub type KernelId = u128;

/// Identifier of one issued permit within a kernel instance.
pub type PermitId = u64;

/// A live, descriptor-bound observation of the mutation target.
///
/// Produced by the platform adapter from `fstat`/`fcntl(F_GETPATH)`-style
/// checks on an open descriptor, never from a cached scan record. The kernel
/// treats it as evidence from the platform, not as a proof of liveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescriptorObservation {
    epoch: u64,
    identity: FileId,
    generation: u32,
    length: u64,
    modified: Option<(i64, i64)>,
    change: Option<(i64, i64)>,
    content_hash: [u8; 32],
    binding: SafetyBinding,
}

impl DescriptorObservation {
    /// Records what the platform established about an open descriptor.
    ///
    /// `content_hash` must be the digest of the complete logical content of
    /// the descriptor, not of a cached index entry. A zero digest means
    /// unknown content and never authorizes a mutation.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        epoch: u64,
        identity: FileId,
        generation: u32,
        length: u64,
        modified: Option<(i64, i64)>,
        change: Option<(i64, i64)>,
        content_hash: [u8; 32],
    ) -> Self {
        Self {
            epoch,
            identity,
            generation,
            length,
            modified,
            change,
            content_hash,
            binding: SafetyBinding {
                metadata_hash: [0; 32],
                filesystem_hash: [0; 32],
                durability: crate::certificate::Durability::Synchronized,
            },
        }
    }

    /// Attach evidence obtained from the same live descriptor.
    pub fn with_binding(mut self, binding: SafetyBinding) -> Self {
        self.binding = binding;
        self
    }

    /// The metadata and capability evidence.
    pub fn binding(&self) -> SafetyBinding {
        self.binding
    }

    /// Monotonic observation epoch from the platform.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Identity of the observed file.
    pub fn identity(&self) -> FileId {
        self.identity
    }

    /// APFS generation count; zero means the file is mapped for writing.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Length in bytes.
    pub fn length(&self) -> u64 {
        self.length
    }

    /// Modification time as Unix parts, when available.
    pub fn modified(&self) -> Option<(i64, i64)> {
        self.modified
    }

    /// Change time as Unix parts, when available.
    pub fn change(&self) -> Option<(i64, i64)> {
        self.change
    }

    /// Digest of the complete logical content.
    pub fn content_hash(&self) -> [u8; 32] {
        self.content_hash
    }
}

/// The state the platform reports after a mutation.
///
/// The identity may differ from the pre-mutation one: a safe replacement
/// swaps a new inode into the name. What must hold is that the logical content
/// is exactly the certified content and that the length did not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Postcondition {
    identity: FileId,
    length: u64,
    content_hash: [u8; 32],
    reclaimed_bytes: u64,
    binding: SafetyBinding,
}

impl Postcondition {
    /// Records the state the platform read back after the mutation.
    pub fn new(
        identity: FileId,
        length: u64,
        content_hash: [u8; 32],
        reclaimed_bytes: u64,
    ) -> Self {
        Self {
            identity,
            length,
            content_hash,
            reclaimed_bytes,
            binding: SafetyBinding {
                metadata_hash: [0; 32],
                filesystem_hash: [0; 32],
                durability: crate::certificate::Durability::Synchronized,
            },
        }
    }

    /// Attach metadata and capability evidence verified after the mutation.
    pub fn with_binding(mut self, binding: SafetyBinding) -> Self {
        self.binding = binding;
        self
    }

    /// Identity of the file now at the target.
    pub fn identity(&self) -> FileId {
        self.identity
    }

    /// Length in bytes after the mutation.
    pub fn length(&self) -> u64 {
        self.length
    }

    /// Digest of the complete logical content after the mutation.
    pub fn content_hash(&self) -> [u8; 32] {
        self.content_hash
    }

    /// Bytes the platform reports as reclaimed.
    pub fn reclaimed_bytes(&self) -> u64 {
        self.reclaimed_bytes
    }
}

/// The platform adapter the kernel drives.
///
/// Implementations own the native calls. `observe` must read the open
/// descriptor, not a cached record; `mutate` must perform exactly the action
/// authorized by the transaction and report the read-back state. A platform
/// that lies defeats the kernel, which is why it belongs to the trusted
/// computing base.
pub trait SafetyPlatform {
    /// Platform failure.
    type Error: fmt::Debug;

    /// Whether the filesystem supports the action, as established natively.
    fn filesystem_supports(&self, action: CertificateAction) -> bool;

    /// Reads the live, descriptor-bound state of `target`.
    fn observe(&mut self, target: FileId) -> Result<DescriptorObservation, Self::Error>;

    /// Performs the authorized mutation and reads the result back.
    ///
    /// Implementations must not mutate when the transaction's action is not
    /// the one they can perform, and must verify the descriptor identity
    /// immediately before the first mutating syscall. A failure must say
    /// whether the target is provably untouched or possibly changed.
    fn mutate(
        &mut self,
        target: FileId,
        transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<Self::Error>>;
}

/// A failed platform call, classified by what it established about the target.
///
/// Guessing "unchanged" after a partial replacement would let the kernel
/// return to service with a file whose state is unknown, so the adapter must
/// only report [`PlatformFailure::Unchanged`] when it verified that the
/// original file is intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformFailure<E> {
    /// The mutation provably did not change the target.
    Unchanged(E),
    /// The mutation may have changed the target; recovery must classify it.
    Uncertain(E),
}

/// Why the kernel refused or failed an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelError {
    /// The kernel is waiting for recovery and refuses new mutations.
    RecoveryRequired,
    /// An explicit invalidation retired every outstanding permit.
    Invalidated,
    /// The observation epoch did not advance; a replayed observation.
    StaleObservation,
    /// The live descriptor differs from the certified observation.
    ObservationMismatch,
    /// The file is mapped for writing, so its identity is not stable.
    MappedForWriting,
    /// The content index revision moved.
    RevisionChanged,
    /// The policy revision moved.
    PolicyChanged,
    /// The filesystem does not support the certified action.
    CapabilityUnavailable,
    /// The permit was already consumed.
    PermitConsumed,
    /// The permit is too far ahead of the replay watermark to record safely.
    ReplayWindowExhausted,
    /// The permit belongs to another kernel instance or was invalidated.
    PermitExpired,
    /// The transaction belongs to another kernel or was already settled.
    TransactionInvalid,
    /// The platform reported a postcondition the certificate does not allow.
    PostconditionFailed,
    /// The platform failed while observing or mutating.
    Platform,
}

impl fmt::Display for KernelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::RecoveryRequired => "the safety kernel requires recovery",
            Self::Invalidated => "the safety kernel was invalidated",
            Self::StaleObservation => "the observation was already seen",
            Self::ObservationMismatch => "the live file differs from the certificate",
            Self::MappedForWriting => "the file is mapped for writing",
            Self::RevisionChanged => "the content index revision moved",
            Self::PolicyChanged => "the policy revision moved",
            Self::CapabilityUnavailable => "the filesystem does not support the mutation",
            Self::PermitConsumed => "the execution permit was already consumed",
            Self::ReplayWindowExhausted => "the replay window is exhausted",
            Self::PermitExpired => "the execution permit expired",
            Self::TransactionInvalid => "the transaction is not valid for this kernel",
            Self::PostconditionFailed => "the mutation did not reach the certified state",
            Self::Platform => "the platform failed",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for KernelError {}

/// Kernel lifecycle. `RecoveryRequired` is entered after an unverified
/// mutation and left only by a recovery decision, never by a new authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelState {
    /// Normal operation.
    Active,
    /// A mutation's outcome is unknown; new mutations are refused.
    RecoveryRequired,
}

/// Single-use authority to execute one mutation. Not `Clone`, no public
/// constructor: only the kernel's authorization step produces it.
#[derive(Debug)]
pub struct ExecutionPermit {
    id: PermitId,
    kernel: KernelId,
    invalidation_epoch: u64,
    action: CertificateAction,
    plan_id: u128,
    identity: FileId,
    generation: u32,
    length: u64,
    modified: Option<(i64, i64)>,
    change: Option<(i64, i64)>,
    content_hash: [u8; 32],
    minimum_reclaim_bytes: u64,
    binding: SafetyBinding,
}

impl ExecutionPermit {
    /// The authorized action.
    pub fn action(&self) -> CertificateAction {
        self.action
    }

    /// The plan the certificate came from.
    pub fn plan_id(&self) -> u128 {
        self.plan_id
    }

    /// Identifier of this permit within its kernel instance.
    pub fn id(&self) -> PermitId {
        self.id
    }
}

/// A permit that was consumed and is now executing. Not `Clone`; carrying it
/// is the only way the platform is called.
#[derive(Debug)]
pub struct ExecutingTransaction {
    permit: PermitId,
    kernel: KernelId,
    action: CertificateAction,
    plan_id: u128,
    identity: FileId,
    length: u64,
    content_hash: [u8; 32],
    minimum_reclaim_bytes: u64,
    binding: SafetyBinding,
    generation: u32,
    modified: Option<(i64, i64)>,
    change: Option<(i64, i64)>,
}

impl ExecutingTransaction {
    /// The authorized action.
    pub fn action(&self) -> CertificateAction {
        self.action
    }

    /// The plan the certificate came from.
    pub fn plan_id(&self) -> u128 {
        self.plan_id
    }

    /// The permit this transaction consumed.
    pub fn permit(&self) -> PermitId {
        self.permit
    }

    /// The descriptor identity the permit was bound to. A platform must
    /// revalidate it immediately before its first mutating syscall.
    pub fn identity(&self) -> FileId {
        self.identity
    }

    /// Revalidate the exact descriptor evidence immediately before the native mutation.
    pub fn matches(&self, live: &DescriptorObservation) -> bool {
        transaction_matches(
            live.identity == self.identity,
            live.generation == self.generation,
            live.generation,
            live.length == self.length,
            live.modified == self.modified,
            live.change == self.change,
            live.content_hash == self.content_hash,
            live.binding == self.binding,
        )
    }

    /// Required native synchronization.
    pub fn binding(&self) -> SafetyBinding {
        self.binding
    }

    /// The reclaim the certificate promised. It is evidence for reporting,
    /// not a reason to reject an otherwise safe mutation.
    pub fn minimum_reclaim_bytes(&self) -> u64 {
        self.minimum_reclaim_bytes
    }
}

// BEGIN VERUS TRANSACTION PREDICATE
#[allow(clippy::too_many_arguments)]
const fn transaction_matches(
    identity: bool,
    generation_matches: bool,
    generation: u32,
    length: bool,
    modified: bool,
    change: bool,
    content: bool,
    binding: bool,
) -> bool {
    identity
        && generation_matches
        && generation != 0
        && length
        && modified
        && change
        && content
        && binding
}
// END VERUS TRANSACTION PREDICATE

/// Terminal state of one mutation attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationOutcome {
    /// The postcondition was verified and the mutation committed.
    Committed {
        /// Bytes the platform reported as reclaimed.
        reclaimed_bytes: u64,
    },
    /// The platform failed before changing the target; the permit is spent.
    Aborted,
}

/// What recovery established about an interrupted mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// The target has the certified post-mutation content: the mutation took
    /// effect and can be treated as committed.
    Committed,
    /// The target is still the original, unchanged file: the mutation did not
    /// take effect.
    Aborted,
    /// The target is neither the certified result nor the original. The
    /// kernel stays blocked; a human must inspect the file.
    Manual,
}

// BEGIN VERUS RECOVERY PREDICATE
const fn decide_recovery(
    original: bool,
    bound: bool,
    content_matches: bool,
    content_known: bool,
    length_matches: bool,
) -> RecoveryDecision {
    if original {
        RecoveryDecision::Aborted
    } else if bound && content_matches && content_known && length_matches {
        RecoveryDecision::Committed
    } else {
        RecoveryDecision::Manual
    }
}
// END VERUS RECOVERY PREDICATE

impl RecoveryDecision {
    /// The journal state this decision justifies.
    ///
    /// Only a decision backed by evidence settles an operation. `Manual`
    /// stays `Running`, so a later recovery pass must re-examine it.
    pub fn op_state(self) -> crate::OpState {
        match self {
            Self::Committed => crate::OpState::Completed,
            Self::Aborted => crate::OpState::Failed,
            Self::Manual => crate::OpState::Running,
        }
    }

    /// The journal settlement this decision may record, if any.
    pub fn journal_outcome(self) -> Option<crate::JournalOutcome> {
        match self {
            Self::Committed => Some(crate::JournalOutcome::Completed),
            Self::Aborted => Some(crate::JournalOutcome::Failed),
            Self::Manual => None,
        }
    }
}

/// Durable evidence about an interrupted operation, as read from the journal.
///
/// The identity is complete on purpose: the original file is recognized by
/// identity, generation, length, timestamps and content together. Any single
/// field alone would misclassify a content-preserving mutation, whose content
/// and length are the same before and after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRecord {
    identity: FileId,
    generation: u32,
    length: u64,
    modified: Option<(i64, i64)>,
    change: Option<(i64, i64)>,
    content_hash: [u8; 32],
    expected_content_hash: [u8; 32],
    committed_evidence: Option<(FileId, u32, SafetyBinding)>,
}

impl RecoveryRecord {
    /// Builds a recovery record from durable evidence.
    ///
    /// `content_hash` is the pre-mutation digest the journal recorded;
    /// `expected_content_hash` is the certified post-mutation digest.
    /// For content-preserving mutations both are equal, which is why the
    /// original is recognized by its whole identity rather than by content.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        identity: FileId,
        generation: u32,
        length: u64,
        modified: Option<(i64, i64)>,
        change: Option<(i64, i64)>,
        content_hash: [u8; 32],
        expected_content_hash: [u8; 32],
    ) -> Self {
        Self {
            identity,
            generation,
            length,
            modified,
            change,
            content_hash,
            expected_content_hash,
            committed_evidence: None,
        }
    }

    /// Attach the destination identity, generation and binding recorded durably
    /// by the mutation protocol. Never derive these values from recovery's live
    /// observation: a matching digest alone cannot identify the destination.
    pub fn with_committed_evidence(
        mut self,
        identity: FileId,
        generation: u32,
        binding: SafetyBinding,
    ) -> Self {
        self.committed_evidence = Some((identity, generation, binding));
        self
    }

    /// Builds a record from a journal operation and the certified
    /// post-mutation digest.
    ///
    /// Returns `None` when the journal record lacks the identity or content
    /// digest written by older or failed executions: such a record can never
    /// prove completion, so recovery stays manual.
    pub fn from_journal(
        operation: &crate::JournalOperation,
        expected_content_hash: [u8; 32],
    ) -> Option<Self> {
        let identity = operation.identity?;
        let content_hash = decode_digest(operation.content_hash.as_deref()?)?;
        Some(Self {
            identity: FileId {
                volume: u64::from(identity.dev),
                file: u128::from(identity.ino),
            },
            generation: identity.generation,
            length: identity.size,
            modified: Some((identity.mtime_sec, identity.mtime_nsec)),
            change: Some((identity.ctime_sec, identity.ctime_nsec)),
            content_hash,
            expected_content_hash,
            committed_evidence: None,
        })
    }

    /// Whether `live` is exactly the original file this record observed.
    pub fn is_original(&self, live: &DescriptorObservation) -> bool {
        self.generation != 0
            && self.content_hash != [0; 32]
            && live.identity == self.identity
            && live.generation == self.generation
            && live.length == self.length
            && live.modified == self.modified
            && live.change == self.change
            && live.content_hash == self.content_hash
    }
}

/// Decodes a 64-character lowercase or uppercase hex digest.
fn decode_digest(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut digest = [0u8; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        let high = (bytes[index * 2] as char).to_digit(16)?;
        let low = (bytes[index * 2 + 1] as char).to_digit(16)?;
        *byte = (high * 16 + low) as u8;
    }
    Some(digest)
}

/// The Safety Kernel.
///
/// One instance serializes every mutation of a run: its methods take
/// `&mut self`, so two permits can never be executing at once.
#[derive(Debug)]
pub struct SafetyKernel {
    id: KernelId,
    state: KernelState,
    index_revision: u64,
    policy_revision: u64,
    invalidation_epoch: u64,
    highest_epoch: u64,
    next_permit: PermitId,
    /// Bit `i` records that permit `watermark + i` was consumed out of order.
    replay_window: u128,
    watermark: PermitId,
}

/// How far out of order a permit may be consumed. Permits are consumed one at
/// a time and at most a handful are ever held, so exceeding the window is a
/// sign of misuse and fails closed.
const REPLAY_WINDOW: u64 = 128;

impl SafetyKernel {
    /// Creates a kernel bound to the current index and policy revisions.
    pub fn new(index_revision: u64, policy_revision: u64) -> Self {
        Self::with_id(kernel_nonce(), index_revision, policy_revision)
    }

    /// Resumes a kernel after a restart.
    ///
    /// The new instance gets a fresh identity, so no permit from the previous
    /// process can be presented to it. Revisions and the observation watermark
    /// are restored; the permit counter continues above `next_permit`.
    pub fn resume(
        index_revision: u64,
        policy_revision: u64,
        highest_epoch: u64,
        next_permit: PermitId,
    ) -> Self {
        let mut kernel = Self::with_id(kernel_nonce(), index_revision, policy_revision);
        kernel.highest_epoch = highest_epoch;
        kernel.next_permit = next_permit;
        kernel.watermark = next_permit;
        kernel
    }

    fn with_id(id: KernelId, index_revision: u64, policy_revision: u64) -> Self {
        Self {
            id,
            state: KernelState::Active,
            index_revision,
            policy_revision,
            invalidation_epoch: 0,
            highest_epoch: 0,
            next_permit: 0,
            replay_window: 0,
            watermark: 0,
        }
    }

    /// The identity of this kernel instance.
    pub fn id(&self) -> KernelId {
        self.id
    }

    /// The current kernel state.
    pub fn state(&self) -> KernelState {
        self.state
    }

    /// The current index revision.
    pub fn index_revision(&self) -> u64 {
        self.index_revision
    }

    /// The current policy revision.
    pub fn policy_revision(&self) -> u64 {
        self.policy_revision
    }

    /// Retires every outstanding permit.
    ///
    /// Explicit invalidation is used when the index, the policy or the
    /// platform changed underneath a plan. The kernel stays usable for new
    /// certificates; only authority issued before the call is retired.
    pub fn invalidate(&mut self) {
        self.invalidation_epoch = self.invalidation_epoch.saturating_add(1);
    }

    /// Rebinds the kernel to new revisions, invalidating old permits if
    /// either revision actually moved.
    pub fn rebind(&mut self, index_revision: u64, policy_revision: u64) {
        if index_revision != self.index_revision || policy_revision != self.policy_revision {
            self.index_revision = index_revision;
            self.policy_revision = policy_revision;
            self.invalidate();
        }
    }

    /// Enters recovery because a mutation's effect is unknown.
    fn require_recovery(&mut self) {
        self.state = KernelState::RecoveryRequired;
    }

    /// Whether `id` was already consumed.
    ///
    /// Ids below the watermark are covered by it. The rest are kept sorted;
    /// a permit that is still executable is never in this list, so the list
    /// holds only out-of-order consumptions and stays tiny.
    fn is_consumed(&self, id: PermitId) -> bool {
        if id < self.watermark {
            return true;
        }
        let offset = id - self.watermark;
        offset < REPLAY_WINDOW && (self.replay_window >> offset) & 1 == 1
    }

    /// Records `id` as consumed and advances the contiguous watermark.
    ///
    /// The replay state is one machine word, so memory is constant and no
    /// allocation happens on the hot path. A permit too far ahead of the
    /// watermark is refused rather than silently forgotten.
    fn consume(&mut self, id: PermitId) -> Result<(), KernelError> {
        if self.is_consumed(id) {
            return Ok(());
        }
        let offset = id - self.watermark;
        if offset >= REPLAY_WINDOW {
            return Err(KernelError::ReplayWindowExhausted);
        }
        self.replay_window |= 1u128 << offset;
        // Statically bounded: the window has 128 bits, so at most 128
        // watermark steps are possible. A `while` here is unbounded for the
        // verifier even though the value is finite.
        for _ in 0..REPLAY_WINDOW {
            if self.replay_window & 1 != 1 {
                break;
            }
            self.replay_window >>= 1;
            self.watermark = self.watermark.saturating_add(1);
        }
        Ok(())
    }

    /// Checks a certificate against a fresh observation and mints a permit.
    fn authorize(
        &mut self,
        certificate: &VerifiedCertificate<'_>,
        live: DescriptorObservation,
        filesystem_supports: bool,
    ) -> Result<ExecutionPermit, KernelError> {
        if self.state == KernelState::RecoveryRequired {
            return Err(KernelError::RecoveryRequired);
        }
        if !filesystem_supports {
            return Err(KernelError::CapabilityUnavailable);
        }
        if live.generation == 0 {
            return Err(KernelError::MappedForWriting);
        }
        if live.content_hash == [0u8; 32] {
            return Err(KernelError::ObservationMismatch);
        }
        if live.epoch <= self.highest_epoch || live.epoch <= certificate.observation().epoch {
            return Err(KernelError::StaleObservation);
        }
        let certified = certificate.observation();
        if !transaction_matches(
            live.identity == certified.identity,
            live.generation == certified.generation,
            live.generation,
            live.length == certified.length,
            live.modified == certified.modified,
            live.change == certified.change,
            live.content_hash == certified.content_hash,
            live.binding == certified.binding,
        ) || !live.binding.is_known()
        {
            return Err(KernelError::ObservationMismatch);
        }
        if self.index_revision != certified.revision {
            return Err(KernelError::RevisionChanged);
        }
        if self.policy_revision != certified.policy_revision {
            return Err(KernelError::PolicyChanged);
        }
        self.highest_epoch = live.epoch;
        let id = self.next_permit;
        self.next_permit = self
            .next_permit
            .checked_add(1)
            .ok_or(KernelError::Invalidated)?;
        Ok(ExecutionPermit {
            id,
            kernel: self.id,
            invalidation_epoch: self.invalidation_epoch,
            action: certificate.action(),
            plan_id: certified.plan_id,
            identity: live.identity,
            generation: live.generation,
            length: live.length,
            modified: live.modified,
            change: live.change,
            content_hash: live.content_hash,
            minimum_reclaim_bytes: certificate.preconditions().minimum_reclaim_bytes,
            binding: live.binding,
        })
    }

    /// Revalidates the descriptor and consumes the permit.
    fn begin(
        &mut self,
        permit: ExecutionPermit,
        live: DescriptorObservation,
    ) -> Result<ExecutingTransaction, KernelError> {
        if self.state == KernelState::RecoveryRequired {
            return Err(KernelError::RecoveryRequired);
        }
        if permit.kernel != self.id || permit.invalidation_epoch != self.invalidation_epoch {
            return Err(KernelError::PermitExpired);
        }
        if self.is_consumed(permit.id) {
            return Err(KernelError::PermitConsumed);
        }
        if live.epoch <= self.highest_epoch {
            return Err(KernelError::StaleObservation);
        }
        if live.generation == 0 {
            return Err(KernelError::MappedForWriting);
        }
        if !transaction_matches(
            live.identity == permit.identity,
            live.generation == permit.generation,
            live.generation,
            live.length == permit.length,
            live.modified == permit.modified,
            live.change == permit.change,
            live.content_hash == permit.content_hash,
            live.binding == permit.binding,
        ) {
            return Err(KernelError::ObservationMismatch);
        }
        self.highest_epoch = live.epoch;
        self.consume(permit.id)?;
        Ok(ExecutingTransaction {
            permit: permit.id,
            kernel: self.id,
            action: permit.action,
            plan_id: permit.plan_id,
            identity: permit.identity,
            length: permit.length,
            content_hash: permit.content_hash,
            minimum_reclaim_bytes: permit.minimum_reclaim_bytes,
            binding: permit.binding,
            generation: permit.generation,
            modified: permit.modified,
            change: permit.change,
        })
    }

    /// Verifies the postcondition and settles the transaction.
    fn commit(
        &mut self,
        transaction: ExecutingTransaction,
        post: Postcondition,
    ) -> Result<MutationOutcome, KernelError> {
        if transaction.kernel != self.id {
            return Err(KernelError::TransactionInvalid);
        }
        let content_preserved = post.content_hash == transaction.content_hash
            && post.content_hash != [0u8; 32]
            && post.length == transaction.length
            && post.binding == transaction.binding;
        if !content_preserved {
            self.require_recovery();
            return Err(KernelError::PostconditionFailed);
        }
        Ok(MutationOutcome::Committed {
            reclaimed_bytes: post.reclaimed_bytes,
        })
    }

    /// Settles a transaction whose platform call failed.
    ///
    /// The permit stays consumed, so a failure can never be retried with the
    /// same authority. The caller must have established that the original is
    /// intact; otherwise the kernel belongs in recovery.
    fn abort(&mut self, transaction: ExecutingTransaction) -> MutationOutcome {
        debug_assert_eq!(transaction.kernel, self.id);
        MutationOutcome::Aborted
    }

    /// The single mutation entry point.
    ///
    /// Observes, authorizes, re-observes immediately before mutating,
    /// executes, and verifies. A platform failure aborts; a postcondition
    /// failure leaves the kernel in recovery.
    pub fn execute<P: SafetyPlatform>(
        &mut self,
        certificate: &VerifiedCertificate<'_>,
        target: FileId,
        platform: &mut P,
    ) -> Result<MutationOutcome, KernelError> {
        // Refuse before touching the platform: a kernel in recovery must not
        // even observe, let alone mutate.
        if self.state == KernelState::RecoveryRequired {
            return Err(KernelError::RecoveryRequired);
        }
        let first = platform
            .observe(target)
            .map_err(|_| KernelError::Platform)?;
        let permit = self.authorize(
            certificate,
            first,
            platform.filesystem_supports(certificate.action()),
        )?;
        let second = platform
            .observe(target)
            .map_err(|_| KernelError::Platform)?;
        let transaction = self.begin(permit, second)?;
        match platform.mutate(target, &transaction) {
            Ok(post) => self.commit(transaction, post),
            Err(PlatformFailure::Unchanged(_)) => Ok(self.abort(transaction)),
            Err(PlatformFailure::Uncertain(_)) => {
                // The target may be half-changed. Refuse all further work
                // until recovery proves which state it is in.
                self.require_recovery();
                Err(KernelError::Platform)
            }
        }
    }

    /// Resolves an interrupted mutation from durable evidence.
    ///
    /// Idempotent: repeating the call with the same evidence yields the same
    /// decision. `Committed` and `Aborted` return the kernel to service;
    /// `Manual` leaves it blocked.
    pub fn recover(
        &mut self,
        record: RecoveryRecord,
        live: DescriptorObservation,
    ) -> RecoveryDecision {
        // Order matters: a content-preserving mutation leaves the content
        // and length unchanged, so the original must be recognized before the
        // expected postcondition is accepted.
        let bound = record
            .committed_evidence
            .is_some_and(|(identity, generation, binding)| {
                generation != 0
                    && binding.is_known()
                    && live.identity == identity
                    && live.generation == generation
                    && live.binding == binding
            });
        let decision = decide_recovery(
            record.is_original(&live),
            bound,
            live.content_hash == record.expected_content_hash,
            live.content_hash != [0u8; 32],
            live.length == record.length,
        );
        match decision {
            RecoveryDecision::Committed | RecoveryDecision::Aborted => {
                self.state = KernelState::Active;
            }
            RecoveryDecision::Manual => self.require_recovery(),
        }
        decision
    }
}

/// A fresh kernel identity. Uniqueness, not secrecy, is what binding needs.
fn kernel_nonce() -> KernelId {
    #[cfg(kani)]
    {
        return kani::any();
    }
    #[cfg(not(kani))]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        kernel_id(nanos, counter, std::process::id())
    }
}

#[cfg(not(kani))]
const fn kernel_id(nanos: u128, counter: u64, pid: u32) -> KernelId {
    // The shifted time and the 64-bit counter occupy disjoint halves.
    ((nanos << 64) + counter as u128) ^ pid as u128
}

#[cfg(kani)]
#[path = "safety_proofs.rs"]
mod proofs;

#[cfg(test)]
#[path = "safety_tests.rs"]
mod tests;
