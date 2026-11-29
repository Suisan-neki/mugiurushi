// 流れの記録（ui/flow-record.js）の状態の移り変わりを、画面を使わずに確かめる。
// 照合・案を作り直したときに、前の了承・結果・回答を流用しないこと、遅れて返った応答を採用しないことを見る。
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  applyScan, applyPlan, setAnswer, answerTo, answersOf, scanGeneration, planGeneration, StaleResponse,
  approve, approvedCheck, approvedTests, planForCheck, checkIdOf, startStep, migrate, fingerprint, untestedFindings,
  applyInvestigation, runConcerns, planIsCurrent, planEvidence, carryableConcerns, carriedInvestigation, carryablePlan, carriedPlan, byLatestSave, concernSource, browserConditionText,
} from '../ui/flow-record.js';

const scan = (reqs, questions = []) => ({ findings: reqs.map(requirement => ({ requirement, verification: { executable_check: true } })), questions });
const q = (id, text, options = ['はい', 'いいえ']) => ({ id, text, options });
const plan = (steps, pass) => ({ tests: [{ id: 't-a92fa377c2ab', name: '一覧の試験', kind: 'cli', finding_ids: ['f-1'], steps, pass, observation: 'readback_output' }], not_planned: [] });
const scanned = (s, answers = []) => applyScan({}, s, answers, null);

test('照合し直すと、前の照合・回答・案・了承・結果を履歴へ移し、今の記録から外す', () => {
  const r = scanned(scan(['担当外に出さない'], [q('q1', '職員ごとに担当がありますか')]));
  setAnswer(r, r.scan.questions[0], 'はい');
  applyPlan(r, plan(['A で追加し B で読む'], ['B に出ない']), planGeneration(r));
  approve(r, r.plan.tests[0], 'flow-ccccccc-ta92fa377c2ab');
  r.results = { 'f-1': { state: 'ok' } };
  applyScan(r, scan(['操作の記録を残す'], [q('q1', 'ログはどこに保存しますか', ['ファイル', 'DB'])]), answersOf(r), scanGeneration(r));
  for (const k of ['plan', 'chosen', 'approved', 'results', 'answers']) assert.equal(r[k], undefined, k);
  assert.equal(r.scan.generation, 2);
  assert.equal(r.history.length, 1);
  assert.equal(r.history[0].approved['t-a92fa377c2ab'].check_id, 'flow-ccccccc-ta92fa377c2ab');
  assert.equal(r.history[0].answers.q1.answer, 'はい');
  assert.equal(startStep(r), 2, '前の了承で結果へ進まない');
});

test('同じ質問IDでも質問文が変われば、前の回答を新しい質問の回答にしない', () => {
  const r = scanned(scan(['x'], [q('q1', '院外から使いますか')]));
  setAnswer(r, r.scan.questions[0], 'はい');
  r.scan.questions = [q('q1', '別の新しい質問', ['はい', 'いいえ'])];
  assert.equal(answerTo(r, r.scan.questions[0]), null);
  r.scan.questions = [q('q1', '院外から使いますか', ['使う', '使わない'])];
  assert.equal(answerTo(r, r.scan.questions[0]), null, '今の選択肢にない回答は送らない');
  r.answers = { q1: 'はい' }; // 以前の形式（回答の文字列だけ）
  r.scan.questions = [q('q1', '院外から使いますか')];
  assert.equal(answerTo(r, r.scan.questions[0]), null, 'どの質問への回答か分からない以前の形式は使わない');
});

test('照合へ反映済みの回答は、AIがその質問を返さなくても試験の案へ送る。新しい回答があればそちらを使う', () => {
  const r = scanned(scan(['x'], [q('q1', '職員ごとに担当がありますか')]));
  setAnswer(r, r.scan.questions[0], 'はい');
  applyScan(r, scan(['担当外に出さない'], []), answersOf(r), scanGeneration(r));
  assert.deepEqual(answersOf(r), [{ question: '職員ごとに担当がありますか', answer: 'はい' }]);
  applyScan(r, scan(['担当外に出さない'], [q('q2', '職員ごとに担当がありますか')]), answersOf(r), scanGeneration(r));
  setAnswer(r, r.scan.questions[0], 'いいえ');
  assert.deepEqual(answersOf(r), [{ question: '職員ごとに担当がありますか', answer: 'いいえ' }]);
});

