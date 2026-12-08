# Releasing

Follow this guide for Hayate Reader and Hayate Library releases after 0.1.3.

## Versioning, compatibility, and responsibilities

- Release Reader and Library with the same version on the same day, even if one app has no changes.
- Explain in that app's release notes that the update keeps the versions in sync.
- Use `X.Y.Z` versions, incrementing Y for new or changed features (for example, `0.1.x` → `0.2.0`) and Z for bug-fix-only releases.
- After release, keep reading saved files from older versions and use `shared-format/vectors/` to keep the shared formats consistent across the apps.
- Avoid breaking saved-file compatibility, but if a break is unavoidable, increment Y and document it in the release notes.
- Published releases are immutable, so only the release description can be edited and distribution files and tags cannot be replaced or deleted.
- The maintainer is the repository owner (hayatedayon), and users are people who use the app.
- Agents can make changes and commits on work branches, run tests, and prepare drafts.
- The maintainer pushes, merges PRs, manages tags, edits release descriptions, and deletes remote branches personally or explicitly authorizes an agent to perform the specific action.
- Get permission for each action and ask again for subsequent actions.

## From release candidate to final release

- To invite testing before the final release, especially from macOS users, publish `vX.Y.Z-rc.N` as a GitHub prerelease.
- Ship the macOS dmg, the Windows and Linux portable archives, and the Linux AppImage for an rc, and skip MSI, NSIS, deb, and rpm installers.
- Before publishing the first prerelease under this policy, set the version to `0.2.0-rc.1` on a trial branch, run the [Release workflow](../../.github/workflows/release.yml) manually, and check the dmg's `Info.plist` version, the version shown in the app, and whether the portable archives and AppImage build.
- Open the prerelease notes by saying that this is a test release and the final release will replace it.
- Testers report their results in an issue using [Release candidate feedback](../../.github/ISSUE_TEMPLATE/rc_feedback.yml) with the version, OS and CPU, what they tried, and what happened.
- Allow about one week for testing, with the maintainer deciding how long to wait based on the reports.
- If you fix a bug found in an rc, publish `rc.N+1`.
- If there are no fixes, release the same code as the last rc with a version-only commit.
- State in the final release notes that only the version has changed since the last rc.

## Release steps

### 1. Create the work branches

In both repositories, create `work/release-X.Y.Z` from `main` and commit changes to that branch.

### 2. Update user documentation

Reflect user-visible changes in [README.md](../../README.md), [README.en.md](../../README.en.md), [docs/usage.md](../usage.md), and [docs/en/usage.md](usage.md), revising the Japanese with tsuzuri before updating the English as described in “English documentation.”
Update [CONTRIBUTING.md](../../CONTRIBUTING.md) when the project structure, development commands, or CI jobs change.

### 3. Bump the version

Set the same version in `package.json`, `package-lock.json`, `Cargo.toml`, `Cargo.lock` and commit the change as `chore(release): バージョンを X.Y.Z に上げる`.

### 4. Open the PR

Title the PR `chore(release): X.Y.Z を公開する` and use the same body as the merge commit, written with tsuzuri as described in “Commit messages.”

### 5. Check whether the release can proceed

Meet every condition below before proceeding.

- All PR CI checks pass, and if an E2E check passes on a rerun, investigate why it failed initially. If the cause is unclear, report it to the maintainer and ask for a decision.
- Run the app to verify changed features as described in the testing section of [AGENTS.md](../../AGENTS.md).
- Check out each app's final release commit and run `npm run check` to verify that `shared-format` matches across them.
- Measure performance as described in “Performance figures on the product site” and verify that this release is no slower than the previous release.
- Use `gh workflow list --all` to check that scheduled workflows are `active`, and use `gh workflow enable <file name>` to restore any marked `disabled_inactivity`. In public repositories, scheduled runs stop after 60 days of inactivity.
- Run the Release workflow via `workflow_dispatch` on the latest commit of `work/release-X.Y.Z` and check that the arm64 and x64 macOS startup jobs pass. Have someone view `screen.png` in the `macos-smoke-macos-arm64` and `macos-smoke-macos-x64` artifacts and check that the app draws its window in both screenshots.

### 6. Merge the PR

After the maintainer confirms, create a merge commit on `main` with `gh pr merge --merge --subject "chore(release): X.Y.Z を公開する" --body-file …`.
Avoid squash and rebase merges, and check that CI on `main` passes after merging.

