// 키보드 입력 진단 기록: "어느 순간부터 앱의 모든 입력칸에 글자가 안 쳐진다"는 증상의 계기를 잡기 위한 것.
// 어떤 키를 눌렀는지와 입력한 글자는 남기지 않는다 — 시각, 대상 요소 이름, 횟수만 남긴다.
(() => {
  const describe = el => {
    if (!el || !el.tagName) return '-';
    const cls = typeof el.className === 'string' && el.className.trim() ? '.' + el.className.trim().split(/\s+/)[0] : '';
    return el.tagName.toLowerCase() + (el.id ? `#${el.id}` : cls) + (el.dataset && el.dataset.js ? '[js]' : '');
  };
  const isField = el => !!(el && el.closest && el.closest('input, textarea, select, [contenteditable="true"]'));
  const queue = [];
  let keys = 0, inputs = 0, lastKeyAt = 0;
  const stamp = () => {
    const d = new Date(), p = (n, w = 2) => String(n).padStart(w, '0');
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
  };
  const log = text => { queue.push(`${stamp()} ${text}`); if (queue.length > 500) queue.shift(); };
  const sinceKey = () => (lastKeyAt ? `${Math.round((Date.now() - lastKeyAt) / 1000)}초 전` : '없음');
  const on = (target, type, fn) => target.addEventListener(type, fn, true);

  on(window, 'keydown', e => {
    // 10초 넘게 쉬었다가 다시 온 키만 바로 남기고, 나머지는 30초 요약에 횟수로 센다
    if (Date.now() - lastKeyAt > 10000) log(`키 도착 ${describe(e.target)}`);
    lastKeyAt = Date.now(); keys++;
  });
  on(document, 'input', () => { inputs++; });
  on(document, 'compositionstart', e => log(`한글 조합 시작 ${describe(e.target)}`));
  on(document, 'compositionend', e => log(`한글 조합 끝 ${describe(e.target)}`));
  // 입력칸·프레임을 눌렀을 때: 이 줄 뒤에 "키 도착"이 없으면 키가 화면까지 오지 않은 것이다
  on(document, 'mousedown', e => { if (isField(e.target)) log(`입력칸 클릭 ${describe(e.target)} (마지막 키 ${sinceKey()})`); });
  on(document, 'focusin', e => log(`포커스 ${describe(e.target)}`));
  window.addEventListener('focus', () => log(`창 활성 (요소 ${describe(document.activeElement)})`));
  // 프레임(그래픽) 안으로 들어가면 바깥 화면은 blur가 되고 activeElement가 그 iframe이 된다
  window.addEventListener('blur', () => log(`창/화면 포커스 나감 (요소 ${describe(document.activeElement)})`));
  document.addEventListener('visibilitychange', () => log(`화면 ${document.visibilityState}`));

  for (const name of ['confirm', 'alert']) {
    const original = window[name].bind(window);
    window[name] = (...args) => {
      log(`${name} 창 열림`);
      try { return original(...args); } finally { log(`${name} 창 닫힘 (요소 ${describe(document.activeElement)})`); }
    };
  }

  const framesIn = n => (n.nodeType !== 1 ? [] : n.tagName === 'IFRAME' ? [n] : [...n.querySelectorAll('iframe')]);
  new MutationObserver(records => {
    for (const r of records) {
      for (const n of r.removedNodes) for (const f of framesIn(n)) log(`프레임 삭제 ${describe(f)}`);
      for (const n of r.addedNodes) for (const f of framesIn(n)) log(`프레임 생성 ${describe(f)}`);
    }
  }).observe(document.documentElement, { childList: true, subtree: true });

  const flush = () => {
    if (!queue.length || !window.api || !window.api.appendInputDiag) return;
    window.api.appendInputDiag(queue.splice(0)).catch(() => {});
  };
  setInterval(flush, 3000);
  setInterval(() => { if (keys || inputs) log(`30초 요약 키 ${keys} · 글자 입력 ${inputs}`); keys = 0; inputs = 0; }, 30000);
  log('앱 화면 시작');
})();
