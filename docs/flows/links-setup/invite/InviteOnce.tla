\* TLA+ model of one invite link used once.
---- MODULE InviteOnce ----
\* One invite link, opened in two tabs, by a messenger's preview, cancelled by the admin, running out, with a crash.
EXTENDS Naturals
More(n) == IF n < 2 THEN n + 1 ELSE 2   \* counting past two adds nothing
CONSTANTS CountsOpening, OneStep
\* The plan says links "work once". CountsOpening = TRUE reads that as "opened once"; FALSE as "joined once".
\* OneStep = FALSE: the server checks the link, makes the account, then marks the link used, as three writes. TRUE: one write.
T == {1, 2}
VARIABLES
  link,      \* "open", "used", "cancelled", "expired"
  tab,       \* per tab: "closed", "form", "sent", "checked", "made", "in", "refused", "no answer"
  accounts,  \* accounts made from this one invite; 2 means two or more
  admin      \* what the admin was told after pressing Cancel: "", "cancelled", "already used"
vars == <<link, tab, accounts, admin>>
TypeOK == /\ link \in {"open", "used", "cancelled", "expired"} /\ accounts \in 0..2 /\ admin \in {"", "cancelled", "already used"}
          /\ tab \in [T -> {"closed", "form", "sent", "checked", "made", "in", "refused", "no answer"}]
Init == link = "open" /\ tab = [t \in T |-> "closed"] /\ accounts = 0 /\ admin = ""
AfterOpening == IF CountsOpening THEN "used" ELSE link

AMessengerLoadsAPreview == link = "open" /\ link' = AfterOpening /\ UNCHANGED <<tab, accounts, admin>>
YouOpenTheLink(t) == tab[t] \in {"closed", "no answer"} /\ link = "open" /\ tab' = [tab EXCEPT ![t] = "form"] /\ link' = AfterOpening /\ UNCHANGED <<accounts, admin>>
YouOpenADeadLink(t) == tab[t] \in {"closed", "no answer"} /\ link # "open" /\ tab' = [tab EXCEPT ![t] = "refused"] /\ UNCHANGED <<link, accounts, admin>>
YouPressJoin(t) == tab[t] = "form" /\ tab' = [tab EXCEPT ![t] = "sent"] /\ UNCHANGED <<link, accounts, admin>>
\* When opening counts, an opened form carries its own permission to finish.
MayJoin == link = "open" \/ (CountsOpening /\ link = "used")
TheServerRefuses(t) == tab[t] = "sent" /\ ~MayJoin /\ tab' = [tab EXCEPT ![t] = "refused"] /\ UNCHANGED <<link, accounts, admin>>
TheServerChecksTheLink(t) == ~OneStep /\ tab[t] = "sent" /\ MayJoin /\ tab' = [tab EXCEPT ![t] = "checked"] /\ UNCHANGED <<link, accounts, admin>>
TheServerMakesTheAccount(t) == tab[t] = "checked" /\ accounts' = More(accounts) /\ tab' = [tab EXCEPT ![t] = "made"] /\ UNCHANGED <<link, admin>>
TheServerMarksTheLinkUsed(t) == tab[t] = "made" /\ link' = (IF link = "open" THEN "used" ELSE link) /\ tab' = [tab EXCEPT ![t] = "in"] /\ UNCHANGED <<accounts, admin>>
TheServerJoinsYouInOneStep(t) == OneStep /\ tab[t] = "sent" /\ MayJoin /\ accounts' = More(accounts) /\ link' = "used" /\ tab' = [tab EXCEPT ![t] = "in"] /\ UNCHANGED admin
TheAnswerGetsLost(t) == OneStep /\ tab[t] = "sent" /\ MayJoin /\ accounts' = More(accounts) /\ link' = "used" /\ tab' = [tab EXCEPT ![t] = "no answer"] /\ UNCHANGED admin
TheServerCrashes == /\ \E t \in T : tab[t] \in {"sent", "checked", "made"}
  /\ tab' = [t \in T |-> IF tab[t] \in {"sent", "checked", "made"} THEN "no answer" ELSE tab[t]] /\ UNCHANGED <<link, accounts, admin>>
TheAdminCancels == admin = "" /\ link # "expired" /\ admin' = (IF link = "open" THEN "cancelled" ELSE "already used") /\ link' = (IF link = "open" THEN "cancelled" ELSE link) /\ UNCHANGED <<tab, accounts>>
TheLinkRunsOut == link = "open" /\ link' = "expired" /\ UNCHANGED <<tab, accounts, admin>>
Done == (\A t \in T : tab[t] \in {"in", "refused"}) /\ UNCHANGED vars
Next == AMessengerLoadsAPreview \/ (\E t \in T : YouOpenTheLink(t)) \/ (\E t \in T : YouOpenADeadLink(t)) \/ (\E t \in T : YouPressJoin(t))
  \/ (\E t \in T : TheServerRefuses(t)) \/ (\E t \in T : TheServerChecksTheLink(t)) \/ (\E t \in T : TheServerMakesTheAccount(t))
  \/ (\E t \in T : TheServerMarksTheLinkUsed(t)) \/ (\E t \in T : TheServerJoinsYouInOneStep(t)) \/ (\E t \in T : TheAnswerGetsLost(t))
  \/ TheServerCrashes \/ TheAdminCancels \/ TheLinkRunsOut \/ Done
Spec == Init /\ [][Next]_vars

\* One invite makes one account at most.
OneInviteOneAccount == accounts <= 1
\* Only opening or previewing a link never uses it up: a used link means someone joined.
OpeningNeverUsesItUp == link = "used" => accounts >= 1
\* When the admin is told "cancelled", nobody joined and nobody will.
CancelledMeansNobodyJoined == admin = "cancelled" => accounts = 0
====
