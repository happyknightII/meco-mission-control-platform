import assert from 'node:assert/strict'
import test from 'node:test'
import { forecast, googleCalendar, meetings, occurrences } from './calendar.mjs'

const start = Date.parse('2027-01-01T00:00:00Z')
const end = Date.parse('2027-02-01T00:00:00Z')
const feed = events => 'BEGIN:VCALENDAR\nVERSION:2.0\n' + events + 'END:VCALENDAR\n'
const event = (uid, fields) => 'BEGIN:VEVENT\nUID:' + uid + '\n' + fields + '\nEND:VEVENT\n'

test('A moved build replaces its original slot, a cancellation removes it and an overlap shares the import', () => {
  const ics = feed(
    event('a', 'SUMMARY:[Robot] Build\nDTSTART:20270101T170000Z\nRRULE:FREQ=WEEKLY;COUNT=3') +
    event('a', 'RECURRENCE-ID:20270108T170000Z\nSTATUS:CANCELLED') +
    event('a', 'RECURRENCE-ID:20270115T170000Z\nDTSTART:20270116T003000Z') +
    event('b', 'SUMMARY:[Robot] Drive\nDTSTART:20270101T180000Z') +
    event('c', 'SUMMARY:Outreach\nDTSTART:20270103T130000Z') +
    event('d', 'SUMMARY:[Robot] Holiday\nDTSTART;VALUE=DATE:20270104')
  )
  const result = forecast(meetings(ics, start, end, false))
  assert.equal(result.uniqueStarts, 3)
  assert.deepEqual(result.jobs.map(job => job.refreshAt.toISOString()),
    ['2027-01-01T16:30:00.000Z', '2027-01-16T00:00:00.000Z'])
})

test('Ambiguous times and private or unrelated URLs fail before scheduling', async () => {
  assert.throws(() => meetings(feed(event('a', 'DTSTART:20270101T170000')), start, end, true), /UTC/)
  await assert.rejects(googleCalendar('https://calendar.google.com/calendar/ical/id/private-token/basic.ics'), /public/)
  await assert.rejects(googleCalendar('https://example.org/calendar/ical/id/public/basic.ics'), /public/)
})

test('A moved recurring build keeps its original identity for reconciliation', () => {
  const weekly = event('series', 'SUMMARY:[Robot] Build\nDTSTART:20270101T170000Z\nDTEND:20270101T180000Z\nRRULE:FREQ=WEEKLY;COUNT=2')
  const moved = event('series', 'RECURRENCE-ID:20270108T170000Z\nDTSTART:20270109T170000Z')
  const before = occurrences(feed(weekly), start, end, false)
  const after = occurrences(feed(weekly + moved), start, end, false)
  assert.equal(after[1].key, before[1].key)
  assert.equal(after[1].endAt, '2027-01-09T18:00:00.000Z')
})
