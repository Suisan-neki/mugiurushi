// /swarm の決まりの試験。ネットワークと Docker を使わず、一時的な git のリポジトリで CLI を動かす。
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import * as lib from './lib.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));

const task = (id, owns, extra = {}) => ({ id, title: `${id} を作る`, owns, checks: ['true'], ...extra });
const plan = tasks => ({ run: 'demo', goal: '架空の機能', tasks });

test('担当の指定は相対パスとディレクトリだけを受け付け、予約したパスを拒む', () => {
  for (const ok of ['src/substitute.rs', 'src/reader/', 'tests/substitute.rs']) assert.equal(lib.ownError(ok), null, ok);
  for (const bad of ['/etc/passwd', '../x', 'src/*.rs', 'src//x', '.swarm/runs/', '.claude/settings.json', '.github/', '.claude', 'src\\x', '']) {
    assert.notEqual(lib.ownError(bad), null, bad);
  }
});

test('担当の重なりは、同じパスとディレクトリの包含で決まる', () => {
  assert.equal(lib.overlaps('src/reader/', 'src/reader/code.rs'), true);
  assert.equal(lib.overlaps('src/reader/code.rs', 'src/reader/'), true);
  assert.equal(lib.overlaps('src/a.rs', 'src/a.rs'), true);
  assert.equal(lib.overlaps('src/reader/', 'src/reader2/'), false);
  assert.equal(lib.overlaps('src/a.rs', 'src/a.rs.bak'), false);
  assert.equal(lib.inScope('src/reader/x.rs', ['src/reader/']), true);
  assert.equal(lib.inScope('src/readerx.rs', ['src/reader/']), false);
});

test('計画の検査：重なり・存在しない依存・循環・空の試験を見つける', () => {
  assert.deepEqual(lib.validatePlan(plan([task('a', ['src/a.rs']), task('b', ['src/b.rs'], { depends_on: ['a'] })])), []);
  const overlap = lib.validatePlan(plan([task('a', ['src/']), task('b', ['src/b.rs'])]));
  assert.ok(overlap.some(e => e.includes('担当が重なる')), overlap.join('\n'));
  assert.ok(lib.validatePlan(plan([task('a', ['x'], { depends_on: ['zzz'] })])).some(e => e.includes('zzz')));
  const cycle = lib.validatePlan(plan([task('a', ['x'], { depends_on: ['b'] }), task('b', ['y'], { depends_on: ['a'] })]));
  assert.ok(cycle.some(e => e.includes('循環')), cycle.join('\n'));
  assert.ok(lib.validatePlan(plan([task('a', ['x'], { checks: [] })])).some(e => e.includes('checks')));
  assert.ok(lib.validatePlan(plan([task('A', ['x'])])).some(e => e.includes('id')));
  assert.ok(lib.validatePlan({ ...plan([task('a', ['x'])]), run: '../escape' }).some(e => e.includes('run')));
  // 作業ツリーの名前は <run>--<task> なので、ハイフンを続けた ID と、先頭・末尾のハイフンは受け付けない。
  assert.ok(lib.validatePlan({ ...plan([task('a', ['x'])]), run: 'demo--x' }).some(e => e.includes('run')));
  for (const bad of ['a--b', '-a', 'a-']) assert.ok(lib.validatePlan(plan([task(bad, ['x'])])).some(e => e.includes('id')), bad);
  assert.deepEqual(lib.validatePlan({ ...plan([task('a-b', ['x'])]), run: 'demo-x' }), []);
});

test('依存の順は、依存先を先に置き、それ以外は書かれた順を保つ', () => {
  const r = lib.topoOrder([task('c', ['c'], { depends_on: ['a'] }), task('a', ['a']), task('b', ['b'])]);
  assert.deepEqual(r.order, ['a', 'c', 'b']);
});

