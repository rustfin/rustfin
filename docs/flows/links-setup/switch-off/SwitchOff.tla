\* TLA+ model of reset links and switch-off reasons.
---- MODULE SwitchOff ----
\* A reset link for an account that may be switched off for other reasons, and for one that worked fine before.
CONSTANT Fixed
\* FALSE, the plan read literally: "the account stays switched off until it's done", so sending any reset link adds the
\*   "needs a new password" reason; the plan doesn't say what the page tells someone whose account is still off.
\* TRUE: a link sent to a working account changes nothing until it is used; after use the page says whether they can sign in.
VARIABLES
  adminOff,  \* reason 1: an admin switched it off
  needsPw,   \* reason 2: needs a new password
  worked,    \* the person could sign in when the link was sent
  link,      \* "none", "open", "used", "dead"
  page       \* what the reset page said: "", "saved, sign in", "saved, but an admin switched this account off"
vars == <<adminOff, needsPw, worked, link, page>>
TypeOK == /\ adminOff \in BOOLEAN /\ needsPw \in BOOLEAN /\ worked \in BOOLEAN /\ link \in {"none", "open", "used", "dead"}
          /\ page \in {"", "saved, sign in", "saved, but an admin switched this account off"}
Init == adminOff \in BOOLEAN /\ needsPw \in BOOLEAN /\ worked = FALSE /\ link = "none" /\ page = ""
On == ~adminOff /\ ~needsPw

TheAdminSendsAResetLink == link \in {"none", "dead"} /\ link' = "open" /\ worked' = (On \/ worked) /\ needsPw' = (needsPw \/ ~Fixed) /\ page' = "" /\ UNCHANGED adminOff
TheyUseTheLink == link = "open" /\ link' = "used" /\ needsPw' = FALSE /\ UNCHANGED <<adminOff, worked>>
  /\ page' = (IF Fixed /\ adminOff THEN "saved, but an admin switched this account off" ELSE "saved, sign in")
TheLinkRunsOutOrIsCancelled == link = "open" /\ link' = "dead" /\ UNCHANGED <<adminOff, needsPw, worked, page>>
TheAdminSwitchesThemOff == ~adminOff /\ adminOff' = TRUE /\ page' = "" /\ UNCHANGED <<needsPw, worked, link>>
TheAdminSwitchesThemOn == adminOff /\ adminOff' = FALSE /\ page' = "" /\ UNCHANGED <<needsPw, worked, link>>
Next == TheAdminSendsAResetLink \/ TheyUseTheLink \/ TheLinkRunsOutOrIsCancelled \/ TheAdminSwitchesThemOff \/ TheAdminSwitchesThemOn
Spec == Init /\ [][Next]_vars

\* A reset link never switches on an account an admin switched off.
AResetNeverUndoesAnAdminsSwitchOff == [][TheyUseTheLink => adminOff' = adminOff]_vars
\* Sending a link that is never used never locks out someone who could sign in.
AnUnusedLinkLocksNobodyOut == (worked /\ link \in {"open", "dead"} /\ ~adminOff) => On
\* The reset page only says "sign in" when they can.
TheResetPageTellsTheTruth == page = "saved, sign in" => On
====
