// @vitest-environment jsdom
/** The kit's own fallback words follow the page's language. "No match" and "Try again" stood on Vietnamese pages. */
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeAll, beforeEach, expect, it } from 'vitest'
import { ErrorState } from './error-state'
import { Input } from './input'

let host: HTMLDivElement
let root: Root

beforeAll(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
})
beforeEach(() => {
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})
afterEach(() => {
  act(() => root.unmount())
  host.remove()
  document.documentElement.lang = ''
})

function buttons(lang: string, node: ReactNode): (string | null)[] {
  document.documentElement.lang = lang
  act(() => root.render(node))
  return [...host.querySelectorAll('button')].map(b => b.getAttribute('aria-label') ?? b.textContent)
}

const retry = () => {}

it('speaks Vietnamese on a Vietnamese page and English elsewhere', () => {
  const page = (key: string) => (
    <div key={key}>
      <Input data-testid="i" allowClear value="a" onChange={retry} aria-label="x" />
      <ErrorState data-testid="e" resource="x" onRetry={retry} />
    </div>
  )
  expect(buttons('vi', page('vi'))).toEqual(['Xóa', 'Thử lại'])
  expect(buttons('en-US', page('en'))).toEqual(['Clear', 'Try again'])
})

it('an own label of the app wins', () => {
  expect(buttons('vi', <ErrorState data-testid="e" resource="x" onRetry={retry} retryLabel="Tải lại" />)).toEqual(['Tải lại'])
})

function text(lang: string, node: ReactNode): string {
  document.documentElement.lang = lang
  act(() => root.render(node))
  return host.textContent ?? ''
}

it('the title of a failed load is one sentence in the page\'s language', () => {
  const failed = (key: string, resource: string) => <ErrorState key={key} data-testid="e" resource={resource} />
  expect(text('vi', failed('1', 'Danh sách cơ sở'))).toBe('Không tải được danh sách cơ sở')
  expect(text('en-US', failed('2', 'Collection contract'))).toBe("Couldn't load collection contract")
  expect(text('en-US', failed('3', 'X-ray licences'))).toBe("Couldn't load X-ray licences")
})

it('a sentence of the app stands alone', () => {
  expect(text('vi', <ErrorState data-testid="e" title="Không đủ quyền" />)).toBe('Không đủ quyền')
})
