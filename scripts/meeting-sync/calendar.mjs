import ICAL from 'ical.js'

export const lead = 30 * 60_000
export const cooldown = 120 * 60_000

export async function googleCalendar(address) {
  const url = new URL(address)
  if (url.origin !== 'https://calendar.google.com' || url.username || url.password ||
      url.search || url.hash || !/^\/calendar\/ical\/[^/]+\/public\/basic\.ics$/.test(url.pathname)) {
    throw Error('Use a Google public iCal address or supply an exported ICS on stdin.')
  }
  const response = await fetch(url, { signal: AbortSignal.timeout(15000), redirect: 'error' })
  if (!response.ok) throw Error('Calendar HTTP ' + response.status)
  const chunks = []
  let bytes = 0
  for await (const chunk of response.body) {
    bytes += chunk.length
    if (bytes > 8 * 1024 * 1024) throw Error('Calendar exceeds 8 MiB.')
    chunks.push(chunk)
  }
  return Buffer.concat(chunks).toString('utf8')
}

function instant(time) {
  if (!time || time.zone === ICAL.Timezone.localTimezone) {
    throw Error('Timed events need UTC or embedded time zone definitions.')
  }
  return time.toJSDate().getTime()
}

export function meetings(ics, start, end, all) {
  const calendar = new ICAL.Component(ICAL.parse(ics))
  if (calendar.name !== 'vcalendar') throw Error('Expected VCALENDAR.')
  const events = calendar.getAllSubcomponents('vevent').map(c => new ICAL.Event(c, { exceptions: [] }))
  const overrides = new Set()
  const masters = new Map()
  const cancelled = event => event.component.getFirstPropertyValue('status') === 'CANCELLED'
  for (const event of events) {
    if (!event.uid) throw Error('Missing event UID.')
    if (!event.recurrenceId) {
      if (masters.has(event.uid)) throw Error('Duplicate series.')
      masters.set(event.uid, event)
    } else if (!event.recurrenceId.isDate) {
      if (event.component.getFirstProperty('recurrence-id').getParameter('range')) {
        throw Error('Range overrides require a fresh calendar export.')
      }
      overrides.add(event.uid + '/' + instant(event.recurrenceId))
    }
  }

  const starts = new Set()
  let remaining = 100000
  for (const event of events) {
    const master = masters.get(event.uid)
    if (cancelled(event) || (master && cancelled(master)) || event.startDate?.isDate) continue
    const title = event.summary ?? master?.summary ?? ''
    if (!all && !/\[robot\]/i.test(title)) continue
    const add = time => {
      if (time >= start && time < end) starts.add(time)
    }
    if (event.recurrenceId) {
      add(instant(event.startDate))
      continue
    }
    const iterator = event.iterator()
    for (let occurrence; (occurrence = iterator.next());) {
      if (--remaining < 0) throw Error('Too many occurrences for a preview.')
      const time = instant(occurrence)
      if (time >= end) break
      if (!overrides.has(event.uid + '/' + time)) add(time)
    }
  }

  return [...starts].sort((a, b) => a - b)
}

export function forecast(starts) {
  const jobs = []
  for (const time of starts) {
    if (jobs.length && time - jobs.at(-1).meetingAt.getTime() < cooldown) continue
    jobs.push({ refreshAt: new Date(time - lead), meetingAt: new Date(time) })
  }
  return { uniqueStarts: starts.length, estimatedColdRequests: jobs.length * 2, jobs }
}
