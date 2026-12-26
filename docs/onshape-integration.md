# Onshape integration

The Rust backend links an Onshape document to a workspace and saves read-only snapshots. Workspace users with read access can inspect imports. Leads, mentors and admins can create references, manage the connection and run imports. Tutorials cannot contact Onshape.

## Connect an account

1. Configure `ONSHAPE_OAUTH_CLIENT_ID`, `ONSHAPE_OAUTH_CLIENT_SECRET` and `ONSHAPE_OAUTH_REDIRECT_URI` on the API host. Register the same callback URL ending in `/api/onshape/oauth/callback` with Onshape. Use the browser-facing origin so the browser sends its session and state cookies.
2. From a signed-in browser, POST `/api/onshape/oauth/authorization-url` with the CSRF header. Open the returned `authorizationUrl` in the same browser. The state expires in ten minutes and is tied to that account and browser.
3. The GET callback consumes the state and exchanges the code for credentials. GET `/api/onshape/oauth/health` reports the connection state. POST `/api/onshape/oauth/refresh` requests a refresh. The importer also refreshes credentials close to expiry.

The connection is shared by the workspace. Tokens are stored in private redb records. Restrict access to the database and backups. Keep client secrets and tokens out of frontend environment variables and logs.

| Optional API host setting | Purpose |
| --- | --- |
| `ONSHAPE_ANNUAL_CALL_BUDGET` | Maximum local data requests per UTC calendar year, default 2,000 |
| `ONSHAPE_DAILY_CALL_BUDGET` | Maximum local data requests per UTC day, default 100 |
| `ONSHAPE_BASE_URL` | Defaults to `https://cad.onshape.com` |
| `ONSHAPE_OAUTH_SCOPES` | Defaults to `OAuth2Read` |
| `ONSHAPE_OAUTH_AUTHORIZATION_URL`, `ONSHAPE_OAUTH_TOKEN_URL` | Override the provider authorization and token URLs |
| `ONSHAPE_OAUTH_ACCESS_TOKEN`, `ONSHAPE_OAUTH_REFRESH_TOKEN`, `ONSHAPE_OAUTH_TOKEN_EXPIRES_AT` | Initial credentials when the database has none |

## Import

POST `/api/onshape/document-refs` with a document `url` and optional `label`, `seasonId`, `projectId`, `subsystemId` or `mechanismId`. Use the returned `item.id` as `documentRefId`. GET `/api/onshape/import-estimate?documentRefId=…&syncLevel=bom` reports the expected calls, cache state and warnings. POST `/api/onshape/import-runs` with `documentRefId` and `syncLevel` to run the import. Pass the displayed `callsEstimated` as the optional nonnegative integer `maxCalls` to reject cost increases. A value of zero allows only cache hits and link-only jobs. Imports on the shared connection run sequentially and recheck the estimate after waiting. HTTP 409 means the budget or submitted limit no longer covers the import. Refresh the estimate before trying again.

| Level | Requests on a cache miss | Result |
| --- | --- | --- |
| `link_only` | None | A recorded job with no snapshot |
| `shallow` | Document metadata | A metadata snapshot |
| `bom` | Assembly BOM, plus document metadata on first import | Assembly and part records |
| `deep_release` | Fresh metadata and assembly BOM | A local manufacturing release snapshot |

BOM and release imports require an element ID. A release snapshot does not change or approve a release in Onshape. Draft workspace entries expire from the import cache after five minutes. Versions and microversions can reuse saved snapshots indefinitely. A cache hit reuses the snapshot ID and records zero provider calls. A later BOM refresh keeps the previous snapshot label and requests only the assembly. Use a fresh shallow or release import to pick up a renamed document.

