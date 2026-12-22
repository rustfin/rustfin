\* TLA+ model of restoring one backup and then another.
---- MODULE RestoreTwice ----
\* One person (or one API key), two backups, restores in any order: "I restored the wrong backup, then the right one."
CONSTANTS
  Keeps,    \* FALSE: after a restore the record is rewritten from the restored data. TRUE: a restore never changes what the record already knows; only an admin's (or the person's own) change does.
  Missing   \* how a restore treats someone who is in the backup but not in the record: "off" or "on". The plan does not say.
VARIABLES
  live,     \* in the running server: "absent", "on", "off"
  rec,      \* in the access record: "unknown", "on", "off"
  one, two, \* what each backup holds: "none" (not taken), "absent", "on", "off"
  wasOn,    \* the last restore used a backup in which this person was on
  truth     \* the last thing the admin decided: "never made", "on", "removed"
vars == <<live, rec, one, two, wasOn, truth>>
TypeOK == /\ wasOn \in BOOLEAN /\ live \in {"absent", "on", "off"} /\ rec \in {"unknown", "on", "off"} /\ truth \in {"never made", "on", "removed"}
          /\ one \in {"none", "absent", "on", "off"} /\ two \in {"none", "absent", "on", "off"}
Init == live = "absent" /\ rec = "unknown" /\ one = "none" /\ two = "none" /\ wasOn = FALSE /\ truth = "never made"

TheAdminAddsThePerson == truth = "never made" /\ live = "absent" /\ live' = "on" /\ rec' = "on" /\ truth' = "on" /\ wasOn' = FALSE /\ UNCHANGED <<one, two>>
TheAdminRemovesThePerson == live = "on" /\ live' = "absent" /\ rec' = "off" /\ truth' = "removed" /\ wasOn' = FALSE /\ UNCHANGED <<one, two>>
TheAdminLetsThePersonBackIn == live = "off" /\ live' = "on" /\ rec' = "on" /\ truth' = "on" /\ wasOn' = FALSE /\ UNCHANGED <<one, two>>
TheFirstBackupIsTaken == one = "none" /\ one' = live /\ UNCHANGED <<live, rec, two, wasOn, truth>>
TheSecondBackupIsTaken == one # "none" /\ two = "none" /\ two' = live /\ UNCHANGED <<live, rec, one, wasOn, truth>>

Back(b) == IF b # "on" THEN b ELSE IF rec = "unknown" THEN Missing ELSE rec
Record(b) == IF Keeps /\ rec # "unknown" THEN rec ELSE IF Back(b) # "absent" THEN Back(b) ELSE "unknown"
TheFirstBackupIsRestored == one # "none" /\ live' = Back(one) /\ rec' = Record(one) /\ wasOn' = (one = "on") /\ UNCHANGED <<one, two, truth>>
TheSecondBackupIsRestored == two # "none" /\ live' = Back(two) /\ rec' = Record(two) /\ wasOn' = (two = "on") /\ UNCHANGED <<one, two, truth>>

Next == TheAdminAddsThePerson \/ TheAdminRemovesThePerson \/ TheAdminLetsThePersonBackIn \/ TheFirstBackupIsTaken
  \/ TheSecondBackupIsTaken \/ TheFirstBackupIsRestored \/ TheSecondBackupIsRestored
Spec == Init /\ [][Next]_vars

\* Someone the admin removed, or a key they revoked, never works again after any number of restores.
RemovedStaysOff == truth = "removed" => live # "on"
\* Someone the admin still wants, and who is on in the backup, is not switched off by restoring one backup and then another.
\* (If the backup itself has them off, they come back off. That is what going back in time means.)
KeptPeopleStayOn == (truth = "on" /\ wasOn) => live # "off"
====
