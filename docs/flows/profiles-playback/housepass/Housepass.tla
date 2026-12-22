\* TLA+ model of changing the household password.
---- MODULE Housepass ----
\* A babysitter was given the household password. An admin changes it later. An older backup may be restored.
CONSTANT Fixed
\* FALSE, the plan: says nothing about changing the household password. The access record covers a user's changed password,
\*   but a household is never described as something that has a password, so it is not covered.
\* TRUE: a household's password follows a user's password rules: (1) changing it signs out every device that was opened with it, in the
\*   same write; (2) it is in the access record, so after a restore it needs a new password before anyone can sign in with it.
VARIABLES pw,      \* the household password that works now: "old", "new", "none" (needs a new one)
          sitter,  \* the babysitter's phone: "signed out", "in"
          changed, \* an admin has changed the password
          restored
vars == <<pw, sitter, changed, restored>>
TypeOK == pw \in {"old", "new", "none"} /\ sitter \in {"signed out", "in"} /\ changed \in BOOLEAN /\ restored \in BOOLEAN
Init == pw = "old" /\ sitter = "signed out" /\ changed = FALSE /\ restored = FALSE

TheSitterSignsInWithTheOldPassword == sitter = "signed out" /\ pw = "old" /\ sitter' = "in" /\ UNCHANGED <<pw, changed, restored>>
TheSitterSignsOut == sitter = "in" /\ sitter' = "signed out" /\ UNCHANGED <<pw, changed, restored>>
TheAdminChangesTheHouseholdPassword == pw = "old" /\ pw' = "new" /\ changed' = TRUE /\ restored' = FALSE
  /\ sitter' = (IF Fixed THEN "signed out" ELSE sitter)
AnOlderBackupIsRestored == ~restored /\ restored' = TRUE /\ sitter' = "signed out" /\ UNCHANGED changed
  /\ pw' = (IF changed /\ Fixed THEN "none" ELSE "old")
TheAdminSetsANewOne == pw = "none" /\ pw' = "new" /\ UNCHANGED <<sitter, changed, restored>>
Settled == pw = "new" /\ restored /\ sitter = "signed out" /\ UNCHANGED vars \* a correct end
Next == TheSitterSignsInWithTheOldPassword \/ TheSitterSignsOut \/ TheAdminChangesTheHouseholdPassword
  \/ AnOlderBackupIsRestored \/ TheAdminSetsANewOne \/ Settled
Spec == Init /\ [][Next]_vars

\* Changing the household password puts out everyone who only knew the old one.
TheChangePutsTheSitterOut == ~(changed /\ ~restored /\ sitter = "in")
\* The old household password stays dead after an older backup is restored.
TheOldPasswordStaysDead == ~(changed /\ restored /\ sitter = "in")
====
