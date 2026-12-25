// SPDX-License-Identifier: BSD-3-Clause
import { expect, mock, test } from 'claude-code/testing'

const START = Date.parse('2026-12-23T12:00:00Z')
const MINUTE = 60 * 1000
const LIMITS = [
  { kind: 'seven_day', percentUsed: 41.2, resetsAt: '2026-12-28T18:00:00Z' },
  { kind: 'five_hour', percentUsed: 7, resetsAt: '2026-12-23T14:00:00Z' },
]

function measure(rateLimits: typeof LIMITS) {
  return {
    context: {},
    rateLimits,
    promptCache: { isWarm: true, expiresAt: START + 60 * MINUTE, ttl: '1h' },
    changed: ['cost'],
  } as any
}

test('the usage goes to Aeon, at most every ten minutes', async ($, on) => {
  const clock = mock.clock(on, { now: START })
  mock.store(on)
  const runs: any[] = []
  on('session.measure', (_, e) => ({ changed: e.changed }))
  on('process.run', (_, e) => {
    runs.push(e)
    return { value: { exitCode: 0, stdout: '', stderr: '' } }
  })

  await $.session.measure(measure([]))
  expect(runs.length).toBe(0)

  await $.session.measure(measure(LIMITS))
  expect(runs.length).toBe(1)
  expect(runs[0].argv).toEqual(['aeon', 'record', 'statusline'])
  expect(JSON.parse(runs[0].init.stdin)).toEqual({
    rate_limits: {
      seven_day: { used_percentage: 41.2, resets_at: Date.parse('2026-12-28T18:00:00Z') / 1000 },
      five_hour: { used_percentage: 7, resets_at: Date.parse('2026-12-23T14:00:00Z') / 1000 },
    },
    prompt_cache: { ttl: '1h', expires_at: START / 1000 + 3600 },
  })

  await clock.advance(10 * MINUTE - 1)
  await $.session.measure(measure(LIMITS))
  expect(runs.length).toBe(1)
  await clock.advance(1)
  await $.session.measure(measure(LIMITS))
  expect(runs.length).toBe(2)
})

test('a time from after now holds nothing up', async ($, on) => {
  mock.clock(on, { now: START })
  mock.store(on, { sent: START + 1000 * MINUTE })
  let runs = 0
  on('session.measure', (_, e) => ({ changed: e.changed }))
  on('process.run', () => {
    runs += 1
    return { value: { exitCode: 0, stdout: '', stderr: '' } }
  })
  await $.session.measure(measure(LIMITS))
  await $.session.measure(measure(LIMITS))
  expect(runs).toBe(1)
})

test('without Aeon the session goes on', { options: { aeon: 'C:/tools/aeon.exe' } }, async ($, on) => {
  mock.clock(on, { now: START })
  mock.store(on)
  let asked = ''
  on('session.measure', (_, e) => ({ changed: e.changed }))
  on('process.run', (_, e) => {
    asked = e.argv[0]
    throw new Error('not found')
  })
  const done = await $.session.measure(measure(LIMITS))
  expect(asked).toBe('C:/tools/aeon.exe')
  expect(done.changed).toEqual(['cost'])
})
