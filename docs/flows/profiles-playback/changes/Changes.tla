\* TLA+ model of a profile changed while a device is in it.
---- MODULE Changes ----
EXTENDS Naturals
\* The TV is on Ella's profile (no PIN, household sign-in). From his phone Dad changes what kind of profile Ella's is.
CONSTANT Fixed
\* FALSE, the plan read as steps: the lock is set, and a PIN or password asked, when a profile is ENTERED. Nothing is said about
\*   a profile that changes while a device is already in it.
\* TRUE: (1) the server works out "locked" from the profile's rating cap at every request, it is not a stored flag;
\*       (2) when a profile gains rights (cap raised or removed, made admin), devices in it go back to "Who's watching?".
VARIABLES tv,     \* "picker", "Ella"
          ella,   \* "kids", "regular", "admin"
          lock,   \* the TV is locked
          proved  \* a PIN or password was typed on this TV to get in
vars == <<tv, ella, lock, proved>>
TypeOK == tv \in {"picker", "Ella"} /\ ella \in {"kids", "regular", "admin"} /\ lock \in BOOLEAN /\ proved \in BOOLEAN
Init == tv = "picker" /\ ella = "regular" /\ lock = FALSE /\ proved = FALSE

EllaIsPicked == tv = "picker" /\ tv' = "Ella" /\ lock' = (ella = "kids") /\ proved' = (ella = "admin") /\ UNCHANGED ella
BackToThePicker == tv = "Ella" /\ tv' = "picker" /\ lock' = FALSE /\ proved' = FALSE /\ UNCHANGED ella \* a grown-up's PIN if locked
Rank(k) == CASE k = "kids" -> 0 [] k = "regular" -> 1 [] k = "admin" -> 2
Becomes(k) ==
  /\ ella # k /\ ella' = k
  /\ IF Fixed /\ tv = "Ella" /\ Rank(k) > Rank(ella) THEN tv' = "picker" /\ lock' = FALSE /\ proved' = FALSE
     ELSE tv' = tv /\ proved' = proved /\ lock' = (IF Fixed THEN tv = "Ella" /\ k = "kids" ELSE lock)
DadSetsARatingCap == Becomes("kids")
DadMakesEllaRegular == Becomes("regular")
DadMakesEllaAnAdmin == Becomes("admin")
Next == EllaIsPicked \/ BackToThePicker \/ DadSetsARatingCap \/ DadMakesEllaRegular \/ DadMakesEllaAnAdmin
Spec == Init /\ [][Next]_vars

\* A device showing a kids' profile is locked, also when the rating cap was set while it was open.
AKidsProfileIsAlwaysLocked == (tv = "Ella" /\ ella = "kids") => lock
\* No device has admin rights unless a PIN or password was typed on it.
AdminRightsAlwaysNeedAPin == (tv = "Ella" /\ ella = "admin") => proved
====
