# Prepare for a build meeting

Use Node 22 in the platform checkout. The Rust service runs independently of these optional tools. No migrations or resets are required.

## Connect a calendar

Install the calendar reader once with `npm ci --prefix scripts/meeting-sync --ignore-scripts`. Copy the **public address in iCal format** from an already public Google team calendar. Keep private calendars private. For a local trial use an exported ICS file on stdin. Do not put private iCal URLs or credentials on a command line.

Preview the next 30 days without contacting Mission Control or Onshape.

```sh
node scripts/meeting-sync/run.mjs --calendar "$PUBLIC_CALENDAR_URL"
node scripts/meeting-sync/run.mjs --all --days 30 < builds.ics
```

A mixed calendar must mark timed builds with `[Robot]` in the title. Use `--all` only for a dedicated build calendar. The preview counts refresh times starting at `--from` (ISO timestamp, defaults to now). It assumes successful runs, merges nearby sessions and estimates two cold requests per job for one assembly. UTC or embedded time zones are required. All-day events and cancelled instances are excluded. Range overrides and floating times are unsupported.

## Refresh a robot

1. Start the local platform with a private random `MC_MENTOR_TOKEN` as described in the [README](../README.md). Share that environment variable only with the local worker. Set `MC_PORT` to the loopback API port, default 8080. This developer token mode is unavailable in production.
2. Connect Onshape on the platform and save the top assembly link in CAD. Use the saved Mission Control reference ID from `GET /api/onshape/document-refs` as `DOCUMENT_REF_ID`. Verify the app owner's remaining allowance and [configure local limits](onshape-integration.md).
3. Run one tick with the command below. This can spend real CAD quota when a qualifying meeting starts within 30 minutes.

```sh
node scripts/meeting-sync/run.mjs --calendar "$PUBLIC_CALENDAR_URL" --sync "$DOCUMENT_REF_ID"
```

For unattended use, run the same command every 10 minutes with a local timer. Supply the variables through the service environment. Use a single timer per reference. Recheck a fresh feed each tick. A static export cannot reflect later cancellations. Do not use a saved export for recurring automation.

The worker queries local run history only when a build is due. A BOM or deep-release attempt within two hours suppresses another automatic attempt, even after a failure. Review failures in CAD. Otherwise the worker checks the local estimate and submits only BOM imports within the quoted cost. A cached result spends zero. The API records imports, usage and snapshots. Capture stdout for skipped decisions. An unavailable feed or platform fails the tick. Manual imports remain available in CAD.

This first pass does not mirror Google events into the workspace, listen for Onshape webhooks, or certify installed hardware. A public feed can be stale. Local budget periods may differ from the app owner's billing period. No timer is installed automatically.

## Prepare questions

Use the complete authorized bootstrap for a team or a member. The default data source is the local demo through port 5173. With an exported bootstrap, the following commands run offline.

```sh
node scripts/meeting-brief.mjs --stdin --project project-robot-2026 < backend/tutorial.json
node scripts/meeting-brief.mjs --stdin --project project-robot-2026 --member demo-member-1 < backend/tutorial.json
```

The team view shows urgent and high risks, help requests, blocked tasks and pending reviews. A personal brief adds assigned work and limits unrelated reviews. The member must belong to the project season. Member selection filters the supplied data. It grants no access or signing authority. Keep the output private because it includes work notes. Older partial exports containing only risks and QA requests need a fresh bootstrap.

Home, mobile task ordering and the CLI use the same [selector](../contracts/platform/meetingQueue.js). Home and the CLI show three priorities by default, expanding the list to include every critical risk and blocker. Mobile keeps its task sections, filters and permissions. It prioritizes items with a single task link inside those sections. Home opens the risk or task and keeps the full list accessible. For a task with several same-day logs the last appended recorded note wins. Evidence-only and reconstructed logs never become handoff notes.

Optional `--codex` sends up to three titles and reason codes to the configured model to draft questions. The script excludes work notes and IDs from the prompt. Use approved synthetic content and an isolated working directory. The read-only shell still allows reads. The child environment omits team credentials. Check draft wording against the displayed original records. Failure falls back to the rule-based brief. No questions are posted automatically.

Run `node --test scripts/meeting-sync/*.test.mjs` for the calendar and queue checks.
