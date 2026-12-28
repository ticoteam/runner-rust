# Codex thread and process lifetime

The [pinned managed examples](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L4737-L4859) distinguish a thread, a running process and the hub's admission of one prompt. I originally keyed the conversation by model. That forced a new thread on every model change. The managed example expects thread/resume.

Primary Codex turns now share the conversation slot across model and effort changes. A retained process still has to match both settings. Its replacement opens the same saved thread only after the old writer exits. The exact account, subscription, synthetic case, worktree, harness and audience boundaries still apply. Side sessions use their own keys. The legacy binding test adopts a shared row, saves a replacement, changes model and checks that a different profile and a private audience each see no thread. Existing rewrite state can migrate an exact old model and effort or a single unambiguous known effort for that model. A digest cannot recover arbitrary prior models.

The managed tests in [runner.rs](../tests/runner.rs) collect the outgoing protocol methods from the opt-in redacted capture and require the same nonempty thread ID on both start requests. The exit injections are limited to an owned synthetic child under explicit local fault configuration.

| Second admission | Expected second opening | Expected turn/start count | Result |
| --- | --- | ---: | --- |
| Healthy child | None | 1 | Completed |
| New model | thread/resume | 1 | Completed |
| Owned child terminated after keeper retrieval and before reuse check | thread/resume | 1 | Completed |
| Retained child terminated after the second hub acknowledgement | None | 0 | Failed |

A separate fixture exits immediately after flushing the terminal record. Its answer must complete. The checks cover the runner's writes, not direct observation of every provider read. The pre-admission fault occurs at checkout of the retained process. Idle expiry, provider-side token files and a process dying during an actual pipe write are outside these cases. No account credentials are involved.
