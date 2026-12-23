import { test } from 'node:test'
import assert from 'node:assert/strict'
import { callAsync, setAuthTokenProvider, setBaseUrlResolver } from './core.ts'
import { __resetInflightForTests } from './inflight.ts'

// A refusal's `error_code` and `details` reach the caller for EVERY status. The
// localized sentence of a code names values ("at most {{max}} rows"): a client that
// drops `details` leaves the screen with a sentence it cannot fill.

async function refusal(status: number, body: string): Promise<any> {
  setAuthTokenProvider(() => 'test-token')
  setBaseUrlResolver(async () => 'http://stub.invalid')
  __resetInflightForTests()
  const prev = globalThis.fetch
  ;(globalThis as any).fetch = async () => new Response(body, { status })
  try {
    await callAsync('GET /api/x' as any, {} as any)
  } catch (err) {
    return err
  } finally {
    ;(globalThis as any).fetch = prev
  }
  throw new Error('the call must reject')
}

const frame = (extra: Record<string, unknown>) =>
  JSON.stringify({ error: 'refused', error_code: 'x.too_many', ...extra })

for (const status of [403, 409, 422, 500]) {
  test(`REFUSAL-1: a ${status} keeps the code and the details`, async () => {
    const err = await refusal(status, frame({ details: { max: 100 } }))
    assert.equal(err.status, status)
    assert.equal(err.message, 'refused')
    assert.equal(err.error_code, 'x.too_many')
    assert.deepEqual(err.details, { max: 100 })
  })
}

test('REFUSAL-2: absent or malformed details add no field', async () => {
  for (const extra of [{}, { details: null }, { details: 'text' }, { details: [1] }]) {
    const err = await refusal(422, frame(extra))
    assert.equal(err.error_code, 'x.too_many')
    assert.equal('details' in err, false)
  }
})

test('REFUSAL-3: a body that is not JSON keeps the old messages and adds no code', async () => {
  const denied = await refusal(403, '<html>')
  assert.equal(denied.message, 'Permission denied')
  assert.equal('error_code' in denied, false)
  const broken = await refusal(502, 'bad gateway')
  assert.equal(broken.message, 'HTTP error! status: 502 - bad gateway')
  assert.equal('error_code' in broken, false)
})
