import { readFileSync } from 'node:fs'
import { prepare } from './prepare.mjs'

try {
  const input = JSON.parse(readFileSync(0, 'utf8'))
  process.stdout.write(JSON.stringify(await prepare(input)))
} catch {
  // Calendar contents, credentials and work notes must never enter service logs.
  process.exitCode = 1
}
