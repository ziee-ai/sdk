// @vitest-environment jsdom
//
// A BOX THAT CUTS A PASTED TEXT SAYS SO. `maxLength` makes the browser drop the end of a paste without a word; a long
// history copied into such a box looked complete when it was saved. Rule: internal/clamp-notice.tsx, case 3 (DISCARD).
import { afterEach, beforeAll, describe, expect, it } from 'vitest'
import * as React from 'react'
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { Input } from './input'
import { Textarea } from './textarea'

beforeAll(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
})
afterEach(() => {
  cleanup()
  document.documentElement.lang = ''
})

const MAX = 2000
const notice = (root: HTMLElement) => root.querySelector('[data-slot=limit-notice]')
type Kind = typeof Textarea | typeof Input

function Box({ kind, max = MAX, start = '' }: { kind: Kind; max?: number; start?: string }) {
  const [text, setText] = React.useState(start)
  const Kit = kind as typeof Input
  return <Kit data-testid="box" maxLength={max} value={text} onChange={e => setText(e.target.value)} />
}
const box = () => screen.getByTestId<HTMLTextAreaElement>('box')
/** What a browser does with a paste at the end: the event, then the text cut at the limit. */
function paste(text: string) {
  fireEvent.paste(box(), { clipboardData: { getData: () => text } })
  const next = (box().value + text.replace(/\r\n/g, '\n')).slice(0, box().maxLength)
  if (next !== box().value) fireEvent.change(box(), { target: { value: next } })
}
const type = (text: string) => fireEvent.change(box(), { target: { value: text } })

describe('a pasted text longer than the box', () => {
  it.each([['Textarea', Textarea], ['Input', Input]] as const)('%s says how many characters were not taken', (_, kind) => {
    document.documentElement.lang = 'vi'
    const { container } = render(<Box kind={kind} />)
    expect(notice(container)?.textContent).toBe('')
    paste('a'.repeat(MAX + 10))
    expect(box().value.length).toBe(MAX)
    expect(notice(container)?.textContent).toBe('Đã đủ 2.000 ký tự. 10 ký tự cuối của đoạn vừa dán không được nhận.')
    expect(notice(container)?.getAttribute('aria-live')).toBe('polite')
    type('a'.repeat(MAX - 1))
    expect(notice(container)?.textContent).toBe('')
  })

  it('counts only what was lost when the box already held text, and nothing of the earlier paste later', () => {
    const { container } = render(<Box kind={Textarea} max={10} start="12345678" />)
    paste('abcde')
    expect(notice(container)?.textContent).toContain('last 3 of the pasted text')
    type('1234567')
    type('1234567890')
    expect(notice(container)?.textContent).toBe('The limit of 10 characters is reached.')
  })

  it('a paste into a box that is already full is lost whole, and says so', () => {
    const { container } = render(<Box kind={Input} max={4} start="1234" />)
    paste('567')
    expect(notice(container)?.textContent).toContain('last 3 of the pasted text')
  })

  it('a line break of a Windows text counts once, as the browser counts it', () => {
    const { container } = render(<Box kind={Input} max={5} />)
    paste('a\r\nb\r\nc')
    expect(notice(container)?.textContent).toBe('')
  })
})

describe('a box filled by typing', () => {
  it('Textarea speaks at exactly the limit and is silent one character below', () => {
    document.documentElement.lang = 'vi'
    const { container } = render(<Box kind={Textarea} />)
    type('a'.repeat(MAX - 1))
    expect(notice(container)?.textContent).toBe('')
    type('a'.repeat(MAX))
    expect(notice(container)?.textContent).toBe('Đã đủ 2.000 ký tự, không nhận thêm.')
  })

  it('Input stays silent: a PIN or a code always reaches its length', () => {
    const { container } = render(<Box kind={Input} max={6} />)
    type('123456')
    expect(notice(container)?.textContent).toBe('')
  })
})

it('a box that keeps its own text speaks too, and the caller still hears every change and paste', () => {
  const heard: string[] = []
  const { container } = render(
    <Textarea data-testid="box" maxLength={3} defaultValue="a" onChange={e => heard.push(e.target.value)} onPaste={() => heard.push('paste')} />,
  )
  paste('bcd')
  expect(heard).toEqual(['paste', 'abc'])
  expect(notice(container)?.textContent).toContain('last 1 of the pasted text')
})

it('the box is the same element before and after the line appears, and a box without a limit gets no line', () => {
  const { container, rerender } = render(<Box kind={Textarea} max={3} />)
  const before = box()
  type('abc')
  expect(box()).toBe(before)
  rerender(<Textarea data-testid="box" />)
  expect(notice(container)).toBeNull()
})

it('text dropped with the mouse counts like a paste', () => {
  const { container } = render(<Box kind={Input} max={5} start="abc" />)
  fireEvent.drop(box(), { dataTransfer: { getData: () => 'defg' } })
  type('abcde')
  expect(notice(container)?.textContent).toContain('last 2 of the pasted text')
})

it('text moved inside the box is not counted as lost when the box is full later', () => {
  const { container } = render(<Box kind={Input} max={5} start="abcd" />)
  fireEvent.drop(box(), { dataTransfer: { getData: () => 'ab' } })
  type('cdab')
  type('cdabe')
  expect(notice(container)?.textContent).toBe('')
})

it.each([['Textarea', Textarea], ['Input', Input]] as const)('%s shows a stored text over the limit whole and says it is too long', (_, kind) => {
  document.documentElement.lang = 'vi'
  const { container } = render(<Box kind={kind} max={2000} start={'a'.repeat(2500)} />)
  expect(box().value.length).toBe(2500)
  expect(notice(container)?.textContent).toBe('Nội dung dài 2.500 ký tự, quá giới hạn 2.000. Cần rút ngắn trước khi viết hoặc dán thêm.')
  type('a'.repeat(1999))
  expect(notice(container)?.textContent).toBe('')
})

it('an accent that is still being typed at the limit is not called a text that is too long', () => {
  const { container } = render(<Box kind={Textarea} max={3} start="ab" />)
  fireEvent.input(box(), { target: { value: 'abaa' }, isComposing: true })
  expect(notice(container)?.textContent).toBe('The limit of 3 characters is reached.')
  type('abâ')
  expect(box().value).toBe('abâ')
  expect(notice(container)?.textContent).toBe('The limit of 3 characters is reached.')
})

it('a masked box says it too, by number only', () => {
  const Secret = () => {
    const [text, setText] = React.useState('')
    return <Input type="password" data-testid="box" maxLength={8} value={text} onChange={e => setText(e.target.value)} />
  }
  const { container } = render(<Secret />)
  paste('geheim-1234')
  expect(notice(container)?.textContent).toBe('The limit of 8 characters is reached. The last 3 of the pasted text were not taken.')
})

it('the page moves to the line after a cut paste, and not while somebody types', async () => {
  const moved: (string | null)[] = []
  Element.prototype.scrollIntoView = function (this: Element) { moved.push(this.getAttribute('data-slot')) }
  const frame = () => act(() => new Promise<void>(done => requestAnimationFrame(() => done())))
  render(<Box kind={Textarea} max={5} />)
  type('abcde')
  await frame()
  expect(moved).toEqual([])
  type('abc')
  paste('defg')
  await frame()
  expect(moved).toEqual(['limit-notice'])
})
