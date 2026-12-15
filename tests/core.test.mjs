import assert from 'node:assert/strict';
import { DEFAULT_SETTINGS, bookId, chapterAt, decodeFile, layoutText, lineAtOffset, normalizeText, parseChapters, textChunks, viewportMetrics } from '../web/core.js';

let passed = 0;
async function test(name, fn) {
  await fn(); passed++; process.stdout.write('✓ ' + name + '\n');
}
const measure = text => [...text].length * 10;

await test('normalizes BOM, Windows newlines and tabs consistently', () => {
  assert.equal(normalizeText('\uFEFF第一章\r\n\t正文\r尾声'), '第一章\n    正文\n尾声');
});
await test('decodes UTF-8, UTF-16 and GBK without silently replacing characters', () => {
  assert.deepEqual(decodeFile(new TextEncoder().encode('第一章\r\n正文😀')), { text: '第一章\n正文😀', encoding: 'UTF-8' });
  const utf16 = Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('第一章\n正文', 'utf16le')]);
  assert.deepEqual(decodeFile(utf16), { text: '第一章\n正文', encoding: 'UTF-16LE' });
  assert.deepEqual(decodeFile(Uint8Array.from([0xd6, 0xd0, 0xce, 0xc4])), { text: '中文', encoding: 'GB18030' });
  assert.throws(() => decodeFile(new Uint8Array([0, 1, 0, 2])), /不是文本/);
  assert.throws(() => decodeFile(new Uint8Array()), /没有正文/);
});
await test('same book keeps its identity; equal names with different contents remain separate', () => {
  assert.equal(bookId('a.txt', '正文'), bookId('a.txt', '正文'));
  assert.notEqual(bookId('a.txt', '正文'), bookId('a.txt', '另一部小说'));
  assert.match(bookId('a.txt', '正文'), /^[a-f0-9]{16}$/);
});
await test('chunks preserve astral Unicode across boundaries', () => {
  const text = 'abcd😀后文'.repeat(20);
  const chunks = textChunks(text, 5);
  assert.equal(chunks.join(''), text);
  assert.ok(chunks.every(chunk => !/[\uD800-\uDBFF]$/.test(chunk)));
});
await test('detects Chinese and English chapters with exact character anchors', () => {
  const text = '书名\n\n第一章 初见\n她推开门。\n第二章：风起\n正文\nChapter 3 Home\n正文\n尾声\n结束';
  const chapters = parseChapters(text);
  assert.deepEqual(chapters.map(chapter => chapter.title), ['卷首', '第一章 初见', '第二章：风起', 'Chapter 3 Home', '尾声']);
  for (const chapter of chapters.slice(1)) assert.ok(text.slice(chapter.offset).startsWith(chapter.title));
  assert.equal(chapterAt(chapters, text.indexOf('她')), 1);
  assert.equal(chapterAt(chapters, text.indexOf('第二章')), 2);
  assert.deepEqual(parseChapters('没有章节的故事。'), [{ title: '正文', offset: 0 }]);
});
await test('layout preserves blank lines, indent and every source character', async () => {
  const text = '第一章 初见\n\n  窗外的风轻轻吹过。\n最后一段';
  const lines = await layoutText(text, 40, measure);
  for (const line of lines) assert.equal(line.text, text.slice(line.start, line.end));
  assert.ok(lines.some(line => line.text === ''));
  assert.ok(lines.some(line => line.text.startsWith('  ')));
  assert.equal(lines.map(line => line.text).join(''), text.replace(/\n/g, ''));
  assert.ok(lines.every(line => measure(line.text) <= 40));
});
await test('layout never splits combining marks or emoji sequences', async () => {
  const text = 'á👩‍💻🇨🇳😀中';
  const lines = await layoutText(text, 10, () => 10);
  assert.deepEqual(lines.map(line => line.text), ['á', '👩‍💻', '🇨🇳', '😀', '中']);
  assert.equal(lines[1].start, 2);
  assert.equal(lines[2].start, 7);
});
await test('letter spacing participates in wrapping', async () => {
  const compact = await layoutText('一二三四五六', 36, measure);
  const spaced = await layoutText('一二三四五六', 36, measure, { letterSpacing: 4 });
  assert.equal(compact[0].text, '一二三');
  assert.equal(spaced[0].text, '一二');
});
await test('changing width restores the line that contains the saved source anchor', async () => {
  const text = '春风又绿江南岸明月何时照我还'.repeat(4);
  const original = await layoutText(text, 50, measure);
  const offset = original[7].start;
  const resized = await layoutText(text, 30, measure);
  const line = resized[lineAtOffset(resized, offset)];
  assert.ok(line.start <= offset && line.end > offset);
});
await test('viewport always has an integer number of full rows', () => {
  for (let height = 0; height < 600; height += 7.3) {
    for (const size of [10, 15, 23, 36]) {
      const metrics = viewportMetrics(height, size, 1.7);
      assert.ok(metrics.height <= height);
      assert.equal(metrics.height % metrics.rowHeight, 0);
      assert.equal(metrics.pageStep, Math.max(1, metrics.rows - 1));
    }
  }
  assert.equal(viewportMetrics(3, 36, 2.5).rows, 0);
  assert.equal(DEFAULT_SETTINGS.fontSize, 15);
});
await test('superseded layout cancels at a yield point', async () => {
  let yields = 0;
  const lines = await layoutText('中'.repeat(20000), 80, measure, {
    yieldTask: async () => { yields++; }, cancelled: () => true,
  });
  assert.equal(lines, null);
  assert.equal(yields, 1);
});
process.stdout.write('Passed ' + passed + ' reader core tests.\n');
