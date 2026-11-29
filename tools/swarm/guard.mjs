#!/usr/bin/env node
// Claude Code の PreToolUse フック。Edit・Write・NotebookEdit で、swarm のタスクの担当の外へ書くのを止める。
// 止めるときは終了コード 2 と理由（標準エラー）を返す。Claude Code はその理由をエージェントに見せる。
// これは早く気づかせるための仕組みで、保証ではない（Bash で書いた変更は通る）。
// 担当の外の変更は、統合の前に swarm.mjs verify がブランチの差分から必ず検出する。
import fs from 'node:fs';
import path from 'node:path';
import { guardDecision } from './lib.mjs';

let input = '';
for await (const chunk of process.stdin) input += chunk;
let event;
try { event = JSON.parse(input); } catch { process.exit(0); }
const toolInput = event.tool_input || {};
const target = toolInput.file_path || toolInput.notebook_path;
if (!target) process.exit(0);
const root = process.env.CLAUDE_PROJECT_DIR || event.cwd || process.cwd();
const plans = run => {
  try { return JSON.parse(fs.readFileSync(path.join(root, '.swarm', 'runs', run, 'plan.json'), 'utf8')); } catch { return null; }
};
const decision = guardDecision(root, path.resolve(event.cwd || root, target), plans);
if (decision.allow) process.exit(0);
process.stderr.write(`swarm: ${decision.reason}\n`);
process.exit(2);
