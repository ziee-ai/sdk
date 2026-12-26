// @vitest-environment jsdom
//
// OPTIONS THAT ARRIVE WHILE THE LIST IS OPEN. `showSearch: 'auto'` picks one of two forms by the
// number of options. A page that loads its options late crosses that number while a person has the
// list open, and a change of form takes the open list away. The form a list was opened in stays
// until it is closed and left.

import { describe, it, expect, beforeAll, afterEach } from 'vitest'
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import { Select } from './select'

beforeAll(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  globalThis.ResizeObserver ??= class {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  } as never
  if (typeof (globalThis as { PointerEvent?: unknown }).PointerEvent !== 'function') {
    ;(globalThis as { PointerEvent?: unknown }).PointerEvent = class extends MouseEvent {} as never
  }
})

afterEach(cleanup)

const select = (n: number) => (
  <Select
    data-testid="picker"
    aria-label="Picker"
    options={Array.from({ length: n }, (_, i) => ({ label: `Option ${i + 1}`, value: `o${i + 1}` }))}
  />
)

const trigger = () => document.querySelector<HTMLElement>('[data-testid="picker"]')!
const shown = () => [...document.querySelectorAll('[role="option"]')].map((o) => o.textContent)
const settle = () => act(async () => { await new Promise((r) => setTimeout(r, 30)) })

async function open(): Promise<void> {
  await act(async () => {
    fireEvent.pointerDown(trigger(), { button: 0, pointerType: 'mouse' })
    fireEvent.mouseDown(trigger(), { button: 0 })
    fireEvent.click(trigger())
  })
  await settle()
}

describe('options that arrive while the list is open', () => {
  it('a list opened with two options stays open when six are there', async () => {
    const r = render(select(2))
    await open()
    expect(shown()).toHaveLength(2)
    const before = trigger()
    r.rerender(select(6))
    await settle()
    expect(shown()).toHaveLength(6)
    expect(trigger()).toBe(before)
  })

  it('a searchable list stays open when only two options are left', async () => {
    const r = render(select(6))
    await open()
    expect(shown()).toHaveLength(6)
    r.rerender(select(2))
    await settle()
    expect(shown()).toHaveLength(2)
    expect(document.querySelector('input[role="combobox"], [cmdk-input], input:not([type="hidden"])')).not.toBeNull()
  })

  it('a closed list takes the form its options ask for', async () => {
    const r = render(select(2))
    r.rerender(select(6))
    await open()
    expect(shown()).toHaveLength(6)
    expect(document.querySelector('input:not([type="hidden"])')).not.toBeNull()
  })
})
