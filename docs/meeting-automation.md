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

With the default web demo running, run `node scripts/meeting-brief.mjs --project project-robot-2026`. For a saved bootstrap, supply `--stdin` and pipe the JSON instead. The selector covers open help, blocking, high and critical risks and pending QA. It keeps urgent items visible beyond three. Task-only dependencies and personal routing remain outside this pilot.

Optional `--codex` sends up to three titles, reasons and statuses to the configured model to draft questions. Use approved synthetic content and an isolated working directory. The read-only shell still allows reads. The CLI omits team credentials from its child environment. Check draft wording against the displayed original records. Failure falls back to the rule-based brief. No questions are posted automatically.

Run `node --test scripts/meeting-sync/calendar.test.mjs` for calendar checks.
