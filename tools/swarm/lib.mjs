// /swarm の決まりを、外部への入出力なしで判定する関数群。CLI（swarm.mjs）とフック（guard.mjs）が使う。
// ここの関数は、同じ入力に同じ結果を返す。git やファイルの読み書きは呼び出し側が行う。
import path from 'node:path';

/**
 * 実行とタスクのID。作業ツリーのディレクトリ名とブランチ名に使うので、英小文字・数字・ハイフンに限る。
 * 作業ツリーの名前は `<run>--<task>` で、`--` を区切りに使うので、ハイフンを続けて書くことと、先頭・末尾のハイフンは受け付けない。
 */
export const ID = /^(?=.{1,48}$)[a-z0-9]+(?:-[a-z0-9]+)*$/;
/** 作業ツリーのディレクトリ名は `<run>--<task>`。 */
export const worktreeName = (run, task) => `${run}--${task}`;
export const branchName = (run, task) => `swarm/${run}/${task}`;
/** 統合のブランチ。タスクの ID は `_` を含まないので、どのタスクのブランチとも重ならない。 */
export const integrationBranch = run => `swarm/${run}/_integration`;

/** どのタスクにも持たせないパス。swarm の記録、Claude Code の設定、CIの設定は、まとめ役だけが変える。 */
export const RESERVED = ['.swarm/', '.claude/', '.github/'];

/**
 * 担当の指定を検査する。`dir/`（そのディレクトリの下すべて）か、ファイルの相対パスだけを受け付ける。
 * ワイルドカードを受け付けないのは、2つのタスクの担当が重なるかを、包含関係だけで確実に判定するためである。
 */
export function ownError(entry) {
  if (typeof entry !== 'string' || entry === '' || entry.length > 300) return '空か長すぎる';
  if (entry.startsWith('/') || entry.includes('\\') || /^[A-Za-z]:/.test(entry)) return 'リポジトリからの相対パスで書く';
  if (/[*?[\]{}]/.test(entry)) return 'ワイルドカードは使えない（ディレクトリは末尾に / を付ける）';
  const parts = entry.replace(/\/$/, '').split('/');
  if (parts.some(p => p === '' || p === '.' || p === '..')) return '空の要素・. ・.. は使えない';
  if (RESERVED.some(r => entry === r || entry.startsWith(r) || r.startsWith(entry.endsWith('/') ? entry : entry + '/'))) return `${RESERVED.join('、')} はタスクに持たせない`;
  return null;
}

/** パス（リポジトリからの相対、区切りは /）が担当の中にあるか。 */
export function inScope(rel, owns) {
  return owns.some(o => (o.endsWith('/') ? rel.startsWith(o) : rel === o));
}

/** 2つの担当の指定が重なるか（同じ、または一方が他方のディレクトリの下）。 */
export function overlaps(a, b) {
  if (a === b) return true;
  if (a.endsWith('/') && b.startsWith(a)) return true;
  if (b.endsWith('/') && a.startsWith(b)) return true;
  return false;
}

/** 依存の順に並べる。循環があれば、循環に入ったタスクのIDを返す。 */
export function topoOrder(tasks) {
  const byId = new Map(tasks.map(t => [t.id, t]));
  const state = new Map(); // 1: 訪問中, 2: 済み
  const order = [];
  let cycle = null;
  const visit = id => {
    if (cycle) return;
    if (state.get(id) === 2) return;
    if (state.get(id) === 1) { cycle = id; return; }
    state.set(id, 1);
    for (const d of byId.get(id)?.depends_on || []) visit(d);
    state.set(id, 2);
    order.push(id);
  };
  // 計画に書かれた順を保ちつつ、依存先を先に置く。
  for (const t of tasks) visit(t.id);
  return cycle ? { cycle } : { order };
}

/**
 * 計画を検査し、誤りの一覧を返す（空なら通る）。
 * plan = { run, goal, tasks: [{ id, title, owns[], depends_on?[], interfaces?, checks[], allowed_new_dependencies?[[from,to]] }] }
 */
