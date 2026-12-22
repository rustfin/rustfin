\* TLA+ model of switching off a household sign-in or a profile.
---- MODULE Household ----
\* One device, the household sign-in ("Home") and one profile without a password ("Sam").
CONSTANT EndsWithHome  \* FALSE: switching an account off ends only sessions IN that account. TRUE: also those opened THROUGH it.
VARIABLES device, homeOn, samOn
vars == <<device, homeOn, samOn>>
TypeOK == device \in {"signed out", "picker", "in Sam"} /\ homeOn \in BOOLEAN /\ samOn \in BOOLEAN
Init == device = "signed out" /\ homeOn = TRUE /\ samOn = TRUE

TheHouseholdSignsIn == device = "signed out" /\ homeOn /\ device' = "picker" /\ UNCHANGED <<homeOn, samOn>>
SomeonePicksSam == device = "picker" /\ samOn /\ device' = "in Sam" /\ UNCHANGED <<homeOn, samOn>>
BackToThePicker == device = "in Sam" /\ homeOn /\ device' = "picker" /\ UNCHANGED <<homeOn, samOn>>
TheDeviceSignsOut == device # "signed out" /\ device' = "signed out" /\ UNCHANGED <<homeOn, samOn>>
SamIsSwitchedOff == samOn /\ samOn' = FALSE /\ device' = (IF device = "in Sam" THEN "picker" ELSE device) /\ UNCHANGED homeOn
SamIsSwitchedOn == ~samOn /\ samOn' = TRUE /\ UNCHANGED <<device, homeOn>>
\* Switched off, removed, or its password reset: the same thing for the device.
TheHouseholdSignInIsSwitchedOff ==
  /\ homeOn /\ homeOn' = FALSE /\ UNCHANGED samOn
  /\ device' = IF device = "picker" \/ (EndsWithHome /\ device = "in Sam") THEN "signed out" ELSE device
TheHouseholdSignInIsSwitchedOn == ~homeOn /\ homeOn' = TRUE /\ UNCHANGED <<device, samOn>>

Next == TheHouseholdSignsIn \/ SomeonePicksSam \/ BackToThePicker \/ TheDeviceSignsOut \/ SamIsSwitchedOff
  \/ SamIsSwitchedOn \/ TheHouseholdSignInIsSwitchedOff \/ TheHouseholdSignInIsSwitchedOn
Spec == Init /\ [][Next]_vars

\* Nobody is inside a switched-off profile.
AnOffProfileIsEmpty == device = "in Sam" => samOn
\* When the household sign-in is switched off, no device it opened keeps watching, in any profile.
AnOffHouseholdOpensNothing == device # "signed out" => homeOn
====
