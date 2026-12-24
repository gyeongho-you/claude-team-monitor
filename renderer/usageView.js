// 사용 한도 화면 — 헤더의 작은 사용률, 일시정지·경고 표시줄, 앱 설정의 "사용 한도". 판단은 Rust(usage_guard.rs)가 하고 여기서는 보여 주기만 한다.
// 세션 이름 같은 외부 값이 들어가므로 innerHTML 없이 textContent로만 만든다.
(function () {
  const U = window.usageLimits;
  const meterEl = document.getElementById('usage-meter');
  const bannerEl = document.getElementById('usage-banner');
  const statusEl = document.getElementById('usage-settings-status');
  const formEl = document.getElementById('usage-settings');
  let lastBanner = '';

  function el(tag, props, children) {
    const node = Object.assign(document.createElement(tag), props);
    for (const c of children || []) if (c) node.append(c);
    return node;
  }

  // ---- 헤더와 표시줄 ----

  function renderMeter(s) {
    meterEl.replaceChildren(...U.USAGE_LIMIT_KINDS.map(({ key, short, label }) => {
      const d = U.describeReading(s[key], s.now, s.staleMs);
      const rule = s.settings[key];
      const live = d.state === 'ok';
      const level = live && rule.pauseOn && s[key].used >= rule.pauseAt ? ' over' : live && rule.warnOn && s[key].used >= rule.warnAt ? ' near' : '';
      return el('span', { className: `usage-item ${d.state}${level}`, title: `${label}: ${d.title}` }, [el('b', { textContent: short }), ` ${d.text}`]);
    }));
  }

  function button(text, title, action, primary) {
    const b = el('button', { textContent: text, title, className: primary ? '' : 'usage-secondary' });
    b.addEventListener('click', async () => {
      b.disabled = true;
      try { await action(); } catch (err) { console.error('사용 한도 처리 실패:', err); }
      lastBanner = '';
      await refresh();
    });
    return b;
  }

  function card(kind, title, lines, buttons) {
    return el('div', { className: `usage-card ${kind}` }, [
      el('div', { className: 'usage-card-text' }, [el('strong', { textContent: title }), ...lines.filter(Boolean).map(t => el('div', { textContent: t }))]),
      el('div', { className: 'usage-card-actions' }, buttons),
    ]);
  }

  function renderBanner(s) {
    const pause = s.pause && U.pauseSummary(s.pause, s.now, s.settings.autoResume);
    const recovery = s.recovery && U.recoverySummary(s.recovery);
    const warnings = s.warnings.map(w => ({ kind: w.kind, text: U.warningText(w, s.now) }));
    // 달라졌을 때만 다시 그린다(3초마다 바꾸면 화면 읽기 프로그램이 되풀이해 읽고, 누르려던 버튼이 사라진다).
    const now = JSON.stringify([pause, recovery, warnings]);
    if (now === lastBanner) return;
    lastBanner = now;
    const cards = [];
    if (pause) {
      cards.push(card('paused', pause.title, [pause.detail, pause.problem && `⚠️ ${pause.problem}`], [
        button('모두 이어하기', '지금 해제하고, 멈췄거나 정리시킨 세션을 하나씩 다시 시작합니다. 초기화 전에 누르면 이 한도가 다음에 초기화될 때까지 다시 멈추지 않습니다.', () => window.api.resumeUsageSessions(), true),
        button('지금 해제', '막힌 것만 풉니다. 멈춘 세션은 그대로 둡니다. 이 한도가 다음에 초기화될 때까지 다시 멈추지 않습니다.', () => window.api.releaseUsagePause()),
      ]));
    }
    if (recovery) {
      cards.push(card('recovery', recovery.title, recovery.problems, [
        recovery.canResume && button(s.recovery.waiting ? '모두 이어하기' : '다시 시도', '멈췄거나 정리시킨 세션을 하나씩 다시 시작합니다. 직접 종료하거나 삭제한 세션은 건드리지 않습니다.', () => window.api.resumeUsageSessions(), true),
        !s.recovery.running && button('닫기', '이어하지 않고 이 안내를 닫습니다. 멈춘 팀원은 소속 팀장에게 알립니다. 나중에 메시지를 보내면 이전 대화로 이어집니다.', () => window.api.dismissUsageRecovery()),
      ]));
    }
    for (const w of warnings) cards.push(card('warning', w.text, [], [button('닫기', '이 한도가 초기화될 때까지 다시 알리지 않습니다', () => window.api.dismissUsageWarning(w.kind))]));
    bannerEl.replaceChildren(...cards);
  }

  async function refresh() {
    try {
      const s = await window.api.getUsageStatus();
      if (!s || !s.settings) return;
      renderMeter(s);
      renderBanner(s);
    } catch (err) {
      console.error('사용 한도 상태를 읽지 못했습니다:', err);
    }
  }

  window.refreshUsage = refresh; // 화면 점검(tests/e2e)이 3초를 기다리지 않고 부른다

  meterEl.addEventListener('click', () => {
    document.querySelector('.tab-btn[data-tab="app-settings"]').click();
    showSettingsSection('usage');
  });

  // ---- 설정 ----

  const field = name => formEl.querySelector(`[data-usage-field="${name}"]`);
  const number = name => { const v = field(name).value.trim(); return v === '' ? NaN : Number(v); };

  function readForm() {
    const rule = key => ({ warnOn: field(`${key}.warnOn`).checked, warnAt: number(`${key}.warnAt`), pauseOn: field(`${key}.pauseOn`).checked, pauseAt: number(`${key}.pauseAt`) });
    return { fiveHour: rule('fiveHour'), sevenDay: rule('sevenDay'), graceMin: number('graceMin'), autoResume: field('autoResume').checked };
  }

  function fillForm(s) {
    for (const { key } of U.USAGE_LIMIT_KINDS) {
      for (const on of ['warnOn', 'pauseOn']) field(`${key}.${on}`).checked = s[key][on];
      for (const at of ['warnAt', 'pauseAt']) field(`${key}.${at}`).value = s[key][at];
    }
    field('graceMin').value = s.graceMin;
    field('autoResume').checked = s.autoResume;
    showNotes(s, []);
  }

  /** 입력 칸 아래 안내(저장을 막는 이유, 저장은 되지만 위험한 값)와 설명 문장을 지금 입력에 맞춘다. */
  function showNotes(s, errors) {
    formEl.querySelectorAll('[data-usage-note]').forEach(note => {
      const name = note.dataset.usageNote;
      const error = errors.find(e => e.field === name);
      const [key, part] = name.split('.');
      note.textContent = error ? error.message : part === 'pauseAt' ? U.pauseThresholdCaution(s[key].pauseAt) : '';
      note.classList.toggle('error', !!error);
      field(name).setAttribute('aria-invalid', error ? 'true' : 'false');
    });
    const grace = Number.isInteger(s.graceMin) && s.graceMin > 0 ? s.graceMin : U.DEFAULT_USAGE_SETTINGS.graceMin;
    formEl.querySelectorAll('[data-usage-explain]').forEach(ol => ol.replaceChildren(...U.pauseExplanation(grace, s.autoResume).map(t => el('li', { textContent: t }))));
  }

  let saveSeq = 0;
  async function save() {
    const s = readForm();
    const errors = U.validateUsageSettings(s);
    showNotes(s, errors);
    const seq = ++saveSeq;
    if (errors.length) { statusEl.textContent = '저장하지 않았습니다. 표시된 칸을 고쳐 주세요.'; return; }
    try {
      const r = await window.api.saveUsageSettings(s);
      if (seq !== saveSeq) return; // 그 사이 또 바꿨다
      if (!r.ok) {
        showNotes(s, r.errors);
        statusEl.textContent = r.error || '저장하지 않았습니다. 표시된 칸을 고쳐 주세요.';
        return;
      }
      statusEl.textContent = '저장됨';
      setTimeout(() => { if (seq === saveSeq) statusEl.textContent = ''; }, 1500);
      await refresh();
    } catch (err) {
      if (seq === saveSeq) statusEl.textContent = `저장 실패: ${err.message || err}`;
    }
  }

  async function loadForm() {
    try {
      const s = await window.api.getUsageStatus();
      if (!s || !s.settings) return;
      saveSeq++;
      fillForm(s.settings);
      statusEl.textContent = '';
    } catch (err) {
      statusEl.textContent = `설정을 불러오지 못했습니다: ${err.message || err}`;
    }
  }

  formEl.addEventListener('change', save);
  document.querySelector('.tab-btn[data-tab="app-settings"]').addEventListener('click', loadForm);
  loadForm();
  refresh();
  setInterval(refresh, 3000);
})();
