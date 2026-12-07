// 채팅 답변에 터미널처럼 마크다운 서식(표·코드 블록·제목·목록·인용·구분선·굵게·코드·링크)을 입히는 chatAnswerHtml(renderer.js) 시험.
// renderer.js는 모듈이 아니라서 해당 함수 원문만 잘라 내어 앱과 같은 escapeHtml·renderMarkdown·renderInline과 함께 실행한다.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const { renderMarkdown, renderInline } = require('../renderer/lib/markdown');

const js = fs.readFileSync(path.join(__dirname, '..', 'renderer', 'renderer.js'), 'utf8').replace(/\r\n/g, '\n');
const grab = re => { const m = re.exec(js); assert.ok(m, '원문을 찾지 못했습니다: ' + re); return m[0]; };
const escSrc = grab(/function escapeHtml\(str\) \{[\s\S]*?\n\}/);
const mdSrc = grab(/const CHAT_TABLE_SEP_RE[\s\S]*?\nfunction chatAnswerHtml\(text\) \{[\s\S]*?\n\}/);
const make = () => new Function('renderMarkdown', 'renderInline', escSrc + '\n' + mdSrc + '\nreturn chatAnswerHtml;')(renderMarkdown, renderInline);
const chatAnswerHtml = make();
const escapeHtml = new Function(escSrc + '\nreturn escapeHtml;')();
const count = (h, re) => (h.match(re) || []).length;

const SAMPLE = [
  '| | 테이블 유지 | 프론트가 서비스 경로로 호출 |',
  '|---|---|---|',
  '| 서버 쪽 관리 | 약 840행 테이블 | 규칙 1개 + 예외 소수 |',
  '| 위험 | 낮음 | 치환 스크립트 검증이 필요함 |',
].join('\n');

test('서식이 없는 글은 예전처럼 escapeHtml 결과와 똑같다(줄바꿈·빈 줄 유지)', () => {
  for (const t of ['그냥 글', 'a | b 한 줄', '<b>x</b>\n둘째 줄', '첫 줄\n\n셋째 줄', '', null, undefined, "따옴표 ' \" & 기호"]) assert.strictEqual(chatAnswerHtml(t), escapeHtml(t == null ? '' : t));
});

test('표: 첫 칸이 빈 머리글인 표도 th/td로 그려지고 구분줄은 글자로 남지 않는다', () => {
  const h = chatAnswerHtml(SAMPLE);
  assert.ok(h.includes('<table>') && h.includes('<thead>') && h.includes('<tbody>'), h);
  assert.strictEqual(count(h, /<tr>/g), 3);
  assert.ok(h.includes('<th>테이블 유지</th>') && h.includes('<td>약 840행 테이블</td>') && !h.includes('|---|'));
  assert.ok(h.includes('chat-table-wrap'));
});

test('줄 안 서식: 굵게·기울임·인라인 코드·링크가 글 사이에 그대로 낀다', () => {
  const h = chatAnswerHtml('이건 **중요**하고 *기울임*이며 `npm test` 를 돌리세요.\n[보고서](https://claude.ai/artifact/abc) 와 https://example.com/x 참고');
  assert.ok(h.includes('<strong>중요</strong>') && h.includes('<em>기울임</em>') && h.includes('<code>npm test</code>'), h);
  assert.strictEqual(count(h, /<a href="#" data-url="https:\/\//g), 2);
  assert.ok(h.includes('\n'), '줄바꿈은 그대로 유지(pre-wrap이 처리)');
  assert.ok(!h.includes('<div class="chat-md'), '덩어리 서식이 없으면 덩어리 상자도 없다');
});

test('코드 블록: 안의 서식 기호·HTML은 건드리지 않고 이스케이프한다', () => {
  const h = chatAnswerHtml('예시:\n```js\nconst a = "**x**" < 3;\n<b>hi</b>\n```\n끝');
  assert.ok(h.includes('<pre><code>') && h.includes('**x**') && h.includes('&lt;b&gt;hi&lt;/b&gt;') && !h.includes('<strong>'), h);
  assert.ok(h.startsWith('예시:<div class="chat-md">') && h.endsWith('</div>끝'), h);
});

test('닫히지 않은 코드 블록도 끝까지 코드로 그리고 멈추지 않는다', () => {
  const h = chatAnswerHtml('```\n열고 안 닫음\n계속');
  assert.ok(h.includes('<pre><code>') && h.includes('계속'));
});

test('제목·구분선·인용·목록(중첩·번호·체크박스)', () => {
  const h = chatAnswerHtml('# 큰 제목\n## 작은 제목\n---\n> 인용 한 줄\n> 둘째 줄\n- 가\n  - 가-1\n- 나\n1. 하나\n2. 둘\n- [ ] 할 일\n- [x] 한 일');
  assert.ok(h.includes('<h2>큰 제목</h2>') && h.includes('<h3>작은 제목</h3>'), h);
  assert.ok(h.includes('<hr>') && h.includes('<blockquote>'));
  assert.ok(count(h, /<ul>/g) >= 2 && h.includes('<ol>'), '중첩 목록과 번호 목록');
  assert.ok(h.includes('☐') && h.includes('☑'), '체크박스');
});

test('서식 덩어리 앞뒤에서 빈 줄이 하나씩 더 생기지 않는다', () => {
  const h = chatAnswerHtml('앞 글\n' + SAMPLE + '\n뒷 글');
  assert.ok(h.startsWith('앞 글<div class="chat-md chat-table-wrap">'), h.slice(0, 80));
  assert.ok(h.endsWith('</table></div>뒷 글'), h.slice(-50));
});

test('여러 덩어리를 섞어도 각각 처리된다(표 둘 + 목록 + 코드)', () => {
  const h = chatAnswerHtml(SAMPLE + '\n\n가운데 글\n\n' + SAMPLE + '\n- 항목\n```\ncode\n```');
  assert.strictEqual(count(h, /<table>/g), 2);
  assert.ok(h.includes('가운데 글') && h.includes('<ul>') && h.includes('<pre>'));
});

test('HTML 주입: 어느 서식 안에서도 태그·이벤트 속성이 살아남지 않는다', () => {
  const evil = '<img src=x onerror=alert(1)>\n**<script>x</script>**\n[x](javascript:alert(1))\n| a | b |\n|---|---|\n| <script>y</script> | `<b>` |\n- <iframe src=x>\n> <svg onload=x>\n# <h1>\n```\n<script>z</script>\n```';
  const h = chatAnswerHtml(evil);
  assert.ok(!/<(script|img|iframe|svg|h1)\b/i.test(h), h);
  assert.ok(!/href="javascript/i.test(h) && !/\sonerror=|\sonload=/.test(h.replace(/&lt;[^]*?&gt;/g, '')), h);
});

test('구분줄이 없는 | 줄은 표로 보지 않고, 같은 글은 한 번만 변환한다(캐시)', () => {
  const t = '| 이름 | 값 |\n| 가 | 나 |';
  assert.strictEqual(chatAnswerHtml(t), escapeHtml(t));
  assert.strictEqual(chatAnswerHtml(SAMPLE), chatAnswerHtml(SAMPLE));
});
