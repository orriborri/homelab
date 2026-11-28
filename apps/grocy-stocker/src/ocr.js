import { spawn } from 'node:child_process';

// Runs the tesseract CLI on an image buffer and resolves with the recognised text.
export function tesseract({ timeoutMs = 20000 } = {}) {
  return (image) => new Promise((resolve, reject) => {
    const proc = spawn('tesseract', ['stdin', 'stdout', '--psm', '11', '-l', 'eng'], { stdio: ['pipe', 'pipe', 'pipe'] });
    let out = '', err = '';
    const timer = setTimeout(() => proc.kill('SIGKILL'), timeoutMs);
    proc.stdout.on('data', d => { out += d; });
    proc.stderr.on('data', d => { err += d; });
    proc.stdin.on('error', () => {}); // tesseract can exit before reading everything; the exit code reports it
    proc.on('error', e => { clearTimeout(timer); reject(e); });
    proc.on('close', code => {
      clearTimeout(timer);
      if (code === 0) resolve(out);
      else reject(new Error(`tesseract exited with ${code}: ${err.trim().slice(0, 200)}`));
    });
    proc.stdin.end(image);
  });
}
