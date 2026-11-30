import { test } from 'node:test'
import assert from 'node:assert/strict'
import { callAsync, setAuthTokenProvider, setBaseUrlResolver } from './core.ts'
import { __resetInflightForTests } from './inflight.ts'

// ── Page-teardown fetch failures: console.log, not console.error ────────────
//
// A fetch still in flight when the document unloads (hard navigation / reload)
// rejects in Chromium as `TypeError: Failed to fetch` — NOT as an AbortError —
// so without teardown awareness the transport's catch logs `Error calling
// endpoint …` via console.error while the page is being torn down. These cases
// pin the teardown routing (console.log after pagehide), the bfcache-restore
// reset (console.error again after pageshow), the UNCHANGED AbortError branch,
// and the bind-once / SSR-guard of the pagehide-pageshow listeners.
//
// The teardown hooks are read through a dynamic import and OPTIONAL calls so
// that AT BASE (before the fix commit) this suite fails on OBSERVED console
// behaviour rather than on a module-load error: at base the hooks simply do not
// exist, the optional calls are no-ops, each fetch rejection hits the
// console.error leg, and the assertions below name the missing behaviour.

interface TeardownHooks {
  __setPageTornDownForTests?: (value: boolean) => void
  __isPageTornDownForTests?: () => boolean
  bindPageTeardownTracking?: () => void
}

const hooks = (await import('./core.ts')) as unknown as TeardownHooks

function stubFetch(impl: (url: string, init?: any) => Promise<Response>): () => void {
  const prev = globalThis.fetch
  ;(globalThis as any).fetch = impl
  return () => {
    ;(globalThis as any).fetch = prev
  }
}

interface ConsoleRecorder {
  logCalls: string[]
  errorCalls: string[]
  restore: () => void
}

/** Replace `console.log`/`console.error` with recorders; restore via `restore()`. */
function recordConsole(): ConsoleRecorder {
  const logCalls: string[] = []
  const errorCalls: string[] = []
  const realLog = console.log
  const realError = console.error
  console.log = (...args: unknown[]) => {
    logCalls.push(args.map(String).join(' '))
  }
  console.error = (...args: unknown[]) => {
    errorCalls.push(args.map(String).join(' '))
  }
  return {
    logCalls,
    errorCalls,
    restore: () => {
      console.log = realLog
      console.error = realError
    },
  }
}

function setup(): void {
  setAuthTokenProvider(() => 'test-token')
  setBaseUrlResolver(async () => 'http://stub.invalid')
  __resetInflightForTests()
  hooks.__setPageTornDownForTests?.(false)
}

test('TEST-910-1: a fetch failing AFTER pagehide is logged with console.log, not console.error, and re-thrown', async () => {
  setup()
  const recorder = recordConsole()
  const restore = stubFetch(async () => {
    throw new TypeError('Failed to fetch')
  })
  try {
    hooks.__setPageTornDownForTests?.(true)

    await assert.rejects(
      callAsync('POST /api/mcp/agent/capabilities', {}),
      (err: unknown) =>
        err instanceof TypeError && err.message === 'Failed to fetch',
      'the caller still receives the original TypeError',
    )

    assert.equal(
      recorder.errorCalls.length,
      0,
      'a torn-down page failure must not reach console.error',
    )
    assert.ok(
      recorder.logCalls.some(m =>
        m.includes(
          'Request to POST /api/mcp/agent/capabilities was interrupted by page teardown',
        ),
      ),
      'after pagehide the failure is logged via console.log, matching the abort branch shape',
    )
  } finally {
    hooks.__setPageTornDownForTests?.(false)
    restore()
    recorder.restore()
  }
})

