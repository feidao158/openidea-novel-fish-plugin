import { Bridge } from './bridge.js';
import { DEFAULT_SETTINGS, MAX_BOOK_BYTES, bookId, chapterAt, decodeFile, layoutText, lineAtOffset, parseChapters, textChunks, viewportMetrics } from './core.js';
import { revealText, transition } from './motion.js';
import { CloudSync } from './cloud.js';

const $ = id => document.getElementById(id);
const bridge = new Bridge();
const canvas = document.createElement('canvas');
const context = canvas.getContext('2d');
const state = {
  settings: { ...DEFAULT_SETTINGS }, book: null, text: '', chapters: [], lines: [],
  top: 0, offset: 0, metrics: viewportMetrics(0, 15, 1.8), loading: false,
  layout: 0, layoutPending: false, signature: '', drawer: null, tab: 'library', library: [], writes: 0, failed: false, deleting: null,
};
let progressPending = null;
let progressWorker = null;
let settingsPending = null;
let settingsWorker = null;
let layoutFrame = 0;
let wheelRemainder = 0;
let wheelAt = 0;
let previousG = 0;
let lastTouch = null;
let drawerGeneration = 0;
let localRevision = 0;
const openedAt = Date.now();
let initialCloudRestore = true;
const cloud = new CloudSync(bridge, applyCloud, () => !state.loading && !state.writes);

function showNotice(message) {
  if (state.drawer) closeDrawer(false);
  $('notice-text').textContent = message;
  $('notice').hidden = false;
  void transition($('notice'), [{ opacity: 0 }, { opacity: 1 }]);
}
function saveStatus(kind, text) {
  $('save-status').dataset.status = kind;
  $('save-text').textContent = text;
  $('settings-button').dataset.status = kind;
  $('settings-button').title = kind === 'error' ? text : '小说、目录与阅读设置';
}
async function writing(task) {
  state.writes++;
  saveStatus('saving', '正在保存…');
  try {
    const value = await task();
    state.failed = false;
    localRevision++;
    cloud.changed();
    return value;
  } catch (error) {
    state.failed = true;
    showNotice(error.message);
    throw error;
  } finally {
    state.writes--;
    if (state.failed) saveStatus('error', '保存失败，请重试');
    else if (!state.writes) saveStatus('saved', bridge.preview ? '已保存 · 浏览器预览' : '阅读位置已保存');
  }
}

function saveProgress() {
  if (!state.book) return Promise.resolve();
  progressPending = { book: { ...state.book }, offset: Math.min(state.book.length - 1, state.offset) };
  const entry = state.library.find(item => item.book.id === state.book.id);
  if (entry) entry.offset = progressPending.offset;
  if (!progressWorker) {
    progressWorker = writing(async () => {
      while (progressPending) {
        const snapshot = progressPending;
        progressPending = null;
        await bridge.request('progress', snapshot);
      }
    }).catch(() => {}).finally(() => { progressWorker = null; if (progressPending) saveProgress(); });
  }
  return progressWorker;
}

function saveSettings() {
  settingsPending = { ...state.settings };
  if (!settingsWorker) {
    settingsWorker = writing(async () => {
      while (settingsPending) {
        const snapshot = settingsPending;
        settingsPending = null;
        await bridge.request('settings', { settings: snapshot });
      }
    }).catch(() => {}).finally(() => { settingsWorker = null; if (settingsPending) saveSettings(); });
  }
}

function fontFamily() {
  const { fontFamily, customFont } = state.settings;
  if (fontFamily === 'serif') return '"Songti SC", SimSun, "Noto Serif CJK SC", serif';
  if (fontFamily === 'mono') return getComputedStyle(document.documentElement).getPropertyValue('--openidea-font-mono').trim() || 'Consolas, "SFMono-Regular", "Noto Sans Mono CJK SC", monospace';
  if (fontFamily === 'custom' && customFont.trim()) return JSON.stringify(customFont.trim()) + ', sans-serif';
  return getComputedStyle(document.documentElement).getPropertyValue('--openidea-font-ui').trim() || '-apple-system, BlinkMacSystemFont, "Segoe UI", "Microsoft YaHei", sans-serif';
}