test('Rust のモジュール間の依存を読み、宣言のない新しい依存だけを返す', () => {
  assert.equal(lib.rustModuleOf('src/reader/repository_map/code.rs'), 'reader');
  assert.equal(lib.rustModuleOf('src/trial.rs'), 'trial');
  assert.equal(lib.rustModuleOf('src/lib.rs'), null);
  assert.equal(lib.rustModuleOf('tests/x.rs'), null);
  const refs = lib.rustReferences('use crate::{browser::Probe, trial::{self, Check}, self};\nlet x = crate::container::run();\n// crate::commented_out');
  assert.deepEqual([...refs].sort(), ['browser', 'container', 'trial']);
  const base = lib.rustEdges([{ path: 'src/trial.rs', source: 'use crate::browser::X;' }]);
  const head = lib.rustEdges([
    { path: 'src/trial.rs', source: 'use crate::browser::X; use crate::trial::Y; use crate::reader::Z;' },
    { path: 'src/substitute.rs', source: 'use crate::execution::Recipe;' },
  ]);
  assert.deepEqual(lib.undeclaredNewEdges(base, head), ['substitute->execution', 'trial->reader']);
  assert.deepEqual(lib.undeclaredNewEdges(base, head, [['substitute', 'execution']]), ['trial->reader']);
});

test('フックは、作業ツリーの担当の外と .swarm/ の記録への書き込みを止め、それ以外は止めない', () => {
  const root = '/repo';
  const plans = run => (run === 'demo' ? plan([task('a', ['src/a.rs', 'tests/'])]) : null);
  const at = p => lib.guardDecision(root, path.join(root, p), plans);
  assert.equal(at('.swarm/worktrees/demo--a/src/a.rs').allow, true);
  assert.equal(at('.swarm/worktrees/demo--a/tests/new.rs').allow, true);
  assert.equal(at('.swarm/worktrees/demo--a/src/b.rs').allow, false);
  assert.equal(at('.swarm/worktrees/demo--zzz/src/a.rs').allow, false);
  assert.equal(at('.swarm/worktrees/other--a/src/a.rs').allow, false);
  assert.equal(at('.swarm/runs/demo/plan.json').allow, false);
  assert.equal(at('src/b.rs').allow, true);
  // .. で作業ツリーの外へ出るパスも、解決した後の場所で判定する。
  assert.equal(at('.swarm/worktrees/demo--a/../../runs/demo/plan.json').allow, false);
});

test('Codex へ送らないファイルと、レビューの依頼・応答の形', () => {
  for (const p of ['.env', 'config/.env.local', 'certs/server.pem', 'data/app/ai.json', 'evaluations/x/summary.json']) assert.equal(lib.isSecretPath(p), true, p);
  for (const p of ['.env.example', 'src/lib.rs', 'docs/data.md']) assert.equal(lib.isSecretPath(p), false, p);
  const { request, truncated } = lib.buildReviewRequest(task('a', ['src/a.rs']), 'x'.repeat(50), { model: 'm', maxBytes: 10 });
  assert.equal(truncated, true);
  assert.equal(request.model, 'm');
  assert.ok(request.input.includes('10 バイトで切った'));
  assert.equal(request.text.format.type, 'json_schema');
  const findings = lib.parseReview({ output: [{ type: 'message', content: [{ type: 'output_text', text: '{"findings":[{"severity":"high","file":"src/a.rs","line":3,"summary":"架空の指摘"}]}' }] }] });
  assert.equal(findings[0].severity, 'high');
  assert.throws(() => lib.parseReview({ output: [] }));
});