test('試験IDが同じでも、手順・合格の条件・対象の候補の中身が違えば了承していない扱い', () => {
  const r = scanned(scan(['担当外に出さない']));
  applyPlan(r, plan(['A で追加し B で読む'], ['B に出ない']), planGeneration(r));
  approve(r, r.plan.tests[0], 'chk-1');
  assert.equal(approvedCheck(r, r.plan.tests[0]), 'chk-1');
  applyPlan(r, plan(['A で追加し記録を読む'], ['記録に残る']), planGeneration(r));
  assert.equal(r.plan.tests[0].id, 't-a92fa377c2ab');
  assert.equal(approvedCheck(r, r.plan.tests[0]), null);
  assert.deepEqual(approvedTests(r), []);
  assert.equal(startStep(r), 3);
  assert.equal(r.history.at(-1).reason, '試験の案を作り直した');
  assert.equal(r.history.at(-1).approved['t-a92fa377c2ab'].check_id, 'chk-1');
  assert.equal(r.scan.generation, 1, '案を作り直しても照合は同じ');
  // 了承の後で今の案の中身が書き換わっても、了承した中身ではないので結果に使わない。
  approve(r, r.plan.tests[0], 'chk-2');
  r.plan.tests[0].pass = ['別の条件'];
  assert.equal(approvedCheck(r, r.plan.tests[0]), null);
  // 候補の要求文が変われば（同じ f-1 でも）別の試験として扱う。
  const t = { ...r.plan.tests[0] };
  assert.notEqual(fingerprint(t, scan(['担当外に出さない'])), fingerprint(t, { findings: [{ id: 'f-1', requirement: '操作の記録を残す' }] }));
});

test('送った後に照合や案が変わっていたら、遅れて返った応答を採用しない', () => {
  const r = scanned(scan(['担当外に出さない']));
  const planSentAt = planGeneration(r), scanSentAt = scanGeneration(r);
  applyScan(r, scan(['操作の記録を残す']), [], scanGeneration(r)); // 案の応答を待つ間に照合し直した
  assert.throws(() => applyPlan(r, plan(['古い案'], ['古い条件']), planSentAt), StaleResponse);
  assert.equal(r.plan, undefined);
  assert.throws(() => applyScan(r, scan(['古い照合']), [], scanSentAt), StaleResponse, '後から返った前の照合で今の照合を置き換えない');
  assert.equal(r.scan.findings[0].requirement, '操作の記録を残す');
  const sentAt = planGeneration(r);
  applyPlan(r, plan(['案1'], ['条件1']), planGeneration(r)); // 同じ照合で別の案が先に返った
  assert.throws(() => applyPlan(r, plan(['案2'], ['条件2']), sentAt), StaleResponse);
  assert.equal(r.plan.tests[0].steps[0], '案1');
});

test('確認項目から了承した案を、今の記録と履歴から探す。以前の形式の了承も読める', () => {
  const r = scanned(scan(['担当外に出さない']));
  applyPlan(r, plan(['A で追加し B で読む'], ['B に出ない']), planGeneration(r));
  approve(r, r.plan.tests[0], 'chk-1');
  assert.deepEqual([planForCheck(r, 'chk-1')?.current, planForCheck(r, 'chk-1')?.test.pass], [true, ['B に出ない']]);
  applyScan(r, scan(['操作の記録を残す']), [], scanGeneration(r));
  const old = planForCheck(r, 'chk-1');
  assert.equal(old.current, false, '作り直す前の了承は今のものではない');
  assert.equal(old.scan.findings[0].requirement, '担当外に出さない', '了承した時の照合の候補を返す');
  assert.equal(planForCheck(r, 'chk-x'), null);
  assert.equal(checkIdOf('chk-legacy'), 'chk-legacy');
  assert.equal(checkIdOf({ check_id: 'chk-1' }), 'chk-1');
  assert.equal(checkIdOf(undefined), null);
});

