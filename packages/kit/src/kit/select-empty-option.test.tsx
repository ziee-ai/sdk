// @vitest-environment jsdom
//
// An option whose value is '' ("All statuses") must be READABLE while it is current. The trigger
// used to look the option up only for a truthy value, so every "all" filter rendered as an empty
// box. Both arms are asserted (plain list and searchable list): they share one derivation.

import { describe, it, expect, beforeAll, afterEach } from 'vitest'
import { cleanup, fireEvent, render } from '@testing-library/react'
import { Select } from './select'

// ── jsdom gaps the kit's base-ui controls probe at mount ─────────────────────────────────
beforeAll(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  globalThis.ResizeObserver ??= class {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  } as never
  if (!globalThis.CSS) (globalThis as { CSS?: unknown }).CSS = { escape: (v: string) => v }
  else if (typeof globalThis.CSS.escape !== 'function') {
    ;(globalThis.CSS as { escape: (v: string) => string }).escape = (v: string) => v
  }
  if (typeof (globalThis as { PointerEvent?: unknown }).PointerEvent !== 'function') {
    ;(globalThis as { PointerEvent?: unknown }).PointerEvent = class extends MouseEvent {} as never
    ;(window as unknown as { PointerEvent?: unknown }).PointerEvent = (
      globalThis as { PointerEvent?: unknown }
    ).PointerEvent
  }
  if (!window.matchMedia) {
    window.matchMedia = ((q: string) => ({
      matches: false,
      media: q,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
      dispatchEvent: () => false,
      onchange: null,
    })) as never
  }
})

afterEach(cleanup)

const options = (n: number) => [
  { value: '', label: 'All statuses' },
  ...Array.from({ length: n }, (_, i) => ({ value: `v${i}`, label: `Status ${i}` })),
]
const shown = (ui: Parameters<typeof render>[0]) => {
  render(ui)
  return document.querySelector('[data-testid="pick"] [data-slot="select-value"]')?.textContent
}

describe("Select — an option with the empty value", () => {
  for (const [arm, n] of [['plain', 2], ['searchable', 6]] as const) {
    it(`${arm}: the current '' option shows its label`, () => {
      expect(shown(<Select data-testid="pick" aria-label="s" value="" onValueChange={() => {}} options={options(n)} />)).toBe('All statuses')
    })
    it(`${arm}: a caller's placeholder still wins over it`, () => {
      expect(
        shown(<Select data-testid="pick" aria-label="s" value="" onValueChange={() => {}} options={options(n)} placeholder="Pick one" />),
      ).toBe('Pick one')
    })
    it(`${arm}: no such option and no placeholder stays empty`, () => {
      expect(shown(<Select data-testid="pick" aria-label="s" value="" onValueChange={() => {}} options={options(n).slice(1)} />)).toBe('')
    })
  }
})

describe('Select — no option at all', () => {
  const open = (options: { value: string; label: string }[]) => {
    render(<Select data-testid="pick" aria-label="s" value="" onValueChange={() => {}} options={options} />)
    fireEvent.click(document.querySelector('[data-testid="pick"]')!)
    return document.querySelector('[data-testid="pick-popup"]')?.textContent
  }
  it('the opened list says that it is empty', () => {
    expect(open([])).toBe('Nothing to choose')
  })
  it('a list with options says nothing of the kind', () => {
    expect(open([{ value: 'a', label: 'A' }])).toBe('A')
  })
})

describe('Select — the clear button', () => {
  // jsdom lays nothing out, so the size is read from the class: 24px is the smallest target a finger can hit (WCAG 2.5.8).
  for (const [arm, n] of [['plain', 2], ['searchable', 6]] as const) {
    it(`${arm}: is 24px square and empties the choice`, () => {
      const changed: string[] = []
      render(
        <Select data-testid="pick" aria-label="s" value="v0" onValueChange={v => changed.push(v)} allowClear clearLabel="All" options={options(n)} />,
      )
      const clear = document.querySelector('[data-testid="pick-clear"]')!
      expect(clear.className.split(' ')).toContain('size-6')
      fireEvent.click(clear)
      expect(changed).toEqual([''])
    })
  }
})
