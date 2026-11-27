/* mcp-access local UI. Plain JavaScript, no dependencies, no inline handlers (CSP: script-src 'self').
 * The server validates everything again; this file is only an editor. */
(function () {
  'use strict';

  var $ = function (id) { return document.getElementById(id); };
  var metaToken = document.querySelector('meta[name="session-token"]');
  var TOKEN = metaToken ? metaToken.content : '';
  var MB = 1024 * 1024;

  var TOOL_LABELS = {
    bash: 'Terminal (bash)',
    view: 'Lihat file dan folder',
    create_file: 'Buat file',
    str_replace: 'Ubah isi file',
    read_document: 'Baca dokumen (PDF, Word, Excel)',
    search_files: 'Cari file'
  };
  var TOOL_ORDER = ['bash', 'view', 'create_file', 'str_replace', 'read_document', 'search_files'];
  var MODE_LABELS = { ask: 'Tanya dulu', auto: 'Otomatis', read_only: 'Hanya baca' };
  var DECISION_LABELS = {
    auto: 'Otomatis',
    approved: 'Disetujui',
    denied: 'Ditolak',
    timed_out: 'Waktu habis',
    not_allowed: 'Tidak diizinkan'
  };
  var PILL = {
    stopped: ['pill-stopped', 'Berhenti'],
    starting: ['pill-starting', 'Menyambung'],
    connected: ['pill-connected', 'Tersambung'],
    error: ['pill-error', 'Bermasalah']
  };

  var status = null;
  var cfg = null;
  var tab = null;
  var tabChosen = false;
  var urlRevealed = false;
  var tick = 0;
  var polling = false;
  var toastTimer = null;

  // ------------------------------------------------------------------------------------------
  // helpers

  function translate(msg) {
    var m;
    msg = String(msg || '');
    if ((m = /^folder not found: (.*)$/.exec(msg))) return 'Folder tidak ditemukan: ' + m[1];
    if ((m = /^invalid config: (.*)$/.exec(msg))) return 'Pengaturan tidak valid: ' + translate(m[1]);
    if (/ui_port and mcp_port must differ/.test(msg)) return 'Port antarmuka dan port MCP harus berbeda.';
    if (/must be 1024 or higher/.test(msg)) return 'Port harus 1024 atau lebih.';
    if (/tunnel domain must be a bare hostname/.test(msg)) {
      return 'Domain harus berupa nama host saja, misalnya nama-anda.ngrok-free.app (tanpa https://).';
    }
    if (/must be an absolute path/.test(msg)) return 'Folder kerja harus berupa lokasi lengkap, misalnya C:\\Users\\Anda\\Proyek.';
    if (/token is too long/.test(msg)) return 'Token terlalu panjang.';
    if (/token must not contain spaces/.test(msg)) return 'Token tidak boleh berisi spasi atau baris baru.';
    if (/request no longer exists/.test(msg)) return 'Permintaan sudah tidak ada (sudah dijawab atau waktunya habis).';
    if (/incomplete config/.test(msg)) return 'Pengaturan tidak lengkap. Muat ulang halaman lalu coba lagi.';
    if (/regex|pattern/i.test(msg)) return 'Ada pola larangan yang tidak valid: ' + msg;
    return msg;
  }

  function api(method, path, body) {
    var opts = { method: method, headers: { 'X-Session-Token': TOKEN }, cache: 'no-store' };
    if (method !== 'GET') {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body === undefined ? {} : body);
    }
    return fetch('/api' + path, opts).then(
      function (res) {
        return res.json().catch(function () { return null; }).then(function (data) {
          if (res.ok) return data;
          if (res.status === 401) throw new Error('Sesi habis. Muat ulang halaman ini.');
          throw new Error(translate(data && data.error) || 'Terjadi kesalahan (' + res.status + ').');
        });
      },
      function () {
        throw new Error('Tidak bisa menghubungi aplikasi. Apakah masih berjalan?');
      }
    );
  }

  function show(el, visible) { if (el) el.hidden = !visible; }

  function setText(id, text) { var el = $(id); if (el) el.textContent = text; }

  function showError(id, msg) {
    var el = $(id);
    if (!el) return;
    el.textContent = msg || '';
    el.hidden = !msg;
  }

  function toast(msg, bad) {
    var el = $('toast');
    el.textContent = msg;
    el.className = 'toast' + (bad ? ' toast-bad' : '');
    el.hidden = false;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { el.hidden = true; }, bad ? 6000 : 3000);
  }

  function clear(el) { while (el.firstChild) el.removeChild(el.firstChild); }

  function el(tag, cls, text) {
    var n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined) n.textContent = text;
    return n;
  }

  function copyText(text) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise(function (resolve, reject) {
      var ta = document.createElement('textarea');
      ta.value = text;
      ta.className = 'offscreen';
      document.body.appendChild(ta);
      ta.select();
      var ok = false;
      try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
      document.body.removeChild(ta);
      if (ok) resolve(); else reject(new Error('copy failed'));
    });
  }

  function maskUrl(url) {
    try {
      var u = new URL(url);
      return u.origin + '/\u2022\u2022\u2022\u2022\u2022\u2022\u2022\u2022\u2022\u2022';
    } catch (e) {
      return '\u2022\u2022\u2022\u2022\u2022\u2022\u2022\u2022';
    }
  }

  function cleanDomain(raw) {
    var d = String(raw || '').trim();
    d = d.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '');
    d = d.replace(/\/.*$/, '');
    return d.trim();
  }

  function fmtBytes(n) {
    if (n >= MB) return (n / MB).toFixed(1) + ' MB';
    return Math.max(1, Math.round(n / 1024)) + ' KB';
  }

  function fmtTime(ts) {
    var d = new Date(ts);
    if (isNaN(d.getTime())) return String(ts || '');
    return d.toLocaleString('id-ID', {
      day: '2-digit', month: 'short', hour: '2-digit', minute: '2-digit', second: '2-digit'
    });
  }

  // ------------------------------------------------------------------------------------------
  // tabs

  function selectTab(name, byUser) {
    if (byUser) tabChosen = true;
    tab = name;
    ['setup', 'dash', 'settings'].forEach(function (t) {
      show($('view-' + t), t === name);
    });
    Array.prototype.forEach.call(document.querySelectorAll('.tab'), function (b) {
      var on = b.getAttribute('data-tab') === name;
      b.classList.toggle('active', on);
      b.setAttribute('aria-current', on ? 'page' : 'false');
    });
    if (name === 'settings') loadSettings();
    if (name === 'dash') { refreshApprovals(); refreshActivity(); }
    if (name === 'setup') renderSetup();
  }

  // ------------------------------------------------------------------------------------------
  // status

  function tunnelKey() { return status && status.tunnel ? status.tunnel.state : 'stopped'; }

  function renderPill() {
    var p = PILL[tunnelKey()] || PILL.stopped;
    var pill = $('pill');
    pill.className = 'pill ' + p[0];
    pill.textContent = p[1];
  }

  function renderInstall(barId, textId) {
    var bar = $(barId);
    var txt = $(textId);
    var inst = status && status.install ? status.install : { state: 'idle' };
    var name = inst.binary === 'cloudflared' ? 'cloudflared' : 'ngrok';
    if (inst.state === 'downloading') {
      show(bar, true);
      show(txt, true);
      if (inst.total) {
        bar.max = 100;
        bar.value = Math.min(100, Math.round((inst.received / inst.total) * 100));
        txt.textContent = 'Mengunduh ' + name + ': ' + fmtBytes(inst.received) + ' dari ' + fmtBytes(inst.total);
      } else {
        bar.removeAttribute('value');
        txt.textContent = 'Mengunduh ' + name + ': ' + fmtBytes(inst.received);
      }
    } else if (inst.state === 'verifying') {
      show(bar, true);
      show(txt, true);
      bar.value = 100;
      txt.textContent = 'Memeriksa keaslian ' + name + '...';
    } else if (inst.state === 'failed') {
      show(bar, false);
      show(txt, true);
      txt.textContent = 'Unduhan gagal: ' + inst.message;
    } else {
      show(bar, false);
      show(txt, false);
    }
  }

  function setupComplete() {
    return !!(status && status.setup.has_folder && status.setup.has_domain && status.setup.has_token);
  }

  function stateLabel() {
    var t = status ? status.tunnel : { state: 'stopped' };
    switch (t.state) {
      case 'connected': return 'Tersambung';
      case 'starting': return 'Sedang menyambung...';
      case 'error': return 'Bermasalah';
      default: return 'Berhenti';
    }
  }

  function renderUrlBox(boxId, textId, emptyId, copyId, revealId) {
    var url = status && status.mcp_url;
    var box = $(boxId);
    var empty = $(emptyId);
    var connected = tunnelKey() === 'connected';
    if (url && (connected || boxId === 'dash-url-box')) {
      show(box, true);
      show(empty, false);
      $(textId).textContent = urlRevealed ? url : maskUrl(url);
      $(revealId).textContent = urlRevealed ? 'Sembunyikan' : 'Tampilkan';
    } else {
      show(box, false);
      show(empty, true);
    }
  }

  function renderStatus() {
    if (!status) return;
    renderPill();

    // dashboard
    setText('dash-state', stateLabel());
    var msg = $('dash-msg');
    if (status.tunnel.state === 'error') {
      msg.textContent = status.tunnel.message;
      show(msg, true);
    } else {
      show(msg, false);
    }
    renderInstall('dash-install-bar', 'dash-install-text');
    var key = tunnelKey();
    $('dash-start').disabled = key === 'starting' || key === 'connected';
    $('dash-stop').disabled = key === 'stopped';
    $('dash-restart').disabled = key === 'stopped';
    setText('dash-mode', 'Mode persetujuan: ' + (MODE_LABELS[status.mode] || status.mode));
    renderUrlBox('dash-url-box', 'dash-url-text', 'dash-url-empty', 'dash-url-copy', 'dash-url-reveal');

    var count = $('approvals-count');
    count.textContent = String(status.pending_approvals);
    show(count, status.pending_approvals > 0);

    if (tab === 'setup') renderSetup();
  }

  // ------------------------------------------------------------------------------------------
  // setup wizard

  function markStep(n, done) { $('step-' + n).classList.toggle('done', !!done); }

  function currentProvider() {
    var r = document.querySelector('input[name="provider"]:checked');
    return r ? r.value : 'ngrok';
  }

  function applyProviderText() {
    var cf = currentProvider() === 'cloudflared';
    show($('guide-ngrok'), !cf);
    show($('guide-cloudflared'), cf);
    setText('token-label', cf ? 'Token tunnel Cloudflare' : 'Authtoken ngrok');
    setText('domain-label', cf ? 'Hostname publik' : 'Domain tetap');
    $('domain-input').placeholder = cf ? 'mcp.domain-anda.com' : 'nama-anda.ngrok-free.app';
    if (status) {
      setText('cf-service', 'http://localhost:' + status.mcp_port);
      var has = cf ? status.has_cloudflared_token : status.has_ngrok_token;
      setText('token-hint', has ? 'Token sudah tersimpan. Biarkan kosong untuk tetap memakainya.' : '');
    }
  }

  function renderRoots(listId, removable) {
    var list = $(listId);
    clear(list);
    var roots = cfg ? cfg.security.roots : [];
    roots.forEach(function (r) {
      var li = el('li', 'chip');
      li.appendChild(el('span', 'chip-text', r));
      var b = el('button', 'chip-x', '\u00d7');
      b.type = 'button';
      b.setAttribute('aria-label', 'Hapus folder ' + r);
      b.addEventListener('click', function () { removeRoot(r); });
      li.appendChild(b);
      list.appendChild(li);
    });
  }

  var setupFormTouched = false;

  function renderSetup() {
    if (!status || !cfg) return;
    markStep(1, status.setup.has_folder);
    markStep(2, status.setup.has_domain && status.setup.has_token);
    markStep(3, tunnelKey() === 'connected');
    markStep(4, tunnelKey() === 'connected');
    renderRoots('root-list');

    if (!setupFormTouched) {
      var radio = document.querySelector('input[name="provider"][value="' + status.provider + '"]');
      if (radio) radio.checked = true;
      if (document.activeElement !== $('domain-input')) $('domain-input').value = status.domain;
    }
    applyProviderText();

    var ready = setupComplete();
    var key = tunnelKey();
    var startBtn = $('setup-start');
    if (!ready) {
      setText('start-text', 'Selesaikan langkah 1 dan 2 dulu.');
    } else if (key === 'connected') {
      setText('start-text', 'Tunnel menyala. Lanjut ke langkah 4.');
    } else if (key === 'starting') {
      setText('start-text', 'Sedang menyambung. Unduhan pertama bisa memakan waktu sebentar.');
    } else {
      setText('start-text', 'Semua siap. Tekan Mulai untuk menyalakan tunnel.');
    }
    startBtn.disabled = !ready || key === 'starting' || key === 'connected';
    setText('setup-state', key === 'error' ? 'Bermasalah: ' + status.tunnel.message : '');
    $('setup-state').classList.toggle('bad', key === 'error');
    renderInstall('install-bar', 'install-text');
    renderUrlBox('url-box', 'url-text', 'url-empty', 'url-copy', 'url-reveal');
  }

  function mutateConfig(mutator) {
    return api('GET', '/config').then(function (fresh) {
      mutator(fresh);
      return api('PUT', '/config', fresh);
    }).then(function (saved) {
      cfg = saved.config;
      return saved;
    });
  }

  function checkAndAddRoot(inputId, errorId, after) {
    var input = $(inputId);
    var path = input.value.trim();
    showError(errorId, '');
    if (!path) return;
    api('POST', '/check-folder', { path: path }).then(function (r) {
      if (!r.absolute) throw new Error('Tulis lokasi lengkap, misalnya C:\\Users\\Anda\\Proyek.');
      if (!r.is_dir) throw new Error('Folder tidak ditemukan. Periksa penulisannya.');
      if (cfg && cfg.security.roots.indexOf(path) !== -1) throw new Error('Folder itu sudah ada di daftar.');
      return mutateConfig(function (c) { c.security.roots.push(path); });
    }).then(function () {
      input.value = '';
      after();
      return refreshStatus();
    }).catch(function (e) { showError(errorId, e.message); });
  }

  function removeRoot(path) {
    mutateConfig(function (c) {
      c.security.roots = c.security.roots.filter(function (r) { return r !== path; });
    }).then(function () {
      renderRoots('root-list');
      if (tab === 'settings') loadSettings();
      return refreshStatus();
    }).catch(function (e) { toast(e.message, true); });
  }

  function saveTunnel() {
    showError('tunnel-error', '');
    var provider = currentProvider();
    var domain = cleanDomain($('domain-input').value);
    var token = $('token-input').value.trim();
    $('domain-input').value = domain;
    if (!domain) { showError('tunnel-error', 'Isi domain tetap Anda.'); return; }
    var had = provider === 'cloudflared' ? status.has_cloudflared_token : status.has_ngrok_token;
    if (!token && !had) { showError('tunnel-error', 'Tempel token dari dashboard penyedia.'); return; }

    var changed = provider !== status.provider || domain !== status.domain;
    var steps = Promise.resolve();
    if (token) {
      var body = provider === 'cloudflared' ? { cloudflared_token: token } : { ngrok_authtoken: token };
      steps = api('PUT', '/secrets', body);
    }
    steps.then(function () {
      return mutateConfig(function (c) { c.tunnel.provider = provider; c.tunnel.domain = domain; });
    }).then(function () {
      $('token-input').value = '';
      setupFormTouched = false;
      toast(changed && tunnelKey() !== 'stopped' ? 'Tersimpan. Mulai ulang tunnel agar berlaku.' : 'Tersimpan.');
      return refreshStatus();
    }).catch(function (e) { showError('tunnel-error', e.message); });
  }

  function tunnelAction(action) {
    api('POST', '/tunnel/' + action).then(refreshStatus).catch(function (e) { toast(e.message, true); });
  }

  function bindCopy(copyId, revealId, textId) {
    $(copyId).addEventListener('click', function () {
      var url = status && status.mcp_url;
      if (!url) return;
      copyText(url).then(
        function () { toast('Alamat disalin.'); },
        function () { toast('Gagal menyalin. Tekan Tampilkan lalu salin manual.', true); }
      );
    });
    $(revealId).addEventListener('click', function () {
      urlRevealed = !urlRevealed;
      renderStatus();
    });
  }

  // ------------------------------------------------------------------------------------------
  // dashboard: approvals and activity

  function refreshApprovals() {
    return api('GET', '/approvals').then(function (r) {
      var list = $('approvals-list');
      clear(list);
      var pending = r.pending || [];
      show($('approvals-empty'), pending.length === 0);
      pending.forEach(function (p) {
        var li = el('li', 'approval');
        var info = el('div', 'approval-info');
        var head = el('div', 'approval-head');
        head.appendChild(el('strong', null, p.tool));
        head.appendChild(el('span', 'muted small', fmtTime(p.requested_at)));
        info.appendChild(head);
        info.appendChild(el('code', 'approval-summary', p.summary));
        li.appendChild(info);
        var actions = el('div', 'row');
        var ok = el('button', 'btn btn-primary', 'Izinkan');
        ok.type = 'button';
        ok.addEventListener('click', function () { answer(p.id, true); });
        var no = el('button', 'btn', 'Tolak');
        no.type = 'button';
        no.addEventListener('click', function () { answer(p.id, false); });
        actions.appendChild(ok);
        actions.appendChild(no);
        li.appendChild(actions);
        list.appendChild(li);
      });
    }).catch(function () { /* the next poll retries */ });
  }

  function answer(id, allow) {
    api('POST', '/approvals/' + id, { allow: allow }).then(function () {
      return Promise.all([refreshApprovals(), refreshStatus(), refreshActivity()]);
    }).catch(function (e) {
      toast(e.message, true);
      refreshApprovals();
    });
  }

  function describeArgs(tool, args) {
    if (!args || typeof args !== 'object') return '';
    var v = args.command || args.path || args.query || args.pattern || args.file_path;
    if (typeof v === 'string') return v.length > 160 ? v.slice(0, 160) + '...' : v;
    var s = JSON.stringify(args);
    return s.length > 160 ? s.slice(0, 160) + '...' : s;
  }

  function refreshActivity() {
    return api('GET', '/activity?n=30').then(function (r) {
      var entries = (r.entries || []).slice().sort(function (a, b) {
        return a.ts < b.ts ? 1 : a.ts > b.ts ? -1 : 0;
      });
      var body = $('activity-body');
      clear(body);
      show($('activity-empty'), entries.length === 0);
      show($('activity-table'), entries.length > 0);
      entries.forEach(function (e) {
        var tr = el('tr', e.is_error ? 'row-error' : null);
        tr.appendChild(el('td', 'nowrap', fmtTime(e.ts)));
        tr.appendChild(el('td', 'nowrap', e.tool));
        var detail = el('td', null);
        detail.appendChild(el('code', null, describeArgs(e.tool, e.args)));
        tr.appendChild(detail);
        var res = el('td', null);
        var label = DECISION_LABELS[e.decision] || e.decision;
        var badge = el('span', 'badge badge-' + e.decision, label);
        res.appendChild(badge);
        if (e.is_error) res.appendChild(el('span', 'badge badge-error', 'Gagal'));
        if (e.result) res.title = e.result;
        tr.appendChild(res);
        body.appendChild(tr);
      });
    }).catch(function () { /* the next poll retries */ });
  }

  // ------------------------------------------------------------------------------------------
  // settings

  function modeValue() {
    var r = document.querySelector('input[name="mode"]:checked');
    return r ? r.value : 'ask';
  }

  function buildToolChecks() {
    var box = $('s-tools');
    clear(box);
    TOOL_ORDER.forEach(function (name) {
      var label = el('label', 'check');
      var input = document.createElement('input');
      input.type = 'checkbox';
      input.value = name;
      input.id = 's-tool-' + name;
      label.appendChild(input);
      label.appendChild(el('span', null, TOOL_LABELS[name] || name));
      box.appendChild(label);
    });
  }

  function fill() {
    if (!cfg) return;
    renderRoots('s-root-list');
    var mode = document.querySelector('input[name="mode"][value="' + cfg.security.mode + '"]');
    if (mode) mode.checked = true;
    $('s-approval-timeout').value = cfg.security.approval_timeout_seconds;
    $('s-provider').value = cfg.tunnel.provider;
    $('s-domain').value = cfg.tunnel.domain;
    TOOL_ORDER.forEach(function (name) {
      var box = $('s-tool-' + name);
      if (box) box.checked = cfg.tools.enabled.indexOf(name) !== -1;
    });
    $('s-shell-kind').value = cfg.shell.kind;
    $('s-shell-timeout').value = cfg.shell.timeout_seconds;
    $('s-shell-path').value = cfg.shell.path || '';
    $('s-blocklist').value = cfg.security.blocklist.join('\n');
    $('s-output-chars').value = cfg.limits.output_chars;
    $('s-file-mb').value = Math.round(cfg.limits.file_bytes / MB);
    $('s-rate').value = cfg.security.rate_limit_per_minute;
    $('s-body-mb').value = Math.round(cfg.security.max_body_bytes / MB);
    $('s-ui-port').value = cfg.server.ui_port;
    $('s-mcp-port').value = cfg.server.mcp_port;
    $('s-autostart').checked = !!cfg.app.autostart;
    $('s-start-tunnel').checked = !!cfg.app.start_tunnel_on_launch;
    show($('s-tunnel-note'), false);
    show($('s-ports-note'), false);
    showError('s-error', '');
    showError('s-root-error', '');
    showError('s-blocklist-error', '');
    refreshCredHints();
  }

  function loadSettings() {
    api('GET', '/config').then(function (c) { cfg = c; fill(); }).catch(function (e) { showError('s-error', e.message); });
  }

  function refreshCredHints() {
    if (!status) return;
    setText('c-ngrok-hint', status.has_ngrok_token ? 'Sudah tersimpan. Isi hanya jika ingin menggantinya.' : 'Belum ada.');
    setText('c-cf-hint', status.has_cloudflared_token ? 'Sudah tersimpan. Isi hanya jika ingin menggantinya.' : 'Belum ada.');
  }

  function intField(id, label) {
    var raw = $(id).value.trim();
    var n = Number(raw);
    if (raw === '' || !isFinite(n) || Math.floor(n) !== n) throw new Error(label + ' harus berupa angka bulat.');
    return n;
  }

  // Keep an untouched byte value exactly; only rewrite it when the shown megabytes changed.
  function mbField(id, label, original) {
    var n = intField(id, label);
    if (n === Math.round(original / MB)) return original;
    return n * MB;
  }

  function saveSettings(ev) {
    ev.preventDefault();
    showError('s-error', '');
    var next;
    try {
      next = JSON.parse(JSON.stringify(cfg));
      next.security.mode = modeValue();
      next.security.approval_timeout_seconds = intField('s-approval-timeout', 'Batas waktu menjawab');
      next.tunnel.provider = $('s-provider').value;
      next.tunnel.domain = cleanDomain($('s-domain').value);
      next.tools.enabled = TOOL_ORDER.filter(function (n) { return $('s-tool-' + n).checked; });
      next.shell.kind = $('s-shell-kind').value;
      next.shell.timeout_seconds = intField('s-shell-timeout', 'Batas waktu perintah');
      var sp = $('s-shell-path').value.trim();
      next.shell.path = sp ? sp : null;
      next.security.blocklist = $('s-blocklist').value.split('\n').map(function (l) { return l.trim(); })
        .filter(function (l) { return l.length > 0; });
      next.limits.output_chars = intField('s-output-chars', 'Panjang hasil alat');
      next.limits.file_bytes = mbField('s-file-mb', 'Ukuran file terbaca', cfg.limits.file_bytes);
      next.security.rate_limit_per_minute = intField('s-rate', 'Permintaan per menit');
      next.security.max_body_bytes = mbField('s-body-mb', 'Ukuran permintaan maksimum', cfg.security.max_body_bytes);
      next.server.ui_port = intField('s-ui-port', 'Port antarmuka');
      next.server.mcp_port = intField('s-mcp-port', 'Port MCP');
      next.app.autostart = $('s-autostart').checked;
      next.app.start_tunnel_on_launch = $('s-start-tunnel').checked;
    } catch (e) {
      showError('s-error', e.message);
      return;
    }
    $('s-save').disabled = true;
    api('PUT', '/config', next).then(function (saved) {
      cfg = saved.config;
      fill();
      show($('s-tunnel-note'), saved.tunnel_changed);
      show($('s-ports-note'), saved.ports_changed);
      toast('Pengaturan disimpan.');
      return refreshStatus();
    }).catch(function (e) {
      showError('s-error', e.message);
    }).then(function () { $('s-save').disabled = false; });
  }

  function saveCreds(body, doneMsg) {
    showError('c-error', '');
    api('PUT', '/secrets', body).then(function () {
      $('c-ngrok').value = '';
      $('c-cf').value = '';
      toast(doneMsg);
      return refreshStatus();
    }).then(refreshCredHints).catch(function (e) { showError('c-error', e.message); });
  }

  function rotate() {
    var ok = window.confirm('Alamat konektor lama akan langsung berhenti berfungsi, dan konektor di Claude.ai ' +
      'harus diperbarui dengan alamat baru. Lanjutkan?');
    if (!ok) return;
    api('POST', '/secrets/rotate').then(function () {
      urlRevealed = false;
      toast('Alamat baru dibuat. Perbarui konektor di Claude.ai.');
      return refreshStatus();
    }).catch(function (e) { showError('c-error', e.message); });
  }

  // ------------------------------------------------------------------------------------------
  // polling and start-up

  function refreshStatus() {
    return api('GET', '/status').then(function (s) {
      status = s;
      renderStatus();
      if (!cfg) return api('GET', '/config').then(function (c) { cfg = c; renderStatus(); });
    });
  }

  function poll() {
    if (polling || document.hidden) return;
    polling = true;
    tick += 1;
    var jobs = [refreshStatus()];
    if (tab === 'dash') {
      jobs.push(refreshApprovals());
      if (tick % 3 === 0) jobs.push(refreshActivity());
    }
    Promise.all(jobs).then(function () {
      var banner = $('toast');
      if (banner.classList.contains('toast-offline')) { banner.hidden = true; banner.classList.remove('toast-offline'); }
    }).catch(function (e) {
      var banner = $('toast');
      banner.textContent = e.message;
      banner.className = 'toast toast-bad toast-offline';
      banner.hidden = false;
    }).then(function () { polling = false; });
  }

  function bind() {
    Array.prototype.forEach.call(document.querySelectorAll('.tab'), function (b) {
      b.addEventListener('click', function () { selectTab(b.getAttribute('data-tab'), true); });
    });

    // setup
    $('root-add').addEventListener('click', function () {
      checkAndAddRoot('root-input', 'root-error', function () { renderRoots('root-list'); });
    });
    $('root-input').addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); $('root-add').click(); }
    });
    Array.prototype.forEach.call(document.querySelectorAll('input[name="provider"]'), function (r) {
      r.addEventListener('change', function () { setupFormTouched = true; applyProviderText(); });
    });
    $('domain-input').addEventListener('input', function () { setupFormTouched = true; });
    $('token-input').addEventListener('input', function () { setupFormTouched = true; });
    $('tunnel-save').addEventListener('click', saveTunnel);
    $('setup-start').addEventListener('click', function () { tunnelAction('start'); });
    bindCopy('url-copy', 'url-reveal', 'url-text');

    // dashboard
    $('dash-start').addEventListener('click', function () { tunnelAction('start'); });
    $('dash-stop').addEventListener('click', function () { tunnelAction('stop'); });
    $('dash-restart').addEventListener('click', function () { tunnelAction('restart'); });
    bindCopy('dash-url-copy', 'dash-url-reveal', 'dash-url-text');

    // settings
    buildToolChecks();
    $('settings-form').addEventListener('submit', saveSettings);
    $('s-reset').addEventListener('click', function () { loadSettings(); toast('Perubahan dibatalkan.'); });
    $('s-root-add').addEventListener('click', function () {
      checkAndAddRoot('s-root-input', 's-root-error', function () { fill(); });
    });
    $('s-root-input').addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); $('s-root-add').click(); }
    });
    $('c-save').addEventListener('click', function () {
      var body = {};
      var a = $('c-ngrok').value.trim();
      var b = $('c-cf').value.trim();
      if (a) body.ngrok_authtoken = a;
      if (b) body.cloudflared_token = b;
      if (!a && !b) { showError('c-error', 'Tempel token yang ingin disimpan.'); return; }
      saveCreds(body, 'Token disimpan.');
    });
    $('c-clear-ngrok').addEventListener('click', function () { saveCreds({ ngrok_authtoken: '' }, 'Token ngrok dihapus.'); });
    $('c-clear-cf').addEventListener('click', function () { saveCreds({ cloudflared_token: '' }, 'Token Cloudflare dihapus.'); });
    $('c-rotate').addEventListener('click', rotate);

    document.addEventListener('visibilitychange', function () { if (!document.hidden) poll(); });
  }

  bind();
  refreshStatus().then(function () {
    selectTab(tabChosen ? tab : (setupComplete() ? 'dash' : 'setup'), false);
  }).catch(function (e) {
    selectTab('setup', false);
    toast(e.message, true);
  });
  setInterval(poll, 1500);
})();
