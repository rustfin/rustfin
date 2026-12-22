\* TLA+ model of links after their maker or library is gone.
---- MODULE MadeBy ----
\* A link outlives what it was made from: the admin who made it stops being an admin, or its library is deleted.
CONSTANT Fixed, Kinds
\* FALSE, the plan: links end by use, expiry, cancel or a restore; nothing about their maker or their libraries.
\* TRUE: demoting, removing or switching off an admin cancels every open link they made, in the same write; deleting a
\*   library takes it off open invites, and a deleted library's number is never given to a new one.
VARIABLES
  kind,   \* "invite" (with one library ticked), "reset" (a reset link for the owner's account)
  maker,  \* "admin", "no longer an admin"
  link,   \* "open", "used", "cancelled"
  lib,    \* the ticked library: "there", "deleted", "deleted, number taken by a new one"
  result  \* what using the link gave
vars == <<kind, maker, link, lib, result>>
TypeOK == /\ kind \in {"invite", "reset"} /\ maker \in {"admin", "no longer an admin"} /\ link \in {"open", "used", "cancelled"}
          /\ lib \in {"there", "deleted", "deleted, number taken by a new one"} /\ result \in {"", "refused", "sees what was ticked", "sees nothing yet", "sees a library nobody ticked", "owner has a new password"}
Init == kind \in Kinds /\ maker = "admin" /\ link = "open" /\ lib = "there" /\ result = ""

TheMakerStopsBeingAnAdmin == maker = "admin" /\ maker' = "no longer an admin" /\ link' = (IF Fixed /\ link = "open" THEN "cancelled" ELSE link) /\ UNCHANGED <<kind, lib, result>>
TheLibraryIsDeleted == kind = "invite" /\ lib = "there" /\ link = "open" /\ lib' = "deleted" /\ UNCHANGED <<kind, maker, link, result>>
ANewLibraryIsAdded == ~Fixed /\ lib = "deleted" /\ link = "open" /\ lib' = "deleted, number taken by a new one" /\ UNCHANGED <<kind, maker, link, result>>
SomeoneUsesTheLink == link = "open" /\ link' = "used" /\ UNCHANGED <<kind, maker, lib>>
  /\ result' = (IF kind = "reset" THEN "owner has a new password" ELSE CASE lib = "there" -> "sees what was ticked" [] lib = "deleted" -> "sees nothing yet" [] OTHER -> "sees a library nobody ticked")
SomeoneTriesACancelledLink == link = "cancelled" /\ result' = "refused" /\ UNCHANGED <<kind, maker, link, lib>>
Done == link = "used" /\ UNCHANGED vars
Next == TheMakerStopsBeingAnAdmin \/ TheLibraryIsDeleted \/ ANewLibraryIsAdded \/ SomeoneUsesTheLink \/ SomeoneTriesACancelledLink \/ Done
Spec == Init /\ [][Next]_vars

\* A link made by someone who is no longer an admin does not work.
AFormerAdminsLinksAreDead == maker = "no longer an admin" => link # "open"
\* A new person never sees a library the admin did not tick.
OnlyTickedLibraries == result # "sees a library nobody ticked"
====
