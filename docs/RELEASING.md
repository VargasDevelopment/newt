# Newt firmware versions

The firmware reads its version from the fixed-width ESP-IDF app descriptor. The
build fills that field from `rust/firmware/native/firmware_version.h`. Official
Python [Commitizen](https://commitizen-tools.github.io/commitizen/) owns the
header label and the matching `.cz.toml` version. It uses Commitizen's `semver2` scheme, with `alpha.N`,
`beta.N` and `rc.N` prereleases starting at zero. Pocket Pause's app version
(`apps/pocket-pause.json`), `.newt` format and USB/DIAG schema numbers are separate
contracts; a firmware bump does not migrate them.

The release gate checks commit messages where versioning reads them.
Commitizen classifies the commits since the release tag, so every commit there
must be a Conventional Commit. A GitHub merge takes the pull request's title as
its subject, so the title must be one too. A merge made with plain `git merge`
may instead keep Git's `Merge ...` subject, because the commits it joins carry
the classification for bump; the changelog then lists nothing for that change
([Prepare a reviewed release](#prepare-a-reviewed-release)). Its body stays empty or plain text: Commitizen's bump
classifies every line of every message, so the gate refuses a line there that
its bump pattern matches. History before the release tag is not checked: no
bump reads it again, because release preparation starts each bump at the
current version's own tag ([Prepare a reviewed release](#prepare-a-reviewed-release)). The
pinned adoption boundary (`ADOPTION_BASE` in `tools/release_tools.py`), which
only the private history carries, marks where the release rules begin.

A repository started from a clean export (`python3 -B tools/clean_export.py
--rev REV --out DIR --commit 'NAME <EMAIL>'`) has no such commit. Its single
root commit carries the `Newt-Snapshot: <exported commit> sha256:<tree digest>`
trailer the export prints, exactly once, and the gate recomputes that digest
from the root's own tree. `--commit` makes that root itself after a clean scan:
exactly the exported entries, including tracked files the `.gitignore` matches
and the FreeInk pin, which plain `git add -A` would leave out. Only then is
that root the boundary: later commits follow the rules above, and the root
builds on no earlier release until CI tags it with its version. A shallow clone, a malformed or repeated trailer, a trailer on
a later commit, or a digest that the root's tree does not reproduce fails closed.

## Project-local setup and CI

Use the project's approved interpreter and Git. The fresh Linux CI path requires
exact Python 3.12.6 and materializes the pinned official release wheels from the
platform-selected lock. Reuse an already approved project-local release venv for
local work. New dependency acquisition still requires scoped authorization;
this document does not grant it. No hooks, shell settings or global tools are installed.

```sh
python3 -m venv .release-venv
PIP_CONFIG_FILE=/dev/null PIP_CACHE_DIR="$PWD/.build/release-pip-cache" \
  .release-venv/bin/python -m pip install --index-url https://pypi.org/simple \
  -r requirements-release.txt
.release-venv/bin/python -I -B -m pip --isolated install --no-index --no-deps --no-compile tools/cz_newt
.release-venv/bin/python -I -B -m commitizen commit
python3 -B tools/check.py
```

`.cz.toml` names Newt's own Commitizen plugin, `tools/cz_newt`: Conventional
Commits with Newt's changelog rule. Its offline install, above, fetches nothing,
and CI's fresh release venv installs it the same way. Reinstall it after the
plugin changes (add `--force-reinstall`); without it, `cz` fails and names it.

`tools/check.py` remains the canonical host path. It fails on version
drift, a missing/wrong Commitizen or plugin install, a malformed message on a commit this
work adds to origin/main, or release-tool regression tests. A routine run reads
no tag, so a missing tag never fails it. CI runs `check.py --release-tags`,
which also refuses work built on an untagged release
([Tag the release](#tag-the-release)) and checks every message since the
release tag. The current reviewed Actions workflow runs fresh
host gate and the one firmware build's native resource gate. See [CI.md](CI.md)
for pinned setup and the [Mac ImageIO cover gate rules](CI.md#explicit-cover-coverage-boundary).
Versioning adds no credentials. CI's two write permissions are the small job that tags a release
([Tag the release](#tag-the-release)) and the job that publishes nightly test
builds ([Nightly test builds](#nightly-test-builds)).
Fixup and other non-merge subjects are checked like any other; use Conventional
Commits or squash/rebase them before integration. A commit that is not a merge
may not use a `Merge ...` subject: Commitizen would leave its change
unclassified. CI must fetch complete history and the release tags; a missing
tag fails closed. For an explicit review range:

```sh
python3 -B tools/release_tools.py --rev-range BASE..HEAD
```

The release-tag guard checks the range's end, so name the planned merge there.
A range that ends in a merge is a planned merge onto `origin/main`: its first
parent must already be on your `origin/main`, so `git fetch origin` first.

A merge's subject is its pull request's title, so write the title as a
Conventional Commit; CI checks it on every push and every edit of the pull
request ([CI.md](CI.md#public-ci)). Nobody types a merge subject. Merge with
the merge button, `gh pr merge NUMBER --merge` or the API's defaults: the
title plus ` (#N)` as the subject and an empty body, with both parents kept.
Before publishing, construct the planned two-parent merge locally and check
it with the pinned gate: `git fetch origin`, then
`python3 -B tools/release_tools.py --rev-range origin/main..MERGE`.
If it changes `code-health-baseline.json`, also run `python3 tools/code_health.py
--variant regional-dev-usb --adopt BASE` on that merge, on its clean build
receipts, with `BASE` the destination branch tip, never an older merge base
(docs/CODE_HEALTH.md, "Memory policy").
Do not repair published history or relax this rule without specific owner approval.

`feat:` adds a feature and bumps minor. `fix:`, `perf:` and `refactor:` bump patch.
`docs:`, `test:`, `chore:`, `build:`, `ci:` and `style:` alone do not request a bump.
Declare a breaking change deliberately with `!` or a `BREAKING CHANGE:` footer
that explains the affected contract and migration. While major is zero, breaking
changes bump minor; a reviewed transition to stable 1.0 must remove
`major_version_zero` using a deliberate breaking-change commit. Inspect the
classified range during release review: labels cannot prove compatibility,
record migration, recoverability or physical acceptance.

## Prepare a reviewed release

Each owner release is a stable version, such as `v0.9.0`. Newt
offers newer versions from the card; reinstalling the same version needs an
extra confirm. Commitizen classifies the history since the last tag, so never
bump from a branch that lacks it.

On a clean release branch from `main`, check messages and version consistency
before generating files:

```sh
python3 -B tools/release_tools.py --prepare
.release-venv/bin/python -I -B -m commitizen bump --get-next
.release-venv/bin/python -I -B -m commitizen bump \
  --version-files-only --check-consistency --yes
git diff -- .cz.toml rust/firmware/native/firmware_version.h CHANGELOG.md
python3 -B tools/check.py --tier full
```

`--prepare` checks from where `cz bump` reads. It requires the current
version's own tag, on main's first-parent history and in the branch; without
it, bump would read the whole history as an initial release. It requires
`CHANGELOG.md`'s latest release heading to name that tag, since the
incremental changelog starts after that heading. Just after a release merges,
main's version has no tag until CI tags it; wait for that, then fetch the tag.
A parent release's tag never stands in, as it does for CI's run on the
release merge itself. It refuses a shallow clone, where bump would classify
only part of the history since the tag and pick a wrong version; fetch
complete history (`git fetch --unshallow origin`). It refuses a release branch
that merged `main` after it branched, since the changelog would leave out
main's changes; start a fresh branch from `main` instead.

The release merge's CI runs the full tier ([CI.md](CI.md#tiers)), and a
failure there blocks every merge after it, so run the full tier on the release
branch first.

Add `--prerelease alpha`, `beta` or `rc` only to start or continue a deliberate
prerelease phase. During one, Commitizen's default linear progression retains
the core version for patch changes and increments the prerelease counter; a
feature/breaking change can advance the core version.
`--version-files-only` updates version/changelog files without creating a commit
or tag. Always review the diff, then make a local Conventional Commit. Do not use
bare `cz bump`: it commits and tags, and its tag would land on the release
branch's commit, not on the reviewed release merge that CI checks. The release
gate rejects such a tag. No command here publishes anything.

The small changelog template omits wall-clock release dates, so the same ordered
history and configuration produce the same text. Each bump adds the entries
since the last tag (Commitizen's incremental changelog); earlier candidate
history is never regenerated into releases, so `.cz.toml` names no start
revision and a full `cz changelog` is never run. Keep generated entries plus
the adoption note in `CHANGELOG.md`.

The changelog lists one line per change that reached main: the subject of each
commit on main's first-parent history, that is each pull request's merge (its
title) and each commit made directly on main. A merge's body and the commits a
pull request brought in list nothing, and a plain `git merge` with a
`Merge ...` subject lists nothing either. Bump still reads every commit since
the tag. So prepare a release on a fresh branch from `main`: a release branch
that merges `main` later would hide main's merges behind its own second
parent, and `--prepare` refuses it.

## Exact identity and acceptance

The About Version label is not an image identifier; About's build line under
it shows the DEV build ID and its commit date. DEV USB's exact Git/variant/dirty
build ID stays unchanged. `tools/firmware-build.py --clean --health-report`
also writes `artifacts/firmware-identity-regional-dev-usb.json`: firmware version, full
Git revision, dirty flag, variant, binary SHA-256 and existing source/toolchain
resource identity. Capture occurs before compilation and is rechecked afterwards;
the image hash comes from the verified clean resource report. Receipt generation
does not alter the acceptance report schema. Old Arduino app descriptor metadata
is left alone; use the Newt receipt for release identity.

Run the [Mac ImageIO cover gate](CI.md#explicit-cover-coverage-boundary) on the
exact release commit.

Before each owner update, update What's new: edit
`rust/device-ui/whats_new_notes.h` with the update's date and its changes in
plain words, newest first, and commit it before the clean build, so the notes
ship with the build they describe. Keep the last few updates; when About
no longer fits them (check the About preview), drop the oldest. The update's
date is the UTC date on the day the release branch is prepared
(`date -u '+%b %-d, %Y'`, for example "Nov 2, 2026"), whatever anyone's local
time zone is, so every release dates the same way.

Compile the one firmware build with its resource gate
(`python3 tools/firmware-build.py --clean --health-report`), preserving the
reviewed RAM, stack and flash policy.
Commit the source first,
then rebuild for a clean release identity; a dirty build is development evidence.
Archive receipts with the exact candidate before transferring it under separate
authorization. A version/changelog or successful compile confers no flash or
publication permission. Preserve the existing [reading acceptance gates](reading-acceptance.md),
mandatory independently validated latency admission with a reviewed proper
baseline, physical/battery/optical/button acceptance, recovery requirements, source/license
review and publication exclusions. Release review must inspect compatibility and
deliberate breaking declarations. Nothing here releases or flashes
automatically; CI pushes the release tag below and nothing else for a release.
A nightly test build is not a release
([Nightly test builds](#nightly-test-builds)).

## Tag the release

Merge the reviewed release branch like any other change, with both parents
kept. That release merge is the release.
The public repository's automatic tag requires a push to `main` by
`VargasDevelopment`. Before merging a release, confirm the GitHub session uses
the authorized `VargasDevelopment` identity. Once the push run's gate passes,
the run's
`release-tag` job runs `python3 -B tools/release_tag.py --ci-run RUN_ID COMMIT`
with this run's id and the commit its gate checked. If that commit is not the
release, it says so and changes nothing. Otherwise it confirms through the API
that this run is a push run on main for exactly that commit and that its gate
job succeeded, then tags as `github-actions[bot]`. A manual dispatch never
tags: it may test a commit other than its own.

The tool finds the release merge: the oldest commit on origin/main's
first-parent history with main's version. It checks that commit's own version
files and refuses unless the matching workflow (`public-ci.yml` in the public
repo, `fresh-gates.yml` in the private repo) has a successful push gate for that
exact commit. It then creates the annotated tag `v<version>` (its
message names the version, the source commit, the CI run and that the tag makes
no hardware acceptance claim) and pushes exactly that one tag to origin. It
never moves, deletes or force-pushes a tag and never uses `--tags`. A rerun
after success changes nothing; after an interrupted run it pushes or fetches
the same tag.

The manual command is the fallback when CI's tag job did not finish:

```sh
git fetch origin
python3 -B tools/release_tag.py --dry-run
python3 -B tools/release_tag.py
```

`--dry-run` makes the same checks and prints the plan. A newer push to main
never cancels the release's run: its gate job has a concurrency group of its
own ([CI.md](CI.md)). If its tag job fails after its gate job passed, re-run
its failed jobs in Actions or run the manual command. If the gate job did not
pass, re-run that push run in Actions; CI then tags it. Until the tag exists, the guard below blocks every
merge.

The release gate makes a skipped tag impossible to miss. CI, release
validation (`tools/release_tools.py --prepare`, as in [Prepare a reviewed
release](#prepare-a-reviewed-release)) and the planned-merge check above refuse
anything built or merged on top of an untagged release, and name the missing
tag and this command. A routine `tools/check.py` run reads no tag, so it
leaves this to them. The release they
check is the version at the newest origin/main commit the work contains through
any parent (each one, if git finds several): the destination tip for a planned
merge, the fork point for a branch, or main itself once a branch merges it in.
A commit already on origin/main is checked at its first parent. That version's
tag must name a commit with that version on origin/main's first-parent
history. A release branch and its release merge pass before their tag exists.
If a release merge's CI fails for a real reason, nothing can merge after it
until that is resolved, which needs the owner's specific approval like any
published mistake.

## Publish an update

An update is two files: `newt.bin`, the image, and `newt.manifest`, a small
text file with its version, 12-hex build ID, size and SHA-256
([UPDATES.md](UPDATES.md#card-install)). The
same two files serve a home-network folder or a GitHub Release
([Publish a GitHub release](#publish-a-github-release)) unchanged.

1. Commit the source, then build clean:
   `python3 tools/firmware-build.py --clean --health-report`.
2. Write the pair into a new folder:
   `python3 -B tools/update_publish.py newt --out .build/update/VERSION`.
   It reads the build's `firmware.bin` and its identity receipt. For a reviewed
   bench candidate, pass `--candidate DIR --manifest-sha256 HASH` instead.
   It refuses a dirty build, an image that differs from its receipt, a version
   that is not SemVer 2.0.0 or is over 23 characters, a damaged or oversized
   image, and a folder that already holds either file.
3. Copy `newt.bin` and `newt.manifest` to `/Newt/Update/` on the card.
4. Send the owner the version and build it printed.

Another firmware needs no manifest: its own `.bin` in `/Newt/Update/` is
offered after Newt checks it ([UPDATES.md](UPDATES.md#card-install)). Publishing grants no flash, push or
release permission.

## Publish a GitHub release

Updates are GitHub Releases in the repository the release's own firmware
reads: `RELEASE_SOURCE` in `rust/salamander/device/registry.rs`, read at the
release commit: this repository, `VargasDevelopment/newt`. Releases up to
v0.2.0 also went to `VargasDevelopment/newt-releases`
([below](#newt-releases-releases-before-launch)).
Current firmware reads each target's pointer manifest from
`https://readnewt.com/updates/1/<target>/stable.manifest` and downloads
`newt-<target>.bin` from GitHub Releases; installed legacy X3 readers continue
reading `GET /repos/<repository>/releases/latest` and its `newt.manifest` and
`newt.bin` pair. `tools/release_publish.py` checks every rule below and
publishes the release there. Only the owner or the engineering Lead
explicitly designated by the owner runs it with `--publish`.


### Rules

1. Publish only a release merge that CI tagged `v<version>` on origin/main.
   Every named target has its own clean build identity receipt for that
   exact version and commit. The publisher checks the image against the
   receipt and the registry in `tools/devices.json`. Its chip ID and Newt
   mark must match the target. The image must fit the usable app slot.
2. Stable releases carry only `xteink-x3` (the default). Supply the bench and
   simulator journey receipts for the `regional-dev-usb` build. A missing or
   mismatched receipt stops the release. Keep the exact qualified pair and
   identity receipt in the private release candidates. The publisher refuses
   EEGO A4 on stable releases, including releases that also carry X3.
3. One GitHub Release per version. The source tag is `v<version>` and the
   title is `Newt <version>`. Published releases are immutable. A target
   qualified later ships at the next version, even when the code is the
   same. A fix for a single target may ship on its own. Version gaps for
   each device are expected.
4. The release includes the following assets.

   | Asset | When | Contents |
   |---|---|---|
   | `newt-<target>.bin` | Each qualified target | The complete firmware image |
   | `newt-<target>.manifest` | Each qualified target | `newt-update-2` with its target ID, version, build, size and SHA-256 |
   | `newt.bin` | Every release carrying `xteink-x3` | The same bytes as `newt-xteink-x3.bin` |
   | `newt.manifest` | Every release carrying `xteink-x3` | The original `newt-update-1` manifest for those bytes |
   | `NOTICES.txt` | Every release | Notices covering the shipped images |

   The legacy pair is permanently reserved for X3. The names on the SD
   card remain `newt.bin` and `newt.manifest` for either device. Use the
   device's own image and manifest.
5. Mark the stable X3 release Latest. Only nightly test builds use the
   pre-release flag ([Nightly test builds](#nightly-test-builds)).
6. The notes list each included device, with its What's new lines and its
   own identity (version, commit, build ID, image size and SHA-256). They
   name any absent device and its latest stable version if one exists.
   What's new includes lines that published notes for that target in the
   same repository have yet to show. The standard “Various smaller
   enhancements.” line may repeat alongside a new line or as the newest
   entry's only line. `rust/device-ui/whats_new_notes.h` applies an unmarked
   line to all devices. Add `// target=eego-a4` or `// target=xteink-x3` after
   a device-specific change so only that device shows it. Show the owner
   each target's rendered copy for approval. Keep internal changelog,
   private links and qualification details out of the public notes.
7. Ship `docs/NOTICES.txt` from the release commit as `NOTICES.txt`. It
   lists the license and notice text for every third-party component in the
   shipped images. The tool refuses while it contains
   `DRAFT: needs owner approval`, which marks any notice still awaiting the
   owner. Shipping the images is shipping those components, and their
   licenses require the notices. For the LGPL-covered Arduino-ESP32 core the
   owner chose (2026-10-30) a written offer, valid at least three years: on
   request, the materials LGPL 2.1 section 6(a) names, so anyone can relink
   `newt.bin` with a changed core. Requests come as issues on the repository
   the firmware reads; no e-mail address. The tool refuses a release whose
   `NOTICES.txt` does not name exactly that repository's issues page
   (`https://github.com/REPOSITORY/issues`), so the offer never points at a
   private one. An offer made once stays valid for its three years, so the
   repository an earlier release named keeps its issues open. Whoever answers
   sends the release's object files, build configuration, linker scripts and
   core source.
8. Nothing about this computer leaves it. The tool scans each firmware image and the
   notes for absolute paths under the home folder or the checkout, the user
   name, the host name, `.build/private`, `private-books` and e-mail addresses
   that are not in `NOTICES.txt`. It builds these patterns when it runs, so no
   private string is committed.
9. Qualify each selected device from its own last official release, with a
   book in progress. On the upgrade journey, check Home still shows the same
   title, progress and cover and Read opens the saved page. On its bench
   unit, install the same candidate over its previous release, check a
   VALID boot and Home, then confirm Read opens the saved page. Complete
   any physical acceptance reserved for the owner. A first release for a
   device uses the starting version approved for that device's rollout.

### Steps

Use the tag CI made. These commands prepare an X3 release.

```sh
git fetch origin
git switch --detach vVERSION
python3 tools/firmware-build.py --clean --health-report
python3 -B tools/update_publish.py newt --target xteink-x3 --out .build/release/bench-VERSION
# Complete the simulator journey and bench install and record their receipts.
python3 -B tools/release_publish.py --targets xteink-x3 \
  --bench-receipt .build/release/bench-VERSION.json \
  --simulator-receipt .build/release/simulator-VERSION.json
# The owner or designated Lead repeats the command with --publish.
```

The publisher finds clean firmware and identity receipts in the target
build output by default. Override them with `--image [TARGET=]PATH` and
`--receipt [TARGET=]PATH`.
With more than one target, qualify every supplied path with its target ID.

Install the pair for each target from its card or with the applicable bench
procedure. On X3 the running build's bridge can stage the pair in
`Newt/Update` from Home (see [Card write](dev-usb-bridge.md#card-write)).
Both puts must report `"result": "written"` before continuing.

Keep the bench receipt in a private JSON file.

```json
{"target": "xteink-x3", "version": "0.16.0", "build": "0123456789ab",
 "from_version": "0.15.0", "bin_sha256": "<as update_publish.py printed>",
 "manifest_sha256": "<as update_publish.py printed>", "boot": "VALID", "home": true}
```

The simulator receipt has the same target, candidate identity, starting
version and digests. In place of the bench outcomes it has
`"home_matches": true` and `"saved_page_matches": true`. Both receipts cover
the manifest used to qualify the device. X3 uses format 1 and A4 uses format 2.

A4 qualification does not enable stable publication. The publisher still
refuses stable A4 releases. For a [factory-slot bench install](bench-flash.md#eego-a4),
keep the passing install receipt with `"boot_proof": "factory-slot-readback"`,
`"boot": "VALID"` and `"home": true`. It records the format-2 manifest digest
separately from the reviewed candidate directory's manifest digest. A boot
from stock has no Newt starting version and cannot qualify an upgrade.

Use `--bench-receipt eego-a4=PATH` for that receipt. The existing
`--simulator-receipt eego-a4=PATH` takes the separate journey receipt.
For a physical A4, start with a book in progress, update over Wi-Fi, check
the same title, progress and cover on Home, then open Read and check the
saved page. Record `"kind": "physical-ota"`, the six identity and starting
version fields above and both journey outcomes. An A4 simulator journey
uses `"kind": "simulator"`. X3 still requires its simulator journey.

Both A4 receipts must name the same starting version. For the first stable
release use the owner-approved soaked nightly in `X.Y.Z-dev.YYMMDDHHMM`
form, for example `0.14.2-dev.2612160342`. Verify the soak separately.
After that, use the exact previous stable version for that target, as on X3.

The dry run reads the inputs, prints the plan and renders the notes. Review
the notes before adding `--publish`. The publisher stages the checked files in
a new directory (default `.build/release/vVERSION`), then creates a private
draft or resumes one whose title, notes, flag and assets match.

The draft readback checks the exact asset set, including duplicate names,
sizes and SHA-256s. It gives the original GitHub JSON to the parser source
from X3 releases v0.12.0 through v0.14.1. Those parsers must bind only the two
original names and accept the downloaded format-1 manifest when X3 is
included. All target-named assets are at least 16 bytes in name length.
The drafter checks the 512 KiB body limit, including the single-release list
used by Test builds. The X3 mark bytes and manifest format stay fixed, and
the version fits the 23-character identity field.

Once those checks pass, the publisher makes one PATCH with `draft=false` and
the chosen `make_latest` value. It then reads the published release by ID and
checks its tag, flag and assets. For stable releases it also checks that
`/releases/latest` serves that release and its exact assets. The install
page follows GitHub Latest.

The first stable release with target-named assets is X3-only. Its release
acceptance includes a bench X3 upgrading over Wi-Fi from v0.14.1 through
GitHub. A4 remains excluded from stable distribution and the public installer.

### When a step fails

- No tag, or the tag names another commit: `git fetch origin`. If CI has not
  tagged the release yet, see [Tag the release](#tag-the-release). Rebuild
  from the tag itself.
- Dirty build, or the image differs from its receipt: rebuild clean from the
  tag. Never edit a receipt.
- A host detail in a firmware image or the notes needs a fix in a new version.
  For example, map a `__FILE__` path with `-ffile-prefix-map`. The tagged
  build stays immutable.
- `NOTICES.txt` missing or still a draft: resolve it in the source (the owner
  approves license text) and release a new version.
- Fix a failed bench or simulator check in a new version. Keep the failed
  version's source tag.
- A published release already exists in the repository, or the tag does in
  any repository other than `VargasDevelopment/newt` (where CI makes it): that
  version is taken for good. Release a new version. In
  `VargasDevelopment/newt` a missing tag, or one on another commit, is the
  first case above.
- The tool refuses a draft with the wrong assets and names the differences.
  The Lead deletes the private draft by hand
  (`gh release delete vVERSION --repo REPOSITORY`, as the refusal prints, or
  the web page), checks the assets, and reruns `--publish`.
- If draft creation fails, rerun `--publish` with a new `--out` folder.
  The rerun resumes a matching draft and refuses a partial draft.
  `gh` deletes a draft whose upload fails.
- The draft's files differ after upload: the tool stops before publishing.
  Delete the draft by hand as above and rerun.
- The publish PATCH fails or its answer is lost: the tool reads the release
  back. Published means success. Still a draft means nothing is public: the
  tool reports it and stops; rerun `--publish` to resume it. If even the
  read-back fails, look at the release page: a draft resumes on rerun, a
  published release stands.
- The `/releases/latest` check fails: the release is public. Never delete or
  edit it; tell the owner, and fix it in a new version.

### `newt-releases`: releases before launch

Until v0.2.0 the source repository was private, so releases went to
`VargasDevelopment/newt-releases`. v0.2.0 went to both (`release_publish.py
--hop`): devices on older releases find it there, install it, and from then on
read this repository. Publish nothing more there.

Never archive `newt-releases`. Its releases promise source on request through
its issues for at least three years, and archiving makes issues read-only.

## Nightly test builds

Devices with the hidden Test builds setting on read their target's test pointer
(`https://readnewt.com/updates/1/<target>/test.manifest`), while installed
legacy X3 readers read `GET /repos/VargasDevelopment/newt/releases?per_page=1`,
the newest release, pre-releases included, instead of `/releases/latest`. CI
gives them a nightly test build of `main` as a GitHub pre-release. It carries
the X3 legacy pair, named X3 and EEGO A4 assets, and `NOTICES.txt`.
A4 is available for development testing only. It has no stable release or
public installer and is not officially supported.
Devices with Test builds off see only stable releases. A nightly has had no
bench or hardware check.

**Saved-data compatibility for return.** Before changing a durable writer or
the meaning of its payload, review `official_return::MINIMUM` in
`rust/core/src/official_return.rs` and its compatibility vectors. This includes
meaning changes that keep the record version, such as packed resume settings.
If the current official release cannot read the new data, raise the compiled
minimum to the first compatible release and update the vectors in the same
change. Until that release is published, Check must refuse a return and keep
the nightly. Review all authoritative formats (preferences, progress, resume,
statistics, scalar settings, Wi-Fi, apps and sample state), not layout caches.

**When.** Public CI's `nightly` job runs after the `gate` job passes on a
push to `main` by `VargasDevelopment`, or on a manual run by that account
(Actions, "Public CI", Run workflow on `main`). A push builds a nightly only
when an image input changed or the newest published nightly lacks either
target's named pair or the X3 legacy pair. With complete assets, a change
only to `.github/`, `docs/` (but for the `docs/toolchain-*` locks, which choose the firmware
toolchain), `installer/`, `tests/`, `rust/tests/`, `rust/host/` or a
top-level `*.md` gets none. Only a nightly GitHub shows published for its tag
counts: a tag whose publish failed, or that has only a draft, never
suppresses the next one. A manual run always builds one. Runs wait their turn
one at a time (`concurrency` with `queue: max`, so a later-queued run never
replaces a pending one). A run whose commit is no longer `main`'s tip builds
and publishes nothing; the newer commit's own run does.

**Version.** `<next>-dev.YYMMDDHHMM`. `<next>` is the patch after the core
of the version `main` declares (`0.5.0` gives `0.5.1`, and `0.5.1-rc.1` gives
`0.5.2`). `YYMMDDHHMM` is a fixed-width 10-digit UTC timestamp, such as
`0.5.1-dev.2611251500`, so GitHub's descending text order for
`/releases?per_page=1` matches SemVer order and ranks above historical
`<next>-dev.YYYYMMDD.N` tags. Existing tags and draft releases' tags count as
taken (a run that stops because `main` moved on keeps its private draft, which
the Lead may delete by hand): a tag is never reused, and a stamp behind an
existing one is refused. If two runs land in the same UTC minute, `stamp`
waits once until the next minute, rechecks `main`'s tip, tags and drafts, and
refuses if the new minute is still taken.
Devices hold at most 23 characters of a version (the image's identity block,
the manifest and the seen-build record), so the stamp and the publish refuse a
longer one; the job fails rather than cut it.
A future two-digit patch number (`v0.5.10` vs `v0.5.9`) still carries the same
GitHub text-order hazard in the core version.

**How.** `tools/nightly.py stamp` writes the nightly version into `.cz.toml`
and `firmware_version.h` and commits only that change on top of `main`'s tip,
then tags that commit `v<version>` (annotated, naming its source). No branch
carries the stamp commit, and the release gate refuses a nightly version on
any branch. The job builds both targets twice, once from the original commit
and once from the stamp. X3 uses `tools/firmware-build.py --clean` and adds
`--health-report` for the stamp. A4 uses `tools/firmware-build-a4.py
--wifi-update`, which always builds clean and writes the `a4-wifi-update`
identity receipt. Only the application image ships. It must fit the A4 app
slot's 4,718,592 usable bytes. Each target's image size must stay the same
across the stamp because its version occupies fixed-width fields. Then CI
runs `tools/release_publish.py --prerelease --targets xteink-x3,eego-a4
--publish`, which holds a nightly to every release rule except these:

- It must be exactly a stamp of a commit on `origin/main`'s first-parent
  history, not itself on it, and it must carry the pre-release flag. Only a
  `-dev.` version may, and a nightly never goes to another repository.
- It must include X3 and requires a clean build receipt for every included target.
  Bench and simulator receipts are required only for stable releases.
- Its notes are short: a Test build heading, the source commit and its
  subject, and a compare link from the last release, then the build's
  identity for each included device and a line for each absent device. No What's new.
- Its release state comes only from release objects addressed by tag or
  id, never a list position or `/releases/latest`. Every check, including
  the uploaded draft's assets, runs before the one step that cannot be
  undone: the tool pushes the tag itself, after confirming `main`'s tip is
  still the stamp's source (otherwise it publishes nothing and the draft
  stays private). It publishes with `make_latest=false`,
  then reads back only the release it created, by id: its tag, the
  pre-release flag (GitHub never makes a pre-release Latest) and exact assets.

The job's token does not trigger release workflows. Only after publication
and readback does the job call `READNEWT_DEPLOY_HOOK`. It polls the live
test pointers for the published version and exact manifest SHA-256s. The
X3 pointer is required. While A4 test delivery rolls out, only a 404 can
stand in for its pointer. An incorrect pointer fails the job.

If the refresh fails after publication, rerunning the failed push job can
skip the unchanged nightly and its refresh. Run the readnewt.com workflow
manually instead. It checks stable delivery, so also compare each live
test pointer with its published manifest. Leave the release and tag intact.

A stable release published while a nightly is in flight may sit below that
nightly for devices with Test builds on, until the next nightly, built on the
new release, outranks it. The install page follows only published releases
(`release: released`), which a pre-release never fires, and the release tag
tooling and `cz bump` ignore nightly tags. CI keeps every nightly; nothing
deletes one. A run that stops before its tag push leaves at most a private
draft. If the publish fails after the tag was pushed, the tag stays without a
release; rerun the workflow (or the next push that changes the image), which
builds the next minute's stamp.

## Install page

The install page ([installer/README.md](../installer/README.md)) is served by
[readnewt.com/install](https://readnewt.com/install/), Newt's public home. A
web page cannot download a release asset itself: GitHub answers every step of a
release download (github.com's two redirects and the asset host) without an
`Access-Control-Allow-Origin` header (checked 2026-11-05 with an `Origin:`
header), so a browser refuses it. The site therefore carries its own copy of the
latest release's `newt.bin`, `newt.manifest` and `NOTICES.txt`, which its build
fetches and checks.

`.github/workflows/readnewt.yml` starts that site's rebuild on each published
stable release and by hand. It checks the live installer manifest version
and, for a release with named X3 assets, the live X3 stable pointer byte for
byte against the release manifest. With a named A4 manifest it also checks
the A4 binary is present, compares `updates/1/eego-a4/stable.manifest` byte
for byte and checks the version in `install/firmware/eego-a4/newt.manifest`.
Manual runs discover the manifest from the latest release. It shares `READNEWT_DEPLOY_HOOK` with the nightly
job. This secret can only start that build. If it
fails, the site keeps offering the previous release: rerun it in Actions, and
read the site's build log if it fails again. To try the same page locally, see
`installer/README.md`, "Try the site locally".

The page's old address, `https://vargasdevelopment.github.io/newt/`, is the
public repository's GitHub Pages. `.github/workflows/install-page.yml` publishes
a redirect there (`installer/redirect/`), so old links keep working. It has no
firmware and does not change with a release. To put the page itself back there,
run that workflow by hand from a tag that still builds it (v0.8.1 or earlier):
`gh workflow run install-page.yml --ref v0.8.1` carries the latest release.

## Releases in the public repository

- **Who.** Prepare each release as a pull request (What's new and the version
  bump). Only the owner or the explicitly designated engineering Lead may
  merge it once the required reviews, gates and merge acceptance pass. CI tags
  the release merge. Only the owner or designated Lead publishes after building
  from that tag, passing each target's bench and simulator checks and meeting all publication
  requirements. The owner performs any physical acceptance reserved for them
  before the merge or publication it gates. CI publishes only nightly test
  builds ([Nightly test builds](#nightly-test-builds)).
- **Outside contributions.** A pull request from anyone, forks included, runs
  public CI ([CI.md](CI.md), "Public CI") with a read-only token and no
  secret: the same gate as the owner's own work, at the local tier (every
  positive test plus the negative controls of the tests it changes). Every
  commit but a merge must be a Conventional Commit, which the gate checks,
  and firmware changes follow the same memory policy and records. The owner
  or designated Lead merges with GitHub's default subject and both parents.
- **Trust.** HTTPS to GitHub and the manifest's SHA-256. Releases are not
  signed or attested: a signing key would be one more credential to guard,
  and the notes, the manifest and the tag already name the exact source
  commit, build ID and image SHA-256, so anyone can rebuild and compare.
- **What stays manual.** Preparing a release, the bench and simulator checks and their
  receipts, publishing (`release_publish.py --publish`) and Pages settings.
  CI uses its short-lived token for the release tag, the nightly tag and its
  pre-release, and the Pages deployment. After stable and nightly publications
  CI also starts readnewt.com's build. The one stored
  secret only starts that build ([Install page](#install-page)).
