const test = require('node:test');
const assert = require('node:assert/strict');
const U = require('../renderer/lib/usageLimits');
const cases = require('./fixtures/usageLimitRules.json');

const NOW = new Date(2026, 11, 24, 14, 0).getTime();
const at = (h, m, day = 24) => new Date(2026, 11, day, h, m).getTime() / 1000;

for (const c of cases) {
  test(`설정 검사(Rust와 같은 규칙): ${c.name}`, () => assert.deepEqual(U.validateUsageSettings(c.settings), c.errors));
}

test('빈 칸과 소수는 저장하지 않는다', () => {
  for (const bad of [NaN, 80.5, '80', null]) assert.equal(U.validateUsageSettings({ fiveHour: { warnAt: bad } }).length, 1, String(bad));
});

test('정지 기준 안내는 96~99와 100에서만 나온다', () => {
  assert.equal(U.pauseThresholdCaution(95), '');
  for (const v of [96, 99]) assert.match(U.pauseThresholdCaution(v), /95% 이하를 권장합니다/);
  assert.match(U.pauseThresholdCaution(100), /한도가 다 찬 뒤에는/);
  assert.equal(U.pauseThresholdCaution(101), '');
});

test('설명은 정리 시간과 자동 이어하기에 맞춰 바뀐다', () => {
  const [, , third, fourth] = U.pauseExplanation(7, false);
  assert.equal(third, '7분이 지나도 끝나지 않은 작업은 멈춥니다.');
  assert.match(fourth, /'모두 이어하기'로 다시 시작/);
  assert.match(U.pauseExplanation(7, true)[3], /자동으로 이어서 합니다/);
});

test('값 없음, 0%, 오래된 값, 초기화된 창을 구분한다', () => {
  const d = (used, resetsAt, ageMin) => U.describeReading({ used, resetsAt, receivedAt: NOW - ageMin * 60000 }, NOW, 600000);
  assert.deepEqual([U.describeReading(null, NOW, 600000).text, d(0, at(14, 50), 1).text], ['확인 불가', '0% · 14:50']);
  assert.equal(d(89.9, at(14, 50), 1).text, '89% · 14:50', '기준에 닿기 전에 닿은 것처럼 보이지 않는다');
  assert.equal(d(26, at(14, 50), 12).text, '26% (12분 전 값)');
  assert.equal(d(26, at(9, 0, 26), 130).text, '26% (2시간 전 값)');
  assert.equal(d(26, at(9, 0, 26), 0).text, '26% · 12월 26일 09:00');
  assert.equal(d(26, at(13, 59), 1).state, 'reset');
});

test('일시정지 표시줄 문구', () => {
  const five = { kind: 'fiveHour', threshold: 90, used: 91, resetsAt: at(14, 50) };
  const base = { limits: [five], working: 0, stopped: 0, finished: 0, deadline: null, stopFailed: [] };
  assert.equal(U.pauseSummary(base, NOW, false).title, '⏸ 5시간 한도 90%에 도달해 일시정지했습니다. 14:50에 초기화됩니다.');
  const both = U.pauseSummary({ ...base, limits: [five, { ...five, kind: 'sevenDay', threshold: 95, resetsAt: at(9, 0, 26) }] }, NOW, false);
  assert.match(both.title, /5시간 한도 90%, 주간 한도 95%.*모두 풀려야/);
  const busy = U.pauseSummary({ ...base, working: 2, finished: 1, deadline: NOW + 170000 }, NOW, true);
  assert.equal(busy.detail, '정리 중인 세션 2개. 3분 안에 끝나지 않으면 멈춥니다. 정리를 마친 세션 1개.');
  assert.match(U.pauseSummary({ ...base, stopFailed: ['결제'] }, NOW, false).problem, /멈추지 못한 세션.*결제/);
});

test('이어하기 안내는 진행 중, 대기, 실패를 구분한다', () => {
  const r = { running: false, total: 3, waiting: 3, done: 0, problems: [] };
  assert.ok(U.recoverySummary(r).canResume);
  assert.match(U.recoverySummary({ ...r, running: true, done: 1 }).title, /1\/3/);
  assert.deepEqual(U.recoverySummary({ ...r, waiting: 0, problems: [{ label: 'a', reason: '직접 종료함' }] }).problems, ['a: 직접 종료함']);
});

test("'다시 시도'는 다시 시도할 수 있는 세션이 있을 때만 보인다", () => {
  const r = { running: false, total: 2, waiting: 0, done: 0, problems: [{ label: 'a', reason: '직접 종료함' }, { label: 'b', reason: '답을 기다림' }] };
  assert.equal(U.recoverySummary({ ...r, retryable: 1 }).canResume, true);
  assert.equal(U.recoverySummary({ ...r, retryable: 0 }).canResume, false);
});
