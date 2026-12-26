// Use a bounded authoritative window so missing or cancelled events are reconciled
// only after a complete read. Credentials stay in this process and off the command line.
export async function privateMeetings(credentials, from, until, all, request = fetch) {
  const { clientId, clientSecret, refreshToken, calendarId } = credentials
  const get = async (url, options) => {
    const response = await request(url, { ...options, redirect: 'error', signal: AbortSignal.timeout(12000) })
    if (!response.ok) throw Error('Private calendar unavailable')
    return response.json()
  }
  const token = await get('https://oauth2.googleapis.com/token', {
    method: 'POST', body: new URLSearchParams({ client_id: clientId, client_secret: clientSecret,
      refresh_token: refreshToken, grant_type: 'refresh_token' })
  })
  if (!token.access_token) throw Error('Calendar authorization expired')
  const url = new URL('https://www.googleapis.com/calendar/v3/calendars/' + encodeURIComponent(calendarId) + '/events')
  url.search = new URLSearchParams({ timeMin: new Date(from).toISOString(), timeMax: new Date(until).toISOString(),
    singleEvents: 'true', showDeleted: 'false', maxResults: '500',
    fields: 'nextPageToken,items(id,status,summary,location,start,end)' })
  const events = new Map()
  for (let page = 0; page < 10; ++page) {
    const data = await get(url, { headers: { Authorization: 'Bearer ' + token.access_token } })
    if (!Array.isArray(data.items)) throw Error('Incomplete calendar')
    for (const row of data.items) {
      if (row.status === 'cancelled' || row.start?.date || (!all && !/\[robot\]/i.test(row.summary))) continue
      const start = Date.parse(row.start?.dateTime)
      const end = Date.parse(row.end?.dateTime)
      if (!row.id || !Number.isFinite(start) || !(end > start)) throw Error('Invalid calendar event')
      const key = JSON.stringify(['google', calendarId, row.id])
      const title = row.summary?.trim() ?? ''
      events.set(key, { key, title: title.length >= 2 ? title.slice(0, 200) : 'Build meeting',
        location: row.location?.trim().slice(0, 300) ?? '', startAt: new Date(start).toISOString(),
        endAt: new Date(end).toISOString() })
    }
    if (!data.nextPageToken) return [...events.values()]
    url.searchParams.set('pageToken', data.nextPageToken)
  }
  throw Error('Calendar exceeds import limit')
}
