// 사용 한도 화면의 순수 로직(설정 검사, 안내 문구, 값 표시). 검사 규칙은 src-tauri/src/usage_limits.rs의 validate와 같아야 한다 —
// tests/fixtures/usageLimitRules.json을 양쪽 시험이 함께 쓴다.

const USAGE_LIMIT_KINDS = [
  { key: 'fiveHour', short: '5시간', label: '5시간 한도' },
  { key: 'sevenDay', short: '주간', label: '주간 한도' },
];
const DEFAULT_USAGE_SETTINGS = {
  fiveHour: { warnOn: false, warnAt: 80, pauseOn: false, pauseAt: 90 },
  sevenDay: { warnOn: false, warnAt: 80, pauseOn: false, pauseAt: 90 },
  graceMin: 5,
  autoResume: false,
};

/** @returns {{field: string, message: string}[]} 비어 있으면 저장해도 된다 */
function validateUsageSettings(settings) {
  const errors = [];
  const inRange = (v, max) => Number.isInteger(v) && v >= 1 && v <= max;
  for (const { key } of USAGE_LIMIT_KINDS) {
    const r = { ...DEFAULT_USAGE_SETTINGS[key], ...settings[key] };
    const warnOk = inRange(r.warnAt, 100), pauseOk = inRange(r.pauseAt, 100);
    if (!warnOk) errors.push({ field: `${key}.warnAt`, message: '1~100 사이의 정수를 입력하세요.' });
    if (!pauseOk) errors.push({ field: `${key}.pauseAt`, message: '1~100 사이의 정수를 입력하세요.' });
    if (warnOk && pauseOk && r.warnOn && r.pauseOn && r.warnAt >= r.pauseAt) {
      errors.push({ field: `${key}.warnAt`, message: `경고 기준은 정지 기준(${r.pauseAt}%)보다 낮아야 합니다` });
    }
  }
  if (!inRange(settings.graceMin ?? DEFAULT_USAGE_SETTINGS.graceMin, 60)) errors.push({ field: 'graceMin', message: '1~60 사이의 정수를 입력하세요.' });
  return errors;
}

/** 저장은 되지만 알려야 할 위험. 없으면 빈 문자열. */
function pauseThresholdCaution(pauseAt) {
  if (pauseAt === 100) return '⚠️ 한도가 다 찬 뒤에는 정리할 시간이 없어 작업이 중간에 끊길 수 있습니다. 작업 결과가 남지 않거나 이어서 하기 어려울 수 있습니다.';
  if (pauseAt > 95 && pauseAt < 100) return '⚠️ 정리할 시간이 부족해 작업 결과가 남지 않거나 이어서 하기 어려울 수 있습니다. 95% 이하를 권장합니다.';
  return '';
}

function pauseExplanation(graceMin, autoResume) {
  return [
    '새 작업 시작과 메시지 보내기를 막습니다.',
    '작업 중인 팀장과 팀원에게 하던 일을 정리하고 진행 상황을 남기라고 알립니다.',
    `${graceMin}분이 지나도 끝나지 않은 작업은 멈춥니다.`,
    autoResume
      ? '대화는 그대로 남습니다. 한도가 초기화되면 자동으로 이어서 합니다.'
      : '대화는 그대로 남습니다. 한도가 초기화되면 \'모두 이어하기\'로 다시 시작할 수 있습니다.',
  ];
}

function resetTimeText(resetsAt, now) {
  const at = new Date(resetsAt * 1000);
  const time = `${String(at.getHours()).padStart(2, '0')}:${String(at.getMinutes()).padStart(2, '0')}`;
  return at.toDateString() === new Date(now).toDateString() ? time : `${at.getMonth() + 1}월 ${at.getDate()}일 ${time}`;
}

