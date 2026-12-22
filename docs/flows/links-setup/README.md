# Setup, invites and reset links

How to read and run these: [flows](../README.md). The [spec](https://github.com/rustfin/rustfin/issues/11) wins over a model.

## Differences from the spec

| Model | The model | The spec |
|---|---|---|
| `home-or-outside` | The machine's default gateway is not treated specially; a hidden address looks like home | The gateway is "not sure", so Docker-hidden visitors are refused, and `rustfin setup-code` opens the page for 15 minutes. Neither is modelled |
| `home-or-outside` | No check of the address the page was opened at | Setup answers only at an IP address, `localhost` or the public address |
| `setup-restore` | No confirm step, cancel or timeout | Setup also reopens on failure, cancel, or 15 minutes without an answer at the confirm step |
| `links-restore` | The admin is told who is lost when the restore is done | The confirm step shows it, as a count only when this machine does not have the names |
| `switch-off` | Two switch-off reasons; no "require a new password" button | Three reasons; "require a new password" switches the account off until one is set |

## Setup code: `code`

One code across restarts and `rustfin setup-code`. The fix: one code until setup is finished, printed at every start.

![code](code/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A code you were given works until setup is finished | breaks | holds |
| A server waiting for setup shows its code on the latest console output | breaks | holds |
| The code is dead once setup is finished | holds | holds |

## Two browsers at once: `claim`

The fix: check the code, save the admin and close setup in one database write.

![claim](claim/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| One first admin, never two | breaks | holds |
| Once an admin exists, setup stays closed, also after a crash | breaks | holds |
| "You are the admin" is true | holds | holds |
| Setup never closes without an admin | holds | holds |

## Restore from the setup page: `setup-restore`

One browser restores while another fills in the new-admin form, and the server may crash.

![setup-restore](setup-restore/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A new admin is never wiped by a restore started elsewhere | breaks | holds |
| A restore that dies halfway leaves an empty server that can still be set up | breaks | holds |
| Setup is closed after a restore | holds | holds |
| When a restore leaves every account off, the page says what to run | breaks | holds |

## Who gets the setup page: `home-or-outside`

![home-or-outside](home-or-outside/fixed.svg)

With a proxy or Docker that hides the visitor's address (`fixed-hidden-address.cfg`):

![home-or-outside, hidden address](home-or-outside/fixed-hidden-address.svg)

| Rule | As first planned | With the fix | With the fix, address hidden |
|---|---|---|---|
| Nobody outside sees the setup page | breaks | holds | **breaks** |
| An owner at home is never turned away for good | breaks | holds | holds |
| A stranger outside never claims the server | unchecked: assumes the code cannot be guessed | unchecked | unchecked |

## Invite used once: `invite`

Two tabs, a messenger preview, cancel, expiry, a crash. The fix: only Join uses the link, in one write with the account.

![invite](invite/fixed.svg)

`plan-opening-counts.cfg` reads "works once" as "opened once"; `plan-separate-writes.cfg` checks, creates and marks in three writes.

| Rule | Draft, opening counts | Draft, separate writes | With the fix |
|---|---|---|---|
| One invite makes at most one account | holds | breaks | holds |
| Opening or previewing never uses a link up | breaks | holds | holds |
| When the admin is told "cancelled", nobody joined and nobody will | holds | breaks | holds |

## Maker or library gone: `made-by`

The fix: demoting, removing or switching off an admin cancels their open links; deleting a library takes it off open invites, and its ID is never reused. `plan-reset.cfg` is the draft for a reset link alone.

![made-by](made-by/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A link made by a former admin is dead | breaks | holds |
| A new person sees only the ticked libraries | breaks | holds |

## Two reset links: `two-links`

The fix: a new link cancels the older one; any new password cancels open links and signs out other devices.

![two-links](two-links/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A link made before a newer password cannot change it | breaks | holds |
| Only the newest reset link works | breaks | holds |
| A new password signs out other devices | breaks | holds |

## Reset link and switch-off: `switch-off`

The fix: sending a link to a working account changes nothing until it is used.

![switch-off](switch-off/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A reset never undoes an admin's switch-off | holds | holds |
| A link nobody uses locks nobody out | breaks | holds |
| The reset page says "sign in" only when they can | breaks | holds |

## Restore while a link is out: `links-restore`

The fix: stop answering, cancel links and sign everyone out in the copy, then swap once.

![links-restore](links-restore/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| After a restore, no link from before it works | breaks | holds |
| Nobody joins through a link the restore cancelled | breaks | holds |
| The admin hears who is gone | breaks | holds |

## Unchecked

- Guessing the setup code, a taken user name, a refused password leaving the link open.
- Secrets after `#`, links built from the public address, invite and reset lifetimes, roles and rating caps on invites.
- Two restores at once, clock changes.