function applySettings() {
  const settings = state.settings;
  document.documentElement.dataset.readerTheme = settings.theme;
  const typography = {
    fontFamily: fontFamily(), fontSize: settings.fontSize + 'px',
    fontWeight: String(settings.fontWeight), letterSpacing: settings.letterSpacing + 'px',
    lineHeight: Math.ceil(settings.fontSize * settings.lineHeight) + 'px',
  };
  Object.assign($('page').style, typography);
  Object.assign($('font-preview').style, typography);
  $('font-family').value = settings.fontFamily;
  $('custom-font').value = settings.customFont;
  $('custom-font-field').hidden = settings.fontFamily !== 'custom';
  $('font-size').value = settings.fontSize;
  $('letter-spacing').value = settings.letterSpacing;
  $('line-height').value = settings.lineHeight;
  $('font-weight').value = settings.fontWeight;
  $('theme').value = settings.theme;
  $('font-size-value').textContent = settings.fontSize + ' px';
  $('letter-spacing-value').textContent = settings.letterSpacing.toFixed(1) + ' px';
  $('line-height-value').textContent = settings.lineHeight.toFixed(1) + ' 倍';
  scheduleLayout();
}

function scheduleLayout() {
  if (!state.book) return;
  // ResizeObserver runs before paint: trim to the new whole-row height now,
  // while width wrapping is scheduled for the next animation frame.
  if (state.lines.length && !state.layoutPending) render();
  document.documentElement.dataset.layout = 'pending';
  cancelAnimationFrame(layoutFrame);
  layoutFrame = requestAnimationFrame(() => { void reflow().catch(error => showNotice(error.message)); });
}

async function reflow() {
  if (!state.book) return;
  const page = $('page');
  const area = $('reading-area');
  const settings = state.settings;
  state.metrics = viewportMetrics(area.clientHeight, settings.fontSize, settings.lineHeight);
  const width = page.clientWidth;
  page.style.height = state.metrics.height + 'px';
  $('scrollbar').style.height = state.metrics.height + 'px';
  const signature = [state.book.id, width, settings.fontFamily, settings.customFont, settings.fontSize, settings.letterSpacing, settings.fontWeight].join('|');
  if (signature === state.signature && state.lines.length) {
    state.layout++; // Cancel a pending layout if a rapid resize returns to the old width.
    state.layoutPending = false;
    state.top = lineAtOffset(state.lines, state.offset);
    render(); return;
  }
  const generation = ++state.layout;
  state.layoutPending = true;
  $('layout-status').textContent = '正在排版…';
  $('layout-status').hidden = false;
  page.replaceChildren();
  // Leave one pixel for browser subpixel rounding at non-integer display scales.
  const availableWidth = Math.max(1, width - 1);
  context.font = settings.fontWeight + ' ' + settings.fontSize + 'px ' + fontFamily();
  context.fontKerning = 'none';
  const measure = text => context.measureText(text).width;
  const rows = await layoutText(state.text, availableWidth, measure, {
    letterSpacing: settings.letterSpacing, cancelled: () => state.layout !== generation,
  });
  if (!rows || state.layout !== generation) return;
  state.lines = rows;
  state.signature = signature;
  state.top = lineAtOffset(rows, state.offset);
  state.layoutPending = false;
  render();
}