test('TEST-910-2: before pagehide and after pagehide→pageshow (restore) the same failure still uses console.error', async () => {
  setup()
  const recorder = recordConsole()
  const restore = stubFetch(async () => {
    throw new TypeError('Failed to fetch')
  })
  try {
    // Each leg records its own baseline and asserts its OWN delta on the
    // cumulative recorder: a previous leg's entries can never satisfy a later
    // leg's assertion, so the restore leg binds itself (a broken pageshow-clear
    // leaves the flag true, leg 2 logs nowhere, and its own console.error
    // delta stays 0 → this test reddens on the restore leg, not on leg 0).
    // 0. BEFORE pagehide: the genuine-error path is unchanged (no suppression).
    hooks.__setPageTornDownForTests?.(false)
    const leg0Logs = recorder.logCalls.length
    const leg0Errors = recorder.errorCalls.length
    await assert.rejects(
      callAsync('POST /api/processors/packages', {}),
      (err: unknown) => err instanceof TypeError,
      'the caller still receives the original TypeError',
    )
    assert.equal(
      recorder.logCalls.length - leg0Logs,
      0,
      'no teardown log before pagehide',
    )
    assert.ok(
      recorder.errorCalls.length - leg0Errors >= 1,
      'a failure before pagehide still reaches console.error',
    )
    assert.ok(
      recorder.errorCalls
        .slice(leg0Errors)
        .some(m => m.includes('Error calling endpoint POST /api/processors/packages')),
      'the pre-pagehide error entry names the failing endpoint',
    )

    // 1. pagehide: the SAME failure must now log via console.log. (This leg is
    //    what makes the test RED at base — without the flag the failure still
    //    routes to console.error and the assertion below fails.)
    hooks.__setPageTornDownForTests?.(true)
    const leg1Logs = recorder.logCalls.length
    const leg1Errors = recorder.errorCalls.length
    await assert.rejects(
      callAsync('POST /api/processors/packages', {}),
      (err: unknown) => err instanceof TypeError,
      'the caller still receives the original TypeError',
    )
    assert.equal(
      recorder.logCalls.length - leg1Logs,
      1,
      'after pagehide exactly one console.log entry is recorded',
    )
    assert.ok(
      recorder.logCalls
        .slice(leg1Logs)
        .some(m => m.includes('was interrupted by page teardown')),
      'after pagehide the teardown log appears',
    )
    assert.equal(
      recorder.errorCalls.length - leg1Errors,
      0,
      'after pagehide no console.error is recorded',
    )

    // 2. pageshow (bfcache restore): the flag clears and genuine error logging
    //    resumes — the restored page must NOT keep logging at console.log.
    hooks.__setPageTornDownForTests?.(false)
    const leg2Logs = recorder.logCalls.length
    const leg2Errors = recorder.errorCalls.length
    await assert.rejects(
      callAsync('POST /api/processors/packages', {}),
      (err: unknown) => err instanceof TypeError,
      'the caller still receives the original TypeError',
    )
    assert.equal(
      recorder.logCalls.length - leg2Logs,
      0,
      'after pagehide→pageshow the teardown log must not appear again',
    )
    assert.equal(
      recorder.errorCalls.length - leg2Errors,
      1,
      'after pagehide→pageshow the failure is logged as a genuine error again',
    )
    assert.ok(
      recorder.errorCalls
        .slice(leg2Errors)
        .some(m => m.includes('Error calling endpoint POST /api/processors/packages')),
      'the post-restore error entry names the failing endpoint',
    )
  } finally {
    hooks.__setPageTornDownForTests?.(false)
    restore()
    recorder.restore()
  }
})

test('TEST-910-3: the AbortError branch is unchanged — console.log with the abort message and re-throw', async () => {
  setup()
  const recorder = recordConsole()
  const restore = stubFetch(async () => {
    const err = new Error('The user aborted a request.')
    err.name = 'AbortError'
    throw err
  })
  try {
    // Even with the teardown flag set, the abort leg keeps its own branch.
    hooks.__setPageTornDownForTests?.(true)

    await assert.rejects(
      callAsync('POST /api/datatypes/registry', {}),
      (err: unknown) => err instanceof Error && err.name === 'AbortError',
      'the AbortError promise still rejects',
    )
    assert.ok(
      recorder.logCalls.some(
        m => m === 'Request to POST /api/datatypes/registry was aborted',
      ),
      'the abort message shape is unchanged',
    )
    assert.equal(
      recorder.errorCalls.length,
      0,
      'an AbortError never reaches console.error',
    )
  } finally {
    hooks.__setPageTornDownForTests?.(false)
    restore()
    recorder.restore()
  }
})

test('TEST-910-4: pagehide/pageshow bind ONCE via the exported bind (stubbed window) and no-op without a window (SSR)', async () => {
  setup()
  const prevWindow = (globalThis as any).window
  try {
    // Leg 1 — SSR guard. The module loaded with `window` absent, so the
    // auto-bind at module load was already a no-op; calling bind again in that
    // environment must also be a no-op (no throw, nothing registered).
    assert.doesNotThrow(() => {
      hooks.bindPageTeardownTracking?.()
    })

    // Leg 2 — the real binding, against a minimal stubbed window EventTarget.
    const listeners = new Map<string, Array<() => void>>()
    let addCalls = 0
    ;(globalThis as any).window = {
      addEventListener: (type: string, fn: () => void) => {
        addCalls++
        const arr = listeners.get(type) ?? []
        arr.push(fn)
        listeners.set(type, arr)
      },
      removeEventListener: () => {},
    }
    hooks.bindPageTeardownTracking?.()
    hooks.bindPageTeardownTracking?.() // idempotent — no double registration

    assert.equal(
      addCalls,
      2,
      'exactly pagehide + pageshow are registered, once each',
    )

    const fire = (type: string) => {
      for (const fn of listeners.get(type) ?? []) fn()
    }
    fire('pagehide')
    assert.equal(
      hooks.__isPageTornDownForTests?.(),
      true,
      'pagehide sets the teardown flag',
    )
    fire('pageshow')
    assert.equal(
      hooks.__isPageTornDownForTests?.(),
      false,
      'pageshow clears the teardown flag (bfcache restore)',
    )
  } finally {
    ;(globalThis as any).window = prevWindow
    hooks.__setPageTornDownForTests?.(false)
  }
})
