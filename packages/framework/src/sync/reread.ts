// ============================================================================
// Is the read that leaves now the page's own re-read, or an act of the person?
//
// A server that logs who looked at what must not count a page that refreshes
// itself after a realtime frame as somebody looking again. The transport marks
// such a GET with `X-Live-Reread: 1`. The mark is a hint in the safe direction:
// it is set only when nobody touched the page shortly before the frame, and the
// first click or key press takes it away. An unmarked read is an act.
//
// Kept dependency-free (like `backoff.ts`) so the rule is unit-testable.
// ============================================================================

/** How long after a frame the reads it causes may still leave (lazy stores). */
export const REREAD_WINDOW_MS = 3_000
/** An act this short before a frame may still have reads on the way. */
export const ACT_QUIET_MS = 1_000

let rereadUntil = 0
let lastActAt = Number.NEGATIVE_INFINITY

/** A realtime frame or a reconnect is about to make the stores read again. */
export function noteLiveSignal(now: number = Date.now()): void {
  if (now - lastActAt >= ACT_QUIET_MS) rereadUntil = now + REREAD_WINDOW_MS
}

/** The person did something: what leaves from here on is their read. */
export function noteUserAct(now: number = Date.now()): void {
  lastActAt = now
  rereadUntil = 0
}

/** Whether a read that leaves now answers a realtime signal, not the person. */
export function isLiveReread(now: number = Date.now()): boolean {
  return now < rereadUntil
}

let watching = false

/** Follow the person's acts (idempotent; a page without a DOM has none). */
export function watchUserActs(): void {
  if (watching || typeof window === 'undefined') return
  watching = true
  for (const type of ['pointerdown', 'keydown', 'popstate'] as const) {
    window.addEventListener(type, () => noteUserAct(), { capture: true })
  }
}
