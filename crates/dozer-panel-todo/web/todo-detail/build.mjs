// 生产构建:把详情弹窗正文页打成**单个自包含 HTML**(内联 CSS/JS/字体,严格 CSP,无网络)到
// `crates/dozer-panel-todo/assets/todo-detail/index.html`。宿主用 `with_html` 直接加载,
// 不走 `dozer://` 协议。

import { build } from 'esbuild';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const outdir = path.resolve(here, '../../assets/todo-detail');
const nm = (name) => path.join(here, 'node_modules', name);

await rm(outdir, { recursive: true, force: true });
await mkdir(outdir, { recursive: true });

// 复用文件预览编辑器的主题源码,它自己目录下没有(或有另一份)@codemirror/*,
// 统一别名到本包的,保证全局只有一份 @codemirror/state。
const alias = Object.fromEntries(
  ['@codemirror/state', '@codemirror/view', '@codemirror/language', '@codemirror/commands', '@lezer/highlight', '@lezer/common', '@lezer/lr'].map(
    (n) => [n, nm(n)],
  ),
);

const common = {
  bundle: true,
  write: false,
  minify: true,
  sourcemap: false,
  legalComments: 'none',
  charset: 'utf8',
  logLevel: 'info',
  alias,
};

const js = await build({
  ...common,
  entryPoints: [path.join(here, 'src/main.ts')],
  format: 'iife',
  platform: 'browser',
  target: ['es2020'],
});
const css = await build({
  ...common,
  entryPoints: [path.join(here, 'src/style.css')],
  loader: { '.ttf': 'dataurl' },
});

const script = js.outputFiles[0].text.replaceAll('</script', '<\\/script');
const style = css.outputFiles[0].text;
const html = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; font-src data:; img-src data:">
<style>${style}</style>
</head>
<body>
<div id="app"></div>
<script>${script}</script>
</body>
</html>
`;
await writeFile(path.join(outdir, 'index.html'), html);
console.log('built ->', outdir, `(${(html.length / 1024).toFixed(0)} KiB)`);