// 一時的なリポジトリに swarm の道具を置き、CLI を最初から最後まで動かす。
function fixtureRepo() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'swarm-test-'));
  const run = (...a) => execFileSync('git', ['-C', dir, ...a], { encoding: 'utf8' });
  run('init', '-q', '-b', 'main');
  run('config', 'user.email', 'swarm@example.invalid');
  run('config', 'user.name', 'swarm test');
  run('config', 'commit.gpgsign', 'false');
  fs.mkdirSync(path.join(dir, 'tools/swarm'), { recursive: true });
  for (const f of ['lib.mjs', 'swarm.mjs']) fs.copyFileSync(path.join(here, f), path.join(dir, 'tools/swarm', f));
  fs.mkdirSync(path.join(dir, '.claude/swarm'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.claude/swarm/config.json'), JSON.stringify({ repeat: 2, env: { TZ: 'UTC' }, integrate_checks: ['test -f src/a.txt && test -f src/b.txt'], review: { model: 'm', endpoint: 'http://127.0.0.1:9/' } }));
  fs.writeFileSync(path.join(dir, '.gitignore'), '/.swarm/\n');
  fs.mkdirSync(path.join(dir, 'src'));
  fs.writeFileSync(path.join(dir, 'src/base.txt'), 'base\n');
  fs.writeFileSync(path.join(dir, 'src/outside.txt'), 'どのタスクの担当でもないファイル\n');
  run('add', '-A');
  run('commit', '-q', '-m', 'base');
  const cli = (...a) => spawnSync('node', [path.join(dir, 'tools/swarm/swarm.mjs'), ...a], { cwd: dir, encoding: 'utf8' });
  const commitIn = (wt, file, text) => {
    fs.mkdirSync(path.dirname(path.join(wt, file)), { recursive: true });
    fs.writeFileSync(path.join(wt, file), text);
    execFileSync('git', ['-C', wt, 'add', '-A']);
    execFileSync('git', ['-C', wt, '-c', 'commit.gpgsign=false', 'commit', '-q', '-m', file]);
  };
  return { dir, cli, commitIn };
}

test('CLI：担当の外の変更と、実行ごとに違う試験は verify で止まり、正しい変更は統合できる', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    const planFile = path.join(dir, '..', `${path.basename(dir)}-plan.json`);
    fs.writeFileSync(planFile, JSON.stringify({
      run: 'demo', goal: '架空の2つのファイルを足す', tasks: [
        task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] }),
        // 1回目と2回目で結果が変わる試験（実行の回数を、作業ツリーの外のファイルで数える）。
        task('b', ['src/b.txt'], { depends_on: ['a'], checks: [`n=$(cat ${dir}-count 2>/dev/null || echo 0); echo $((n+1)) > ${dir}-count; test $n -eq 0`] }),
      ],
    }));
    let r = cli('prepare', planFile);
    assert.equal(r.status, 0, r.stderr);
    const wt = id => path.join(dir, '.swarm/worktrees', `demo--${id}`);
    assert.ok(fs.existsSync(wt('a')) && fs.existsSync(wt('b')));

    // a：担当の外（src/b.txt）も変えると止まる。
    commitIn(wt('a'), 'src/a.txt', 'a\n');
    commitIn(wt('a'), 'src/b.txt', 'b from a\n');
    r = cli('verify', 'demo', 'a');
    assert.equal(r.status, 1);
    assert.match(r.stdout, /担当の外の変更: src\/b\.txt/);
    // 担当の外の変更を戻すと通る。
    execFileSync('git', ['-C', wt('a'), 'rm', '-q', 'src/b.txt']);
    execFileSync('git', ['-C', wt('a'), '-c', 'commit.gpgsign=false', 'commit', '-q', '-m', 'revert']);
    r = cli('verify', 'demo', 'a');
    assert.equal(r.status, 0, r.stdout + r.stderr);

    // b：試験が1回目だけ通る（決定論的でない）と止まる。
    commitIn(wt('b'), 'src/b.txt', 'b\n');
    r = cli('verify', 'demo', 'b');
    assert.equal(r.status, 1);
    assert.match(r.stdout, /決定論的でない/);

    // verify を通っていないタスクがあると、統合しない。
    r = cli('integrate', 'demo');
    assert.equal(r.status, 1);
    assert.match(r.stderr, /b が verify を通っていない/);

    // b の試験を決定論的なものに差し替えた計画で、もう一度通す（記録の計画は swarm.mjs だけが書くので、clean してやり直す）。
    assert.equal(cli('clean', 'demo').status, 0);
    assert.equal(fs.existsSync(wt('a')), false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(`${dir}-count`, { force: true });
    fs.rmSync(path.join(dir, '..', `${path.basename(dir)}-plan.json`), { force: true });
  }
});

