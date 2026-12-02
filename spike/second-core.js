// Second-core check: two cores, one relay port, one short-lived process.
const { spawn } = require('child_process');
const os = require('os');
const path = require('path');
const fs = require('fs');

const exe = path.join(__dirname, '..', 'rust', 'target', 'debug', 'gdv-core.exe');
const tmp = os.tmpdir();
const base = path.join(tmp, 'gdv-2core-' + Date.now());

function start(name) {
  const dir = path.join(base, name);
  fs.mkdirSync(dir, { recursive: true });
  const child = spawn(exe, ['--relay-port', '26700'], {
    env: { ...process.env, GDV_PROFILE_DIR: dir },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let err = '';
  child.stderr.on('data', (d) => (err += d.toString()));
  return { child, err: () => err };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  const a = start('a');
  await sleep(3000);
  const b = start('b');
  await sleep(4000);
  console.log('a alive:', a.child.exitCode === null, ' b alive:', b.child.exitCode === null);
  console.log('b stderr:', JSON.stringify(b.err().trim()));
  console.log('a stderr:', JSON.stringify(a.err().trim()));
  a.child.kill();
  b.child.kill();
  await sleep(300);
  fs.rmSync(base, { recursive: true, force: true });
  process.exit(0);
})();
