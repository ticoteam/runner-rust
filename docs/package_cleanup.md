# Package files during disk cleanup

This extends the [disk cleanup evidence map](disk_cleanup.md). The behavior comes from the pinned [package checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs#L851-L986), [credential rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs#L1033-L1061) and [file limits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/regular_file.rs#L7-L40). The implementation is in `src/disk_cleanup/safety.rs`.

The rewrite already checked wheel hashes in caches. It previously read the member as UTF-8, so binary files could never match. It also accepted a checksum anywhere in a temporary candidate, including outside an installed package. The scanner now distinguishes two cases.

* A cache containing a sign-in name such as `auth.json` can be removed when the exact relative path and current SHA-256 match a wheel RECORD or Cargo checksum list. The wheel check uses unpadded URL-safe Base64. The second scan rereads the bytes before removal. A failed check keeps the entire cache.
* For a temporary file the nearest installation determines membership. A simple relative RECORD path under `site-packages` or `dist-packages` can suffice without a digest. Under `node_modules`, the package manifest must match its directory name including any scope. An outer RECORD cannot override a missing inner manifest. The temporary tree still has to match the original fixture bytes. Browser files and private key names remain protected.

The pinned temporary wheel rule uses path membership alone. As a deliberate conservative difference, the rewrite checks every matching row it reads. It keeps the tree on a malformed row, a supplied digest other than the correct SHA-256, or a supplied size inconsistent with the member. This can retain valid installations using other digest algorithms. Hashless membership and npm names provide no evidence about edits made before the synthetic snapshot.

Metadata and cache member reads are limited to 1 MiB. On Unix these reads open the final component with no-follow and nonblocking flags and check the opened file type. The scanner examines up to 4,096 directory entries per cache lookup or 512 per temporary wheel lookup.

## Synthetic evidence

Run `cargo test --test disk_cleanup` on a trusted GitHub-hosted Ubuntu 24.04 x64 revision. Each test uses disposable files and synthetic disk pressure. No package manager, real home directory or credential is involved.

| Test in `tests/disk_cleanup.rs` | Expected result | Outcome at handoff |
| --- | --- | --- |
| `wheel_cache_rechecks_bytes_after_planning_even_if_size_and_mtime_match` | Remove the unchanged control and keep a same-size edit with restored mtime. Report a credential block. | Pending CI |
| `wheel_cache_requires_the_exact_member_and_never_exempts_browser_or_key_files` | Keep missing hashes, mismatched paths, stale hashes, cookies and private key names. | Pending CI |
| `wheel_cache_hashes_raw_bytes_and_requires_bounded_metadata` | Reclaim a listed binary member and preserve a cache with an oversized RECORD. | Pending CI |
| `temporary_packages_require_membership_in_the_nearest_installation` | Reclaim listed Python and scoped npm examples. Retain unlisted, loose, mismatched, nested and browser cases. | Pending CI |
| `temporary_wheel_membership_cannot_override_a_bad_digest_or_late_edit` | Reclaim a valid installation, preserve stale, malformed and conflicting digests and keep a later edit to a hashless member. | Pending CI |

The scanner remains conservative for credential directories, symlinks and loose token or key names in caches lacking checksums. Quoted CSV paths, directory scan limits, concurrent replacement of parent directories, changes after the final scan and non-Linux behavior remain unproved. Metadata is synthetic and local. A digest does not establish package provenance.

One delegated contributor worked on assignment 97. The first recorded checkpoint was 2026-12-28 15:23:25 UTC and the initial test checkpoint was 15:26:07 UTC. A review of supplied digests led to stricter temporary checks and a fifth test around 15:27 UTC. This interval excludes initial reading, final documentation and CI. Exact start, finish, model usage, cost, first compile and CI waits are unknown at handoff. No local builds or checks were run.

All five package cases passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52326401982) and [both ARM workers](https://github.com/ticoteam/runner-rust/actions/runs/52326402013) at 563bd28 on 2026-12-28.
