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
  assert.equal((await run('2027-03-16T23:20Z')).brief, config.brief)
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
