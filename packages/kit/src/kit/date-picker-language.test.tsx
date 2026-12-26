// @vitest-environment jsdom
/** The calendar speaks the language of the page. It said "December 2026, Su Mo Tu" on Vietnamese pages. */
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeAll, beforeEach, expect, it } from 'vitest'
import { DatePicker } from './date-picker'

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
  document.documentElement.lang = ''
})

const openCalendar = async (lang: string) => {
  document.documentElement.lang = lang
  act(() => root.render(<DatePicker data-testid="day" aria-label="Day" placeholder="Day" value="2026-12-26" />))
  await act(async () => host.querySelector('button')?.click())
  const heads = [...document.querySelectorAll('th')].map(th => th.textContent)
  return { heads, text: document.body.textContent ?? '', trigger: host.querySelector('button')?.textContent }
}

it('is Vietnamese on a Vietnamese page: the month, the weekdays from Monday, the chosen day', async () => {
  const { heads, text, trigger } = await openCalendar('vi')
  expect(heads.slice(0, 2)).toEqual(['Th 2', 'Th 3'])
  expect(text).toContain('Tháng Mười Hai 2026')
  expect(text).not.toContain('December')
  expect(trigger).not.toContain('Dec')
})

it('stays English on an English page', async () => {
  const { heads, text } = await openCalendar('en-US')
  expect(heads[0]).toBe('Su')
  expect(text).toContain('December 2026')
})
