\* TLA+ model of signing in as yourself or with the household password.
---- MODULE Direct ----
\* Ella's own phone. Ella: rating cap, own password. Ben: lower rating cap, own password, but he also has the Home videos library that
\* Ella was never given. Sam: kids' profile with no password. Mum: regular.
CONSTANT Fixed
\* FALSE, the plan: someone who signed in directly "can never switch upward". Upward is not defined; read here as "to a higher rating cap or role".
\* TRUE: a direct sign-in is that one person. No picker, no switching at all. Only the household sign-in shows "Who's watching?".
VARIABLES phone, \* "signed out", "picker", "Ella", "Ben", "Sam"
          via    \* "", "Ella's password", "household password"
vars == <<phone, via>>
TypeOK == phone \in {"signed out", "picker", "Ella", "Ben", "Sam", "Mum"} /\ via \in {"", "Ella's password", "household password"}
Init == phone = "signed out" /\ via = ""

EllaSignsInWithHerOwnPassword == phone = "signed out" /\ phone' = "Ella" /\ via' = "Ella's password"
TheHouseholdPasswordIsTyped == phone = "signed out" /\ phone' = "picker" /\ via' = "household password"
AProfileIsPicked(p) == phone = "picker" /\ phone' = p /\ UNCHANGED via
EllaIsPicked == AProfileIsPicked("Ella")
BenIsPicked == AProfileIsPicked("Ben")
SamIsPicked == AProfileIsPicked("Sam")
MumIsPickedWithHerPin == AProfileIsPicked("Mum")
\* Sam has no password, so the plan already says he is only entered from the household sign-in. Mum is upward.
EllaSwitchesToBen == ~Fixed /\ via = "Ella's password" /\ phone = "Ella" /\ phone' = "Ben" /\ UNCHANGED via
BackToThePicker == via = "household password" /\ phone \notin {"picker", "signed out"} /\ phone' = "picker" /\ UNCHANGED via \* a grown-up's PIN from a kids' profile
ThePhoneSignsOut == phone # "signed out" /\ phone' = "signed out" /\ via' = ""
Next == EllaSignsInWithHerOwnPassword \/ TheHouseholdPasswordIsTyped \/ EllaIsPicked \/ BenIsPicked \/ SamIsPicked \/ MumIsPickedWithHerPin
  \/ EllaSwitchesToBen \/ BackToThePicker \/ ThePhoneSignsOut
Spec == Init /\ [][Next]_vars

\* Someone who signed in as themselves never sees a library they were not given.
OwnSignInSeesOnlyOwnLibraries == via = "Ella's password" => phone \in {"Ella"}
\* Someone limited who signed in as themselves never gets to a grown-up's profile.
OwnSignInNeverGoesUp == ~(via = "Ella's password" /\ phone = "Mum")
\* A profile without a password is only opened from the household sign-in.
NoPasswordMeansHouseholdOnly == phone = "Sam" => via = "household password"
====
