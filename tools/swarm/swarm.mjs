#!/usr/bin/env node
// /swarm の実行を管理する。作業ツリーの用意、担当の範囲と依存の検査、試験の繰り返し、Codex のレビュー、統合。
// 使い方:
//   node tools/swarm/swarm.mjs check-plan <plan.json>    計画を検査するだけ
//   node tools/swarm/swarm.mjs prepare <plan.json>       計画を写し、タスクごとの作業ツリーとブランチを作る
//   node tools/swarm/swarm.mjs verify <run> <task>        担当の範囲・新しい依存・試験（繰り返し）を確かめる
//   node tools/swarm/swarm.mjs review <run> <task>        タスクの差分を Codex（OpenAI）にレビューさせる
//   node tools/swarm/swarm.mjs integrate <run>            依存の順に統合し、全体の試験を繰り返す
//   node tools/swarm/swarm.mjs status <run>               記録を表示する
//   node tools/swarm/swarm.mjs clean <run>                作業ツリーとブランチを消す
// 記録は .swarm/runs/<run>/ に置く（.gitignore の対象）。main へのマージや push はしない。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import * as lib from './lib.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const swarmDir = path.join(root, '.swarm');
const runDir = run => path.join(swarmDir, 'runs', run);
const worktree = (run, task) => path.join(swarmDir, 'worktrees', lib.worktreeName(run, task));
const config = () => JSON.parse(fs.readFileSync(path.join(root, '.claude/swarm/config.json'), 'utf8'));
const git = (args, cwd = root) => execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8', maxBuffer: 256 << 20 }).trim();
// ファイルの一覧は NUL で区切って受け取る。改行区切りでは、core.quotePath によって日本語などの名前が引用された形になる。
// 名前の中の * や ? は、パターンではなくそのままの名前として扱う。
const gitPaths = args => execFileSync('git', ['-C', root, '--literal-pathspecs', ...args], { encoding: 'utf8', maxBuffer: 256 << 20 }).split('\0').filter(Boolean);
const readJson = p => JSON.parse(fs.readFileSync(p, 'utf8'));
const writeJson = (p, v) => { fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(p, JSON.stringify(v, null, 2) + '\n'); };
const fail = msg => { console.error(msg); process.exit(1); };

function loadPlan(run) {
  if (!lib.ID.test(run || '')) fail('run の ID が不正');
  const p = path.join(runDir(run), 'plan.json');
  if (!fs.existsSync(p)) fail(`計画がない: ${p}（先に prepare する）`);
  return readJson(p);
}
function taskOf(plan, id) {
  const t = plan.tasks.find(x => x.id === id);
  if (!t) fail(`タスク ${id} は計画にない`);
  return t;
}
function checkPlanFile(file) {
  const plan = readJson(file);
  const errors = lib.validatePlan(plan);
  if (errors.length) fail(`計画に誤りがある:\n- ${errors.join('\n- ')}`);
  return plan;
}

/** 試験のコマンドを、固定した環境で、作業ツリーの中で repeat 回実行する。毎回の終了コードを返す。 */
function runChecks(commands, cwd, repeat) {
  const cfg = config();
  const env = { ...process.env };
  for (const [k, v] of Object.entries(cfg.env || {})) env[k] = v.replaceAll('{root}', root);
  const results = [];
  for (const command of commands) {
    const codes = [];
    let tail = '';
    for (let i = 0; i < repeat; i++) {
      const r = spawnSync('bash', ['-c', command], { cwd, env, encoding: 'utf8', maxBuffer: 256 << 20 });
      codes.push(r.status ?? -1);
      tail = `${r.stdout || ''}${r.stderr || ''}`.split('\n').slice(-15).join('\n');
    }
    const ok = codes.every(c => c === 0);
    const stable = codes.every(c => c === codes[0]);
    results.push({ command, codes, ok, stable, tail: ok ? '' : tail });
  }
  return results;
}

