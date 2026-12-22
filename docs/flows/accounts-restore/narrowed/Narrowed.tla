\* TLA+ model of rights taken away stay away after a restore.
---- MODULE Narrowed ----
\* What one person may do, before and after a restore. "Runs the server" is the admin role.
CONSTANTS
  Latest,     \* FALSE: the record is a list of everything ever taken away. TRUE: it holds what the person may do now.
  RoleToo     \* FALSE: only what the plan names (library access). TRUE: also the admin role, rating cap, kids' lock and household link.
VARIABLES
  now,        \* what the person may do
  backup,     \* what the backup holds
  taken,      \* everything ever taken away
  after       \* what they may do once the backup is restored
vars == <<now, backup, taken, after>>
Rights == {"movies", "runs the server"}
NotYet == {"not restored"}
NoBackup == {"no backup"}
TypeOK == now \subseteq Rights /\ backup \in SUBSET Rights \cup {NoBackup} /\ taken \subseteq Rights /\ after \in SUBSET Rights \cup {NotYet}
Init == now = Rights /\ backup = NoBackup /\ taken = {} /\ after = NotYet
Before == after = NotYet

TheAdminTakesARightAway == \E r \in now : Before /\ now' = now \ {r} /\ taken' = taken \cup {r} /\ UNCHANGED <<backup, after>>
TheAdminGivesARightBack == \E r \in Rights \ now : Before /\ now' = now \cup {r} /\ UNCHANGED <<backup, taken, after>>
ABackupIsTaken == Before /\ backup = NoBackup /\ backup' = now /\ UNCHANGED <<now, taken, after>>
TheBackupIsRestored ==
  /\ Before /\ backup # NoBackup /\ UNCHANGED <<now, backup, taken>>
  /\ after' = {r \in backup : \/ ~RoleToo /\ r = "runs the server"
                              \/ IF Latest THEN r \in now ELSE r \notin taken}
Done == ~Before /\ UNCHANGED vars
Next == TheAdminTakesARightAway \/ TheAdminGivesARightBack \/ ABackupIsTaken \/ TheBackupIsRestored \/ Done
Spec == Init /\ [][Next]_vars

\* After a restore nobody may do more than they could just before it.
NarrowedStaysNarrow == ~Before => after \subseteq now
\* Something taken away and given back before the restore is not lost again.
GivenBackStaysGiven == ~Before => (backup \cap now) \subseteq after
====