function render() {
  if (!state.book || state.layoutPending) return;
  const top = Math.max(0, Math.min(state.lines.length - 1, state.top));
  state.top = top;
  const chapter = chapterAt(state.chapters, state.offset);
  const heading = state.chapters[chapter];
  $('chapter-index').textContent = state.chapters.length > 1 ? '第 ' + (chapter + 1) + ' / ' + state.chapters.length + ' 章' : '正在阅读';
  $('chapter-title').textContent = heading.title;
  $('chapter-title').title = heading.title;
  $('encoding').textContent = state.book.encoding;
  state.metrics = viewportMetrics($('reading-area').clientHeight, state.settings.fontSize, state.settings.lineHeight);
  const { rows, rowHeight } = state.metrics;
  $('page').style.height = state.metrics.height + 'px';
  $('scrollbar').style.height = state.metrics.height + 'px';
  const fragment = document.createDocumentFragment();
  const chapterOffsets = new Set(state.chapters.map(item => item.offset));
  for (const line of state.lines.slice(top, top + rows)) {
    const element = document.createElement('div');
    element.className = 'reading-line' + (chapterOffsets.has(line.start) ? ' chapter-line' : '');
    element.textContent = line.text || '\u00a0';
    element.style.height = rowHeight + 'px';
    element.style.lineHeight = rowHeight + 'px';
    element.dataset.start = line.start;
    element.dataset.end = line.end;
    fragment.append(element);
  }
  $('page').replaceChildren(fragment);
  $('layout-status').hidden = true;
  const atEnd = top + rows >= state.lines.length;
  const progress = atEnd && rows ? 100 : 100 * state.offset / Math.max(1, state.text.length - 1);
  $('progress').value = Math.round(progress * 10);
  $('progress-label').textContent = progress.toFixed(1) + '%';
  $('viewport-hint').hidden = rows > 0;
  $('end-label').textContent = atEnd ? '本书完' : '';
  $('prev-chapter').disabled = chapter === 0;
  $('next-chapter').disabled = chapter === state.chapters.length - 1;
  const trackHeight = state.metrics.height;
  const thumbHeight = Math.min(trackHeight, Math.max(22, trackHeight * rows / Math.max(1, state.lines.length)));
  $('scroll-thumb').style.height = thumbHeight + 'px';
  $('scroll-thumb').style.top = Math.max(0, trackHeight - thumbHeight) * top / Math.max(1, state.lines.length - 1) + 'px';
  $('scrollbar').setAttribute('aria-valuemax', String(Math.max(0, state.lines.length - 1)));
  $('scrollbar').setAttribute('aria-valuenow', String(top));
  $('scrollbar').setAttribute('aria-valuetext', progress.toFixed(1) + '%');
  $('scrollbar').hidden = state.lines.length <= rows;
  if (state.drawer && state.tab === 'toc') renderToc();
  document.documentElement.dataset.layout = 'ready';
}

function moveToLine(index) {
  if (!state.book || state.loading || state.layoutPending || !state.lines.length) return;
  const target = Math.max(0, Math.min(state.lines.length - 1, Math.round(index)));
  if (target === state.top) return;
  state.top = target;
  state.offset = state.lines[target].start;
  render();
  void saveProgress();
}

function jumpToOffset(offset, animate = false) {
  if (!state.book || state.loading || state.layoutPending) return;
  state.offset = Math.max(0, Math.min(state.book.length - 1, offset));
  state.top = lineAtOffset(state.lines, state.offset);
  render();
  if (animate) revealText($('page'));
  void saveProgress();
}

function action(name, fromPanel = false) {
  if ((state.drawer && !fromPanel) || state.loading || state.layoutPending || !state.book) return;
  const chapter = chapterAt(state.chapters, state.offset);
  const step = state.metrics.pageStep;
  switch (name) {
    case 'scroll-down': moveToLine(state.top + 1); break;
    case 'scroll-up': moveToLine(state.top - 1); break;
    case 'next-page':
      if (state.top + state.metrics.rows < state.lines.length) moveToLine(Math.min(state.top + step, Math.max(0, state.lines.length - state.metrics.rows)));
      break;
    case 'previous-page': moveToLine(state.top - step); break;
    case 'next-chapter': if (chapter + 1 < state.chapters.length) jumpToOffset(state.chapters[chapter + 1].offset, true); break;
    case 'previous-chapter': if (chapter > 0) jumpToOffset(state.chapters[chapter - 1].offset, true); break;
    case 'start': moveToLine(0); break;
    case 'end': moveToLine(Math.max(0, state.lines.length - state.metrics.rows)); break;
  }
}
bridge.onAction(name => action(name));

async function setBook(book, text, offset) {
  state.layout++;
  state.book = book; state.text = text; state.offset = Math.max(0, Math.min(book.length - 1, offset));
  state.chapters = parseChapters(text); state.lines = []; state.signature = '';
  $('file-name').textContent = book.name;
  $('reader').dataset.bookId = book.id;
  $('reader').dataset.bookName = book.name;
  $('empty-state').hidden = true;
  $('book-view').hidden = false;
  $('toc-tab').disabled = false;
  $('progress').disabled = false;
  await reflow();
  renderToc();
  renderLibrary();
  revealText($('page'));
}