/** ある版のファイルのツリーの項目（モードと内容の識別子）。ファイルがなければ null。実行権限だけの変更も区別する。 */
function entry(rev, file) {
  const r = spawnSync('git', ['-C', root, '--literal-pathspecs', 'ls-tree', '-z', '--full-tree', rev, '--', file], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const item = r.stdout.split('\0').find(x => x.endsWith(`\t${file}`));
  return item ? item.slice(0, item.indexOf('\t')) : null;
}

/** 基準の版からある版までに変わったファイル。名前の変更は、元のファイルの削除と新しいファイルの追加として数える。 */
const changedFiles = (base, rev) => gitPaths(['diff', '-z', '--name-only', '--no-renames', `${base}...${rev}`]);

/**
 * タスクの変更を、自身の変更と依存先から取り込んだ変更に分ける。名前の変更は、元のファイルの削除と新しいファイルの追加として数える
 * （移動元が担当の外なら、担当の外を消したことになるため）。依存先は、verify を通った版だけを使う。
 * 依存先の検証した版を取り込んだ後に、依存先の変更を基準の版へ戻した操作も、自身の変更に数える。
 */
function changesOf(plan, id, head) {
  const changed = changedFiles(plan.base, head);
  const deps = lib.transitiveDeps(plan, id).flatMap(d => {
    const p = path.join(runDir(plan.run), 'results', `${d}.verify.json`);
    const v = fs.existsSync(p) ? readJson(p) : null;
    if (!v?.ok) return [];
    const merged = spawnSync('git', ['-C', root, 'merge-base', '--is-ancestor', v.head, head]).status === 0;
    return [{ id: d, head: v.head, owns: taskOf(plan, d).owns, merged, changes: merged ? changedFiles(plan.base, v.head) : [] }];
  });
  return { ...lib.splitInherited(changed, head, deps, entry), deps };
}

/** ある版の src/ の Rust のファイルを読む。 */
function rustFilesAt(rev) {
  const list = gitPaths(['ls-tree', '-z', '-r', '--name-only', rev, '--', 'src']).filter(p => p.endsWith('.rs'));
  return list.map(p => ({ path: p, source: git(['show', `${rev}:${p}`]) }));
}

const [cmd, ...args] = process.argv.slice(2);

if (cmd === 'check-plan') {
  const plan = checkPlanFile(args[0] || fail('計画のファイルを指定する'));
  console.log(`計画は通った: ${plan.run}（タスク ${plan.tasks.length} 件、順序 ${lib.topoOrder(plan.tasks).order.join(' → ')}）`);
} else if (cmd === 'prepare') {
  const plan = checkPlanFile(args[0] || fail('計画のファイルを指定する'));
  if (fs.existsSync(runDir(plan.run))) fail(`run ${plan.run} はすでにある（clean するか、別の run の ID にする）`);
  if (git(['status', '--porcelain', '--untracked-files=no'])) fail('作業ツリーに、コミットしていない変更がある。基準の版を決められない');
  const base = git(['rev-parse', 'HEAD']);
  writeJson(path.join(runDir(plan.run), 'plan.json'), { ...plan, base, prepared_at: new Date().toISOString() });
  for (const t of plan.tasks) {
    git(['worktree', 'add', '-q', '-b', lib.branchName(plan.run, t.id), worktree(plan.run, t.id), base]);
    console.log(`${t.id}: ${path.relative(root, worktree(plan.run, t.id))}（ブランチ ${lib.branchName(plan.run, t.id)}）`);
  }
  console.log(`基準の版 ${base.slice(0, 12)}。記録 ${path.relative(root, runDir(plan.run))}/`);
} else if (cmd === 'verify') {
  const [run, id] = args;
  const plan = loadPlan(run);
  const t = taskOf(plan, id);
  const wt = worktree(run, id);
  const report = { task: id, at: new Date().toISOString(), problems: [] };
  const dirty = git(['status', '--porcelain'], wt);
  if (dirty) report.problems.push(`コミットしていない変更がある:\n${dirty}`);
  const head = git(['rev-parse', 'HEAD'], wt);
  report.head = head;
  const { own: changed, inherited, deps } = changesOf(plan, id, head);
  report.changed = changed;
  report.inherited = inherited;
  if (changed.length === 0) report.problems.push('基準の版から、このタスク自身の変更がない');
  const outside = lib.outOfScope(changed, t.owns);
  if (outside.length) report.problems.push(`担当の外の変更: ${outside.join('、')}（依存先から取り込んだ変更なら、依存先を先に verify する）`);
  if (changed.some(f => f.startsWith('src/') && f.endsWith('.rs'))) {
    // 依存先が持ち込んだ依存は、依存先の verify で確かめている。基準の版と依存先の版にある依存を、既にあるものとして扱う。
    const known = new Set([plan.base, ...deps.map(d => d.head)].flatMap(rev => [...lib.rustEdges(rustFilesAt(rev))]));
    const newEdges = lib.undeclaredNewEdges(known, lib.rustEdges(rustFilesAt(head)), t.allowed_new_dependencies);
    report.new_dependencies = newEdges;
    if (newEdges.length) report.problems.push(`計画で宣言していないモジュール間の依存: ${newEdges.join('、')}`);
  }
  const repeat = config().repeat ?? 2;
  report.checks = runChecks(t.checks, wt, repeat);
  for (const c of report.checks) {
    if (!c.stable) report.problems.push(`試験の結果が実行ごとに違う（決定論的でない）: ${c.command} → ${c.codes.join(', ')}`);
    else if (!c.ok) report.problems.push(`試験が通らない: ${c.command}（終了コード ${c.codes[0]}）\n${c.tail}`);
  }
  report.ok = report.problems.length === 0;
  writeJson(path.join(runDir(run), 'results', `${id}.verify.json`), report);
  console.log(report.ok ? `${id}: 通った（変更 ${changed.length} ファイル、試験 ${t.checks.length} 件 × ${repeat} 回）` : `${id}: 通らない\n- ${report.problems.join('\n- ')}`);
  process.exit(report.ok ? 0 : 1);
} else if (cmd === 'review' && (process.env.HTTPS_PROXY || process.env.https_proxy) && !process.env.NODE_USE_ENV_PROXY) {
  // Node の fetch は、既定では HTTPS_PROXY を使わない。プロキシが資格情報を入れる環境では、
  // プロキシを通らないと鍵のない要求になるので、プロキシを使う設定で自分を起動し直す。
  const r = spawnSync(process.execPath, [fileURLToPath(import.meta.url), cmd, ...args], { stdio: 'inherit', env: { ...process.env, NODE_USE_ENV_PROXY: '1', NODE_NO_WARNINGS: '1' } });
  process.exit(r.status ?? 1);
} else if (cmd === 'review') {
  const [run, id] = args;
  const plan = loadPlan(run);
  const t = taskOf(plan, id);
  const cfg = config().review;
  const head = git(['rev-parse', 'HEAD'], worktree(run, id));
  // 依存先から取り込んだ変更は、依存先のレビューで見ているので送らない。
  const files = changesOf(plan, id, head).own;
  const sent = files.filter(f => !lib.isSecretPath(f));
  const skipped = files.filter(f => lib.isSecretPath(f));
  if (sent.length === 0) fail('レビューに送る変更がない');
  const diff = git(['--literal-pathspecs', 'diff', '--no-renames', `${plan.base}...${head}`, '--', ...sent]);
  const { request, truncated } = lib.buildReviewRequest(t, diff, { model: cfg.model, maxBytes: cfg.max_diff_bytes });
  // 鍵は環境変数から読む。この会話の環境では、プロキシが api.openai.com への要求に資格情報を入れるので、ダミーでよい。
  const key = process.env.OPENAI_API_KEY || 'proxy-injected';
  const res = await fetch(cfg.endpoint, { method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${key}` }, body: JSON.stringify(request) });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) fail(`Codex のレビューに失敗した: HTTP ${res.status} ${json?.error?.message || ''}`);
  const findings = lib.parseReview(json);
  const record = { task: id, head, at: new Date().toISOString(), model: json.model || cfg.model, response_id: json.id, usage: json.usage, truncated, sent_files: sent, skipped_files: skipped, findings };
  writeJson(path.join(runDir(run), 'results', `${id}.review.json`), record);
  console.log(`${id}: Codex の指摘 ${findings.length} 件（high ${findings.filter(f => f.severity === 'high').length}、medium ${findings.filter(f => f.severity === 'medium').length}）${truncated ? '。差分は途中で切った' : ''}`);
  for (const f of findings) console.log(`- [${f.severity}] ${f.file}:${f.line} ${f.summary}`);
} else if (cmd === 'integrate') {
  const [run] = args;
  const plan = loadPlan(run);
  const order = lib.topoOrder(plan.tasks).order;
  for (const id of order) {
    const v = path.join(runDir(run), 'results', `${id}.verify.json`);
    if (!fs.existsSync(v) || !readJson(v).ok) fail(`${id} が verify を通っていない`);
    const head = git(['rev-parse', lib.branchName(run, id)]);
    if (readJson(v).head !== head) fail(`${id} は verify の後に変わっている。verify をやり直す`);
  }
  const wt = path.join(swarmDir, 'worktrees', `${run}--_integration`);
  const branch = lib.integrationBranch(run);
  // 統合のブランチと作業ツリーは、タスクのブランチから毎回作り直せる。前の統合が残っていれば消してから作る。
  if (fs.existsSync(wt)) spawnSync('git', ['-C', root, 'worktree', 'remove', '--force', wt]);
  spawnSync('git', ['-C', root, 'worktree', 'prune']);
  spawnSync('git', ['-C', root, 'branch', '-D', branch], { stdio: 'ignore' });
  git(['worktree', 'add', '-q', '-b', branch, wt, plan.base]);
  const report = { at: new Date().toISOString(), branch, order, merged: [], problems: [] };
  for (const id of order) {
    const r = spawnSync('git', ['-C', wt, 'merge', '--no-ff', '-q', '-m', `swarm ${run}: ${id}`, lib.branchName(run, id)], { encoding: 'utf8' });
    if (r.status !== 0) {
      spawnSync('git', ['-C', wt, 'merge', '--abort']);
      report.problems.push(`${id} の統合で衝突した:\n${r.stdout}${r.stderr}`);
      break;
    }
    report.merged.push(id);
  }
  if (report.problems.length === 0) {
    const cfg = config();
    report.checks = runChecks(cfg.integrate_checks, wt, cfg.repeat ?? 2);
    for (const c of report.checks) {
      if (!c.stable) report.problems.push(`全体の試験の結果が実行ごとに違う: ${c.command} → ${c.codes.join(', ')}`);
      else if (!c.ok) report.problems.push(`全体の試験が通らない: ${c.command}（終了コード ${c.codes[0]}）\n${c.tail}`);
    }
  }
  report.ok = report.problems.length === 0;
  report.head = git(['rev-parse', 'HEAD'], wt);
  writeJson(path.join(runDir(run), 'results', 'integrate.json'), report);
  console.log(report.ok ? `統合できた: ブランチ ${branch}（${report.merged.join(' → ')}）` : `統合できない\n- ${report.problems.join('\n- ')}`);
  process.exit(report.ok ? 0 : 1);
} else if (cmd === 'status') {
  const [run] = args;
  const plan = loadPlan(run);
  console.log(`${run}: ${plan.goal}（基準 ${plan.base.slice(0, 12)}）`);
  for (const t of plan.tasks) {
    const res = kind => { const p = path.join(runDir(run), 'results', `${t.id}.${kind}.json`); return fs.existsSync(p) ? readJson(p) : null; };
    const v = res('verify'), r = res('review');
    console.log(`- ${t.id}: verify ${v ? (v.ok ? '通った' : '通らない') : '未実行'}、review ${r ? `指摘 ${r.findings.length} 件` : '未実行'}`);
  }
} else if (cmd === 'clean') {
  const [run] = args;
  const plan = loadPlan(run);
  for (const id of [...plan.tasks.map(t => t.id), '_integration']) {
    const wt = path.join(swarmDir, 'worktrees', `${run}--${id}`);
    if (fs.existsSync(wt)) spawnSync('git', ['-C', root, 'worktree', 'remove', '--force', wt]);
    const br = id === '_integration' ? lib.integrationBranch(run) : lib.branchName(run, id);
    spawnSync('git', ['-C', root, 'branch', '-D', br], { stdio: 'ignore' });
  }
  fs.rmSync(runDir(run), { recursive: true, force: true });
  console.log(`${run} の作業ツリー・ブランチ・記録を消した`);
} else {
  fail('使い方: swarm.mjs check-plan|prepare <plan.json> / verify|review <run> <task> / integrate|status|clean <run>');
}
