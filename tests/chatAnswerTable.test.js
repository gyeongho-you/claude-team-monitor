// 채팅 답변 안의 마크다운 표를 실제 표로 그리는 chatAnswerHtml(renderer.js) 시험.
// renderer.js는 모듈이 아니라서 해당 함수 원문만 잘라 내어 앱과 같은 escapeHtml·renderMarkdown과 함께 실행한다.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const { renderMarkdown } = require('../renderer/lib/markdown');

const js = fs.readFileSync(path.join(__dirname, '..', 'renderer', 'renderer.js'), 'utf8').replace(/\r\n/g, '\n');
const grab = re => { const m = re.exec(js); assert.ok(m, '원문을 찾지 못했습니다: ' + re); return m[0]; };
const escSrc = grab(/function escapeHtml\(str\) \{[\s\S]*?\n\}/);
const tableSrc = grab(/const CHAT_TABLE_SEP_RE[\s\S]*?\nfunction chatAnswerHtml\(text\) \{[\s\S]*?\n\}/);
const chatAnswerHtml = new Function('renderMarkdown', escSrc + '\n' + tableSrc + '\nreturn chatAnswerHtml;')(renderMarkdown);
const escapeHtml = new Function(escSrc + '\nreturn escapeHtml;')();

const SAMPLE = [
  '| | 테이블 유지 | 프론트가 서비스 경로로 호출 |',
  '|---|---|---|',
  '| 서버 쪽 관리 | 약 840행 테이블 | 규칙 1개 + 예외 소수 |',
  '| 위험 | 낮음 | 치환 스크립트 검증이 필요함 |',
].join('\n');

test('표가 없으면 예전처럼 escapeHtml 결과와 똑같다', () => {
  for (const t of ['그냥 글', 'a | b 한 줄', '<b>x</b>\n둘째 줄', '', null, undefined]) assert.strictEqual(chatAnswerHtml(t), escapeHtml(t == null ? '' : t));
});

test('첫 칸이 빈 머리글인 표도 실제 표(th/td)로 그려진다', () => {
  const h = chatAnswerHtml(SAMPLE);
  assert.ok(h.includes('<table>') && h.includes('<thead>') && h.includes('<tbody>'), h);
  assert.strictEqual((h.match(/<tr>/g) || []).length, 3, '머리글 1줄 + 본문 2줄');
  assert.ok(h.includes('<th>테이블 유지</th>') && h.includes('<td>약 840행 테이블</td>'));
  assert.ok(!h.includes('|---|'), '구분줄이 글자로 남으면 안 된다');
});

test('표 앞뒤 글은 그대로 두고, 표 앞뒤에 빈 줄이 하나 더 생기지 않는다', () => {
  const h = chatAnswerHtml('결과입니다\n' + SAMPLE + '\n이상입니다');
  assert.ok(h.startsWith('결과입니다<div class="chat-table-wrap">'), h.slice(0, 80));
  assert.ok(h.endsWith('</table></div>이상입니다'), h.slice(-60));
});

test('표가 둘이어도, 표 사이 글도 각각 처리한다', () => {
  const h = chatAnswerHtml(SAMPLE + '\n\n가운데 글\n\n' + SAMPLE);
  assert.strictEqual((h.match(/<table>/g) || []).length, 2);
  assert.ok(h.includes('가운데 글'));
});

test('칸 안의 HTML은 이스케이프되고, 표 밖 글의 HTML도 이스케이프된다', () => {
  const h = chatAnswerHtml('<img src=x onerror=alert(1)>\n| a | b |\n|---|---|\n| <script>x</script> | **굵게** |');
  assert.ok(!/<script|<img/i.test(h), h);
  assert.ok(h.includes('&lt;script&gt;') && h.includes('&lt;img'));
  assert.ok(h.includes('<strong>굵게</strong>'));
});

test('구분줄이 없는 | 줄이나 코드 속 | 는 표로 보지 않는다', () => {
  const t = 'a | b | c\nd | e | f';
  assert.strictEqual(chatAnswerHtml(t), escapeHtml(t));
  const t2 = '| 이름 | 값 |\n| 가 | 나 |';
  assert.strictEqual(chatAnswerHtml(t2), escapeHtml(t2), '구분줄 없으면 글자 그대로');
});
