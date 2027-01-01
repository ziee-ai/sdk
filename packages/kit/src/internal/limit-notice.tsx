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
}

const lengthOf = (value: unknown) => (value == null ? 0 : String(value).length)

export function useLimitNotice<T extends Box>({ maxLength, value, defaultValue, whenFull, onChange, onPaste }: LimitInput<T>) {
  const [own, setOwn] = React.useState(() => lengthOf(defaultValue))
  const [dropped, setDropped] = React.useState(0)
  const length = value === undefined ? own : lengthOf(value)
  const full = maxLength !== undefined && maxLength > 0 && length >= maxLength

  // Shorter again, by the person or by the page (a form that was emptied): the cut paste is history.
  React.useEffect(() => {
    if (!full) setDropped(0)
  }, [full])

  const handlePaste: React.ClipboardEventHandler<T> = e => {
    onPaste?.(e)
    const box = e.currentTarget
    if (maxLength === undefined || e.defaultPrevented || box.readOnly || box.disabled) return
    // The browser counts a line break as one character, whatever the source wrote.
    const pasted = e.clipboardData.getData('text').replace(/\r\n/g, '\n').length
    const selected = (box.selectionEnd ?? 0) - (box.selectionStart ?? 0)
    setDropped(Math.max(0, Math.min(pasted, box.value.length - selected + pasted - maxLength)))
  }
  const handleChange: React.ChangeEventHandler<T> = e => {
    setOwn(lengthOf(e.target.value))
    onChange?.(e)
  }

  const message = full && (whenFull || dropped > 0) ? limitSentence(maxLength, dropped) : null
  return { message, onPaste: handlePaste, onChange: handleChange }
}

/** Always mounted, so a screen reader that watches it hears the sentence arrive; takes no room while it is empty. */
export function LimitNotice({ message }: { message: string | null }) {
  return (
    <span
      data-slot="limit-notice"
      aria-live="polite"
      className={cn(message === null ? 'sr-only' : 'block text-xs text-muted-foreground')}
    >
      {message ?? ''}
    </span>
  )
}
