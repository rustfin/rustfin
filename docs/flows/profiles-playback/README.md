# Profiles and playback

How to read and run these: [flows](../README.md). The [spec](https://github.com/rustfin/rustfin/issues/11) wins over a model. A household, profile and kids' profile are defined there.

In the models: Dad (admin), Mum (regular), Ella and Ben (limited, own passwords), Sam (kids' profile, no password).

## Differences from the spec

| Model | The model | The spec |
|---|---|---|
| `cast` | A paused film survives because our Cast receiver keeps telling the server it is there | A pass ends after 2 hours of silence; no receiver heartbeat is stated. Without one, a long pause ends the cast |
| `cast`, `stream` | No 24 hour limit and no restore | Both end a pass; after the time limit the player asks again by itself |
| `stream` | The player also asks again after a restart | A restart does not end passes, so there is nothing to ask again for |
| `grownup`, `stuck` | Unlocking a kids' profile lands on the picker | Someone picks a grown-up and types their PIN or password |
| `guesses` | A served wait resets the count; two free tries; no permanent stop | 5 free tries, waits, off after 100 wrong in a row; the right password clears the count |

## A grown-up's profile: `grownup`

A child knows the household password but no grown-up's PIN. The fix: with a kids' profile in the household, every grown-up's profile asks; an idle one goes back to the picker.

![grownup](grownup/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A child alone cannot open a grown-up's profile | breaks | holds |
| A child does not find a grown-up's profile still open hours later | breaks | holds |
| An admin profile only opens with a PIN or password | holds | holds |

## A locked TV: `stuck`

The fix: sign-out works when locked, only a profile with a password can have a PIN, only a switched-on grown-up unlocks.

![stuck](stuck/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| The people in the room can always get the TV going again | breaks | holds |
| A grown-up whose PIN stopped can get back in alone | breaks | holds |
| A switched-off grown-up's PIN unlocks nothing | breaks | holds |

## Two tabs: `tabs`

The fix: every request carries the switch number its screen was loaded with.

![tabs](tabs/fixed.svg)

The chart merges Dad's and Sam's side, which act the same.

| Rule | As first planned | With the fix |
|---|---|---|
| What you do on a screen is saved for the person it shows | breaks | holds |
| A screen left on the kids' profile never acts with a grown-up's access | breaks | holds |

## PIN guessing: `guesses`

The fix: count wrong PINs per profile in the database; never hold up the password.

![guesses](guesses/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| No extra guesses by signing out or using another device | breaks | holds |
| A child's wrong guesses never keep out a grown-up who knows their password | breaks | holds |

## A profile changed while open: `changes`

The fix: work out the lock from the rating cap at every request; gaining rights sends the device to the picker.

![changes](changes/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A device showing a kids' profile is always locked | breaks | holds |
| No device has admin rights unless a PIN or password was typed on it | breaks | holds |

## Signing in as yourself: `direct`

The fix: a direct sign-in is that one person, with no picker and no switching.

![direct](direct/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| A direct sign-in never sees a library not given to that person | breaks | holds |
| A limited person signed in directly never reaches a grown-up's profile | holds | holds |
| A profile without a password opens only from the household sign-in | holds | holds |

## Household password changed: `housepass`

The fix: changing it signs out every device opened with it, and the access record covers it.

![housepass](housepass/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| The change puts out everyone who only knew the old password | breaks | holds |
| The old password stays dead after a restore | breaks | holds |

## A video pass: `stream`

The fix: check the right to watch at every use; keep why a pass ended.

![stream](stream/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| No video goes to someone who may no longer watch | breaks | holds |
| A stream the admin stopped does not start again by itself | breaks | holds |
| The player never sits dead: it plays, asks again or says why | holds | holds |

## A film on the TV: `cast`

Mum casts from the family tablet, then hands it to Sam. The fix: a cast is its own playback session, and passes are stored in the database.

![cast](cast/fixed.svg)

| Rule | As first planned | With the fix |
|---|---|---|
| Handing over the tablet keeps the film on the TV | breaks | holds |
| A film paused through dinner carries on | breaks | holds, given the receiver heartbeat above |
| A server restart keeps the film | breaks | holds |
| Signing the device out stops what it sent | holds | holds |

## Unchecked

- "Holds" in both columns of `grownup` and `direct` means the draft already forbade the step, so the model has no such step. Each needs a test with hand-made requests.
- AirPlay: the server cannot tell it from the phone, so a profile switch ends it. Whether a paused AirPlay survives 2 hours needs a device test.
- A long single download must check its pass again while sending, and count as use.
- An app restart leaving a locked device locked, and abandoned streams ending.
- One household, one or two devices, one film; a timer may fire at any moment, so no model says how long anything lasts.
