\* TLA+ model of who gets the setup page.
---- MODULE HomeOrOutside ----
\* Who gets the setup page. One visitor, at home or outside, reaching the server one of several ways.
CONSTANTS Fixed, Ways
\* FALSE, the plan: a visitor is "home" when the address left after the trusted-proxy settings is a private one.
\* TRUE: also (1) a forwarded header from an address that is not a trusted proxy means "not sure": refused, with the
\*   setting to add; (2) the server's own network ranges and the owner's home_networks list count as home.
VARIABLES
  who,      \* "home", "outside"
  way,      \* how the request arrives
  answer    \* "", "setup page", "refused: open it at home", "refused: list your proxy", "claimed"
vars == <<who, way, answer>>
AllWays == {"straight", "straight, faked header", "listed proxy", "unlisted proxy", "home internet address", "Tailscale", "hidden address"}
TypeOK == who \in {"home", "outside"} /\ way \in AllWays /\ answer \in {"", "setup page", "refused: open it at home", "refused: list your proxy", "claimed"}
Init == /\ way \in Ways /\ who \in (IF way \in {"home internet address", "Tailscale"} THEN {"home"} ELSE IF way = "straight, faked header" THEN {"outside"} ELSE {"home", "outside"})
        /\ answer = ""
\* What the server believes. "hidden address": a proxy that adds no header (nginx's default) or Docker replacing an
\* IPv6 visitor's address with its own gateway. Nothing in the request gives it away.
Seen == CASE way \in {"straight", "straight, faked header", "listed proxy"} -> who
          [] way = "unlisted proxy" -> IF Fixed THEN "not sure" ELSE "home"
          [] way \in {"home internet address", "Tailscale"} -> IF Fixed THEN "home" ELSE "outside"
          [] way = "hidden address" -> "home"
TheServerAnswers == answer = "" /\ UNCHANGED <<who, way>>
  /\ answer' = (CASE Seen = "home" -> "setup page" [] Seen = "outside" -> "refused: open it at home" [] OTHER -> "refused: list your proxy")
TheOwnerListsTheProxy == who = "home" /\ answer = "refused: list your proxy" /\ way' = "listed proxy" /\ answer' = "" /\ UNCHANGED who
TheOwnerEntersTheCode == who = "home" /\ answer = "setup page" /\ answer' = "claimed" /\ UNCHANGED <<who, way>>
Done == (answer \in {"claimed", "refused: open it at home"} \/ (who = "outside" /\ answer # "")) /\ UNCHANGED vars
Next == TheServerAnswers \/ TheOwnerListsTheProxy \/ TheOwnerEntersTheCode \/ Done
Spec == Init /\ [][Next]_vars

\* Nobody outside the home is shown the setup page.
OutsideNeverSeesTheSetupPage == who = "outside" => answer # "setup page"
\* An owner at home (or on their own Tailscale) is never turned away for good.
TheOwnerAtHomeGetsIn == who = "home" => answer # "refused: open it at home"
\* A stranger outside never claims the server. ASSUMES the code cannot be guessed; the model has no guessing.
AStrangerNeverClaims == who = "outside" => answer # "claimed"
====
