# Pilot measurement

Use task and thread metadata already available to the Coordinator. One run spans the Coordinator thread, including retries, reroutes and pauses. Keep child task IDs distinct from T3 turn IDs. Associate each attempt with role, requested and executed model where known, and candidate reference. Never copy sensitive inputs or full logs into the summary.

- Elapsed: first Coordinator start to first explicit handoff confirming technical QA and app release. Use T3 timestamps. If the end is pending, mark it pending and let Lead complete the value on receipt. Exclude subsequent human wait. Report uncovered intervals as unknown, never zero.
- First verdict: retain the original independent result even when a faulty check is corrected. Count one repair cycle per product revision responding to defects, regardless of finding count.
- Record rechecks without product changes, quota fallbacks and later confirmed escapes separately. Derive per-stage times on request. Do not add overlapping intervals.

Append one line to the existing result. No new reporting task.

`task | skill revision | candidate | elapsed | first verdict | repair cycles | optional rechecks and fallbacks`
