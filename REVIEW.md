# REVIEW.md — how to review a change in this repo

Read by the PR review and by any human or agent reviewer. One page on purpose.

## Judge against the PR description
The reviewer sees only the PR description, the diff, this file and AGENTS.md: no issue, no chat, no history. The description has to carry the case on its own (template: `.github/pull_request_template.md`).
- The diff should do what the description says, and nothing it doesn't explain.
- A description that is missing, empty, has neither a `Spec: #<n>` line nor a `No spec: maintenance — <reason>` line, or doesn't match the diff is a Blocker. Dependabot PRs are exempt.
- Where a rule needs proof the diff can't show (a CI run, a test that failed before the fix), the proof is a sentence in "How it was tested". No sentence, no proof.

## Severity
- **Blocker** — wrong behavior, data loss, a security hole, a broken standing rule below, a test weakened to pass, a description missing or not matching the diff.
- **Important** — works but fragile: missing test for risky new behavior, unhandled error path, accessibility regression, a diff that goes beyond its description without explaining it.
- **Nit** — naming, style, small simplifications. At most 5 per review; drop the rest.

## Security
- Secrets: none in code, config, tests, fixtures or logs.
- Logs and errors: once the server exists, no secrets, tokens, passwords or users' private details in logs.
- Injection: bound parameters for SQL; user text rendered only as plain text.
- Auth: every route that changes data checks who is calling.
- New dependencies: each one says why nothing already in use covers it, and passes `cargo deny check`.

## Check every time
1. Does the diff do what the description says — no more, no less?
2. Is there a test that would fail if this change were reverted?
3. Did any existing test change? If yes, which requirement made it change?
4. Does this change make `AGENTS.md` or `README.md` wrong? Say which line.

## Standing rules for this repo
- **Clean-room.** Nothing derived from Jellyfin's source code. Code, comments or docs that quote or mirror it are a Blocker. Jellyfin's public docs, API reference and its data files are fine.
- **No private details.** No server names, hostnames, IP addresses, local usernames, home-folder paths, people's names, or real media or Jellyfin data, in files, commit messages or the PR. Test media is FFmpeg test patterns; test data is generated.
- **GitHub-hosted CI only.** Any `runs-on` that is not a GitHub-hosted image, or reads a runner variable, is a Blocker. Third-party actions are pinned to a full commit SHA.
- **Licenses follow the map in AGENTS.md.** AGPL-3.0-only for the server and web app; MIT parts carry their own `LICENSE` file. A new dependency whose license doesn't fit its part under the rule in AGENTS.md ("Licensing map") is a Blocker: copyleft (LGPL, GPL-or-later) or font (OFL) licenses are fine in the AGPL parts but never in the MIT parts, and GPL-2.0-only, non-commercial and no-changes licenses are never fine.
- **No secrets in logs** once the server exists.

## Sensitive paths
These files decide what CI checks and which licenses and sources are allowed in.

```
deny.toml
rust-toolchain.toml
Cargo.toml
```

## Skip
Generated files, lockfiles, anything CI already enforces (formatting, lint), the plan diagrams HTML.
