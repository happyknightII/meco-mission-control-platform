import test from 'node:test'
import assert from 'node:assert/strict'
import { prepare } from './prepare.mjs'

test('The same build schedules CAD, then one brief and a dated recap with late corrections', async () => {
  const config = { id: 'p', timeZone: 'America/New_York' }
  const native = [{ title: 'Drive', startAt: '2027-03-16T19:30', endAt: '2027-03-16T21:00' }]
  const task = { title: 'Route wires', status: 'in-progress', id: 't', projectId: 'p', assigneeIds: [], isBlocked: true }
  const log = { date: '2027-03-16', taskId: 't', notes: 'Check clearance' }
  const snapshot = { projects: [{ id: 'p' }], tasks: [task], risks: [], qaRequests: [], workLogs: [
    log, { ...log, recordType: 'reconstructed' }, { ...log, taskId: 'elsewhere' }
  ] }
  const run = now => prepare({ config, native, snapshot }, Date.parse(now))
  const first = await run('2027-03-16T23:00Z')
  assert.equal(first.next, Date.parse('2027-03-16T23:30Z'))
  assert.equal(first.brief, null)
  config.brief = (await run('2027-03-16T23:15Z')).brief
  assert.equal(config.brief.focus[0].note, 'Check clearance')
  assert.deepEqual((await run('2027-03-16T23:20Z')).brief, config.brief)
  const close = await run('2027-03-17T01:01Z')
  assert.equal(close.brief, null)
  assert.equal(close.recap.entries.length, 1)
  config.recap = close.recap
  assert.equal((await run('2027-03-17T01:05Z')).recap, undefined)
  log.notes = 'Clearance checked'
  assert.equal((await run('2027-03-17T01:10Z')).recap.entries[0].notes, log.notes)
})

test('An idle calendar is cached but a cancellation is checked before dispatch', async () => {
  const config = { id: 'p', timeZone: 'UTC', calendarUrl: 'public', all: true }
  const run = (now, fetch) => prepare({ config, native: [] }, Date.parse(now), fetch)
  const feed = 'BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nDTSTART:20270101T170000Z\nEND:VEVENT\nEND:VCALENDAR'
  config.calendarCache = (await run('2027-01-01T16:20Z', () => feed)).calendarCache
  assert.equal((await run('2027-01-01T16:25Z', assert.fail)).imported.length, 1)
  const result = await run('2027-01-01T16:30Z', () => 'BEGIN:VCALENDAR\nEND:VCALENDAR')
  assert.equal(result.next, null)
  assert.deepEqual(result.imported, [])
})

import { privateMeetings } from './private-calendar.mjs'

test('Private calendar refresh, pagination and failed page never expose a partial schedule', async () => {
  const credentials = { clientId: 'client', clientSecret: 'secret', refreshToken: 'refresh', calendarId: 'team@example.org' }
  const event = { id: '1', summary: '[Robot] Drive', start: { dateTime: '2027-01-01T10:00:00-05:00' },
    end: { dateTime: '2027-01-01T12:00:00-05:00' } }
  let fail = false
  const run = () => privateMeetings(credentials, 0, Date.UTC(2028, 0), false, async (url, options) => {
    assert.equal(options.redirect, 'error')
    if (options.method === 'POST') {
      assert.equal(options.body.get('refresh_token'), 'refresh')
      return Response.json({ access_token: 'access' })
    }
    assert.equal(options.headers.Authorization, 'Bearer access')
    assert.ok(url.pathname.includes('team%40example.org'))
    if (!url.searchParams.has('pageToken')) return Response.json({ items: [event], nextPageToken: 'next' })
    if (fail) return new Response(null, { status: 403 })
    return Response.json({ items: [{ ...event, id: '2', status: 'cancelled' }, { ...event, id: '3', summary: 'Private' }] })
  })
  const rows = await run()
  assert.equal(rows.length, 1)
  assert.equal(rows[0].startAt, '2027-01-01T15:00:00.000Z')
  fail = true
  await assert.rejects(run, /unavailable/)
})

test('A new merge prompts verification and a note edit keeps an existing draft without another call', async () => {
  const startAt = '2027-01-01T17:00:00Z'
  const native = [{ startAt, title: 'Build' }]
  const task = { id: 'drive', assigneeIds: [], title: 'Drive', status: 'in-progress', projectId: 'p', isBlocked: true }
  const snapshot = { tasks: [task], workLogs: [], projects: [{ id: 'p' }], risks: [], qaRequests: [] }
  const config = { id: 'p', timeZone: 'UTC', lastDraftStart: startAt, codex: true }
  const run = () => prepare({ config, native, snapshot }, Date.parse('2027-01-01T16:50Z'))
  config.brief = (await run()).brief
  config.brief.focus[0].draftQuestion = 'Which robot test is next?'
  snapshot.workLogs.push({ taskId: 'drive', notes: 'Review belt', date: '2027-01-01', recordType: 'recorded' },
    { taskId: 'drive', recordType: 'source-evidence', sourceReference: 'https://github.com/team/robot/pull/18' })
  const { brief } = await run()
  assert.equal(brief.evidence[0].taskId, 'drive')
  assert.equal(brief.focus[0].draftQuestion, 'Which robot test is next?')
  assert.equal(brief.focus[0].note, 'Review belt')
})
