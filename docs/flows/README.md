# Flows

Small [TLA+](https://lamport.azurewebsites.net/tla/tla.html) models of the stage 1 rules where order matters: two people at once, a crash halfway, an old backup. Stage 1's pieces 4 to 8 are tested against them.

**The [spec](https://github.com/rustfin/rustfin/issues/11) wins wherever a model differs from it.** Each group page lists the differences.

| Group | Covers | Spec pieces |
|---|---|---|
| [accounts-restore](accounts-restore/README.md) | Switch-off reasons, last admin, the access record, restore | 4, 8 |
| [links-setup](links-setup/README.md) | Setup code, claiming, invite and reset links | 4, 5, 8 |
| [profiles-playback](profiles-playback/README.md) | Households, the kids' lock, PINs, video passes | 6, 7 |

## Reading the results

| Word | Meaning |
|---|---|
| holds | TLC found no way to break the rule in this model |
| breaks | TLC found a way |
| as first planned | The draft rules the models were written against, before the spec. Where the draft said nothing, the model takes a reading a builder could take |
| with the fix | The model with the smallest change that makes the rules hold |
| unchecked | No model tests it: it needs a real test |

"Holds" is not proof about the program. The models are tiny, no model runs all the fixes together, and nothing was replayed against code, which does not exist yet.

A chart is a picture of the fixed model, not a verdict. Steps that stay in the same box are not drawn.

## Running a model

Needs Java and [`tla2tools.jar`](https://github.com/tlaplus/tlaplus/releases) (checked with release 1.7.4, which reports TLC 2.19, on Java 21).

```bash
cd docs/flows/accounts-restore/reasons
java -jar tla2tools.jar -metadir /tmp/tlc -config fixed.cfg Reasons.tla   # no error
java -jar tla2tools.jar -metadir /tmp/tlc -config plan.cfg Reasons.tla    # a rule breaks
```

- Point `-jar` at your copy of the jar. `-metadir` keeps TLC's working files out of the repo.
- TLC stops at the first broken rule. To check one rule, leave only its name on the `INVARIANT` or `PROPERTY` line.

Each model folder holds the model (`.tla`), its settings (`plan*.cfg`, `fixed*.cfg`), the chart (`fixed*.svg`) and `view*.mjs`, the wording used to draw the chart. The charts were drawn by a tool that is not in this repo; TLC does not need the view files.

All names in the models are made up.
