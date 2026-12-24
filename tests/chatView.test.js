const test = require('node:test');
const assert = require('node:assert');
const { isStaleChatResult, keepsPreviousView, previousSessionLabel, prependOlderPage, unchangedEnds } = require('../renderer/lib/chatView');

test('늦게 온 현재 대화 응답은 다른 팀장이나 이전 대화 화면을 덮지 않는다', () => {
  const fresh = { seq: 3, currentSeq: 3, leadId: 'a', selectedLeadId: 'a', viewingPrevious: false };
  assert.equal(isStaleChatResult(fresh), false);
  assert.equal(isStaleChatResult({ ...fresh, currentSeq: 4 }), true);
  // 화면 갱신을 건너뛴 채 선택만 바뀌면 번호는 그대로다 — 팀장 id로도 확인해야 한다
  assert.equal(isStaleChatResult({ ...fresh, selectedLeadId: 'b' }), true);
  assert.equal(isStaleChatResult({ ...fresh, viewingPrevious: true }), true);
});

test('이전 대화 보기는 같은 팀장인 동안만 유지된다', () => {
  const view = { leadId: 'old', internalId: 'i1' };
  assert.equal(keepsPreviousView(view, 'new', { internalId: 'i1' }), true, '짧은 id만 바뀐 같은 팀장');
  assert.equal(keepsPreviousView(view, 'b', { internalId: 'i2' }), false);
  assert.equal(keepsPreviousView(view, 'old', undefined), true, '목록에서 잠깐 빠졌을 뿐');
  assert.equal(keepsPreviousView(view, null, undefined), false);
});

test('시크릿 대화는 제목 대신 자물쇠를 보인다', () => {
  const at = new Date(2026, 0, 2, 3, 4).getTime();
  assert.equal(previousSessionLabel({ startedAt: at, lastAt: at, title: '결제 수정', secret: false }), '2026-01-02 03:04 ~ 2026-01-02 03:04 · 결제 수정');
  const hidden = previousSessionLabel({ startedAt: at, title: '결제 수정', secret: true });
  assert.ok(hidden.includes('🔒') && !hidden.includes('결제'));
  assert.ok(previousSessionLabel({ secret: false }).includes('제목 없음'));
});

test('앞 쪽은 빈틈 없이 이어질 때만 붙는다', () => {
  const shown = { entries: ['c', 'd'], start: 2 };
  assert.deepEqual(prependOlderPage(shown, { entries: ['a', 'b'], start: 0 }), { entries: ['a', 'b', 'c', 'd'], start: 0 });
  assert.equal(prependOlderPage({ entries: ['a', 'b', 'c', 'd'], start: 0 }, { entries: ['a', 'b'], start: 0 }), null, '두 번 눌러 겹친 응답');
});

test('바뀐 조각만 골라낸다', () => {
  assert.deepEqual(unchangedEnds(['a', 'b', 'c'], ['a', 'b', 'c']), { keepStart: 3, keepEnd: 0 });
  assert.deepEqual(unchangedEnds(['a', 'b', '작업 중'], ['a', 'b+', '작업 중']), { keepStart: 1, keepEnd: 1 }, '답이 이어지는 턴');
  assert.deepEqual(unchangedEnds(['a', '작업 중'], ['a', 'b', '작업 중']), { keepStart: 1, keepEnd: 1 }, '새 턴');
  assert.deepEqual(unchangedEnds(['더 보기', 'c'], ['a', 'b', 'c']), { keepStart: 0, keepEnd: 1 }, '앞에 붙은 이전 내용');
  assert.deepEqual(unchangedEnds(['x', 'x'], ['x']), { keepStart: 1, keepEnd: 0 }, '같은 조각을 두 번 세지 않는다');
  assert.deepEqual(unchangedEnds([], ['a']), { keepStart: 0, keepEnd: 0 });
});
