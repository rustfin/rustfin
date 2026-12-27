# Backup and restore

A backup is one file with your server's accounts, libraries, activity and other data, and the settings that aren't about the machine. This guide is about making one, keeping it safe, and putting it back.

With Docker, put `docker exec <container>` in front of each command below, `docker exec -i <container>` in front of `rustfin restore`, and `docker exec -it <container>` in front of `rustfin recover-admin`, which asks for a password. Without Docker, run them on the server's machine, as the server's user and with the same settings.

## Who can read the backups folder

**Treat the backups folder like your passwords.**

- Whoever can **read** it can guess PINs and weak passwords at full speed: the backup holds them as hashes, and a PIN of 4 digits has only 10,000 possibilities. It also holds names, and the addresses people signed in from.
- Whoever can **change** it can make themselves admin at the next restore. Without a restore they can't get at the server: it never follows a link there or writes over another file.

The server makes every backup readable by its own user only. A network share or a cloud drive can have other rules, so check who gets in there.

## Where backups go

They go to `backups` in the config folder, unless you set `folders.backups`. That is the same disk as your data, so both are lost when the disk breaks. The server warns about that (`GET /v1/warnings`). Better is a folder on another disk or machine.

In Docker, attach that folder and name it:

```bash
docker run ... -v /path/on/another/disk:/backups -e RUSTFIN_FOLDERS__BACKUPS=/backups ...
```

The folder has to be there and writable when the server starts.

## Make one

```bash
rustfin backup                  # also while the server runs
rustfin backup list
rustfin backup remove <name>
```

An admin can do the same through `/v1/backups`. The server doesn't make backups by itself yet.

A server that is told to stop finishes a backup that it is making, and then stops. If it is killed first, as Docker does after 10 seconds, there is no backup, and the next start removes what is left of it.

**In a backup:** accounts with their rights, passwords and PINs (as hashes), API keys (as hashes), libraries with their folders and what is known about their films, people's own settings, where each person is in a film and what they watched, activity, and the settings `http.allowed_websites`, `log.format`, `log.level` and `updates.check`.

A PIN that is off after too many wrong tries works again after a restore: the count is as it was in the backup.

**Never in a backup:** the films themselves and their pictures, signed-in devices, invites, reset links and the outside check. What the server knows about updates and visits without HTTPS isn't either: it finds that out again. The key for TMDb, the certificate for HTTPS, its key and the token for your domain's DNS stay in `secrets` in the config folder: a backup only says that there was a key for TMDb or a token, so that a restore on a new machine can tell you to type the key in again, or to run `rustfin https` again.

## The access record

A backup is old the moment it is made. If you remove someone and then restore an older backup, they must not get back in. So the server keeps a small list of who may do what **now**: `access-record.json` in the config folder, and a copy beside the backups called `access-record-<server ID>.json`. It has no names and no passwords. **When you move or copy your backups, take the copy along.**

- The server answers "done" to a change of someone's access only after the list in the config folder is written.
- If the copy can't be written, the change still counts. The server tries again every minute, and a warning says since when the copy is behind.
- A copy that knows of more changes than the server is never overwritten. The warning then shows both dates. It means that this server's data is old, for example because it is the machine you replaced. Restoring the newest backup fixes it. If you are sure that the copy is wrong, take it away: the server writes a new one within a minute.

## Restore

```bash
rustfin restore <name>
```

It first checks the backup and says what it would do: the date, who will be gone, and whether an admin will be able to sign in. Nothing changes until you answer, and after 15 minutes without an answer it stops. A large backup can take several minutes to check, and the 15 minutes start after that. The backup has to be in the backups folder.

After your yes, a running server stops answering, starts again with the restored data and is back within seconds. If it is making a backup, or another `rustfin` command is using the data, it waits for that first. One that is off restores at its next start. You can pull the plug at any moment: the server comes back either as it was or fully restored.

Admins can also restore through `/v1/restore`.

### On a new server

Put the backup and the `access-record-<server ID>.json` from beside it in the new server's backups folder. Open the server's address, and instead of setting it up, choose "Restore a backup instead". The page asks for the setup code, shows the backups, and says the same as the command before you decide.

A large backup can take several minutes to check. Leave the page open: it goes on by itself, also when the connection is gone for a moment.

