# Project instructions

- Keep changes scoped to the requested task. Preserve existing user data.
- Rust sources are in `src/`; tests are in `tests/`. The watcher must build
  with `--no-default-features`.
- Run `./scripts/check.sh` and `./scripts/smoke.sh`. The optional
  `./scripts/wine-smoke.sh` requires Wine and bubblewrap.
- Keep demo mode free of LACT connections and filesystem writes.
- Retain the legacy XDG directory and lock for compatibility.
- Do not write to real LACT or install services or packages during checks.
- Arch recipes live in `packaging/arch/`. Do not invent a project license.
- Read `AI_GUIDE.md` before assisting with LACT profile edits. Never issue GPU
  writes or delete profiles without explicit owner authorization.
- Snapshot tests must use temporary XDG state and fake IPC. Restore only rules
  through the normal live review; never trust stored fingerprints.
