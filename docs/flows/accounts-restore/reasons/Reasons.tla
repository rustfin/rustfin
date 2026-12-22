\* TLA+ model of switch-off reasons and a sign-in that takes a moment.
---- MODULE Reasons ----
\* One account, its three switch-off reasons, and a sign-in that takes a moment (Argon2 is slow on purpose).
EXTENDS FiniteSets
CONSTANT Recheck  \* FALSE: the plan as written. TRUE: reasons and password are checked again when the sign-in is saved.
VARIABLES
  reasons,  \* why the account is off; it is on only when this is empty
  link,     \* an unused reset link is out
  trying,   \* "no", "checked" (password was right a moment ago), "outdated" (something changed since)
  session   \* "none", "ok", "outdated" (opened by a sign-in that should no longer count)
vars == <<reasons, link, trying, session>>
Why == {"admin", "password", "review"}
On == reasons = {}

TypeOK == reasons \subseteq Why /\ link \in BOOLEAN /\ trying \in {"no","checked","outdated"} /\ session \in {"none","ok","outdated"}
Init == reasons = {} /\ link = FALSE /\ trying = "no" /\ session = "none"

Outdate == trying' = IF trying = "checked" THEN "outdated" ELSE trying
Off(r) == r \notin reasons /\ reasons' = reasons \cup {r} /\ session' = "none" /\ Outdate

TheAdminSwitchesItOff == Off("admin") /\ UNCHANGED link
TheAdminSwitchesItOn == "admin" \in reasons /\ reasons' = reasons \ {"admin"} /\ UNCHANGED <<link, trying, session>>
ANewPasswordIsRequired == Off("password") /\ link' = TRUE
TheLinkDies == link /\ link' = FALSE /\ UNCHANGED <<reasons, trying, session>>
TheAdminSendsAnotherLink == "password" \in reasons /\ ~link /\ link' = TRUE /\ UNCHANGED <<reasons, trying, session>>
ThePersonSetsANewPassword == link /\ link' = FALSE /\ reasons' = reasons \ {"password"} /\ session' = "none" /\ Outdate
ARestoreNeedsReview == Off("review") /\ link' = FALSE
TheAdminApprovesTheReview == "review" \in reasons /\ reasons' = reasons \ {"review"} /\ UNCHANGED <<link, trying, session>>

ThePasswordIsRight == On /\ trying = "no" /\ session = "none" /\ trying' = "checked" /\ UNCHANGED <<reasons, link, session>>
TheSignInIsSaved ==
  /\ trying # "no" /\ trying' = "no"
  /\ IF Recheck /\ (~On \/ trying = "outdated") THEN UNCHANGED session
     ELSE session' = IF trying = "outdated" THEN "outdated" ELSE "ok"
  /\ UNCHANGED <<reasons, link>>
SomeoneOpensItFromThePicker == On /\ session = "none" /\ trying = "no" /\ session' = "ok" /\ UNCHANGED <<reasons, link, trying>>
ThePersonSignsOut == session # "none" /\ session' = "none" /\ UNCHANGED <<reasons, link, trying>>

Next == TheAdminSwitchesItOff \/ TheAdminSwitchesItOn \/ ANewPasswordIsRequired \/ TheLinkDies \/ TheAdminSendsAnotherLink
  \/ ThePersonSetsANewPassword \/ ARestoreNeedsReview \/ TheAdminApprovesTheReview \/ ThePasswordIsRight
  \/ TheSignInIsSaved \/ SomeoneOpensItFromThePicker \/ ThePersonSignsOut
Spec == Init /\ [][Next]_vars

\* A switched-off account is never signed in, directly or through the picker, whichever reasons are left.
OffMeansSignedOut == ~On => session = "none"
\* Clearing one reason never lets anyone in while another reason remains.
OneReasonLeftKeepsItOff == [][reasons' # {} => (session' = "none" \/ session' = session)]_vars
\* A sign-in that was under way when the account was switched off, reset or restored does not count.
AnOutdatedSignInNeverCounts == session # "outdated"
====
