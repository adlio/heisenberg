# Temporary: runs the split-pane view in a real pseudo-terminal
import fcntl, json, os, pty, re, select, struct, subprocess, sys, tempfile, termios, time, urllib.request

d = os.path.realpath(tempfile.mkdtemp())
GIT = 'git="https://github.com/adlio/heisenberg",branch="claude/funny-noether-s1n95z"'
def write(name, text):
    p = os.path.join(d, name); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, 'w').write(text)
write('Cargo.toml', f'[package]\nname="e2e"\nversion="0.0.0"\nedition="2021"\n[workspace]\n[dependencies]\nheisenberg={{{GIT}}}\nrust-embed="8"\naxum="0.7"\ntokio={{version="1",features=["full"]}}\n')
write('src/main.rs', '''use axum::Router;use heisenberg::{Heisenberg,HeisenbergLayer};
#[tokio::main] async fn main(){let spa=heisenberg::embed_spa!();
let app=Router::new().layer(HeisenbergLayer::new(Heisenberg::new().route("/*",spa).build()));
let l=tokio::net::TcpListener::bind("127.0.0.1:3999").await.unwrap();
axum::serve(l,app).with_graceful_shutdown(heisenberg::shutdown_signal()).await.unwrap();}''')
write('web/package.json', '{"type":"module","scripts":{"dev":"vite"},"devDependencies":{"vite":"^6"}}')
write('web/vite.config.js', 'export default {server:{port:5199,strictPort:true}}')
write('web/index.html', '<!doctype html><title>E2E</title><script type="module" src="/main.js"></script>')
write('web/main.js', 'document.title="one"; if (import.meta.hot) import.meta.hot.accept()')
write('hmr.mjs', '''import fs from 'node:fs';
const get = (p) => fetch('http://127.0.0.1:3999' + p).then((r) => r.text());
const token = (await get('/@vite/client')).match(/wsToken = "([^"]+)"/)[1];
await get('/main.js');
const ws = new WebSocket('ws://127.0.0.1:3999/?token=' + token, 'vite-hmr');
ws.onerror = () => { console.log('websocket error'); process.exit(1); };
ws.onmessage = (m) => { const { type } = JSON.parse(m.data);
  if (type === 'connected') fs.writeFileSync('web/main.js', fs.readFileSync('web/main.js', 'utf8').replace('one', 'two'));
  if (type === 'update') { console.log('update received'); process.exit(0); } };
setTimeout(() => process.exit(1), 15000);''')

ok = True
def check(name, passed, detail=''):
    global ok; ok &= bool(passed); print('PASS ' if passed else 'FAIL ', name, '' if passed else detail, flush=True)
def vite(): return subprocess.run(['pgrep', '-fl', 'vite'], capture_output=True, text=True).stdout

env = {**os.environ, 'TERM': 'xterm-256color'}; env.pop('CARGO_TARGET_DIR', None)
subprocess.run(['cargo', 'build', '-q'], cwd=d, env=env, check=True)
check('no Vite running beforehand', not vite(), vite())
pid, fd = pty.fork()
if pid == 0:
    os.chdir(d); os.execvpe('cargo', ['cargo', 'heisenberg', 'run'], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
before = termios.tcgetattr(fd)
out = b''
def pump(seconds):
    global out; end = time.time() + seconds
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try: out += os.read(fd, 65536)
            except OSError: return
page = ''
for _ in range(180):
    pump(0.5)
    try:
        page = urllib.request.urlopen(urllib.request.Request('http://127.0.0.1:3999/', headers={'Accept': 'text/html'}), timeout=3).read().decode()
        if '@vite/client' in page: break
    except Exception: pass
check('page served', '@vite/client' in page, out[-1500:])
pump(1)
check('both panes drawn', b'Frontend' in out and b'Backend' in out, out[-1500:])
hmr = subprocess.run(['node', 'hmr.mjs'], cwd=d, capture_output=True, text=True)
check('edit reaches browser client', hmr.returncode == 0, hmr.stdout + hmr.stderr)
os.write(fd, b'\x1b[A'); pump(0.5)
check('still running after scrolling', os.waitpid(pid, os.WNOHANG)[0] == 0)
print('Vite processes while running:', len(vite().splitlines()))
os.write(fd, b'q'); status = None
for _ in range(40):
    pump(0.25); p, s = os.waitpid(pid, os.WNOHANG)
    if p: status = s; break
check('q exits cleanly', status == 0, status)
check('terminal restored', b'\x1b[?1049l' in out)
time.sleep(1)
check('no Vite left', not vite(), vite())
sys.exit(not ok)
