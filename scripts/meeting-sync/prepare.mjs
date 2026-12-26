import { createHash } from 'node:crypto'
import { brief } from '../brief.mjs'
import { googleCalendar, lead, occurrences } from './calendar.mjs'

const day = 86400000
const revision = data => createHash('sha256').update(JSON.stringify(data)).digest('hex')

export async function prepare(input, now = Date.now(), fetchCalendar = googleCalendar) {
  const { config, snapshot, native } = input
  const { id, timeZone, calendarUrl, all, codex } = config
  const date = new Intl.DateTimeFormat('sv-SE', { timeZone, dateStyle: 'short' })
  // A single-use worker interprets existing unzoned meeting times in the team's zone.
  process.env.TZ = timeZone
  // Between checks reuse only selected occurrences. Revalidate before any CAD dispatch.
  const due = m => Date.parse(m.startAt) > now && Date.parse(m.startAt) <= now + lead
  const cached = config.calendarCache
  const reuse = cached && cached.at <= now && now - cached.at < lead &&
    !cached.events.some(due) && !native.some(due)
  const imported = !calendarUrl ? [] : reuse ? cached.events :
    occurrences(await fetchCalendar(calendarUrl), now - 2 * day, now + 45 * day, all)
  if (imported.length > 300) throw Error('Calendar too large. Select only build meetings.')
  const meetings = [...native, ...imported].map(m => ({ ...m, start: Date.parse(m.startAt), end: Date.parse(m.endAt) }))
    .filter(m => Number.isFinite(m.start)).sort((a, b) => a.start - b.start)
  const next = meetings.find(m => m.start > now && m.start <= now + lead)
  const last = meetings.filter(m => m.end <= now && m.end > now - day).sort((a, b) => b.end - a.end)[0]
  const result = { imported: imported.filter(m => Date.parse(m.startAt) > now), next: next?.start ?? null }
  if (calendarUrl && !reuse) result.calendarCache = { at: now, events: imported }
  if (next && next.start <= now + lead / 2) {
    const current = brief(snapshot, id, undefined, false)
    const key = revision([next.startAt, next.title, current.focus, codex])
    if (config.brief?.key !== key) {
      const { focus, wording } = codex ? brief(snapshot, id, undefined, true) : current
      result.brief = { key, title: next.title, startAt: next.startAt, at: new Date(now), focus, wording }
    } else result.brief = config.brief
  } else if (config.brief && meetings.some(m => m.startAt === config.brief.startAt && m.start <= now &&
    now < (Number.isFinite(m.end) ? m.end : m.start + 4 * 3600000))) result.brief = config.brief
  else result.brief = null

  if (last) {
    // Logs have dates, not timestamps. Never attribute hours to a particular session.
    const tasks = new Map(snapshot.tasks.map(t => [t.id, t.title]))
    const dates = new Set([date.format(last.start), date.format(last.end - 1)])
    const entries = snapshot.workLogs.filter(log => tasks.has(log.taskId) && dates.has(log.date) &&
      (!log.recordType || log.recordType === 'recorded') && log.notes?.trim())
      .map(log => ({ id: log.id, taskId: log.taskId, title: tasks.get(log.taskId), notes: log.notes.trim() }))
    const key = revision([last.startAt, last.title, entries])
    if (key !== config.recap?.key) result.recap = { key, title: last.title, at: new Date(now), entries }
  }
  return result
}