test('CLI：verify を通った2つのタスクを依存の順に統合し、全体の試験を通す', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    const planFile = path.join(dir, '..', `${path.basename(dir)}-plan.json`);
    fs.writeFileSync(planFile, JSON.stringify({ run: 'ok', goal: '架空の2つのファイル', tasks: [task('b', ['src/b.txt'], { depends_on: ['a'], checks: ['test -f src/b.txt'] }), task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] })] }));
    assert.equal(cli('prepare', planFile).status, 0);
    const wt = id => path.join(dir, '.swarm/worktrees', `ok--${id}`);
    commitIn(wt('a'), 'src/a.txt', 'a\n');
    commitIn(wt('b'), 'src/b.txt', 'b\n');
    for (const id of ['a', 'b']) { const r = cli('verify', 'ok', id); assert.equal(r.status, 0, r.stdout + r.stderr); }
    // verify の後に変えると、統合しない。
    commitIn(wt('b'), 'src/b.txt', 'b2\n');
    let r = cli('integrate', 'ok');
    assert.equal(r.status, 1);
    assert.match(r.stderr, /verify の後に変わっている/);
    assert.equal(cli('verify', 'ok', 'b').status, 0);
    r = cli('integrate', 'ok');
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const result = JSON.parse(fs.readFileSync(path.join(dir, '.swarm/runs/ok/results/integrate.json'), 'utf8'));
    assert.deepEqual(result.merged, ['a', 'b']);
    // 統合は main を変えない。
    assert.equal(execFileSync('git', ['-C', dir, 'log', '--oneline', 'main'], { encoding: 'utf8' }).trim().split('\n').length, 1);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(path.join(dir, '..', `${path.basename(dir)}-plan.json`), { force: true });
  }
});

test('フックの実行ファイルは、止めるときに終了コード2と理由を返す', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'swarm-guard-'));
  try {
    fs.mkdirSync(path.join(root, '.swarm/runs/demo'), { recursive: true });
    fs.writeFileSync(path.join(root, '.swarm/runs/demo/plan.json'), JSON.stringify(plan([task('a', ['src/a.rs'])])));
    const hook = file => spawnSync('node', [path.join(here, 'guard.mjs')], { input: JSON.stringify({ tool_name: 'Write', tool_input: { file_path: file }, cwd: root }), env: { ...process.env, CLAUDE_PROJECT_DIR: root }, encoding: 'utf8' });
    let r = hook(path.join(root, '.swarm/worktrees/demo--a/src/b.rs'));
    assert.equal(r.status, 2);
    assert.match(r.stderr, /担当の外/);
    r = hook(path.join(root, '.swarm/worktrees/demo--a/src/a.rs'));
    assert.equal(r.status, 0);
    r = hook(path.join(root, 'README.md'));
    assert.equal(r.status, 0);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

const writePlan = (dir, body) => { const f = path.join(dir, '..', `${path.basename(dir)}-plan.json`); fs.writeFileSync(f, JSON.stringify(body)); return f; };
const cleanup = dir => { fs.rmSync(dir, { recursive: true, force: true }); fs.rmSync(path.join(dir, '..', `${path.basename(dir)}-plan.json`), { force: true }); };
const gitIn = (wt, ...a) => execFileSync('git', ['-C', wt, '-c', 'commit.gpgsign=false', ...a], { encoding: 'utf8' });

test('CLI：担当の外のファイルを担当の中へ名前を変えて移すと、移動元の削除が担当の外として止まる', () => {
  const { dir, cli } = fixtureRepo();
  try {
    assert.equal(cli('prepare', writePlan(dir, { run: 'mv', goal: '架空', tasks: [task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] })] })).status, 0);
    const wt = path.join(dir, '.swarm/worktrees/mv--a');
    gitIn(wt, 'mv', 'src/outside.txt', 'src/a.txt');
    gitIn(wt, 'commit', '-q', '-m', 'move');
    const r = cli('verify', 'mv', 'a');
    assert.equal(r.status, 1, r.stdout);
    assert.match(r.stdout, /担当の外の変更: src\/outside\.txt/);
  } finally { cleanup(dir); }
});

