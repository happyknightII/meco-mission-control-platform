# Prepare for a build meeting

Use Node 22 in the platform checkout. Manual workflows still work with scheduling disabled. The API adds a private settings collection when it first opens an older database. No reset is required.

## Set up automatic preparation

1. Run `npm ci --prefix scripts/meeting-sync --ignore-scripts` in the platform checkout. Start the persistent Rust API there with `MC_MEETING_WORKER=1`, Node, GNU timeout and time zone data installed. The process checks enabled projects on startup, after saving and every five minutes. Leave the API running.
2. In CAD choose a project and open Onshape → Meeting automation → Meeting settings. A mentor or lead on the season roster can enable preparation and choose the team time zone. Use existing project build meetings alone or select a public iCal feed or a host-configured private Google calendar. Choose a saved assembly only if automatic BOM reads are wanted. Refresh the panel to check results. Turning off preparation pauses new work and keeps existing records.
3. Optionally expose drafting with `MC_MEETING_CODEX=1` and an authenticated Codex CLI on PATH. Enable it separately in each project. The default questions work offline. The API rechecks the owner and source records before saving. The team still confirms follow-ups, signs off QA and decides whether hardware matches CAD.

A successful feed check imports up to 45 days of timed builds, capped at 300 selected occurrences including recent history. Between checks the worker caches selected events for up to 30 minutes. A due meeting triggers a fresh check before CAD. A moved occurrence retains its ID. Changes to locally edited schedule fields stop reconciliation. Cancellations remove untouched future meetings only when planning allows deletion. Review conflicts before resuming. Removing the URL keeps existing records separate from native builds. Switching feeds makes the replacement authoritative for linked future meetings.

The first eligible check within 30 minutes of a build can spend up to two Onshape calls. Recent BOM and release attempts suppress another attempt for two hours. Within 15 minutes of the build the worker prepares project priorities and reuses unchanged questions. It groups recorded work notes by local date for 24 hours after the latest meeting with an end time. Two meetings on the same date may share notes. Recaps do not attest attendance. The panel shows the last check, CAD outcome, brief and recap. Planning changes and CAD runs use the existing audit paths.

The settings endpoint is `GET` or `PUT /api/projects/{id}/meeting-automation`. Send the last revision (initially null), enabled, calendarUrl, all, timeZone, documentRefId, privateCalendar and codex. Reload on HTTP 409. Google addresses are omitted for readers without edit rights.

## Connect a calendar

Install the calendar reader once with `npm ci --prefix scripts/meeting-sync --ignore-scripts`. Copy the **public address in iCal format** from an already public Google team calendar. Keep private calendars private. For a local trial use an exported ICS file on stdin. Do not put private iCal URLs or credentials on a command line.

Preview the next 30 days without contacting Mission Control or Onshape.

```sh
node scripts/meeting-sync/run.mjs --calendar "$PUBLIC_CALENDAR_URL"
node scripts/meeting-sync/run.mjs --all --days 30 < builds.ics
```

A mixed calendar must mark timed builds with `[Robot]` in the title. Use `--all` only for a dedicated build calendar. The preview counts refresh times starting at `--from` (ISO timestamp, defaults to now). It assumes successful runs, merges nearby sessions and estimates two cold requests per job for one assembly. UTC or embedded time zones are required. All-day events and cancelled instances are excluded. Range overrides and floating times are unsupported.

### Private team calendar