function clearBook() {
  state.layout++;
  state.book = null; state.text = ''; state.offset = 0; state.top = 0;
  state.chapters = []; state.lines = []; state.signature = ''; state.layoutPending = false;
  delete $('reader').dataset.bookId; delete $('reader').dataset.bookName;
  $('file-name').textContent = '未打开小说'; $('encoding').textContent = '';
  $('page').replaceChildren();
  $('empty-state').hidden = false; $('book-view').hidden = true;
  $('toc-tab').disabled = true; $('progress').disabled = true;
  $('prev-chapter').disabled = true; $('next-chapter').disabled = true;
  $('chapter-title').textContent = '尚未打开小说'; $('chapter-index').textContent = '';
  $('progress').value = 0; $('progress-label').textContent = '0.0%';
  $('layout-status').hidden = true;
  document.documentElement.dataset.layout = 'ready';
  renderToc();
  if (state.tab === 'toc') selectTab('library', false);
}

async function importFile(file) {
  if (!file || state.loading) return;
  state.loading = true;
  $('open-button').disabled = true;
  try {
    if (file.data.byteLength > MAX_BOOK_BYTES * 2) throw new Error('文件过大，请选择不超过 8 MiB 正文的 TXT 小说。');
    const { text, encoding } = decodeFile(file.data);
    const name = file.name.split(/[\/\\]/).pop();
    const book = { id: bookId(name, text), name, encoding, length: text.length };
    const chunks = textChunks(text);
    await progressWorker;
    const start = await writing(async () => {
      const start = await bridge.request('import-start', { book, chunks: chunks.length });
      for (let index = 0; index < chunks.length; index++) {
        await bridge.request('import-chunk', { token: start.token, index, text: chunks[index] });
      }
      const result = await bridge.request('import-finish', { token: start.token });
      state.library = result.books;
      return start;
    });
    await setBook(book, text, start.offset);
    $('notice').hidden = true;
    if (start.offset > 0) saveStatus('saved', '已恢复上次阅读位置');
    else await saveProgress();
    await closeDrawer();
    revealText($('page'));
  } catch (error) {
    showNotice(error.message);
  } finally {
    state.loading = false;
    $('open-button').disabled = false;
    renderLibrary();
    if (!state.drawer) $('reader').focus({ preventScroll: true });
  }
}

async function openFile() {
  if (state.loading) return;
  try { await importFile(await bridge.openFile()); }
  catch (error) { showNotice(error.message); }
}

function openDrawer() {
  drawerGeneration++;
  state.drawer = 'settings';
  $('drawer-backdrop').hidden = false;
  $('settings-drawer').hidden = false;
  $('settings-drawer').inert = false;
  $('app').inert = true;
  $('settings-button').setAttribute('aria-expanded', 'true');
  renderLibrary();
  selectTab(state.tab, false);
  void transition($('drawer-backdrop'), [{ opacity: 0 }, { opacity: 1 }]);
  void transition($('settings-drawer'), [{ opacity: 0, transform: 'translateX(12px)' }, { opacity: 1, transform: 'translateX(0)' }], 180);
  $('close-settings').focus({ preventScroll: true });
}

function closeDrawer(focus = true) {
  if (!state.drawer) return Promise.resolve();
  cancelDelete(false);
  const generation = ++drawerGeneration;
  state.drawer = null;
  $('app').inert = false;
  $('settings-drawer').inert = true;
  $('settings-button').setAttribute('aria-expanded', 'false');
  if (focus) $('reader').focus({ preventScroll: true });
  return Promise.all([
    transition($('settings-drawer'), [{ opacity: 1, transform: 'translateX(0)' }, { opacity: 0, transform: 'translateX(8px)' }], 130),
    transition($('drawer-backdrop'), [{ opacity: 1 }, { opacity: 0 }], 130),
  ]).then(() => {
    if (generation !== drawerGeneration) return;
    $('settings-drawer').hidden = true;
    $('drawer-backdrop').hidden = true;
  });
}