test('以前の形式の記録は、照合だけを残して了承・回答・案を履歴へ移す', () => {
  const legacy = { files: ['a.py'], scan: { findings: [{ id: 'f-1', requirement: 'x' }], questions: [q('q1', '質問')] }, answers: { q1: 'はい' },
    plan: { tests: [{ id: 't-1', name: 'n', finding_ids: ['f-1'], steps: [], pass: [] }] }, approved: { 't-1': 'chk-legacy' }, results: { 'f-1': { state: 'ok' } } };
  const r = migrate(structuredClone(legacy));
  assert.equal(startStep(r), 2);
  assert.equal(r.scan.generation, 2);
  assert.equal(r.approved, undefined);
  assert.equal(r.history[0].approved['t-1'], 'chk-legacy');
  const found = planForCheck(r, 'chk-legacy');
  assert.deepEqual([found.current, found.legacy], [false, true]);
  assert.deepEqual(answersOf(r), [], '以前の形式の回答は、どの質問への回答か確かめられないので送らない');
  assert.equal(migrate(r), r); assert.equal(r.history.length, 1, '2回読み込んでも重ねて移さない');
  assert.equal(migrate(null), null);
});

test('試験にしていない候補を、AIが試験にしなかった・未分類・了承していないに分け、理由を補わない', () => {
  const r = scanned(scan(['a', 'b', 'c', 'd']));
  const f = r.scan.findings;
  assert.deepEqual(untestedFindings(r, f), [], '案を作る前は出さない');
  const two = { tests: [
    { id: 't-1', name: '1', kind: 'cli', finding_ids: ['f-1'], steps: ['s'], pass: ['p'], observation: 'readback_output' },
    { id: 't-2', name: '2', kind: 'cli', finding_ids: ['f-2'], steps: ['s'], pass: ['p'], observation: 'readback_output' },
  ], not_planned: [{ finding_id: 'f-3', reason: '' }], unclassified: ['f-4'] };
  applyPlan(r, two, planGeneration(r));
  approve(r, r.plan.tests[0], 'chk-1');
  assert.deepEqual(untestedFindings(r, f).map(u => [u.finding.id, u.kind, u.reason]),
    [['f-2', 'not_approved', ''], ['f-3', 'not_planned', '（理由の記載なし）'], ['f-4', 'unclassified', '']]);
  // 以前の形式の案（未分類の欄が無い）で、どこにも入っていない候補は、理由が記録されていないものとして出す。
  delete r.plan.unclassified;
  assert.deepEqual(untestedFindings(r, f).at(-1).kind, 'unknown');
});

const concern = (id, by = 'run') => ({ id, estimate: '推定', evidence: [{ path: 'app/auth.py', start: 3, end: 5 }], concern: `懸念${id}`, basis: 'repository', check: { by, detail: '確かめ方', observation: by === 'run' ? 'container_log' : null } });
const investigated = (record, id, concerns) => applyInvestigation(record, { operation: '登録', result: { record: id, concerns } });
const concernPlan = () => ({ tests: [{ id: 't-c', name: '懸念の試験', kind: 'browser', finding_ids: ['c-1'], steps: ['登録する'], pass: ['ログに出ない'], observation: 'container_log' }], not_planned: [] });

test('照合なしでも、動かして確かめる懸念があれば試験の案の段へ進み、懸念だけから作った案を今の案として扱う', () => {
  const r = investigated({}, 'inv-1', [concern('c-1'), concern('c-2', 'ask'), concern('c-3', 'read')]);
  assert.deepEqual(runConcerns(r).map(c => c.id), ['c-1'], '確かめ方が「動かす」の懸念だけを候補にする');
  assert.equal(startStep(r), 2);
  applyPlan(r, concernPlan(), planGeneration(r), runConcerns(r));
  assert.equal(r.plan.investigation, 'inv-1');
  assert.deepEqual(r.plan.concerns.map(c => c.id), ['c-1'], '案の候補にした懸念を案に写す');
  assert.equal(planIsCurrent(r), true);
  approve(r, r.plan.tests[0], 'flow-x-tc');
  assert.equal(approvedCheck(r, r.plan.tests[0]), 'flow-x-tc');
  assert.equal(startStep(r), 4);
  // 指紋は懸念の文を含む。懸念の文が変われば了承していない扱い。
  r.plan.concerns[0].concern = '別の懸念';
  assert.equal(approvedCheck(r, r.plan.tests[0]), null);
  assert.equal(investigated({}, 'inv-0', [concern('c-1', 'ask')]) && startStep(investigated({}, 'inv-0', [concern('c-1', 'ask')])), 1, '動かして確かめる懸念がなければ進まない');
});