test('CLI：verify を通った依存先から取り込んだ変更は、依存元の担当の外として数えず、取り込んだ後に変えると止める', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    assert.equal(cli('prepare', writePlan(dir, { run: 'dep', goal: '架空', tasks: [
      task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] }),
      task('b', ['src/b.txt'], { depends_on: ['a'], checks: ['test -f src/a.txt && test -f src/b.txt'] }),
    ] })).status, 0);
    const wt = id => path.join(dir, '.swarm/worktrees', `dep--${id}`);
    commitIn(wt('a'), 'src/a.txt', 'a\n');
    // 依存先を verify する前に取り込むと、依存先の変更は依存元の担当の外になる。
    gitIn(wt('b'), 'merge', '-q', '--no-edit', 'swarm/dep/a');
    commitIn(wt('b'), 'src/b.txt', 'b\n');
    let r = cli('verify', 'dep', 'b');
    assert.equal(r.status, 1);
    assert.match(r.stdout, /担当の外の変更: src\/a\.txt.*依存先を先に verify する/);
    assert.equal(cli('verify', 'dep', 'a').status, 0);
    r = cli('verify', 'dep', 'b');
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const result = JSON.parse(fs.readFileSync(path.join(dir, '.swarm/runs/dep/results/b.verify.json'), 'utf8'));
    assert.deepEqual([result.changed, result.inherited], [['src/b.txt'], ['src/a.txt']]);
    // 取り込んだ依存先のファイルを、依存元が書き換えると、担当の外の変更になる。
    commitIn(wt('b'), 'src/a.txt', 'a を b が書き換えた\n');
    r = cli('verify', 'dep', 'b');
    assert.equal(r.status, 1);
    assert.match(r.stdout, /担当の外の変更: src\/a\.txt/);
  } finally { cleanup(dir); }
});

test('CLI：統合の試験が通らなかった後に、同じ run で統合をやり直せる', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    const configFile = path.join(dir, '.claude/swarm/config.json');
    const config = JSON.parse(fs.readFileSync(configFile, 'utf8'));
    fs.writeFileSync(configFile, JSON.stringify({ ...config, integrate_checks: ['test -f src/never.txt'] }));
    // prepare は、コミットしていない変更があると基準の版を決めずに止まるので、設定の変更をコミットしておく。
    gitIn(dir, 'commit', '-q', '-am', '統合の試験を通らないものにする');
    assert.equal(cli('prepare', writePlan(dir, { run: 're', goal: '架空', tasks: [task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] })] })).status, 0);
    commitIn(path.join(dir, '.swarm/worktrees/re--a'), 'src/a.txt', 'a\n');
    assert.equal(cli('verify', 're', 'a').status, 0);
    let r = cli('integrate', 're');
    assert.equal(r.status, 1);
    assert.match(r.stdout, /全体の試験が通らない/);
    fs.writeFileSync(configFile, JSON.stringify({ ...config, integrate_checks: ['test -f src/a.txt'] }));
    r = cli('integrate', 're');
    assert.equal(r.status, 0, r.stdout + r.stderr);
  } finally { cleanup(dir); }
});

test('CLI：取り込んだ依存先のファイルの実行権限だけを変えても、担当の外の変更として止める', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    assert.equal(cli('prepare', writePlan(dir, { run: 'mode', goal: '架空', tasks: [
      task('a', ['src/a.txt'], { checks: ['test -f src/a.txt'] }),
      task('b', ['src/b.txt'], { depends_on: ['a'], checks: ['test -f src/b.txt'] }),
    ] })).status, 0);
    const wt = id => path.join(dir, '.swarm/worktrees', `mode--${id}`);
    commitIn(wt('a'), 'src/a.txt', 'a\n');
    assert.equal(cli('verify', 'mode', 'a').status, 0);
    gitIn(wt('b'), 'merge', '-q', '--no-edit', 'swarm/mode/a');
    commitIn(wt('b'), 'src/b.txt', 'b\n');
    gitIn(wt('b'), 'update-index', '--chmod=+x', 'src/a.txt');
    gitIn(wt('b'), 'commit', '-q', '-m', 'chmod');
    gitIn(wt('b'), 'checkout', '-q', '--', '.');
    const r = cli('verify', 'mode', 'b');
    assert.equal(r.status, 1, r.stdout);
    assert.match(r.stdout, /担当の外の変更: src\/a\.txt/);
  } finally { cleanup(dir); }
});

