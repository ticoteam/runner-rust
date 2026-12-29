# Synthetic bot templates

This experiment covers the [pinned product file contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/product_files.rs), including the placement decisions in [sessions](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs). The [catalog service](../src/catalog.rs) implements the relevant decisions of the [setup helper](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/catalog_job.py) and [file updater](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/clients/catalog.py) directly in Rust. The [Git operations](../src/jobs/worktrees/catalog.rs) use the existing disposable repository fixtures and their locks. No templates ship with this runner.

## Fixture

Set `integrations.catalog` in the synthetic runner configuration to an object like this one. Omitting it leaves the service disabled. Changes to the fixture take effect on the next engine start.

```json
{
  "runner_id": "fixture",
  "release": "2.0.0",
  "names": { "company_name": "Example Lab" },
  "templates": {
    "assistant": {
      "bootstrap": true,
      "files": {
        "AGENTS.md": "Welcome {{bot_name}} to {{company_name}}",
        "skills/start/SKILL.md": "Inspect synthetic files"
      }
    }
  }
}
```

For example, the supervisor can receive a row with `bot` set to `assistant`, `runner_id` set to `fixture`, numeric `generation` and a `config` containing `runtime` and `display_name`. The fixture repository name comes from `config.repo`, `worktree.repo`, `repository` or the default `fixtures/<bot>`. Use the same name for assignments and attempts. Only local owner/repository identifiers are accepted. The synthetic `history` field models present, empty or unknown history. Local history always takes precedence.

A heartbeat with fresh assignments can bootstrap while the runner accepts work. The service reads both instruction filenames. It will not replace an existing source or checkout to initialize a template. A fresh starter uses `config.materialize` and `config.template`. If its template was retired, the service uses `_base` and can construct instructions from the name and description. A setup error supplies a bounded readiness message in place of the generic missing checkout problem.

A turn checks for a new template once per bot and engine lifetime. The first attempt holds the same repository lock as fixture maintenance. File decisions use a SHA-256 content inventory in `.tico-template.json`. A changed offer replaces an untouched file. Edited files are kept and recorded against the declined offer. Built-in product files can be replaced after saving local edits in Git. Refreshes skip the company page and preserve a job description and mailbox when available. Changed paths and the inventory are committed separately from unrelated work. Refresh reports go only to the loopback hub, with a refusal treated as nonfatal.

A main turn attempts publication at the end of an acknowledged turn. A task lane waits for a pending refresh to become available in its source. Publication fetches the exact commit into a clean disposable source, fast-forwards main and synchronizes the mirror. A blocked task can exit on lease loss or interruption.

## Evidence

One delegated agent started at 2026-12-28 13:20 UTC. Implementation and tests were handed to the coordinator at 13:27 UTC. No builds, tests or formatting ran locally. The [catalog tests](../tests/catalog.rs) belong to the coordinated public GitHub-hosted verification workflow. Use its revision and logs for outcomes. Compilation, execution, elapsed test time and resource usage were unknown at handoff.

| Test | Behavior under test |
| --- | --- |
| `bootstrap_filters_assignments_and_prefers_existing_history` | Covers the reference eligibility test, legacy names, renamed Agent Ops, starter fallback, foreign assignments, placement with unknown history, an existing source and a legacy instruction file. |
| `failed_bootstrap_is_scoped_to_the_retry_window_and_placement` | Rejects traversal before seeding, replaces the missing-checkout message, and checks retry suppression, generation changes, the simulated 120-second interval and readiness recovery. |
| `refresh_only_once_preserves_edits_and_publishes_at_main_lane_end` | Checks the loopback report for additions, removals, updates and kept edits. A 404 leaves refresh successful. Checks protected company content, unrelated files, one attempt per start, publication timing, declined offers and a prerelease downgrade. |
| `unpublished_builtin_refresh_blocks_task_until_retry_and_honors_stop` | Checks built-in replacement with job and mailbox preservation, refusal to publish over a dirty source, cancellation on lease loss, successful retry and the refreshed file in a newly created task checkout. |
| `absent_templates_and_shared_copies_do_not_rewrite_or_repeat_reports` | Reports a missing template once, respects the existing missing marker and skips a shared copy. |

## Remaining coverage

* The fixture consumes explicit, preassembled text maps. It omits the Python process protocol and timeout, shipped release assets, layered template discovery, arbitrary ownership paths, onboarding service, manifest rewriting, generated company pages and OS identity changes. No real repository, account, credential or publishing service participates.
* Supported paths are restricted to instruction, manifest, settings, playbook, skill and knowledge files. The renderer bounds individual files to 1 MB, rendered content to 5 MB and a file set to 500 entries. Binary content, file mode fidelity, pre-inventory history reconstruction, legacy skill moves and reference rewriting remain open. An invalid inventory aborts that refresh. The legacy instruction filename is detected but migration is outside this service.
* The pending flag and retry table live in memory. Recovery from a crash between a write, commit and publication remains unproved. An inventory-only commit does not trigger an early task publication. No test establishes all interruption points, simultaneous competing placements, a moving source, staged edit conflicts, disposable burst sessions or timing equivalence with the reference. Existing registered task branches retain their contents. The new-task test creates its checkout through the fixture worktree API after successful publication.
* The [claimed-turn check](../tests/runner.rs) now verifies a new checkout in a heartbeat, starts the Codex fixture in that checkout, restarts with a different release and verifies the reported change reached the disposable source. It and the five direct checks [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52305323257). Retry timing uses the Tokio clock. It measures no elapsed performance.
