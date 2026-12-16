import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { mkdir, readFile } from 'node:fs/promises';
import { chromium } from 'playwright';
import { createServer } from '../tools/serve.mjs';
import { DEFAULT_SETTINGS, bookId } from '../web/core.js';

const server = createServer();
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const base = 'http://127.0.0.1:' + server.address().port;
const installedChrome = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const executablePath = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE || (existsSync(installedChrome) ? installedChrome : undefined);
const browser = await chromium.launch({ executablePath, headless: true });
await mkdir('artifacts/screenshots', { recursive: true });
const context = await browser.newContext({ viewport: { width: 380, height: 800 }, deviceScaleFactor: 1.25 });
const page = await context.newPage();
const errors = [];
page.on('pageerror', error => errors.push(error.message));
const fixture = [1, 2, 3].map((chapter, index) => {
  const title = ['第一章 风起', '第二章 灯火', '第三章 远行'][index];
  return title + '\n\n' + Array.from({ length: 36 }, (_, paragraph) =>
    '　　' + chapter + '-' + paragraph + ' 窗外的雨停了，远处传来电车驶过的声音。她合上书，想起那条通往海边的小路。故事里的每一次重逢，都藏着未说出口的话。月光落在窗台，像一封迟到的信。' + (paragraph % 6 === 0 ? ' á 👩‍💻 Hello, world.' : '')
  ).join('\n\n');
}).join('\n\n');
let passed = 0;
async function test(name, fn) { await fn(); passed++; process.stdout.write('✓ ' + name + '\n'); }
async function settled(surface = page) {
  await surface.waitForFunction(() => document.documentElement.dataset.ready === 'true' && document.documentElement.dataset.layout !== 'pending');
  await surface.locator('#layout-status').waitFor({ state: 'hidden' });
}
async function first(surface = page) { return Number(await surface.locator('.reading-line').first().getAttribute('data-start')); }
async function panel(name, surface = page) {
  if (await surface.locator('#settings-button').getAttribute('aria-expanded') !== 'true') await surface.locator('#settings-button').click();
  await surface.locator('#' + name + '-tab').click();
}
async function saved(surface = page) {
  await surface.locator('#save-status[data-status="saved"]').waitFor({ state: 'attached' });
}
async function open(name, text, surface = page) {
  await panel('library', surface);
  const chooserPromise = page.waitForEvent('filechooser');
  await surface.locator('#open-button').click();
  await (await chooserPromise).setFiles({ name, mimeType: 'text/plain', buffer: Buffer.from(text) });
  await surface.waitForFunction(name => document.getElementById('reader').dataset.bookName === name, name);
  await settled(surface);
  await saved(surface);
  await surface.locator('#settings-drawer').waitFor({ state: 'hidden' });
}
async function bounds(surface = page) {
  const result = await surface.evaluate(() => {
    const area = document.getElementById('reading-area').getBoundingClientRect();
    const pageElement = document.getElementById('page');
    const pageBounds = pageElement.getBoundingClientRect();
    const rows = [...document.querySelectorAll('.reading-line')];
    const expectedHeight = Number.parseFloat(getComputedStyle(pageElement).lineHeight);
    return { count: rows.length, height: pageBounds.height, expectedHeight,
      invalid: rows.flatMap(row => {
        const rect = row.getBoundingClientRect();
        return rect.top < pageBounds.top - .1 || rect.bottom > pageBounds.bottom + .1 || rect.bottom > area.bottom + .1 || Math.abs(rect.height - expectedHeight) > .1 || row.scrollWidth > row.clientWidth + 1
          ? [{ text: row.textContent, top: rect.top, bottom: rect.bottom, pageBottom: pageBounds.bottom, areaBottom: area.bottom, width: row.clientWidth, scrollWidth: row.scrollWidth }] : [];
      }),
    };
  });
  assert.ok(result.count > 0, 'at least one complete line is visible');
  assert.equal(result.height % result.expectedHeight, 0, 'viewport is an exact number of rows');
  assert.deepEqual(result.invalid, [], 'all text rows fit completely within the viewport');
}
async function anchorContains(offset, surface = page) {
  const line = surface.locator('.reading-line').first();
  assert.ok(Number(await line.getAttribute('data-start')) <= offset);
  assert.ok(Number(await line.getAttribute('data-end')) >= offset);
}
async function chooseBook(name, surface = page) {
  await panel('library', surface);
  await surface.locator('.book-item').filter({ has: surface.locator('.book-name', { hasText: name }) }).click();
  await surface.waitForFunction(name => document.getElementById('reader').dataset.bookName === name, name);
  await surface.locator('#settings-drawer').waitFor({ state: 'hidden' });
  await settled(surface);
}

