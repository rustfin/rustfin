\* TLA+ model of writing the access record to the database, file and copy.
---- MODULE RecordWrite ----
\* One admin change (Sam switched off, or on again) is saved in three places: the database, this machine's
\* access record, and the copy beside the backups. The power can go at any moment. Every backup has Sam ON.
CONSTANTS
  First,     \* "database" or "record": which is written first. The plan does not say.
  CatchUp    \* TRUE: whenever the server starts, retries, or is about to restore, it rewrites the record and copy from the database.
VARIABLES
  db, rec, copy,   \* does each say Sam is "on" or "off"
  saw,             \* what the admin last saw: "on" / "off", or "unsure" when the power went before "Done"
  told,            \* the dashboard was saying "the copy beside your backups is behind"
  doing,           \* "nothing", or the change being saved, <<new value, places written>>
  power, folder,   \* server running; the backups folder reachable
  sam              \* after a restore: "not restored", or "on" / "off" and which record was used
vars == <<db, rec, copy, saw, told, doing, power, folder, sam>>
V == {"on", "off"}
Idle == <<"none", 0>>
NotYet == <<"not restored", "">>
TypeOK == /\ db \in V \cup {"damaged"} /\ rec \in V /\ copy \in V /\ saw \in V \cup {"unsure"} /\ told \in BOOLEAN /\ power \in BOOLEAN /\ folder \in BOOLEAN
          /\ doing \in {Idle} \cup (V \X {0, 1, 2}) /\ sam \in {NotYet} \cup (V \X {"here", "elsewhere"})
Init == db = "on" /\ rec = "on" /\ copy = "on" /\ saw = "on" /\ told = FALSE /\ doing = Idle /\ power = TRUE /\ folder = TRUE /\ sam = NotYet
Live == sam = NotYet

TheAdminClicks == \E v \in V : Live /\ power /\ doing = Idle /\ v # db /\ doing' = <<v, 0>> /\ UNCHANGED <<db, rec, copy, saw, power, folder, sam, told>>
TheFirstPlaceIsWritten ==
  /\ doing # Idle /\ doing[2] = 0 /\ doing' = <<doing[1], 1>>
  /\ IF First = "database" THEN db' = doing[1] /\ UNCHANGED rec ELSE rec' = doing[1] /\ UNCHANGED db
  /\ UNCHANGED <<copy, saw, power, folder, sam, told>>
TheSecondPlaceIsWritten ==
  /\ doing # Idle /\ doing[2] = 1 /\ doing' = <<doing[1], 2>>
  /\ IF First = "database" THEN rec' = doing[1] /\ UNCHANGED db ELSE db' = doing[1] /\ UNCHANGED rec
  /\ UNCHANGED <<copy, saw, power, folder, sam, told>>
TheAdminSeesItIsDone ==
  /\ doing # Idle /\ doing[2] = 2 /\ doing' = Idle /\ saw' = doing[1]
  /\ copy' = (IF folder THEN rec ELSE copy) /\ told' = (CatchUp /\ copy' # db) /\ UNCHANGED <<db, rec, power, folder, sam>>
ThePowerGoes ==
  /\ Live /\ power /\ power' = FALSE /\ doing' = Idle /\ saw' = (IF doing = Idle THEN saw ELSE "unsure")
  /\ UNCHANGED <<db, rec, copy, folder, sam, told>>
TheDatabaseTurnsOutDamaged == Live /\ ~power /\ db # "damaged" /\ db' = "damaged" /\ UNCHANGED <<rec, copy, saw, doing, power, folder, sam, told>>
TheServerStartsAgain ==
  /\ Live /\ ~power /\ db # "damaged" /\ power' = TRUE /\ saw' = db
  /\ rec' = (IF CatchUp THEN db ELSE rec) /\ copy' = (IF CatchUp /\ folder THEN db ELSE copy)
  /\ told' = (CatchUp /\ copy' # db) /\ UNCHANGED <<db, doing, folder, sam>>
TheBackupsFolderGoesAway == Live /\ doing = Idle /\ folder /\ folder' = FALSE /\ UNCHANGED <<db, rec, copy, saw, doing, power, sam, told>>
TheBackupsFolderComesBack ==
  /\ Live /\ doing = Idle /\ ~folder /\ folder' = TRUE /\ copy' = (IF CatchUp /\ power THEN rec ELSE copy)
  /\ told' = (told /\ copy' # rec) /\ UNCHANGED <<db, rec, saw, doing, power, sam>>
\* On this machine. With CatchUp the record is first brought up to date from the database being replaced.
ABackupIsRestoredHere ==
  /\ Live /\ doing = Idle /\ sam' = <<IF CatchUp /\ db # "damaged" THEN db ELSE rec, "here">> /\ UNCHANGED <<db, rec, copy, saw, doing, power, folder, told>>
\* This machine is lost. The admin is shown the copy's date and says nothing was revoked since.
ABackupIsRestoredOnANewMachine ==
  /\ Live /\ doing = Idle /\ sam' = <<copy, "elsewhere">> /\ UNCHANGED <<db, rec, copy, saw, doing, power, folder, told>>
Done == ~Live /\ UNCHANGED vars

Next == TheAdminClicks \/ TheFirstPlaceIsWritten \/ TheSecondPlaceIsWritten \/ TheAdminSeesItIsDone \/ ThePowerGoes \/ TheDatabaseTurnsOutDamaged
  \/ TheServerStartsAgain \/ TheBackupsFolderGoesAway \/ TheBackupsFolderComesBack \/ ABackupIsRestoredHere
  \/ ABackupIsRestoredOnANewMachine \/ Done
Spec == Init /\ [][Next]_vars

\* Once the admin has seen Sam switched off, a restore on this machine never switches Sam back on.
SwitchedOffStaysOffHere == ~(sam = <<"on", "here">> /\ saw = "off")
\* If the admin has seen Sam on, a restore on this machine does not leave him off.
ARestoreHereMatchesTheScreen == ~(sam = <<"off", "here">> /\ saw = "on")
\* While the server runs, the copy beside the backups is never behind without the dashboard saying so.
ABehindCopyIsAnnounced == (Live /\ power /\ doing = Idle /\ copy # db) => told
\* On a new machine Sam comes back only if the dashboard had been saying that the copy was behind.
SwitchedOffStaysOffElsewhere == ~(sam = <<"on", "elsewhere">> /\ saw = "off" /\ ~told)
====