test('懸念を出し直すと、前の懸念から作った案・了承・結果を履歴へ移す。照合と回答は残す', () => {
  const r = scanned(scan(['担当外に出さない'], [q('q1', '院外から使いますか')]));
  setAnswer(r, r.scan.questions[0], 'はい');
  investigated(r, 'inv-1', [concern('c-1')]);
  applyPlan(r, concernPlan(), planGeneration(r), runConcerns(r));
  approve(r, r.plan.tests[0], 'flow-x-tc');
  investigated(r, 'inv-2', [concern('c-1')]);
  for (const k of ['plan', 'chosen', 'approved']) assert.equal(r[k], undefined, k);
  assert.equal(r.scan.generation, 1, '照合は残す');
  assert.equal(r.answers.q1.answer, 'はい', '回答は残す');
  assert.equal(r.history.at(-1).reason, '懸念を出し直した');
  // 履歴の案からも、了承した確認項目をたどれる（指紋は案に写した懸念で計算する）。
  assert.equal(planForCheck(r, 'flow-x-tc')?.test.id, 't-c');
});

test('照合の候補だけから作った案は、懸念を出し直しても今の案のまま', () => {
  const r = scanned(scan(['担当外に出さない']));
  applyPlan(r, plan(['A'], ['B']), planGeneration(r));
  approve(r, r.plan.tests[0], 'flow-x-t');
  const before = fingerprint(r.plan.tests[0], r.scan);
  investigated(r, 'inv-1', [concern('c-1')]);
  assert.equal(planIsCurrent(r), true);
  assert.equal(approvedCheck(r, r.plan.tests[0]), 'flow-x-t');
  assert.equal(fingerprint(r.plan.tests[0], r.scan, []), before, '懸念のない案の指紋は以前と同じ');
});

test('懸念を送った後に調べを出し直していたら、遅れて返った案を採用しない', () => {
  const r = investigated({}, 'inv-1', [concern('c-1')]);
  const at = planGeneration(r);
  investigated(r, 'inv-2', [concern('c-1')]);
  assert.throws(() => applyPlan(r, concernPlan(), at, runConcerns(r)), StaleResponse);
});

test('試験の案には、懸念の候補の根拠の行を、同じ範囲は一度だけ添える', () => {
  const a = { ...concern('c-1'), evidence: [{ path: 'app/a.py', start: 3, end: 5 }, { path: 'app/b.py', start: 1, end: 1 }] };
  const b = { ...concern('c-2'), evidence: [{ path: 'app/a.py', start: 3, end: 5 }, { path: 'app/a.py', start: 9, end: 9 }] };
  assert.deepEqual(planEvidence([a, b]), [
    { path: 'app/a.py', start: 3, end: 5 }, { path: 'app/b.py', start: 1, end: 1 }, { path: 'app/a.py', start: 9, end: 9 },
  ]);
  assert.deepEqual(planEvidence([]), [], '懸念を候補にしなければ添えない');
});

test('前のコミットで了承した試験に入った懸念だけを、根拠のコミットを付けて引き継ぐ', () => {
  const prev = investigated({}, 'inv-1', [concern('c-1'), concern('c-2')]);
  applyPlan(prev, concernPlan(), planGeneration(prev), runConcerns(prev));
  const records = { a: { repository: 'x/y', commit: 'a'.repeat(40), record: prev } };
  assert.equal(carryableConcerns(records, 'x/y', 'b'.repeat(40)), null, '了承していなければ引き継がない');
  approve(prev, prev.plan.tests[0], 'flow-a-tc');
  const carry = carryableConcerns(records, 'x/y', 'b'.repeat(40));
  assert.deepEqual(carry.concerns.map(c => [c.id, c.commit]), [['c-1', 'a'.repeat(40)]], '試験に入っていない c-2 は引き継がない');
  assert.equal(carryableConcerns(records, 'x/y', 'a'.repeat(40)), null, '同じコミットからは引き継がない');
  assert.equal(carryableConcerns(records, 'x/z', 'b'.repeat(40)), null, '別のリポジトリからは引き継がない');
  // 引き継いだ懸念で案を作ると、根拠の行に前のコミットを添える。
  const now = applyInvestigation({}, carriedInvestigation(carry));
  assert.equal(now.investigation.result.stopped_by, 'carried');
  assert.deepEqual(planEvidence(runConcerns(now)), [{ path: 'app/auth.py', start: 3, end: 5, commit: 'a'.repeat(40) }]);
});