Create an [OAuth client with offline access](https://developers.google.com/identity/protocols/oauth2/web-server#offline) for a team-owned Google account. Grant only `https://www.googleapis.com/auth/calendar.events.readonly` and use a dedicated team schedule. An operator supplies the following JSON as `MC_GOOGLE_CALENDARS` through the API service secret store. Replace all placeholders. Never store the real value in Git or frontend environment files.

```json
{"project-robot-2026":{"clientId":"CLIENT","clientSecret":"SECRET","refreshToken":"TOKEN","calendarId":"TEAM_CALENDAR_ID"}}
```

Restart the API, select the private calendar in that project's meeting settings and leave the public URL empty. The [events request](https://developers.google.com/workspace/calendar/api/v3/reference/events/list) expands occurrences and follows every page within the bounded window. Failed authorization or incomplete reads leave prior meetings intact and skip automatic CAD spending. The worker imports selected meeting titles, locations and times into the team workspace. Only use a calendar whose selected events can be shared with the team. To disconnect, pause the project, remove its secret entry and revoke the Google grant. Existing meeting records remain.

### GitHub engineering evidence

Map exact GitHub repository names to project IDs in the API environment, for example `MC_GITHUB_REPOSITORIES={"team/robot":"project-robot-2026"}`. Configure a separate random `MC_GITHUB_WEBHOOK_SECRET` of at least 32 bytes. A mentor or administrator must own the enabled meeting settings. Configure a [signed webhook](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries) for pull request events, JSON format, at the HTTPS endpoint `/api/integrations/github`. Expose only the callback via a trusted reverse proxy. Never publish the development server.

Include a single line such as `MC-Task: swerve-sensor-bundle` in a PR description. On merge the server checks the repository mapping and task project, then records the GitHub URL and merge date once through the existing work log command. There are no hours or participants. The brief links up to five recent PRs for unfinished tasks. Run the robot test and record the result separately. Failed deliveries can be redelivered from GitHub after correcting settings.

### Local development

On a network demo using development sign-in set `MC_LOCAL_MEETING_SETTINGS=1` for Vite to restrict settings changes to loopback. This assumes clients connect directly to Vite and the API listens only on loopback. Never use development sign-in for production. The worker attempts Codex drafting once per build start under normal operation. It reuses matching questions across note changes. Changed priorities can fall back to the built-in questions.

## Standalone robot refresh

1. Start the local platform with a private random `MC_MENTOR_TOKEN` as described in the [README](../README.md). Share that environment variable only with the local worker. Set `MC_PORT` to the loopback API port, default 8080. This developer token mode is unavailable in production.
2. Connect Onshape on the platform and save the top assembly link in CAD. Use the saved Mission Control reference ID from `GET /api/onshape/document-refs` as `DOCUMENT_REF_ID`. Verify the app owner's remaining allowance and [configure local limits](onshape-integration.md).
3. Run one tick with the command below. This can spend real CAD quota when a qualifying meeting starts within 30 minutes.

```sh
node scripts/meeting-sync/run.mjs --calendar "$PUBLIC_CALENDAR_URL" --sync "$DOCUMENT_REF_ID"
```

Use a local timer every 10 minutes only when the built-in project worker is off. Supply the variables through the service environment. Use a single timer per reference. Recheck a fresh feed each tick. A static export cannot reflect later cancellations. Do not use a saved export for recurring automation.

The worker queries local run history only when a build is due. A BOM or deep-release attempt within two hours suppresses another automatic attempt, even after a failure. Review failures in CAD. Otherwise the worker checks the local estimate and submits only BOM imports within the quoted cost. A cached result spends zero. The API records imports, usage and snapshots. Capture stdout for skipped decisions. An unavailable feed or platform fails the tick. Manual imports remain available in CAD.

The standalone CLI leaves the meeting list unchanged. The API can receive [Onshape change notices](onshape-integration.md). Use the project worker for automatic quiet-period suppression. No import certifies installed hardware. A public feed can be stale. Local budget periods may differ from the app owner's billing period. No timer is installed automatically.

## Prepare questions

Use the complete authorized bootstrap for a team or a member. The default data source is the local demo through port 5173. With an exported bootstrap, the following commands run offline.

```sh
node scripts/meeting-brief.mjs --stdin --project project-robot-2026 < backend/tutorial.json
node scripts/meeting-brief.mjs --stdin --project project-robot-2026 --member demo-member-1 < backend/tutorial.json
```

The team view shows urgent and high risks, help requests, blocked tasks and pending reviews. A personal brief adds assigned work and limits unrelated reviews. The member must belong to the project season. Member selection filters the supplied data. It grants no access or signing authority. Keep the output private because it includes work notes. Older partial exports containing only risks and QA requests need a fresh bootstrap.

Home, mobile task ordering and the CLI use the same [selector](../contracts/platform/meetingQueue.js). Home and the CLI show three priorities by default, expanding the list to include every critical risk and blocker. Mobile keeps its task sections, filters and permissions. It prioritizes items with a single task link inside those sections. Home opens the risk or task and keeps the full list accessible. For a task with several same-day logs the last appended recorded note wins. Evidence-only and reconstructed logs never become handoff notes.

Optional `--codex` sends up to three titles and reason codes to the configured model to draft questions. The script excludes work notes and IDs from the prompt. Use approved synthetic content and an isolated working directory. Drafting disables the shell tool, web search and subagents. The child environment omits team credentials. Check draft wording against the displayed original records. Failure falls back to the rule-based brief. No questions are posted automatically.

Run `node --test scripts/meeting-sync/*.test.mjs` for the calendar and queue checks.
