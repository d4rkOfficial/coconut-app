#!/usr/bin/env node
/**
 * 内置插件打包：把 `builtin/<名字>/index.js` 用 esbuild 压成单文件，
 * 连同 `manifest.json` 写到 `builtin/out/<名字>/`，供本地检查 / 后续分发使用。
 *
 * 启动器编译时直接 `include_str!` 内置插件源码目录（`builtin/<名字>/`），
 * 所以运行时不依赖本脚本产物；`npm run builtin` 主要用于验证内置包能正常打包。
 */
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import * as esbuild from 'esbuild';

const here = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.join(here, 'out');
const only = process.argv[2] || '';

function entryDirs() {
  return fs
    .readdirSync(here, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .filter((name) => name !== 'out' && name !== 'node_modules')
    .filter((name) => !name.endsWith('.translate') && !name.endsWith('.bak') && !name.startsWith('.'))
    .filter((name) => !only || name === only)
    .filter((name) => fs.existsSync(path.join(here, name, 'index.js')));
}

async function buildOne(name) {
  const dir = path.join(here, name);
  const manifestPath = path.join(dir, 'manifest.json');
  if (!fs.existsSync(manifestPath)) {
    throw new Error(`${name}/manifest.json 不存在`);
  }
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  if (manifest.apiVersion !== 2) {
    throw new Error(`${name}/manifest.json 的 apiVersion 必须为 2`);
  }
  if (!manifest.name) {
    throw new Error(`${name}/manifest.json 缺少 name`);
  }
  const target = path.join(outDir, name);
  fs.mkdirSync(target, { recursive: true });
  fs.copyFileSync(manifestPath, path.join(target, 'manifest.json'));
  const entry = path.join(dir, 'index.js');
  const result = await esbuild.build({
    entryPoints: [entry],
    outfile: path.join(target, 'index.js'),
    bundle: true,
    format: 'iife',
    platform: 'neutral',
    target: 'es2020',
    charset: 'utf8',
    minify: true,
    legalComments: 'none',
    logLevel: 'warning',
    metafile: true,
  });
  const size = fs.statSync(path.join(target, 'index.js')).size;
  const inputs = Object.keys(result.metafile.inputs).length;
  console.log(
    `  ${name.padEnd(16)} ${String(inputs).padStart(2)} 个文件 → out/${name}/index.js  ${(
      size / 1024
    ).toFixed(1)} KB`,
  );
}

fs.mkdirSync(outDir, { recursive: true });
const names = entryDirs();
if (!names.length) {
  console.log('builtin/ 下没有可打包的插件目录');
  process.exit(0);
}
console.log(`打包 ${names.length} 个内置插件：`);
for (const name of names) await buildOne(name);
console.log(`完成，产物在 ${path.relative(process.cwd(), outDir)}`);
