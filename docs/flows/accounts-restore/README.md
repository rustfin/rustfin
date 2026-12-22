# Accounts, backup and restore

How to read and run these: [flows](../README.md). The [spec](https://github.com/rustfin/rustfin/issues/11) wins over a model.

## Differences from the spec

| Model | The model | The spec |
|---|---|---|
| `which-record` | The chart has a box "Sam and the key are back" for restore case 2 | Every API key is revoked in cases 2 and 3. The model's code revokes it too (`key` is false on that path); only the chart's wording says otherwise |
| `which-record` | No warning when the copy is newer than this server's data | A copy with a higher change number is kept and a warning shows both dates |
| `record-write` | The database is always written first, so the record file is never ahead of it | A record file ahead of the database is applied again at start. Unchecked |
| `record-write` | Both write orders are settings; `catchup-record-first.cfg` also holds | The record is a database table, written with the change |
| `credentials` | With no record, Dad (the admin) only needs a new password | Case 3 also puts admins on the review list; `recover-admin` clears every reason |

## Sign-in and switch-off: `reasons`

One account with three switch-off reasons (by an admin, needs a new password, waiting on restore review) and a sign-in that takes a moment because password hashing is slow. The fix: check reasons and password again when the sign-in is saved.

![reasons](reasons/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A switched-off account is never signed in | breaks | holds |
| A sign-in under way during a switch-off, reset or restore does not count | breaks | holds |
| Clearing one reason never lets anyone in while another remains | breaks | holds |

## Household sign-in: `household`

A device on the household sign-in, watching as Sam. The fix: switching the household off also ends sessions opened through it.

![household](household/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| Nobody is inside a switched-off profile | holds | holds |
| A switched-off household sign-in keeps no device watching | breaks | holds |

## Last admin: `last-admin`

Two admins with late clicks, a restore, and the recovery command. The fix: check for a working admin as the change is saved, and make the recovery command clear whatever is in the way.

![last-admin](last-admin/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| Clicks never leave the server without a working admin | breaks | holds |
| The recovery command always gives a working admin | breaks | holds |

## Writing the access record: `record-write`

One change saved to the database, the record file and the copy beside the backups, with power cuts, an unreachable folder and a damaged database. The fix: rewrite record and copy from the database at start, on retry and before a restore.

![record-write](record-write/fixed.svg)

The chart merges "Sam off" and "Sam on again", which act the same.

| Rule | As first planned | With the fix |
|---|---|---|
| After the admin saw "Done", a restore on this machine never switches Sam back on | breaks | holds |
| A restore on this machine does not leave Sam off if the admin saw him on | breaks | holds |
| The copy is never behind without the dashboard saying so | breaks | holds |
| On a new machine, Sam comes back only if that warning was up | breaks | holds |

## Which record a restore uses: `which-record`

The three restore cases across two machines, another server using the same backups folder, and a replaced machine switched on again.

![which-record](which-record/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| Someone switched off never comes back without the admin seeing the record's date | breaks | holds |
| A revoked API key never works again without the same | breaks | holds |
| Another server never destroys this server's copy | breaks | holds |
| An old machine never replaces a newer copy | breaks | holds |

## One backup, then another: `restore-twice`

One person or API key, two backups, restores in any order. The fix: a restore never changes what the record already knows.

![restore-twice](restore-twice/fixed.svg)

| Rule | Draft, unknown means off | Draft, unknown means on | With the fix |
|---|---|---|---|
| Removed people and revoked keys stay off after any number of restores | holds | breaks | holds |
| People never removed are not switched off by two restores | breaks | breaks | holds |

## Reused numbers: `reused-number`

SQLite can give a removed person's row number to the next new person. The fix: random IDs that are never reused.

![reused-number](reused-number/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| What happens to Ben never brings Ana back | breaks | holds |
| Someone never removed stays on | holds | holds |

## Rights taken away: `narrowed`

Libraries and the admin role taken away, maybe given back, then a restore. The fix: the record holds what a person may do now, the role included.

![narrowed](narrowed/fixed.svg)

| Rule | Draft, current library access only | Draft, list of removals | With the fix |
|---|---|---|---|
| After a restore nobody may do more than just before it | breaks | breaks | holds |
| Something taken away and given back is not lost | holds | breaks | holds |

## Changed passwords and PINs: `credentials`

A password or PIN changed after the backup, for an admin (`*-dad.cfg`) and a regular person (`*-mum.cfg`).

Admin:

![credentials, admin](credentials/fixed-dad.svg)

Regular person:

![credentials, regular](credentials/fixed-mum.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A changed PIN never opens the profile again | breaks | holds |
| A profile that had a PIN is never left open to anyone (checked only when a record is found) | breaks (regular) | holds |
| When no admin can sign in, the owner is told what to run | breaks (admin) | holds |

## The steps of a restore: `halfway`

Power cuts at any point while a second admin removes someone. The fix: unpack and check beside the live data, mark it ready, stop answering, apply the record, swap, open.

![halfway](halfway/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| Nobody reaches a half-restored server | breaks | holds |
| A failed restore changes nothing | breaks | holds |
| An access change made while a restore runs still holds | holds | holds |

## Unchecked

The models take these as given, so each needs a real test.

- Every API key is revoked in cases 2 and 3 (`which-record` sets it; no rule tests it beyond "never silently").
- A restore that is not confirmed is treated as case 3, and case 3 switches everyone off.
- A machine holding another server's record goes to case 2 or 3.
- A changed password needs a reset link; open links and video passes end.
- An old machine switched on with old data, with the copy gone, cannot know. The date on the confirm step is the only help.