/** 한도 하나를 화면에 어떻게 보일지. 값 없음, 오래됨, 초기화됨, 0%를 서로 다르게 보인다. */
function describeReading(reading, now, staleMs) {
  if (!reading) return { state: 'none', text: '확인 불가', title: '아직 받은 값이 없습니다. 앱에서 새로 띄운 세션이 응답하면 표시됩니다(구독 계정만).' };
  if (now >= reading.resetsAt * 1000) return { state: 'reset', text: '초기화됨', title: '초기화 시각이 지났습니다. 새 값은 다음 응답 때 표시됩니다.' };
  const used = `${Math.floor(reading.used)}%`; // 올림하면 아직 닿지 않은 기준에 닿은 것처럼 보인다
  const reset = resetTimeText(reading.resetsAt, now);
  const minutes = Math.max(0, Math.floor((now - reading.receivedAt) / 60000));
  if (Math.abs(now - reading.receivedAt) > staleMs) {
    const age = minutes >= 60 ? `${Math.floor(minutes / 60)}시간 전 값` : `${minutes}분 전 값`;
    return { state: 'stale', text: `${used} (${age})`, title: `${reset}에 초기화됩니다. 오래된 값이라 이것만으로 경고하거나 멈추지 않습니다.` };
  }
  return { state: 'ok', text: `${used} · ${reset}`, title: `${used} 사용했고 ${reset}에 초기화됩니다.` };
}

const limitLabel = kind => (USAGE_LIMIT_KINDS.find(k => k.key === kind) || { label: kind }).label;

function pauseSummary(pause, now, autoResume) {
  const names = pause.limits.map(l => `${limitLabel(l.kind)} ${l.threshold}%`).join(', ');
  const several = pause.limits.length > 1;
  const resets = several
    ? `${pause.limits.map(l => `${limitLabel(l.kind)}는 ${resetTimeText(l.resetsAt, now)}`).join(', ')}에 초기화됩니다. 모두 풀려야 다시 시작합니다.`
    : pause.limits.map(l => `${resetTimeText(l.resetsAt, now)}에 초기화됩니다.`).join('');
  const lines = [];
  if (pause.working) {
    const left = Math.ceil((pause.deadline - now) / 60000);
    lines.push(left > 0 ? `정리 중인 세션 ${pause.working}개. ${left}분 안에 끝나지 않으면 멈춥니다.` : `정리 시간이 지나 세션 ${pause.working}개를 멈추는 중입니다.`);
  }
  const done = [pause.finished && `정리를 마친 세션 ${pause.finished}개`, pause.stopped && `멈춘 세션 ${pause.stopped}개`].filter(Boolean);
  if (done.length) lines.push(`${done.join(', ')}.`);
  if (autoResume && !pause.working) lines.push('초기화되면 자동으로 이어서 합니다.');
  return {
    title: `⏸ ${names}에 도달해 일시정지했습니다. ${resets}`,
    detail: lines.join(' '),
    problem: pause.stopFailed.length ? `멈추지 못한 세션이 있습니다: ${pause.stopFailed.join(', ')}. 직접 확인해 주세요.` : '',
  };
}

function recoverySummary(recovery) {
  const problems = recovery.problems.map(p => `${p.label}: ${p.reason}`);
  if (recovery.running) return { title: `▶ 세션을 하나씩 이어하는 중입니다 (${recovery.done}/${recovery.total}).`, problems, canResume: false };
  if (recovery.waiting) return { title: `일시정지가 풀렸습니다. 멈췄거나 정리한 세션이 ${recovery.waiting}개 있습니다.`, problems, canResume: true };
  return { title: `이어하지 않은 세션이 ${problems.length}개 있습니다.`, problems, canResume: recovery.retryable > 0 };
}

function warningText(w, now) {
  return `⚠️ ${limitLabel(w.kind)}를 ${Math.floor(w.used)}% 사용했습니다(경고 기준 ${w.threshold}%). ${resetTimeText(w.resetsAt, now)}에 초기화됩니다.`;
}

const usageLimitsApi = { USAGE_LIMIT_KINDS, DEFAULT_USAGE_SETTINGS, validateUsageSettings, pauseThresholdCaution, pauseExplanation, resetTimeText, describeReading, pauseSummary, recoverySummary, warningText };
if (typeof module !== 'undefined' && module.exports) {
  module.exports = usageLimitsApi;
} else {
  window.usageLimits = usageLimitsApi;
}
