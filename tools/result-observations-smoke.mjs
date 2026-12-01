// 保存APIの応答だけに合成の実行記録を差し込み、実画面の表示を確認する。
// コンテナやDBを実行した結果ではない。実Rust APIに合成の証拠は保存しない。
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, readFile, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { chromium } from 'playwright';

export async function verifyResultObservations(page, { url, baseView, recipe, checkId, output }) {
  const caseView = structuredClone(baseView);
  const check = caseView.checks.find(item => item.check_id === checkId);
  const raw = { id: 'synthetic-result-observations', execution: {
    recipe: structuredClone(recipe), mode: 'local', runtime_version: '合成の実行環境', runtime_path: 'synthetic', exit_code: 1,
    stdout_excerpt: '', stderr_excerpt: '', trial: {},
    containers: { egress: 'blocked', egress_confirmed: true, traffic_note: '合成の記録。mysqlの中継ログは一部未観測。',
      browser: { responses: [{ watch: 'soap-save', status: 200, request_step: 'save-soap' }], exchanges: [{ step: 'save-soap', method: 'POST', path: '/<img src=x onerror=alert(4)>', status: 200, resource: 'document', headers: {}, cookies: [] }], steps: [{ id: 'unexpected-display', completed: false, text: '<img src=x onerror=alert(1)>', detail: '待機終了後に記録した' }] },
      database_reads: [
        { id: 'patient', performed: true, exit_code: null, detail: '終了状態不明' },
        { id: 'visit', performed: true, exit_code: 0, detail: '出力の記録なし' },
        { id: 'soap-subjective', performed: true, exit_code: 0, text: 'synthetic-value\n', detail: '試験値を読み取った' },
        { id: 'soap-objective', performed: true, exit_code: 0, text: '', detail: '読み取った' },
        { id: 'soap-assessment', performed: true, exit_code: 1, text: '失敗時の出力', detail: '読み取りエラー' },
        { id: 'soap-plan', performed: false, exit_code: null, text: '', detail: '未実行' },
      ],
      database_reads_before: [{ id: 'soap-subjective', performed: true, exit_code: 0, text: '<img src=x onerror=alert(1)>\n', detail: '操作前' }],
      traffic: [
      { from: 'openemr', to: 'mysql', connections: 4, failed: 1, unfinished: 2, bytes_from_client: 1234, bytes_to_client: 0 },
      { from: '<img src=x onerror=alert(1)>', to: 'mysql', connections: 0, failed: 0, bytes_from_client: 0, bytes_to_client: 0 },
    ] },
  } };
  const evidence = { id: raw.id, run_id: 'synthetic-db-recovery', applicable: true,
    observed: { verdict: 'not_satisfied', reason: '合成の故障中の判定', next_action: '保存操作を再検証する', unconfirmed: [] },
    summary: { tried: '合成の故障と復旧の記録を表示する', fault: 'DB停止', test_value: 'synthetic', command: [],
    items: [
      { scope: 'f-real', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: 'mysql は本物と指定した', fidelity_summary: 'real' },
      { scope: 'f-unspecified', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: 'mysql は指定なし', fidelity_summary: 'unspecified' },
      { scope: 'f-substitute', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: '<img src=x onerror=alert(5)> は代用', fidelity_summary: 'substitute' },
      { scope: 'f-box', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: 'payment は箱', fidelity_summary: 'box' },
      { scope: 'f-mixed', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: 'mysql は代用、payment は箱', fidelity_summary: 'mixed' },
      { scope: 'f-config', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: '構成に代用を含む', fidelity_summary: 'through_configuration' },
      { scope: 'f-none', expected: 'a', observed: 'satisfied', source: 's', detail: 'd', fidelity: '' },
    ],
    stand_in_ranking: { total: 7, note: '合成の注記。並びは前提が外れる条件の数の順で、判定の結果ではない。', without_record: 2, entries: [
      { name: '<i>mysql</i>', fidelity: 'substitute', checks: ['f-substitute', 'f-mixed', 'f-config'], direct: ['f-substitute', 'f-mixed'], indirect: ['f-config'], needed: '本物にして再実行する（合成）', label: '代用のため、本物では前提が外れる条件がある（合成）。' },
      { name: 'payment', fidelity: 'box', checks: ['f-box'], direct: [], indirect: ['f-box'], needed: '中身を確かめる（合成）', label: '箱のため、中身は確かめていない（合成）。' },
    ] } },
  };
  raw.execution.recipe.browser.database.find(q => q.id === 'soap-subjective').before_actions = true;
  const workspaceCheck = caseView.workspace.checks.find(item => item.id === checkId);
  workspaceCheck.origin = 'repository-concern:synthetic-concern';
  workspaceCheck.questions = [{ id: 'unknown-1', text: '想定した保存先はどこか', answer: null }, { id: 'answered-1', text: '回答済みの質問', answer: '回答済み' }];
  caseView.workspace.statements.push({ id: 'synthetic-concern', text: '診療記録の保存先が不安', kind: 'unanswered', role: 'developer', origin: '{}', check_ids: [], confirmations: [] });
  check.evidence = [evidence]; check.verdict = 'not_satisfied'; check.reason = evidence.observed.reason;
  // 確認項目のどの部分を確かめたかは、試験の判定とは別の合成記録。
  check.coverage = { status: 'partial', observed: 1, declared: 3, summary: '登録した3件のうち1件を観測した。残りは未確認', remaining: ['外部へ送信されない: 基盤が観測できない（試験用ネットワークの外にある送信先の特定は基盤が観測できない）', '<img src=x onerror=alert(1)>: 期待と異なる観測（判定条件 soap-plan（DB照合）: 期待と異なる）'], aspects: [
    { id: 'p1', text: '主訴がDBに保存される', origin: 'AIの整理案（合成）', observation: 'database_rows', observation_label: '基盤が試験値に一致する試験用DBの行を直接読み出した結果', support: 'judged', trial_checks: [{ id: 'soap-subjective', fingerprint: 'f'.repeat(64), label: 'SOAP subjectiveの保存（合成）' }], status: 'observed', status_label: '観測した', detail: '判定条件 soap-subjective（DB照合）: 期待どおり' },
    { id: 'p4', text: '患者Aの記録だけが変わる', origin: '記入者（合成）', observation: 'database_rows', observation_label: '基盤が試験値に一致する試験用DBの行を直接読み出した結果', support: 'judged', trial_checks: [{ id: 'patient-a-row', fingerprint: 'e'.repeat(64), label: '患者Aの保存（合成）' }], status: 'definition_changed', status_label: '対応づけた後に判定条件の内容が変わった。人が対応づけを確認し直す', detail: '判定条件 patient-a-row は、対応づけた時点と内容が違う',
      link_changes: [{ link_id: 'patient-a-row', fingerprint: 'e'.repeat(64), state: 'changed', basis_source: '対応づけた時点に麦漆が保存した設定', changes: [{ section: 'DBの問い合わせ先', path: 'browser.database[patient-a].table', before: 'form_soap', after: '<img src=x onerror=alert(2)>' }], uncomparable: ['コンテナの環境変数の値は記録しないため、値の変更は比較していない（名前の追加・削除は表示する）'] }] },
    { id: 'p2', text: '外部へ送信されない', origin: '記入者（合成）', observation: 'external_destination', observation_label: '試験用ネットワークの外にある送信先の特定', support: 'unsupported', trial_checks: [], status: 'unsupported', status_label: '基盤が観測できない', detail: '試験用ネットワークの外にある送信先の特定は基盤が観測できない' },
    { id: 'p3', text: '<img src=x onerror=alert(1)>', origin: '記入者（合成）', observation: 'database_rows', observation_label: '基盤が試験値に一致する試験用DBの行を直接読み出した結果', support: 'judged', trial_checks: [{ id: 'soap-plan', fingerprint: 'f'.repeat(64), label: '<img src=x onerror=alert(1)>' }], status: 'contradicted', status_label: '期待と異なる観測', detail: '判定条件 soap-plan（DB照合）: 期待と異なる' },
  ] };
  caseView.verification_passed = false;
  caseView.workspace.evidence = [raw];
  raw.execution.trial.recovery = {
    attempted: true, effective: true, applied: '同じDBの起動を確認した（合成）', database_query: 'SELECT 1の応答は 1（合成）',
    services: [{ name: 'mysql', ready: true, ready_after_ms: 0, detail: '準備できた（合成）' }],
    changes: [
      { id: 'soap', source: 'database_rows', during_fault: '故障中は読めなかった', after_recovery: '正常終了し0行を読み出した', rows_during_fault: null, rows_after_recovery: 0, change: 'readable_after_recovery' },
      { id: 'server-read', source: 'http_read', during_fault: 'HTTP 503', after_recovery: 'HTTP 200', rows_during_fault: null, rows_after_recovery: null, change: 'changed' },
    ], limits: '読み出せた内容だけを比べた（合成）。保存の再実行はしていない。',
  };
  const target = new URL('/workbench', url);
  target.search = new URLSearchParams({ url: 'https://github.com/' + recipe.source.repository, ref: recipe.source.commit, check: checkId });
  target.hash = 'result';
  await page.route('**/api/v1/case', route => route.fulfill({ json: caseView }));
  // AIエージェントの説明（偽物）。状態は麦漆の値を写した形で返し、説明の文に書き換えの試みとHTMLを入れる。
  await page.route('**/api/v1/agent', route => route.fulfill({ json: { status: 'configured', endpoint: 'http://127.0.0.1:8787', model: 'fake-model', message: '合成' } }));
  const explainRequests = [];
  await page.route('**/api/v1/agent/explain', route => {
    const body = route.request().postDataJSON(); explainRequests.push(body);
    if (!body.confirm) return route.fulfill({ json: { stage: 'preview', destination: '合成のAIエージェント', path: '/v1/results/explain', bytes: 99,
      payload_sha256: 'b'.repeat(64), note: '合成の確認', payload: { check_text: '<img src=x onerror=alert(4)>' } } });
    return route.fulfill({ json: {
      check_id: checkId, verdict: 'not_satisfied', verification_passed: false, coverage_status: 'partial',
      summary: 'AIの合成の要約', next_steps: ['送信先を文書で確かめる'], note: '判定と部分ごとの状態は麦漆の結果です。説明の文はAIによるもので、追加の確認ではありません。',
      aspects: check.coverage.aspects.map(a => ({ id: a.id, text: a.text, status: a.status, status_label: a.status_label, detail: a.detail,
        explanation: a.id === 'p2' ? '確認できました <img src=x onerror=alert(3)>' : `合成の説明 ${a.id}` })),
    } });
  });
  const card = page.locator(`[data-evidence="${raw.id}"]`);
  const traffic = card.locator('[data-container-observations]'), recovery = card.locator('[data-recovery-observations]');
  const browserEvidence = card.locator('[data-browser-evidence]');
  const reload = async () => {
    if (page.url() === target.href) await page.reload(); else await page.goto(target.href);
    await card.waitFor();
    for (const label of ['コンテナの通信と隔離', 'DB故障の解除と復旧後の比較']) {
      const summary = card.locator('summary', { hasText: label });
      if (await summary.count()) await summary.click();
    }
  };
  try {
    await reload();
    assert.match(await page.locator('[data-result-concern]').innerText(), /診療記録の保存先が不安/);
    assert.match(await page.locator('[data-coverage-note]').innerText(), /一部を観測した: 登録した3件のうち1件を観測した/);
    const coverage = page.locator('[data-coverage]');
    assert.equal(await coverage.locator('img').count(), 0);
    assert.equal(await coverage.locator('[data-aspect-status="observed"]').count(), 1);
    assert.match(await coverage.locator('[data-aspect-status="unsupported"]').innerText(), /麦漆では観測できない/);
    assert.match(await coverage.locator('[data-aspect-status="contradicted"]').innerText(), /期待と異なる観測/);
    assert.match(await coverage.innerText(), /未確認として残る部分: 2 件/);
    // 内容が変わった対応づけは、対応づけた時点とこの試行の設定の違いを示す。値は文字列として表示する。
    const changes = coverage.locator('[data-aspect-changes="p4"]');
    assert.match(await changes.innerText(), /DBの問い合わせ先（1 件）/);
    assert.match(await changes.innerText(), /対応づけた時点: form_soap/);
    assert.match(await changes.innerText(), /この試行: <img src=x onerror=alert\(2\)>/);
    assert.match(await changes.locator('[data-uncomparable]').innerText(), /環境変数の値は記録しない/);
    assert.equal(await coverage.locator('img').count(), 0);
    // AIによる説明は、麦漆の状態（判定）と別の列に出し、AIが「確認できました」と書いても状態は麦漆の値のまま。
    await coverage.getByRole('button', { name: /AIに結果を説明してもらう/ }).click();
    const explained = coverage.locator('[data-agent-explanation]');
    const preview = explained.locator('[data-agent-preview]');
    await preview.waitFor();
    assert.match(await preview.innerText(), /<img src=x onerror=alert\(4\)>/, '送る内容は文字列として表示する');
    assert.equal(await preview.getByRole('button', { name: 'この内容を送る' }).isDisabled(), true);
    await preview.locator('[data-agent-synthetic]').check();
    await preview.getByRole('button', { name: 'この内容を送る' }).click();
    await explained.locator('tbody tr').first().waitFor();
    assert.deepEqual(explainRequests, [{ check_id: checkId }, { check_id: checkId, confirm: { payload_sha256: 'b'.repeat(64), synthetic_only: true } }]);
    const unsupported = explained.locator('tr[data-explained-status="unsupported"]');
    assert.match(await unsupported.locator('td').nth(1).innerText(), /基盤が観測できない/);
    assert.match(await unsupported.locator('[data-ai-text]').innerText(), /確認できました <img src=x onerror=alert\(3\)>/);
    assert.match(await explained.innerText(), /説明は判定ではありません/);
    assert.match(await explained.innerText(), /AIによる要約: AIの合成の要約/);
    assert.equal(await coverage.locator('img').count(), 0);
    assert.match(await browserEvidence.innerText(), /操作が未完了となった後の表示/);
    assert.equal(await browserEvidence.locator('img').count(), 0);
    // 再現度の列。札は文字で出し、サービスの名前はHTMLとして解釈しない。
    const fidelityRow = scope => card.locator('tbody tr', { hasText: scope }).locator('td[data-fidelity]');
    for (const [scope, pattern] of [['f-real', /本物と指定.*mysql は本物と指定した/s], ['f-unspecified', /指定なし.*mysql は指定なし/s], ['f-substitute', /代用を経た.*<img src=x onerror=alert\(5\)> は代用/s],
      ['f-box', /箱を経た.*payment は箱/s], ['f-mixed', /代用・箱を経た.*mysql は代用、payment は箱/s], ['f-config', /代用・箱を含む構成.*構成に代用を含む/s], ['f-none', /記録なし/]]) {
      assert.match(await fidelityRow(scope).innerText(), pattern, scope);
    }
    assert.equal(await card.locator('td[data-fidelity] img').count(), 0, 'サービスの名前をHTMLとして実行しない');
    // 箱と代用の並び。名前はHTMLとして解釈しない。
    const ranking = card.locator('[data-stand-in-ranking]');
    assert.match(await ranking.innerText(), /対象の条件7件。合成の注記/);
    assert.match(await ranking.innerText(), /数えなかった判定：2件/);
    const first = await ranking.locator('[data-stand-in]').first().innerText(), second = await ranking.locator('[data-stand-in]').nth(1).innerText();
    assert.match(first, /<i>mysql<\/i>（代用）：代用のため、本物では前提が外れる条件がある（合成）。観測の経路上で使った条件：2件（f-substitute、f-mixed）。構成に含むだけの条件：1件（f-config）。/);
    assert.match(second, /payment（箱）：箱のため、中身は確かめていない（合成）。構成に含むだけの条件：1件（f-box）。/);
    assert.doesNotMatch(second, /観測の経路上で使った条件/, '0件の部分は出さない');
    assert.doesNotMatch(await ranking.innerText(), /。。|（）/, '句点を重ねず、空の括弧を出さない');
    assert.equal(await ranking.locator('i').count(), 0, '名前をタグとして解釈しない');
    assert.match(await page.locator('[data-result-questions]').innerText(), /想定した保存先はどこか/);
    assert.doesNotMatch(await page.locator('[data-result-questions]').innerText(), /回答済みの質問/);
    assert.match(await browserEvidence.innerText(), /mysql \/ openemr \/ form_soap/);
    assert.match(await browserEvidence.innerText(), /HTTP 200（操作 save-soap）/);
    assert.match(await browserEvidence.innerText(), /書き込みまでの経路を証明するものではありません/);
    // 画面の構造の記録がない試行を、画面が空だったとは表示しない。全件のHTTPの記録は文字として表示する。
    assert.match(await browserEvidence.locator('[data-screen-record]').innerText(), /記録はありません。画面が空だったことを示すものではありません/);
    // 折りたたみの中にあるため、描画された文字ではなく要素の文字を読む。
    assert.match(await browserEvidence.locator('[data-http-exchanges]').textContent(), /POST \/<img src=x onerror=alert\(4\)>/);
    assert.match(await browserEvidence.locator('[data-http-exchanges]').textContent(), /本文とクエリ文字列は記録していません/);
    const rows = browserEvidence.locator('tbody tr');
    const subjective = rows.filter({ hasText: 'soap-subjective' });
    assert.match(await subjective.innerText(), /読み取りが正常終了した/);
    await subjective.locator('summary').first().click();
    assert.match(await subjective.innerText(), /<img src=x onerror=alert\(1\)>/);
    assert.equal(await subjective.locator('img').count(), 0, 'DBの値をHTMLとして実行しない');
    await subjective.locator('summary').last().click();
    assert.match(await subjective.innerText(), /synthetic-value/);
    const objective = rows.filter({ hasText: 'soap-objective' });
    await objective.locator('summary').last().click();
    assert.match(await objective.innerText(), /該当する行なし/);
    assert.match(await rows.filter({ hasText: 'soap-assessment' }).innerText(), /読み取りに失敗した/);
    assert.equal(await rows.filter({ hasText: 'soap-assessment' }).locator('summary').count(), 0, '失敗時の出力を読み取り値として扱わない');
    assert.match(await rows.filter({ hasText: 'soap-plan' }).innerText(), /読み取りを実行できなかった/);
    assert.match(await rows.filter({ hasText: 'soap-identity' }).innerText(), /記録なし/);
    assert.match(await rows.filter({ hasText: '終了状態不明' }).innerText(), /終了状態は記録されていない/);
    const visit = rows.filter({ hasText: '出力の記録なし' });
    await visit.locator('summary').click();
    assert.match(await visit.innerText(), /値は記録されていない/);
    assert.doesNotMatch(await visit.innerText(), /該当する行なし/);
    assert.match(await traffic.innerText(), /外部通信を遮断する設定を確認した/);
    assert.match(await traffic.innerText(), /アプリの処理の失敗件数ではありません/);
    assert.match(await traffic.innerText(), /mysqlの中継ログは一部未観測/);
    const cells = await traffic.locator('tbody tr').first().locator('td').allTextContents();
    assert.deepEqual(cells, ['openemr', 'mysql', '4件', '1件', '2件', '1,234', '0']);
    assert.match(await traffic.locator('tbody tr').nth(1).innerText(), /未記録/);
    assert.equal(await traffic.locator('img').count(), 0, '取得した文字をHTMLとして実行しない');
    assert.match(await traffic.innerText(), /<img src=x onerror=alert\(1\)>/);
    const soap = recovery.locator('tbody tr', { hasText: '故障中は読めなかった' });
    assert.match(await soap.locator('td').nth(2).innerText(), /行数は不明/);
    assert(!/0行/.test(await soap.locator('td').nth(2).innerText()), '読めなかった行数を0行にしない');
    assert.match(await soap.locator('td').nth(3).innerText(), /^0行/);
    assert.match(await soap.innerText(), /復旧後に読み出せた/);
    assert.equal(await recovery.locator('tbody tr', { hasText: 'server-read' }).getByText('行数は不明', { exact: true }).count(), 0, 'HTTP応答にDB行数を付けない');
    assert.match(await recovery.innerText(), /0ms/);
    assert.match(await recovery.innerText(), /故障中の判定は変更しません/);
    assert.equal(await card.locator('.verdict').getAttribute('data-verdict'), 'not_satisfied', '復旧できても故障中の失敗判定を成功にしない');
    await page.screenshot({ path: join(output, 'result-observations.png'), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), '表があっても390px幅の画面全体を横にはみ出さない');
    await page.screenshot({ path: join(output, 'result-observations-mobile.png'), fullPage: true });
    await page.setViewportSize({ width: 1440, height: 1000 });

    raw.execution.containers.egress_confirmed = false;
    const recovered = raw.execution.trial.recovery;
    recovered.effective = false; recovered.services[0].ready = false; recovered.services[0].ready_after_ms = null; recovered.changes = [];
    await reload();
    assert.match(await traffic.innerText(), /遮断を指定したが、設定を確認できていない/);
    assert.match(await recovery.innerText(), /故障の解除後の状態を確認できていない/);
    assert.match(await recovery.innerText(), /準備できていない/);
    assert.match(await recovery.innerText(), /比較は記録されていません/);
    recovered.attempted = false; await reload();
    assert.match(await recovery.innerText(), /故障の解除は試みていません/);

    raw.execution.containers.egress = 'allowed'; raw.execution.containers.traffic = [];
    await reload();
    assert.match(await traffic.innerText(), /外部通信を許可した/);
    assert.match(await traffic.innerText(), /通信がなかったことを示すものではありません/);

    delete raw.execution.containers.egress; delete raw.execution.containers.egress_confirmed;
    delete raw.execution.containers.traffic; delete raw.execution.containers.traffic_note; delete raw.execution.trial.recovery;
    delete raw.execution.containers.database_reads; delete raw.execution.containers.database_reads_before; delete raw.execution.containers.browser;
    await reload();
    assert.match(await traffic.innerText(), /外部通信の方針は未記録/);
    assert.match(await traffic.innerText(), /接続の集計は記録されていません/);
    assert.equal(await recovery.count(), 0, '旧記録に復旧を実施したと表示しない');
    assert.match(await browserEvidence.innerText(), /記録なし/);
    assert.doesNotMatch(await browserEvidence.innerText(), /読み取りが正常終了した/, '旧記録の欠落を成功として表示しない');
    raw.execution.recipe.trial.recovery = { ready_timeout_ms: 1000 }; await reload();
    assert.match(await recovery.innerText(), /復旧結果は記録されていません/);
    delete evidence.summary.stand_in_ranking; await reload();
    assert.equal(await card.locator('[data-stand-in-ranking]').count(), 0, '並びがない結果では出さない');
    delete raw.execution;
    await reload();
    assert.equal(await browserEvidence.count(), 0);
    assert.equal(await traffic.count(), 0); assert.equal(await recovery.count(), 0);
    assert.equal(await card.locator('.verdict').getAttribute('data-verdict'), 'not_satisfied', '実行記録のない旧形式でも判定を保持する');
  } finally {
    await page.unroute('**/api/v1/case');
  }
}