### 7. Tag and publish the release

Get the maintainer's confirmation immediately before placing an annotated `vX.Y.Z` tag on the merge commit.
Use `Hayate Reader X.Y.Z` or `Hayate Library X.Y.Z` as the tag message.
Pushing the tag starts the Release workflow, which runs CI, builds, and publishes the release.
The tag run copies the apps out of the arm64 and x64 dmg files from the same run, then automatically checks that `CFBundleShortVersionString` in `Info.plist` matches the version in `package.json`.
It then launches each app and waits up to 60 seconds for a window to appear; the check fails if no window appears or the app exits before then.
Publication waits for both startup checks to succeed, and the checks save the `screencapture` screenshots, window lists, and app logs as artifacts whether they succeed or fail.

### 8. Post the release notes

As soon as the Release workflow succeeds, the maintainer runs `gh release edit vX.Y.Z --notes-file …` to replace the temporary description with the notes written with tsuzuri as described in “Release notes.”

### 9. Verify the published release

Use `scripts/verify-release.sh <version> <merge commit>` to check the following.

- The release is immutable and is not a draft, and a final release is not marked as a prerelease.
- The tag points at the merge commit.
- The release attaches only distribution files, and `SHA256SUMS.txt` agrees with GitHub's digests.
- `gh release verify` and `gh attestation verify` pass for the provenance of the distribution files, the SBOM attestations for those files, and the provenance of the SBOM files themselves.

### 10. Keep the drafts and records

Keep the commit, PR, and release-note drafts and their tsuzuri records outside the repository, with the draft text matching what was published.

## Problems after publication and failures in one app

### If you find a problem after publication

1. After the maintainer confirms, use `gh release edit` to add a warning in Japanese and English at the top of the affected release's notes explaining the symptoms, who is affected, and any workaround. Add a link to the fixed release once it is available.
2. Increment Z and ship the fix promptly, then name the affected version under “Bug fixes” in the new release notes.
3. If data might be lost or corrupted, also warn users in `README.md` and `README.en.md` until the fixed release ships, then remove the warning.

### If only one app's release fails

- If the run fails before it creates a release, fix the cause, get the maintainer's confirmation, then delete and recreate the tag and release the same version even if the other app has already shipped.
- If published distribution files have a problem, follow “If you find a problem after publication” and increment Z and publish a patch release for both apps.
- If the apps cannot ship on the same day, say at the top of the first app's notes that the other app has yet to ship the same version, then replace that notice with a link when it ships.

### If a release already exists for the tag

If the tag already has a draft or published release, the publish job fails without changing the existing release.
If the job fails while attaching distribution files or publishing and leaves a draft, inspect that draft.
Get the maintainer’s permission, delete only that draft, and then rerun the Release workflow.

## Commit messages

Follow [Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/).

| Type | Use it for |
| --- | --- |
| `feat` | Adding or changing what users can do |
| `fix` | Fixing a bug |
| `perf` | Improving speed or memory use |
| `refactor` | Restructuring code without changing behavior |
| `test` | Changing only tests |
| `docs` | Changing only documentation |
| `build` | Changing dependencies or build settings, including Dependabot updates |
| `ci` | Changing workflows |
| `chore(release)` | Bumping the version or preparing a release |
| `chore` | Tools and templates that are part of neither the app nor CI, such as `chore(scripts)` for release verification and measurement scripts, and `chore(github)` for issue templates |

- Use a scope such as `reader`, `library`, `reading-log`, `storage`, `webview`, `e2e`, or `release` to indicate the area changed, and omit it for broad changes.
- Write the subject in the Japanese plain form (常体), end it with a verb such as “〜する” without a period, and follow the pattern in `fix(reader): ビューの描画完了まで移動先と到達位置を保持する`. The subjects of Dependabot's commits and the auto-merge commits are the English ones that Dependabot writes (see “Dependabot PRs”).
- Write the body in the Japanese plain form (常体) and explain the problem and its cause, how you changed it, and how you checked it, including test types and counts.
- For a breaking change, such as an incompatible saved-file format, mark the type with `!` and include a `BREAKING CHANGE:` footer.
- Write every commit message with tsuzuri and keep the records outside the repository, since a merge commit keeps work-branch commits in `main`. Dependabot's commits and the auto-merge commits are the exception described in “Dependabot PRs.”
- Fold temporary local commits such as fixups into their intended commits before pushing.
- Use two paragraphs for the release merge commit body, with the main changes and their reasons first and the tested operating systems and test counts second.
- Keep references to work-branch-only commits and private records out of public messages and documents.

