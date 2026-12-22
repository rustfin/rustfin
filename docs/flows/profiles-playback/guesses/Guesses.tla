\* TLA+ model of counting wrong PINs.
---- MODULE Guesses ----
EXTENDS Naturals
\* A child guesses a grown-up's PIN on a locked device. Two wrong tries are free here (the real number is 5), then a wait.
CONSTANT Fixed
\* FALSE, the plan's "PIN rate limiting" built in the obvious way: wrong tries counted per device sign-in, and a wait blocks the password too.
\* TRUE: wrong tries counted per profile, kept in the database; the password is never held up by wrong PINs.
Free == 2
VARIABLES device, \* "locked", "picker"
          seen,   \* wrong tries the server counts
          truth,  \* wrong tries really made since a grown-up last got in or a wait was served
          waiting
vars == <<device, seen, truth, waiting>>
TypeOK == device \in {"locked", "picker"} /\ seen \in 0..Free /\ truth \in 0..(Free + 1) /\ waiting \in BOOLEAN
Init == device = "locked" /\ seen = 0 /\ truth = 0 /\ waiting = FALSE

TheChildGuessesWrong ==
  /\ device = "locked" /\ ~waiting /\ truth <= Free
  /\ seen' = seen + 1 /\ truth' = truth + 1 /\ waiting' = (seen + 1 >= Free) /\ UNCHANGED device
\* Household password, Sam again: the same screen with a new sign-in. A second device does the same.
TheChildSignsOutAndBackInOrTriesAnotherDevice ==
  /\ device = "locked" /\ seen > 0
  /\ IF Fixed THEN UNCHANGED <<seen, waiting>> ELSE seen' = 0 /\ waiting' = FALSE
  /\ UNCHANGED <<device, truth>>
TheWaitEnds == waiting /\ waiting' = FALSE /\ seen' = 0 /\ truth' = 0 /\ UNCHANGED device
AGrownUpTypesThePin == device = "locked" /\ ~waiting /\ device' = "picker" /\ seen' = 0 /\ truth' = 0 /\ waiting' = FALSE
AGrownUpTypesThePassword == device = "locked" /\ (Fixed \/ ~waiting) /\ device' = "picker" /\ seen' = 0 /\ truth' = 0 /\ waiting' = FALSE
SamIsPicked == device = "picker" /\ device' = "locked" /\ UNCHANGED <<seen, truth, waiting>>
Next == TheChildGuessesWrong \/ TheChildSignsOutAndBackInOrTriesAnotherDevice \/ TheWaitEnds
  \/ AGrownUpTypesThePin \/ AGrownUpTypesThePassword \/ SamIsPicked
Spec == Init /\ [][Next]_vars

\* Nobody gets more than the free number of guesses without waiting.
NoExtraGuesses == truth <= Free
\* A child's wrong guesses never keep a grown-up who knows their password out.
ThePasswordAlwaysGetsIn == device = "locked" => ENABLED AGrownUpTypesThePassword
====