function selectTab(name, animate = true) {
  if (name !== 'library') cancelDelete(false);
  if (name === 'toc' && !state.book) name = 'library';
  state.tab = name;
  for (const tab of ['library', 'toc', 'typography', 'cloud']) {
    const selected = tab === name;
    $(tab + '-tab').setAttribute('aria-selected', String(selected));
    $(tab + '-tab').tabIndex = selected ? 0 : -1;
    $(tab + '-panel').hidden = !selected;
  }
  if (name === 'library') renderLibrary();
  if (name === 'toc') { renderToc(); locateChapter(false); }
  if (animate) void transition($(name + '-panel'), [{ opacity: .45 }, { opacity: 1 }], 130);
}

async function cachedText(cache) {
  const chunks = [];
  for (let index = 0; index < cache.chunks; index++) {
    const chunk = await bridge.request('book-chunk', { book_id: cache.book.id, index });
    chunks.push(chunk.text);
  }
  const text = chunks.join('');
  if (text.length !== cache.book.length || bookId(cache.book.name, text) !== cache.book.id) {
    throw new Error('小说缓存不完整，请重新添加原文件；阅读位置仍然保留。');
  }
  return text;
}

async function switchBook(id) {
  if (state.loading) return;
  if (id === state.book?.id) { closeDrawer(); return; }
  state.loading = true;
  $('open-button').disabled = true;
  renderLibrary();
  try {
    await progressWorker;
    const info = await bridge.request('book-info', { book_id: id });
    const text = await cachedText(info.recent);
    const result = await writing(() => bridge.request('select-book', { book_id: id }));
    state.library = result.books;
    await setBook(info.recent.book, text, info.offset);
    saveStatus('saved', '已恢复这本小说的阅读位置');
    await closeDrawer();
    revealText($('page'));
  } catch (error) { showNotice(error.message); }
  finally {
    state.loading = false;
    $('open-button').disabled = false;
    renderLibrary();
  }
}

function renderLibrary() {
  const fragment = document.createDocumentFragment();
  $('library-count').textContent = state.library.length;
  for (const entry of state.library) {
    const row = document.createElement('div'); row.className = 'book-row';
    const current = entry.book.id === state.book?.id;
    const button = document.createElement('button');
    button.className = 'book-item';
    button.dataset.bookId = entry.book.id;
    button.setAttribute('aria-current', String(current));
    button.disabled = state.loading;
    const icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    use.setAttribute('href', '#i-book'); icon.append(use);
    const info = document.createElement('span'); info.className = 'book-info';
    const name = document.createElement('span'); name.className = 'book-name'; name.textContent = entry.book.name; name.title = entry.book.name;
    const position = document.createElement('span'); position.className = 'book-position';
    position.textContent = entry.offset > 0 ? '读至 ' + (100 * entry.offset / Math.max(1, entry.book.length - 1)).toFixed(1) + '%' : '尚未开始';
    info.append(name, position); button.append(icon, info);
    if (current) { const label = document.createElement('span'); label.className = 'current-label'; label.textContent = '正在阅读'; button.append(label); }
    button.onclick = () => { void switchBook(entry.book.id); };
    const remove = document.createElement('button');
    remove.className = 'icon-button book-delete'; remove.dataset.bookId = entry.book.id;
    remove.title = '删除 ' + entry.book.name; remove.setAttribute('aria-label', remove.title);
    remove.disabled = state.loading;
    const trash = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    const trashUse = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    trashUse.setAttribute('href', '#i-trash'); trash.append(trashUse); remove.append(trash);
    remove.onclick = () => requestDelete(entry);
    row.append(button, remove); fragment.append(row);
  }
  if (!fragment.childElementCount) {
    const message = document.createElement('p'); message.className = 'list-empty'; message.textContent = '添加本地 TXT 小说后会显示在这里'; fragment.append(message);
  }
  $('book-list').replaceChildren(fragment);
  if (state.deleting && !state.library.some(entry => entry.book.id === state.deleting.book.id)) cancelDelete(false);
}

