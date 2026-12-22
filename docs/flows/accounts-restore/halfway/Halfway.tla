\* TLA+ model of the steps of one restore, with a power cut at any point.
---- MODULE Halfway ----
\* The steps of one restore, the power going at any moment, and a second admin removing Sam meanwhile.
\* The backup still has Sam ON, old sign-ins, and an API key that was revoked later.
CONSTANT Fixed
\* FALSE, the plan's order taken literally: the server closes, puts the backup back, then re-applies the record and signs
\*   everyone out, then opens. The plan does not say what a server that starts in the middle of this does.
\* TRUE: unpack and check beside the live data; mark it ready; close the doors; at start, before answering anyone,
\*   bring the record up to date, apply it to the unpacked copy, swap, open. After a crash a ready restore is finished, an unready one is thrown away.
VARIABLES
  step,    \* "none", "unpacked", "ready", "applied", "database in", "files in", "done", "failed"
  data,    \* database in use: "today", "backup, nothing re-applied", "backup, record applied"
  files,   \* artwork and settings in use: "today", "backup"
  open,    \* the server answers people
  removed, \* the second admin removed Sam and saw Done
  seen     \* the record, as read by the restore, knows Sam is removed
vars == <<step, data, files, open, removed, seen>>
TypeOK == /\ step \in {"none", "unpacked", "ready", "applied", "database in", "files in", "done", "failed"}
          /\ data \in {"today", "raw", "applied"} /\ files \in {"today", "backup"} /\ open \in BOOLEAN /\ removed \in BOOLEAN /\ seen \in BOOLEAN
Init == step = "none" /\ data = "today" /\ files = "today" /\ open = TRUE /\ removed = FALSE /\ seen = FALSE

TheSecondAdminRemovesSam == open /\ data = "today" /\ ~removed /\ removed' = TRUE /\ UNCHANGED <<step, data, files, open, seen>>
\* The first admin starts a restore: the backup is unpacked, the record is read.
TheBackupIsUnpacked == open /\ step = "none" /\ step' = "unpacked" /\ seen' = removed /\ UNCHANGED <<data, files, open, removed>>
TheBackupTurnsOutBroken == open /\ step = "unpacked" /\ step' = "failed" /\ UNCHANGED <<data, files, open, removed, seen>>

\* The plan's order.
PlanPutsTheDatabaseIn == ~Fixed /\ open /\ step = "unpacked" /\ step' = "database in" /\ data' = "raw" /\ open' = FALSE /\ UNCHANGED <<files, removed, seen>>
PlanPutsTheFilesIn == ~Fixed /\ ~open /\ step = "database in" /\ step' = "files in" /\ files' = "backup" /\ UNCHANGED <<data, open, removed, seen>>
PlanAppliesTheRecord == ~Fixed /\ ~open /\ step = "files in" /\ step' = "done" /\ data' = "applied" /\ seen' = removed /\ open' = TRUE /\ UNCHANGED <<files, removed>>

\* The fixed order. "ready" is one small marker file, written last.
TheRestoreIsMarkedReady == Fixed /\ open /\ step = "unpacked" /\ step' = "ready" /\ open' = FALSE /\ UNCHANGED <<data, files, removed, seen>>
TheRecordIsAppliedToTheCopy == Fixed /\ ~open /\ step = "ready" /\ step' = "applied" /\ seen' = removed /\ UNCHANGED <<data, files, open, removed>>
TheDatabaseIsSwapped == Fixed /\ ~open /\ step = "applied" /\ step' = "database in" /\ data' = "applied" /\ UNCHANGED <<files, open, removed, seen>>
TheFilesAreSwapped == Fixed /\ ~open /\ step = "database in" /\ step' = "files in" /\ files' = "backup" /\ UNCHANGED <<data, open, removed, seen>>
TheServerOpens == Fixed /\ ~open /\ step = "files in" /\ step' = "done" /\ open' = TRUE /\ UNCHANGED <<data, files, removed, seen>>

\* Whatever the server was doing in memory is gone. The fixed one finds its marker file again when it starts.
ThePowerGoes ==
  /\ step \in {"unpacked", "database in", "files in"} \/ (step # "unpacked" /\ open)
  /\ open' = FALSE /\ step' = (IF Fixed /\ step # "unpacked" THEN step ELSE "none") /\ UNCHANGED <<data, files, removed, seen>>
TheServerStartsAgain ==
  /\ ~open /\ (IF Fixed THEN step \in {"none", "failed", "done"} ELSE step = "none")
  /\ open' = TRUE /\ UNCHANGED <<step, data, files, removed, seen>>

Next == TheSecondAdminRemovesSam \/ TheBackupIsUnpacked \/ TheBackupTurnsOutBroken \/ PlanPutsTheDatabaseIn \/ PlanPutsTheFilesIn
  \/ PlanAppliesTheRecord \/ TheRestoreIsMarkedReady \/ TheRecordIsAppliedToTheCopy \/ TheDatabaseIsSwapped \/ TheFilesAreSwapped
  \/ TheServerOpens \/ ThePowerGoes \/ TheServerStartsAgain
Spec == Init /\ [][Next]_vars

\* Nobody can reach a half-restored server: old sign-ins and revoked keys never work, and data and files match.
NobodyReachesAHalfRestoredServer == open => (data = "today" /\ files = "today") \/ (data = "applied" /\ files = "backup")
\* An access change the second admin saw Done while a restore was running still holds after it.
AChangeDuringTheRestoreHolds == (data = "applied" /\ removed) => seen
\* A restore that fails leaves today's server exactly as it was.
AFailedRestoreChangesNothing == step = "failed" => (data = "today" /\ files = "today")
====
