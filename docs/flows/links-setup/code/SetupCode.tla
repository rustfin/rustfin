\* TLA+ model of the setup code across restarts and the command.
---- MODULE SetupCode ----
\* One owner, one new server: the setup code on the console, the command, restarts, and typing the code.
EXTENDS Naturals
CONSTANT Fixed
\* FALSE, the plan: the console shows the code "at first start"; nothing says whether a restart or the command makes a
\*   new code or repeats the old one, so both can happen.
\* TRUE: one code, kept until setup is finished; every start prints it while setup is open; the command repeats it.
VARIABLES
  stage,    \* "not started", "waiting", "claimed"
  live,     \* number of the code the server accepts, 0 = none
  console,  \* number of the code on the latest console output, 0 = none
  note,     \* number of the code the owner has in hand, 0 = none
  told,     \* last refusal: "", "wrong code", "already set up"
  again     \* the server has restarted while waiting for setup
vars == <<stage, live, console, note, told, again>>
TypeOK == stage \in {"not started", "waiting", "claimed"} /\ live \in 0..2 /\ console \in 0..2 /\ note \in 0..2
          /\ told \in {"", "wrong code", "already set up"} /\ again \in BOOLEAN
Init == stage = "not started" /\ live = 0 /\ console = 0 /\ note = 0 /\ told = "" /\ again = FALSE
MaybeNew == IF Fixed THEN {live} ELSE {live, 2}

TheServerStartsForTheFirstTime == stage = "not started" /\ stage' = "waiting" /\ live' = 1 /\ console' = 1 /\ UNCHANGED <<note, told, again>>
\* A new container starts with an empty console.
TheServerRestarts == stage = "waiting" /\ live' \in MaybeNew /\ console' = (IF Fixed THEN live' ELSE 0) /\ again' = TRUE /\ UNCHANGED <<stage, note, told>>
YouReadTheConsole == stage = "waiting" /\ console # 0 /\ note' = console /\ told' = "" /\ UNCHANGED <<stage, live, console, again>>
YouRunTheCommand == stage = "waiting" /\ live' \in MaybeNew /\ note' = live' /\ told' = "" /\ UNCHANGED <<stage, console, again>>
YouFinishSetupWithTheCode == stage = "waiting" /\ note # 0 /\ note = live /\ stage' = "claimed" /\ live' = 0 /\ told' = "" /\ UNCHANGED <<console, note, again>>
YourCodeIsRefused == stage = "waiting" /\ note # 0 /\ note # live /\ told' = "wrong code" /\ UNCHANGED <<stage, live, console, note, again>>
YouTryTheCodeOrTheCommandAgain == stage = "claimed" /\ told' = "already set up" /\ UNCHANGED <<stage, live, console, note, again>>
Next == TheServerStartsForTheFirstTime \/ TheServerRestarts \/ YouReadTheConsole \/ YouRunTheCommand
  \/ YouFinishSetupWithTheCode \/ YourCodeIsRefused \/ YouTryTheCodeOrTheCommandAgain
Spec == Init /\ [][Next]_vars

\* A code you were given works until setup is finished.
ACodeYouWereGivenKeepsWorking == (stage = "waiting" /\ note # 0) => note = live
\* A server that is waiting for setup shows its working code on its latest console output.
AWaitingServerShowsItsCode == stage = "waiting" => console = live
\* The code is dead once setup is finished.
TheCodeDiesWithSetup == stage = "claimed" => live = 0
====
