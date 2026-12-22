\* TLA+ model of never losing the last working admin.
---- MODULE LastAdmin ----
\* Two admins, clicks that arrive late, a restore, and the recovery command on the machine.
EXTENDS FiniteSets
CONSTANTS
  Guard,         \* TRUE: the server refuses a change that would leave no working admin, checked as the change is saved.
  FullRecovery   \* FALSE: the command only sets a new password (plan). TRUE: it makes the named account a working admin, whatever is in the way.
VARIABLES
  acct,   \* "works", "off" (by an admin), "password" (needs a new one), "gone" (removed, or no longer an admin)
  click,  \* a click the server has let in but not saved yet
  cause,  \* what left the server without a working admin: "", "clicks", "restore"
  stuck   \* the recovery command ran and still no admin works
vars == <<acct, click, cause, stuck>>
Admins == {"Ana", "Ben"}
Works(a) == acct[a] = "works"
Working(f) == {a \in Admins : f[a] = "works"}
None == <<"none", "none">>
Clicks == {None} \cup ({"off", "password", "gone"} \X Admins)
TypeOK == /\ acct \in [Admins -> {"works", "off", "password", "gone"}] /\ click \in [Admins -> Clicks]
          /\ cause \in {"", "clicks", "restore"} /\ stuck \in BOOLEAN
Init == acct = [a \in Admins |-> "works"] /\ click = [a \in Admins |-> None] /\ cause = "" /\ stuck = FALSE

AnAdminClicks == \E a, b \in Admins, w \in {"off", "password", "gone"} :
  /\ Works(a) /\ Works(b) /\ click[a] = None
  /\ click' = [click EXCEPT ![a] = <<w, b>>] /\ UNCHANGED <<acct, cause, stuck>>
TheClickIsSaved == \E a \in Admins :
  /\ click[a] # None
  /\ LET next == [acct EXCEPT ![click[a][2]] = click[a][1]]
         refused == Guard /\ (~Works(a) \/ Working(next) = {})
     IN /\ acct' = IF refused THEN acct ELSE next
        /\ cause' = IF ~refused /\ Working(acct) # {} /\ Working(next) = {} THEN "clicks" ELSE cause
  /\ click' = [click EXCEPT ![a] = None] /\ UNCHANGED stuck
AnotherAdminLetsThemBackIn == \E a, b \in Admins :
  /\ Works(a) /\ acct[b] \in {"off", "password", "gone"} /\ acct' = [acct EXCEPT ![b] = "works"] /\ UNCHANGED <<click, cause, stuck>>
\* An old backup comes back: a working admin needs a new password, or was made after the backup and is not in it.
ARestoreSwitchesAdminsOff == \E inBackup \in SUBSET Admins :
  /\ Working(acct) # {}
  /\ inBackup # {} \/ (\E a \in Admins : ~Works(a))  \* a real backup holds at least one admin, perhaps one since removed
  /\ acct' = [a \in Admins |-> IF ~Works(a) THEN acct[a] ELSE IF a \in inBackup THEN "password" ELSE "gone"]
  /\ cause' = "restore" /\ click' = [a \in Admins |-> None] /\ UNCHANGED stuck
TheOwnerRunsTheRecoveryCommand == \E a \in Admins :
  /\ Working(acct) = {}
  /\ acct' = [acct EXCEPT ![a] = IF FullRecovery \/ @ = "password" THEN "works" ELSE @]
  /\ stuck' = (\A x \in Admins : acct'[x] # "works" /\ acct[x] # "password")
  /\ cause' = (IF acct'[a] = "works" THEN "" ELSE cause)
  /\ UNCHANGED click

Next == AnAdminClicks \/ TheClickIsSaved \/ AnotherAdminLetsThemBackIn \/ ARestoreSwitchesAdminsOff \/ TheOwnerRunsTheRecoveryCommand
Spec == Init /\ [][Next]_vars

\* Clicks in the dashboard never leave the server without a working admin, also when two admins click at once.
ClicksNeverLoseTheLastAdmin == cause # "clicks"
\* When no admin works, the recovery command always gives the owner one.
TheRecoveryCommandAlwaysWorks == ~stuck
====