test('引き継ぎ元は、登録の順ではなく、最後に保存した記録から選ぶ', () => {
  const make = (commit, id, saved_at) => {
    const r = investigated({}, id, [{ ...concern('c-1'), concern: `懸念${commit}` }]);
    applyPlan(r, concernPlan(), planGeneration(r), runConcerns(r));
    approve(r, r.plan.tests[0], `flow-${commit}`);
    r.saved_at = saved_at;
    return { repository: 'x/y', commit: commit.repeat(40), record: r };
  };
  // A を先に登録し、B を登録した後で、A を保存し直した。
  const records = { a: make('a', 'inv-a', '2026-11-18T03:00:00Z'), b: make('b', 'inv-b', '2026-11-18T02:00:00Z') };
  assert.equal(carryableConcerns(records, 'x/y', 'c'.repeat(40)).from, 'a'.repeat(40));
  assert.deepEqual(byLatestSave(Object.values(records)).map(x => x.commit[0]), ['a', 'b']);
  // 保存日時のない以前の記録は後ろに、登録の新しい順で並べる。
  assert.deepEqual(byLatestSave([{ commit: 'p' }, { commit: 'q' }, { commit: 's', record: { saved_at: '2026-01-01' } }]).map(x => x.commit), ['s', 'q', 'p']);
});

test('引き継いだ懸念の確認項目の参照先は、今のコミットにある根拠のファイルだけから選ぶ', () => {
  const now = 'b'.repeat(40), before = 'a'.repeat(40);
  const moved = { evidence: [{ path: 'app/old.py', start: 3, end: 5 }, { path: 'app/auth.py', start: 7, end: 9 }], commit: before };
  assert.deepEqual(concernSource([moved], now, ['app/auth.py']), { path: 'app/auth.py', line: 1, end_line: 1 }, '消えたファイルは選ばない。行は先頭');
  assert.equal(concernSource([moved], now, ['app/other.py']), null, 'どれもなければ参照先を空にする');
  assert.deepEqual(concernSource([{ evidence: [{ path: 'app/x.py', start: 3, end: 5 }] }], now, []), { path: 'app/x.py', line: 3, end_line: 5 }, 'このコミットの懸念は根拠の行をそのまま使う');
});

