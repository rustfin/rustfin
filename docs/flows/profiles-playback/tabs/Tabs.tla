\* TLA+ model of two tabs on one device, one switches profile.
---- MODULE Tabs ----
\* One browser, one sign-in, two tabs. The server knows one current profile for the whole device.
CONSTANT Fixed
\* FALSE, the plan: the server acts as the device's current profile, whatever the tab was showing.
\* TRUE: every request names the profile its screen shows (a switch number); if that is no longer the current one the server
\*       refuses it and the tab reloads.
VARIABLES now,    \* the device's current profile on the server: "Dad", "Sam"
          first,  \* what the first tab shows
          press,  \* a press sent from the first tab and still on its way, by the profile on its screen: "none", "Dad", "Sam"
          result  \* what the last press did
vars == <<now, first, press, result>>
TypeOK == /\ now \in {"Dad", "Sam"} /\ first \in {"Dad", "Sam"} /\ press \in {"none", "Dad", "Sam"}
          /\ result \in {"", "done", "refused", "Dad's press saved for Sam", "Sam's screen used Dad's access"}
Init == now \in {"Dad", "Sam"} /\ first = now /\ press = "none" /\ result = ""

TheSecondTabSwitchesToSam == now = "Dad" /\ now' = "Sam" /\ UNCHANGED <<first, press, result>>
DadsPinInTheSecondTab == now = "Sam" /\ now' = "Dad" /\ UNCHANGED <<first, press, result>>
SomeonePressesInTheFirstTab == press = "none" /\ press' = first /\ result' = "" /\ UNCHANGED <<now, first>>
ThePressArrives ==
  /\ press # "none" /\ press' = "none" /\ UNCHANGED now
  /\ result' = (IF press = now THEN "done" ELSE IF Fixed THEN "refused"
                ELSE IF press = "Dad" THEN "Dad's press saved for Sam" ELSE "Sam's screen used Dad's access")
  /\ first' = (IF result' = "refused" THEN now ELSE first)
TheFirstTabReloads == first # now /\ first' = now /\ result' = "" /\ UNCHANGED <<now, press>>
Next == TheSecondTabSwitchesToSam \/ DadsPinInTheSecondTab \/ SomeonePressesInTheFirstTab \/ ThePressArrives \/ TheFirstTabReloads
Spec == Init /\ [][Next]_vars

\* What you do on a screen is saved for the person that screen shows.
APressCountsForThePersonOnTheScreen == result # "Dad's press saved for Sam"
\* A screen left open on the kids' profile never acts with a grown-up's access.
SamsScreenNeverGetsDadsAccess == result # "Sam's screen used Dad's access"
====
