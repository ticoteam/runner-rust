# Runner development

This public repository is a development experiment. Keep the original Tico installation and upstream repository read-only. Use temporary directories, fake providers, a local test hub and synthetic data. Never use live accounts or release, enroll, install or deploy this runner. Keep private notes, sessions, raw usage logs, real credentials and machine paths out of Git and CI output.

## Compute

Keep work on the Mac lightweight. Never build locally. All builds, suites, broad checks, lint, benchmarks and intensive work run via GitHub Actions on standard GitHub-hosted public runners only. Use ubuntu-24.04 x64 for shared measurements and GitHub-hosted OS or architecture variants for platform checks. Short targeted local checks only, one at a time with one worker. Check hooks before pushing. Never bypass hooks. If GitHub-hosted runners are unavailable or a required hook would do heavy work locally, report it, pause that workload and continue the rest. These rules apply to every subagent and background job. Public cloud jobs must only execute trusted revisions, never arbitrary fork or PR content.

## Scope

Follow COMPARISON.md. Track every feature, test, omission and remaining gap. Use idiomatic design and keep the implementation independent. Preserve licenses and notices for any reused public material. No copies of the reference runner disguised as an adapter.
