// @vitest-environment jsdom
//
// The virtualized table lays its columns out itself, from their widths. When those add up to less
// than the room there is, the columns share the rest, so the table never ends in a blank strip.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import { Table } from './table'

let root: Root | null = null
let host: HTMLDivElement | null = null

function mountHead(): HTMLElement[] {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() =>
    root!.render(
      <Table<{ id: string; name: string }>
        data-testid="t"
        rowKey="id"
        virtualized
        dataSource={[{ id: 'a', name: 'first' }]}
        columns={[
          { key: 'name', title: 'Name', width: 280 },
          { key: 'id', title: 'Id' },
        ]}
      />,
    ),
  )
  return [...host.querySelectorAll('th')]
}

afterEach(() => {
  act(() => root?.unmount())
  host?.remove()
  root = null
  host = null
})

describe('virtualized table width', () => {
  it('fills the room it has', () => {
    const [name] = mountHead()
    expect(name.closest('table')!.className).toContain('min-w-full')
  })

  it('lets every column grow from its own width and never shrink below it', () => {
    const heads = mountHead()
    expect(heads.map(h => h.style.width)).toEqual(['280px', '160px'])
    for (const h of heads) {
      expect(h.style.flexGrow).toBe('1')
      expect(h.style.flexShrink).toBe('0')
    }
  })
})
