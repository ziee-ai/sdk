import * as React from 'react'
import { limitSentence } from '../lib/page-words'
import { cn } from '../lib/utils'

/**
 * A box with `maxLength` cuts a pasted text at the limit, and the browser says nothing: somebody who copies a long
 * history loses its end, saves, and the record looks complete. This is the DISCARD case of `clamp-notice.tsx`
 * (characters past a cap), for `Textarea` and `Input`.
 *
 * `whenFull: true` (Textarea) speaks as soon as the box is full. `false` (Input) speaks only after a paste was cut:
 * a PIN or a code always reaches its length, and a line under each of them would teach people to ignore the line.
 * Text dropped with the mouse counts like a paste. A stored text that is longer than the limit is shown whole, and both
 * boxes say that it is too long; the sentence names numbers only, never the text.
 */
type Box = HTMLInputElement | HTMLTextAreaElement

interface LimitInput<T extends Box> {
  maxLength: number | undefined
  /** The controlled value; `undefined` for a box that keeps its own text. */
  value: unknown
  defaultValue: unknown
  whenFull: boolean
  onChange?: React.ChangeEventHandler<T>
  onPaste?: React.ClipboardEventHandler<T>
  onDrop?: React.DragEventHandler<T>
}

const lengthOf = (value: unknown) => (value == null ? 0 : String(value).length)

export function useLimitNotice<T extends Box>({ maxLength, value, defaultValue, whenFull, onChange, onPaste, onDrop }: LimitInput<T>) {
  const [own, setOwn] = React.useState(() => lengthOf(defaultValue))
  const [dropped, setDropped] = React.useState(0)
  // An accent still being typed (an input method) may stand one character over the limit for a moment.
  const [composing, setComposing] = React.useState(false)
  const length = value === undefined ? own : lengthOf(value)
  const full = maxLength !== undefined && maxLength > 0 && length >= maxLength

  // Shorter again, by the person or by the page (a form that was emptied): the cut paste is history.
  React.useEffect(() => {
    if (!full) setDropped(0)
  }, [full])

  /** `taken` is how many characters of the box the new text replaces. */
  const arrive = (box: T, text: string, taken: number) => {
    if (maxLength === undefined || box.readOnly || box.disabled) return
    // The browser counts a line break as one character, whatever the source wrote.
    const incoming = text.replace(/\r\n/g, '\n').length
    setDropped(Math.max(0, Math.min(incoming, box.value.length - taken + incoming - maxLength)))
  }
  const handlePaste: React.ClipboardEventHandler<T> = e => {
    onPaste?.(e)
    const box = e.currentTarget
    if (!e.defaultPrevented) arrive(box, e.clipboardData.getData('text'), (box.selectionEnd ?? 0) - (box.selectionStart ?? 0))
  }
  const handleDrop: React.DragEventHandler<T> = e => {
    onDrop?.(e)
    if (!e.defaultPrevented) arrive(e.currentTarget, e.dataTransfer.getData('text'), 0)
  }
  const handleChange: React.ChangeEventHandler<T> = e => {
    setOwn(lengthOf(e.target.value))
    // Text moved inside the box arrives like new text, but nothing was lost: the box did not fill up.
    if (maxLength !== undefined && lengthOf(e.target.value) < maxLength) setDropped(0)
    setComposing((e.nativeEvent as InputEvent | undefined)?.isComposing === true)
    onChange?.(e)
  }

  const over = full && length > maxLength && !composing
  const message = full && (whenFull || over || dropped > 0) ? limitSentence(maxLength, dropped, over ? length : maxLength) : null
  return { message, lost: dropped > 0, handlers: maxLength === undefined ? {} : { onPaste: handlePaste, onDrop: handleDrop, onChange: handleChange } }
}

/**
 * Always mounted, so a screen reader that watches it hears the sentence arrive; takes no room while it is empty.
 * After a cut paste (`lost`) the page moves until the line is seen: the box has just grown by the whole paste, the browser
 * scrolls only as far as the cursor, and the line stands under it.
 */
export function LimitNotice({ message, lost }: { message: string | null; lost: boolean }) {
  const line = React.useRef<HTMLSpanElement>(null)
  React.useEffect(() => {
    if (message === null || !lost) return
    // After the browser's own move to the cursor, which comes with the next frame.
    const frame = requestAnimationFrame(() => line.current?.scrollIntoView?.({ block: 'nearest' }))
    return () => cancelAnimationFrame(frame)
  }, [message, lost])
  return (
    <span
      ref={line}
      data-slot="limit-notice"
      aria-live="polite"
      className={cn(message === null ? 'sr-only' : 'block text-xs text-muted-foreground')}
    >
      {message ?? ''}
    </span>
  )
}