export function validatePlan(plan) {
  const errors = [];
  if (!plan || typeof plan !== 'object') return ['計画がオブジェクトではない'];
  if (!ID.test(plan.run || '')) errors.push('run は英小文字・数字・ハイフン（48字まで、ハイフンを続けない）');
  if (typeof plan.goal !== 'string' || !plan.goal.trim()) errors.push('goal（何を作るか）が空');
  if (!Array.isArray(plan.tasks) || plan.tasks.length === 0) return [...errors, 'tasks が空'];
  if (plan.tasks.length > 8) errors.push('タスクは8件まで（並列の数と費用を抑えるため）');
  const ids = new Set();
  for (const [i, t] of plan.tasks.entries()) {
    const at = `tasks[${i}]${t?.id ? `（${t.id}）` : ''}`;
    if (!ID.test(t?.id || '')) { errors.push(`${at}: id は英小文字・数字・ハイフン（ハイフンを続けない）`); continue; }
    if (ids.has(t.id)) errors.push(`${at}: id が重複`);
    ids.add(t.id);
    if (typeof t.title !== 'string' || !t.title.trim()) errors.push(`${at}: title が空`);
    if (!Array.isArray(t.owns) || t.owns.length === 0) errors.push(`${at}: owns（書いてよいパス）が空`);
    else for (const o of t.owns) { const e = ownError(o); if (e) errors.push(`${at}: owns「${o}」: ${e}`); }
    if (!Array.isArray(t.checks) || t.checks.length === 0 || !t.checks.every(c => typeof c === 'string' && c.trim())) errors.push(`${at}: checks（タスクの試験のコマンド）が空`);
    if (t.depends_on !== undefined && !Array.isArray(t.depends_on)) errors.push(`${at}: depends_on は配列`);
    for (const e of t.allowed_new_dependencies || []) {
      if (!Array.isArray(e) || e.length !== 2 || !e.every(s => typeof s === 'string' && /^[a-z_][a-z0-9_]*$/.test(s))) errors.push(`${at}: allowed_new_dependencies の要素は [依存元のモジュール, 依存先のモジュール]`);
    }
  }
  for (const t of plan.tasks) for (const d of t.depends_on || []) if (!ids.has(d)) errors.push(`${t.id}: depends_on の「${d}」がない`);
  // 担当の重なり。同じファイルを2つのタスクが書くと、統合で衝突するか、片方の変更が消える。
  const tasks = plan.tasks.filter(t => Array.isArray(t.owns));
  for (let i = 0; i < tasks.length; i++) for (let j = i + 1; j < tasks.length; j++) {
    for (const a of tasks[i].owns) for (const b of tasks[j].owns) {
      if (typeof a === 'string' && typeof b === 'string' && overlaps(a, b)) errors.push(`担当が重なる: ${tasks[i].id} の「${a}」と ${tasks[j].id} の「${b}」`);
    }
  }
  if (errors.length === 0) {
    const r = topoOrder(plan.tasks);
    if (r.cycle) errors.push(`depends_on が循環している（${r.cycle} を含む）`);
  }
  return errors;
}

/** タスクが依存するタスクのID（依存先の依存先も含む）。 */
export function transitiveDeps(plan, id) {
  const byId = new Map(plan.tasks.map(t => [t.id, t]));
  const seen = new Set();
  const visit = x => { for (const d of byId.get(x)?.depends_on || []) if (!seen.has(d)) { seen.add(d); visit(d); } };
  visit(id);
  return [...seen];
}

/**
 * 変更されたファイルを、タスク自身の変更と、依存先から取り込んだ変更に分ける。
 * 依存先から取り込んだ変更とは、検証済みの依存先の担当の中にあり、ファイルの種類・実行権限・内容が、依存先の検証した版と同じファイルである。
 * 依存先の検証した版を取り込んだ（merged）のに、依存先が変えたファイル（changes）を基準の版へ戻していれば、その取り消しもタスク自身の変更に数える。
 * entry(rev, file) はその版のファイルのツリーの項目（モードと内容の識別子。なければ null）を返す関数。
 */
export function splitInherited(changed, head, deps, entry) {
  const inherited = changed.filter(f => deps.some(d => inScope(f, d.owns) && entry(head, f) === entry(d.head, f)));
  const reverted = deps
    .filter(d => d.merged)
    .flatMap(d => d.changes.filter(f => inScope(f, d.owns) && !changed.includes(f) && entry(head, f) !== entry(d.head, f)));
  return { own: [...new Set([...changed.filter(f => !inherited.includes(f)), ...reverted])], inherited };
}

/** 変更されたファイルのうち、担当の外のもの。 */
export function outOfScope(changed, owns) {
  return changed.filter(f => !inScope(f, owns));
}

/**
 * Rust のファイルが属するモジュール。`src/` の直下の名前（`src/reader/x.rs` → reader、`src/trial.rs` → trial）。
 * `src/lib.rs` と `src/main.rs` は crate の根で、モジュールの依存の検査の対象にしない。
 */
export function rustModuleOf(rel) {
  if (!rel.startsWith('src/') || !rel.endsWith('.rs')) return null;
  const first = rel.slice(4).split('/')[0].replace(/\.rs$/, '');
  return first === 'lib' || first === 'main' ? null : first;
}

/** ソースの中で `crate::` から参照している、src/ 直下のモジュールの名前。`use crate::{a, b::c}` の形も読む。 */
export function rustReferences(source) {
  const text = source.replace(/\/\/[^\n]*/g, '');
  const names = new Set();
  for (const m of text.matchAll(/\bcrate::([a-z_][a-z0-9_]*)/g)) names.add(m[1]);
  for (const m of text.matchAll(/\bcrate::\{([^}]*(?:\{[^}]*\}[^}]*)*)\}/g)) {
    // 中括弧の中の、いちばん外側の要素の先頭の名前を取る。
    let depth = 0, item = '';
    const items = [];
    for (const ch of m[1]) {
      if (ch === '{') depth++;
      if (ch === '}') depth--;
      if (ch === ',' && depth === 0) { items.push(item); item = ''; } else item += ch;
    }
    items.push(item);
    for (const it of items) { const n = it.trim().match(/^([a-z_][a-z0-9_]*)/); if (n && n[1] !== 'self') names.add(n[1]); }
  }
  return names;
}

