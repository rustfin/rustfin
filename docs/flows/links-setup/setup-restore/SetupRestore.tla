\* TLA+ model of restoring a backup from the setup page.
---- MODULE SetupRestore ----
\* First-run setup, nobody has claimed the server yet. One browser picks "restore a backup", a second browser with the
\* same code fills in the new-admin form, and the server can crash during the restore.
CONSTANT Fixed
\* FALSE, the plan: silent on what setup does while a restore runs and on how the data is swapped, so the restore writes
\*   over the live data and setup is open until an admin exists. TRUE: starting a restore takes setup for itself; the
\*   restored data is built beside and swapped in with one step that also closes setup; the last page says how to sign in.
VARIABLES
  a,         \* browser 1: "choosing", "restoring", "stopped" (crash), "done", "too late"
  b,         \* browser 2: "form", "you are the admin", "wait, a restore is running", "already set up"
  data,      \* "empty", "half restored", "restored"
  newAdmin,  \* browser 2's admin account is in the data
  open,      \* the setup page and the code work
  allOff,    \* the restore left every account switched off (no usable access record)
  told       \* the last page names the recovery command
vars == <<a, b, data, newAdmin, open, allOff, told>>
TypeOK == /\ a \in {"choosing", "restoring", "stopped", "done", "too late"} /\ b \in {"form", "you are the admin", "wait, a restore is running", "already set up"}
          /\ data \in {"empty", "half restored", "restored"} /\ newAdmin \in BOOLEAN /\ open \in BOOLEAN /\ allOff \in BOOLEAN /\ told \in BOOLEAN
Init == a = "choosing" /\ b = "form" /\ data = "empty" /\ newAdmin = FALSE /\ open = TRUE /\ allOff = FALSE /\ told = FALSE

YouStartTheRestore == a \in {"choosing", "stopped"} /\ open /\ a' = "restoring" /\ data' = (IF Fixed THEN data ELSE "half restored") /\ UNCHANGED <<b, newAdmin, open, allOff, told>>
TheRestoreIsRefused == a \in {"choosing", "stopped"} /\ ~open /\ a' = "too late" /\ UNCHANGED <<b, data, newAdmin, open, allOff, told>>
TheRestoreFinishesWithTheRecord == a = "restoring" /\ a' = "done" /\ data' = "restored" /\ newAdmin' = FALSE /\ open' = FALSE /\ UNCHANGED <<b, allOff, told>>
TheRestoreFinishesWithoutTheRecord == a = "restoring" /\ a' = "done" /\ data' = "restored" /\ newAdmin' = FALSE /\ open' = FALSE /\ allOff' = TRUE /\ told' = Fixed /\ UNCHANGED b
\* A crash halfway: the half-written data may or may not already hold an admin account, which decides whether setup is open.
TheServerCrashesDuringTheRestore == a = "restoring" /\ a' = "stopped" /\ open' \in (IF data = "half restored" THEN {open, FALSE} ELSE {open}) /\ UNCHANGED <<b, data, newAdmin, allOff, told>>
TheOtherBrowserFinishesSetup == b # "you are the admin" /\ open /\ (Fixed => a # "restoring") /\ b' = "you are the admin" /\ newAdmin' = TRUE /\ open' = FALSE /\ UNCHANGED <<a, data, allOff, told>>
TheOtherBrowserIsToldToWait == Fixed /\ b = "form" /\ a = "restoring" /\ b' = "wait, a restore is running" /\ UNCHANGED <<a, data, newAdmin, open, allOff, told>>
TheOtherBrowserIsRefused == b \in {"form", "wait, a restore is running"} /\ ~open /\ b' = "already set up" /\ UNCHANGED <<a, data, newAdmin, open, allOff, told>>
TheOwnerRunsTheRecoveryCommand == a = "done" /\ allOff /\ allOff' = FALSE /\ UNCHANGED <<a, b, data, newAdmin, open, told>>
Done == a \in {"done", "too late", "stopped"} /\ b \in {"you are the admin", "already set up"} /\ UNCHANGED vars
Next == YouStartTheRestore \/ TheRestoreIsRefused \/ TheRestoreFinishesWithTheRecord \/ TheRestoreFinishesWithoutTheRecord \/ TheServerCrashesDuringTheRestore
  \/ TheOtherBrowserFinishesSetup \/ TheOtherBrowserIsToldToWait \/ TheOtherBrowserIsRefused \/ TheOwnerRunsTheRecoveryCommand \/ Done
Spec == Init /\ [][Next]_vars

\* Someone who was told "you are the admin" is not wiped out by a setup restore.
AFinishedSetupIsNeverWiped == b = "you are the admin" => newAdmin
\* A restore that dies halfway leaves an empty server that can still be set up, never half the data.
ACrashNeverLeavesHalfTheData == a = "stopped" => (data = "empty" /\ (open \/ newAdmin))
\* Once the backup is in, the setup page is closed for good.
SetupIsClosedAfterARestore == data = "restored" => ~open
\* When the restore leaves every account off, the last page says what to run.
YouAreToldHowToGetIn == (a = "done" /\ allOff) => told
====