try {
  await test('automatic cloud sync batches reading changes and avoids repeated focus and background triggers', async () => {
    const schedulerContext = await browser.newContext();
    const schedulerPage = await schedulerContext.newPage();
    try {
      await schedulerPage.route('**/reader.js', route => route.fulfill({ contentType: 'text/javascript', body: '' }));
      const time = new Date('2026-12-16T00:00:00Z');
      await schedulerPage.clock.install({ time });
      await schedulerPage.clock.pauseAt(time);
      await schedulerPage.goto(base);
      await schedulerPage.evaluate(async () => {
        const { CloudSync } = await import('/cloud.js');
        window.syncStarts = 0;
        const bridge = {
          preview: false,
          onCloud: callback => { window.cloudUpdate = callback; },
          request: async op => {
            if (op === 'cloud-start') { window.syncStarts++; return { done: false }; }
            if (op === 'cloud-step') return { done: true, status: { lastSync: Date.now(), pending: false, diagnostic: null }, ready: null, warnings: [] };
            throw new Error('Unexpected cloud operation ' + op);
          },
        };
        window.cloudScheduler = new CloudSync(bridge, () => {}, () => true);
        window.cloudScheduler.start({ config: { enabled: true }, lastSync: Date.now() });
      });
      await schedulerPage.clock.runFor(1000);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 0, 'reopening recently synced data must not immediately sync again');
      await schedulerPage.evaluate(() => window.cloudScheduler.changed());
      await schedulerPage.clock.runFor(59000);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 0);
      await schedulerPage.evaluate(() => window.cloudScheduler.changed());
      await schedulerPage.clock.runFor(1100);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 1, 'continuous reading must not postpone the first change indefinitely');
      await schedulerPage.clock.runFor(20000);
      await schedulerPage.evaluate(() => {
        window.dispatchEvent(new Event('focus'));
        document.dispatchEvent(new Event('visibilitychange'));
      });
      await schedulerPage.clock.runFor(1000);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 1, 'briefly returning to the reader must not restart synchronization');
      await schedulerPage.evaluate(() => window.dispatchEvent(new Event('online')));
      await schedulerPage.clock.runFor(1000);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 1, 'network events must respect the recent sync cooldown');
      await schedulerPage.evaluate(() => {
        window.cloudUpdate({ syncing: true });
        window.cloudUpdate({ result: { status: { lastSync: Date.now(), pending: false, diagnostic: null }, ready: null, warnings: [] } });
      });
      await schedulerPage.clock.runFor(299000);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 1, 'host updates must replace earlier webview timers');
      await schedulerPage.clock.runFor(1100);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 2);
      await schedulerPage.evaluate(() => { void window.cloudScheduler.sync(); });
      await schedulerPage.clock.runFor(100);
      assert.equal(await schedulerPage.evaluate(() => window.syncStarts), 3, 'manual sync remains immediately available');
    } finally { await schedulerContext.close(); }
  });
  await test('opens the sidebar at a realistic width without overflowing', async () => {
    await page.goto(base); await settled();
    assert.ok(await page.locator('#empty-state').isVisible());
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 380);
    await page.screenshot({ path: 'artifacts/screenshots/01-empty.png' });
  });
  await test('imports a local TXT and renders only complete lines', async () => {
    await open('海边来信.txt', fixture);
    assert.equal(await page.locator('#chapter-title').textContent(), '第一章 风起');
    await bounds();
    await page.screenshot({ path: 'artifacts/screenshots/02-reader.png' });
  });
  await test('reading uses almost the entire sidebar with a single settings entry', async () => {
    const geometry = await page.evaluate(() => {
      const area = document.getElementById('reading-area').getBoundingClientRect();
      return { top: area.top, height: area.height, viewport: innerHeight, buttons: [...document.querySelectorAll('#app button')].filter(element => element.getClientRects().length).map(element => element.id) };
    });
    assert.ok(geometry.top <= 34);
    assert.ok(geometry.height / geometry.viewport > .95);
    assert.deepEqual(geometry.buttons, ['settings-button']);
    assert.equal(await page.locator('.app-header, .chapter-heading, .footer').count(), 0);
  });
  await test('j/k move exactly one row and h/l switch chapters', async () => {
    await page.locator('#reader').focus();
    const original = await first();
    const next = Number(await page.locator('.reading-line').nth(1).getAttribute('data-start'));
    await page.keyboard.press('j'); assert.equal(await first(), next);
    await page.keyboard.press('k'); assert.equal(await first(), original);
    await page.keyboard.press('l'); assert.equal(await page.locator('#chapter-title').textContent(), '第二章 灯火');
    await page.keyboard.press('h'); assert.equal(await page.locator('#chapter-title').textContent(), '第一章 风起');
    await bounds();
  });
  await test('page turns overlap one whole row and wheel scrolling remains aligned', async () => {
    const last = Number(await page.locator('.reading-line').last().getAttribute('data-start'));
    await page.keyboard.press('Space'); assert.equal(await first(), last);
    await bounds();
    const beforeWheel = await first();
    await page.mouse.move(150, 330); await page.mouse.wheel(0, 83);
    await page.waitForFunction(before => Number(document.querySelector('.reading-line').dataset.start) > before, beforeWheel);
    await bounds();
    await page.keyboard.press('End'); await bounds();
    assert.equal(await page.locator('#progress-label').textContent(), '100.0%');
    await page.keyboard.press('g'); await page.keyboard.press('g'); assert.equal(await first(), 0);
  });
  let savedOffset;
  await test('font changes preserve the character anchor and inputs do not trigger Vim navigation', async () => {
    for (let count = 0; count < 7; count++) await page.keyboard.press('j');
    savedOffset = await first();
    await panel('typography');
    await page.locator('#font-family').selectOption('custom');
    await page.locator('#custom-font').fill('Consolas');
    await page.keyboard.type('hjkl');
    assert.equal(await page.locator('#chapter-title').textContent(), '第一章 风起');
    await page.locator('#custom-font').fill('Microsoft YaHei');
    for (const [id, value] of [['font-size', '23'], ['letter-spacing', '2'], ['line-height', '2.2']]) {
      await page.locator('#' + id).evaluate((element, value) => { element.value = value; element.dispatchEvent(new Event('input', { bubbles: true })); }, value);
    }
    await page.locator('#theme').selectOption('paper');
    await page.locator('#layout-status').waitFor({ state: 'hidden' });
    await page.screenshot({ path: 'artifacts/screenshots/03-settings.png' });
    await page.keyboard.press('Escape'); await settled();
    await anchorContains(savedOffset); await bounds();
    const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('novel-fish.preview.v1')));
    assert.equal(stored.positions[stored.recent.book.id], savedOffset);
  });
  await test('narrow widths, large fonts and short heights never leave a clipped row', async () => {
    for (const viewport of [{ width: 260, height: 513 }, { width: 480, height: 701 }, { width: 320, height: 599 }]) {
      await page.setViewportSize(viewport);
      await page.waitForTimeout(120); await settled();
      await anchorContains(savedOffset); await bounds();
    }
    await page.screenshot({ path: 'artifacts/screenshots/04-paper.png' });
  });
  await test('reloading restores both typography and the same passage', async () => {
    await page.reload(); await settled();
    assert.equal(await page.locator('#file-name').textContent(), '海边来信.txt');
    assert.equal(await page.locator('#font-size').inputValue(), '23');
    assert.equal(await page.locator('#line-height').inputValue(), '2.2');
    await anchorContains(savedOffset); await bounds();
  });
  await test('chapter search and directory navigation work without leaking keystrokes', async () => {
    await panel('toc');
    await page.locator('#chapter-search').fill('第二章');
    assert.equal(await page.locator('.toc-item').count(), 1);
    await page.locator('.toc-item').click();
    assert.equal(await page.locator('#chapter-title').textContent(), '第二章 灯火');
    await bounds();
  });
  await test('large typography and scrollbar dragging keep complete rows', async () => {
    await panel('typography');
    for (const [id, value] of [['font-size', '36'], ['letter-spacing', '4'], ['line-height', '2.5']]) {
      await page.locator('#' + id).evaluate((element, value) => { element.value = value; element.dispatchEvent(new Event('input', { bubbles: true })); }, value);
    }
    await page.keyboard.press('Escape'); await settled(); await bounds();
    await page.locator('#scrollbar').click({ position: { x: 4, y: 100 } });
    await bounds();
    const before = await first();
    await page.setViewportSize({ width: 320, height: 420 });
    await page.waitForTimeout(80); await bounds(); await anchorContains(before);
    await page.setViewportSize({ width: 320, height: 599 });
    await page.waitForTimeout(80); await bounds();
    await panel('typography');
    await page.locator('#reset-settings').click();
    await page.keyboard.press('Escape'); await settled(); await bounds();
  });
  await test('each novel restores its own saved position after switching files', async () => {
    await page.locator('#reader').focus(); await page.keyboard.press('j');
    const bookAOffset = await first();
    await open('另一部小说.txt', '第一章 另一个故事\n' + '不同的正文。'.repeat(350));
    assert.equal(await first(), 0);
    await page.keyboard.press('Space'); const bookBOffset = await first();
    await open('海边来信.txt', fixture); await anchorContains(bookAOffset);
    await open('另一部小说.txt', '第一章 另一个故事\n' + '不同的正文。'.repeat(350));
    await anchorContains(bookBOffset);
    await open('海边来信.txt', fixture);
  });
  await test('library switches cached novels without file dialogs and survives restart', async () => {
    await page.locator('#reader').focus(); await page.keyboard.press('j'); await saved();
    const aOffset = await first();
    await chooseBook('另一部小说.txt');
    await page.keyboard.press('j'); await saved(); const bOffset = await first();
    await chooseBook('海边来信.txt'); await anchorContains(aOffset);
    await page.reload(); await settled(); await anchorContains(aOffset);
    await panel('library');
    assert.equal(await page.locator('.book-item').count(), 2);
    assert.match(await page.locator('.book-item[aria-current="true"]').textContent(), /海边来信.*正在阅读/s);
    await page.screenshot({ path: 'artifacts/screenshots/06-library.png' });
    await chooseBook('另一部小说.txt'); await anchorContains(bOffset); await bounds();
    await chooseBook('海边来信.txt');
  });
  await test('directory marks the current chapter and locates it even after filtering', async () => {
    const chapters = Array.from({ length: 90 }, (_, index) => '第' + (index + 1) + '章 测试章节\n' + '这是一段用来测试章节定位的正文。'.repeat(14)).join('\n\n');
    await open('长篇目录.txt', chapters);
    await panel('toc'); await page.locator('#chapter-search').fill('第65章');
    await page.locator('.toc-item').click();
    await panel('toc');
    assert.equal(await page.locator('.toc-item[aria-current="true"]').count(), 1);
    assert.match(await page.locator('.toc-item[aria-current="true"]').textContent(), /第65章.*当前/);
    await page.locator('#chapter-search').fill('第1章');
    assert.equal(await page.locator('.toc-item[aria-current="true"]').count(), 0);
    await page.locator('#locate-chapter').click();
    assert.equal(await page.locator('#chapter-search').inputValue(), '');
    await page.waitForFunction(() => {
      const list = document.getElementById('chapter-list').getBoundingClientRect();
      const current = document.querySelector('.toc-item[aria-current="true"]').getBoundingClientRect();
      return Math.abs((current.top + current.bottom) / 2 - (list.top + list.bottom) / 2) < 2;
    });
    const alignment = await page.evaluate(() => {
      const list = document.getElementById('chapter-list').getBoundingClientRect();
      const current = document.querySelector('.toc-item[aria-current="true"]').getBoundingClientRect();
      return Math.abs((current.top + current.bottom) / 2 - (list.top + list.bottom) / 2);
    });
    assert.ok(alignment < 2, 'current chapter is centered in the directory');
    await page.screenshot({ path: 'artifacts/screenshots/07-directory.png' });
    await page.locator('#next-chapter').click();
    assert.equal(await page.locator('#chapter-title').textContent(), '第66章 测试章节');
    assert.match(await page.locator('.toc-item[aria-current="true"]').textContent(), /第66章/);
    await page.locator('#prev-chapter').click();
    assert.equal(await page.locator('#chapter-title').textContent(), '第65章 测试章节');
    await page.keyboard.press('Escape'); await bounds();
    await chooseBook('海边来信.txt');
  });
  await test('IDE light and dark tokens style controls while paper only affects the text', async () => {
    await panel('typography');
    await page.evaluate(() => {
      const root = document.documentElement; root.dataset.theme = 'light';
      for (const [key, value] of Object.entries({ bg: '#f7f8fa', fg: '#27282e', 'fg-strong': '#191a1d', 'fg-muted': '#6c707e', border: '#d3d5db', accent: '#3574f0', 'bg-field': '#ffffff', 'bg-selected': '#d4e2ff', 'font-ui': 'Consolas, monospace', 'h-field': '30px', 'radius-control': '2px', 'corner-inset-width': '64px', 'corner-inset-height': '34px' })) root.style.setProperty('--openidea-' + key, value);
    });
    await page.locator('#font-family').selectOption('system');
    await page.locator('#theme').selectOption('ide'); await settled();
    assert.equal(await page.locator('#settings-drawer').evaluate(element => getComputedStyle(element).backgroundColor), 'rgb(247, 248, 250)');
    assert.equal(await page.locator('#app').evaluate(element => getComputedStyle(element).backgroundColor), 'rgb(247, 248, 250)');
    assert.match(await page.locator('#page').evaluate(element => getComputedStyle(element).fontFamily), /Consolas/);
    assert.equal(await page.locator('#font-family').evaluate(element => getComputedStyle(element).minHeight), '30px');
    await page.screenshot({ path: 'artifacts/screenshots/08-light-theme.png' });
    await page.locator('#theme').selectOption('paper');
    assert.equal(await page.locator('#app').evaluate(element => getComputedStyle(element).backgroundColor), 'rgb(245, 241, 231)');
    assert.equal(await page.locator('#settings-drawer').evaluate(element => getComputedStyle(element).backgroundColor), 'rgb(247, 248, 250)');
    await page.locator('#theme').selectOption('ide');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; document.documentElement.removeAttribute('style'); });
    await page.locator('#reset-settings').click(); await page.keyboard.press('Escape'); await settled(); await bounds();
  });
  await test('panel transitions tolerate rapid closing and reopening and reduced motion', async () => {
    await page.locator('#settings-drawer').waitFor({ state: 'hidden' });
    const transitions = await page.evaluate(() => {
      document.getElementById('settings-button').click();
      return document.getElementById('settings-drawer').getAnimations().map(animation => animation.effect.getTiming().duration);
    });
    assert.ok(transitions.some(duration => duration >= 120));
    await page.keyboard.press('Escape');
    await page.evaluate(() => document.getElementById('settings-button').click());
    await page.waitForTimeout(220);
    assert.equal(await page.locator('#settings-drawer').evaluate(element => element.hidden || element.inert), false);
    assert.equal(await page.locator('#app').evaluate(element => element.inert), true);
    await page.locator('#close-settings').click(); await page.locator('#settings-drawer').waitFor({ state: 'hidden' });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const reduced = await page.evaluate(() => {
      document.getElementById('settings-button').click();
      return document.getAnimations().filter(animation => animation.playState === 'running').length;
    });
    assert.equal(reduced, 0);
    await page.keyboard.press('Escape'); await page.locator('#settings-drawer').waitFor({ state: 'hidden' });
    await page.locator('#reader').focus(); await page.keyboard.press('l');
    assert.equal(await page.evaluate(() => document.getElementById('page').getAnimations().length), 0);
    await bounds();
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.keyboard.press('h'); await bounds();
  });
  await test('sidebar icon stays visible after OpenIDEA strips the outer SVG attributes', async () => {
    const svg = await readFile(new URL('../icons/book.svg', import.meta.url), 'utf8');
    const body = svg.slice(svg.indexOf('>') + 1, svg.lastIndexOf('</svg>'));
    const icon = await page.evaluate(body => {
      const wrapper = document.createElement('div'); wrapper.innerHTML = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">' + body + '</svg>';
      document.body.append(wrapper);
      const path = wrapper.querySelector('path');
      const result = { stroke: getComputedStyle(path).stroke, width: getComputedStyle(path).strokeWidth, bounds: path.getBBox().width };
      wrapper.remove(); return result;
    }, body);
    assert.notEqual(icon.stroke, 'none'); assert.ok(Number.parseFloat(icon.width) > 0); assert.ok(icon.bounds > 10);
  });
  await test('old preview cache migrates and a failed book switch preserves current reading', async () => {
    const legacyContext = await browser.newContext({ viewport: { width: 320, height: 599 } });
    const legacyPage = await legacyContext.newPage();
    legacyPage.on('pageerror', error => errors.push(error.message));
    try {
      const book = { id: bookId('旧版小说.txt', fixture), name: '旧版小说.txt', encoding: 'UTF-8', length: fixture.length };
      await legacyContext.addInitScript(({ book, fixture }) => {
        if (!localStorage.getItem('novel-fish.preview.v1')) localStorage.setItem('novel-fish.preview.v1', JSON.stringify({ settings: { fontSize: 15 }, recent: { book, chunks: 1, text: [fixture] }, positions: { [book.id]: 115 } }));
      }, { book, fixture });
      await legacyPage.goto(base); await settled(legacyPage); await anchorContains(115, legacyPage);
      const bridge = await legacyPage.evaluate(async () => {
        const { Bridge } = await import('./bridge.js'); const bridge = new Bridge();
        const ready = await bridge.request('ready');
        const book = { id: 'ffffffffffffffff', name: '损坏缓存.txt', encoding: 'UTF-8', length: 6 };
        const start = await bridge.request('import-start', { book, chunks: 1 });
        await bridge.request('import-chunk', { token: start.token, index: 0, text: '坏' });
        await bridge.request('import-finish', { token: start.token });
        await bridge.request('select-book', { book_id: ready.recent.book.id });
        return ready.books.length;
      });
      assert.equal(bridge, 1);
      await legacyPage.reload(); await settled(legacyPage); await anchorContains(115, legacyPage);
      await panel('library', legacyPage);
      assert.equal(await legacyPage.locator('.book-item').count(), 2);
      await legacyPage.locator('.book-item').filter({ hasText: '损坏缓存.txt' }).click();
      await legacyPage.locator('#notice').waitFor();
      assert.match(await legacyPage.locator('#notice-text').textContent(), /缓存不完整/);
      assert.equal(await legacyPage.locator('#reader').getAttribute('data-book-name'), '旧版小说.txt');
      await anchorContains(115, legacyPage);
      await legacyPage.reload(); await settled(legacyPage); await anchorContains(115, legacyPage);
    } finally { await legacyContext.close(); }
  });
  await test('invalid files leave the current novel and position intact', async () => {
    const before = await first();
    await panel('library');
    const chooserPromise = page.waitForEvent('filechooser'); await page.locator('#open-button').click();
    await (await chooserPromise).setFiles({ name: 'empty.txt', mimeType: 'text/plain', buffer: Buffer.from('   ') });
    await page.locator('#notice').waitFor();
    assert.match(await page.locator('#notice-text').textContent(), /没有正文/);
    assert.equal(await first(), before);
    assert.equal(await page.locator('#file-name').textContent(), '海边来信.txt');
    await page.locator('#notice-close').click();
  });
  // This sandbox has the same opaque origin as a packaged OpenIDEA web view.
  await test('deleting novels requires confirmation, clears cached text and progress, and handles an empty library', async () => {
    const removeContext = await browser.newContext({ viewport: { width: 280, height: 600 } });
    const removePage = await removeContext.newPage();
    removePage.on('pageerror', error => errors.push(error.message));
    try {
      await removePage.goto(base); await settled(removePage);
      await removePage.evaluate(async () => {
        const { Bridge } = await import('/bridge.js');
        const { bookId } = await import('/core.js');
        const bridge = new Bridge();
        for (const name of ['保留.txt', '待删除.txt']) {
          const text = '第一章\n' + name + '\n' + '这是一段正文。'.repeat(100);
          const book = { id: bookId(name, text), name, length: text.length, encoding: 'UTF-8' };
          const start = await bridge.request('import-start', { book, chunks: 1 });
          await bridge.request('import-chunk', { token: start.token, index: 0, text });
          await bridge.request('import-finish', { token: start.token });
          await bridge.request('progress', { book, offset: 12 });
        }
      });
      await removePage.reload(); await settled(removePage); await panel('library', removePage);
      await removePage.getByRole('button', { name: '删除 待删除.txt', exact: true }).click();
      assert.match(await removePage.locator('#delete-description').textContent(), /原始本地 TXT 文件会保留/);
      assert.equal(await removePage.locator('#delete-cancel').evaluate(element => element === document.activeElement), true);
      await removePage.keyboard.press('Escape');
      assert.equal(await removePage.locator('#delete-confirm').isVisible(), false);
      assert.equal(await removePage.locator('.book-item').count(), 2);
      assert.equal(await removePage.locator('#settings-drawer').isVisible(), true);
      await removePage.getByRole('button', { name: '删除 待删除.txt', exact: true }).click();
      await removePage.screenshot({ path: 'artifacts/screenshots/12-delete-confirm.png' });
      await removePage.locator('#delete-submit').click();
      await removePage.waitForFunction(() => document.getElementById('reader').dataset.bookName === '保留.txt');
      await removePage.waitForFunction(() => document.getElementById('open-button').disabled === false);
      await settled(removePage);
      assert.equal(await removePage.locator('.book-item').count(), 1);
      assert.equal(await removePage.locator('#settings-drawer').isVisible(), true);
      let stored = await removePage.evaluate(() => JSON.parse(localStorage.getItem('novel-fish.preview.v1')));
      assert.equal(stored.books.length, 1);
      assert.equal(Object.keys(stored.positions).length, 1);
      await removePage.reload(); await settled(removePage);
      assert.equal(await removePage.locator('#reader').getAttribute('data-book-name'), '保留.txt');
      await panel('library', removePage);
      await removePage.getByRole('button', { name: '删除 保留.txt', exact: true }).click();
      await removePage.locator('#delete-submit').click();
      await removePage.waitForFunction(() => document.getElementById('library-count').textContent === '0');
      await removePage.locator('#close-settings').click();
      await removePage.locator('#settings-drawer').waitFor({ state: 'hidden' });
      assert.equal(await removePage.locator('#empty-state').isVisible(), true);
      assert.equal(await removePage.locator('.reading-line').count(), 0);
      await removePage.reload(); await settled(removePage);
      assert.equal(await removePage.locator('#empty-state').isVisible(), true);
      stored = await removePage.evaluate(() => JSON.parse(localStorage.getItem('novel-fish.preview.v1')));
      assert.deepEqual(stored.books, []); assert.deepEqual(stored.positions, {});
      assert.equal(await removePage.evaluate(() => document.documentElement.scrollWidth), 280);
    } finally { await removeContext.close(); }
  });
  const durable = { settings: { ...DEFAULT_SETTINGS }, recent: null, positions: {}, books: [] };
  let pendingImport = null;
  let failNextProgress = false;
  let cloudConfig = { enabled: false, provider: 'oss', endpoint: '', region: '', bucket: '', prefix: 'novel-fish/v1/', novelsPrefix: 'novels/', accessKey: '', hasSecret: false, hasToken: false };
  let storedSecret = '';
  let cloudLast = 0;
  let cloudStep = 0;
  let failCloud = false;
  let cloudDiagnostic = null;
  let remoteNovel = null;
  let cloudStarts = 0;
  let configGate = null;
  let failConfigSave = false;
  let configSaves = 0;
  let failDelete = false;
  const cloudStatus = () => ({ config: cloudConfig, lastSync: cloudLast, diagnostic: cloudDiagnostic });
  const nativeContext = await browser.newContext({ viewport: { width: 380, height: 800 } });
  await nativeContext.exposeBinding('__nativeRequest', async (_source, text) => {
    const message = JSON.parse(text);
    let data = null;
    if (message.op === 'progress' && failNextProgress) {
      failNextProgress = false; return { id: message.id, ok: false, error: '测试：存储写入失败' };
    }
    switch (message.op) {
      case 'ready': data = { settings: durable.settings, recent: durable.recent, offset: durable.positions[durable.recent?.book.id] || 0, books: durable.books.map(cache => ({ book: cache.book, offset: durable.positions[cache.book.id] || 0 })), cloud: cloudStatus() }; break;
      case 'cloud-config': {
        configSaves++;
        if (configGate) await configGate;
        if (failConfigSave) return { id: message.id, ok: false, error: '测试：配置存储空间不足' };
        if (message.config.secretKey) storedSecret = message.config.secretKey;
        const { secretKey, sessionToken, ...publicConfig } = message.config;
        cloudConfig = { ...publicConfig, hasSecret: !!storedSecret, hasToken: !!sessionToken }; data = cloudConfig; break;
      }
      case 'cloud-status': data = cloudStatus(); break;
      case 'cloud-forget': storedSecret = ''; cloudConfig = { ...cloudConfig, enabled: false, hasSecret: false }; data = cloudStatus(); break;
      case 'cloud-start': cloudStep = 0; cloudStarts++; data = { done: false }; break;
      case 'cloud-test':
        if (cloudDiagnostic) return { id: message.id, ok: false, error: '云端返回 HTTP 403 · AccessDenied：Access denied by RAM policy.（RequestId: REQ-BROWSER-456）' };
        data = { ok: true }; break;
      case 'cloud-step': {
        if (failCloud) return { id: message.id, ok: false, error: '测试：云端网络不可用' };
        if (++cloudStep < 3) { data = { done: false }; break; }
        if (remoteNovel && !durable.books.some(cache => cache.book.id === remoteNovel.book.id)) durable.books.push(remoteNovel);
        cloudLast = Date.now();
        data = { done: true, status: cloudStatus(), ready: { settings: durable.settings, recent: durable.recent, offset: durable.positions[durable.recent?.book.id] || 0, books: durable.books.map(cache => ({ book: cache.book, offset: durable.positions[cache.book.id] || 0 })) }, warnings: [] }; break;
      }
      case 'library': data = { books: durable.books.map(cache => ({ book: cache.book, offset: durable.positions[cache.book.id] || 0 })) }; break;
      case 'book-info': { const cache = durable.books.find(item => item.book.id === message.book_id); data = { recent: cache, offset: durable.positions[message.book_id] || 0 }; break; }
      case 'select-book': {
        const cache = durable.books.find(item => item.book.id === message.book_id);
        durable.books = [cache, ...durable.books.filter(item => item.book.id !== cache.book.id)];
        durable.recent = cache; data = { books: durable.books.map(item => ({ book: item.book, offset: durable.positions[item.book.id] || 0 })) }; break;
      }
      case 'delete-book': {
        if (failDelete) return { id: message.id, ok: false, error: '测试：删除写入失败' };
        durable.books = durable.books.filter(cache => cache.book.id !== message.book_id);
        delete durable.positions[message.book_id];
        if (durable.recent?.book.id === message.book_id) durable.recent = durable.books[0] || null;
        if (remoteNovel?.book.id === message.book_id) remoteNovel = null;
        data = { settings: durable.settings, recent: durable.recent, offset: durable.positions[durable.recent?.book.id] || 0, books: durable.books.map(cache => ({ book: cache.book, offset: durable.positions[cache.book.id] || 0 })) };
        break;
      }
      case 'import-start': pendingImport = { book: message.book, chunks: message.chunks, token: 15, text: [] }; data = { token: 15, offset: durable.positions[message.book.id] || 0 }; break;
      case 'import-chunk': pendingImport.text[message.index] = message.text; break;
      case 'import-finish': {
        durable.recent = pendingImport;
        durable.books = [pendingImport, ...durable.books.filter(cache => cache.book.id !== pendingImport.book.id)];
        pendingImport = null; data = { books: durable.books.map(cache => ({ book: cache.book, offset: durable.positions[cache.book.id] || 0 })) }; break;
      }
      case 'book-chunk': data = { text: durable.books.find(cache => cache.book.id === message.book_id).text[message.index] }; break;
      case 'progress': durable.positions[message.book.id] = message.offset; break;
      case 'settings': durable.settings = message.settings; break;
      default: throw new Error('Unexpected bridge operation ' + message.op);
    }
    return { id: message.id, ok: true, data };
  });
  await nativeContext.addInitScript(({ fixture }) => {
    const callbacks = [];
    window.openidea = {
      onMessage: callback => callbacks.push(callback),
      postMessage: text => { window.__nativeRequest(text).then(reply => callbacks.forEach(callback => callback(JSON.stringify(reply)))); },
      openFile: async () => ({ name: '宿主阅读测试.txt', data: new TextEncoder().encode(fixture) }),
    };
  }, { fixture });
  const nativePage = await nativeContext.newPage();
  nativePage.on('pageerror', error => errors.push(error.message));
  await nativePage.route('**/sandbox.html', route => route.fulfill({ contentType: 'text/html', body: '<html><body style="margin:0"><iframe name="reader" sandbox="allow-scripts" src="/" style="width:100vw;height:100vh;border:0"></iframe></body></html>' }));
  await test('production bridge works inside an opaque sandbox without localStorage', async () => {
    await nativePage.goto(base + '/sandbox.html');
    const frame = nativePage.frame('reader'); await settled(frame);
    assert.equal(await frame.evaluate(() => { try { localStorage.getItem('a'); return false; } catch { return true; } }), true);
    await frame.locator('#empty-open').click(); await frame.locator('.reading-line').first().waitFor(); await settled(frame);
    await frame.locator('#reader').focus(); await nativePage.keyboard.press('l');
    assert.equal(await frame.locator('#chapter-title').textContent(), '第二章 灯火');
    await bounds(frame);
    await nativePage.screenshot({ path: 'artifacts/screenshots/05-sandbox.png' });
  });
  await test('host acknowledgements distinguish saved progress from a failed write', async () => {
    const frame = nativePage.frame('reader');
    failNextProgress = true;
    await nativePage.keyboard.press('j');
    await frame.locator('#save-status[data-status="error"]').waitFor({ state: 'attached' });
    assert.match(await frame.locator('#notice-text').textContent(), /存储写入失败/);
    await nativePage.keyboard.press('j');
    await saved(frame);
    const offset = await first(frame);
    assert.equal(durable.positions[durable.recent.book.id], offset);
    await nativePage.reload();
    const restarted = nativePage.frame('reader'); await settled(restarted); await anchorContains(offset, restarted); await bounds(restarted);
  });
  await test('opaque sandbox switches multiple cached novels through the host bridge', async () => {
    const frame = nativePage.frame('reader');
    const initial = await first(frame);
    await frame.evaluate(async () => {
      const { Bridge } = await import('./bridge.js');
      const { bookId } = await import('./core.js');
      const bridge = new Bridge(); const ready = await bridge.request('ready');
      const text = '第一章 另一本小说\n' + '宿主保存的另一段正文。'.repeat(200);
      const book = { id: bookId('宿主书架.txt', text), name: '宿主书架.txt', encoding: 'UTF-8', length: text.length };
      const start = await bridge.request('import-start', { book, chunks: 1 });
      await bridge.request('import-chunk', { token: start.token, index: 0, text });
      await bridge.request('import-finish', { token: start.token });
      await bridge.request('select-book', { book_id: ready.recent.book.id });
    });
    await nativePage.reload();
    const restarted = nativePage.frame('reader'); await settled(restarted);
    await chooseBook('宿主书架.txt', restarted);
    await nativePage.keyboard.press('Space'); await saved(restarted); const offset = await first(restarted);
    await chooseBook('宿主阅读测试.txt', restarted); await anchorContains(initial, restarted);
    await chooseBook('宿主书架.txt', restarted); await anchorContains(offset, restarted);
    await bounds(restarted);
  });
  await test('cloud setup saves credentials once and synchronizes automatically without changing focus or reading', async () => {
    const frame = nativePage.frame('reader');
    await panel('cloud', frame);
    await frame.locator('#cloud-region').fill('cn-hangzhou');
    await frame.locator('#cloud-bucket').fill('my-books');
    await frame.locator('#cloud-endpoint').fill('https://oss-cn-hangzhou.aliyuncs.com');
    await frame.locator('#cloud-access').fill('test-access');
    await frame.locator('#cloud-secret').fill('test-private-secret');
    await frame.locator('#cloud-enabled').check();
    await frame.locator('#cloud-secret').waitFor();
    await frame.waitForFunction(() => document.getElementById('cloud-secret').value === '');
    const before = await first(frame);
    await frame.locator('#close-settings').click();
    await frame.locator('#reader').focus();
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    assert.equal(storedSecret, 'test-private-secret');
    assert.ok(cloudStarts >= 1);
    assert.equal(await first(frame), before);
    assert.equal(await frame.evaluate(() => document.activeElement.id), 'reader');
    assert.equal(await frame.locator('#notice').isVisible(), false);
    await bounds(frame);
    await panel('cloud', frame);
    assert.match(await frame.locator('#cloud-secret').getAttribute('placeholder'), /已配置/);
    assert.equal(await frame.locator('#cloud-secret').inputValue(), '');
    await nativePage.screenshot({ path: 'artifacts/screenshots/09-cloud-sync.png' });
  });
  await test('new TXT novels appear through background updates and cloud failures stay unobtrusive', async () => {
    const frame = nativePage.frame('reader');
    const text = '第一章 云端上传\n' + '直接通过 OSS 控制台上传的小说正文。'.repeat(50);
    remoteNovel = { book: { id: bookId('云端发现.txt', text), name: '云端发现.txt', encoding: 'UTF-8', length: text.length }, chunks: 1, text: [text] };
    const before = await first(frame);
    await frame.locator('#cloud-sync').click();
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    await panel('library', frame);
    assert.equal(await frame.locator('.book-item').filter({ hasText: '云端发现.txt' }).count(), 1);
    assert.equal(await first(frame), before);
    await panel('cloud', frame); failCloud = true;
    await frame.locator('#cloud-sync').click();
    await frame.waitForFunction(() => document.getElementById('cloud-panel').dataset.status === 'error');
    assert.equal(await frame.locator('#notice').isVisible(), false);
    assert.equal(await frame.locator('#settings-drawer').isVisible(), true);
    await frame.locator('#close-settings').click();
    await frame.locator('#reader').focus(); await nativePage.keyboard.press('j'); await saved(frame);
    await bounds(frame);
    failCloud = false;
    await panel('cloud', frame); await frame.locator('#cloud-sync').click();
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
  });
  await test('provider diagnostics show status, request id and copyable raw response without injecting markup', async () => {
    const frame = nativePage.frame('reader');
    await panel('cloud', frame);
    cloudDiagnostic = { stage: 'provider', provider: 'oss', method: 'GET', url: 'https://reader.example.com/?prefix=novels%2F', status: 403, code: 'AccessDenied', message: 'Access denied by RAM policy.', requestId: 'REQ-BROWSER-456', ec: '0003-00000001', requestTime: '2026-12-15T12:00:00Z', hint: '检查 RAM 目录权限', rawResponse: '<Error><Code>AccessDenied</Code><Message>&lt;img src=x onerror=alert(1)&gt;</Message><AccessKeyId>[REDACTED]</AccessKeyId></Error>' };
    await frame.locator('#cloud-test').click();
    await frame.locator('#cloud-diagnostics').waitFor({ state: 'visible' });
    await frame.locator('#cloud-diagnostics summary').click();
    assert.match(await frame.locator('#cloud-message').textContent(), /AccessDenied/);
    const fields = await frame.locator('#cloud-diagnostic-fields').textContent();
    assert.match(fields, /403/); assert.match(fields, /REQ-BROWSER-456/); assert.match(fields, /0003-00000001/);
    assert.equal(await frame.locator('#cloud-raw-error').inputValue(), cloudDiagnostic.rawResponse);
    assert.equal(await frame.locator('#cloud-diagnostics img').count(), 0);
    assert.equal(await frame.locator('#notice').isVisible(), false);
    await nativePage.screenshot({ path: 'artifacts/screenshots/10-cloud-diagnostics.png' });
    cloudDiagnostic = null; await frame.locator('#cloud-sync').click();
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    assert.equal(await frame.locator('#cloud-diagnostics').isVisible(), false);
  });
  await test('saving cloud settings shows pending then confirmed success beside the visible action area', async () => {
    const frame = nativePage.frame('reader'); await panel('cloud', frame);
    await frame.locator('#cloud-save').scrollIntoViewIfNeeded();
    let releaseSave; configGate = new Promise(resolve => { releaseSave = resolve; });
    const before = configSaves;
    try {
      await frame.locator('#cloud-save').click();
      await frame.waitForFunction(() => document.getElementById('cloud-save').textContent.includes('正在保存'));
      assert.equal(await frame.locator('#cloud-save').isDisabled(), true);
      await frame.locator('#cloud-form').evaluate(form => form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
      assert.equal(configSaves, before + 1, 'duplicate clicks must not save twice');
      releaseSave(); configGate = null;
      await frame.locator('#cloud-feedback[data-status="success"]').waitFor({ state: 'visible' });
      assert.match(await frame.locator('#cloud-feedback-text').textContent(), /配置已保存/);
      const visible = await frame.locator('#cloud-feedback').evaluate(element => { const r = element.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; });
      assert.equal(visible, true, 'save acknowledgement is visible when form is scrolled to the bottom');
      assert.equal(await frame.locator('#cloud-save').isDisabled(), false);
      await nativePage.screenshot({ path: 'artifacts/screenshots/11-cloud-save-feedback.png' });
      await frame.locator('#cloud-feedback-close').click();
      await frame.locator('#cloud-feedback').waitFor({ state: 'hidden' });
      assert.equal(await frame.locator('#cloud-feedback').isVisible(), false);
    } finally { releaseSave(); configGate = null; }
  });
  await test('failed cloud configuration saves report failure without confirming success', async () => {
    const frame = nativePage.frame('reader'); await panel('cloud', frame);
    failConfigSave = true;
    try {
      await frame.locator('#cloud-save').click();
      await frame.locator('#cloud-feedback[data-status="error"]').waitFor({ state: 'visible' });
      assert.match(await frame.locator('#cloud-feedback-text').textContent(), /保存失败.*存储空间不足/);
      assert.doesNotMatch(await frame.locator('#cloud-feedback-text').textContent(), /配置已保存/);
      assert.equal(await frame.locator('#cloud-save').isDisabled(), false);
    } finally { failConfigSave = false; }
    await frame.locator('#cloud-save').click();
    await frame.locator('#cloud-feedback[data-status="success"]').waitFor({ state: 'visible' });
    await frame.locator('#cloud-feedback-close').click();
  });
  await test('reopening restores cloud configuration without exposing secrets and pausing stops sync', async () => {
    const previousStarts = cloudStarts;
    await nativePage.reload(); const frame = nativePage.frame('reader'); await settled(frame);
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    await panel('cloud', frame);
    assert.equal(await frame.locator('#cloud-secret').inputValue(), '');
    await frame.waitForTimeout(800);
    assert.equal(cloudStarts, previousStarts, 'reopening recent cloud data must preserve the sync cooldown');
    await frame.locator('#cloud-enabled').uncheck();
    await frame.waitForFunction(() => document.getElementById('cloud-status').textContent === '云同步未启用');
    const stopped = cloudStarts; await frame.waitForTimeout(800); assert.equal(cloudStarts, stopped);
    await frame.locator('#cloud-forget').click();
    await frame.waitForFunction(() => !document.getElementById('cloud-enabled').checked);
    assert.equal(storedSecret, '');
  });
  await test('host deletion errors preserve reading and successful cloud deletion names the original TXT recycle policy', async () => {
    const frame = nativePage.frame('reader');
    cloudConfig = { ...cloudConfig, hasSecret: true };
    await nativePage.reload(); await settled(nativePage.frame('reader'));
    const reader = nativePage.frame('reader'); await panel('library', reader);
    const currentId = await reader.locator('#reader').getAttribute('data-book-id');
    const before = await reader.locator('.book-item').count();
    const beforeOffset = await first(reader);
    await reader.locator('.book-delete[data-book-id="' + currentId + '"]').click();
    assert.match(await reader.locator('#delete-description').textContent(), /云端源 TXT.*recycle/);
    failDelete = true;
    await reader.locator('#delete-submit').click();
    await reader.locator('#notice').waitFor({ state: 'visible' });
    assert.match(await reader.locator('#notice-text').textContent(), /删除写入失败/);
    assert.equal(await reader.locator('#reader').getAttribute('data-book-id'), currentId);
    assert.equal(await first(reader), beforeOffset);
    failDelete = false;
    await panel('library', reader);
    await reader.locator('.book-delete[data-book-id="' + currentId + '"]').click();
    await reader.locator('#delete-submit').click();
    await reader.waitForFunction(id => document.getElementById('reader').dataset.bookId !== id, currentId);
    await reader.waitForFunction(() => document.getElementById('open-button').disabled === false);
    assert.equal(await reader.locator('.book-item').count(), before - 1);
    assert.equal(durable.books.some(cache => cache.book.id === currentId), false);
    assert.equal(durable.positions[currentId], undefined);
  });
  await test('a remote deletion clears the active passage when a background update reaches the reader', async () => {
    cloudConfig = { ...cloudConfig, enabled: true, hasSecret: true };
    await nativePage.reload(); const frame = nativePage.frame('reader'); await settled(frame);
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    const currentId = await frame.locator('#reader').getAttribute('data-book-id');
    assert.ok(currentId);
    durable.books = []; durable.positions = {}; durable.recent = null; remoteNovel = null;
    await panel('cloud', frame); await frame.locator('#cloud-sync').click();
    await frame.waitForFunction(() => document.getElementById('cloud-indicator').dataset.status === 'synced');
    await frame.waitForFunction(() => !document.getElementById('reader').dataset.bookId);
    assert.equal(await frame.locator('.reading-line').count(), 0);
    await frame.locator('#close-settings').click();
    await frame.locator('#settings-drawer').waitFor({ state: 'hidden' });
    assert.equal(await frame.locator('#empty-state').isVisible(), true);
  });
  await nativeContext.close();
  assert.deepEqual(errors, [], 'no uncaught browser exceptions');
  process.stdout.write('Passed ' + passed + ' browser integration checks.\n');
} catch (error) {
  await page.screenshot({ path: 'artifacts/screenshots/failure.png' }).catch(() => {});
  throw error;
} finally { await context.close(); await browser.close(); await new Promise(resolve => server.close(resolve)); }
