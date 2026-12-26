"""Runs a session the way the tray does, with a made-up picture and a wav, out of sight and without the clipboard.
python drive.py vrompt.exe voice-48k.wav folder 1:mark 3:draw 4:test-draw 6:draw 8:pause 9:pause 12:stop   (seconds:what)
Mac: --own-window records a window of its own, out of sight; it grows after 6 s, test-close closes it. "3:test-look pill.png" is how the pill looks."""
import subprocess, sys, time, threading
exe, wav, out, *plan = sys.argv[1:]
window = next((p[7:] for p in plan if p.startswith('window=')), ''); extra = [p for p in plan if ':' not in p and not p.startswith('window=')]; plan = [p.split(':') for p in plan if ':' in p]
c = subprocess.Popen([exe, 'session', '--standby', '--folder', out, '--wav', wav, *(['--no-computer-sound'] if window or '--own-window' in extra else ['--made']), '--no-clipboard', '--pill-at', '-6000,0,-5000,600', *extra], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
time.sleep(1.2); t0 = time.time(); stop = [0]
def read():
    for l in c.stdout: print(f'{time.time()-t0:6.2f} s  {l.strip()}' + (f'   ({(time.time()-stop[0])*1000:.0f} ms after the stop)' if stop[0] and l.startswith('copied') else ''))
r = threading.Thread(target=read); r.start()
def say(s): c.stdin.write(s + '\n'); c.stdin.flush()
say('go ' + window)
for at, what in plan:
    time.sleep(max(0, t0 + float(at) - time.time()))
    if what == 'stop': stop[0] = time.time()
    if what == 'kill': c.kill(); break
    say(what)
c.wait(20); r.join(); print('exit', c.returncode)
