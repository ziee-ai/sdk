/** The kit's own fallback words, in the language of the page (`<html lang>`). An app that passes its own label wins. */
const VI = {
  'Add tab': 'Thêm thẻ',
  'Choose columns': 'Chọn cột',
  Clear: 'Xóa',
  "Couldn't load": 'Không tải được',
  Details: 'Chi tiết',
  'Filter rows': 'Lọc dòng',
  'Filter…': 'Lọc…',
  'Go to next page': 'Sang trang sau',
  'Go to previous page': 'Về trang trước',
  'Hide details': 'Ẩn chi tiết',
  Loading: 'Đang tải',
  More: 'Thêm',
  'More pages': 'Các trang khác',
  'No match': 'Không có kết quả phù hợp',
  'Nothing to choose': 'Chưa có mục nào để chọn',
  'Search…': 'Tìm…',
  'Search options': 'Tìm trong danh sách',
  'Toggle Sidebar': 'Mở hoặc thu gọn thanh bên',
  'Try again': 'Thử lại',
} as const

/** Read while rendering, never once at import: the page may change its language later. */
export function pageWord(word: keyof typeof VI): string {
  return typeof document !== 'undefined' && document.documentElement.lang.startsWith('vi') ? VI[word] : word
}

/**
 * What a full text box says. `dropped` is how many characters of the last paste were not taken; 0 when the box only
 * reached its limit; `length` is more than `max` for a stored text that was written before there was a limit. A whole
 * sentence per language, because the number stands in the middle of it.
 */
export function limitSentence(max: number, dropped: number, length = max): string {
  const vi = typeof document !== 'undefined' && document.documentElement.lang.startsWith('vi')
  const n = (value: number) => value.toLocaleString(vi ? 'vi-VN' : 'en-US')
  if (length > max) {
    return vi
      ? `Nội dung dài ${n(length)} ký tự, quá giới hạn ${n(max)}. Cần rút ngắn trước khi viết hoặc dán thêm.`
      : `The text has ${n(length)} characters, more than the limit of ${n(max)}. Shorten it before you add to it.`
  }
  if (vi) {
    return dropped > 0
      ? `Đã đủ ${n(max)} ký tự. ${n(dropped)} ký tự cuối của đoạn vừa dán không được nhận.`
      : `Đã đủ ${n(max)} ký tự, không nhận thêm.`
  }
  return dropped > 0
    ? `The limit of ${n(max)} characters is reached. The last ${n(dropped)} of the pasted text were not taken.`
    : `The limit of ${n(max)} characters is reached.`
}
