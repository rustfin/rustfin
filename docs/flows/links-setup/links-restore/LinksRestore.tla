\* TLA+ model of open links during a restore.
---- MODULE LinksRestore ----
\* A backup taken while an invite was open, then a restore while someone may be joining; the server can crash in between.
CONSTANT Fixed
\* FALSE, the plan: says every restore cancels open links, not when. The backup is put in place first, links are cancelled
\*   after, and the server keeps answering. TRUE: the server stops answering and finishes what it started; links are
\*   cancelled and everyone signed out in the copy, which then goes live in one step; the restore names lost accounts.
VARIABLES
  server,   \* "before", "backup in place, links not cancelled yet", "restored"
  link,     \* in the live data: "open", "used", "cancelled"
  joined,   \* the invited person's account is in the live data
  request,  \* "none", "checked" (server said the link is fine, account not saved yet), "refused"
  lost,     \* the person joined before the restore and the restored data doesn't have them
  told,     \* the restore named them to the admin
  late      \* an account was made from a link the restore had cancelled
vars == <<server, link, joined, request, lost, told, late>>
TypeOK == /\ server \in {"before", "backup in place, links not cancelled yet", "restored"} /\ link \in {"open", "used", "cancelled"} /\ joined \in BOOLEAN
          /\ request \in {"none", "checked", "refused"} /\ lost \in BOOLEAN /\ told \in BOOLEAN /\ late \in BOOLEAN
Init == server = "before" /\ link = "open" /\ joined = FALSE /\ request = "none" /\ lost = FALSE /\ told = FALSE /\ late = FALSE

TheyPressJoin == request \in {"none", "refused"} /\ link = "open" /\ ~joined /\ request' = "checked" /\ UNCHANGED <<server, link, joined, lost, told, late>>
TheyTryADeadLink == request = "none" /\ link # "open" /\ ~joined /\ request' = "refused" /\ UNCHANGED <<server, link, joined, lost, told, late>>
TheirAccountIsSaved == request = "checked" /\ request' = "none" /\ joined' = TRUE /\ link' = (IF link = "open" THEN "used" ELSE link) /\ late' = (link = "cancelled") /\ UNCHANGED <<server, lost, told>>
TheAdminCancels == server = "before" /\ link = "open" /\ request # "checked" /\ link' = "cancelled" /\ UNCHANGED <<server, joined, request, lost, told, late>>
TheBackupGoesInPlace == server = "before" /\ (Fixed => request # "checked") /\ joined' = FALSE /\ lost' = joined /\ request' = (IF request = "refused" THEN "none" ELSE request) /\ UNCHANGED late
  /\ (IF Fixed THEN server' = "restored" /\ link' = "cancelled" /\ told' = joined ELSE server' = "backup in place, links not cancelled yet" /\ link' = "open" /\ told' = FALSE)
TheRestoreCancelsOpenLinks == server = "backup in place, links not cancelled yet" /\ server' = "restored" /\ link' = (IF link = "open" THEN "cancelled" ELSE link) /\ UNCHANGED <<joined, request, lost, told, late>>
TheServerCrashesAndStartsAgain == server = "backup in place, links not cancelled yet" /\ server' = "restored" /\ request' = "none" /\ UNCHANGED <<link, joined, lost, told, late>>
Done == server = "restored" /\ (joined \/ request = "refused") /\ UNCHANGED vars
Next == TheyPressJoin \/ TheyTryADeadLink \/ TheirAccountIsSaved \/ TheAdminCancels \/ TheBackupGoesInPlace \/ TheRestoreCancelsOpenLinks \/ TheServerCrashesAndStartsAgain \/ Done
Spec == Init /\ [][Next]_vars

\* After a restore, no link from before it works.
NoOldLinkWorksAfterARestore == server = "restored" => link # "open"
\* Nobody gets an account from a link the restore cancelled.
NobodyJoinsThroughACancelledLink == ~late
\* When a restore drops someone who joined after the backup, the admin is told who.
TheAdminHearsWhoIsGone == (server = "restored" /\ lost) => told
====
