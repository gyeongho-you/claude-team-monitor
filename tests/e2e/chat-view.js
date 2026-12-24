// 대화창 화면 점검 — renderer/를 실제 브라우저 엔진(Edge·Chrome 등)에 가짜 백엔드로 띄워 CDP로 확인한다. 앱도 claude도 띄우지 않는다.
// 배치 계산이 있어야 드러나는 문제(스크롤 위치, hidden을 덮는 CSS)라 node:test로는 볼 수 없다.
//
// 쓰는 법:   npm run test:e2e:chat
//   CTM_BROWSER=<브라우저 exe>   기본: 설치된 Edge
//   CTM_RENDERER=<폴더>          기본: 이 저장소의 renderer/
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');

const ROOT = path.resolve(process.env.CTM_RENDERER || path.join(__dirname, '..', '..', 'renderer'));
const BROWSER = process.env.CTM_BROWSER || [process.env['ProgramFiles(x86)'], process.env.ProgramFiles].filter(Boolean)
  .map(d => path.join(d, 'Microsoft', 'Edge', 'Application', 'msedge.exe')).find(p => fs.existsSync(p));
const sleep = ms => new Promise(r => setTimeout(r, ms));
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };

// 화면 안에서 실행된다: 130턴짜리 이전 대화가 있는 팀장 하나. 답 길이를 들쭉날쭉하게 해서 추정 높이와 실제 높이가 다르게 한다.
function fakeBackend() {
  const turns = Array.from({ length: 130 }, (_, i) => ({ time: '', prompt: `질문 ${i + 1}번`, answer: Array.from({ length: 1 + (i * 7) % 40 }, (_, k) => `답 ${i + 1}의 ${k + 1}째 줄`).join('\n') }));
  window.live = turns.slice(0, 60).map(t => ({ ...t }));
  const row = { id: 'lead-old', internalId: 'int-1', sessionId: 's-now', isLead: true, label: '시험', projectName: 'p', cwd: 'C:/p', kind: 'background', status: 'idle', startedAt: 1, offline: false, previousSessionCount: 1 };
  const known = {
    onAgentsUpdate: cb => { window.pushRows = () => cb({ rows: [{ ...row }], requests: [], stallAlerts: [], unapprovedDirs: [] }); },
    getLeadTranscript: async () => window.live.map(t => ({ ...t })),
    getPreviousSessions: async () => [{ sessionId: 's-old', secret: false, title: '옛 대화' }],
    getPreviousTranscript: async (_lead, _session, before) => { const end = before ?? turns.length; const start = Math.max(0, end - 50); return { entries: turns.slice(start, end), start, total: turns.length }; },
    restartLead: async () => ({ id: 'lead-new' }),
  };
  // 머리줄 점검용: 화면이 받을 사용률과 가장 긴 버전 글자
  window.usage = { fiveHour: null, sevenDay: null };
  known.getUsageStatus = async () => ({ now: Date.now(), staleMs: 600000, warnings: [], pause: null, recovery: null, settings: { fiveHour: {}, sevenDay: {} }, ...window.usage });
  known.getAppVersion = async () => '0.2.10';
  known.getBuildTime = async () => new Date(2026, 11, 24, 22, 48).getTime() / 1000;
  window.headerProblems = () => { // 머리줄 글자·버튼의 실제 좌표로 겹침, 넘침, 쪼개진 탭을 찾는다
    const items = ['header h1', ...[...document.querySelectorAll('.tab-btn')].map((_, i) => `.tab-btn:nth-child(${i + 1})`), '.usage-item:nth-child(1)', '.usage-item:nth-child(2)', '#help-btn', '#theme-toggle-btn', '#version-btn', '#last-updated'];
    const boxes = items.map(sel => { const e = document.querySelector(sel); const r = document.createRange(); r.selectNodeContents(e); const a = r.getBoundingClientRect(), b = e.getBoundingClientRect(); return { sel, l: Math.min(a.left, b.left), r: Math.max(a.right, b.right), t: Math.min(a.top, b.top), b: Math.max(a.bottom, b.bottom) }; });
    const out = [], header = document.querySelector('header').getBoundingClientRect();
    boxes.forEach((x, i) => {
      if (x.r - x.l < 1) out.push(`${x.sel} 안 보임`);
      if (x.l < 0 || x.r > document.documentElement.clientWidth || x.t < header.top || x.b > header.bottom + 1) out.push(`${x.sel} 머리줄 밖`);
      for (const y of boxes.slice(i + 1)) if (x.l < y.r - 0.5 && y.l < x.r - 0.5 && x.t < y.b - 0.5 && y.t < x.b - 0.5) out.push(`${x.sel} ↔ ${y.sel}`);
    });
    document.querySelectorAll('.tab-btn').forEach(e => { if (e.offsetHeight > 36) out.push(`탭 "${e.textContent}" 여러 줄`); });
    return out;
  };
  window.api = new Proxy(known, { get: (t, k) => t[k] || (async () => []) });
  window.turnY = n => { // n번 턴의 화면 위치(안 보이는 곳이면 음수이거나 아주 크다)
    const box = document.getElementById('chat-transcript');
    const el = [...box.querySelectorAll('.chat-turn')].find(e => e.textContent.includes(`질문 ${n}번`));
    return Math.round(el.getBoundingClientRect().top - box.getBoundingClientRect().top);
  };
  window.topTurn = () => {
    const box = document.getElementById('chat-transcript'); const top = box.getBoundingClientRect().top;
    const el = [...box.querySelectorAll('.chat-turn')].find(e => e.getBoundingClientRect().bottom > top);
    return el && { turn: Number(el.textContent.match(/질문 (\d+)번/)[1]), y: Math.round(el.getBoundingClientRect().top - top) };
  };
}

