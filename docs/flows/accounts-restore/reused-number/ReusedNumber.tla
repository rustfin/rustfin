\* TLA+ model of a removed person's number given to the next person.
---- MODULE ReusedNumber ----
\* The record knows people by a number. SQLite's plain row numbers hand a removed person's number to the next new one,
\* and a restore winds the counter back. One backup is taken while Ana is on.
CONSTANT Unique  \* TRUE: every person (and key) gets a random ID that is never used again.
VARIABLES
  ana, ben,  \* in the running server: "absent", "on", "off"
  rec,       \* the record, by number: "unknown", "on", "off"
  removed    \* who the admin has removed and not let back in
vars == <<ana, ben, rec, removed>>
Num(p) == IF Unique /\ p = "Ben" THEN 2 ELSE 1
S == {"absent", "on", "off"}
TypeOK == ana \in S /\ ben \in S /\ rec \in [{1, 2} -> {"unknown", "on", "off"}] /\ removed \in SUBSET {"Ana", "Ben"}
Init == ana = "on" /\ ben = "absent" /\ rec = [n \in {1, 2} |-> IF n = 1 THEN "on" ELSE "unknown"] /\ removed = {}

TheAdminRemovesAna == ana = "on" /\ ana' = "absent" /\ rec' = [rec EXCEPT ![1] = "off"] /\ removed' = removed \cup {"Ana"} /\ UNCHANGED ben
TheAdminAddsBen ==
  /\ ben = "absent" /\ "Ben" \notin removed /\ (Unique \/ ana = "absent") /\ ben' = "on"
  /\ rec' = [rec EXCEPT ![Num("Ben")] = "on"] /\ UNCHANGED <<ana, removed>>
TheAdminRemovesBen == ben = "on" /\ ben' = "absent" /\ rec' = [rec EXCEPT ![Num("Ben")] = "off"] /\ removed' = removed \cup {"Ben"} /\ UNCHANGED ana
TheAdminLetsAnaBackIn == ana = "off" /\ ana' = "on" /\ rec' = [rec EXCEPT ![1] = "on"] /\ removed' = removed \ {"Ana"} /\ UNCHANGED ben
TheOldBackupIsRestored == ana' = (IF rec[1] = "off" THEN "off" ELSE "on") /\ ben' = "absent" /\ UNCHANGED <<rec, removed>>

Next == TheAdminRemovesAna \/ TheAdminAddsBen \/ TheAdminRemovesBen \/ TheAdminLetsAnaBackIn \/ TheOldBackupIsRestored
Spec == Init /\ [][Next]_vars

\* What the admin did to Ben never decides what happens to Ana: removed stays off.
RemovedStaysOff == "Ana" \in removed => ana # "on"
\* ... and someone never removed stays on.
KeptPeopleStayOn == "Ana" \notin removed => ana # "off"
====
