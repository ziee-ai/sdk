import { getAuthToken, getBaseUrl } from '../api-client/core'
import { bumpFetchEpoch } from '../api-client/inflight'
// Generic SSE frame shape (app-agnostic): the runtime only reads these
// three string fields off each 'sync' frame, so the framework needs no
// dependency on the app's generated SyncEntity/SyncAction unions.
interface SyncEvent { entity: string; action: string; id: string }
import { useEventBusStore } from '../events/store'
import { setSyncConnectionId } from './connection'
import {
  INITIAL_BACKOFF_MS,
  MAX_BACKOFF_MS,
  reconnectDelayMs,
} from './backoff'
import { noteLiveSignal, watchUserActs } from './reread'

// Realtime-sync SSE client. A thin bridge: opens the per-user
// `GET /api/sync/subscribe` stream and re-emits each `{entity, action,
// id}` frame onto the client EventBus as a per-entity `sync:<entity>`
// event. Each store subscribes to its own `sync:<entity>` in its
// `__init__.__store__` (like any local event) and refetches. Reuses the
// same fetch + ReadableStream approach as the api-client so header auth
// works (EventSource can't set Authorization).

// A connection must stay alive this long before we trust it as "stable" and
// reset the reconnect backoff. A stream that connects then immediately drops
// (flapping) keeps backing off instead of hammering the 1s floor.
const STABLE_AFTER_MS = 3_000
// Debounce the reconnect resync: emit `sync:reconnect` (which reloads EVERY
// store) at most this often, so a flapping stream can't drive a continuous
// all-stores reload storm — which would itself overload the connection and
// keep it flapping (a self-reinforcing loop).
const RESYNC_MIN_INTERVAL_MS = 5_000
// After a server restart every open page reconnects at about the same moment.
// Each waits a random part of this before it reloads its stores.
const RESYNC_SPREAD_MS = 3_000
// Frames that arrive together are handed on together: the reads they cause then
// start in one tick, and the in-flight coalescer makes one request of the same
// read. One write often sends several frames, and a busy desk sends bursts.
const FRAME_BATCH_MS = 250
// A browser allows six connections to one address over HTTP/1.1, and every open
// tab holds one for its stream. A tab nobody sees gives its own back after this
// time and catches up when it is shown again.
const HIDDEN_RELEASE_MS = 60_000

/** A subscribe attempt refused for capacity — carries the status so
 *  `connectLoop` can pick the capacity backoff instead of the transient one. */
class SubscribeRefused extends Error {
  // Declared + assigned explicitly (not a TS parameter property) so the file
  // stays parseable by type-STRIPPING runtimes — node's `--test` strip-only
  // mode, which the unit specs run under, rejects parameter properties.
  status: number
  constructor(status: number) {
    super(`[sync] subscribe failed: ${status}`)
    this.name = 'SubscribeRefused'
    this.status = status
  }
}

let started = false
// Monotonic loop generation. A user-switch (stop→start) bumps this so the
// previous loop — which may be suspended in `reader.read()` — supersedes
// itself instead of opening a SECOND concurrent stream under the new identity.
let epoch = 0
let activeAbort: AbortController | null = null
let backoffMs = INITIAL_BACKOFF_MS
// The first connect needs no resync (stores load on init); only RE-connects
// after real downtime must catch missed events.
let hasConnectedOnce = false
let lastResyncAt = 0
// The stream was given back because nobody saw the tab.
let releasedWhileHidden = false
// It is shown again and has not caught up yet.
let shownAgain = false
let hiddenTimer: ReturnType<typeof setTimeout> | undefined
let waitingForSight: (() => void) | null = null
let watchingSight = false
let pendingFrames: SyncEvent[] = []
let frameTimer: ReturnType<typeof setTimeout> | undefined

const isHidden = (): boolean =>
  typeof document !== 'undefined' && document.visibilityState === 'hidden'

