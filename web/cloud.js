import { transition } from './motion.js';

const $ = id => document.getElementById(id);
const defaults = { enabled: false, provider: 'oss', endpoint: '', region: '', bucket: '', prefix: 'novel-fish/v1/', novelsPrefix: 'novels/', accessKey: '', pathStyle: false, hasSecret: false, hasToken: false };
const CHANGE_DELAY = 60_000;
const POLL_INTERVAL = 300_000;

/** Background scheduling is independent of local saves and never moves reader focus. */
export class CloudSync {
  constructor(bridge, apply, idle) {
    this.bridge = bridge; this.apply = apply; this.idle = idle;
    this.config = { ...defaults }; this.running = false; this.timer = null; this.next = 0;
    this.last = 0; this.attempt = 0; this.failures = 0; this.generation = 0; this.started = false;
    this.saving = false; this.feedbackTimer = null; this.feedbackGeneration = 0;
    $('cloud-feedback-close').onclick = () => { void this.hideFeedback(); };
    bridge.onCloud(message => {
      if (this.running || !this.config.enabled) return;
      if (message.syncing) {
        clearTimeout(this.timer); this.timer = null; this.next = 0;
        this.attempt = Date.now();
        this.status('syncing', '正在后台更新阅读数据');
      }
      if (message.error) {
        this.failures++; this.status('error', message.error); void this.refreshDiagnostic(); this.scheduleNext();
      }
      if (message.result) {
        this.renderDiagnostic(message.result.status?.diagnostic);
        this.last = message.result.status?.lastSync || this.last;
        this.attempt = Date.now(); this.failures = 0;
        void Promise.resolve(this.apply(message.result.ready)).catch(() => {});
        this.status(message.result.warnings?.length ? 'error' : message.result.status?.pending ? 'pending' : 'synced', message.result.warnings?.join('；') || '阅读数据已同步');
        this.scheduleNext();
      }
    });
    $('cloud-form').onsubmit = event => { event.preventDefault(); void this.save(); };
    $('cloud-save').onclick = () => { void this.save(); };
    $('cloud-form').addEventListener('keydown', event => {
      if (event.key === 'Enter' && !event.isComposing && event.target.matches('input')) { event.preventDefault(); void this.save(); }
    });
    $('cloud-provider').onchange = () => this.providerFields(true);
    $('cloud-region').onchange = () => this.suggestEndpoint();
    $('cloud-enabled').onchange = () => { void this.save(); };
    $('cloud-test').onclick = () => { void this.save(true); };
    $('cloud-sync').onclick = () => { void this.sync(); };
    $('cloud-forget').onclick = () => { void this.forget(); };
    window.addEventListener('online', () => {
      this.failures = 0;
      this.schedule(Math.max(500, CHANGE_DELAY - (Date.now() - Math.max(this.attempt, this.last))), true);
    });
    window.addEventListener('offline', () => this.status('offline', '离线 · 阅读变更已保存在本机'));
    window.addEventListener('focus', () => { if (Date.now() - Math.max(this.attempt, this.last) >= POLL_INTERVAL) this.schedule(800, true); });
    document.addEventListener('visibilitychange', () => { if (!document.hidden && Date.now() - Math.max(this.attempt, this.last) >= POLL_INTERVAL) this.schedule(800, true); });
    window.addEventListener('pagehide', () => { clearTimeout(this.timer); this.timer = null; this.next = 0; });
  }
  start(value) {
    this.started = true;
    this.receive(value || { config: defaults });
    this.fill();
    this.schedule(this.last ? Math.max(600, (value?.pending ? CHANGE_DELAY : POLL_INTERVAL) - (Date.now() - this.last)) : 600);
  }
  feedback(kind, message, duration = 5000) {
    ++this.feedbackGeneration;
    clearTimeout(this.feedbackTimer);
    const element = $('cloud-feedback');
    const wasHidden = element.hidden;
    element.dataset.status = kind;
    $('cloud-feedback-text').textContent = message;
    element.querySelector('use').setAttribute('href', kind === 'success' ? '#i-check' : kind === 'pending' ? '#i-cloud' : '#i-close');
    element.hidden = false;
    void transition(element, [{ opacity: wasHidden ? 0 : 1, transform: wasHidden ? 'translateY(5px)' : 'translateY(0)' }, { opacity: 1, transform: 'translateY(0)' }], 150);
    if (duration) this.feedbackTimer = setTimeout(() => { void this.hideFeedback(); }, duration);
  }
  async hideFeedback() {
    clearTimeout(this.feedbackTimer);
    const generation = ++this.feedbackGeneration;
    const element = $('cloud-feedback');
    await transition(element, [{ opacity: 1 }, { opacity: 0 }], 120);
    if (generation === this.feedbackGeneration) element.hidden = true;
  }
  receive(value) {
    this.config = { ...defaults, ...value.config };
    this.last = value.lastSync || 0;
    this.renderDiagnostic(value.diagnostic);
    this.status(!this.config.enabled ? 'off' : value.error ? 'error' : this.last ? 'synced' : 'pending', value.error || (this.last ? '阅读数据已同步' : '将在后台自动同步'));
  }
  renderDiagnostic(value) {
    $('cloud-diagnostics').hidden = !value;
    $('cloud-diagnostic-fields').replaceChildren();
    $('cloud-raw-error').value = '';
    if (!value) return;
    const stage = { 'provider': '云厂商返回错误', 'host-permission': 'OpenIDEA 网络权限拦截', 'transport': '网络传输错误' };
    for (const [label, text] of [['来源', stage[value.stage] || value.stage], ['请求', (value.method || '')+' '+(value.url || '')], ['HTTP 状态', value.status], ['错误码', value.code], ['原始说明', value.message], ['RequestId', value.requestId], ['EC', value.ec], ['请求时间', value.requestTime], ['排查提示', value.hint]]) {
      if (text === null || text === undefined || text === '') continue;
      const name = document.createElement('dt'); name.textContent = label;
      const content = document.createElement('dd'); content.textContent = String(text);
      $('cloud-diagnostic-fields').append(name, content);
    }
    $('cloud-raw-error').value = value.rawResponse || value.message || '';
  }
  async refreshDiagnostic() {
    try { const value = await this.bridge.request('cloud-status'); this.renderDiagnostic(value.diagnostic); }
    catch { /* Keep the original failure visible if even local status is unavailable. */ }
  }
  fill() {
    const c = this.config;
    for (const [field, key] of [['provider','provider'],['endpoint','endpoint'],['region','region'],['bucket','bucket'],['prefix','prefix'],['novels-prefix','novelsPrefix'],['access','accessKey']]) $('cloud-'+field).value = c[key];
    $('cloud-enabled').checked = c.enabled;
    $('cloud-path-style').checked = c.pathStyle;
    $('cloud-secret').value = ''; $('cloud-token').value = ''; $('cloud-clear-token').checked = false;
    $('cloud-secret').placeholder = c.hasSecret ? '已配置；留空保留现有密钥' : '填写密钥';
    $('cloud-token').placeholder = c.hasToken ? '已配置；留空保留现有 Token' : '使用临时凭据时填写';
    $('cloud-secret-state').textContent = c.hasSecret ? '密钥已保存在本机，重新打开后自动同步。' : '密钥仅保存在本机插件私有存储中。';
    this.providerFields(false);
  }
  providerFields(suggest) {
    const p = $('cloud-provider').value;
    $('cloud-access-label').textContent = p === 'cos' ? 'SecretId' : 'AccessKey ID';
    $('cloud-secret-label').textContent = p === 'cos' ? 'SecretKey' : 'AccessKey Secret';
    $('cloud-path-field').hidden = p !== 's3';
    $('cloud-region').placeholder = p === 'oss' ? 'cn-hangzhou' : p === 'cos' ? 'ap-guangzhou' : 'us-east-1';
    if (suggest) { $('cloud-endpoint').value = ''; this.suggestEndpoint(); }
  }
  suggestEndpoint() {
    if ($('cloud-endpoint').value) return;
    const region = $('cloud-region').value.trim(); if (!region) return;
    const p = $('cloud-provider').value;
    if (p === 'oss') $('cloud-endpoint').value = 'https://oss-'+region+'.aliyuncs.com';
    if (p === 'cos') $('cloud-endpoint').value = 'https://cos.'+region+'.myqcloud.com';
  }
  status(kind, message) {
    if (!this.config.enabled && kind !== 'error') kind = 'off';
    const labels = { off: '云同步未启用', pending: '等待后台同步', syncing: '正在后台同步', synced: '已同步', error: '同步待重试', offline: '离线 · 待同步' };
    this.kind = kind;
    $('cloud-indicator').hidden = !this.config.enabled;
    $('cloud-indicator').dataset.status = kind;
    $('cloud-indicator').title = labels[kind] + (message ? ' · '+message : '');
    $('cloud-indicator').setAttribute('aria-label', labels[kind]);
    $('cloud-panel').dataset.status = kind;
    $('cloud-status').textContent = labels[kind];
    $('cloud-message').textContent = message || '配置一次，小说、排版与进度在后台自动同步。';
    $('cloud-last').textContent = this.last ? '最近成功：'+new Date(this.last).toLocaleString() : '';
    $('cloud-sync').disabled = !this.config.enabled || this.running;
    $('library-note').textContent = this.config.hasSecret ? '删除会同步到其他设备；云端源 TXT 备份到 recycle/，成功后清理正文缓存；无法安全删除时保留源 TXT。' : '小说保存在本机；删除会清除缓存和进度，保留原始本地 TXT。';
  }
  async save(test = false) {
    if (this.saving) return;
    if (this.bridge.preview) { const message = '浏览器预览不保存云密钥；请在 OpenIDEA 插件中配置。'; this.status('error', message); this.feedback('error', message, 0); return; }
    this.saving = true;
    const generation = ++this.generation;
    clearTimeout(this.timer);
    const config = {
      enabled: $('cloud-enabled').checked, provider: $('cloud-provider').value,
      endpoint: $('cloud-endpoint').value.trim(), region: $('cloud-region').value.trim(), bucket: $('cloud-bucket').value.trim(),
      prefix: $('cloud-prefix').value.trim(), novelsPrefix: $('cloud-novels-prefix').value.trim(),
      accessKey: $('cloud-access').value.trim(), secretKey: $('cloud-secret').value, sessionToken: $('cloud-token').value,
      pathStyle: $('cloud-provider').value === 's3' && $('cloud-path-style').checked,
    };
    $('cloud-save').disabled = true; $('cloud-test').disabled = true; $('cloud-enabled').disabled = true; $('cloud-forget').disabled = true;
    $('cloud-save').textContent = '正在保存…';
    $('cloud-form').setAttribute('aria-busy', 'true');
    this.feedback('pending', '正在保存连接配置…', 0);
    let saved = false;
    try {
      const data = await this.bridge.request('cloud-config', { config, clear_token: $('cloud-clear-token').checked });
      if (generation !== this.generation) return;
      saved = true;
      this.config = { ...defaults, ...data }; this.fill(); this.failures = 0;
      this.renderDiagnostic(null);
      this.status(config.enabled ? 'pending' : 'off', '连接配置已保存');
      this.feedback('success', config.enabled ? '配置已保存，正在后台同步。' : '配置已保存，自动同步已暂停。');
      if (test) {
        $('cloud-test').textContent = '正在测试…';
        this.feedback('pending', '配置已保存，正在测试连接…', 0);
        this.status('syncing', '正在检查云端目录权限…');
        await this.bridge.request('cloud-test');
        this.status(config.enabled ? 'pending' : 'off', '目录连接成功；后台同步会验证写入权限');
        this.feedback('success', '配置已保存，云端目录连接成功。');
      }
      this.schedule(400);
    } catch (error) {
      this.status('error', error.message);
      this.feedback('error', (saved ? '配置已保存，连接测试失败：' : '配置保存失败：') + error.message, 0);
      await this.refreshDiagnostic();
    } finally {
      this.saving = false;
      $('cloud-save').disabled = false; $('cloud-test').disabled = false; $('cloud-enabled').disabled = false; $('cloud-forget').disabled = false;
      $('cloud-save').textContent = '保存并自动同步'; $('cloud-test').textContent = '测试连接';
      $('cloud-form').removeAttribute('aria-busy');
    }
  }
  async forget() {
    ++this.generation; clearTimeout(this.timer);
    try { this.receive(await this.bridge.request('cloud-forget')); this.fill(); }
    catch (error) { this.status('error', error.message); }
  }
  changed() {
    if (!this.started || !this.config.enabled) return;
    if (!this.running) this.status(navigator.onLine === false ? 'offline' : 'pending', '本地已保存，将自动同步');
    // Keep the first change's deadline; later saves must not postpone it or bypass error backoff.
    if (!this.running && !this.failures) this.schedule(CHANGE_DELAY, true);
  }
  scheduleNext() {
    this.schedule(this.failures ? Math.min(POLL_INTERVAL, CHANGE_DELAY * 2 ** Math.min(this.failures-1,3)) : this.kind === 'pending' ? CHANGE_DELAY : POLL_INTERVAL);
  }
  schedule(delay, earlierOnly = false) {
    if (earlierOnly && this.timer && this.next <= Date.now() + delay) return;
    clearTimeout(this.timer); this.timer = null; this.next = 0;
    if (!this.started || !this.config.enabled || this.bridge.preview) return;
    this.next = Date.now() + delay;
    this.timer = setTimeout(() => { this.timer = null; this.next = 0; void this.sync(); }, delay);
  }
  async sync() {
    if (this.running || !this.config.enabled || this.bridge.preview) return;
    if (navigator.onLine === false) { this.status('offline', '本地数据已保存，联网后自动继续'); this.schedule(CHANGE_DELAY); return; }
    if (!this.idle()) { this.schedule(1200); return; }
    clearTimeout(this.timer); this.timer = null; this.next = 0;
    const generation = this.generation;
    this.running = true; this.attempt = Date.now(); this.status('syncing', '自动检查云端小说、排版和阅读位置');
    try {
      await this.bridge.request('cloud-start');
      let result;
      for (let count=0; count<15000; count++) {
        if (generation !== this.generation) return;
        // Yield between requests so reading and local writes can use the bridge.
        await new Promise(resolve => setTimeout(resolve, 16));
        result = await this.bridge.request('cloud-step');
        if (result.done) break;
      }
      if (!result?.done) throw new Error('本轮同步内容过多，将在下一轮继续');
      if (generation !== this.generation) return;
      this.failures = 0; this.last = result.status?.lastSync || Date.now();
      this.renderDiagnostic(result.status?.diagnostic);
      await this.apply(result.ready);
      this.status(result.warnings?.length ? 'error' : result.status?.pending ? 'pending' : 'synced', result.warnings?.join('；') || (result.status?.pending ? '本地有新变更，后台将继续同步' : '小说、排版和阅读位置已同步'));
    } catch (error) {
      if (generation !== this.generation) return;
      this.failures++;
      this.status(navigator.onLine === false ? 'offline' : 'error', error.message + '；本地阅读正常，将自动重试');
      await this.refreshDiagnostic();
    } finally {
      this.running = false;
      if (generation === this.generation) {
        $('cloud-sync').disabled = !this.config.enabled;
        this.scheduleNext();
      }
    }
  }
}
