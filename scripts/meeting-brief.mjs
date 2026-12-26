import { readFileSync } from 'node:fs'
import { parseArgs } from 'node:util'
import { brief } from './brief.mjs'

const { values: options } = parseArgs({ options: {
  project: { type: 'string' }, member: { type: 'string' }, stdin: { type: 'boolean' }, codex: { type: 'boolean' }
} })

async function main() {
  let snapshot
  if (options.stdin) snapshot = JSON.parse(readFileSync(0, 'utf8'))
  else {
    const response = await fetch('http://127.0.0.1:5173/api/bootstrap?seasonId=default-season',
      { redirect: 'error', signal: AbortSignal.timeout(30000) })
    if (!response.ok) throw Error('Demo bootstrap HTTP ' + response.status)
    snapshot = await response.json()
  }
  const result = brief(snapshot, options.project, options.member, options.codex)
  console.log(JSON.stringify({ ...result, generatedAt: new Date().toISOString(),
    source: options.stdin ? 'stdin' : 'local-demo' }, null, 2))
}

main().catch(error => {
  console.error('Meeting brief unavailable.', error.message)
  process.exitCode = 1
})