From the moment the server begins to check your backup, nobody can set the server up. That is right after you choose it, unless the server still has to finish a check that was cancelled: until then set-up stays open. Cancelling, leaving the page or 15 minutes without an answer to the question end that. If you leave while the connection is gone, the browser tells the server once it is back, for about a minute and only while Rustfin stays open in that tab.

If two browsers chose the same backup, leaving in one of them doesn't end it for the other. "Cancel the restore" on the set-up page of any other browser ends it for everyone, and needs the setup code. It works during the check too: set-up is free right away. The server still finishes that check and throws away what it finds, and until then no other backup can be checked. If the browser can't tell the server that you left, for example because it crashed, open the page again and cancel with the setup code, or wait. A restore that `rustfin restore` started can only be cancelled there.

The page waits while the server starts again. Then sign in with an account from the backup. If the connection was gone when you pressed "Restore", the page may find the server set up without knowing whether by your backup, and it says so.

### What everyone may do afterwards

Everyone is signed out, and all invites and reset links have ended. Each person gets only what **both** the backup and the access record allow: the lower rating cap, the libraries in both, admin only if both say so. What you gave someone after the backup is not in it, so give it again.

| Since the backup | After the restore |
|---|---|
| Someone was removed | Back in the list, but off until an admin allows them by name |
| A library was removed | Back, but only admins see it until one gives it to people again |
| A library got another folder, or this is another machine | Its films are there, but nothing in that folder plays or is looked at until an admin confirms the folder with `POST /v1/libraries/{id}/confirm-folder` |
| You restored another server's backup, and now undo that | As on another machine: an admin has to confirm every folder again, because the server only compares with what it had right before |
| A film has another age rating | The higher one counts. If it has none here or in the backup, it has none, and people with a rating cap don't see it. The server then asks TMDb for all films again. Ratings from another country than `films.country` here all go, until TMDb has answered |
| Someone joined | Gone |
| Someone has another password | Off until they set a new one with a reset link |
| A PIN is new or was changed or removed | No PIN works. The profile asks for the password until there is a new PIN |
| An API key was removed | Stays removed |
| An API key was made | Not in the backup, so it doesn't work |

Which list counts depends on what the server finds:

1. **This machine's own list is the newest.** It is used without a question.
2. **The copy or the backup itself is newer**, as on a new machine. You see its date and are asked whether anyone was removed, or anything taken away, after that. If you say nothing was, that list is used. All API keys stop working, so make new ones.
3. **There is no list for this server, or you don't say yes to the question.** Then every account is off until an admin allows it, all API keys stop working and no old PIN works. Admins need a new password too.

### When no admin can sign in

The command and the page say so before and after the restore. Once the server is back, run the command below. If you are too early, it refuses or waits, and changes nothing that is about to be replaced. Run it too if a newer access record arrived in the backups folder after your yes and before the server was back: then every account is off, and nothing told you so.

```bash
rustfin recover-admin <name>
```

Then look at `GET /v1/restored-accounts`. It lists who waits for an admin, who needs a new password and who needs a new PIN. `POST /v1/accounts/{id}/allow` lets one person in, and `POST /v1/restored-accounts/allow` lets in everyone except those who were removed after the backup was made. Other admins also need a link from `POST /v1/accounts/{id}/reset-link`.

### Undo a wrong restore

What was replaced is kept in `replaced` in the config folder until the next restore:

```bash
rustfin restore replaced
```

That is a restore too: everyone is signed out again, and what was taken away in the meantime stays away. The data of a server that was never set up is not kept.

### What stays with the machine

The address and port, the folders, `http.public_address`, `http.trusted_proxies`, `http.home_networks`, all of `https` with its certificate and token, what the server opened on the router, the key for TMDb, `films.country`, `playback.conversions`, `playback.threads` and `ffmpeg_path` stay as they are. On a new machine, set them there.

### Which backups work

A backup from an older Rustfin is brought up to date. One from a newer Rustfin is refused: update the server first. A backup of another server works too, and this server then takes that server's place. The server refuses a file that is damaged, or whose database isn't built exactly like one of ours. That protects the machine, but it can't tell who changed the accounts inside: see the first part of this guide.

Unpacked, the database in a backup can have up to 8 GiB.