### Co-author credit for agents

For an agent-authored commit, leave one blank line before the co-author line at the end of the message and use the name of the model that actually wrote it.
If several agents contributed, add a line for each.
For Claude, use the model name as displayed, including its leading `Claude`, as in `Claude Opus 5.5`.

| Agent | Co-author line | Example model name |
| --- | --- | --- |
| Claude (Claude Code) | `Co-Authored-By: <model> <noreply@anthropic.com>` | `Claude Opus 5.5` |
| Codex | `Co-Authored-By: <model> (Codex) <noreply@openai.com>` | `GPT-6.2-Sol` |
| Antigravity | `Co-Authored-By: <model> (Antigravity) <noreply@google.com>` | `Gemini 4 Neon` |
| OpenCode | `Co-Authored-By: <model> (OpenCode) <noreply@opencode.ai>` | `Qwen3.8-Flash-Next` |

## Release notes

Write Japanese first, then `---`, then English, and present the same content and conditions in a courteous tone using short paragraphs and lists.
Describe what changes for users in terms they can understand.

### Sections

Follow the table from top to bottom and omit sections marked “when applicable” if there is nothing to include.

| Section | Include | Source |
| --- | --- | --- |
| One opening sentence | App name, version, and the biggest change | — |
| Before updating (when applicable) | Required upgrade steps, effects of downgrading (for example, per-book settings in 0.1.1), or changes to supported operating systems or their versions | Compatibility changes |
| Security (when applicable) | Fixed vulnerabilities and their impact, including dependency updates that address a CVE | `fix`, `build` |
| New features (when applicable) | What users can now do | `feat` |
| Improvements (when applicable) | Changes in speed, memory use, or usability | `perf`, behavior-changing `feat` |
| Bug fixes (when applicable) | See “Writing about bug fixes” | `fix` |
| Known issues (when applicable) | Remaining bugs and workarounds | — |
| Download and first launch | A table matching environments to downloads, and a link to the installation instructions | — |
| Verification | Link to the release workflow run, separate accounts of what was checked on actual devices and the CI results | — |
| Verifying distribution files and SBOMs | Links to `SHA256SUMS.txt`, the `.cdx.json` for the OS and CPU, and the verification section of `SECURITY.md` | — |
| Link to all changes | See “Checking the notes against commits and adding links” | — |

### Writing about bug fixes

- Use the user's terms to describe the conditions and symptoms, and record the internal cause in the commit message. For example, “Fixed a thin line between pages that could appear in two-page views of fixed-layout books or comics, depending on the zoom level or window width.”
- Say when a bug occurred only on a specific OS or with a particular book format.
- Always list data-related bugs such as lost or duplicated records first, and include anything users need to do, such as checking their data or reconfiguring settings.
- Omit bugs introduced and fixed within the same release, and user-invisible changes such as `fix(ci)`, `fix(e2e)`, and `test`.
- Write one item per symptom, grouping commits that fixed the same symptom and separating different symptoms fixed by a single commit.
- Link to the issue if there is one.

### Dependency updates

- Cover only the dependencies that ship with the app, including npm and Cargo dependencies and bundled components, and omit tools used only in workflows, such as GitHub Actions.
- Describe updates that include security fixes, such as CVEs, under “Security.”
- When updates to WebView, Tauri, Slint, or similar dependencies change appearance or behavior, describe those effects under “Improvements” or “Bug fixes.”
- Omit other dependency updates.

### Checking the notes against commits and adding links

- Before writing the notes, list every commit since the previous tag in a table using `git log vPrev..HEAD`.
- For each commit, record where it appears in the notes or why you omitted it, such as CI-only changes, a bug introduced and fixed in the same release, or a change users cannot see, and keep the table with the draft notes outside the repository.
- Pin each link to a document or file to the appropriate tag (for example, `blob/vX.Y.Z/…`).
- End both language versions with a link comparing the last and current versions, using equivalent forms such as `**[0.1.2 からの全変更](…/compare/v0.1.2...v0.1.3)**` and `**[All changes since 0.1.2](…/compare/v0.1.2...v0.1.3)**`.
- If a release only keeps the versions in sync, say so and link to the other app's release.
- Follow “English documentation” below when writing the English notes.