Choose the caps against the application owner’s remaining [Onshape quota](https://onshape-public.github.io/docs/auth/limits/), including other applications and the actual provider reset date. A zero or invalid integer cap prevents network imports. The API reserves each data request in redb before dispatch, including failed attempts. Local counts exclude OAuth exchanges and other applications. A failed import never replaces a successful snapshot. The run history distinguishes provider quota errors (402) and rate limits (429).

A provider 402 stops network imports across the workspace, including after a restart. Check the app owner’s allowance in Onshape. Only after verifying that calls are available again, set `ONSHAPE_QUOTA_RESUMED_AT` to the time of verification (RFC 3339, later than the budget’s `providerBlockedAt`) and restart the API. This does not reset local usage counts. Remove the setting after the next network import.

A provider 429 pauses network imports until `retryAfterUntil`. The API honors [Retry-After](https://onshape-public.github.io/docs/api-adv/errors/) in seconds or as an HTTP date. Missing, invalid or expired values result in a one-minute wait. The estimate sets `budgetAllowsSync` to false and includes `provider_quota_exhausted`, `provider_rate_limited` or `local_call_budget_exceeded` as applicable. Cache hits and link-only jobs remain available during these pauses.

Every successful snapshot reports `hasBom` and `checkedAt`. The BOM refresh compares normalized data with the last assembly snapshot for that reference. If unchanged, the import records `unchanged: true`, refreshes the BOM check time and reuses the snapshot ID and original creation timestamp. A cache hit skips the provider and leaves the check time alone. Metadata and assembly cache lifetimes advance independently. A shallow check cannot hide the assembly in the default tree. Explicit deep releases still create separate records.

For scheduled imports, see the [meeting worker](meeting-automation.md).

## Refresh changed workspaces before meetings

The optional callback only records a change. It performs zero Onshape requests. Enable it for team-owned documents on an account supporting [Onshape webhook signatures](https://cad.onshape.com/help/Content/Plans/enterprise_settings_webhooks.htm). Keep signing keys on the platform host. Without verified coverage, the worker retains its ordinary pre-meeting checks.

1. Set `ONSHAPE_WEBHOOK_SIGNATURE_PRIMARY` to the company’s primary signature key. During rotation, set `ONSHAPE_WEBHOOK_SIGNATURE_SECONDARY` to the secondary key as well. Either matching signature is sufficient. Restart the API and expose `POST /api/integrations/onshape` over trusted HTTPS. Preserve the exact request body and Onshape timestamp and signature headers. Keep the server clock synchronized.
2. [Register a webhook](https://onshape-public.github.io/docs/app-dev/webhook/) for `onshape.model.lifecycle.changed`. Cover the whole document so edits in a child element count. Use `options.collapseEvents: false` and `isTransient: false`. Registration and ping notifications with valid signatures receive HTTP 200 before enrollment. Registration is an operator action and can cost an API request.
3. Add the returned webhook ID to the comma-separated `ONSHAPE_WEBHOOK_IDS` on the host and restart the API. Make a small change to the linked workspace. Confirm `cadPending: true` in `GET /api/onshape/document-refs`. An accepted change marks every linked assembly in that document and workspace, without touching pinned versions or other workspaces.

The receiver checks the signature over the timestamp, a dot and the raw payload. It accepts requests within five minutes of server time, keeps the most recent 128 message fingerprints per reference and records `lastCadChangeAt`. An edit bypasses the short BOM cache. A successful provider BOM check records `lastBomCheckedAt` and clears the pending flag only if no newer notification arrived during that check. Failures, cache hits and shallow metadata lookups leave pending changes intact.

After the first verified change and successful BOM refresh, the meeting worker skips quiet workspaces until a qualifying meeting at least seven days after the last provider check. This occasional check covers missed events. Existing meeting and attempt cooldowns still apply. Manual import remains available. A missing key, unenrolled webhook or signed deregistration returns the reference to ordinary scheduling with `cadPending: null`. Remove inactive IDs from the configuration and deregister subscriptions when retiring the integration.

## Inspect results

All paths below use GET under `/api/onshape`.

- `/overview` summarizes the connection, references, runs, jobs and latest snapshot.
- `/document-refs`, `/snapshots`, `/cad-tree` and `/parts` expose references and imported objects.
- `/import-runs`, `/import-runs/{id}`, `/sync-jobs`, `/sync-jobs/{id}`, `/sync-jobs/{id}/issues` and `/warnings` expose import history and diagnostics.
- `/budget` reports the local caps and attempt counts. The field `dailySoftBudget` carries the enforced daily cap.

See the [import contract](onshape/import-contract.md) for accepted payloads and identity limits. Offline tests cover normalization, permissions and link-only jobs. A real OAuth callback and BOM request require a configured provider account.