function requestDelete(entry) {
  if (state.loading) return;
  state.deleting = entry;
  $('delete-title').textContent = '删除《' + entry.book.name + '》？';
  $('delete-description').textContent = cloud.config.hasSecret
    ? '删除本机缓存和进度，并同步到其他设备。云端源 TXT 会备份到 recycle/，确认备份成功后清理正文缓存；仅在存储服务支持安全删除时移除源 TXT，否则保留。离线或暂停同步时稍后自动处理。'
    : '清除插件保存的正文缓存和阅读进度，原始本地 TXT 文件会保留。';
  $('delete-confirm').hidden = false;
  $('delete-cancel').focus({ preventScroll: true });
}

function cancelDelete(focus = true) {
  if (state.loading && state.deleting) return;
  const id = state.deleting?.book.id;
  state.deleting = null; $('delete-confirm').hidden = true;
  if (focus && id) document.querySelector('.book-delete[data-book-id="' + id + '"]')?.focus({ preventScroll: true });
}

async function deleteBook() {
  if (state.loading || !state.deleting) return;
  const id = state.deleting.book.id;
  state.loading = true; $('open-button').disabled = true;
  $('delete-submit').disabled = true; $('delete-cancel').disabled = true;
  $('delete-submit').textContent = '正在删除…'; renderLibrary();
  try {
    await Promise.all([progressWorker, settingsWorker]);
    const ready = await writing(() => bridge.request('delete-book', { book_id: id }));
    state.library = ready.books;
    state.deleting = null; $('delete-confirm').hidden = true;
    if (state.book?.id === id) {
      clearBook();
      if (ready.recent) await setBook(ready.recent.book, await cachedText(ready.recent), ready.offset);
    }
    saveStatus('saved', cloud.config.hasSecret ? '已删除，云端回收将在后台完成' : '小说缓存和阅读进度已删除');
  } catch (error) {
    if (!state.library.some(entry => entry.book.id === state.book?.id)) clearBook();
    showNotice(error.message);
  } finally {
    state.loading = false; $('open-button').disabled = false;
    $('delete-submit').disabled = false; $('delete-cancel').disabled = false;
    $('delete-submit').textContent = '确认删除'; renderLibrary();
    if (state.drawer) $('open-button').focus({ preventScroll: true });
  }
}

function locateChapter(animate = true) {
  if (!state.book) return;
  // Clear a filter that might hide the current chapter before locating it.
  if ($('chapter-search').value) { $('chapter-search').value = ''; renderToc(); }
  const current = $('chapter-list').querySelector('[aria-current="true"]');
  if (!current) return;
  const list = $('chapter-list');
  const listBounds = list.getBoundingClientRect();
  const currentBounds = current.getBoundingClientRect();
  list.scrollTo({ top: list.scrollTop + currentBounds.top - listBounds.top - (list.clientHeight - current.clientHeight) / 2, behavior: animate && !matchMedia('(prefers-reduced-motion: reduce)').matches ? 'smooth' : 'instant' });
  if (animate) void transition(current, [{ opacity: .45 }, { opacity: 1 }], 200);
}

function renderToc() {
  const list = $('chapter-list');
  const search = $('chapter-search').value.trim().toLowerCase();
  const current = chapterAt(state.chapters, state.offset);
  $('toc-count').textContent = state.chapters.length + ' 章';
  const fragment = document.createDocumentFragment();
  state.chapters.forEach((chapter, index) => {
    if (search && !chapter.title.toLowerCase().includes(search)) return;
    const button = document.createElement('button');
    button.className = 'toc-item';
    button.setAttribute('aria-current', String(index === current));
    const number = document.createElement('span'); number.className = 'toc-number'; number.textContent = String(index + 1).padStart(2, '0');
    const label = document.createElement('span'); label.className = 'toc-title'; label.textContent = chapter.title; label.title = chapter.title;
    button.append(number, label);
    if (index === current) { const mark = document.createElement('span'); mark.className = 'current-label'; mark.textContent = '当前'; button.append(mark); }
    button.onclick = () => {
      const closing = closeDrawer();
      jumpToOffset(chapter.offset);
      void closing.then(() => revealText($('page')));
    };
    fragment.append(button);
  });
  if (!fragment.childElementCount) {
    const message = document.createElement('div'); message.className = 'list-empty'; message.textContent = '没有找到匹配的章节'; fragment.append(message);
  }
  list.replaceChildren(fragment);
}