## English documentation

Apply these steps to the English release notes and English documentation, including `README.en.md`, `docs/en/`, `site/en/`, and English paragraphs in `CONTRIBUTING.md`.

1. Write the English version once the Japanese is settled, matching its sections, items, and conditions without adding material.
2. When the Japanese changes, update the English in the same commit and PR.
3. Have a reader with no prior context (such as Sonnet or Qwen) compare the conditions, numbers, versions, links, and steps across languages, then correct any discrepancies. Keep the comparison results outside the repository.

## Performance figures on the product site

These steps apply to the Japanese and English versions of the site's measured performance figures in `stats` and `stats_note` in `scripts/landing/content.py`.

- Measure for every release, and stop the release and tell the maintainer if it is slower than the previous release.
- Use the same virtual machine, tools, books, and steps, taking the median of five timing runs after discarding one warm-up run and the RSS range during 40 round trips between the start and end of the list.
- Keep the tools in [`scripts/measure/`](../../scripts/measure/README.md) and pass the locations of the books (a roughly 225 MB CBZ or a 20,000-book library) and builds as arguments. Describe how to make or obtain the books and keep the book data out of the repository.
- Keep the raw measurements and the table comparing measurements with the previous release outside the repository.
- Update the figures and the version in the accompanying note if performance changes by at least 5% from the previous release or if the release includes a `perf` commit.
- Update the figures in the release PR, rebuild `site/` with `python3 scripts/landing/build.py`, and commit it. Keep figure updates out of regular PRs, because `pages.yml` publishes `site/` as soon as it lands on `main`.
- In “Improvements” in the release notes, show the previous and current figures and say that you measured them under the same conditions.
- Skip tsuzuri if only the figures and version change, use it for prose changes, and follow “English documentation” for the English update.

## Dependabot PRs

- Every Monday at 09:00 JST, Dependabot opens one PR per kind of dependency listed in `.github/dependabot.yml` that groups the minor and patch updates, and proposes only versions that have been published for 7 days.
- Once `CI success` (including the E2E tests) passes, the auto-merge enabled by `dependabot-auto-merge.yml` brings the PR into `main` as a merge commit.
- The merge commit's subject is the PR title (the English `build(deps): …` that Dependabot writes) and its body is empty.
- Dependabot's commits and the auto-merge commits are exceptions to the Japanese subject rule and the tsuzuri rule in “Commit messages.”
- Write the commits that a person adds to a Dependabot branch (for example, to regenerate the license list) under the same rules as any other commit.
- A PR whose CI fails is not merged automatically.
- If Third-party licenses fails, fix it by following [CONTRIBUTING.md](../../CONTRIBUTING.md#依存の更新--updating-dependencies) and push, and the auto-merge proceeds once CI passes; investigate any other failure by hand.
- Updates that need review, such as major updates, arrive as one PR per kind of dependency, in a group whose name ends with `-review`, and are not merged automatically.
- Read the changelogs and breaking changes, use the list from `npm run deps:update` too, apply the updates one at a time on a work branch, and close the PR when you are done.
- Opening a PR per update would run the whole CI each time, so the updates are grouped per kind of dependency.
- If an update includes a security fix, increment Z and release it without waiting.
- An auto-merge commit is created with the workflow's token, so CI does not run automatically on `main` after the merge (a GitHub limitation); the PR's CI has already checked it, and the CI that runs for the release tag covers everything again.
- Also list Dependabot's commits and the merge commits in the reconciliation table for the release notes, and follow “Dependency updates” under “Release notes” to decide whether to write about them.

## Where the rules live

- Keep the main guide in `docs/RELEASING.md` and the English version in `docs/en/RELEASING.md` in both repositories.
- In `AGENTS.md`, direct agents to read the guide before working on a release, commit messages, or release notes.
- Keep a summary and links to the guide in the “Releases” section of `CONTRIBUTING.md`.
- Use identical wording across the repositories except where the guide discusses version files or distribution files, and update the corresponding guide in the other repository on the same day.
- Keep using `.github/release.yml` and the Release workflow's `--generate-notes` for the temporary description, and keep the release notes outside the repository.