function onSightChange(): void {
  globalThis.clearTimeout(hiddenTimer)
  if (!isHidden()) {
    waitingForSight?.()
    waitingForSight = null
    return
  }
  hiddenTimer = globalThis.setTimeout(() => {
    if (!started) return
    // Also without an open stream: the loop may be waiting to connect again.
    releasedWhileHidden = true
    backoffMs = INITIAL_BACKOFF_MS
    setSyncConnectionId(null)
    activeAbort?.abort()
  }, HIDDEN_RELEASE_MS)
}

/** Resolves at once in a visible tab, else when the tab is shown again. */
function untilSeen(): Promise<void> {
  if (!isHidden()) return Promise.resolve()
  return new Promise(resolve => {
    waitingForSight = resolve
  })
}

/** Start the sync stream (idempotent). Call when a user is authenticated. */
export function startSyncClient(): void {
  if (started) return
  started = true
  backoffMs = INITIAL_BACKOFF_MS
  hasConnectedOnce = false
  lastResyncAt = 0
  releasedWhileHidden = false
  shownAgain = false
  watchUserActs()
  if (!watchingSight && typeof document !== 'undefined') {
    watchingSight = true
    document.addEventListener('visibilitychange', onSightChange)
  }
  // A tab opened in the background gets no visibilitychange of its own.
  if (isHidden()) onSightChange()
  const myEpoch = ++epoch
  void connectLoop(myEpoch)
}

/** Stop the sync stream and clear the connection id. Call on logout /
 *  user-switch. Bumps the epoch so any running loop bails. */
export function stopSyncClient(): void {
  started = false
  epoch++
  activeAbort?.abort()
  activeAbort = null
  globalThis.clearTimeout(frameTimer)
  frameTimer = undefined
  pendingFrames = []
  // A loop that waits for the tab to be shown ends itself on the new epoch.
  waitingForSight?.()
  waitingForSight = null
  globalThis.clearTimeout(hiddenTimer)
  setSyncConnectionId(null)
}

async function connectLoop(myEpoch: number): Promise<void> {
  while (started && myEpoch === epoch) {
    if (releasedWhileHidden) {
      await untilSeen()
      releasedWhileHidden = false
      shownAgain = true
      continue
    }
    let refusedStatus: number | null = null
    try {
      await connectOnce(myEpoch)
    } catch (error) {
      if (!started || myEpoch !== epoch) break
      if (error instanceof SubscribeRefused) refusedStatus = error.status
      if (!(error instanceof DOMException && error.name === 'AbortError')) {
        console.warn('[sync] stream ended; reconnecting', error)
      }
    }
    if (!started || myEpoch !== epoch) break
    if (releasedWhileHidden) continue
    await delay(reconnectDelayMs(refusedStatus, backoffMs))
    backoffMs = Math.min(backoffMs * 2, MAX_BACKOFF_MS)
  }
}

async function connectOnce(myEpoch: number): Promise<void> {
  const token = getAuthToken()
  if (!token) {
    // No token while "started" = the session lapsed (token expiry) without a
    // logout. Quietly back off and retry rather than throwing/warning each
    // cycle — a token refresh re-enables us on the next attempt.
    return
  }

  const baseUrl = await getBaseUrl()
  // `getBaseUrl` awaits (a dynamic-port lookup on desktop/Tauri) — if a
  // user-switch superseded this loop meanwhile, bail before opening a stream.
  // A tab given back meanwhile opens none either.
  if (!started || myEpoch !== epoch || releasedWhileHidden) return

  const abort = new AbortController()
  activeAbort = abort

  const response = await fetch(`${baseUrl}/api/sync/subscribe`, {
    headers: {
      Authorization: `Bearer ${token}`,
      Accept: 'text/event-stream',
    },
    signal: abort.signal,
  })

  // Superseded while the fetch was in flight → abort this stream + bail so we
  // don't clobber the new loop's `activeAbort` or leak a reader.
  if (!started || myEpoch !== epoch) {
    abort.abort()
    return
  }

  if (!response.ok || !response.body) {
    throw new SubscribeRefused(response.status)
  }

  // Established. Reset the reconnect backoff only AFTER the stream proves
  // stable (survives `STABLE_AFTER_MS`); a stream that connects then drops
  // immediately keeps backing off instead of hammering the 1s floor.
  const stabilityTimer = globalThis.setTimeout(() => {
    backoffMs = INITIAL_BACKOFF_MS
  }, STABLE_AFTER_MS)

  // Resync to cover events missed while disconnected — skipped on the first
  // connect and debounced (see `maybeResync`).
  maybeResync(myEpoch)

  const reader = response.body.getReader()
  const decoder = new globalThis.TextDecoder()
  let buffer = ''
  let currentEvent = ''

  try {
    while (started && myEpoch === epoch) {
      const { done, value } = await reader.read()
      if (done) break

      buffer += decoder.decode(value, { stream: true })
      const lines = buffer.split(/\r\n|\n/)
      buffer = lines.pop() || ''

      for (const line of lines) {
        if (line.trim() === '') {
          currentEvent = ''
          continue
        }
        if (line.startsWith('event: ')) {
          currentEvent = line.slice(7).trim()
        } else if (line.startsWith('data: ')) {
          const raw = line.slice(6)
          let parsed: unknown = raw
          try {
            parsed = JSON.parse(raw)
          } catch {
            // keep as string
          }
          handleFrame(currentEvent, parsed)
        }
      }
    }
  } finally {
    globalThis.clearTimeout(stabilityTimer)
  }
}

