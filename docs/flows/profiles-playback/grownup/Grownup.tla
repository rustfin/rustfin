\* TLA+ model of a child and a grown-up's profile.
---- MODULE Grownup ----
\* The family TV on the household sign-in. Sam: kids' profile. Mum: regular, no PIN set. Dad: admin with a PIN.
\* The child knows the household password (shared, or filled in by the browser), but no grown-up's PIN or password.
CONSTANT Fixed
\* FALSE, the plan: only an admin profile must ask for a PIN or password, and a profile stays open until someone leaves it.
\* TRUE: (1) in a household with a kids' profile, every profile without a rating cap asks too;
\*       (2) a grown-up's profile left unused for hours goes back to "Who's watching?".
VARIABLES tv, \* "signed out", "picker", "Sam", "Mum", "Dad"
          by, \* who is in the grown-up's profile: "", "grown-up", "child who opened it", "child who found it open"
          left \* a grown-up's profile was walked away from
vars == <<tv, by, left>>
TypeOK == tv \in {"signed out", "picker", "Sam", "Mum", "Dad"} /\ left \in BOOLEAN
          /\ by \in {"", "grown-up", "child who opened it", "child who found it open"}
Init == tv = "signed out" /\ by = "" /\ left = FALSE
Go(where, who) == tv' = where /\ by' = who /\ left' = FALSE

SomeoneTypesTheHouseholdPassword == tv = "signed out" /\ Go("picker", "")
SamIsPicked == tv = "picker" /\ Go("Sam", "")
TheChildPicksMum == tv = "picker" /\ ~Fixed /\ Go("Mum", "child who opened it")
MumOpensHerProfile == tv = "picker" /\ Go("Mum", "grown-up")
DadOpensHisWithHisPin == tv = "picker" /\ Go("Dad", "grown-up")
AGrownUpUnlocksWithPinOrPassword == tv = "Sam" /\ Go("picker", "")
SomeoneGoesBackToThePicker == tv \in {"Mum", "Dad"} /\ Go("picker", "")
TheDeviceIsSignedOut == tv # "signed out" /\ Go("signed out", "")
TheGrownUpWalksAwayForHours ==
  /\ tv \in {"Mum", "Dad"} /\ by = "grown-up" /\ ~left
  /\ IF Fixed THEN Go("picker", "") ELSE left' = TRUE /\ UNCHANGED <<tv, by>>
TheChildSitsDownHoursLater == left /\ left' = FALSE /\ by' = "child who found it open" /\ UNCHANGED tv
Next == SomeoneTypesTheHouseholdPassword \/ SamIsPicked \/ TheChildPicksMum \/ MumOpensHerProfile \/ DadOpensHisWithHisPin
  \/ AGrownUpUnlocksWithPinOrPassword \/ SomeoneGoesBackToThePicker \/ TheDeviceIsSignedOut
  \/ TheGrownUpWalksAwayForHours \/ TheChildSitsDownHoursLater
Spec == Init /\ [][Next]_vars

\* A child on their own can't open a grown-up's profile.
AChildCantOpenAGrownUpsProfile == by # "child who opened it"
\* A child doesn't find a grown-up's profile still open hours later.
NoGrownUpProfileLeftOpen == by # "child who found it open"
\* An admin profile is only ever opened with a PIN or password.
AnAdminProfileAlwaysAsks == ~(tv = "Dad" /\ by = "child who opened it")
====
