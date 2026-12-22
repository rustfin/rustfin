\* TLA+ model of a video pass through pauses, stops and lost access.
---- MODULE Stream ----
\* Mum watches a film in the web app on her own phone. A video pass is what lets the video through.
CONSTANT Fixed
\* FALSE, the plan: signing out, switching, losing access, an admin stop and a long silence each END the pass when they happen, and the
\*   player asks for a new pass whenever its pass is refused (trial 1's advice for long pauses).
\* TRUE: (1) every use of a pass checks again that its person may still watch (one lookup), so a pass that slipped in late is worth nothing;
\*       (2) a pass keeps the reason it ended, and the player asks again by itself only after a long silence or a restart.
VARIABLES may,    \* Mum may watch this on this phone: signed in, same profile, still has access, account on
          start,  \* "none", "checked": the server said yes to Play and has not written the pass yet
          pass,   \* "none", "works", "ended"
          why,    \* why the pass ended: "", "silence", "restart", "admin stop", "not allowed"
          screen, \* "closed", "playing", "paused"
          undone  \* the running start came from the player by itself, after an admin stop
vars == <<may, start, pass, why, screen, undone>>
TypeOK == /\ may \in BOOLEAN /\ start \in {"none", "checked"} /\ pass \in {"none", "works", "ended"} /\ undone \in BOOLEAN
          /\ why \in {"", "silence", "restart", "admin stop", "not allowed"} /\ screen \in {"closed", "playing", "paused"}
Init == may = TRUE /\ start = "none" /\ pass = "none" /\ why = "" /\ screen = "closed" /\ undone = FALSE
End(reason) == IF pass = "works" THEN pass' = "ended" /\ why' = reason ELSE UNCHANGED <<pass, why>>

MumPressesPlay == screen = "closed" /\ may /\ start = "none" /\ start' = "checked" /\ screen' = "playing" /\ pass' = "none" /\ why' = ""
  /\ undone' = FALSE /\ UNCHANGED may
TheStreamStarts == /\ start = "checked" /\ start' = "none" /\ UNCHANGED <<may, screen, undone>>
  /\ IF Fixed /\ ~may THEN pass' = "ended" /\ why' = "not allowed" ELSE pass' = "works" /\ why' = ""
MumPauses == screen = "playing" /\ pass = "works" /\ screen' = "paused" /\ UNCHANGED <<may, start, pass, why, undone>>
MumPressesPlayAfterAPause == screen = "paused" /\ screen' = "playing" /\ UNCHANGED <<may, start, pass, why, undone>>
MumClosesTheApp == screen # "closed" /\ screen' = "closed" /\ UNCHANGED <<may, start, pass, why, undone>>
\* A player that is playing keeps asking for video. A paused or closed one does not.
NothingIsHeardForALongTime == screen # "playing" /\ pass = "works" /\ End("silence") /\ UNCHANGED <<may, start, screen, undone>>
SheSignsOutOrSwitchesOrLosesAccess == may /\ may' = FALSE /\ End("not allowed") /\ UNCHANGED <<start, screen, undone>>
SheMayWatchAgain == ~may /\ may' = TRUE /\ UNCHANGED <<start, pass, why, screen, undone>>
TheAdminStopsTheStream == pass = "works" /\ End("admin stop") /\ UNCHANGED <<may, start, screen, undone>>
TheServerRestarts == start' = "none" /\ (IF Fixed THEN UNCHANGED <<pass, why>> ELSE End("restart")) /\ UNCHANGED <<may, screen, undone>>
  /\ (start # "none" \/ (~Fixed /\ pass = "works"))
ThePlayerAsksAgainByItself == /\ screen = "playing" /\ pass # "works" /\ start = "none" /\ may
  /\ (~Fixed \/ why \in {"", "silence", "restart"})
  /\ start' = "checked" /\ undone' = (why = "admin stop") /\ UNCHANGED <<may, pass, why, screen>>
ThePlayerShowsWhyItStopped == screen # "closed" /\ pass # "works" /\ start = "none" /\ (~may \/ (Fixed /\ why \in {"admin stop", "not allowed"}))
  /\ screen' = "closed" /\ UNCHANGED <<may, start, pass, why, undone>>
Next == MumPressesPlay \/ TheStreamStarts \/ MumPauses \/ MumPressesPlayAfterAPause \/ MumClosesTheApp \/ NothingIsHeardForALongTime
  \/ SheSignsOutOrSwitchesOrLosesAccess \/ SheMayWatchAgain \/ TheAdminStopsTheStream \/ TheServerRestarts
  \/ ThePlayerAsksAgainByItself \/ ThePlayerShowsWhyItStopped
Spec == Init /\ [][Next]_vars

\* No video goes to someone who may not watch it any more.
NoVideoWithoutTheRight == pass = "works" => may
\* A stream the admin stopped does not start again by itself.
AnAdminStopStays == ~(pass = "works" /\ undone)
\* A film that is still allowed never leaves a dead player: it plays, waits for the server, asks again, or says why.
APlayingScreenIsNeverDead == (screen = "playing" /\ pass # "works" /\ start = "none") =>
  ENABLED (ThePlayerAsksAgainByItself \/ ThePlayerShowsWhyItStopped)
====