// Emit the `sync:reconnect` resync signal, but only for GENUINE reconnects:
// never on the first connect (stores load on init) of a tab in sight, and never more often than
// `RESYNC_MIN_INTERVAL_MS` so a flapping stream can't storm every store.
function maybeResync(myEpoch: number): void {
  const catchUpNow = shownAgain
  shownAgain = false
  if (!hasConnectedOnce) {
    hasConnectedOnce = true
    // Shown only now: the stores loaded when the tab was opened, maybe long ago.
    if (!catchUpNow) return
  }
  const now = Date.now()
  if (now - lastResyncAt < RESYNC_MIN_INTERVAL_MS) return
  lastResyncAt = now
  // Somebody looks at a tab that is shown again: it catches up at once.
  const wait = catchUpNow ? 0 : Math.random() * RESYNC_SPREAD_MS
  globalThis.setTimeout(() => {
    if (started && myEpoch === epoch) resync()
  }, wait)
}

function resync(): void {
  // We were disconnected, so arbitrary remote changes may have been missed —
  // same reasoning as a `sync` frame: the all-stores resync below must not be
  // able to join reads that were already in flight across the gap.
  bumpFetchEpoch()
  noteLiveSignal()
  void useEventBusStore.getState().emit({ type: 'sync:reconnect', data: {} } as never)
}

function handleFrame(event: string, data: unknown): void {
  if (event === 'connected') {
    const connId = (data as { connection_id?: string } | null)?.connection_id
    if (typeof connId === 'string') {
      setSyncConnectionId(connId)
    }
    return
  }

  if (event === 'sync') {
    const ev = data as SyncEvent | null
    if (!ev || !ev.entity || !ev.action || !ev.id) return
    pendingFrames.push(ev)
    frameTimer ??= globalThis.setTimeout(handOnFrames, FRAME_BATCH_MS)
  }
}

function handOnFrames(): void {
  frameTimer = undefined
  const frames = pendingFrames
  pendingFrames = []
  // Remote mutations landed. Invalidate joinability of every read already on
  // the wire so the stores' `sync:<entity>` refetch below performs a REAL
  // round-trip instead of joining a request that started before the change —
  // the notify-and-refetch contract must not be collapsed by the transport's
  // in-flight coalescer. Once for the batch: its own reads may join each other.
  bumpFetchEpoch()
  noteLiveSignal()
  const { emit } = useEventBusStore.getState()
  for (const ev of frames) {
    // Re-emit onto the existing EventBus as a per-entity event; whichever
    // store subscribed to this `sync:<entity>` reacts. Cast: the
    // template-literal key is a valid `keyof AppEvents` but TS can't narrow
    // it from the runtime entity string.
    void emit({
      type: `sync:${ev.entity}`,
      data: { action: ev.action, id: ev.id },
    } as never)
  }
}

function delay(ms: number): Promise<void> {
  return new Promise(resolve => globalThis.setTimeout(resolve, ms))
}
