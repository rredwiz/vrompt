// Starts a session the way the tray does and stops it after some seconds. node drive.mjs EXE SECONDS [session switches]
import { spawn } from 'child_process'
export function run(exe, seconds, args) {
  return new Promise(done => {
    const t0 = Date.now() + 1200, out = []; let stopAt = 0
    const c = spawn(exe, ['session', '--standby', ...args])
    let buf = ''; setTimeout(() => c.stdin.write('go\n'), 1200)
    c.stdout.on('data', d => { buf += d; let i; while ((i = buf.indexOf('\n')) >= 0) { const l = buf.slice(0, i).trim(); buf = buf.slice(i + 1); out.push([Date.now() - t0, l]); if (l === 'recording') setTimeout(() => { stopAt = Date.now(); c.stdin.write('stop\n') }, seconds * 1000); if (/^(copied|saved)/.test(l)) out.savedAfter = Date.now() - stopAt } })
    c.on('exit', code => done({ code, out, savedAfter: out.savedAfter, total: Date.now() - t0, file: (out.find(o => /^(copied|saved)/.test(o[1])) || [0, ''])[1].replace(/^\w+ /, '') }))
  })
}
if (process.argv[1].endsWith('drive.mjs')) console.log(JSON.stringify(await run(process.argv[2], +process.argv[3], process.argv.slice(4))))
