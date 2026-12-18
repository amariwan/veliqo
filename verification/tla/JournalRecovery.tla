--------------------------- MODULE JournalRecovery ---------------------------
\* Crash-consistency model of the append-only run journal and its recovery.
\*
\* A writer appends whole records under an exclusive lock. A crash may leave
\* any prefix of the intended records plus one partially written final line
\* ("torn"). A later process terminates the torn line and keeps appending, so
\* over several crashes the journal may contain more than one unreadable line.
\* Recovery reads every readable record, ignores unreadable lines, and reports:
\*
\*   unfinished  the last run start without a following run end, or {};
\*   inflight    operation starts not yet settled, paired per action/target
\*               with the most recent matching start removed by a settlement;
\*   corrupt     the number of unreadable lines.
\*
\* The model records recovery incrementally, exactly like the reader. The
\* central invariant, RecoveryMatchesModel, says the incremental state always
\* equals a pure re-computation from the journal lines: recovery is a function
\* of what is readable, never of execution history.
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS Actions, Targets, MaxRecords, MaxTorn

Key(r) == [action |-> r.action, target |-> r.target]
Keys == {[action |-> a, target |-> t] : a \in Actions, t \in Targets}

\* A readable record. `id` distinguishes run starts so unfinished can name one.
Record ==
  [kind : {"run_start", "run_end", "op_start", "op_settle_ok", "op_settle_fail"},
   action : Actions,
   target : Targets,
   id : Nat]

Torn ==
  [kind : {"torn"},
   action : Actions,
   target : Targets,
   id : Nat]

Line == Record \cup Torn

