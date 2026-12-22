\* TLA+ model of always a way out of a locked TV.
---- MODULE Stuck ----
\* A TV locked on Sam's kids' profile. Mum is the only grown-up in this household; the server's admin is someone else and is not in the room.
CONSTANT Fixed
\* FALSE, the plan read word for word: the device is locked "until an adult's PIN or password unlocks it", so not even sign-out works;
\*   Mum may have a PIN and no password; nothing says a switched-off grown-up's PIN stops unlocking.
\* TRUE: (1) "Sign out of this device" always works, also when locked (safe: see the grownup model);
\*       (2) a PIN can only be set on a profile that has a password; (3) only a switched-on grown-up can unlock.
VARIABLES tv,    \* "locked on Sam", "Who's watching?", "signed out"
          mum,   \* "on", "off", "removed"
          pin,   \* "works", "stopped" (too many wrong tries, or changed after the backup that was restored)
          hasPw, \* Mum has a password
          offOpened \* a switched-off Mum's PIN or password unlocked the TV
vars == <<tv, mum, pin, hasPw, offOpened>>
TypeOK == tv \in {"locked", "picker", "signed out"} /\ mum \in {"on", "off", "removed"} /\ pin \in {"works", "stopped"}
          /\ hasPw \in BOOLEAN /\ offOpened \in BOOLEAN
Init == tv = "picker" /\ mum = "on" /\ pin = "works" /\ hasPw \in (IF Fixed THEN {TRUE} ELSE BOOLEAN) /\ offOpened = FALSE

SamIsPicked == tv = "picker" /\ tv' = "locked" /\ offOpened' = FALSE /\ UNCHANGED <<mum, pin, hasPw>>
CanTry == mum = "on" \/ (~Fixed /\ mum = "off")
MumUnlocksWithHerPin == tv = "locked" /\ CanTry /\ pin = "works" /\ tv' = "picker" /\ offOpened' = (mum = "off") /\ UNCHANGED <<mum, pin, hasPw>>
MumUnlocksWithHerPassword == tv = "locked" /\ CanTry /\ hasPw /\ tv' = "picker" /\ offOpened' = (mum = "off")
  /\ pin' = (IF mum = "on" THEN "works" ELSE pin) /\ UNCHANGED <<mum, hasPw>>  \* the password brings a stopped PIN back
SignOut == (tv = "picker" \/ (Fixed /\ tv = "locked")) /\ tv' = "signed out" /\ offOpened' = FALSE /\ UNCHANGED <<mum, pin, hasPw>>
TheHouseholdPasswordIsTyped == tv = "signed out" /\ tv' = "picker" /\ UNCHANGED <<mum, pin, hasPw, offOpened>>
MumsPinStopsAfterTooManyWrongTries == mum = "on" /\ pin = "works" /\ pin' = "stopped" /\ UNCHANGED <<tv, mum, hasPw, offOpened>>
\* Every restore signs everyone out, so the lock itself is gone.
ABackupIsRestoredAndMumsPinHadChanged == mum = "on" /\ pin = "works" /\ pin' = "stopped" /\ tv' = "signed out" /\ offOpened' = FALSE /\ UNCHANGED <<mum, hasPw>>
TheAdminSwitchesMumOff == mum = "on" /\ mum' = "off" /\ UNCHANGED <<tv, pin, hasPw, offOpened>>
TheAdminRemovesMum == mum # "removed" /\ mum' = "removed" /\ UNCHANGED <<tv, pin, hasPw, offOpened>>
Next == SamIsPicked \/ MumUnlocksWithHerPin \/ MumUnlocksWithHerPassword \/ SignOut \/ TheHouseholdPasswordIsTyped
  \/ MumsPinStopsAfterTooManyWrongTries \/ ABackupIsRestoredAndMumsPinHadChanged \/ TheAdminSwitchesMumOff \/ TheAdminRemovesMum
Spec == Init /\ [][Next]_vars

\* The people in the room can always get a locked TV going again, without the server's admin.
ALockedTVHasAWayOut == tv = "locked" => ENABLED (MumUnlocksWithHerPin \/ MumUnlocksWithHerPassword \/ SignOut)
\* A grown-up whose PIN stopped can get back in alone, with their password.
AStoppedPinIsNotTheEnd == (mum = "on" /\ pin = "stopped") => hasPw
\* A switched-off grown-up's PIN or password unlocks nothing.
AnOffGrownUpUnlocksNothing == ~offOpened
====
