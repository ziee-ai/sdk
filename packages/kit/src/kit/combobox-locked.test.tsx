// @vitest-environment jsdom
/**
 * A Combobox that is disabled or still loading takes no typing. Its input used to stay enabled while only the list was
 * locked: the person typed, no list opened, and the text stayed behind once the options had arrived.
 */
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeAll, beforeEach, expect, it } from 'vitest'
import { Combobox } from './combobox'

const options = [{ value: 'a', label: 'Alpha' }]
let host: HTMLDivElement
let root: Root

beforeAll(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
})
beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})
afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

const draw = (props: { disabled?: boolean; loading?: boolean }) => {
  act(() => root.render(<Combobox data-testid="pick" aria-label="Pick" placeholder="Pick" emptyText="None" onValueChange={() => undefined} options={options} value="a" {...props} />))
  const controls = [...host.querySelectorAll<HTMLInputElement | HTMLButtonElement>('input, button')]
  return { input: host.querySelector('input')?.disabled, all: controls.every(c => c.disabled), count: controls.length }
}

it('locks the input and its buttons while the options are loading, and opens them again afterwards', () => {
  const loading = draw({ loading: true })
  expect(loading.count).toBeGreaterThan(0)
  expect(loading).toMatchObject({ input: true, all: true })
  expect(draw({ loading: false }).input).toBe(false)
})

it('locks them when the field is disabled', () => {
  expect(draw({ disabled: true })).toMatchObject({ input: true, all: true })
})
