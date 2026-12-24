// 대화창이 "현재 대화"와 "이전 대화(읽기 전용)" 중 무엇을 보여 주는지에 관한 순수 로직.
// DOM을 다루지 않아 renderer.js와 테스트(node:test)에서 함께 쓴다(lib/status.js와 같은 dual-export 패턴).

/**
 * 늦게 도착한 현재 대화 응답을 버려야 하는지. 더 최신 요청이 시작됐거나, 그 사이 다른 팀장을 골랐거나, 이전 대화를 보기 시작했으면 버린다.
 * @param {{seq: number, currentSeq: number, leadId: string|null, selectedLeadId: string|null, viewingPrevious: boolean}} s
 * @returns {boolean}
 */
function isStaleChatResult(s) {
  return s.seq !== s.currentSeq || s.leadId !== s.selectedLeadId || s.viewingPrevious;
}

/**
 * 이전 대화 보기를 계속해도 되는지 — 같은 팀장을 보고 있을 때만. 짧은 id는 바뀔 수 있어 internalId로 비교하고, 아직 목록에 없으면 짧은 id로 본다.
 * @param {{leadId: string, internalId: string}} view
 * @param {string|null} selectedLeadId
 * @param {{internalId?: string}|undefined} selectedRow
 * @returns {boolean}
 */
function keepsPreviousView(view, selectedLeadId, selectedRow) {
  if (!selectedLeadId) return false;
  return selectedRow ? selectedRow.internalId === view.internalId : selectedLeadId === view.leadId;
}

/** @param {number|undefined} ms */
function formatSessionTime(ms) {
  if (typeof ms !== 'number') return '?';
  const d = new Date(ms);
  const p = (/** @type {number} */ n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/**
 * 이전 대화 목록 한 줄. 시크릿 팀장이면 제목 대신 자물쇠만 보인다.
 * @param {{startedAt?: number, lastAt?: number, title?: string, secret: boolean}} s
 * @returns {string}
 */
function previousSessionLabel(s) {
  const name = s.secret ? '🔒 시크릿 대화' : (s.title || '(제목 없음)');
  return `${formatSessionTime(s.startedAt)} ~ ${formatSessionTime(s.lastAt)} · ${name}`;
}

/**
 * 지금 보이는 턴 앞에 한 쪽을 붙인다. 이어지지 않는 응답(두 번 눌러 겹친 것 등)이면 null.
 * @template T
 * @param {{entries: T[], start: number}} shown
 * @param {{entries: T[], start: number}} older
 * @returns {{entries: T[], start: number}|null}
 */
function prependOlderPage(shown, older) {
  if (older.start + older.entries.length !== shown.start) return null;
  return { entries: older.entries.concat(shown.entries), start: older.start };
}

/**
 * 앞뒤에서 그대로인 조각이 몇 개씩인지. 그 사이만 고치면 된다.
 * @param {string[]} before
 * @param {string[]} after
 * @returns {{keepStart: number, keepEnd: number}}
 */
function unchangedEnds(before, after) {
  const max = Math.min(before.length, after.length);
  let keepStart = 0;
  while (keepStart < max && before[keepStart] === after[keepStart]) keepStart++;
  let keepEnd = 0;
  while (keepEnd < max - keepStart && before[before.length - 1 - keepEnd] === after[after.length - 1 - keepEnd]) keepEnd++;
  return { keepStart, keepEnd };
}

const chatViewExports = { isStaleChatResult, keepsPreviousView, previousSessionLabel, prependOlderPage, unchangedEnds };
if (typeof module !== 'undefined' && module.exports) {
  module.exports = chatViewExports;
} else {
  Object.assign(typeof window !== 'undefined' ? window : globalThis, chatViewExports);
}
