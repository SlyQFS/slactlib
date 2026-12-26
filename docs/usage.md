# Usage and safety

[← README](../README.md) · [Русский](usage.ru.md)

## Map existing profiles

Open **Profile mappings** from Home. Choose an exact LACT name for GAME,
DESKTOP and optional WORK. Search with `/`. Name suggestions are hints:
Desktop matches DESKTOP, Gaming matches GAME; if GAME and Gaming both exist,
choose explicitly. AI and Rendering can be selected for WORK. Native rules
remain in LACT unless you explicitly use exclusive GAME. Create canonical
profiles only when explicitly selected or via the initial empty-system setup.
Active roles must use distinct names.

Choose **Follow LACT** for DESKTOP to release our hold when idle. This is
recommended when LACT has native rules. A fixed DESKTOP profile remains
available; old configurations keep their fixed mapping until changed. GAME and
WORK holds suspend LACT auto switching. If auto is already off, slactlib
refuses to acquire a hold; a concurrent client can still race the check.
Only our own cookie is released. LACT may run hooks and clean up GPU settings
when switching. Check the actual LACT state after any failure.

| Key | Action |
| --- | --- |
| Arrows / j / k | Move focus |
| Enter / Space | Open or toggle selections |
| s (Home) | Save settings |
| Left / Right, y / n | Choose Yes or No in the save confirmation |
| / | Search processes or profile targets |
| s / t / r | Toggle Steam in Game detection / WORK in Work apps / refresh processes |
| Esc / ? / q | Back / help / quit with draft protection |

**Save settings** displays the Create/Reuse plan and the LACT cleanup, rule,
hook and inheritance warnings. Choose **Yes** to confirm the displayed plan or
**No** to keep your unsaved draft. On small terminals, scroll through the full
plan before confirming. Changed fingerprints require a fresh confirmation. Unchanged
approved mappings are retained; saving an unchanged draft does not create
profiles. Empty is preferred on verified LACT 0.10.1/0.10.2. Default can copy
baseline tuning. Even Empty does not preserve active settings through
[LACT cleanup](https://github.com/ilya-zlobintsev/LACT/blob/v0.10.2/lact-daemon/src/server/handler.rs#L1194-L1215).

<p align="center"><img src="screenshots/mappings.png" alt="Demo profile mappings" width="760">
<img src="screenshots/save.png" alt="Demo save confirmation" width="760"></p>

## Detection and service

| Mode | Trigger |
| --- | --- |
| GAME | A manually selected or automatically detected game |
| WORK | Enabled work app, with no game matched |
| DESKTOP | No matching game or work app; fixed profile or Follow LACT |

GAME wins over WORK. Leaving GAME waits 2 seconds by default; WORK to DESKTOP
waits 5 seconds. Steam IDs, cgroups,
paths, ancestry and graphics are heuristics. Steam/Wine games also need
rendering evidence; Proton tools (including Xalia), launchers and their support
processes do not trigger GAME automatically. Wine, Lutris and PortProton may
need manual selection. Detection covers the current UID, not one desktop
session. Process data may be unavailable; an incomplete scan delays downgrades.

~~~sh
slactlib-watch --dry-run --configured --seconds 20
slactlib-watch --dry-run --manual-only --game example --seconds 20
slactlib-watch
~~~

Dry-run prints the intended profile and reason without LACT writes.
Ctrl+C stops the foreground watcher. For the optional user service, use
`systemctl --user enable --now slactlib.service`; stop with
`systemctl --user stop slactlib.service` or disable with
`systemctl --user disable --now slactlib.service`. Stop the watcher before
setup or manual snapshots. Disable the old lact-profile-wizard service before
enabling the new one. Both use the legacy XDG config directory
`lact-profile-wizard` and lock.

## Exclusive GAME

Exclusive mode is optional. It disables the native rule on the mapped GAME
profile so LACT cannot activate Gaming through that rule on its own, for
example after a game closes while its launcher is still running. It requires
Follow LACT for DESKTOP and no hooks on any LACT profile.

For the user service, stop it, preview the rule change, apply with the owner's
confirmation, then start it:

~~~sh
systemctl --user stop slactlib.service
slactlib gaming exclusive
slactlib gaming exclusive --apply
systemctl --user start slactlib.service
~~~

To restore the native rule separately:

~~~sh
systemctl --user stop slactlib.service
slactlib gaming restore
slactlib gaming restore --apply
systemctl --user start slactlib.service
~~~

For a foreground watcher, stop it with Ctrl+C and start it again after applying.
`slactlib gaming status` shows the pending state. Preview first; with `--apply`,
type `EXCLUSIVE` or `RESTORE` at the interactive terminal prompt. The review
masks `args` values. Keep terminal output private: other rule fields may contain
private information. Stop and verify the watcher is stopped before applying.

~~~sh
slactlib delay
slactlib delay 2
~~~

The private pending rule is stored in
`$XDG_STATE_HOME/slactlib/exclusive` (default `~/.local/state/slactlib/exclusive`).
It can contain private process arguments. The native rule stays disabled after
the watcher stops until you restore it. Restore reviews the live profile and
requires confirmation; conflicts require manual inspection. The GAME exit delay defaults to
2 seconds. Set it to 0 to 10 seconds while the watcher is stopped; it takes
effect when the watcher starts.

### Approving changes to GAME

Update both `slactlib` and `slactlib-watch` together. The 0.2.1 watcher cannot read the new Exclusive approval field.

Stop the watcher and open `slactlib`. On the home screen, press **a** to
review GAME. Check the profile name and settings for every GPU. Press **y**
to approve or **Esc** to cancel. Restart the watcher when you finish.
Approval updates only local consent. GPU settings and LACT rules stay unchanged.

For a CLI preview, run `slactlib gaming approve`. Add `--apply` to confirm.

For an existing Exclusive setup from 0.2.1, approve the unchanged profile
**before the first edit** so slactlib can verify the saved rule independently.
If the old profile already changed, revert those changes in LACT first.
Before remapping GAME, downgrading or uninstalling, review
`slactlib gaming restore` and run `slactlib gaming restore --apply`.

LACT has no atomic compare and set for rule changes. Another client can change
the profile between the final check and the write. On conflict or failure, keep
the pending record and inspect LACT before retrying; no automatic rollback is
performed. The pending record includes the original rule and its arguments.

## Snapshots and editing

Saving changes records a private before/after pair in
`$XDG_STATE_HOME/slactlib/backups` (default `~/.local/state/slactlib/backups`).
Replace ID with the printed identifier:

~~~sh
slactlib backup before
slactlib backup after ID
slactlib backup list
slactlib backup compare ID
slactlib backup show ID before
slactlib backup restore ID before
~~~

Restore opens local rules as a draft and clears consent. Check the live LACT plan in Save settings before confirming Yes; GPU values are never restored. Snapshots cover allowlisted
stored GPU fields and local rules, not live hardware or all LACT settings.
Legacy snapshots may lack names; concurrent edits can still race a snapshot.
Snapshots can contain private stored GPU settings and local rules. Keep backup
files and `backup show` output private; checksums do not authenticate them.

To edit a profile, stop the watcher, take a before snapshot, edit the exact
profile in LACT with the owner's consent, then compare and review again.
See [AI_GUIDE.md](../AI_GUIDE.md) for recovery and limitations.

## Updating to 0.2.1

Stop the user service or foreground watcher before replacing the binaries.
Keep the legacy configuration and private state directories. Install the package
for your distribution, then run `slactlib doctor` and check
`slactlib gaming status` and `slactlib delay`. Review any pending rule before
starting the watcher again. Package installation does not start the user unit.