test('前のコミットで了承して結果の出た試験の案を、了承と結果を除いて引き継ぐ', () => {
  const prev = scanned(scan(['職員に回答を出さない', '記録を残す'], [q('q1', '院外から使いますか')]));
  setAnswer(prev, prev.scan.questions[0], 'いいえ');
  prev.files = ['app.py', 'old.py']; prev.summary = '架空の説明';
  const trial = entrypoint => ({ entrypoint, args: [], storage: null, readback: { entrypoint, args: [] }, checks: [], links: [] });
  applyPlan(prev, { tests: [
    { id: 't-1', name: '閲覧の試験', kind: 'cli', finding_ids: ['f-1'], steps: ['a'], pass: ['b'], observation: 'readback_output', trial: trial('app.py') },
    { id: 't-2', name: '記録の試験', kind: 'cli', finding_ids: ['f-2'], steps: ['a'], pass: ['b'], observation: 'stored_file', trial: trial('old.py') },
    { id: 't-3', name: '了承しない試験', kind: 'cli', finding_ids: [], steps: ['a'], pass: ['b'], observation: 'stdout' },
  ], not_planned: [] }, planGeneration(prev));
  const A = 'a'.repeat(40), B = 'b'.repeat(40);
  const records = { a: { repository: 'x/y', commit: A, record: prev } };
  approve(prev, prev.plan.tests[0], 'flow-a-t1'); approve(prev, prev.plan.tests[1], 'flow-a-t2');
  assert.equal(carryablePlan(records, 'x/y', B), null, '結果の控えがなければ引き継がない');
  prev.results = { 'f-1': { requirement: '職員に回答を出さない', state: 'ng' } };
  assert.equal(carryablePlan(records, 'x/y', A), null, '同じコミットからは引き継がない');
  assert.equal(carryablePlan(records, 'x/z', B), null, '別のリポジトリからは引き継がない');
  const carry = carryablePlan(records, 'x/y', B);
  assert.deepEqual([carry.from, carry.tests], [A, 2]);
  const now = carriedPlan(carry.record, carry.from, ['app.py'], ['app.py']);
  assert.deepEqual(now.plan.tests.map(t => t.id), ['t-1', 't-2'], '了承した試験だけを引き継ぐ');
  assert.equal(now.plan.tests[0].trial.entrypoint, 'app.py');
  assert.equal(now.plan.tests[1].trial, null, '今のコミットの起動の候補にないファイルの設定は使わない');
  assert.match(now.plan.tests[1].trial_note, /起動の候補にないファイルです: old\.py/);
  assert.deepEqual([now.scan.carried_from, now.plan.carried_from], [A, A], 'どのコミットから引き継いだかを残す');
  assert.deepEqual(now.scan.findings.map(f => f.requirement), ['職員に回答を出さない', '記録を残す'], '要求の文は同じなので、前後を比べられる');
  assert.deepEqual(now.files, ['app.py'], '今のコミットにないファイルは外す');
  assert.equal(now.summary, '架空の説明');
  assert.equal(now.answers.q1.answer, 'いいえ');
  assert.equal(now.approved, undefined, '了承は引き継がない'); assert.equal(now.results, undefined, '結果は引き継がない');
  assert.equal(startStep(now), 3, '試験の案の画面から始め、人が了承し直す');
  assert.equal(approvedTests(now).length, 0);
  assert.equal(prev.plan.tests.length, 3, '引き継ぎ元の記録は変えない');
});

test('懸念から作った案は、試験の案の引き継ぎの対象にしない', () => {
  const prev = investigated({}, 'inv-1', [concern('c-1')]);
  applyPlan(prev, concernPlan(), planGeneration(prev), runConcerns(prev));
  approve(prev, prev.plan.tests[0], 'flow-a-tc'); prev.results = { 'c-1': { requirement: 'x', state: 'ng', kind: 'concern' } };
  assert.equal(carryablePlan({ a: { repository: 'x/y', commit: 'a'.repeat(40), record: prev } }, 'x/y', 'b'.repeat(40)), null);
});

test('ブラウザ試験の判定条件の文：DBの行の有無は「含む」の文にしない', () => {
  const database = [{ id: 'patient', columns: ['id', 'national_id'] }, { id: 'contact', columns: ['person_id'] }];
  assert.equal(browserConditionText({ scope: '連絡先', method: 'database_rows', target: 'contact', expect: 'zero' }, database), '連絡先：DBから読み取ったcontactの行が無い（0行）');
  assert.equal(browserConditionText({ scope: '患者', method: 'database_rows', target: 'patient', expect: 'nonzero' }, database), '患者：DBから読み取ったpatientの行がある（1行以上）');
  assert.equal(browserConditionText({ scope: '保存', method: 'database_rows', target: 'patient', expect: 'contains', text: 'x' }, database, () => 'データベースの行'), '保存：データベースの行（patient）に「x」を含む');
  assert.equal(browserConditionText({ scope: '対応', method: 'database_relation', expect: 'equal', relation: { left: 'patient', left_column: 0, right: 'contact', right_column: 0 } }, database), '対応：DBから読み取ったpatientのidと、操作後のcontactのperson_idが一致する');
  for (const c of [{ method: 'database_rows', expect: 'zero' }, { method: 'database_rows', expect: 'nonzero' }]) assert.doesNotMatch(browserConditionText({ scope: 's', target: 't', ...c }, database), /undefined/);
});
