# 0004: Docs license

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

The server and web app are AGPL-3.0-only. The toolkit, app connection description, starter template, sample plugin and sample theme are MIT. The docs need their own license. People copy code examples from docs into their own apps, so the examples need a license that works in an app of any license.

## Decision

- Docs text: **CC BY 4.0**.
- Code and command examples inside the docs: **MIT**.

Footer wording for the README's license section and the docs site:

> Rustfin's documentation is licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Code and command examples in the documentation are licensed under the MIT license, so you can copy them into your own projects. The Rustfin server and web app are licensed under AGPL-3.0-only.

The license texts go in `docs/LICENSE` (CC BY 4.0) and `docs/LICENSE-CODE` (MIT) when the docs site is set up.

## Why

- CC BY lets anyone reuse, translate and adapt the guides with a credit, and asks nothing more.
- Creative Commons says its licenses are not meant for software. MIT on examples lets people paste them into apps under any license, and matches our MIT toolkit and templates.
- CC BY-SA was rejected: ShareAlike would reach into apps that paste an example, and BY-SA 4.0 is one-way compatible with GPLv3 only.
- CC0 was rejected because we want credit. MIT for all docs was rejected because it is written for software, not prose.
- Similar projects: Home Assistant's docs are CC BY-NC-SA 4.0 (NonCommercial, which is not an open license), Nextcloud's are CC BY 3.0, and Immich keeps its docs in its AGPL-3.0 code repo. Jellyfin's old docs repo, now archived, is CC BY-SA 4.0.

## Consequences

- Credit means naming "Rustfin documentation", linking https://rustfin.org and saying what was changed.
- We can't paste text from Jellyfin's CC BY-SA docs into ours, because that text would carry ShareAlike terms.
- Outside docs contributions will need contributors to agree to these terms. Contributions are not open yet.

## Sources

- CC BY 4.0: https://creativecommons.org/licenses/by/4.0/
- Creative Commons FAQ (software, compatibility): https://creativecommons.org/faq/
- CC BY-SA 4.0 and GPLv3 (one-way only): https://creativecommons.org/share-your-work/licensing-considerations/compatible-licenses/
- Home Assistant docs license: https://github.com/home-assistant/home-assistant.io/blob/current/LICENSE.md
- Nextcloud docs: https://github.com/nextcloud/documentation
- Immich: https://github.com/immich-app/immich
- Jellyfin's archived docs repo: https://github.com/jellyfin-archive/jellyfin-docs/blob/master/LICENSE