// この表示の確認にはDockerを要しない。読取記録と確認項目は実Rust APIで準備する。
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const root = resolve(import.meta.dirname, '..'), temp = await mkdtemp(join(tmpdir(), 'mugiurushi-result-ui-'));
  const output = join(root, 'test-results'), data = join(temp, 'app');
  const recipe = JSON.parse(await readFile(join(root, 'examples/openemr-browser/soap-recipe.json'), 'utf8'));
  const source = recipe.source, checkId = 'synthetic-result-check';
  await mkdir(join(data, 'snapshots', source.repository), { recursive: true }); await mkdir(output, { recursive: true });
  await writeFile(join(data, 'snapshots', source.repository, source.commit + '.json'), JSON.stringify({
    schema: 1, fullName: source.repository, reference: source.commit, commit: source.commit,
    inventory: [{ path: source.path, mode: '100644' }], files: { [source.path]: '# 合成の読取記録。実OpenEMRのコードではありません。\n' }, omitted: [],
  }));
  const child = spawn(process.env.REVIEW_BINARY || join(root, 'target/debug/mugiurushi'), ['app', data, '--port', '0'], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
  let browser;
  try {
    const url = await new Promise((accept, reject) => {
      let stdout = '', stderr = ''; const timer = setTimeout(() => reject(Error(stderr || '起動待ちの上限')), 15000);
      child.stderr.on('data', chunk => stderr += chunk);
      child.stdout.on('data', chunk => { stdout += chunk; const match = /http:\/\/127\.0\.0\.1:\d+/.exec(stdout); if (match) { clearTimeout(timer); accept(match[0]); } });
      child.once('error', error => { clearTimeout(timer); reject(error); });
      child.once('exit', () => { clearTimeout(timer); reject(Error(stderr || 'サーバーが終了した')); });
    });
    browser = await chromium.launch({ headless: true, executablePath: process.env.REVIEW_BROWSER_EXECUTABLE || undefined, args: ['--no-sandbox'] });
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } }); page.setDefaultTimeout(10000);
    const errors = []; page.on('pageerror', error => errors.push(error.message));
    await page.goto(url + '/workbench');
    const headers = { 'X-Review-Token': await page.locator('meta[name=review-token]').getAttribute('content') };
    const view = async () => { const response = await page.request.get(url + '/api/v1/case', { headers }); assert.equal(response.status(), 200); return response.json(); };
    const initial = await view();
    const added = await page.request.post(url + '/api/v1/change', { headers, data: {
      expected_revision: initial.workspace.revision, actor: '合成の試験担当', reason: '結果表示を確認する', action: { op: 'add_check', check: {
        id: checkId, version: 1, text: '合成の故障中と復旧後の記録を比較する', origin: '表示の合成試験', source, rule: 'manual_only', dependencies: [], questions: [],
      } },
    } });
    assert.equal(added.status(), 200, await added.text());
    const baseView = await view();
    await verifyResultObservations(page, { url, baseView, recipe, checkId, output });
    assert.deepEqual(await view(), baseView, '表示確認で保存済みの判定・証拠を書き換えない');
    assert.deepEqual(errors, []);
    console.log('通信・故障解除・未観測と0行・旧記録・判定の保持・390px幅・HTMLとして解釈しない表示を確認。対象アプリの実行は未実施。');
  } catch (error) {
    await browser?.contexts()[0]?.pages()[0]?.screenshot({ path: join(output, 'result-observations-failure.png'), fullPage: true }).catch(() => {});
    throw error;
  } finally {
    child.kill('SIGTERM'); await browser?.close(); await rm(temp, { recursive: true, force: true });
  }
}
