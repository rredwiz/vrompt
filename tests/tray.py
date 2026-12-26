"""Recordings in a row through a test tray, the way someone would press the key. Out of sight, no clipboard. python tray.py exe wav folder times"""
import os, subprocess, sys, time, glob
exe, wav, out, n = sys.argv[1:]; mac = sys.platform == 'darwin'; exe = os.path.abspath(exe)
env = dict(os.environ, VROMPT_TEST='|'.join(['--folder', out, '--wav', wav, '--made', '--no-clipboard', '--pill-at', '-6000,0,-5000,600']))
def mine():
    if mac: return [str(int(l.split()[0]) // 1024) for l in subprocess.run(['ps', '-axo', 'rss=,command='], capture_output=True, text=True).stdout.splitlines() if l.split(None, 1)[1].startswith(exe)]
    return subprocess.run(['powershell', '-NoProfile', '-Command', f"(Get-Process vrompt -ea 0 | ? Path -eq '{exe}' | % {{ [int]($_.PrivateMemorySize64/1MB) }}) -join ' '"], capture_output=True, text=True).stdout.split()
subprocess.Popen([exe, '--tray'], env=env); time.sleep(1.5)
for i in range(int(n)):
    subprocess.run([exe], env=env); time.sleep(1.6); subprocess.run([exe], env=env); time.sleep(.9)
time.sleep(4); print('processes left (MB):', mine(), ' files:', len(glob.glob(out + '/*.mp4')), 'texts:', len(glob.glob(out + '/*.txt')))
subprocess.run([exe], env=env); time.sleep(1.5); subprocess.run([exe, '--quit'], env=env); time.sleep(4)
print('after quitting during a recording:', len(mine()), 'processes,', len(glob.glob(out + '/*.mp4')), 'files')
