\* TLA+ model of which access record a restore trusts.
---- MODULE WhichRecord ----
\* Which access record a restore trusts. The server moves between two machines (Old, New). An old backup from
\* before the change always has Sam ON and an API key alive. At one point the admin switches Sam off and revokes the key.
EXTENDS Naturals
CONSTANT Fixed
\* FALSE, the plan: this machine's own record is used without a question whenever its server ID matches; one copy
\*   file beside the backups, whoever writes it.
\* TRUE: the newest matching record of the two is used; its date is always on the "restore this backup?" step; the extra
\*   question is skipped only when this machine's record is the newest and at least as new as the backup; each server's
\*   record and copy has its own file, named by server ID.
VARIABLES
  at,       \* the machine the server runs on
  own,      \* per machine, its own record: "none", "other server", "before" / "after" Sam was switched off
  copy,     \* beside the backups: "none", "before", "after", "overwritten" by another server's
  changed,  \* the admin has switched Sam off and revoked the key
  sam,      \* "on", "off", "review" (waiting on Review restored accounts)
  key,      \* the revoked key works again
  silent,   \* Sam came back on and nobody was shown how old the record was
  known,    \* Sam came back on after the admin saw the date and went ahead; the story ends there
  last      \* what happened last, for the chart
vars == <<at, own, copy, changed, sam, key, silent, known, last>>
M == {"Old", "New"}
R == {"none", "other server", "before", "after"}
Age(r) == IF r = "after" THEN 2 ELSE IF r = "before" THEN 1 ELSE 0
Newest(a, b) == IF Age(a) >= Age(b) THEN a ELSE b
TypeOK == /\ at \in M /\ own \in [M -> R] /\ copy \in {"none", "before", "after", "overwritten"} /\ changed \in BOOLEAN
          /\ sam \in {"on", "off", "review"} /\ key \in BOOLEAN /\ silent \in BOOLEAN /\ known \in BOOLEAN
          /\ last \in {"start", "change", "auto", "asked", "review"}
Init == /\ at = "Old" /\ own \in {[Old |-> "before", New |-> n] : n \in {"none", "other server"}} /\ copy = "before"
        /\ changed = FALSE /\ sam = "on" /\ key = FALSE /\ silent = FALSE /\ known = FALSE /\ last = "start"

TheAdminSwitchesSamOffAndRevokesTheKey ==
  /\ ~known /\ ~changed /\ sam = "on" /\ changed' = TRUE /\ sam' = "off" /\ last' = "change"
  /\ own' = [own EXCEPT ![at] = "after"] /\ copy' = "after" /\ UNCHANGED <<at, key, silent, known>>
\* A second server (a fresh one being set up, or a neighbour's) uses the same backups folder and writes its own copy.
\* With the fix it writes its own file, so nothing changes for this server.
AnotherServerUsesTheSameFolder ==
  /\ ~known /\ ~Fixed /\ copy \in {"before", "after"} /\ copy' = "overwritten"
  /\ UNCHANGED <<at, own, changed, sam, key, silent, known, last>>
\* The machine that was replaced is switched on again and makes its nightly backup, which also writes the copy.
\* With the fix a server never overwrites a copy that has a higher change number than its own record.
TheOtherMachineRunsItsNightlyBackup == \E m \in M \ {at} :
  /\ ~known /\ sam # "review" /\ Age(own[m]) > 0
  /\ copy' = (IF Fixed /\ copy # "none" /\ Age(own[m]) < Age(copy) THEN copy ELSE own[m])
  /\ UNCHANGED <<at, own, changed, sam, key, silent, known, last>>
TheBackupsAreMovedWithoutTheCopy == ~known /\ copy # "none" /\ copy' = "none" /\ UNCHANGED <<at, own, changed, sam, key, silent, known, last>>

\* What a restore on machine m of a backup from before / after the change can lead to.
Usable == IF copy = "overwritten" THEN "none" ELSE copy
Auto(m, b) == Age(own[m]) > 0 /\ (Fixed => Age(own[m]) >= Age(Usable) /\ Age(own[m]) >= Age(b))
Used(m, b) == IF Fixed THEN Newest(own[m], Usable) ELSE IF Auto(m, b) THEN own[m] ELSE Usable
Sam(m, b) == IF b = "after" \/ Used(m, b) = "after" THEN "off" ELSE "on"
Outcomes(m, b) ==
  IF Auto(m, b)
  THEN {[sam |-> Sam(m, b), key |-> Sam(m, b) = "on" /\ changed, shown |-> Fixed, last |-> "auto"]}
  \* Shown its date, the admin confirms nothing was revoked since; every key is revoked.
  ELSE (IF Age(Used(m, b)) > 0 THEN {[sam |-> Sam(m, b), key |-> FALSE, shown |-> TRUE, last |-> "asked"]} ELSE {})
  \* Missing or not confirmed: everyone off until reviewed; every key is revoked.
    \cup {[sam |-> "review", key |-> FALSE, shown |-> TRUE, last |-> "review"]}
ABackupIsRestored == \E m \in M, b \in {"before", "after"} : \E o \in Outcomes(m, b) :
  /\ ~known /\ sam # "review" /\ (b = "after" => changed)
  /\ at' = m /\ sam' = o.sam /\ key' = (o.key /\ ~o.shown) /\ last' = o.last
  /\ silent' = (changed /\ o.sam = "on" /\ ~o.shown)
  /\ known' = (changed /\ o.sam = "on" /\ o.shown) /\ UNCHANGED changed
  \* The server then writes its record and copy again from what it now holds, under the backup's server ID.
  /\ own' = [own EXCEPT ![m] = IF o.sam = "on" \/ ~changed THEN "before" ELSE "after"]
  /\ copy' = (IF o.sam = "on" \/ ~changed THEN "before" ELSE "after")
TheAdminReviewsSam == sam = "review" /\ sam' = (IF changed THEN "off" ELSE "on") /\ last' = "change" /\ UNCHANGED <<at, own, copy, changed, key, silent, known>>

Done == known /\ UNCHANGED vars
Next == TheAdminSwitchesSamOffAndRevokesTheKey \/ AnotherServerUsesTheSameFolder \/ TheBackupsAreMovedWithoutTheCopy \/ TheOtherMachineRunsItsNightlyBackup
  \/ ABackupIsRestored \/ TheAdminReviewsSam \/ Done
Spec == Init /\ [][Next]_vars

\* Someone switched off never comes back on through a restore without the admin being shown how old the record is.
SamNeverComesBackSilently == ~silent
\* A revoked API key never works again without the admin being shown how old the record is.
TheRevokedKeyStaysDead == ~key
\* Another server using the same backups folder never destroys this server's copy.
TheCopySurvivesOtherServers == copy # "overwritten"
\* While the newest copy is there, an old machine that is switched on again never replaces it with an older one.
ANewerCopyIsNeverReplaced == [][(copy = "after" /\ copy' = "before") => (silent' \/ known')]_vars
====
