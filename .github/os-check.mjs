// Temporary: end-to-end check with a real Vite project
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const win = process.platform === 'win32';
const exe = win ? '.exe' : '';
const repo = process.cwd().replaceAll('\\', '/');
const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'e2e-')));
const write = (f, s) => { f = path.join(dir, f); fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, s); };
write('Cargo.toml', `[package]\nname="e2e"\nversion="0.0.0"\nedition="2021"\n[workspace]\n[dependencies]\nheisenberg={path="${repo}"}\nrust-embed="8"\naxum="0.7"\ntokio={version="1",features=["full"]}\n`);
write('src/main.rs', `use axum::{routing::get,Router};use heisenberg::{Heisenberg,HeisenbergLayer};
#[tokio::main] async fn main(){let spa=heisenberg::embed_spa!();let (tx,mut rx)=tokio::sync::mpsc::channel::<()>(1);
let app=Router::new().route("/api/quit",get(move||async move{let _=tx.try_send(());"bye"})).layer(HeisenbergLayer::new(Heisenberg::new().route("/*",spa).build()));
let l=tokio::net::TcpListener::bind("127.0.0.1:3999").await.unwrap();
axum::serve(l,app).with_graceful_shutdown(async move{rx.recv().await;}).await.unwrap();}`);
write('web/package.json', '{"type":"module","scripts":{"dev":"vite","build":"vite build"},"devDependencies":{"vite":"^6"}}');
write('web/vite.config.js', 'export default {server:{port:5199,strictPort:true}}');
write('web/index.html', '<!doctype html><title>E2E</title><script type="module" src="/main.js"></script>');
write('web/main.js', 'document.title="JS"');

// Hide Git's bundled sh, which most Windows users don't have on PATH
const env = { ...process.env };
const pathKey = Object.keys(env).find((k) => k.toUpperCase() === 'PATH');
if (win) env[pathKey] = env[pathKey].split(';').filter((p) => !fs.existsSync(path.join(p, 'sh.exe'))).join(';');
delete env.CARGO_TARGET_DIR;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const listening = (port) => Promise.any(['127.0.0.1', '::1'].map((host) => new Promise((ok, no) => {
  const s = net.connect({ port, host }, () => { s.destroy(); ok(true); }); s.on('error', no);
}))).catch(() => false);
let failed = false;
const check = (name, ok, log = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}`); if (!ok) { failed = true; console.log(log.slice(-2500)); } };

async function session(name, cmd, args, extra) {
  let log = '';
  const child = spawn(cmd, args, { cwd: dir, env: { ...env, ...extra } });
  child.stdout.on('data', (d) => (log += d)); child.stderr.on('data', (d) => (log += d));
  let exited = false; child.on('error', (e) => { log += e; exited = true; }); child.on('exit', (c) => { log += `\n[exit ${c}]`; exited = true; });
  let page = '';
  for (let i = 0; i < 240 && !exited && !page.includes('@vite/client'); i++) {
    await sleep(500);
    page = await fetch('http://127.0.0.1:3999/', { headers: { accept: 'text/html' } }).then((r) => r.text()).catch(() => '');
  }
  check(`${name}: page served by Vite`, page.includes('@vite/client'), log + '\npage: ' + page.slice(0, 600));
  if (!page.includes('@vite/client')) { child.kill(); return; }
  await fetch('http://127.0.0.1:3999/api/quit').catch(() => {});
  for (let i = 0; i < 40 && (!exited || (await listening(5199))); i++) await sleep(250);
  check(`${name}: exits`, exited, log);
  check(`${name}: Vite stopped`, !(await listening(5199)), log);
}

const cli = path.join(process.cwd(), 'target', 'debug', 'cargo-heisenberg' + exe);
const build = spawnSync('cargo', ['build'], { cwd: dir, env, encoding: 'utf8' });
check('unbuilt project compiles', build.status === 0, build.stderr);
await session('self-managed', path.join(dir, 'target', 'debug', 'e2e' + exe), [], { HEISENBERG_MODE: 'proxy' });
await session('cargo heisenberg run', cli, ['heisenberg', 'run', '--no-tui'], {});
const rel = spawnSync(cli, ['heisenberg', 'build', '--release'], { cwd: dir, env: { ...env, CARGO_PROFILE_RELEASE_OPT_LEVEL: '0' }, encoding: 'utf8' });
check('cargo heisenberg build --release', rel.status === 0, String(rel.stdout) + rel.stderr + (rel.error ?? ''));
process.exit(failed ? 1 : 0);