$('open-button').onclick = openFile;
$('empty-open').onclick = openFile;
$('delete-submit').onclick = () => { void deleteBook(); };
$('delete-cancel').onclick = () => cancelDelete();
$('notice-close').onclick = () => { $('notice').hidden = true; };
$('settings-button').onclick = openDrawer;
$('drawer-backdrop').onclick = () => closeDrawer();
$('close-settings').onclick = () => closeDrawer();
for (const tab of ['library', 'toc', 'typography', 'cloud']) $(tab + '-tab').onclick = () => selectTab(tab);
$('panel-tabs').addEventListener('keydown', event => {
  if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
  event.preventDefault();
  const tabs = [...$('panel-tabs').querySelectorAll('button:not(:disabled)')];
  const index = tabs.indexOf(document.activeElement);
  const next = event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : (index + (event.key === 'ArrowRight' ? 1 : tabs.length - 1)) % tabs.length;
  tabs[next].click(); tabs[next].focus();
});
$('locate-chapter').onclick = () => locateChapter();
$('chapter-search').oninput = renderToc;
for (const [id, key, numeric] of [
  ['font-family', 'fontFamily', false], ['custom-font', 'customFont', false],
  ['font-size', 'fontSize', true], ['letter-spacing', 'letterSpacing', true],
  ['line-height', 'lineHeight', true], ['font-weight', 'fontWeight', true], ['theme', 'theme', false],
]) {
  $(id).addEventListener('input', () => {
    state.settings[key] = numeric ? Number($(id).value) : $(id).value;
    applySettings(); saveSettings();
  });
}
$('reset-settings').onclick = () => { state.settings = { ...DEFAULT_SETTINGS }; applySettings(); saveSettings(); };
for (const id of ['prev-chapter', 'next-chapter']) {
  $(id).onclick = () => { action(id.replace('prev-', 'previous-'), true); };
}
$('progress').addEventListener('input', () => {
  jumpToOffset(Math.round(Number($('progress').value) / 1000 * Math.max(0, state.text.length - 1)));
});

$('reader').addEventListener('keydown', event => {
  if (event.isComposing || event.altKey || event.metaKey || event.ctrlKey || state.drawer || event.target.closest('button, input, select, textarea, [contenteditable]')) return;
  const key = event.key;
  let name = { j: 'scroll-down', k: 'scroll-up', h: 'previous-chapter', l: 'next-chapter',
    ArrowDown: 'scroll-down', ArrowUp: 'scroll-up', PageDown: 'next-page', PageUp: 'previous-page',
    Home: 'start', End: 'end', G: 'end' }[key];
  if (key === ' ') name = event.shiftKey ? 'previous-page' : 'next-page';
  if (key === 'g' && !event.shiftKey) {
    if (previousG && performance.now() - previousG < 650) { name = 'start'; previousG = 0; }
    else previousG = performance.now();
    event.preventDefault();
  } else previousG = 0;
  if (name) { event.preventDefault(); action(name); }
});

document.addEventListener('keydown', event => {
  if (!state.drawer) return;
  if (event.key === 'Escape') { event.preventDefault(); if (state.deleting) cancelDelete(); else closeDrawer(); return; }
  if (event.key === 'Tab') {
    const elements = [...$(state.drawer + '-drawer').querySelectorAll('button, input, select, summary')].filter(element => !element.disabled && element.tabIndex >= 0 && element.getClientRects().length);
    const first = elements[0]; const last = elements[elements.length - 1];
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
    if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  }
});

