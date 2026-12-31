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
