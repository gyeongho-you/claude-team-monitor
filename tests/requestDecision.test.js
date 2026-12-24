const test = require('node:test');
const assert = require('node:assert');
const { describeDecision } = require('../renderer/lib/requestDecision');

test('승인 자체가 안 된 것과 전달만 실패한 것을 구분한다', () => {
  const undecided = describeDecision({ decided: false, delivered: false, error: '승인을 저장하지 못했습니다' }, 'approve');
  assert.equal(undecided.kind, 'undecided');
  assert.ok(undecided.text.includes('승인되지 않았습니다') && undecided.text.includes('저장하지 못했습니다'));
  const undelivered = describeDecision({ decided: true, delivered: false }, 'approve');
  assert.equal(undelivered.kind, 'undelivered');
  assert.ok(undelivered.text.includes('저장됐지만'));
  assert.equal(describeDecision({ decided: true, delivered: true }, 'approve'), null);
  assert.ok(describeDecision(null, 'deny').text.startsWith('거부되지'));
});

test('일시정지 중 보류된 결정은 실패가 아니라 나중에 전달된다고 알린다', () => {
  const held = describeDecision({ decided: true, delivered: false, held: true, needsTrust: true }, 'approve');
  assert.equal(held.kind, 'held');
  assert.ok(held.text.startsWith('승인했습니다') && held.text.includes('풀리면') && held.text.includes('신뢰 확인'));
});

test('폴더 신뢰 확인 안내는 전달에 실패했을 때도 빠지지 않는다', () => {
  assert.equal(describeDecision({ decided: true, delivered: true, needsTrust: true }, 'approve').kind, 'needs-trust');
  assert.ok(describeDecision({ decided: true, delivered: false, needsTrust: true }, 'approve').text.includes('신뢰 확인'));
});