$('reader').addEventListener('wheel', event => {
  if (!state.book || state.drawer || event.ctrlKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
  event.preventDefault();
  const now = performance.now();
  const delta = event.deltaMode === 1 ? event.deltaY * state.metrics.rowHeight
    : event.deltaMode === 2 ? event.deltaY * state.metrics.height : event.deltaY;
  if (now - wheelAt > 180 || Math.sign(delta) !== Math.sign(wheelRemainder)) wheelRemainder = 0;
  wheelAt = now; wheelRemainder += delta;
  const steps = Math.trunc(wheelRemainder / state.metrics.rowHeight);
  if (steps) { moveToLine(state.top + steps); wheelRemainder -= steps * state.metrics.rowHeight; }
  $('reader').focus({ preventScroll: true });
}, { passive: false });

$('reader').addEventListener('touchstart', event => { lastTouch = event.touches[0]?.clientY ?? null; }, { passive: true });
$('reader').addEventListener('touchmove', event => {
  if (lastTouch === null || !state.book) return;
  event.preventDefault();
  const delta = lastTouch - event.touches[0].clientY;
  const steps = Math.trunc(delta / state.metrics.rowHeight);
  if (steps) { moveToLine(state.top + steps); lastTouch -= steps * state.metrics.rowHeight; }
}, { passive: false });

$('scrollbar').addEventListener('pointerdown', event => {
  event.preventDefault();
  const track = $('scrollbar');
  const thumb = $('scroll-thumb');
  const bounds = track.getBoundingClientRect();
  const thumbBounds = thumb.getBoundingClientRect();
  const grabOffset = event.target === thumb ? event.clientY - thumbBounds.top : thumbBounds.height / 2;
  track.setPointerCapture(event.pointerId);
  const move = current => {
    const ratio = Math.max(0, Math.min(1, (current.clientY - bounds.top - grabOffset) / Math.max(1, bounds.height - thumbBounds.height)));
    moveToLine(Math.round(ratio * Math.max(0, state.lines.length - 1)));
  };
  move(event);
  track.onpointermove = move;
  track.onpointerup = () => { track.onpointermove = null; $('reader').focus({ preventScroll: true }); };
  track.onlostpointercapture = () => { track.onpointermove = null; };
});

new ResizeObserver(scheduleLayout).observe($('reading-area'));
document.fonts?.addEventListener('loadingdone', () => { state.signature = ''; scheduleLayout(); });
if (bridge.native?.onFileDrop) bridge.native.onFileDrop(files => { void importFile(files[0]); });
if (bridge.native?.onFileDragState) bridge.native.onFileDragState(({ active }) => { $('reader').classList.toggle('drag-active', active); });
bridge.native?.onThemeChange?.(() => { state.signature = ''; applySettings(); });

async function start() {
  state.loading = true;
  $('open-button').disabled = true;
  $('empty-open').disabled = true;
  try {
    const ready = await bridge.request('ready');
    cloud.start(ready.cloud);
    state.settings = { ...DEFAULT_SETTINGS, ...ready.settings };
    state.library = ready.books || [];
    applySettings();
    if (ready.recent) {
      saveStatus('saving', '正在恢复上次阅读…');
      const text = await cachedText(ready.recent);
      const book = ready.recent.book;
      await setBook(book, text, ready.offset);
      saveStatus('saved', '已恢复上次阅读位置');
    } else if (bridge.preview) saveStatus('saved', '浏览器预览 · 仅本机保存');
  } catch (error) { showNotice(error.message); saveStatus('error', '恢复失败，请重新选择文件'); }
  finally {
    state.loading = false;
    $('open-button').disabled = false;
    $('empty-open').disabled = false;
    renderLibrary();
    $('reader').focus({ preventScroll: true });
    document.documentElement.dataset.ready = 'true';
  }
}

async function applyCloud(ready) {
  if (!ready || state.loading) return;
  const revision = localRevision;
  // Never apply a stale network snapshot over a save made after the host completed synchronization.
  await Promise.all([progressWorker, settingsWorker]);
  if (revision !== localRevision || state.writes) return;
  ready = await bridge.request('ready');
  if (revision !== localRevision || state.writes || state.loading) return;
  state.library = ready.books || state.library;
  if (state.book && !state.library.some(entry => entry.book.id === state.book.id)) clearBook();
  if (ready.settings && JSON.stringify(ready.settings) !== JSON.stringify(state.settings)) {
    state.settings = { ...DEFAULT_SETTINGS, ...ready.settings };
    applySettings();
  }
  // A running reading session keeps its character anchor. New sessions use merged cloud progress.
  if (ready.recent && (!state.book || initialCloudRestore && localRevision === 0 && Date.now()-openedAt<10000)) {
    const text = await cachedText(ready.recent);
    if (revision === localRevision) await setBook(ready.recent.book, text, ready.offset);
  }
  initialCloudRestore = false;
  renderLibrary();
}
void start();
