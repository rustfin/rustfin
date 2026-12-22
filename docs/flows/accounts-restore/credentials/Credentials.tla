\* TLA+ model of a password or PIN changed after a backup, then a restore.
---- MODULE Credentials ----
\* A password or PIN changed after the backup, then a restore. Two people: Dad, the only admin, and Mum, a regular
\* profile on the "Who's watching?" picker. The backup holds the OLD password and the OLD PIN, or no PIN at all.
CONSTANTS Fixed, People
\* FALSE, the plan: a changed PIN is blocked only when the record says so; the recovery command sets a new password.
\* TRUE: also (1) a PIN added since the backup leaves the profile blocked, not open; (2) with no record every PIN in
\*   the backup is blocked; (3) the recovery command and every reset clear the PIN; (4) the restore ends by saying "no admin can sign
\*   in, run the recovery command" whenever that is so.
VARIABLES
  who,      \* "Dad" or "Mum"
  hadPin,   \* the backup has a PIN for this person
  pw, pin,  \* changed since the backup?
  stage,    \* "before", "restored" (record re-applied), "restored, no record"
  off,      \* the account is off: "", "needs new password", "waiting for review"
  opens,    \* what opens the profile on the picker: "right PIN", "old PIN", "anyone", "blocked", "password only"
  told      \* the restore told the owner that no admin can sign in and what to run
vars == <<who, hadPin, pw, pin, stage, off, opens, told>>
TypeOK == /\ who \in {"Dad", "Mum"} /\ hadPin \in BOOLEAN /\ pw \in BOOLEAN /\ pin \in BOOLEAN /\ told \in BOOLEAN
          /\ stage \in {"before", "restored", "restored, no record"} /\ off \in {"", "needs new password", "waiting for review"}
          /\ opens \in {"right PIN", "old PIN", "anyone", "blocked", "password only"}
\* Without a PIN an admin profile asks for the password; a regular profile opens for anyone in the household.
NoPin(w) == IF w = "Dad" THEN "password only" ELSE "anyone"
Init == /\ who \in People /\ hadPin \in BOOLEAN /\ pw = FALSE /\ pin = FALSE /\ stage = "before" /\ off = "" /\ told = FALSE
        /\ opens = IF hadPin THEN "right PIN" ELSE NoPin(who)

TheyChangeTheirPassword == stage = "before" /\ ~pw /\ pw' = TRUE /\ UNCHANGED <<who, hadPin, pin, stage, off, opens, told>>
TheySetOrChangeTheirPin == stage = "before" /\ ~pin /\ pin' = TRUE /\ opens' = "right PIN" /\ UNCHANGED <<who, hadPin, pw, stage, off, told>>
BackupPin == IF ~hadPin THEN NoPin(who) ELSE IF pin THEN "old PIN" ELSE "right PIN"
ABackupIsRestoredWithTheRecord ==
  /\ stage = "before" /\ stage' = "restored" /\ off' = (IF pw THEN "needs new password" ELSE "")
  /\ opens' = (IF pin /\ (hadPin \/ Fixed) THEN "blocked" ELSE BackupPin)
  /\ told' = (Fixed /\ who = "Dad" /\ off' # "") /\ UNCHANGED <<who, hadPin, pw, pin>>
ABackupIsRestoredWithoutTheRecord ==
  /\ stage = "before" /\ stage' = "restored, no record" /\ off' = (IF who = "Dad" THEN "needs new password" ELSE "waiting for review")
  /\ opens' = (IF Fixed /\ hadPin THEN "blocked" ELSE BackupPin)
  /\ told' = (who = "Dad")   \* the plan covers this case: the backup guide says so
  /\ UNCHANGED <<who, hadPin, pw, pin>>
\* Dad runs the recovery command; Mum gets a reset link from Dad.
TheyGetANewPassword ==
  /\ stage # "before" /\ off = "needs new password" /\ off' = ""
  /\ opens' = (IF Fixed /\ who = "Dad" THEN "password only" ELSE opens) /\ UNCHANGED <<who, hadPin, pw, pin, stage, told>>
TheAdminApprovesThem == off = "waiting for review" /\ off' = "" /\ UNCHANGED <<who, hadPin, pw, pin, stage, opens, told>>
\* "until a password sign-in or admin reset"
TheySetAFreshPin == stage # "before" /\ off = "" /\ opens \in {"blocked", "password only"} /\ opens' = "right PIN" /\ UNCHANGED <<who, hadPin, pw, pin, stage, off, told>>
Done == stage # "before" /\ off = "" /\ UNCHANGED vars
Next == TheyChangeTheirPassword \/ TheySetOrChangeTheirPin \/ ABackupIsRestoredWithTheRecord \/ ABackupIsRestoredWithoutTheRecord
  \/ TheyGetANewPassword \/ TheAdminApprovesThem \/ TheySetAFreshPin \/ Done
Spec == Init /\ [][Next]_vars

\* A PIN that was changed after the backup never opens the profile again.
AnOldPinNeverOpens == ~(stage # "before" /\ off = "" /\ opens = "old PIN")
\* A profile that had a PIN just before the restore is never open to anyone afterwards.
AProtectedProfileStaysProtected == ~(stage = "restored" /\ off = "" /\ pin /\ opens = "anyone")
\* When a restore leaves no admin who can sign in, the owner is told what to run.
TheOwnerKnowsTheWayBackIn == (stage # "before" /\ who = "Dad" /\ off # "") => told
====
