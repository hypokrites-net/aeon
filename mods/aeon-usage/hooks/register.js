// SPDX-License-Identifier: BSD-3-Clause
// Hands the plan usage that Claude Code already holds to `aeon record
// statusline`. It asks nobody, calls no model, reads no file and draws
// nothing: Claude Code measures the session after a turn, and that is all this
// listens to. The input has the form a status line gets, so that Aeon has one
// reader for both and decides itself what is new.

const EVERY = 10 * 60 * 1000

function input(e) {
  const limits = {}
  for (const limit of e.rateLimits) {
    const resets = Date.parse(limit.resetsAt ?? '')
    if (Number.isNaN(resets)) continue
    limits[limit.kind] = {
      used_percentage: limit.percentUsed,
      resets_at: Math.round(resets / 1000),
    }
  }
  const text = { rate_limits: limits }
  // When the last answer came: Aeon takes the figure's time from it.
  const cache = e.promptCache
  if (cache?.expiresAt !== undefined) {
    text.prompt_cache = { ttl: cache.ttl, expires_at: Math.round(cache.expiresAt / 1000) }
  }
  return JSON.stringify(text)
}

export function register(on, options) {
  on('session.measure', async ($, e, next) => {
    const done = await next(e)
    if (!e.rateLimits.some(limit => limit.kind === 'seven_day')) return done
    try {
      // Shared by all sessions on this computer. A time from after now is of
      // a clock that was wrong.
      const now = await $.clock.now()
      const sent = Number((await $.store.get('sent')) ?? 0)
      if (sent <= now && now - sent < EVERY) return done
      await $.store.set('sent', now)
      const program = options.aeon || 'aeon'
      await $.process.run([program, 'record', 'statusline'], { stdin: input(e), timeoutMs: 10000 })
    } catch {
      // No Aeon there, or it did not answer: the session goes on as if nothing
      // had been asked, and the next try is in ten minutes.
    }
    return done
  })
}