test('CLI：取り込んだ依存先の変更を基準の版へ戻すと、担当の外の変更として止める。取り込んでいなければ止めない', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    assert.equal(cli('prepare', writePlan(dir, { run: 'back', goal: '架空', tasks: [
      task('a', ['src/a.txt', 'src/base.txt'], { checks: ['test -f src/a.txt'] }),
      task('b', ['src/b.txt'], { depends_on: ['a'], checks: ['test -f src/b.txt'] }),
    ] })).status, 0);
    const wt = id => path.join(dir, '.swarm/worktrees', `back--${id}`);
    commitIn(wt('a'), 'src/a.txt', 'a\n');
    commitIn(wt('a'), 'src/base.txt', 'a が変えた\n');
    assert.equal(cli('verify', 'back', 'a').status, 0);
    // 依存先を取り込まずに自分の担当だけを変えるのは、止めない。
    commitIn(wt('b'), 'src/b.txt', 'b\n');
    let r = cli('verify', 'back', 'b');
    assert.equal(r.status, 0, r.stdout + r.stderr);
    // 取り込んだ後に、依存先が足したファイルを消し、変えたファイルを基準の版へ戻すと止める。
    gitIn(wt('b'), 'merge', '-q', '--no-edit', 'swarm/back/a');
    gitIn(wt('b'), 'rm', '-q', 'src/a.txt');
    gitIn(wt('b'), 'checkout', '-q', 'main', '--', 'src/base.txt');
    gitIn(wt('b'), 'commit', '-q', '-m', '依存先の変更を戻す');
    r = cli('verify', 'back', 'b');
    assert.equal(r.status, 1, r.stdout);
    assert.match(r.stdout, /担当の外の変更: .*src\/a\.txt/);
    assert.match(r.stdout, /担当の外の変更: .*src\/base\.txt/);
  } finally { cleanup(dir); }
});

test('CLI：タスクの ID が integration でも、統合のブランチと衝突しない', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    const configFile = path.join(dir, '.claude/swarm/config.json');
    const config = JSON.parse(fs.readFileSync(configFile, 'utf8'));
    fs.writeFileSync(configFile, JSON.stringify({ ...config, integrate_checks: ['test -f src/a.txt'] }));
    gitIn(dir, 'commit', '-q', '-am', '統合の試験を変える');
    assert.equal(cli('prepare', writePlan(dir, { run: 'name', goal: '架空', tasks: [task('integration', ['src/a.txt'], { checks: ['test -f src/a.txt'] })] })).status, 0);
    commitIn(path.join(dir, '.swarm/worktrees/name--integration'), 'src/a.txt', 'a\n');
    assert.equal(cli('verify', 'name', 'integration').status, 0);
    const r = cli('integrate', 'name');
    assert.equal(r.status, 0, r.stdout + r.stderr);
    assert.equal(cli('clean', 'name').status, 0);
    assert.equal(gitIn(dir, 'branch', '--list', 'swarm/*').trim(), '');
  } finally { cleanup(dir); }
});

test('CLI：日本語のファイル名を、引用されない実際の名前で担当の範囲と照らす', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    assert.equal(cli('prepare', writePlan(dir, { run: 'jp', goal: '架空', tasks: [task('a', ['docs/'], { checks: ['test -f docs/仕様.md'] })] })).status, 0);
    commitIn(path.join(dir, '.swarm/worktrees/jp--a'), 'docs/仕様.md', '架空の仕様\n');
    const r = cli('verify', 'jp', 'a');
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const result = JSON.parse(fs.readFileSync(path.join(dir, '.swarm/runs/jp/results/a.verify.json'), 'utf8'));
    assert.deepEqual(result.changed, ['docs/仕様.md']);
  } finally { cleanup(dir); }
});

test('CLI：Rust のファイルで宣言のないモジュール間の依存を足すと、verify で止まる', () => {
  const { dir, cli, commitIn } = fixtureRepo();
  try {
    fs.mkdirSync(path.join(dir, 'src/reader'), { recursive: true });
    fs.writeFileSync(path.join(dir, 'src/reader/mod.rs'), 'pub fn read() {}\n');
    fs.writeFileSync(path.join(dir, 'src/trial.rs'), 'pub fn judge() {}\n');
    gitIn(dir, 'add', '-A');
    gitIn(dir, 'commit', '-q', '-m', 'Rust のモジュール');
    assert.equal(cli('prepare', writePlan(dir, { run: 'rs', goal: '架空', tasks: [task('a', ['src/reader/'])] })).status, 0);
    commitIn(path.join(dir, '.swarm/worktrees/rs--a'), 'src/reader/mod.rs', 'use crate::trial::judge;\npub fn read() { judge() }\n');
    const r = cli('verify', 'rs', 'a');
    assert.equal(r.status, 1, r.stdout);
    assert.match(r.stdout, /宣言していないモジュール間の依存: reader->trial/);
  } finally { cleanup(dir); }
});
