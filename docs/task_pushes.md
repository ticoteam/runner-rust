# Task push counts

Previously the rewrite never reported pushes in completions. The [reference](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2126-L2132) reports them only with a provider and current support for `run_pushes`. The count is useful when several tasks work in one clone. A change in the hash of a tracking ref cannot distinguish a local push from a fetch.

The follow-up [turn driver](../src/turn.rs) records whole Unix seconds at entry, checks the provider and current support after execution, and requests the runner's worktree list. It keeps claim links if that lookup fails. A nonempty observation goes into the stored completion. A retry uses the stored bytes and key. An empty observation, unavailable provider or disabled feature omits the field.

The [reader](../src/jobs/worktrees/pushes.rs) matches paths to ready local task registrations, then checks the repository seals, linked checkout and attached branch. It accepts a claimed path alone. A listing must match both the bot owner and the task. Each path contributes at most once. It considers the branch of the checkout under origin and a distinct same-name tracking branch if configured. It counts only Git's exact push update subject at or after entry, up to 1,000 per path. No remote operation is needed to count.

## Verification

The checks below passed on [49dc9b1 x64](https://github.com/ticoteam/runner-rust/actions/runs/52387023551). The full run failed a separate cleanup control.

* [Backup fixture](../tests/backup_parity.rs) exercises [a_turn_counts_only_its_own_tasks_pushes](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L2934). A sibling pushes its own branch and main, a second clone advances the task branch, and the original only fetches. Two subsequent local publications should count twice despite duplicate links. A future threshold, wrong owner or task, unsafe path, inconsistent registration and detached checkout must contribute nothing.
* [Managed tests](../tests/live_features.rs) hold a synthetic Antigravity turn after partial output. The test peer publishes during the turn. A live feature change controls the completion. The loopback hub stores it, holds its reply through another push and feature change, then loses the receipt. The test checks the exact key and bytes on retry. A restart case also refuses the listing, provides only a path on the claim, and stops the first runner while the response is held. The second process must repeat the stored completion without another start or listing. Separate cases exercise disabled and empty results and a mismatched harness without a provider.
* The reader’s unit tests cover exact subjects, the inclusive timestamp, count cap and branch selection.

## Differences and limits

This implementation requires a known task registration. The pin can observe other linked Git directories. The sealed repository fixture does not edit upstream configuration to track main. The sibling test moves main and the branch-selection unit checks its exclusion. Additional remote names, a missing reflog, a branch change during inspection and a real provider executing Git remain unproved. These tests use local peers in a temporary directory. An actor pushing the same destination branch from a sibling checkout can create indistinguishable reflog evidence. Whole-second resolution also admits an earlier push in the same second. Missing or unreadable logs, output over the Git reader limit, or the five-second inspection timeout may lose counts. The listing has a separate two-second limit.