async function main() {
  if (!BROWSER) { console.error('브라우저를 찾지 못했습니다. CTM_BROWSER로 알려 주세요.'); return 2; }
  const server = http.createServer((req, res) => {
    const file = path.join(ROOT, decodeURIComponent(new URL(req.url, 'http://x').pathname));
    if (!file.startsWith(ROOT + path.sep) || !fs.existsSync(file)) { res.writeHead(404).end(); return; }
    res.writeHead(200, { 'Content-Type': TYPES[path.extname(file)] || 'application/octet-stream' }).end(fs.readFileSync(file));
  });
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'ctm-chat-e2e-'));
  const browser = spawn(BROWSER, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--window-size=1400,900', 'about:blank'], { stdio: 'ignore' });
  let failed = 0;
  const check = (name, ok, detail) => { if (!ok) failed++; console.log(`  ${ok ? '✓' : '✗'} ${name}${detail ? ' — ' + detail : ''}`); };
  try {
    const portFile = path.join(profile, 'DevToolsActivePort');
    for (let i = 0; i < 100 && !fs.existsSync(portFile); i++) await sleep(100);
    await sleep(200);
    const port = fs.readFileSync(portFile, 'utf8').split('\n')[0].trim();
    const page = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find(t => t.type === 'page');
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
    let id = 0; const waiting = new Map();
    ws.onmessage = e => { const m = JSON.parse(e.data); if (waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } };
    const send = (method, params = {}) => new Promise(r => { waiting.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
    const run = async expression => {
      const { result } = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
      return result.result.value;
    };
    await send('Page.enable');
    await send('Page.addScriptToEvaluateOnNewDocument', { source: `(${fakeBackend})()` });
    await send('Page.navigate', { url: `http://127.0.0.1:${server.address().port}/index.html` });
    await sleep(1500);
    await run('window.pushRows()'); await sleep(300);
    await run(`document.querySelector('[data-lead="lead-old"]').click()`); await sleep(300);

    await run(`document.getElementById('version-btn').classList.add('has-update')`);
    for (const width of [900, 950, 1000, 1050, 1121, 1280, 1361, 1500]) {
      await send('Emulation.setDeviceMetricsOverride', { width, height: 560, deviceScaleFactor: 1, mobile: false });
      const found = [];
      const values = { '25분 전 값': 'v(82, 3000, 25)', '100% 오래됨': 'v(100, 4e5, 23 * 60)', '100%와 날짜': 'v(100, 4e5, 0)', '확인 불가': 'null', '초기화됨': 'v(50, -5, 1)' };
      for (const [name, value] of Object.entries(values)) {
        const text = await run(`(async () => { const v = (used, s, min) => ({ used, resetsAt: Math.floor(Date.now() / 1000) + s, receivedAt: Date.now() - min * 60000 }); const x = ${value}; window.usage = { fiveHour: x, sevenDay: x }; await window.refreshUsage(); return document.getElementById('usage-meter').innerText; })()`);
        for (const p of await run('headerProblems()')) found.push(`${name}: ${p}`);
        if (!text.includes('5시간') || !text.includes('주간')) found.push(`${name}: 값이 안 보임`);
      }
      check(`머리줄 ${width}px: 사용률이 버튼·탭과 겹치지 않고 탭 이름이 한 줄이다`, !found.length, found.join(' / '));
    }
    await send('Emulation.clearDeviceMetricsOverride');

    const findBar = () => run(`getComputedStyle(document.getElementById('chat-find-bar')).display`);
    check('찾기 바는 열기 전에는 안 보인다', await findBar() === 'none');
    await run('openChatFindBar()');
    check('찾기 바를 열면 보인다', await findBar() === 'flex');
    await run('closeChatFindBar()');

    // 현재 대화: 답이 이어지거나 새 턴이 와도 읽던 자리에 있고, 맨 아래로 내리면 따라간다
    const chat = `document.getElementById('chat-transcript')`;
    const grow = async () => { await run(`window.live[window.live.length - 1].answer += '\\n이어지는 줄'.repeat(4); renderChat()`); await sleep(200); };
    const gap = () => run(`Math.round(${chat}.scrollHeight - ${chat}.scrollTop - ${chat}.clientHeight)`);
    for (const steps of [2, 8, 30]) {
      await run(`${chat}.scrollTop = 1e9`); await sleep(300);
      for (let i = 0; i < steps; i++) { await run(`${chat}.scrollTop -= 250`); await sleep(20); }
      await sleep(200);
      const before = await run('topTurn()');
      for (let i = 0; i < 3; i++) await grow();
      await run(`window.live.push({ time: '', prompt: '새 메시지', answer: '짧은 답' }); renderChat()`); await sleep(300);
      const after = await run(`turnY(${before.turn})`);
      check(`${before.turn}번 턴을 읽는 중에 답이 이어지고 새 턴이 와도 그 자리에 있다`, Math.abs(after - before.y) <= 2, JSON.stringify({ before, after }));
      await run('window.live.pop(); renderChat()'); await sleep(200);
    }
    await run(`${chat}.scrollTop = 0`); await sleep(300);
    await run(`${chat}.scrollTop = 1e9`); await sleep(300);
    const gaps = [await gap()];
    for (let i = 0; i < 3; i++) { await grow(); gaps.push(await gap()); }
    check('맨 위에서 한 번에 맨 아래로 내려도 새 내용을 따라간다', gaps.every(g => g < 2), gaps.join(', '));

    const up = await run(`(async () => { renderChat(); scrollChatToBottom(); await new Promise(r => setTimeout(r, 30)); ${chat}.scrollTop -= 300; await new Promise(r => setTimeout(r, 400)); return ${chat}.scrollHeight - ${chat}.scrollTop - ${chat}.clientHeight; })()`);
    check('맨 아래로 맞추는 도중 위로 올리면 끌어내리지 않는다', up > 200, `바닥과의 거리 ${Math.round(up)}`);

    await run(`document.getElementById('chat-view-previous-btn').click()`); await sleep(800);
    for (const expected of [81, 31]) {
      await run(`document.getElementById('chat-transcript').scrollTop = 0`); await sleep(400);
      const before = await run('topTurn()');
      await run(`document.querySelector('[data-load-older]').click()`); await sleep(100);
      const soon = await run(`turnY(${expected})`); await sleep(1500);
      const after = await run(`turnY(${expected})`);
      const same = y => Math.abs(y - before.y) <= 2;
      check(`${expected}번 턴에서 "이전 내용 더 보기"를 눌러도 그 자리에 있다`, before.turn === expected && same(soon) && same(after), JSON.stringify({ before, soon, after }));
    }
    // 맞추는 중에 사용자가 움직이면 되돌리지 않는다
    await run(`selectLead('lead-old', { previous: true })`); await sleep(800);
    await run(`document.getElementById('chat-transcript').scrollTop = 0`); await sleep(300);
    const moved = await run(`(async () => { document.querySelector('[data-load-older]').click(); await new Promise(r => setTimeout(r, 40)); const b = document.getElementById('chat-transcript'); b.dispatchEvent(new WheelEvent('wheel', { bubbles: true })); b.scrollTop = 0; await new Promise(r => setTimeout(r, 600)); return b.scrollTop; })()`);
    check('맞추는 도중 사용자가 스크롤하면 그대로 둔다', moved < 5, `scrollTop ${moved}`);

    await run(`document.getElementById('restart-confirm-btn').click()`); await sleep(500);
    const afterRestart = await run(`({ id: selectedLeadId, hidden: document.getElementById('chat-view-switch').hidden })`);
    check('재시작 직후 보드가 갱신되기 전에도 "이전 대화" 버튼이 있다', afterRestart.id === 'lead-new' && !afterRestart.hidden, JSON.stringify(afterRestart));
    await send('Browser.close');
  } finally {
    await sleep(300);
    browser.kill();
    server.close();
    for (let i = 0; i < 10; i++) { try { fs.rmSync(profile, { recursive: true, force: true }); break; } catch { await sleep(300); } }
  }
  return failed ? 1 : 0;
}

main().then(code => process.exit(code), err => { console.error(err); process.exit(1); });
