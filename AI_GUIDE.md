# LACT profile editing for AI agents

Use this guide when a person asks you to help edit a mapped LACT profile.
The slactlib wizard manages rules and profile reuse. LACT owns GPU settings.
No game or work application needs to be launched to edit a profile in LACT.

## Before editing

1. Ask which profile and exact changes the owner authorizes. Never invent clock,
   voltage, power or fan values, promise speedups, or apply a hardware preset.
2. Read `slactlib doctor`, `slactlib inspect` and, if available, `lact cli profile list` and
   `lact cli profile get`. Verify the LACT version, GPU identity, current
   profile, auto state, rules and hooks in LACT. Saved settings do not prove
   the current hardware state. Stop if state or ownership is uncertain.
3. With the owner's consent, stop the foreground watcher with Ctrl+C or
   `systemctl --user stop slactlib.service` for the packaged service. Verify
   it stopped. A different client may hold a profile; LACT does not expose
   an atomic ownership check. Do not force a release or change auto state
   while another client may be active.
4. Take a private snapshot with `slactlib backup before` and keep the printed
   ID. This reads LACT and writes local state. If it fails, stop and investigate.

## Edit and verify

1. In LACT's profile picker, inspect the intended named profile and its hooks.
   Selecting it may apply settings and run hooks. Manual selection requires
   auto switching off; obtain consent before changing auto or selecting.
   Creating a profile is also a mutation: inspect the base. Empty has no GPU
   entries but switching can still reset active settings. Default can copy
   saved tuning. The GUI may initially select Default.
2. With explicit approval, edit only the requested values in the LACT GUI.
   Apply and confirm the pending change promptly if the result is safe;
   LACT may revert unconfirmed changes. Do not issue raw GPU commands or edit
   `/etc/lact/config.yaml`: LACT watches and reloads it. The CLI profile
   commands do not provide a complete profile editor.
3. Check the saved profile and actual LACT state with the owner. Restore the
   agreed auto state only after checking for other clients. Run
   `slactlib backup after ID` with the original ID, then
   `slactlib backup compare ID`. Use `slactlib backup show ID before` or
   `after` to inspect the recorded data. If a step fails, inspect LACT
   manually; do not assume recovery succeeded.
4. Run `slactlib setup`, open Profile mappings and verify the exact names.
   Follow LACT releases the idle hold for native rules; GAME and WORK holds
   suspend auto switching. AI and Rendering can be mapped to WORK explicitly.
   Open Save settings and check each changed profile and its rule and hook warnings. Obtain fresh consent
   before selecting Yes and restart the watcher only when the owner is ready.

## Recovery and limits

Exclusive GAME is opt-in and changes a native LACT rule. Before any change,
obtain the owner's explicit consent, stop the watcher or user service, and
verify it stopped. Review `slactlib gaming status` and the preview from
`slactlib gaming exclusive` with the owner. Apply only with
`slactlib gaming exclusive --apply` and type `EXCLUSIVE` at the interactive
terminal prompt. The preview masks `args` values; other rule fields and
terminal output can still be private.
All LACT profiles must have no hooks and DESKTOP must use Follow LACT.

The pending rule is private under `$XDG_STATE_HOME/slactlib/exclusive` and may
contain process arguments. Do not copy it into logs or share it. The native
rule stays disabled even if the watcher stops. With the service stopped,
review `slactlib gaming restore` and obtain fresh consent before
`slactlib gaming restore --apply`, then type `RESTORE` at the terminal prompt.
Restore only the rule after live checks;
never trust the stored hash as authorization. If state conflicts or recovery
fails, keep the pending file and inspect LACT with the owner. LACT has no
atomic compare and set, so another client can race the operation. Restart the
service only when the owner is ready. With the watcher stopped,
`slactlib delay [0..10]` sets the GAME exit delay in seconds; the default is 2.
Restart the watcher to load the new value.

Verify that the service runs the matching watcher build before approving. The old 0.2.1 watcher rejects the new Exclusive approval field.

Check `slactlib gaming --help` for `approve`. Stop the watcher. For Exclusive
created by 0.2.1, run `slactlib gaming approve --apply` with the owner before
editing GPU settings while the original profile still matches. After an edit,
review all GPUs with the owner and repeat approval before restarting.
If the original binding cannot be verified, stop and recover the previous
settings with the owner. Never rewrite saved hashes or pending files by hand.
Before remapping GAME, downgrading or uninstalling, restore the native rule
through the reviewed restore command above.

`slactlib backup restore ID before` (or `after` for a complete result)
opens the wizard with local rules as a draft. Save settings and explicit Yes confirmation are still
required, using fresh LACT fingerprints. It never restores GPU values or
deletes profiles. Inspect the snapshot and manually recover authorized GPU
settings in LACT with the owner. Version 2 snapshots contain allowlisted stored GPU fields for all named
profiles and the separate Default baseline, plus local rules. Compare does
not cover live hardware, hooks, environment or all LACT settings. Unknown
GPU fields are omitted and marked Partial; v1 names outside its coverage are
Not captured. A snapshot is not a full hardware or daemon backup.

Saving changes creates a linked before/after pair automatically. An interrupted or
failed operation is incomplete; inspect the actual state before retrying.
Checksums detect corruption, not malicious edits by the same user. Keep
snapshots private. Capture rechecks profile fingerprints, but is not atomic
across LACT requests; avoid concurrent clients and inspect any conflict.
See [packaging and ABI](docs/packaging.md) and
[LACT API](https://github.com/ilya-zlobintsev/LACT/blob/v0.10.2/docs/API.md).

## Updating slactlib

Before deploying 0.2.1, stop the foreground watcher or user service and verify
it stopped. Preserve the legacy configuration and private state directories.
Install the package for the target distribution, then check `slactlib doctor`,
`slactlib gaming status` and `slactlib delay`. Review any pending rule with the
owner before restarting the watcher. Package installation does not start it.
