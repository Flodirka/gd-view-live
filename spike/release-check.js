// Release-mode check: the test control port does not listen and the binary
// has no settings.reset string.
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');
const os = require('os');
const path = require('path');

const exe = path.join(__dirname, '..', 'rust', 'target', 'release', 'gdv-core.exe');
const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'gdv-release-'));
const CONTROL = 26800;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function probe(port) {
  return new Promise((resolve) => {
    const s = net.connect(port, '127.0.0.1');
    s.on('connect', () => { s.destroy(); resolve(true); });
    s.on('error', () => resolve(false));
    setTimeout(() => { s.destroy(); resolve(false); }, 800);
  });
}

(async () => {
  const child = spawn(exe, ['--relay-port', '26801', '--test-control-port', String(CONTROL)], {
    env: { ...process.env, GDV_PROFILE_DIR: profile },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let err = '';
  child.stderr.on('data', (d) => (err += d.toString()));
  await sleep(3000);
  console.log('core alive:', child.exitCode === null);
  console.log('relay 26801 listening:', await probe(26801));
  console.log('test control ' + CONTROL + ' listening:', await probe(CONTROL));
  console.log('stderr:', JSON.stringify(err.trim()));
  child.kill();
  await sleep(300);
  fs.rmSync(profile, { recursive: true, force: true });

  const bytes = fs.readFileSync(exe);
  const count = (s) => bytes.toString('latin1').split(s).length - 1;
  console.log('bytes "settings.reset":', count('settings.reset'));
  console.log('bytes "settings.set":', count('settings.set'));
  console.log('bytes "relay.status":', count('relay.status'));
  console.log('size:', bytes.length);
})();