/** ファイルの一覧（{path, source}）から、モジュール間の依存の集合（"from->to"）を作る。 */
export function rustEdges(files) {
  const edges = new Set();
  for (const { path: p, source } of files) {
    const from = rustModuleOf(p);
    if (!from) continue;
    for (const to of rustReferences(source)) if (to !== from) edges.add(`${from}->${to}`);
  }
  return edges;
}

/** 基準の時点にはなく、変更後に現れたモジュール間の依存のうち、計画で許していないもの。 */
export function undeclaredNewEdges(baseEdges, headEdges, allowed = []) {
  const ok = new Set(allowed.map(([a, b]) => `${a}->${b}`));
  return [...headEdges].filter(e => !baseEdges.has(e) && !ok.has(e)).sort();
}

/**
 * フックの判定。filePath は書こうとしているファイルの絶対パス、root はリポジトリの根。
 * plans は run の ID から計画を引く関数。
 * - .swarm/worktrees/<run>--<task>/ の下：そのタスクの担当の中だけ書ける。
 * - それ以外の .swarm/ の下：書けない（swarm.mjs だけが書く）。
 * - それ以外：このフックは止めない。
 */
export function guardDecision(root, filePath, plans) {
  const abs = path.resolve(filePath);
  const swarm = path.join(path.resolve(root), '.swarm') + path.sep;
  if (!abs.startsWith(swarm)) return { allow: true };
  const rest = abs.slice(swarm.length).split(path.sep);
  if (rest[0] !== 'worktrees' || rest.length < 3) return { allow: false, reason: '.swarm/ の記録は swarm.mjs だけが書く。Edit・Write では書けない' };
  const [run, task] = rest[1].split('--');
  const plan = plans(run);
  const t = plan?.tasks?.find(x => x.id === task);
  if (!t) return { allow: false, reason: `作業ツリー ${rest[1]} に対応する計画のタスクがない` };
  const rel = rest.slice(2).join('/');
  if (inScope(rel, t.owns)) return { allow: true };
  return { allow: false, reason: `タスク ${task} の担当の外: ${rel}（書いてよいのは ${t.owns.join('、')}）` };
}

/** 秘密を含みうるファイル。Codex へ送る差分から外す。 */
export function isSecretPath(rel) {
  const base = rel.split('/').pop();
  return /^\.env(\..*)?$/.test(base) && base !== '.env.example'
    || /\.(pem|key|p12|pfx)$/i.test(base)
    || /(^|\/)(data|cases|runs|evaluations|test-results)\//.test(rel);
}

/** Codex へのレビューの依頼を組み立てる。差分は maxBytes で切り、切ったことを書く。 */
export function buildReviewRequest(task, diff, { model, maxBytes = 120000 } = {}) {
  const truncated = Buffer.byteLength(diff) > maxBytes;
  const body = truncated ? Buffer.from(diff).subarray(0, maxBytes).toString() : diff;
  const instructions = [
    'You are reviewing one task of a multi-agent change to a Rust/JavaScript repository.',
    'Report only concrete defects in the diff: correctness bugs, broken edge cases, missing error handling, tests that do not test what they claim, violations of the stated interfaces, and nondeterminism in tests (time, randomness, network, ordering).',
    'Do not report style preferences. Each finding must point to a file and line in the diff.',
    'Answer in Japanese. If there is nothing to report, return an empty list.',
  ].join('\n');
  const input = [
    `タスク: ${task.id} ${task.title}`,
    `書いてよいパス: ${task.owns.join(', ')}`,
    task.interfaces ? `守るべきインターフェース: ${task.interfaces}` : '',
    truncated ? `注意: 差分は ${maxBytes} バイトで切った。続きは見ていない。` : '',
    '--- diff ---',
    body,
  ].filter(Boolean).join('\n');
  const schema = {
    type: 'object', additionalProperties: false, required: ['findings'],
    properties: { findings: { type: 'array', items: {
      type: 'object', additionalProperties: false, required: ['severity', 'file', 'line', 'summary'],
      properties: { severity: { type: 'string', enum: ['high', 'medium', 'low'] }, file: { type: 'string' }, line: { type: 'integer' }, summary: { type: 'string' } },
    } } },
  };
  return { truncated, request: { model, instructions, input, text: { format: { type: 'json_schema', name: 'review', schema, strict: true } } } };
}

/** Responses API の応答から、レビューの指摘を取り出す。形が合わなければ例外にする。 */
export function parseReview(response) {
  const texts = (response?.output || []).flatMap(o => (o.content || []).filter(c => c.type === 'output_text').map(c => c.text));
  if (texts.length !== 1) throw Error(`応答の本文が ${texts.length} 個（1個を期待）`);
  const data = JSON.parse(texts[0]);
  if (!Array.isArray(data.findings)) throw Error('findings がない');
  return data.findings;
}
