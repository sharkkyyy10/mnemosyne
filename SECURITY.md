# Security policy

Mnemosyne sits in the path of prompts and answers, so security reports are taken seriously.

## Reporting a vulnerability

Please open a private security advisory on GitHub
(`Security` tab → `Report a vulnerability`) at
<https://github.com/sharkkyyy10/mnemosyne/security/advisories/new>.
Do not open a public issue for a vulnerability.

Include the version or commit, a description of the impact and the steps to reproduce.
You should get a first answer within seven days.

## Scope

In scope: cross-tenant data exposure, cache poisoning, encryption at rest, the personal-data redaction,
budget bypass, timing side channels on shared entries and anything that leaks prompt or answer text.
