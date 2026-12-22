\* TLA+ model of two reset links and a password changed another way.
---- MODULE TwoLinks ----
\* One person, Mum, with two reset links out, who may also change her password herself. An old device is still signed in.
CONSTANT Fixed
\* FALSE, the plan: links work once, expire and can be cancelled; nothing about a second link, about links left over after
\*   a password change, or about other devices. TRUE: a new link cancels the older one; any new password (link, settings,
\*   recovery command) cancels every open reset link for that person and signs out their other devices and video passes.
VARIABLES
  link1, link2,  \* "none", "open", "used", "dead"
  password,      \* "old", "new"
  leftover,      \* open links that were made before the latest password change
  changedBack,   \* a leftover link changed a newer password
  oldDevice      \* a device signed in with the old password is still signed in
vars == <<link1, link2, password, leftover, changedBack, oldDevice>>
S == {"none", "open", "used", "dead"}
TypeOK == link1 \in S /\ link2 \in S /\ password \in {"old", "new"} /\ leftover \subseteq {1, 2} /\ changedBack \in BOOLEAN /\ oldDevice \in BOOLEAN
Init == link1 = "none" /\ link2 = "none" /\ password = "old" /\ leftover = {} /\ changedBack = FALSE /\ oldDevice = TRUE
Kill(l) == IF Fixed /\ l = "open" THEN "dead" ELSE l
OpenOnes(a, b) == (IF a = "open" THEN {1} ELSE {}) \cup (IF b = "open" THEN {2} ELSE {})
NewPassword == password' = "new" /\ oldDevice' = (IF Fixed THEN FALSE ELSE oldDevice) /\ leftover' = OpenOnes(link1', link2')

TheAdminSendsALink == link1 = "none" /\ link1' = "open" /\ UNCHANGED <<link2, password, leftover, changedBack, oldDevice>>
TheAdminSendsASecondLink == link1 # "none" /\ link2 = "none" /\ link2' = "open" /\ link1' = Kill(link1) /\ UNCHANGED <<password, leftover, changedBack, oldDevice>>
TheFirstLinkIsUsed == link1 = "open" /\ link1' = "used" /\ link2' = Kill(link2) /\ changedBack' = (changedBack \/ 1 \in leftover) /\ NewPassword
TheSecondLinkIsUsed == link2 = "open" /\ link2' = "used" /\ link1' = Kill(link1) /\ changedBack' = (changedBack \/ 2 \in leftover) /\ NewPassword
SheChangesItInHerSettings == password = "old" /\ link1' = Kill(link1) /\ link2' = Kill(link2) /\ changedBack' = changedBack /\ NewPassword
ALinkRunsOutOrIsCancelled ==
  /\ \/ link1 = "open" /\ link1' = "dead" /\ link2' = link2 /\ leftover' = leftover \ {1}
     \/ link2 = "open" /\ link2' = "dead" /\ link1' = link1 /\ leftover' = leftover \ {2}
  /\ UNCHANGED <<password, changedBack, oldDevice>>
Done == link1 # "open" /\ link2 # "open" /\ password = "new" /\ UNCHANGED vars
Next == TheAdminSendsALink \/ TheAdminSendsASecondLink \/ TheFirstLinkIsUsed \/ TheSecondLinkIsUsed \/ SheChangesItInHerSettings \/ ALinkRunsOutOrIsCancelled \/ Done
Spec == Init /\ [][Next]_vars

\* A link made before she set a new password can never change that password.
AnOldLinkNeverChangesANewerPassword == ~changedBack
\* Only the newest reset link works.
OnlyOneResetLinkWorks == ~(link1 = "open" /\ link2 = "open")
\* A new password signs out every other device.
ANewPasswordSignsOutOldDevices == password = "new" => ~oldDevice
====
