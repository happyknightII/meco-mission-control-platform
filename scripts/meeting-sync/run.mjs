import { readFileSync } from 'node:fs'
import { parseArgs } from 'node:util'
import { cooldown, forecast, googleCalendar, lead, meetings } from './calendar.mjs'

const { values } = parseArgs({ options: {
  calendar: { type: 'string' }, all: { type: 'boolean' },
  from: { type: 'string' }, days: { type: 'string' }, sync: { type: 'string' }
} })

async function api(path, body) {
  const { MC_PORT = '8080', MC_MENTOR_TOKEN } = process.env
  if (!/^\d{1,5}$/.test(MC_PORT) || !MC_MENTOR_TOKEN) throw Error('Check MC_PORT and MC_MENTOR_TOKEN.')
  const response = await fetch('http://127.0.0.1:' + MC_PORT + '/api/onshape/' + path, {
    method: body ? 'POST' : 'GET', redirect: 'error', signal: AbortSignal.timeout(60000),
    headers: { Authorization: 'Bearer ' + MC_MENTOR_TOKEN, 'Content-Type': 'application/json' },
    body: body && JSON.stringify(body)
  })
  if (!response.ok) throw Error('Platform HTTP ' + response.status + '. Inspect CAD history before retrying.')
  return response.json()
}

async function sync(documentRefId, now) {
  const query = new URLSearchParams({ documentRefId })
  const { items } = await api('import-runs?' + query)
  // Include failed attempts so a recurring timer cannot spend quota on a broken reference.
  const recent = items.find(run => ['bom', 'deep_release'].includes(run.syncLevel) &&
    now - Date.parse(run.completedAt ?? run.startedAt) < cooldown)
  if (recent) return { outcome: 'recent-attempt', run: recent.id, status: recent.status }

  const { item } = await api('import-estimate?' + query + '&syncLevel=bom')
  if (item.cacheStatus === 'hit') return { outcome: 'cached' }
  if (item.budgetAllowsSync !== true || ![1, 2].includes(item.callsEstimated) ||
      item.warnings.includes('missing_element_id')) return { outcome: 'blocked', warnings: item.warnings }
  const { result } = await api('import-runs', { documentRefId, syncLevel: 'bom', maxCalls: item.callsEstimated })
  if (result.status !== 'completed' || !result.snapshotId) throw Error('Incomplete CAD import.')
  return { outcome: 'completed', run: result.importRunId, snapshot: result.snapshotId, calls: result.callsUsed }
}

async function main() {
  if (values.sync !== undefined && (!values.sync.trim() || values.from !== undefined || values.days !== undefined)) {
    throw Error('Sync requires a document reference ID and the current clock.')
  }
  const ics = values.calendar === undefined ? readFileSync(0, 'utf8') : await googleCalendar(values.calendar)
  const now = Date.now()
  if (values.sync) {
    const [next] = meetings(ics, now + 1, now + lead + 1, values.all)
    if (!next) return { outcome: 'no-meeting-due' }
    return { meetingAt: new Date(next), documentRefId: values.sync, ...await sync(values.sync, now) }
  }
  const start = values.from === undefined ? now : Date.parse(values.from)
  const days = Number(values.days ?? 30)
  if (!Number.isFinite(start) || !Number.isInteger(days) || days < 1 || days > 366) {
    throw Error('Use an ISO start and 1–366 days.')
  }
  const end = start + days * 86400000
  return { previewOnly: true, windowStart: new Date(start), windowEnd: new Date(end),
    ...forecast(meetings(ics, start + lead, end + lead, values.all)) }
}

main().then(result => console.log(JSON.stringify(result, null, 2))).catch(error => {
  console.error('Meeting sync unavailable.', error.message)
  process.exitCode = 1
})
