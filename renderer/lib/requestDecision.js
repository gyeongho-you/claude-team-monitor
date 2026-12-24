// 승인/거부 결과를 사용자에게 어떻게 알릴지 정하는 순수 로직. "승인 자체가 안 됨"(요청이 남아 있어 다시 누를 수 있다)과
// "결정은 됐지만 팀장에게 전달만 실패"를 구분한다. renderer.js와 테스트에서 함께 쓴다.

const NEEDS_TRUST_TEXT = '이 폴더는 Claude 신뢰 확인(최초 1회)이 필요합니다 — 화면의 "최초 실행 승인이 안 된 디렉토리"에서 "터미널에서 승인하기"를 눌러 주세요.';

/**
 * @param {{decided: boolean, delivered: boolean, held?: boolean, needsTrust?: boolean, error?: string}|null|undefined} result
 * @param {'approve'|'deny'} action
 * @returns {{kind: 'undecided'|'undelivered'|'held'|'needs-trust', text: string}|null} 알릴 것이 없으면 null
 */
function describeDecision(result, action) {
  const verb = action === 'deny' ? '거부' : '승인';
  if (!result || !result.decided) {
    return { kind: 'undecided', text: `${verb}되지 않았습니다 — ${(result && result.error) || '요청을 처리하지 못했습니다.'}` };
  }
  const trust = result.needsTrust ? ` 또한 ${NEEDS_TRUST_TEXT}` : '';
  if (result.held) {
    return { kind: 'held', text: `${verb}했습니다. 사용 한도로 일시정지 중이라, 풀리면 팀장에게 전달합니다.${trust}` };
  }
  if (!result.delivered) {
    return { kind: 'undelivered', text: `${verb} 결과는 저장됐지만 팀장에게 알리지 못했습니다. 팀장이 아직 모를 수 있으니 대화창에서 직접 알려 주세요.${trust}` };
  }
  if (result.needsTrust) {
    return { kind: 'needs-trust', text: `승인했습니다. 다만 ${NEEDS_TRUST_TEXT} 팀장에게도 이 사실을 알렸습니다.` };
  }
  return null;
}

if (typeof module !== 'undefined' && module.exports) {
  module.exports = { describeDecision };
} else {
  Object.assign(typeof window !== 'undefined' ? window : globalThis, { describeDecision });
}
