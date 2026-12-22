\* TLA+ model of a film sent to a TV while the tablet changes hands.
---- MODULE Cast ----
\* Mum starts a film on the TV (Chromecast) from the family tablet, which is on the household sign-in. Then the tablet goes to Sam.
CONSTANT Fixed
\* FALSE, the plan: switching profile ends the device's playback sessions and passes, casts included; a TV that is paused asks for
\*   nothing, so it looks abandoned; passes kept in memory only (the plan does not say; the security research proposes it).
\* TRUE: (1) a film sent to a TV is its own playback session, marked "on a TV"; a profile switch ends only what plays on the device itself;
\*       (2) our Cast receiver keeps telling the server it is there, also while paused; (3) passes are kept in the database.
VARIABLES tablet, \* "Mum", "Sam", "signed out"
          tv,     \* "nothing", "playing", "paused", "switched off"
          why     \* why the film on the TV ended: "", "handed over", "tablet signed out", "paused too long", "restart", "admin or access", "abandoned"
vars == <<tablet, tv, why>>
TypeOK == /\ tablet \in {"Mum", "Sam", "signed out"} /\ tv \in {"nothing", "playing", "paused", "switched off"}
          /\ why \in {"", "handed over", "tablet signed out", "paused too long", "restart", "admin or access", "abandoned"}
Init == tablet = "Mum" /\ tv = "nothing" /\ why = ""
Open == tv \in {"playing", "paused", "switched off"} \* the pass still works
End(reason) == IF Open THEN tv' = "nothing" /\ why' = reason ELSE UNCHANGED <<tv, why>>

MumStartsTheFilmOnTheTV == tablet = "Mum" /\ ~Open /\ tv' = "playing" /\ why' = "" /\ UNCHANGED tablet
TheTabletIsHandedToSam == tablet = "Mum" /\ tablet' = "Sam" /\ (IF Fixed THEN UNCHANGED <<tv, why>> ELSE End("handed over"))
AGrownUpUnlocksTheTablet == tablet = "Sam" /\ tablet' = "Mum" /\ UNCHANGED <<tv, why>>
TheTabletSignsOut == tablet # "signed out" /\ tablet' = "signed out" /\ End("tablet signed out") \* here, or from another device
MumSignsInAgain == tablet = "signed out" /\ tablet' = "Mum" /\ UNCHANGED <<tv, why>>
SomeonePausesWithTheTVRemote == tv = "playing" /\ tv' = "paused" /\ UNCHANGED <<tablet, why>>
SomeonePressesPlayOnTheTVRemote == tv = "paused" /\ tv' = "playing" /\ UNCHANGED <<tablet, why>>
TheTVIsSwitchedOff == tv \in {"playing", "paused"} /\ tv' = "switched off" /\ UNCHANGED <<tablet, why>>
NothingIsHeardForALongTime == /\ tv = "switched off" \/ (tv = "paused" /\ ~Fixed)
  /\ End(IF tv = "paused" THEN "paused too long" ELSE "abandoned") /\ UNCHANGED tablet
TheServerRestarts == ~Fixed /\ Open /\ End("restart") /\ UNCHANGED tablet \* fixed: a short hiccup, nothing changes
TheAdminStopsItOrMumLosesAccess == Open /\ End("admin or access") /\ UNCHANGED tablet
Next == MumStartsTheFilmOnTheTV \/ TheTabletIsHandedToSam \/ AGrownUpUnlocksTheTablet \/ TheTabletSignsOut \/ MumSignsInAgain
  \/ SomeonePausesWithTheTVRemote \/ SomeonePressesPlayOnTheTVRemote \/ TheTVIsSwitchedOff \/ NothingIsHeardForALongTime
  \/ TheServerRestarts \/ TheAdminStopsItOrMumLosesAccess
Spec == Init /\ [][Next]_vars

\* Handing the tablet to a child does not switch off the film on the TV.
HandingOverKeepsTheFilm == why # "handed over"
\* A film paused on the TV through dinner carries on.
ALongPauseKeepsTheFilm == why # "paused too long"
\* A server restart (an update) does not end the film on the TV.
ARestartKeepsTheFilm == why # "restart"
\* Signing the device out always stops what it sent to a TV.
SigningOutStopsTheTV == tablet = "signed out" => ~Open
====
