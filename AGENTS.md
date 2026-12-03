# AGENTS.md: SaveSquirrel

Guidance for coding agents (Codex, Claude Code and others). Read first:
`DESIGN.md` and `docs/DEVELOPMENT.md`. Not a borealis app, but the crash and
release notes in `../nx-zoo/AGENTS.md` still apply.

- Wire values stay `SaveSyncNX` (save metadata device name, `X-SaveSync` header,
  crate names) for compatibility; do not rename them.
- Sysmodule changes need a console reboot to take effect.
- Keep `CHANGELOG.md` (Unreleased section) and `docs/DEVELOPMENT.md` up to date
  with every user-visible change or hard-won lesson.
- Releases go through `../nx-zoo/tools/release.sh SaveSquirrel`.