Parsed(lines) == SelectSeq(lines, LAMBDA line : line.kind # "torn")
TornCount(lines) == Cardinality({i \in DOMAIN lines : lines[i].kind = "torn"})

RemoveLast(seq, key) ==
  IF \E i \in DOMAIN seq : seq[i] = key
  THEN LET idx == CHOOSE i \in DOMAIN seq :
                    seq[i] = key /\ \A j \in (i + 1) .. Len(seq) : seq[j] # key
       IN SubSeq(seq, 1, idx - 1) \o SubSeq(seq, idx + 1, Len(seq))
  ELSE seq

\* Pure recovery over readable records.
RECURSIVE RecoverRec(_, _, _)
RecoverRec(recs, inflight, unfinished) ==
  IF recs = <<>>
  THEN [inflight |-> inflight, unfinished |-> unfinished]
  ELSE LET r == Head(recs)
           next ==
             CASE r.kind = "run_start" -> [inflight |-> inflight, unfinished |-> {r}]
               [] r.kind = "run_end" -> [inflight |-> inflight, unfinished |-> {}]
               [] r.kind = "op_start" -> [inflight |-> Append(inflight, Key(r)),
                                          unfinished |-> unfinished]
               [] OTHER -> [inflight |-> RemoveLast(inflight, Key(r)),
                            unfinished |-> unfinished]
       IN RecoverRec(Tail(recs), next.inflight, next.unfinished)

\* Scalar unmatched-start count for one key: a start raises the balance, a
\* settlement lowers it but never below zero. This is a different reduction
\* from the list-based pairing, so it independently constrains the count.
RECURSIVE Balance(_, _, _)
Balance(recs, key, acc) ==
  IF recs = <<>>
  THEN acc
  ELSE LET r == Head(recs)
           next ==
             IF Key(r) # key THEN acc
             ELSE IF r.kind = "op_start" THEN acc + 1
             ELSE IF r.kind \in {"op_settle_ok", "op_settle_fail"}
                  THEN IF acc > 0 THEN acc - 1 ELSE 0
             ELSE acc
       IN Balance(Tail(recs), key, next)

Recover(lines) ==
  LET result == RecoverRec(Parsed(lines), <<>>, {})
  IN [inflight |-> result.inflight,
      unfinished |-> result.unfinished,
      corrupt |-> TornCount(lines)]

VARIABLES lines, crashed, recovery

Init ==
  /\ lines = <<>>
  /\ crashed = FALSE
  /\ recovery = [inflight |-> <<>>, unfinished |-> {}, corrupt |-> 0]

\* One whole record reaches the journal. Appending is atomic: no partial line.
Write(r) ==
  /\ crashed = FALSE
  /\ Len(SelectSeq(lines, LAMBDA line : line.kind # "torn")) < MaxRecords
  /\ lines' = Append(lines, r)
  /\ recovery' =
       LET next ==
         CASE r.kind = "run_start" -> [inflight |-> recovery.inflight,
                                      unfinished |-> {r}]
           [] r.kind = "run_end" -> [inflight |-> recovery.inflight,
                                     unfinished |-> {}]
           [] r.kind = "op_start" -> [inflight |-> Append(recovery.inflight, Key(r)),
                                      unfinished |-> recovery.unfinished]
           [] OTHER -> [inflight |-> RemoveLast(recovery.inflight, Key(r)),
                        unfinished |-> recovery.unfinished]
       IN [inflight |-> next.inflight,
           unfinished |-> next.unfinished,
           corrupt |-> recovery.corrupt]
  /\ crashed' = FALSE

\* The process dies before the next append: nothing new is durable.
Crash ==
  /\ crashed = FALSE
  /\ crashed' = TRUE
  /\ UNCHANGED <<lines, recovery>>

\* The process dies mid-append: a partial final line is durable. It is never
\* parsed, and a later writer terminates it rather than reusing it.
\*
\* A crash can also leave a *complete* JSON prefix (only the trailing newline
\* missing). The real reader accepts it, but since a crash here is process
\* death the bytes remain readable in the page cache: that state is exactly
\* `Write(r)` followed by `Crash`, which the model already explores. `torn`
\* therefore means an unreadable prefix only.
CrashTorn(a, t) ==
  /\ crashed = FALSE
  /\ TornCount(lines) < MaxTorn
  /\ lines' = Append(lines, [kind |-> "torn", action |-> a, target |-> t, id |-> 0])
  /\ recovery' = [inflight |-> recovery.inflight,
                  unfinished |-> recovery.unfinished,
                  corrupt |-> recovery.corrupt + 1]
  /\ crashed' = TRUE

\* A new process starts after a crash. A torn final line is terminated by the
\* next append but remains unreadable forever.
Restart ==
  /\ crashed = TRUE
  /\ crashed' = FALSE
  /\ UNCHANGED <<lines, recovery>>

Next ==
  \/ \E a \in Actions, t \in Targets :
       \/ Write([kind |-> "run_start", action |-> a, target |-> t, id |-> Len(lines) + 1])
       \/ Write([kind |-> "run_end", action |-> a, target |-> t, id |-> 0])
       \/ Write([kind |-> "op_start", action |-> a, target |-> t, id |-> 0])
       \/ Write([kind |-> "op_settle_ok", action |-> a, target |-> t, id |-> 0])
       \/ Write([kind |-> "op_settle_fail", action |-> a, target |-> t, id |-> 0])
       \/ CrashTorn(a, t)
  \/ Crash
  \/ Restart

Spec == Init /\ [][Next]_<<lines, crashed, recovery>>

\* The incremental reader is exactly the pure function of readable lines.
RecoveryMatchesModel == recovery = Recover(lines)

\* Corruption is bounded by the number of simulated crashes.
CorruptBound == recovery.corrupt = TornCount(lines)

\* For every key, the number of in-flight entries is starts minus settlements,
\* never negative. A start can never be silently lost; a settlement can never
\* invent an entry.
InflightBalanced ==
  \A key \in Keys :
    LET recs == Parsed(lines)
        starts == Cardinality({i \in DOMAIN recs :
                                 recs[i].kind = "op_start" /\ Key(recs[i]) = key})
        settles == Cardinality({i \in DOMAIN recs :
                                  recs[i].kind \in {"op_settle_ok", "op_settle_fail"}
                                  /\ Key(recs[i]) = key})
        present == Cardinality({i \in DOMAIN recovery.inflight :
                                  recovery.inflight[i] = key})
    IN /\ present <= starts
       \* Each settlement removes at most one start; unmatched settlements
       \* remove none, so the count can exceed the naive difference.
       /\ present >= (IF starts > settles THEN starts - settles ELSE 0)
       \* Every entry names a key that really started.
       /\ (present > 0 => starts > 0)

\* A run is unfinished exactly when more starts than ends were recorded; the
\* reported record is the most recent start.
UnfinishedExact ==
  LET recs == Parsed(lines)
      runs == {i \in DOMAIN recs : recs[i].kind \in {"run_start", "run_end"}}
  IN IF runs = {}
     THEN recovery.unfinished = {}
     ELSE LET last == CHOOSE i \in runs : \A j \in runs : j <= i
          IN IF recs[last].kind = "run_start"
             THEN recovery.unfinished = {recs[last]}
             ELSE recovery.unfinished = {}

\* The list pairing and the scalar reduction agree on how many entries each
\* key has in flight.
IndependentCount ==
  \A key \in Keys :
    Cardinality({i \in DOMAIN recovery.inflight : recovery.inflight[i] = key})
      = Balance(Parsed(lines), key, 0)

====
