export const DEFAULT_SETTINGS = Object.freeze({
  fontFamily: 'system', customFont: '', fontSize: 15, letterSpacing: 0.5,
  lineHeight: 1.8, fontWeight: 400, theme: 'ide',
});
export const MAX_BOOK_BYTES = 8 * 1024 * 1024;
const encoder = new TextEncoder();
const segmenter = typeof Intl.Segmenter === 'function'
  ? new Intl.Segmenter('zh', { granularity: 'grapheme' }) : null;

export function normalizeText(text) {
  return text.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').replace(/\t/g, '    ');
}

export function decodeFile(data) {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  let encoding = 'UTF-8';
  let text;
  if (bytes[0] === 0xff && bytes[1] === 0xfe) encoding = 'UTF-16LE';
  else if (bytes[0] === 0xfe && bytes[1] === 0xff) encoding = 'UTF-16BE';
  try {
    text = new TextDecoder(encoding, { fatal: true }).decode(bytes);
  } catch {
    if (encoding !== 'UTF-8') throw new Error('文件编码不完整，请转换为 UTF-8 后重试。');
    encoding = 'GB18030';
    try { text = new TextDecoder('gb18030', { fatal: true }).decode(bytes); }
    catch { throw new Error('无法识别文件编码，请选择 UTF-8、UTF-16 或 GBK 编码的 TXT 文件。'); }
  }
  text = normalizeText(text);
  if (text.includes('\0')) throw new Error('这个文件似乎不是文本小说，请选择 TXT 文件。');
  if (!text.trim()) throw new Error('文件里还没有正文，请选择其他 TXT 文件。');
  if (encoder.encode(text).length > MAX_BOOK_BYTES) throw new Error('首版支持解码后不超过 8 MiB 的小说，请分卷导入。');
  return { text, encoding };
}

// Two independent 32-bit streams: stable in opaque-origin web views without Web Crypto.
export function bookId(name, text) {
  let a = 0x811c9dc5;
  let b = 0x9e3779b9;
  for (const value of [name, '\0', text]) {
    for (let i = 0; i < value.length; i++) {
      const code = value.charCodeAt(i);
      a = Math.imul(a ^ code, 0x01000193);
      b = Math.imul(b ^ code, 0x85ebca6b);
      b ^= b >>> 13;
    }
  }
  return (a >>> 0).toString(16).padStart(8, '0') + (b >>> 0).toString(16).padStart(8, '0');
}

export function textChunks(text, units = 24000) {
  const result = [];
  for (let start = 0; start < text.length;) {
    let end = Math.min(text.length, start + units);
    if (end < text.length && /[\uD800-\uDBFF]/.test(text[end - 1])) end--;
    result.push(text.slice(start, end));
    start = end;
  }
  return result;
}

const CHAPTER = /^(?:第[零〇一二三四五六七八九十百千万两壹贰叁肆伍陆柒捌玖拾佰仟0-9０-９]+[章节回卷部篇集](?:[\s　:：、.．—-].*|[^\s　:：、.．—-]{0,30})?|chapter\s+(?:\d+|[ivxlcdm]+)(?:\b.*)|(?:序章|序言|楔子|引子|前言|后记|後記|尾声|尾聲|终章|終章|番外)(?:[\s　:：、.．—-].*)?)$/i;

export function parseChapters(text) {
  const chapters = [];
  let start = 0;
  while (start < text.length) {
    let end = text.indexOf('\n', start);
    if (end < 0) end = text.length;
    const title = text.slice(start, end).trim();
    if (title.length <= 70 && CHAPTER.test(title)) chapters.push({ title, offset: start });
    start = end + 1;
  }
  if (!chapters.length) return [{ title: '正文', offset: 0 }];
  if (chapters[0].offset > 0 && text.slice(0, chapters[0].offset).trim()) {
    chapters.unshift({ title: '卷首', offset: 0 });
  }
  return chapters;
}

export function chapterAt(chapters, offset) {
  let low = 0;
  let high = chapters.length - 1;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (chapters[middle].offset <= offset) low = middle; else high = middle - 1;
  }
  return low;
}

export function lineAtOffset(lines, offset) {
  if (!lines.length) return 0;
  let low = 0;
  let high = lines.length - 1;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (lines[middle].start <= offset) low = middle; else high = middle - 1;
  }
  return low;
}

export function viewportMetrics(height, fontSize, lineHeight) {
  const rowHeight = Math.ceil(fontSize * lineHeight);
  const rows = Math.max(0, Math.floor(Math.max(0, height) / rowHeight));
  return { rowHeight, rows, height: rows * rowHeight, pageStep: Math.max(1, rows - 1) };
}

function* graphemes(text) {
  if (segmenter) {
    for (const part of segmenter.segment(text)) yield part.segment;
  } else {
    // Current OpenIDEA WebViews have Intl.Segmenter; retain code-point safety in old previews.
    yield* text;
  }
}

/** Greedy grapheme wrapping. Every row maps back to the original UTF-16 character anchor. */
export async function layoutText(text, width, measure, { letterSpacing = 0, cancelled = () => false, yieldTask = () => new Promise(resolve => setTimeout(resolve, 0)) } = {}) {
  const lines = [];
  const cache = new Map();
  let start = 0;
  let consumed = 0;
  while (start < text.length) {
    let end = text.indexOf('\n', start);
    if (end < 0) end = text.length;
    const paragraph = text.slice(start, end);
    let rowStart = start;
    let offset = start;
    let rowWidth = 0;
    let rowText = '';
    for (const grapheme of graphemes(paragraph)) {
      if (!cache.has(grapheme)) cache.set(grapheme, measure(grapheme) + letterSpacing);
      const advance = cache.get(grapheme);
      if (rowText && rowWidth + advance > width) {
        lines.push({ start: rowStart, end: offset, text: rowText });
        rowStart = offset; rowText = ''; rowWidth = 0;
      }
      rowText += grapheme;
      rowWidth += advance;
      offset += grapheme.length;
      consumed += grapheme.length;
      if (consumed >= 16000) {
        consumed = 0;
        await yieldTask();
        if (cancelled()) return null;
      }
    }
    lines.push({ start: rowStart, end, text: rowText });
    start = end + 1;
    if (lines.length % 200 === 0) {
      await yieldTask();
      if (cancelled()) return null;
    }
  }
  return lines;
}
