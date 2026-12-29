// 渲染冒烟:JSX 不能直接被 node 执行,先用 esbuild 打成 ESM 再 import。
import { build } from 'esbuild';
import { JSDOM } from 'jsdom';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const dir = await mkdtemp(path.join(tmpdir(), 'memory-content-smoke-'));
const outfile = path.join(dir, 'smoke.mjs');

await build({
  entryPoints: [path.join(here, 'src/render-smoke.tsx')],
  bundle: true,
  format: 'esm',
  platform: 'node',
  jsx: 'automatic',
  jsxImportSource: 'preact',
  loader: { '.css': 'empty' },
  outfile,
  logLevel: 'error',
});

// DOMPurify 在导入时抓全局 window。
globalThis.window = new JSDOM('').window;
await import(pathToFileURL(outfile).href);
