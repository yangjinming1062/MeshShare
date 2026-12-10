import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync, realpathSync } from 'node:fs';
import { resolve } from 'node:path';

const [worktree] = process.argv.slice(2);
if (!worktree) throw new Error('请传入独立检出的 Git 工作树路径');
const target = realpathSync(worktree);
const candidate = realpathSync(new URL('../..', import.meta.url));
const git = (...args) => execFileSync('git', args, { cwd: target, encoding: 'utf8' }).trim();
if (target === candidate || realpathSync(git('rev-parse', '--show-toplevel')) !== target) {
  throw new Error('请传入独立检出的 Git 工作树根目录');
}

const fixtures = [
  {
    file: 'runtime/outgoing.rs',
    test: 'outgoing_real_source_tree',
    header: '#[cfg(all(test, not(target_os = "android")))]\nmod transfer_refactor_benchmark {',
  },
  {
    file: 'server/agent/tests.rs',
    test: 'workspace_sync_benchmark',
    header: '#[tokio::test]\n#[ignore = "benchmark using a fixed Git checkout in MESHSHARE_AGENT_BENCH_SOURCE"]\nasync fn workspace_sync_benchmark() {',
  },
];
const additions = fixtures.flatMap(({ file, test, header }) => {
  const relative = `backend/src/${file}`;
  const path = resolve(target, relative);
  if (readFileSync(path, 'utf8').includes(`fn ${test}(`)) return [];
  if (git('status', '--porcelain', '--', relative)) throw new Error(`请使用未修改的文件 ${relative}`);
  const source = readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
  const start = source.indexOf(header);
  const end = source.indexOf('\n}', start);
  if (start === -1 || end === -1) throw new Error(`找不到性能夹具 ${relative}`);
  return [{ path, rust: source.slice(start, end + 2) }];
});

for (const { path, rust } of additions) appendFileSync(path, `\n${rust}\n`);
