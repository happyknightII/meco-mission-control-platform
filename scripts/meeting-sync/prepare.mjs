import { createHash } from 'node:crypto'
import { privateMeetings } from './private-calendar.mjs'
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
  const from = now - 2 * day
  const until = now + 45 * day
  let imported = []
  if (reuse) imported = cached.events
  else if (config.privateCalendar) imported = await privateMeetings(input.google, from, until, all)
  else if (calendarUrl) imported = occurrences(await fetchCalendar(calendarUrl), from, until, all)
  if (imported.length > 300) throw Error('Calendar too large. Select only build meetings.')
  const meetings = [...native, ...imported].map(m => ({ ...m, start: Date.parse(m.startAt), end: Date.parse(m.endAt) }))
    .filter(m => Number.isFinite(m.start)).sort((a, b) => a.start - b.start)
  const next = meetings.find(m => m.start > now && m.start <= now + lead)
  const last = meetings.filter(m => m.end <= now && m.end > now - day).sort((a, b) => b.end - a.end)[0]
  const result = { imported: imported.filter(m => Date.parse(m.startAt) > now), next: next?.start ?? null }
  if ((calendarUrl || config.privateCalendar) && !reuse) result.calendarCache = { at: now, events: imported }
  if (next && next.start <= now + lead / 2) {
    const current = brief(snapshot, id, undefined, false)
    const titles = new Map(snapshot.tasks.filter(t => t.status !== 'complete').map(t => [t.id, t.title]))
    const evidence = snapshot.workLogs.filter(l => l.recordType === 'source-evidence' && titles.has(l.taskId) &&
      /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/pull\/\d+$/.test(l.sourceReference))
      .slice(-5).reverse().map(l => ({ taskId: l.taskId, title: titles.get(l.taskId), url: l.sourceReference }))
    const key = revision([next.startAt, next.title, current.focus, codex])
    if (config.brief?.key === key) result.brief = { ...config.brief, evidence }
    else {
      // Never resend work notes. Limit drafting to one attempt per build even if priorities shift.
      const attempt = codex && current.focus.length > 0 && config.lastDraftStart !== next.startAt
      const { focus, wording } = attempt ? brief(snapshot, id, undefined, true) : current
      if (attempt) result.lastDraftStart = next.startAt
      if (codex && config.brief?.startAt === next.startAt) {
        for (const item of focus.slice(0, 3)) {
          const prior = config.brief.focus.find(p => p.key === item.key && p.title === item.title && p.reason === item.reason)
          if (prior?.draftQuestion) item.draftQuestion = prior.draftQuestion
        }
      }
      result.brief = { key, title: next.title, startAt: next.startAt, at: new Date(now), focus, evidence,
        wording: focus.some(item => item.draftQuestion) ? 'codex-drafts' : wording }
    }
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
