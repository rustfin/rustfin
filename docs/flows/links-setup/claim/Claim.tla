\* TLA+ model of two browsers finishing setup at once.
---- MODULE Claim ----
\* Two browsers, both with the right setup code, finish setup at about the same time; the server can crash.
EXTENDS Naturals, FiniteSets
CONSTANT Fixed
\* FALSE, the plan: "single-use" and "closes once the first admin exists", with no word on doing it as one step, so
\*   the server checks the code, makes the admin, then closes setup. TRUE: all three are one all-or-nothing write.
B == {"left", "right"}
VARIABLES
  page,    \* what each browser shows
  busy,    \* how far the server got with that browser's request
  admins,  \* whose admin account exists
  open     \* the setup page and the code still work
vars == <<page, busy, admins, open>>
TypeOK == /\ page \in [B -> {"form", "sending", "you are the admin", "already set up", "no answer"}]
          /\ busy \in [B -> {"", "code checked", "admin made", "finished"}] /\ admins \subseteq B /\ open \in BOOLEAN
Init == page = [b \in B |-> "form"] /\ busy = [b \in B |-> ""] /\ admins = {} /\ open = TRUE

YouPressFinish(b) == page[b] = "form" /\ page' = [page EXCEPT ![b] = "sending"] /\ UNCHANGED <<busy, admins, open>>
TheServerSaysAlreadySetUp(b) == page[b] = "sending" /\ busy[b] = "" /\ ~open /\ page' = [page EXCEPT ![b] = "already set up"] /\ UNCHANGED <<busy, admins, open>>
TheServerChecksTheCode(b) == ~Fixed /\ page[b] = "sending" /\ busy[b] = "" /\ open /\ busy' = [busy EXCEPT ![b] = "code checked"] /\ UNCHANGED <<page, admins, open>>
TheServerMakesTheAdmin(b) == ~Fixed /\ busy[b] = "code checked" /\ admins' = admins \cup {b} /\ busy' = [busy EXCEPT ![b] = "admin made"] /\ UNCHANGED <<page, open>>
TheServerClosesSetup(b) == ~Fixed /\ busy[b] = "admin made" /\ open' = FALSE /\ busy' = [busy EXCEPT ![b] = "finished"] /\ UNCHANGED <<page, admins>>
TheServerDoesItInOneStep(b) == Fixed /\ page[b] = "sending" /\ busy[b] = "" /\ open /\ open' = FALSE /\ admins' = admins \cup {b}
  /\ busy' = [busy EXCEPT ![b] = "finished"] /\ UNCHANGED page
TheAnswerArrives(b) == busy[b] = "finished" /\ busy' = [busy EXCEPT ![b] = ""] /\ page' = [page EXCEPT ![b] = "you are the admin"] /\ UNCHANGED <<admins, open>>
TheServerCrashesAndStartsAgain == /\ \E b \in B : page[b] = "sending"
  /\ page' = [b \in B |-> IF page[b] = "sending" THEN "no answer" ELSE page[b]] /\ busy' = [b \in B |-> ""] /\ UNCHANGED <<admins, open>>
YouReload(b) == page[b] = "no answer" /\ page' = [page EXCEPT ![b] = IF open THEN "form" ELSE "already set up"] /\ UNCHANGED <<busy, admins, open>>
Done == (\A b \in B : page[b] \in {"you are the admin", "already set up"}) /\ UNCHANGED vars
Next == (\E b \in B : YouPressFinish(b)) \/ (\E b \in B : TheServerSaysAlreadySetUp(b)) \/ (\E b \in B : TheServerChecksTheCode(b))
  \/ (\E b \in B : TheServerMakesTheAdmin(b)) \/ (\E b \in B : TheServerClosesSetup(b)) \/ (\E b \in B : TheServerDoesItInOneStep(b))
  \/ (\E b \in B : TheAnswerArrives(b)) \/ TheServerCrashesAndStartsAgain \/ (\E b \in B : YouReload(b)) \/ Done
Spec == Init /\ [][Next]_vars

\* Setup makes one first admin, never two.
OnlyOneFirstAdmin == Cardinality(admins) <= 1
\* Once an admin exists, the setup page stays closed, also after a crash.
SetupClosesOnceAnAdminExists == (admins # {} /\ \A b \in B : busy[b] = "") => ~open
\* A browser that says "you are the admin" is telling the truth.
TheAnswerIsTrue == \A b \in B : page[b] = "you are the admin" => b \in admins
\* Setup never closes without an admin.
SetupNeverClosesWithoutAnAdmin == ~open => admins # {}
====
