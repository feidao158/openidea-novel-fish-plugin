import { DEFAULT_SETTINGS } from './core.js';

/** The production iframe has no origin storage. All durable state goes to the Rust host. */
export class Bridge {
  constructor() {
    this.native = window.openidea;
    this.sequence = 0;
    this.pending = new Map();
    this.actions = [];
    this.cloudCallbacks = [];
    this.preview = !this.native;
    this.memory = { settings: { ...DEFAULT_SETTINGS }, recent: null, positions: {}, books: [] };
    this.previewCache = null;
    this.native?.onMessage(text => {
      let message;
      try { message = JSON.parse(text); } catch { return; }
      if (message.op === 'action') { this.actions.forEach(fn => fn(message.action)); return; }
      if (message.op === 'cloud-update') { this.cloudCallbacks.forEach(fn => fn(message)); return; }
      const pending = this.pending.get(message.id);
      if (!pending) return;
      this.pending.delete(message.id);
      clearTimeout(pending.timer);
      if (message.ok) pending.resolve(message.data);
      else pending.reject(new Error(message.error || '保存失败，请重试。'));
    });
  }

  onAction(callback) { this.actions.push(callback); }
  onCloud(callback) { this.cloudCallbacks.push(callback); }

  request(op, data = {}) {
    if (this.preview) return this.previewRequest(op, data);
    return new Promise((resolve, reject) => {
      const id = ++this.sequence;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error('阅读器没有收到插件响应，请在插件设置中重新加载。'));
      }, 20000);
      this.pending.set(id, { resolve, reject, timer });
      try { this.native.postMessage(JSON.stringify({ ...data, id, op })); }
      catch (error) { this.pending.delete(id); clearTimeout(timer); reject(error); }
    });
  }

  async openFile() {
    if (this.native) return this.native.openFile({ filters: [{ name: '文本小说', extensions: ['txt', 'text'] }] });
    return new Promise(resolve => {
      const input = document.getElementById('file-input');
      input.value = '';
      input.onchange = async () => {
        const file = input.files[0];
        resolve(file ? { name: file.name, data: new Uint8Array(await file.arrayBuffer()) } : null);
      };
      input.oncancel = () => resolve(null);
      input.click();
    });
  }

  async previewRequest(op, data) {
    // Development preview only. The packaged view always uses host::storage above.
    if (!this.loaded) {
      this.loaded = true;
      try {
        const stored = JSON.parse(localStorage.getItem('novel-fish.preview.v1') || 'null');
        if (stored?.settings && stored?.positions) {
          this.memory = { ...stored, books: stored.books || (stored.recent ? [stored.recent] : []) };
          if (this.memory.recent) {
            const { book, chunks } = this.memory.recent;
            this.memory.recent = { book, chunks };
          }
        }
      } catch { /* A corrupt preview record falls back to defaults. */ }
    }
    const state = this.memory;
    const books = () => state.books.map(cache => ({ book: cache.book, offset: state.positions[cache.book.id] || 0 }));
    const find = id => {
      const cache = state.books.find(item => item.book.id === id);
      if (!cache) throw new Error('书架中没有这本小说，请重新添加文件。');
      return cache;
    };
    const next = { ...state, positions: { ...state.positions }, books: [...state.books] };
    switch (op) {
      case 'cloud-status': return { config: { enabled: false }, lastSync: 0 };
      case 'cloud-forget': return { config: { enabled: false }, lastSync: 0 };
      case 'cloud-config': case 'cloud-test': case 'cloud-start': case 'cloud-step': throw new Error('云同步请在 OpenIDEA 插件中使用；预览不会保存云密钥。');
      case 'ready': return { settings: state.settings, recent: state.recent, offset: state.positions[state.recent?.book.id] || 0, books: books() };
      case 'library': return { books: books() };
      case 'book-info': {
        const { book, chunks } = find(data.book_id);
        return { recent: { book, chunks }, offset: state.positions[book.id] || 0 };
      }
      case 'select-book': {
        const cache = find(data.book_id);
        next.books = [cache, ...next.books.filter(item => item.book.id !== cache.book.id)];
        next.recent = { book: cache.book, chunks: cache.chunks };
        break;
      }
      case 'delete-book': {
        find(data.book_id);
        next.books = next.books.filter(cache => cache.book.id !== data.book_id);
        delete next.positions[data.book_id];
        if (next.recent?.book.id === data.book_id) {
          const cache = next.books[0];
          next.recent = cache ? { book: cache.book, chunks: cache.chunks } : null;
        }
        break;
      }
      case 'settings': next.settings = data.settings; break;
      case 'progress': next.positions[data.book.id] = data.offset; break;
      case 'import-start':
        this.previewCache = { book: data.book, chunks: data.chunks, text: [], token: ++this.sequence };
        return { token: this.previewCache.token, offset: state.positions[data.book.id] || 0 };
      case 'import-chunk': this.previewCache.text[data.index] = data.text; return null;
      case 'import-finish': {
        const cache = this.previewCache;
        next.books = [cache, ...next.books.filter(item => item.book.id !== cache.book.id)];
        next.recent = { book: cache.book, chunks: cache.chunks };
        break;
      }
      case 'book-chunk': return { text: find(data.book_id).text[data.index] };
      default: throw new Error('未知阅读器请求。');
    }
    localStorage.setItem('novel-fish.preview.v1', JSON.stringify(next));
    this.memory = next;
    if (op === 'import-finish') this.previewCache = null;
    if (op === 'delete-book') return { settings: next.settings, recent: next.recent, offset: next.positions[next.recent?.book.id] || 0, books: next.books.map(cache => ({ book: cache.book, offset: next.positions[cache.book.id] || 0 })) };
    if (op === 'import-finish' || op === 'select-book') return { books: next.books.map(cache => ({ book: cache.book, offset: next.positions[cache.book.id] || 0 })) };
    return null;
  }
}
